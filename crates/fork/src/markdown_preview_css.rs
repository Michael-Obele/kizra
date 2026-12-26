//! Fork-owned VS Code `markdown.styles` custom CSS for the markdown preview.
//!
//! Reads the `"markdown.styles"` array from a workspace `.vscode/settings.json`
//! and maps a deliberately small CSS subset onto `markdown::MarkdownStyle`
//! (spec: `docs/plans/2026-12-26-vscode-parity/markdown-reader.md` sections
//! 4, 5 and 11). Discovery is bound to the containing worktree root passed by
//! the caller; trust and toggle gating also happen in the caller, so this
//! module only loads and applies.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use gpui::{
    App, EdgesRefinement, FontWeight, Global, Hsla, Length, TextStyleRefinement, UnderlineStyle,
    point, px, relative,
};
use markdown::{HeadingLevelStyles, MarkdownStyle};
use ui::prelude::{AbsoluteLength, DefiniteLength};

use crate::config;

gpui::actions!(
    kizra_markdown_css,
    [
        /// Turn on applying VS Code markdown.styles custom CSS in trusted workspaces.
        EnableKizraMarkdownCustomCss,
        /// Turn off applying VS Code markdown.styles custom CSS.
        DisableKizraMarkdownCustomCss,
    ]
);

const CUSTOM_CSS_ENABLED_KEY: &str = "markdown_custom_css_enabled";

struct MarkdownCustomCssEnabled(bool);

impl Global for MarkdownCustomCssEnabled {}

pub fn init(cx: &mut App) {
    cx.set_global(MarkdownCustomCssEnabled(config::load_bool(
        CUSTOM_CSS_ENABLED_KEY,
    )));
    cx.on_action(|_: &EnableKizraMarkdownCustomCss, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableKizraMarkdownCustomCss, cx| {
        set_enabled(false, cx);
    });
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(CUSTOM_CSS_ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {}", CUSTOM_CSS_ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<MarkdownCustomCssEnabled>().0 = enabled;
    cx.refresh_windows();
    true
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<MarkdownCustomCssEnabled>()
        .is_none_or(|global| global.0)
}

const MAX_STYLE_FILES: usize = 8;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SETTINGS_BYTES: u64 = 1_000_000;
const MAX_CACHE_ENTRIES: usize = 32;
/// Preview default font size (`markdown_preview.font_size` defaults to 14px),
/// used as the root base for em/rem/% conversions.
const ROOT_BASE_PX: f32 = 14.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CssSelector {
    Body,
    Heading(u8),
    Paragraph,
    InlineCode,
    Pre,
    PreCode,
    BlockQuote,
    TableCell,
    List,
    ListItem,
    Image,
    Link,
    Rule,
}

#[derive(Clone, Debug)]
struct CssDeclaration {
    property: String,
    value: String,
}

#[derive(Clone, Debug)]
struct CssRule {
    selector: CssSelector,
    declarations: Vec<CssDeclaration>,
    source_path: PathBuf,
}

/// A parsed custom stylesheet. Body/html rules are kept apart so they can be
/// applied first (inheritance order); `max_width_override` feeds the preview
/// shell's width logic instead of `MarkdownStyle` (spec section 5).
#[derive(Clone, Default)]
pub struct CustomCss {
    body_rules: Vec<CssRule>,
    rules: Vec<CssRule>,
    /// `Some(None)` = CSS `max-width: none`; `Some(Some(px))` = a px cap.
    pub max_width_override: Option<Option<f32>>,
    body_font_size_px: Option<f32>,
}

/// Result of a load: the CSS (when any settings entries existed) plus the
/// user-facing notices collected while loading (spec section 11 copy).
#[derive(Clone, Default)]
pub struct LoadedCustomCss {
    pub css: Option<CustomCss>,
    pub notices: Vec<String>,
}

impl LoadedCustomCss {
    fn none() -> Self {
        Self::default()
    }
}

// ---------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------

type Fingerprint = Option<(u64, u64)>;

struct CacheEntry {
    settings_fingerprint: Fingerprint,
    style_fingerprints: Vec<(PathBuf, Fingerprint)>,
    css: Option<Arc<CustomCss>>,
    notices: Vec<String>,
}

static CSS_CACHE: OnceLock<Mutex<HashMap<PathBuf, CacheEntry>>> = OnceLock::new();

fn css_cache() -> &'static Mutex<HashMap<PathBuf, CacheEntry>> {
    CSS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn fingerprint(path: &Path) -> Fingerprint {
    let metadata = std::fs::metadata(path).ok()?;
    let modified_ns = match metadata.modified() {
        Ok(modified) => match modified.duration_since(SystemTime::UNIX_EPOCH) {
            Ok(duration) => u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX),
            Err(_) => 0,
        },
        Err(_) => 0,
    };
    Some((metadata.len(), modified_ns))
}

fn lock_cache() -> std::sync::MutexGuard<'static, HashMap<PathBuf, CacheEntry>> {
    match css_cache().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn skip_notice(path: &Path, reason: &str) -> String {
    format!("Custom style skipped: {} ({})", path.display(), reason)
}

fn warn_skipped(path: &Path, reason: &str, notices: &mut Vec<String>) {
    log::warn!(
        "kizra-fork: custom style skipped: {} ({})",
        path.display(),
        reason
    );
    notices.push(skip_notice(path, reason));
}

/// Load custom CSS bound to `worktree_root`: only
/// `<root>/.vscode/settings.json` is consulted (no ancestor walk). A `None`
/// root (no containing worktree, or a remote one) yields nothing.
pub fn custom_css_for_preview(
    _base_directory: &Path,
    worktree_root: Option<&Path>,
    _cx: &App,
) -> LoadedCustomCss {
    custom_css_for_preview_in(worktree_root)
}

fn custom_css_for_preview_in(worktree_root: Option<&Path>) -> LoadedCustomCss {
    match worktree_root {
        Some(root) => load_for_root(root),
        None => LoadedCustomCss::none(),
    }
}

fn load_for_root(root: &Path) -> LoadedCustomCss {
    let settings_path = root.join(".vscode/settings.json");
    let cached = {
        let cache = lock_cache();
        cache.get(&settings_path).map(|entry| {
            (
                entry.settings_fingerprint,
                entry.style_fingerprints.clone(),
                entry.css.clone(),
                entry.notices.clone(),
            )
        })
    };
    if let Some((settings_fingerprint, style_fingerprints, css, notices)) = cached
        && settings_fingerprint == fingerprint(&settings_path)
        && style_fingerprints
            .iter()
            .all(|(path, fp)| fingerprint(path) == *fp)
    {
        return LoadedCustomCss {
            css: css.map(|arc| (*arc).clone()),
            notices,
        };
    }

    let (loaded, settings_fingerprint, style_fingerprints) = load_uncached(root, &settings_path);
    {
        let mut cache = lock_cache();
        if !cache.contains_key(&settings_path) && cache.len() >= MAX_CACHE_ENTRIES {
            cache.clear();
        }
        cache.insert(
            settings_path,
            CacheEntry {
                settings_fingerprint,
                style_fingerprints,
                css: loaded.css.clone().map(Arc::new),
                notices: loaded.notices.clone(),
            },
        );
    }
    loaded
}

