//! Imported font files under `<config_dir>/fonts/`.
//!
//! Imported families register with the text system at startup and again at
//! import time, so they appear in every upstream font picker (UI, buffer,
//! agent panel, Mermaid, terminal, and markdown preview surfaces all bind
//! `FontFamilyName` fields rendered by the shared font picker). Removing a
//! file only takes effect after a restart: GPUI has no unregister API, so a
//! removed family stays loaded (and selectable) until the next launch.

use std::borrow::Cow;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use gpui::{App, Global};

use crate::config;

const ENABLED_KEY: &str = "fonts_enabled";
const FONTS_DIR_NAME: &str = "fonts";
/// Imports and registrations skip files larger than this.
const MAX_FONT_BYTES: u64 = 20 * 1024 * 1024;
const ALLOWED_FONT_EXTENSIONS: [&str; 3] = ["ttf", "otf", "ttc"];
/// Caps fonts registered at startup / re-enable, so a huge fonts dir
/// cannot make startup parse unbounded file bytes.
const MAX_REGISTERED_FONTS: usize = 128;

struct FontsEnabled(bool);

impl Global for FontsEnabled {}

/// Stat-only fingerprint of the fonts dir, used to reuse the parsed
/// [`ImportedFont`] list instead of re-parsing every file on each page build.
#[derive(Clone, Copy, PartialEq, Eq)]
struct FontsDirFingerprint {
    count: usize,
    max_modified_nanos: u128,
    total_len: u64,
}

struct FontsListCache(Mutex<Option<(FontsDirFingerprint, Vec<ImportedFont>)>>);

impl Global for FontsListCache {}

pub fn init(cx: &mut App) {
    cx.set_global(FontsEnabled(config::load_bool(ENABLED_KEY)));
    cx.set_global(FontsListCache(Mutex::new(None)));
    register_imported_fonts(cx);
}

fn invalidate_fonts_list_cache(cx: &App) {
    if let Some(cache) = cx.try_global::<FontsListCache>() {
        if let Ok(mut cached) = cache.0.lock() {
            *cached = None;
        }
    }
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<FontsEnabled>()
        .is_none_or(|global| global.0)
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {ENABLED_KEY}");
        config::notify_save_error(cx);
        return false;
    }
    cx.set_global(FontsEnabled(enabled));
    if enabled {
        register_imported_fonts(cx);
        theme::FontFamilyCache::global(cx).invalidate_and_reload(cx);
    }
    cx.refresh_windows();
    true
}

/// Directory imported font files are copied into.
pub fn fonts_dir(_cx: &App) -> Option<PathBuf> {
    Some(paths::config_dir().join(FONTS_DIR_NAME))
}

/// One font file stored in [`fonts_dir`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedFont {
    pub path: PathBuf,
    pub file_name: String,
    pub family_name: Option<String>,
}

fn is_font_extension(extension: &str) -> bool {
    ALLOWED_FONT_EXTENSIONS
        .iter()
        .any(|allowed| extension.eq_ignore_ascii_case(allowed))
}

fn has_allowed_font_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(is_font_extension)
}

/// Keeps a file name safe to store under the fonts directory: chapters of
/// the original name survive, everything else becomes `-`.
fn sanitize_font_file_name(file_name: &str) -> Option<String> {
    let path = Path::new(file_name);
    let extension = path.extension()?.to_str()?;
    if !is_font_extension(extension) {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let sanitized_stem: String = stem
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '.' || character == '_' {
                character
            } else {
                '-'
            }
        })
        .collect();
    let sanitized_stem = sanitized_stem.trim_matches(['.', '-', '_']);
    if sanitized_stem.is_empty() {
        return None;
    }
    Some(format!(
        "{sanitized_stem}.{}",
        extension.to_ascii_lowercase()
    ))
}