fn read_bounded(path: &Path, cap: u64) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(cap + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn load_uncached(
    root: &Path,
    settings_path: &Path,
) -> (LoadedCustomCss, Fingerprint, Vec<(PathBuf, Fingerprint)>) {
    let settings_fingerprint = fingerprint(settings_path);
    let mut notices = Vec::new();
    let mut style_fingerprints = Vec::new();

    let metadata = match std::fs::metadata(settings_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (
                LoadedCustomCss::none(),
                settings_fingerprint,
                style_fingerprints,
            );
        }
        Err(_) => {
            warn_skipped(settings_path, "read error", &mut notices);
            return (
                LoadedCustomCss { css: None, notices },
                settings_fingerprint,
                style_fingerprints,
            );
        }
    };
    if !metadata.is_file() {
        warn_skipped(settings_path, "read error", &mut notices);
        return (
            LoadedCustomCss { css: None, notices },
            settings_fingerprint,
            style_fingerprints,
        );
    }
    if metadata.len() > MAX_SETTINGS_BYTES {
        warn_skipped(settings_path, "size limit", &mut notices);
        return (
            LoadedCustomCss { css: None, notices },
            settings_fingerprint,
            style_fingerprints,
        );
    }
    let settings_bytes = match read_bounded(settings_path, MAX_SETTINGS_BYTES) {
        Ok(bytes) if (bytes.len() as u64) <= MAX_SETTINGS_BYTES => bytes,
        Ok(_) => {
            warn_skipped(settings_path, "size limit", &mut notices);
            return (
                LoadedCustomCss { css: None, notices },
                settings_fingerprint,
                style_fingerprints,
            );
        }
        Err(_) => {
            warn_skipped(settings_path, "read error", &mut notices);
            return (
                LoadedCustomCss { css: None, notices },
                settings_fingerprint,
                style_fingerprints,
            );
        }
    };
    let settings_content = match String::from_utf8(settings_bytes) {
        Ok(content) => content,
        Err(_) => {
            warn_skipped(settings_path, "invalid settings.json", &mut notices);
            return (
                LoadedCustomCss { css: None, notices },
                settings_fingerprint,
                style_fingerprints,
            );
        }
    };
    let Some(style_paths) =
        read_markdown_style_paths(&settings_content, settings_path, root, &mut notices)
    else {
        return (
            LoadedCustomCss { css: None, notices },
            settings_fingerprint,
            style_fingerprints,
        );
    };

    let mut rules = Vec::new();
    let mut unsupported_by_path: HashMap<PathBuf, usize> = HashMap::new();
    let mut total_bytes: u64 = 0;

    for (index, path) in style_paths.iter().enumerate() {
        style_fingerprints.push((path.clone(), fingerprint(path)));
        if index >= MAX_STYLE_FILES {
            warn_skipped(path, "file limit", &mut notices);
            continue;
        }
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                warn_skipped(path, "file not found", &mut notices);
                continue;
            }
            Err(_) => {
                warn_skipped(path, "read error", &mut notices);
                continue;
            }
        };
        if !metadata.is_file() {
            warn_skipped(path, "not a regular file", &mut notices);
            continue;
        }
        if metadata.len() > MAX_FILE_BYTES || total_bytes + metadata.len() > MAX_TOTAL_BYTES {
            warn_skipped(path, "size limit", &mut notices);
            continue;
        }
        if !is_inside_root(path, root) {
            warn_skipped(path, "outside workspace", &mut notices);
            continue;
        }
        let bytes = match read_bounded(path, MAX_FILE_BYTES) {
            Ok(bytes) => bytes,
            Err(_) => {
                warn_skipped(path, "read error", &mut notices);
                continue;
            }
        };
        if bytes.len() as u64 > MAX_FILE_BYTES || total_bytes + bytes.len() as u64 > MAX_TOTAL_BYTES
        {
            warn_skipped(path, "size limit", &mut notices);
            continue;
        }
        total_bytes += bytes.len() as u64;
        let content = match String::from_utf8(bytes) {
            Ok(content) => content,
            Err(_) => {
                warn_skipped(path, "not valid UTF-8", &mut notices);
                continue;
            }
        };
        let (mut file_rules, unsupported) = parse_stylesheet(&content, path);
        if unsupported > 0 {
            *unsupported_by_path.entry(path.clone()).or_default() += unsupported;
        }
        rules.append(&mut file_rules);
    }

    let (css, finalize_unsupported) = build_custom_css(rules);
    for (path, count) in finalize_unsupported {
        *unsupported_by_path.entry(path).or_default() += count;
    }
    let mut summary_paths: Vec<&PathBuf> = unsupported_by_path.keys().collect();
    summary_paths.sort();
    for path in summary_paths {
        let count = unsupported_by_path[path];
        log::warn!(
            "kizra-fork: custom style: {} unsupported declarations ignored in {}",
            count,
            path.display()
        );
        notices.push(format!(
            "Custom style: {} unsupported declarations ignored in {}",
            count,
            path.display()
        ));
    }

    let loaded = if style_paths.is_empty() {
        LoadedCustomCss { css: None, notices }
    } else {
        LoadedCustomCss {
            css: Some(css),
            notices,
        }
    };
    (loaded, settings_fingerprint, style_fingerprints)
}

fn is_inside_root(path: &Path, root: &Path) -> bool {
    match (path.canonicalize(), root.canonicalize()) {
        (Ok(canonical_path), Ok(canonical_root)) => canonical_path.starts_with(&canonical_root),
        _ => false,
    }
}

/// Read `"markdown.styles"` from VS Code settings content. VS Code settings
/// allow comments and trailing commas, so the JSON is made lenient first.
fn read_markdown_style_paths(
    content: &str,
    settings_path: &Path,
    root: &Path,
    notices: &mut Vec<String>,
) -> Option<Vec<PathBuf>> {
    let lenient = make_json_lenient(content);
    let parsed: serde_json::Value = match serde_json::from_str(&lenient) {
        Ok(parsed) => parsed,
        Err(_) => {
            warn_skipped(settings_path, "invalid settings.json", notices);
            return None;
        }
    };
    let Some(entries) = parsed.get("markdown.styles").and_then(|v| v.as_array()) else {
        return Some(Vec::new());
    };
    let mut paths = Vec::new();
    for entry in entries {
        let Some(entry_path) = entry.as_str() else {
            continue;
        };
        let path = Path::new(entry_path);
        paths.push(if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        });
    }
    Some(paths)
}