fn validate_ttc_header(bytes: &[u8]) -> anyhow::Result<()> {
    if bytes.starts_with(b"ttcc") {
        if bytes.len() < 12 {
            anyhow::bail!("invalid font file: truncated .ttc header");
        }
        let num_fonts = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        if num_fonts == 0 || num_fonts > 256 {
            anyhow::bail!("invalid font file: .ttc claims {num_fonts} fonts");
        }
    }
    Ok(())
}

fn parse_family_name(bytes: &[u8]) -> anyhow::Result<Option<String>> {
    // fontdb trusts the .ttc header count when sizing a collection
    // (`TinyVec::with_capacity`), so a crafted header can force a huge
    // allocation before any length check. Reject absurd counts first;
    // that pre-validation is the primary guard (a capacity-overflow
    // abort is not catchable), with catch_unwind covering other panics.
    validate_ttc_header(bytes)?;
    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut database = fontdb::Database::new();
        database.load_font_data(bytes.to_vec());
        let face = database.faces().next()?;
        let family = face.families.first()?;
        let family = family.0.trim();
        if family.is_empty() {
            None
        } else {
            Some(family.to_string())
        }
    }));
    match parsed {
        Ok(family_name) => Ok(family_name),
        Err(_) => anyhow::bail!("invalid font file: font parser failed"),
    }
}

fn read_font_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "font path is not a regular file",
        ));
    }
    if metadata.len() > MAX_FONT_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "font file is {} bytes, over the {MAX_FONT_BYTES} byte limit",
                metadata.len()
            ),
        ));
    }
    let mut file = std::fs::File::open(path)?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_FONT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FONT_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "font file grew past the size limit while reading",
        ));
    }
    Ok(bytes)
}

fn read_font_bytes_lenient(path: &Path) -> Option<Vec<u8>> {
    match read_font_bytes(path) {
        Ok(bytes) => Some(bytes),
        Err(error) => {
            log::warn!(
                "kizra-fork: skipping unreadable font {}: {error}",
                path.display()
            );
            None
        }
    }
}

/// Registers every font file in the fonts directory with the text system.
///
/// Failures are logged per file and never abort startup. Runs from
/// [`init`] (via `kizra_fork::init`) and when the feature is re-enabled.
pub fn register_imported_fonts(cx: &mut App) {
    if !enabled(cx) {
        return;
    }
    let Some(dir) = fonts_dir(cx) else {
        return;
    };
    if let Err(error) = std::fs::create_dir_all(&dir) {
        log::warn!(
            "kizra-fork: failed to create fonts dir {}: {error}",
            dir.display()
        );
        return;
    }
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) => {
            log::warn!(
                "kizra-fork: failed to list fonts dir {}: {error}",
                dir.display()
            );
            return;
        }
    };
    invalidate_fonts_list_cache(cx);
    let mut registered_count: usize = 0;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                log::warn!("kizra-fork: failed to read fonts dir entry: {error}");
                continue;
            }
        };
        let path = entry.path();
        if !has_allowed_font_extension(&path) {
            continue;
        }
        if registered_count >= MAX_REGISTERED_FONTS {
            log::warn!(
                "kizra-fork: more than {MAX_REGISTERED_FONTS} imported fonts in {}; \
                 skipping the rest at startup",
                dir.display()
            );
            break;
        }
        let Some(bytes) = read_font_bytes_lenient(&path) else {
            continue;
        };
        registered_count += 1;
        if let Err(error) = cx.text_system().add_fonts(vec![Cow::Owned(bytes)]) {
            log::warn!(
                "kizra-fork: failed to register imported font {}: {error}",
                path.display()
            );
        }
    }
}

/// Stat-only scan of the fonts dir: fingerprint plus the regular font
/// files in it, without reading any file bytes.
fn scan_fonts_dir(dir: &Path) -> Option<(FontsDirFingerprint, Vec<PathBuf>)> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            log::warn!(
                "kizra-fork: failed to list fonts dir {}: {error}",
                dir.display()
            );
            return None;
        }
    };
    let mut fingerprint = FontsDirFingerprint {
        count: 0,
        max_modified_nanos: 0,
        total_len: 0,
    };
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                log::warn!("kizra-fork: failed to read fonts dir entry: {error}");
                continue;
            }
        };
        let path = entry.path();
        if !has_allowed_font_extension(&path) {
            continue;
        }
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                log::warn!(
                    "kizra-fork: failed to stat imported font {}: {error}",
                    path.display()
                );
                continue;
            }
        };
        if !metadata.is_file() {
            continue;
        }
        fingerprint.count += 1;
        fingerprint.total_len = fingerprint.total_len.saturating_add(metadata.len());
        if let Ok(modified) = metadata.modified()
            && let Ok(duration) = modified.duration_since(std::time::UNIX_EPOCH)
        {
            fingerprint.max_modified_nanos =
                fingerprint.max_modified_nanos.max(duration.as_nanos());
        }
        paths.push(path);
    }
    Some((fingerprint, paths))
}

/// Lists font files stored in the fonts directory, sorted by file name.
///
/// Oversize or unparseable files still list (with `family_name: None`) so
/// they can be removed from the settings page. Results are cached behind
/// a stat-only dir fingerprint, so repeated page builds do not re-parse
/// every file; import/remove/register invalidate the cache explicitly.
pub fn imported_fonts(cx: &App) -> Vec<ImportedFont> {
    let dir = paths::config_dir().join(FONTS_DIR_NAME);
    if !dir.is_dir() {
        return Vec::new();
    }
    let Some((fingerprint, paths)) = scan_fonts_dir(&dir) else {
        return Vec::new();
    };
    if let Some(cache) = cx.try_global::<FontsListCache>()
        && let Ok(cached) = cache.0.lock()
        && let Some((cached_fingerprint, cached_fonts)) = cached.as_ref()
        && *cached_fingerprint == fingerprint
    {
        return cached_fonts.clone();
    }
    let mut fonts: Vec<ImportedFont> = paths
        .into_iter()
        .map(|path| {
            let family_name =
                read_font_bytes_lenient(&path).and_then(|bytes| match parse_family_name(&bytes) {
                    Ok(family_name) => family_name,
                    Err(error) => {
                        log::warn!(
                            "kizra-fork: failed to parse imported font {}: {error}",
                            path.display()
                        );
                        None
                    }
                });
            ImportedFont {
                file_name: path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                family_name,
                path,
            }
        })
        .collect();
    fonts.sort_by(|left, right| left.file_name.cmp(&right.file_name));
    if let Some(cache) = cx.try_global::<FontsListCache>()
        && let Ok(mut cached) = cache.0.lock()
    {
        *cached = Some((fingerprint, fonts.clone()));
    }
    fonts
}

fn same_file_bytes(path: &Path, bytes: &[u8]) -> bool {
    read_font_bytes_lenient(path).is_some_and(|existing| existing == bytes)
}