fn make_json_lenient(content: &str) -> String {
    let chars: Vec<char> = content.chars().collect();
    let mut output: Vec<char> = Vec::with_capacity(chars.len());
    let mut index = 0;
    let mut in_string = false;
    while index < chars.len() {
        let character = chars[index];
        if in_string {
            output.push(character);
            if character == '\\' && index + 1 < chars.len() {
                output.push(chars[index + 1]);
                index += 2;
                continue;
            }
            if character == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if character == '"' {
            in_string = true;
            output.push(character);
            index += 1;
        } else if character == '/' && chars.get(index + 1) == Some(&'/') {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
        } else if character == '/' && chars.get(index + 1) == Some(&'*') {
            index += 2;
            while index + 1 < chars.len() && !(chars[index] == '*' && chars[index + 1] == '/') {
                index += 1;
            }
            index = (index + 2).min(chars.len());
        } else if character == '}' || character == ']' {
            if let Some(position) = output.iter().rposition(|c| !c.is_whitespace())
                && output[position] == ','
            {
                output.remove(position);
            }
            output.push(character);
            index += 1;
        } else {
            output.push(character);
            index += 1;
        }
    }
    output.into_iter().collect()
}

// ---------------------------------------------------------------------------
// CSS subset parser
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum CssUnit {
    Px,
    Em,
    Rem,
    Percent,
}

fn parse_css_length(value: &str) -> Option<(f32, CssUnit)> {
    let lower = value.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let (number, unit) = if let Some(rest) = lower.strip_suffix("rem") {
        (rest, CssUnit::Rem)
    } else if let Some(rest) = lower.strip_suffix("px") {
        (rest, CssUnit::Px)
    } else if let Some(rest) = lower.strip_suffix("em") {
        (rest, CssUnit::Em)
    } else if let Some(rest) = lower.strip_suffix('%') {
        (rest, CssUnit::Percent)
    } else {
        (lower.as_str(), CssUnit::Px)
    };
    let number: f32 = number.trim().parse().ok()?;
    if !number.is_finite() {
        return None;
    }
    if unit == CssUnit::Px && number != 0.0 && !lower.ends_with("px") {
        return None;
    }
    Some((number, unit))
}

fn length_to_pixels((number, unit): (f32, CssUnit), em_base: f32, rem_base: f32) -> f32 {
    match unit {
        CssUnit::Px => number,
        CssUnit::Em => number * em_base,
        CssUnit::Rem => number * rem_base,
        CssUnit::Percent => number / 100.0 * em_base,
    }
}

fn root_length_pixels(length: (f32, CssUnit)) -> f32 {
    length_to_pixels(length, ROOT_BASE_PX, ROOT_BASE_PX)
}

fn parse_hex_color(value: &str) -> Option<Hsla> {
    let hex = value.trim().strip_prefix('#')?;
    let parse_byte = |digits: &str| u32::from_str_radix(digits, 16).ok();
    let rgba_value = match hex.len() {
        3 => {
            let mut expanded = String::with_capacity(6);
            for digit in hex.chars() {
                expanded.push(digit);
                expanded.push(digit);
            }
            (parse_byte(&expanded)? << 8) | 0xff
        }
        6 => (parse_byte(hex)? << 8) | 0xff,
        8 => parse_byte(hex)?,
        _ => return None,
    };
    Some(gpui::rgba(rgba_value).into())
}

struct BorderParts {
    width: Option<(f32, CssUnit)>,
    color: Option<Hsla>,
    is_none: bool,
    unsupported_color: bool,
}

fn split_whitespace_paren_aware(value: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for character in value.chars() {
        if let Some(quote_char) = quote {
            current.push(character);
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == quote_char {
                quote = None;
            }
            continue;
        }
        match character {
            '"' | '\'' => {
                quote = Some(character);
                current.push(character);
            }
            '(' => {
                depth += 1;
                current.push(character);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(character);
            }
            _ if character.is_whitespace() && depth == 0 => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(character),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

const BORDER_STYLES: [&str; 10] = [
    "solid", "dashed", "dotted", "double", "groove", "ridge", "inset", "outset", "hidden", "none",
];

fn parse_border_shorthand(value: &str) -> Option<BorderParts> {
    let mut parts = BorderParts {
        width: None,
        color: None,
        is_none: false,
        unsupported_color: false,
    };
    let mut saw_token = false;
    for token in split_whitespace_paren_aware(value) {
        saw_token = true;
        let lower = token.to_ascii_lowercase();
        if lower == "none" || lower == "hidden" {
            parts.is_none = true;
        } else if BORDER_STYLES.contains(&lower.as_str()) {
            // Style keyword other than none: only width/colour can be held.
        } else if lower == "thin" {
            parts.width = Some((1.0, CssUnit::Px));
        } else if lower == "medium" {
            parts.width = Some((3.0, CssUnit::Px));
        } else if lower == "thick" {
            parts.width = Some((5.0, CssUnit::Px));
        } else if token.starts_with('#') {
            parts.color = Some(parse_hex_color(&token)?);
        } else if lower.starts_with("rgb(") || lower.starts_with("rgba(") {
            parts.unsupported_color = true;
        } else if let Some(length) = parse_css_length(&token) {
            if length.1 == CssUnit::Percent {
                return None;
            }
            parts.width = Some(length);
        } else if token.chars().all(|c| c.is_ascii_alphabetic() || c == '-') {
            // Named colour: unsupported, but width/style are kept.
            parts.unsupported_color = true;
        } else {
            return None;
        }
    }
    saw_token.then_some(parts)
}

fn parse_padding_shorthand(value: &str) -> Option<Vec<(f32, CssUnit)>> {
    let mut lengths = Vec::new();
    for token in value.split_whitespace() {
        let length = parse_css_length(token)?;
        if length.1 == CssUnit::Percent {
            return None;
        }
        lengths.push(length);
    }
    (1..=4).contains(&lengths.len()).then_some(lengths)
}

fn parse_line_height(value: &str) -> Option<f32> {
    let value = value.trim();
    if let Some(rest) = value.strip_suffix('%') {
        let percent: f32 = rest.trim().parse().ok()?;
        percent.is_finite().then_some(percent / 100.0)
    } else {
        let multiplier: f32 = value.parse().ok()?;
        multiplier.is_finite().then_some(multiplier)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ValueKind {
    Color,
    FontSize,
    PaddingLength,
    MarginLength,
    LineHeight,
    FontWeight,
    FontFamily,
    Border,
    Padding,
    TextDecoration,
    MaxWidth,
}

fn validate_value(kind: ValueKind, value: &str) -> bool {
    match kind {
        ValueKind::Color => parse_hex_color(value).is_some(),
        ValueKind::FontSize => match parse_css_length(value) {
            Some((number, CssUnit::Px)) => number > 0.0 && number < 200.0,
            Some((number, CssUnit::Em | CssUnit::Rem)) => number > 0.0 && number < 20.0,
            Some((number, CssUnit::Percent)) => number > 0.0 && number < 2000.0,
            None => false,
        },
        ValueKind::PaddingLength => match parse_css_length(value) {
            Some(length) if length.1 != CssUnit::Percent => {
                (0.0..=500.0).contains(&root_length_pixels(length))
            }
            _ => false,
        },
        ValueKind::MarginLength => match parse_css_length(value) {
            Some(length) if length.1 != CssUnit::Percent => {
                (-100.0..=500.0).contains(&root_length_pixels(length))
            }
            _ => false,
        },
        ValueKind::LineHeight => parse_line_height(value).is_some_and(|v| v > 0.0 && v <= 10.0),
        ValueKind::FontWeight => value
            .trim()
            .parse::<f32>()
            .is_ok_and(|weight| (100.0..=900.0).contains(&weight)),
        ValueKind::FontFamily => {
            let value = value.trim();
            !value.is_empty()
                && value.len() <= 200
                && !value.contains('{')
                && !value.contains('}')
                && !value.chars().any(|c| c.is_control())
        }
        ValueKind::Border => match parse_border_shorthand(value) {
            Some(parts) => match parts.width {
                Some(width) => (0.0..=50.0).contains(&root_length_pixels(width)),
                None => true,
            },
            None => false,
        },
        ValueKind::Padding => match parse_padding_shorthand(value) {
            Some(lengths) => lengths
                .iter()
                .all(|length| (0.0..=500.0).contains(&root_length_pixels(*length))),
            None => false,
        },
        ValueKind::TextDecoration => {
            let value = value.trim().to_ascii_lowercase();
            value == "none" || value == "underline"
        }
        ValueKind::MaxWidth => {
            value.trim().eq_ignore_ascii_case("none")
                || matches!(parse_css_length(value), Some((number, CssUnit::Px)) if (0.0..=10_000.0).contains(&number))
        }
    }
}

fn supported_kind(selector: CssSelector, property: &str) -> Option<ValueKind> {
    match selector {
        CssSelector::Body => match property {
            "font-family" => Some(ValueKind::FontFamily),
            "font-size" => Some(ValueKind::FontSize),
            "line-height" => Some(ValueKind::LineHeight),
            "color" => Some(ValueKind::Color),
            "max-width" => Some(ValueKind::MaxWidth),
            "padding-left" | "padding-right" => Some(ValueKind::PaddingLength),
            _ => None,
        },
        CssSelector::Heading(_) => match property {
            "font-size" => Some(ValueKind::FontSize),
            "font-weight" => Some(ValueKind::FontWeight),
            "color" => Some(ValueKind::Color),
            "margin-top" | "margin-bottom" => Some(ValueKind::MarginLength),
            "padding-bottom" => Some(ValueKind::PaddingLength),
            "border-bottom" => Some(ValueKind::Border),
            "border-color" => Some(ValueKind::Color),
            _ => None,
        },
        CssSelector::Paragraph => match property {
            "margin-bottom" => Some(ValueKind::MarginLength),
            "line-height" => Some(ValueKind::LineHeight),
            _ => None,
        },
        CssSelector::InlineCode => match property {
            "font-family" => Some(ValueKind::FontFamily),
            "font-size" => Some(ValueKind::FontSize),
            "color" => Some(ValueKind::Color),
            _ => None,
        },
        CssSelector::Pre | CssSelector::PreCode => match property {
            "background-color" | "border-color" | "color" => Some(ValueKind::Color),
            "border" => Some(ValueKind::Border),
            "border-radius" => Some(ValueKind::PaddingLength),
            "padding" => Some(ValueKind::Padding),
            "font-family" => Some(ValueKind::FontFamily),
            "font-size" => Some(ValueKind::FontSize),
            "line-height" => Some(ValueKind::LineHeight),
            _ => None,
        },
        CssSelector::BlockQuote => match property {
            "border-left" => Some(ValueKind::Border),
            "border-color" => Some(ValueKind::Color),
            _ => None,
        },
        CssSelector::TableCell => match property {
            "padding" => Some(ValueKind::Padding),
            _ => None,
        },
        CssSelector::List => match property {
            "margin-bottom" => Some(ValueKind::MarginLength),
            _ => None,
        },
        CssSelector::ListItem | CssSelector::Image => None,
        CssSelector::Link => match property {
            "color" => Some(ValueKind::Color),
            "text-decoration" => Some(ValueKind::TextDecoration),
            _ => None,
        },
        CssSelector::Rule => match property {
            "border-bottom" => Some(ValueKind::Border),
            "border-color" => Some(ValueKind::Color),
            _ => None,
        },
    }
}

fn selector_for(text: &str) -> Option<CssSelector> {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let normalized = normalized.to_ascii_lowercase();
    match normalized.as_str() {
        "body" | "html" => Some(CssSelector::Body),
        "h1" => Some(CssSelector::Heading(1)),
        "h2" => Some(CssSelector::Heading(2)),
        "h3" => Some(CssSelector::Heading(3)),
        "h4" => Some(CssSelector::Heading(4)),
        "h5" => Some(CssSelector::Heading(5)),
        "h6" => Some(CssSelector::Heading(6)),
        "p" => Some(CssSelector::Paragraph),
        "code" => Some(CssSelector::InlineCode),
        "pre" => Some(CssSelector::Pre),
        "pre code" => Some(CssSelector::PreCode),
        "blockquote" => Some(CssSelector::BlockQuote),
        "table" | "th" | "td" => Some(CssSelector::TableCell),
        "ul" | "ol" => Some(CssSelector::List),
        "li" => Some(CssSelector::ListItem),
        "img" => Some(CssSelector::Image),
        "a" => Some(CssSelector::Link),
        "hr" => Some(CssSelector::Rule),
        _ => None,
    }
}

fn strip_css_comments(content: &str) -> String {
    let chars: Vec<char> = content.chars().collect();
    let mut output = Vec::with_capacity(chars.len());
    let mut index = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    while index < chars.len() {
        let character = chars[index];
        if let Some(quote_char) = quote {
            output.push(character);
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == quote_char {
                quote = None;
            }
            index += 1;
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(character);
            output.push(character);
            index += 1;
        } else if character == '/' && chars.get(index + 1) == Some(&'*') {
            index += 2;
            while index + 1 < chars.len() && !(chars[index] == '*' && chars[index + 1] == '/') {
                index += 1;
            }
            index = (index + 2).min(chars.len());
        } else {
            output.push(character);
            index += 1;
        }
    }
    output.into_iter().collect()
}

fn split_declarations(block: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut current = String::new();
    for character in block.chars() {
        if let Some(quote_char) = quote {
            current.push(character);
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == quote_char {
                quote = None;
            }
            continue;
        }
        match character {
            '"' | '\'' => {
                quote = Some(character);
                current.push(character);
            }
            '(' => {
                depth += 1;
                current.push(character);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(character);
            }
            ';' if depth == 0 => parts.push(std::mem::take(&mut current)),
            _ => current.push(character),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current);
    }
    parts
}

fn split_selector_list(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut current = String::new();
    for character in text.chars() {
        if let Some(quote_char) = quote {
            current.push(character);
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == quote_char {
                quote = None;
            }
            continue;
        }
        match character {
            '"' | '\'' => {
                quote = Some(character);
                current.push(character);
            }
            '(' => {
                depth += 1;
                current.push(character);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(character);
            }
            ',' if depth == 0 => parts.push(std::mem::take(&mut current)),
            _ => current.push(character),
        }
    }
    parts.push(current);
    parts
}

fn parse_stylesheet(content: &str, source_path: &Path) -> (Vec<CssRule>, usize) {
    let stripped = strip_css_comments(content);
    let chars: Vec<char> = stripped.chars().collect();
    let mut rules = Vec::new();
    let mut unsupported = 0usize;
    let mut index = 0;

    while index < chars.len() {
        while index < chars.len() && chars[index].is_whitespace() {
            index += 1;
        }
        if index >= chars.len() {
            break;
        }
        if chars[index] == '@' {
            // At-rules (@import, @media, @font-face, ...) are rejected whole.
            // Quoted strings are respected so a ';' or brace inside a string
            // neither ends nor nests the at-rule.
            unsupported += 1;
            let mut brace_depth = 0usize;
            let mut quote: Option<char> = None;
            let mut escaped = false;
            while index < chars.len() {
                let character = chars[index];
                if let Some(quote_char) = quote {
                    if escaped {
                        escaped = false;
                    } else if character == '\\' {
                        escaped = true;
                    } else if character == quote_char {
                        quote = None;
                    }
                    index += 1;
                    continue;
                }
                match character {
                    '"' | '\'' => {
                        quote = Some(character);
                        index += 1;
                    }
                    ';' if brace_depth == 0 => {
                        index += 1;
                        break;
                    }
                    '{' => {
                        brace_depth += 1;
                        index += 1;
                    }
                    '}' => {
                        brace_depth = brace_depth.saturating_sub(1);
                        index += 1;
                        if brace_depth == 0 {
                            break;
                        }
                    }
                    _ => index += 1,
                }
            }
            continue;
        }

        let selector_start = index;
        let mut quote: Option<char> = None;
        let mut escaped = false;
        while index < chars.len() {
            let character = chars[index];
            if let Some(quote_char) = quote {
                if escaped {
                    escaped = false;
                } else if character == '\\' {
                    escaped = true;
                } else if character == quote_char {
                    quote = None;
                }
                index += 1;
                continue;
            }
            match character {
                '"' | '\'' => {
                    quote = Some(character);
                    index += 1;
                }
                '{' | ';' | '}' => break,
                _ => index += 1,
            }
        }
        if index >= chars.len() {
            break;
        }
        if chars[index] != '{' {
            index += 1;
            continue;
        }
        let selector_text: String = chars[selector_start..index].iter().collect();
        index += 1; // consume '{'
        let block_start = index;
        let mut brace_depth = 1usize;
        let mut quote: Option<char> = None;
        let mut escaped = false;
        while index < chars.len() && brace_depth > 0 {
            let character = chars[index];
            if let Some(quote_char) = quote {
                if escaped {
                    escaped = false;
                } else if character == '\\' {
                    escaped = true;
                } else if character == quote_char {
                    quote = None;
                }
                index += 1;
                continue;
            }
            match character {
                '"' | '\'' => {
                    quote = Some(character);
                    index += 1;
                }
                '{' => {
                    brace_depth += 1;
                    index += 1;
                }
                '}' => {
                    brace_depth -= 1;
                    if brace_depth > 0 {
                        index += 1;
                    }
                }
                _ => index += 1,
            }
        }
        let block: String = chars[block_start..index].iter().collect();
        if index < chars.len() {
            index += 1; // consume '}'
        }

        let raw_declarations = split_declarations(&block);
        for selector_part in split_selector_list(&selector_text) {
            let selector_text_part = selector_part.trim();
            if selector_text_part.is_empty() {
                unsupported += raw_declarations.len().max(1);
                continue;
            }
            let Some(selector) = selector_for(selector_text_part) else {
                unsupported += raw_declarations.len().max(1);
                continue;
            };
            let mut declarations = Vec::new();
            for raw in &raw_declarations {
                if raw.trim().is_empty() {
                    continue;
                }
                let Some((property, value)) = raw.split_once(':') else {
                    unsupported += 1;
                    continue;
                };
                let property = property.trim().to_ascii_lowercase();
                let value = value.trim().to_string();
                let lower_value = value.to_ascii_lowercase();
                if property.starts_with("--")
                    || lower_value.contains("!important")
                    || lower_value.contains("url(")
                    || lower_value.contains("var(")
                {
                    unsupported += 1;
                    continue;
                }
                let Some(kind) = supported_kind(selector, &property) else {
                    unsupported += 1;
                    continue;
                };
                if !validate_value(kind, &value) {
                    unsupported += 1;
                    continue;
                }
                declarations.push(CssDeclaration { property, value });
            }
            if !declarations.is_empty() {
                rules.push(CssRule {
                    selector,
                    declarations,
                    source_path: source_path.to_path_buf(),
                });
            }
        }
    }

    (rules, unsupported)
}

// ---------------------------------------------------------------------------
// Finalize: cross-rule semantics the parser cannot decide per declaration
// ---------------------------------------------------------------------------

fn compute_body_font_size_px(rules: &[CssRule]) -> Option<f32> {
    let mut result = None;
    for rule in rules
        .iter()
        .filter(|rule| rule.selector == CssSelector::Body)
    {
        for declaration in &rule.declarations {
            if declaration.property == "font-size"
                && let Some((number, unit)) = parse_css_length(&declaration.value)
            {
                result = Some(match unit {
                    CssUnit::Px => number,
                    CssUnit::Em | CssUnit::Rem => number * ROOT_BASE_PX,
                    CssUnit::Percent => number / 100.0 * ROOT_BASE_PX,
                });
            }
        }
    }
    result
}

fn max_width_override_from(rules: &[CssRule]) -> Option<Option<f32>> {
    let mut result = None;
    for rule in rules
        .iter()
        .filter(|rule| rule.selector == CssSelector::Body)
    {
        for declaration in &rule.declarations {
            if declaration.property == "max-width" {
                // Only `none` or a px length form an override. Any other
                // value (unreachable after parse validation) must not be
                // read as CSS `none`: it clears the override instead.
                result = if declaration.value.trim().eq_ignore_ascii_case("none") {
                    Some(None)
                } else {
                    match parse_css_length(&declaration.value) {
                        Some((number, CssUnit::Px)) => Some(Some(number)),
                        _ => None,
                    }
                };
            }
        }
    }
    result
}

fn padding_is_symmetric(lengths: &[(f32, CssUnit)], em_base: f32, rem_base: f32) -> bool {
    let pixels: Vec<f32> = lengths
        .iter()
        .map(|length| length_to_pixels(*length, em_base, rem_base))
        .collect();
    let (top, right, bottom, left) = match pixels.as_slice() {
        [only] => (*only, *only, *only, *only),
        [vertical, horizontal] => (*vertical, *horizontal, *vertical, *horizontal),
        [top, horizontal, bottom] => (*top, *horizontal, *bottom, *horizontal),
        [top, right, bottom, left] => (*top, *right, *bottom, *left),
        _ => return false,
    };
    let close = |a: f32, b: f32| (a - b).abs() < 0.01;
    close(top, bottom) && close(left, right)
}

/// Strip or count declarations whose meaning depends on other rules:
/// disagreeing per-level heading values for the shared heading fields,
/// asymmetric table padding, blockquote/hr border widths (no field exists;
/// the border is a hardcoded `border_l_4` upstream) and `none` borders where
/// no width field exists, and unsupported (named/rgb) border colours.
/// Returns unsupported counts keyed by source path.
fn finalize_rules(
    rules: &mut Vec<CssRule>,
    em_base: f32,
    rem_base: f32,
) -> HashMap<PathBuf, usize> {
    let mut unsupported: HashMap<PathBuf, usize> = HashMap::new();
    let mut add = |path: &Path, count: usize| {
        *unsupported.entry(path.to_path_buf()).or_default() += count;
    };

    // Heading margin/padding/border live on one shared StyleRefinement
    // (TextStyleRefinement has no margin/padding fields), so per-level
    // values apply only when every level that sets a property agrees.
    const SHARED_HEADING_PROPERTIES: [&str; 5] = [
        "margin-top",
        "margin-bottom",
        "padding-bottom",
        "border-bottom",
        "border-color",
    ];
    let mut heading_values: HashMap<String, HashSet<String>> = HashMap::new();
    for rule in rules.iter() {
        if let CssSelector::Heading(_) = rule.selector {
            for declaration in &rule.declarations {
                if SHARED_HEADING_PROPERTIES.contains(&declaration.property.as_str()) {
                    heading_values
                        .entry(declaration.property.clone())
                        .or_default()
                        .insert(declaration.value.trim().to_ascii_lowercase());
                }
            }
        }
    }
    let disagreed: HashSet<String> = heading_values
        .iter()
        .filter_map(|(property, values)| (values.len() > 1).then_some(property.clone()))
        .collect();

    for rule in rules.iter_mut() {
        let mut kept = Vec::with_capacity(rule.declarations.len());
        for declaration in std::mem::take(&mut rule.declarations) {
            let property = declaration.property.as_str();
            let mut stripped = false;
            if let CssSelector::Heading(_) = rule.selector
                && disagreed.contains(property)
            {
                add(&rule.source_path, 1);
                stripped = true;
            }
            if !stripped && rule.selector == CssSelector::TableCell && property == "padding" {
                let symmetric = parse_padding_shorthand(&declaration.value)
                    .is_some_and(|lengths| padding_is_symmetric(&lengths, em_base, rem_base));
                if !symmetric {
                    add(&rule.source_path, 1);
                    stripped = true;
                }
            }
            if !stripped {
                match (rule.selector, property) {
                    (CssSelector::BlockQuote, "border-left")
                    | (CssSelector::Rule, "border-bottom") => {
                        match parse_border_shorthand(&declaration.value) {
                            Some(parts) if parts.is_none => {
                                add(&rule.source_path, 1);
                                stripped = true;
                            }
                            Some(parts) => {
                                if parts.width.is_some() {
                                    add(&rule.source_path, 1);
                                }
                                if parts.unsupported_color {
                                    add(&rule.source_path, 1);
                                }
                            }
                            None => {
                                add(&rule.source_path, 1);
                                stripped = true;
                            }
                        }
                    }
                    (CssSelector::Heading(_), "border-bottom")
                    | (CssSelector::Pre, "border")
                    | (CssSelector::PreCode, "border") => {
                        if parse_border_shorthand(&declaration.value)
                            .is_some_and(|parts| parts.unsupported_color)
                        {
                            add(&rule.source_path, 1);
                        }
                    }
                    _ => {}
                }
            }
            if !stripped {
                kept.push(declaration);
            }
        }
        rule.declarations = kept;
    }
    rules.retain(|rule| !rule.declarations.is_empty());
    unsupported
}

fn build_custom_css(mut rules: Vec<CssRule>) -> (CustomCss, HashMap<PathBuf, usize>) {
    let body_font_size_px = compute_body_font_size_px(&rules);
    let base = body_font_size_px.unwrap_or(ROOT_BASE_PX);
    let unsupported = finalize_rules(&mut rules, base, base);
    let max_width_override = max_width_override_from(&rules);
    let (body_rules, rules): (Vec<CssRule>, Vec<CssRule>) = rules
        .into_iter()
        .partition(|rule| rule.selector == CssSelector::Body);
    (
        CustomCss {
            body_rules,
            rules,
            max_width_override,
            body_font_size_px,
        },
        unsupported,
    )
}

// ---------------------------------------------------------------------------
// Applying to MarkdownStyle
// ---------------------------------------------------------------------------

const SYSTEM_FONT_TOKENS: [&str; 3] = ["system-ui", "-apple-system", "blinkmacsystemfont"];
const MONO_FONT_TOKENS: [&str; 8] = [
    "monospace",
    "ui-monospace",
    "sfmono-regular",
    "menlo",
    "consolas",
    "courier new",
    "dejavu sans mono",
    "liberation mono",
];

fn resolve_font_family(value: &str) -> String {
    let tokens: Vec<String> = value
        .split(',')
        .map(|token| {
            token
                .trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .trim()
                .to_string()
        })
        .collect();
    // The first exact generic alias in the stack wins, so a system stack
    // resolves to the UI font and a mono stack to the editor mono font.
    for token in &tokens {
        let lower = token.to_ascii_lowercase();
        if SYSTEM_FONT_TOKENS.contains(&lower.as_str()) {
            return ".SystemUIFont".to_string();
        }
        if MONO_FONT_TOKENS.contains(&lower.as_str()) {
            return ".ZedMono".to_string();
        }
    }
    tokens.first().cloned().unwrap_or_default()
}

fn font_size_absolute(value: &str, em_base: f32, rem_base: f32) -> Option<AbsoluteLength> {
    let length = parse_css_length(value)?;
    Some(AbsoluteLength::Pixels(px(length_to_pixels(
        length, em_base, rem_base,
    ))))
}

fn length_pixels(value: &str, em_base: f32, rem_base: f32) -> Option<f32> {
    parse_css_length(value).map(|length| length_to_pixels(length, em_base, rem_base))
}

fn heading_level_refinement<'a>(
    style: &'a mut MarkdownStyle,
    level: u8,
) -> &'a mut TextStyleRefinement {
    let levels = style
        .heading_level_styles
        .get_or_insert_with(HeadingLevelStyles::default);
    let slot = match level {
        1 => &mut levels.h1,
        2 => &mut levels.h2,
        3 => &mut levels.h3,
        4 => &mut levels.h4,
        5 => &mut levels.h5,
        _ => &mut levels.h6,
    };
    slot.get_or_insert_with(TextStyleRefinement::default)
}

fn apply_padding_shorthand(
    padding: &mut EdgesRefinement<DefiniteLength>,
    lengths: &[(f32, CssUnit)],
    em_base: f32,
    rem_base: f32,
) {
    let pixels: Vec<f32> = lengths
        .iter()
        .map(|length| length_to_pixels(*length, em_base, rem_base))
        .collect();
    let edge = |value: f32| Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(value))));
    let (top, right, bottom, left) = match pixels.as_slice() {
        [only] => (*only, *only, *only, *only),
        [vertical, horizontal] => (*vertical, *horizontal, *vertical, *horizontal),
        [top, horizontal, bottom] => (*top, *horizontal, *bottom, *horizontal),
        [top, right, bottom, left] => (*top, *right, *bottom, *left),
        _ => return,
    };
    padding.top = edge(top);
    padding.right = edge(right);
    padding.bottom = edge(bottom);
    padding.left = edge(left);
}

fn apply_border_widths(border_widths: &mut EdgesRefinement<AbsoluteLength>, width_px: f32) {
    let edge = Some(AbsoluteLength::Pixels(px(width_px)));
    border_widths.top = edge;
    border_widths.right = edge;
    border_widths.bottom = edge;
    border_widths.left = edge;
}

fn current_padding_px(padding: Option<DefiniteLength>, rem_base: f32) -> f32 {
    match padding {
        Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(pixels))) => pixels.0,
        Some(DefiniteLength::Absolute(AbsoluteLength::Rems(rems_value))) => rems_value.0 * rem_base,
        Some(DefiniteLength::Fraction(fraction)) => fraction * rem_base,
        None => 0.0,
    }
}