fn destination_candidate(dir: &Path, sanitized_file_name: &str, bytes: &[u8]) -> PathBuf {
    let candidate = dir.join(sanitized_file_name);
    if !candidate.exists() || same_file_bytes(&candidate, bytes) {
        return candidate;
    }
    let path = Path::new(sanitized_file_name);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("font");
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("ttf");
    for suffix in 2..=999 {
        let candidate = dir.join(format!("{stem}-{suffix}.{extension}"));
        if !candidate.exists() || same_file_bytes(&candidate, bytes) {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}.{extension}", std::process::id()))
}

/// Imports one font file into the fonts directory and registers it.
pub async fn import_font_file(source: &Path, cx: &App) -> anyhow::Result<ImportedFont> {
    use anyhow::Context as _;

    if !enabled(cx) {
        anyhow::bail!("imported fonts are turned off in the Kizra settings");
    }
    let Some(dir) = fonts_dir(cx) else {
        anyhow::bail!("no config directory available for imported fonts");
    };
    if !has_allowed_font_extension(source) {
        anyhow::bail!(
            "{} is not a .ttf, .otf, or .ttc font file",
            source.display()
        );
    }
    let bytes =
        read_font_bytes(source).with_context(|| format!("failed to read {}", source.display()))?;
    let Some(family_name) = parse_family_name(&bytes)? else {
        anyhow::bail!("{} is not a parseable font file", source.display());
    };
    let Some(raw_file_name) = source.file_name().and_then(|name| name.to_str()) else {
        anyhow::bail!("{} has no usable file name", source.display());
    };
    let Some(sanitized_file_name) = sanitize_font_file_name(raw_file_name) else {
        anyhow::bail!("{} has no usable font file name", source.display());
    };

    std::fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create fonts dir {}", dir.display()))?;
    let destination = destination_candidate(&dir, &sanitized_file_name, &bytes);
    let newly_written = !destination.exists();
    if newly_written {
        let destination_file_name = destination
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "font".to_string());
        let import_nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let mut temporary_path = PathBuf::new();
        // Exclusive create (never follows a pre-planted symlink), private
        // on Unix; retry with a counter suffix on AlreadyExists.
        let mut write_result: std::io::Result<()> = Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "no temp path",
        ));
        let mut temporary_created = false;
        for attempt in 0..100u32 {
            temporary_path = dir.join(format!(
                ".{destination_file_name}.import-{}-{import_nanos}-{attempt}.tmp",
                std::process::id()
            ));
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }
            match options.open(&temporary_path) {
                Ok(mut file) => {
                    temporary_created = true;
                    write_result = file.write_all(&bytes);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && attempt < 99 => {
                    continue;
                }
                Err(error) => {
                    write_result = Err(error);
                    break;
                }
            }
        }
        let write_result =
            write_result.and_then(|()| std::fs::rename(&temporary_path, &destination));
        if let Err(error) = write_result {
            if temporary_created && let Err(cleanup_error) = std::fs::remove_file(&temporary_path) {
                log::warn!(
                    "kizra-fork: failed to remove temporary font {}: {cleanup_error}",
                    temporary_path.display()
                );
            }
            return Err(error)
                .with_context(|| format!("failed to copy font into {}", dir.display()));
        }
    }

    if let Err(error) = cx.text_system().add_fonts(vec![Cow::Owned(bytes)]) {
        if newly_written {
            if let Err(remove_error) = std::fs::remove_file(&destination) {
                log::warn!(
                    "kizra-fork: failed to remove unregistered font {}: {remove_error}",
                    destination.display()
                );
            }
            invalidate_fonts_list_cache(cx);
        }
        anyhow::bail!("failed to register font {family_name}: {error}");
    }
    invalidate_fonts_list_cache(cx);

    log::info!(
        "kizra-fork: imported font {family_name} from {} to {}",
        source.display(),
        destination.display()
    );
    let stored_file_name = destination
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| raw_file_name.to_string());
    Ok(ImportedFont {
        path: destination,
        file_name: stored_file_name,
        family_name: Some(family_name),
    })
}

/// Removes one imported font file from the fonts directory.
///
/// The family stays registered with the text system until the next restart
/// (GPUI cannot unregister fonts); only the on-disk copy is deleted.
pub fn remove_imported_font(path: &Path, cx: &App) -> anyhow::Result<()> {
    use anyhow::Context as _;

    let dir = paths::config_dir().join(FONTS_DIR_NAME);
    let canonical_dir = std::fs::canonicalize(&dir)
        .with_context(|| format!("fonts dir {} is not available", dir.display()))?;
    let link_metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("font {} is not available", path.display()))?;
    if link_metadata.file_type().is_symlink() {
        // Unlink the link itself (never its target), provided the link
        // lives directly in the fonts dir; the final component is not
        // resolved, so a link to anywhere can still be removed.
        let Some(parent) = path.parent() else {
            anyhow::bail!("{} is not a file in the imported fonts dir", path.display());
        };
        let canonical_parent = std::fs::canonicalize(parent)
            .with_context(|| format!("font {} is not available", path.display()))?;
        if canonical_parent != canonical_dir {
            anyhow::bail!("{} is not a file in the imported fonts dir", path.display());
        }
        std::fs::remove_file(path)
            .with_context(|| format!("failed to remove {}", path.display()))?;
        invalidate_fonts_list_cache(cx);
        log::info!(
            "kizra-fork: removed imported font link {}; it stays loaded until restart",
            path.display()
        );
        return Ok(());
    }
    let canonical_path = std::fs::canonicalize(path)
        .with_context(|| format!("font {} is not available", path.display()))?;
    if canonical_path.parent() != Some(canonical_dir.as_path()) {
        anyhow::bail!("{} is not a file in the imported fonts dir", path.display());
    }
    std::fs::remove_file(&canonical_path)
        .with_context(|| format!("failed to remove {}", canonical_path.display()))?;
    invalidate_fonts_list_cache(cx);
    log::info!(
        "kizra-fork: removed imported font {}; it stays loaded until restart",
        canonical_path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_enabled_key_is_registered() {
        assert_eq!(ENABLED_KEY, "fonts_enabled");
        assert!(crate::config::KNOWN_TOGGLE_KEYS.contains(&ENABLED_KEY));
    }

    #[test]
    fn test_extension_allowlist_is_case_insensitive_and_excludes_others() {
        for name in ["Font.ttf", "Font.TTF", "Font.otf", "Font.OTF", "Font.ttc"] {
            assert!(has_allowed_font_extension(Path::new(name)), "{name}");
        }
        for name in [
            "Font.woff",
            "Font.woff2",
            "Font.txt",
            "Font",
            "Font.ttf.exe",
        ] {
            assert!(!has_allowed_font_extension(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn test_sanitize_font_file_name() {
        assert_eq!(
            sanitize_font_file_name("My Font!.TTF").as_deref(),
            Some("My-Font.ttf")
        );
        assert_eq!(
            sanitize_font_file_name("IBM Plex Sans-Regular.otf").as_deref(),
            Some("IBM-Plex-Sans-Regular.otf")
        );
        assert_eq!(
            sanitize_font_file_name("../evil.ttf").as_deref(),
            Some("evil.ttf")
        );
        assert_eq!(sanitize_font_file_name("font.woff"), None);
        assert_eq!(sanitize_font_file_name("...ttf"), None);
        assert_eq!(sanitize_font_file_name("!!!.ttf"), None);
    }

    #[test]
    fn test_parse_family_name_from_repo_font_fixture() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");
        let bytes = std::fs::read(&fixture).expect("repo font fixture reads");
        assert_eq!(
            parse_family_name(&bytes)
                .expect("fixture parses")
                .as_deref(),
            Some("IBM Plex Sans")
        );
    }

    #[test]
    fn test_parse_family_name_rejects_non_font_bytes() {
        assert_eq!(
            parse_family_name(b"not a font").expect("non-font parses"),
            None
        );
        assert_eq!(parse_family_name(b"").expect("empty parses"), None);
    }

    #[test]
    fn test_parse_family_name_rejects_crafted_ttc_headers() {
        let mut crafted = b"ttcc\x00\x01\x00\x00\xff\xff\xff\xff".to_vec();
        assert!(parse_family_name(&crafted).is_err());
        crafted[8..12].copy_from_slice(&0u32.to_be_bytes());
        assert!(parse_family_name(&crafted).is_err());
        crafted[8..12].copy_from_slice(&257u32.to_be_bytes());
        assert!(parse_family_name(&crafted).is_err());
        assert!(parse_family_name(b"ttcc").is_err());
    }
}