/// Apply parsed custom CSS on top of `style`: body/html rules first, then the
/// remaining rules in source order (spec section 4.3 inheritance order).
pub fn apply_custom_css(style: &mut MarkdownStyle, css: &CustomCss) {
    let em_base = css.body_font_size_px.unwrap_or(ROOT_BASE_PX);
    let rem_base = em_base;
    for rule in css.body_rules.iter().chain(css.rules.iter()) {
        for declaration in &rule.declarations {
            apply_declaration(style, rule.selector, declaration, em_base, rem_base);
        }
    }
}

fn apply_declaration(
    style: &mut MarkdownStyle,
    selector: CssSelector,
    declaration: &CssDeclaration,
    em_base: f32,
    rem_base: f32,
) {
    let property = declaration.property.as_str();
    let value = declaration.value.as_str();
    match selector {
        CssSelector::Body => match property {
            "font-family" => {
                let family = resolve_font_family(value);
                style.base_text_style.font_family = family.clone().into();
                style.container_style.text.font_family = Some(family.into());
            }
            "font-size" => {
                if let Some(font_size) = font_size_absolute(value, em_base, rem_base) {
                    style.container_style.text.font_size =
                        Some(Length::Definite(DefiniteLength::Absolute(font_size)));
                    style.base_text_style.font_size = font_size;
                }
            }
            "line-height" => {
                if let Some(multiplier) = parse_line_height(value) {
                    style.base_text_style.line_height = relative(multiplier);
                    style.paragraph_line_height = relative(multiplier);
                }
            }
            "color" => {
                if let Some(color) = parse_hex_color(value) {
                    style.base_text_style.color = color;
                    style.container_style.text.color = Some(color);
                }
            }
            // max-width is recorded on CustomCss at load time and applied by
            // the preview shell (spec section 5), not via MarkdownStyle.
            "max-width" => {}
            "padding-left" => {
                if let Some(padding) = length_pixels(value, em_base, rem_base) {
                    let current = current_padding_px(style.container_style.padding.left, rem_base);
                    style.container_style.padding.left = Some(DefiniteLength::Absolute(
                        AbsoluteLength::Pixels(px(current + padding)),
                    ));
                }
            }
            "padding-right" => {
                if let Some(padding) = length_pixels(value, em_base, rem_base) {
                    let current = current_padding_px(style.container_style.padding.right, rem_base);
                    style.container_style.padding.right = Some(DefiniteLength::Absolute(
                        AbsoluteLength::Pixels(px(current + padding)),
                    ));
                }
            }
            _ => {}
        },
        CssSelector::Heading(level) => match property {
            "font-size" => {
                if let Some(font_size) = font_size_absolute(value, em_base, rem_base) {
                    heading_level_refinement(style, level).font_size =
                        Some(Length::Definite(DefiniteLength::Absolute(font_size)));
                }
            }
            "font-weight" => {
                if let Ok(weight) = value.trim().parse::<f32>() {
                    heading_level_refinement(style, level).font_weight = Some(FontWeight(weight));
                }
            }
            "color" => {
                if let Some(color) = parse_hex_color(value) {
                    heading_level_refinement(style, level).color = Some(color);
                }
            }
            // finalize_rules applies these only when every level that sets
            // the property agrees; the value then lands on the shared field.
            "margin-top" => {
                if let Some(margin) = length_pixels(value, em_base, rem_base) {
                    style.heading.margin.top = Some(Length::Definite(px(margin).into()));
                }
            }
            "margin-bottom" => {
                if let Some(margin) = length_pixels(value, em_base, rem_base) {
                    style.heading.margin.bottom = Some(Length::Definite(px(margin).into()));
                }
            }
            "padding-bottom" => {
                if let Some(padding) = length_pixels(value, em_base, rem_base) {
                    style.heading.padding.bottom = Some(DefiniteLength::Absolute(
                        AbsoluteLength::Pixels(px(padding)),
                    ));
                }
            }
            "border-bottom" => {
                if let Some(parts) = parse_border_shorthand(value) {
                    if let Some(color) = parts.color {
                        style.heading_border_color = Some(color);
                        style.heading.border_color = Some(color);
                    }
                    if parts.is_none {
                        style.heading.border_widths.bottom = Some(AbsoluteLength::Pixels(px(0.)));
                    } else if let Some(width) = parts.width {
                        let width_px = length_to_pixels(width, em_base, rem_base);
                        style.heading.border_widths.bottom =
                            Some(AbsoluteLength::Pixels(px(width_px)));
                    }
                }
            }
            "border-color" => {
                if let Some(color) = parse_hex_color(value) {
                    style.heading_border_color = Some(color);
                    style.heading.border_color = Some(color);
                }
            }
            _ => {}
        },
        CssSelector::Paragraph => match property {
            "margin-bottom" => {
                if let Some(margin) = length_pixels(value, em_base, rem_base) {
                    style.paragraph_spacing = px(margin);
                }
            }
            "line-height" => {
                if let Some(multiplier) = parse_line_height(value) {
                    style.paragraph_line_height = relative(multiplier);
                }
            }
            _ => {}
        },
        CssSelector::InlineCode => match property {
            "font-family" => {
                style.inline_code.font_family = Some(resolve_font_family(value).into());
            }
            "font-size" => {
                if let Some(font_size) = font_size_absolute(value, em_base, rem_base) {
                    style.inline_code.font_size =
                        Some(Length::Definite(DefiniteLength::Absolute(font_size)));
                }
            }
            "color" => {
                if let Some(color) = parse_hex_color(value) {
                    style.inline_code.color = Some(color);
                }
            }
            _ => {}
        },
        CssSelector::Pre | CssSelector::PreCode => match property {
            "background-color" => {
                if let Some(color) = parse_hex_color(value) {
                    style.code_block.background = Some(color.into());
                }
            }
            "border-color" => {
                if let Some(color) = parse_hex_color(value) {
                    style.code_block.border_color = Some(color);
                }
            }
            "color" => {
                if let Some(color) = parse_hex_color(value) {
                    style.code_block.text.color = Some(color);
                }
            }
            "border" => {
                if let Some(parts) = parse_border_shorthand(value) {
                    if let Some(color) = parts.color {
                        style.code_block.border_color = Some(color);
                    }
                    if parts.is_none {
                        apply_border_widths(&mut style.code_block.border_widths, 0.0);
                    } else if let Some(width) = parts.width {
                        let width_px = length_to_pixels(width, em_base, rem_base);
                        apply_border_widths(&mut style.code_block.border_widths, width_px);
                        style.code_block.border_style = Some(gpui::BorderStyle::Solid);
                    }
                }
            }
            "border-radius" => {
                if let Some(radius) = length_pixels(value, em_base, rem_base) {
                    let corner = Some(AbsoluteLength::Pixels(px(radius)));
                    style.code_block.corner_radii.top_left = corner;
                    style.code_block.corner_radii.top_right = corner;
                    style.code_block.corner_radii.bottom_left = corner;
                    style.code_block.corner_radii.bottom_right = corner;
                }
            }
            "padding" => {
                if let Some(lengths) = parse_padding_shorthand(value) {
                    apply_padding_shorthand(
                        &mut style.code_block.padding,
                        &lengths,
                        em_base,
                        rem_base,
                    );
                }
            }
            "font-family" => {
                style.code_block.text.font_family = Some(resolve_font_family(value).into());
            }
            "font-size" => {
                if let Some(font_size) = font_size_absolute(value, em_base, rem_base) {
                    style.code_block.text.font_size =
                        Some(Length::Definite(DefiniteLength::Absolute(font_size)));
                }
            }
            "line-height" => {
                if let Some(multiplier) = parse_line_height(value) {
                    style.code_block.text.line_height = Some(relative(multiplier));
                }
            }
            _ => {}
        },
        CssSelector::BlockQuote => match property {
            // Only the colour maps: MarkdownStyle has no blockquote border
            // width field (the border is a hardcoded border_l_4 upstream);
            // finalize_rules counts width/none declarations as unsupported.
            "border-left" => {
                if let Some(parts) = parse_border_shorthand(value) {
                    if let Some(color) = parts.color {
                        style.block_quote_border_color = color;
                    }
                }
            }
            "border-color" => {
                if let Some(color) = parse_hex_color(value) {
                    style.block_quote_border_color = color;
                }
            }
            _ => {}
        },
        CssSelector::TableCell => {
            if property == "padding"
                && let Some(lengths) = parse_padding_shorthand(value)
                && let Some(vertical) = lengths.first().copied()
            {
                // finalize_rules guarantees symmetry; CSS 5px 10px is
                // vertical horizontal and the style stores
                // point(horizontal, vertical).
                let horizontal = lengths.get(1).copied().unwrap_or(vertical);
                style.table_cell_padding = point(
                    px(length_to_pixels(horizontal, em_base, rem_base)),
                    px(length_to_pixels(vertical, em_base, rem_base)),
                );
            }
        }
        CssSelector::List => {
            if property == "margin-bottom"
                && let Some(margin) = length_pixels(value, em_base, rem_base)
            {
                style.list_spacing = px(margin);
            }
        }
        CssSelector::ListItem | CssSelector::Image => {}
        CssSelector::Link => match property {
            "color" => {
                if let Some(color) = parse_hex_color(value) {
                    style.link.color = Some(color);
                    if let Some(underline) = style.link.underline.as_mut() {
                        underline.color = Some(color);
                    }
                }
            }
            "text-decoration" => {
                let decoration = value.trim().to_ascii_lowercase();
                if decoration == "none" {
                    style.link.underline = Some(UnderlineStyle {
                        thickness: px(0.),
                        color: None,
                        wavy: false,
                    });
                } else if decoration == "underline" {
                    let color = style
                        .link
                        .underline
                        .as_ref()
                        .and_then(|underline| underline.color)
                        .or(style.link.color);
                    style.link.underline = Some(UnderlineStyle {
                        thickness: px(1.),
                        color,
                        wavy: false,
                    });
                }
            }
            _ => {}
        },
        CssSelector::Rule => match property {
            "border-bottom" => {
                if let Some(parts) = parse_border_shorthand(value) {
                    if let Some(color) = parts.color {
                        style.rule_color = color;
                    }
                }
            }
            "border-color" => {
                if let Some(color) = parse_hex_color(value) {
                    style.rule_color = color;
                }
            }
            _ => {}
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn build(css: &str) -> (CustomCss, HashMap<PathBuf, usize>) {
        let (rules, unsupported) = parse_stylesheet(css, Path::new("test.css"));
        assert_eq!(unsupported, 0, "unexpected unsupported declarations");
        build_custom_css(rules)
    }

    fn apply(css: &str) -> MarkdownStyle {
        let (custom_css, _) = build(css);
        let mut style = MarkdownStyle::default();
        apply_custom_css(&mut style, &custom_css);
        style
    }

    fn color(hex: u32) -> Hsla {
        gpui::rgba(hex).into()
    }

    fn px_length(value: f32) -> Length {
        Length::Definite(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(value))))
    }

    #[test]
    fn test_body_mappings() {
        let style = apply(
            "body { color: #112233; font-size: 18px; line-height: 1.8; \
             padding-left: 30px; padding-right: 2em; }",
        );
        assert_eq!(style.base_text_style.color, color(0x112233ff));
        assert_eq!(style.base_text_style.font_size, px(18.).into());
        assert_eq!(style.base_text_style.line_height, relative(1.8));
        assert_eq!(style.paragraph_line_height, relative(1.8));
        assert_eq!(
            style.container_style.padding.left,
            Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(30.))))
        );
        // em resolves against the body font size recorded from the CSS (18px).
        assert_eq!(
            style.container_style.padding.right,
            Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(36.))))
        );
    }

    #[test]
    fn test_body_padding_is_additive() {
        let (custom_css, _) = build("body { padding-left: 5px; }");
        let mut style = MarkdownStyle::default();
        style.container_style.padding.left =
            Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(10.))));
        apply_custom_css(&mut style, &custom_css);
        assert_eq!(
            style.container_style.padding.left,
            Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(15.))))
        );
    }

    #[test]
    fn test_body_max_width_override() {
        let (custom_css, _) = build("body { max-width: 900px; }");
        assert_eq!(custom_css.max_width_override, Some(Some(900.0)));
        let (custom_css, _) = build("body { max-width: none; }");
        assert_eq!(custom_css.max_width_override, Some(None));
        let (custom_css, _) = build("body { max-width: NONE; }");
        assert_eq!(custom_css.max_width_override, Some(None));
        let (custom_css, _) = build("p { margin-bottom: 1px; }");
        assert_eq!(custom_css.max_width_override, None);
    }

    #[test]
    fn test_em_uses_body_base_and_rem_uses_root_base() {
        let style =
            apply("body { font-size: 20px; } h1 { font-size: 2em; } h2 { font-size: 2rem; }");
        let levels = style.heading_level_styles.as_ref().expect("levels");
        assert_eq!(
            levels.h1.as_ref().expect("h1").font_size,
            Some(px_length(40.))
        );
        // rem base is the body font size too (root = body px or 14).
        assert_eq!(
            levels.h2.as_ref().expect("h2").font_size,
            Some(px_length(40.))
        );
        // Body font-size in em is relative to the 14px root, once.
        let (custom_css, _) = build("body { font-size: 1.5em; } h1 { font-size: 2em; }");
        assert_eq!(custom_css.body_font_size_px, Some(21.0));
    }

    #[test]
    fn test_heading_mappings() {
        let style =
            apply("h1 { font-size: 35px; font-weight: 700; color: #ff0000; margin-top: 4px; }");
        let levels = style.heading_level_styles.as_ref().expect("levels");
        let h1 = levels.h1.as_ref().expect("h1");
        assert_eq!(h1.font_size, Some(px_length(35.)));
        assert_eq!(h1.font_weight, Some(FontWeight(700.0)));
        assert_eq!(h1.color, Some(color(0xff0000ff)));
        assert_eq!(
            style.heading.margin.top,
            Some(Length::Definite(px(4.).into()))
        );
    }

    #[test]
    fn test_heading_shared_values_require_agreement() {
        let (custom_css, extras) =
            build("h1 { margin-top: 4px; } h2 { margin-top: 8px; } h3 { margin-bottom: 6px; }");
        // margin-top disagrees across levels: both declarations are
        // unsupported and the shared margin stays untouched; margin-bottom
        // is set by one level only and applies.
        assert_eq!(extras.values().sum::<usize>(), 2);
        let mut style = MarkdownStyle::default();
        apply_custom_css(&mut style, &custom_css);
        assert_eq!(style.heading.margin.top, None);
        assert_eq!(
            style.heading.margin.bottom,
            Some(Length::Definite(px(6.).into()))
        );

        let style = apply("h1 { margin-top: 4px; } h2 { margin-top: 4px; }");
        assert_eq!(
            style.heading.margin.top,
            Some(Length::Definite(px(4.).into()))
        );
    }

    #[test]
    fn test_body_rules_apply_before_other_rules() {
        // Source order puts the paragraph rule first, but body rules apply
        // first, so the paragraph line-height wins in the end.
        let style = apply("p { line-height: 2; } body { line-height: 1.5; }");
        assert_eq!(style.paragraph_line_height, relative(2.0));
    }

    #[test]
    fn test_paragraph_and_list_mappings() {
        let style = apply("p { margin-bottom: 20px; line-height: 2; } ul { margin-bottom: 12px; }");
        assert_eq!(style.paragraph_spacing, px(20.));
        assert_eq!(style.paragraph_line_height, relative(2.0));
        assert_eq!(style.list_spacing, px(12.));
    }

    #[test]
    fn test_code_and_pre_mappings() {
        let style = apply(
            "code { color: #00ff00; font-size: 0.5rem; } \
             pre { background-color: #101010; padding: 8px 16px; border-radius: 4px; \
                   border: 1px solid #222222; } \
             pre code { color: #eeeeee; line-height: 1.4; }",
        );
        assert_eq!(style.inline_code.color, Some(color(0x00ff00ff)));
        assert_eq!(style.inline_code.font_size, Some(px_length(7.)));
        assert_eq!(style.code_block.background, Some(color(0x101010ff).into()));
        assert_eq!(
            style.code_block.padding.top,
            Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(8.))))
        );
        assert_eq!(
            style.code_block.padding.left,
            Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(16.))))
        );
        assert_eq!(
            style.code_block.corner_radii.top_left,
            Some(AbsoluteLength::Pixels(px(4.)))
        );
        assert_eq!(
            style.code_block.border_widths.top,
            Some(AbsoluteLength::Pixels(px(1.)))
        );
        assert_eq!(style.code_block.text.color, Some(color(0xeeeeeeff)));
        assert_eq!(style.code_block.text.line_height, Some(relative(1.4)));
    }

    #[test]
    fn test_blockquote_table_link_rule_mappings() {
        let style = apply(
            "blockquote { border-left: solid #445566; } \
             td { padding: 5px 10px; } \
             a { color: #0000ff; text-decoration: none; } \
             hr { border-bottom: solid #778899; }",
        );
        assert_eq!(style.block_quote_border_color, color(0x445566ff));
        assert_eq!(style.table_cell_padding, point(px(10.), px(5.)));
        assert_eq!(style.link.color, Some(color(0x0000ffff)));
        assert_eq!(style.link.underline.expect("underline").thickness, px(0.));
        assert_eq!(style.rule_color, color(0x778899ff));
    }

    #[test]
    fn test_blockquote_border_width_counted_but_color_applies() {
        let (custom_css, extras) = build("blockquote { border-left: 5px solid #445566; }");
        assert_eq!(extras.values().sum::<usize>(), 1);
        let mut style = MarkdownStyle::default();
        apply_custom_css(&mut style, &custom_css);
        assert_eq!(style.block_quote_border_color, color(0x445566ff));
    }

    #[test]
    fn test_border_shorthand_keywords_and_unsupported_color() {
        // thin/medium/thick widths; rgb() colour is unsupported but the
        // width still applies.
        let (custom_css, extras) = build("pre { border: thick dashed rgb(1,2,3); }");
        assert_eq!(extras.values().sum::<usize>(), 1);
        let mut style = MarkdownStyle::default();
        apply_custom_css(&mut style, &custom_css);
        assert_eq!(
            style.code_block.border_widths.top,
            Some(AbsoluteLength::Pixels(px(5.)))
        );
        assert_eq!(style.code_block.border_color, None);

        let style = apply("pre { border: none; }");
        assert_eq!(
            style.code_block.border_widths.top,
            Some(AbsoluteLength::Pixels(px(0.)))
        );

        // Named colour in a shorthand: colour unsupported, width kept.
        let (custom_css, extras) = build("hr { border-bottom: 2px solid red; }");
        assert_eq!(extras.values().sum::<usize>(), 2);
        let mut style = MarkdownStyle::default();
        apply_custom_css(&mut style, &custom_css);
        assert_eq!(style.rule_color, Hsla::default());
    }

    #[test]
    fn test_table_padding_requires_symmetry() {
        let (custom_css, extras) = build("td { padding: 1px 2px 3px 4px; }");
        assert_eq!(extras.values().sum::<usize>(), 1);
        let mut style = MarkdownStyle::default();
        apply_custom_css(&mut style, &custom_css);
        assert_eq!(style.table_cell_padding, point(px(4.), px(2.)));

        let style = apply("td { padding: 1px 2px 1px 2px; }");
        assert_eq!(style.table_cell_padding, point(px(2.), px(1.)));
    }

    #[test]
    fn test_link_color_syncs_underline_color() {
        let (custom_css, _) = build("a { color: #112233; }");
        let mut style = MarkdownStyle::default();
        style.link.underline = Some(UnderlineStyle {
            thickness: px(1.),
            color: Some(color(0x999999ff)),
            wavy: false,
        });
        apply_custom_css(&mut style, &custom_css);
        assert_eq!(
            style.link.underline.expect("underline").color,
            Some(color(0x112233ff))
        );

        let style = apply("a { text-decoration: NONE; }");
        assert_eq!(style.link.underline.expect("underline").thickness, px(0.));
    }

    #[test]
    fn test_hex_color_variants_and_rejections() {
        assert_eq!(parse_hex_color("#abc"), Some(color(0xaabbccff)));
        assert_eq!(parse_hex_color("#aabbcc"), Some(color(0xaabbccff)));
        assert_eq!(parse_hex_color("#aabbccdd"), Some(color(0xaabbccdd)));
        assert_eq!(parse_hex_color("red"), None);
        assert_eq!(parse_hex_color("rgba(1,2,3,0.5)"), None);
        assert_eq!(parse_hex_color("#abcd"), None);
    }

    #[test]
    fn test_length_units_and_clamps() {
        assert_eq!(parse_css_length("2EM"), Some((2.0, CssUnit::Em)));
        assert_eq!(parse_css_length("3Px"), Some((3.0, CssUnit::Px)));
        assert_eq!(parse_css_length("0"), Some((0.0, CssUnit::Px)));
        assert_eq!(parse_css_length("1vh"), None);
        assert_eq!(parse_css_length("3"), None);
        // Clamps: font-size px < 200, em/rem multiplier < 20; line-height
        // <= 10; padding 0..=500px; margins -100..=500px.
        assert!(validate_value(ValueKind::FontSize, "199px"));
        assert!(!validate_value(ValueKind::FontSize, "200px"));
        assert!(!validate_value(ValueKind::FontSize, "20em"));
        assert!(validate_value(ValueKind::FontSize, "19.9rem"));
        assert!(validate_value(ValueKind::LineHeight, "10"));
        assert!(!validate_value(ValueKind::LineHeight, "10.5"));
        assert!(!validate_value(ValueKind::PaddingLength, "-1px"));
        assert!(!validate_value(ValueKind::PaddingLength, "501px"));
        assert!(validate_value(ValueKind::MarginLength, "-100px"));
        assert!(!validate_value(ValueKind::MarginLength, "-101px"));
        assert!(!validate_value(ValueKind::Border, "99px solid #fff"));
    }

    #[test]
    fn test_rejected_constructs_counted() {
        let css = "@import url(evil.css); \
                   @media screen { p { color: #ffffff; } } \
                   p { color: #112233 !important; margin-bottom: var(--x); \
                       background: url(http://x/y.png); } \
                   div { color: #112233; } \
                   body { color: red; font-size: 12q; }";
        let (rules, unsupported) = parse_stylesheet(css, Path::new("test.css"));
        assert!(
            rules.is_empty(),
            "nothing supported should survive: {rules:?}"
        );
        assert_eq!(unsupported, 8);
    }

    #[test]
    fn test_selector_list_partial_support() {
        let (rules, unsupported) =
            parse_stylesheet("h1, div { color: #112233; }", Path::new("test.css"));
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].selector, CssSelector::Heading(1));
        assert_eq!(unsupported, 1);
        let (custom_css, _) = build_custom_css(rules);
        let mut style = MarkdownStyle::default();
        apply_custom_css(&mut style, &custom_css);
        let levels = style.heading_level_styles.as_ref().expect("levels");
        assert_eq!(
            levels.h1.as_ref().expect("h1").color,
            Some(color(0x112233ff))
        );
    }

    #[test]
    fn test_string_aware_parsing() {
        // Comment markers and semicolons inside quoted strings are literal.
        let style = apply("body { font-family: 'Foo/*Bar;Baz'; color: #112233; }");
        assert_eq!(style.base_text_style.color, color(0x112233ff));
        assert_eq!(
            style.base_text_style.font_family.to_string(),
            "Foo/*Bar;Baz"
        );

        let (rules, unsupported) = parse_stylesheet(
            "@import \"semi;colon.css\"; p { margin-bottom: 3px; }",
            Path::new("test.css"),
        );
        assert_eq!(unsupported, 1);
        assert_eq!(rules.len(), 1);
    }

    #[test]
    fn test_comments_stripped() {
        let style = apply("/* lead */ p { /* inner */ margin-bottom: 3px; } /* tail */");
        assert_eq!(style.paragraph_spacing, px(3.));
    }

    #[test]
    fn test_font_family_aliases_exact() {
        assert_eq!(resolve_font_family("monospace"), ".ZedMono");
        assert_eq!(
            resolve_font_family("'JetBrains Mono', monospace"),
            ".ZedMono"
        );
        assert_eq!(
            resolve_font_family("Menlo, Consolas, monospace"),
            ".ZedMono"
        );
        assert_eq!(
            resolve_font_family("system-ui, sans-serif"),
            ".SystemUIFont"
        );
        assert_eq!(
            resolve_font_family("-apple-system, 'Segoe UI', Roboto, monospace"),
            ".SystemUIFont"
        );
        // Not an exact generic token: the first family passes through verbatim.
        assert_eq!(resolve_font_family("Fira Sans"), "Fira Sans");
        assert_eq!(resolve_font_family("'Segoe UI', sans-serif"), "Segoe UI");

        let style = apply("code { font-family: monospace; }");
        assert_eq!(style.inline_code.font_family.as_deref(), Some(".ZedMono"));

        // Control characters reject the declaration outright.
        let (_rules, unsupported) = parse_stylesheet(
            "body { font-family: \"Bad\u{1}Name\"; }",
            Path::new("test.css"),
        );
        assert_eq!(unsupported, 1);
    }

    #[test]
    fn test_toggle_key() {
        assert_eq!(CUSTOM_CSS_ENABLED_KEY, "markdown_custom_css_enabled");
    }

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(name: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "kizra-markdown-css-{name}-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(root.join(".vscode")).expect("create temp root");
            Self(root)
        }

        fn write(&self, relative_path: &str, contents: impl AsRef<[u8]>) {
            let path = self.0.join(relative_path);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create parent dirs");
            }
            std::fs::write(&path, contents).expect("write temp file");
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.0)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!(
                    "kizra-fork: failed to remove test temp dir {}: {error}",
                    self.0.display()
                );
            }
        }
    }

    fn load_root(root: &TempRoot) -> LoadedCustomCss {
        let mut cache = lock_cache();
        cache.remove(&root.0.join(".vscode/settings.json"));
        drop(cache);
        load_for_root(&root.0)
    }

    fn total_rules(css: &CustomCss) -> usize {
        css.body_rules.len() + css.rules.len()
    }

    #[test]
    fn test_loads_listed_styles_with_lenient_json() {
        let root = TempRoot::new("lenient");
        root.write(
            ".vscode/settings.json",
            "{\n // comment\n \"markdown.styles\": [\"./style.css\",],\n}\n",
        );
        root.write("style.css", "p { margin-bottom: 7px; }");
        let loaded = load_root(&root);
        let css = loaded.css.expect("css loaded");
        let mut style = MarkdownStyle::default();
        apply_custom_css(&mut style, &css);
        assert_eq!(style.paragraph_spacing, px(7.));
    }

    #[test]
    fn test_caps_missing_and_outside_files() {
        let root = TempRoot::new("caps");
        let big = "p { margin-bottom: 1px; }".to_string() + &" ".repeat(600 * 1024);
        root.write("big.css", big);
        root.write("ok.css", "p { margin-bottom: 9px; }");
        let outside = TempRoot::new("outside");
        outside.write("evil.css", "p { margin-bottom: 1px; }");
        let outside_path = outside.0.join("evil.css");
        root.write(
            ".vscode/settings.json",
            format!(
                r#"{{"markdown.styles": ["missing.css", "big.css", {:?}, "ok.css"]}}"#,
                outside_path.to_string_lossy()
            ),
        );
        let loaded = load_root(&root);
        let css = loaded.css.expect("css loaded despite skips");
        let mut style = MarkdownStyle::default();
        apply_custom_css(&mut style, &css);
        assert_eq!(style.paragraph_spacing, px(9.));
        let joined = loaded.notices.join("\n");
        assert!(joined.contains("(file not found)"), "{joined}");
        assert!(joined.contains("(size limit)"), "{joined}");
        assert!(joined.contains("(outside workspace)"), "{joined}");
    }

    #[test]
    fn test_directory_style_file_skipped() {
        let root = TempRoot::new("dirfile");
        std::fs::create_dir_all(root.0.join("dir.css")).expect("create dir.css");
        root.write(
            ".vscode/settings.json",
            r#"{"markdown.styles": ["dir.css"]}"#,
        );
        let loaded = load_root(&root);
        assert!(
            loaded
                .notices
                .iter()
                .any(|notice| notice.contains("(not a regular file)")),
            "{:?}",
            loaded.notices
        );
    }

    #[test]
    fn test_file_count_cap() {
        let root = TempRoot::new("count");
        let mut entries = Vec::new();
        for index in 0..10 {
            let name = format!("style{index}.css");
            root.write(&name, format!("p {{ margin-bottom: {}px; }}", index + 1));
            entries.push(format!("\"{name}\""));
        }
        root.write(
            ".vscode/settings.json",
            format!(r#"{{"markdown.styles": [{}]}}"#, entries.join(",")),
        );
        let loaded = load_root(&root);
        let css = loaded.css.expect("css loaded");
        assert_eq!(total_rules(&css), MAX_STYLE_FILES);
        assert_eq!(
            loaded
                .notices
                .iter()
                .filter(|notice| notice.contains("(file limit)"))
                .count(),
            2
        );
    }

    #[test]
    fn test_total_size_cap_and_invalid_utf8() {
        let root = TempRoot::new("total");
        let chunk = "p { margin-bottom: 1px; }".to_string() + &" ".repeat(500 * 1024);
        let mut entries = Vec::new();
        for index in 0..5 {
            let name = format!("chunk{index}.css");
            root.write(&name, &chunk);
            entries.push(format!("\"{name}\""));
        }
        root.write("bad.css", [0xff, 0xfe, 0xfd]);
        entries.push("\"bad.css\"".to_string());
        root.write(
            ".vscode/settings.json",
            format!(r#"{{"markdown.styles": [{}]}}"#, entries.join(",")),
        );
        let loaded = load_root(&root);
        let css = loaded.css.expect("css loaded");
        // Four 500KB files fit under 2MB; the fifth exceeds the total cap,
        // and bad.css is not valid UTF-8.
        assert_eq!(total_rules(&css), 4);
        assert!(
            loaded
                .notices
                .iter()
                .any(|notice| notice.contains("(not valid UTF-8)")),
            "{:?}",
            loaded.notices
        );
    }

    #[test]
    fn test_invalid_settings_json_notice_and_cache_replay() {
        let root = TempRoot::new("badjson");
        root.write(".vscode/settings.json", "{ not json ");
        let loaded = load_for_root(&root.0);
        assert!(loaded.css.is_none());
        assert!(
            loaded
                .notices
                .iter()
                .any(|notice| notice.contains("(invalid settings.json)")),
            "{:?}",
            loaded.notices
        );
        // Second load is a cache hit: same notices replayed, no re-read.
        let replayed = load_for_root(&root.0);
        assert_eq!(replayed.notices, loaded.notices);
    }

    #[test]
    fn test_discovery_bound_to_worktree_root() {
        let root = TempRoot::new("bound");
        root.write(
            ".vscode/settings.json",
            r#"{"markdown.styles": ["style.css"]}"#,
        );
        root.write("style.css", "h1 { color: #123456; }");
        let nested = root.0.join("a/b/c");
        std::fs::create_dir_all(&nested).expect("create nested dirs");

        // No ancestor walk: a nested base with no root gets nothing.
        let loaded = custom_css_for_preview_in(None);
        assert!(loaded.css.is_none());

        // The containing worktree root is what counts.
        let loaded = custom_css_for_preview_in(Some(&root.0));
        let css = loaded.css.expect("loaded from explicit root");
        assert_eq!(total_rules(&css), 1);

        // A root without settings.json yields nothing.
        let other = TempRoot::new("boundother");
        let loaded = custom_css_for_preview_in(Some(&other.0));
        assert!(loaded.css.is_none());
    }

    #[test]
    fn test_no_settings_means_no_css() {
        let root = TempRoot::new("none");
        assert!(load_for_root(&root.0).css.is_none());
    }
}
