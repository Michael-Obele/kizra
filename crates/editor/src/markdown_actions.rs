use std::collections::{HashMap, HashSet};

use util::markdown::generate_heading_slug;

use super::*;

impl Editor {
    pub fn toggle_markdown_block_quote(
        &mut self,
        _: &ToggleBlockQuote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.manipulate_mutable_lines_in_markdown(window, cx, |lines| {
            let all_lines_quoted = lines.iter().all(|line| line.starts_with('>'));

            for line in lines.iter_mut() {
                let stripped_line = match line.strip_prefix("> ").or_else(|| line.strip_prefix('>'))
                {
                    Some(rest) => rest.to_string(),
                    None => line.to_string(),
                };

                *line = if all_lines_quoted {
                    Cow::Owned(stripped_line)
                } else if stripped_line.trim().is_empty() {
                    Cow::Borrowed(">")
                } else {
                    Cow::Owned(format!("> {stripped_line}"))
                };
            }
        });
    }

    pub fn insert_markdown_toc(
        &mut self,
        _: &InsertMarkdownToc,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_in_markdown_language(cx) || self.read_only(cx) {
            return;
        }

        let toc_lines = markdown_toc_lines(&markdown_headings(&self.text(cx)));
        if toc_lines.is_empty() {
            log::warn!("InsertMarkdownToc: no headings found in the document");
            return;
        }
        let toc = toc_lines.join("\n");

        self.transact(window, cx, |this, window, cx| {
            let range = this
                .selections
                .newest::<Point>(&this.display_snapshot(cx))
                .range();
            this.edit([(range, toc)], cx);
            this.refresh_edit_prediction(
                true,
                false,
                EditPredictionRequestTrigger::BufferEdit,
                window,
                cx,
            );
        });
    }

    fn manipulate_mutable_lines_in_markdown<Fn>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        callback: Fn,
    ) where
        Fn: FnMut(&mut Vec<Cow<'_, str>>),
    {
        if !self.is_in_markdown_language(cx) {
            return;
        }

        self.manipulate_mutable_lines(window, cx, callback);
    }

    fn is_in_markdown_language(&self, cx: &mut App) -> bool {
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let head = self
            .selections
            .newest::<MultiBufferOffset>(&self.display_snapshot(cx))
            .head();
        snapshot
            .language_at(head)
            .is_some_and(|language| language.name() == "Markdown")
    }
}

const MAX_DUPLICATE_HEADING_SLUGS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
struct MarkdownHeading {
    level: u8,
    /// Display text: paragraph lines joined with a space, inline formatting stripped.
    text: String,
    /// Slug source: paragraph lines joined with no separator, matching the
    /// preview slugger (which concatenates text events and drops SoftBreaks).
    slug_text: String,
}

/// Collects ATX (`#`) and setext (`===`/`---` underline) headings in document
/// order. Fenced and indented code blocks, front matter, and non-paragraph
/// blocks (lists, block quotes, tables) never contribute headings.
fn markdown_headings(text: &str) -> Vec<MarkdownHeading> {
    let lines: Vec<&str> = text.lines().collect();
    let mut headings = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut open_fence: Option<(char, usize)> = None;
    let mut index = 0;

    // Front matter: a leading `---` line runs to the next `---` line (or EOF).
    if lines.first().is_some_and(|line| line.trim() == "---") {
        index = 1;
        while index < lines.len() {
            let closing = lines[index].trim() == "---";
            index += 1;
            if closing {
                break;
            }
        }
    }

    while index < lines.len() {
        let line = lines[index];
        index += 1;

        if let Some((fence_char, fence_len)) = open_fence {
            if is_fence_close(line, fence_char, fence_len) {
                open_fence = None;
            }
            continue;
        }
        if let Some(fence) = fence_open(line) {
            open_fence = Some(fence);
            paragraph.clear();
            continue;
        }
        if line.trim().is_empty() || is_indented_code(line) {
            paragraph.clear();
            continue;
        }
        if let Some(level) = setext_underline_level(line) {
            if !paragraph.is_empty() {
                headings.push(MarkdownHeading {
                    level,
                    text: strip_inline_markdown(&paragraph.join(" ")),
                    slug_text: strip_inline_markdown(&paragraph.join("")),
                });
            }
            paragraph.clear();
            continue;
        }
        if let Some((level, heading_text)) = atx_heading_text(line) {
            let text = strip_inline_markdown(&heading_text);
            if !text.is_empty() {
                headings.push(MarkdownHeading {
                    level,
                    text: text.clone(),
                    slug_text: text,
                });
            }
            paragraph.clear();
            continue;
        }
        if is_paragraph_candidate(line) {
            paragraph.push(line.trim());
        } else {
            paragraph.clear();
        }
    }

    headings
}

/// Leading-space count; a leading tab counts as 4 (indented code).
fn leading_indent(line: &str) -> usize {
    let mut indent = 0;
    for c in line.chars() {
        match c {
            ' ' => indent += 1,
            '\t' => indent += 4,
            _ => break,
        }
    }
    indent
}

fn is_indented_code(line: &str) -> bool {
    leading_indent(line) >= 4
}

/// Opening fence: up to 3 leading spaces, then a run of >= 3 backticks or tildes.
fn fence_open(line: &str) -> Option<(char, usize)> {
    let indent = line.bytes().take_while(|b| *b == b' ').count();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let fence_char = rest.chars().next()?;
    if fence_char != '`' && fence_char != '~' {
        return None;
    }
    let run = rest.bytes().take_while(|b| *b == fence_char as u8).count();
    (run >= 3).then_some((fence_char, run))
}

/// Closing fence: up to 3 leading spaces, a run of at least the opening
/// length of the same character, and nothing but spaces after it.
fn is_fence_close(line: &str, fence_char: char, fence_len: usize) -> bool {
    let indent = line.bytes().take_while(|b| *b == b' ').count();
    if indent > 3 {
        return false;
    }
    let rest = &line[indent..];
    let run = rest.bytes().take_while(|b| *b == fence_char as u8).count();
    run >= fence_len && rest[run..].trim().is_empty()
}

/// Setext underline: up to 3 leading spaces, then only `=` (level 1) or only `-` (level 2).
fn setext_underline_level(line: &str) -> Option<u8> {
    if leading_indent(line) > 3 {
        return None;
    }
    let trimmed = line.trim();
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b == b'=') {
        Some(1)
    } else if !trimmed.is_empty() && trimmed.bytes().all(|b| b == b'-') {
        Some(2)
    } else {
        None
    }
}

fn atx_heading_text(line: &str) -> Option<(u8, String)> {
    if leading_indent(line) > 3 {
        return None;
    }
    let trimmed = line.trim_start_matches([' ', '\t']);
    let level = trimmed.bytes().take_while(|b| *b == b'#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let rest = &trimmed[level..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    // A closing run of `#`s counts only when preceded by whitespace.
    let mut text = rest.trim_end();
    let trailing = text.bytes().rev().take_while(|b| *b == b'#').count();
    if trailing == text.len() {
        text = "";
    } else if trailing > 0 {
        let before = text[..text.len() - trailing].chars().last();
        if before.is_some_and(|c| c == ' ' || c == '\t') {
            text = text[..text.len() - trailing].trim_end();
        }
    }
    Some((level as u8, text.trim().to_string()))
}

fn is_paragraph_candidate(line: &str) -> bool {
    if leading_indent(line) > 3 {
        return false;
    }
    let trimmed = line.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('>')
        || trimmed.starts_with('|')
        || is_list_item(trimmed)
        || is_thematic_break(trimmed)
        || setext_underline_level(line).is_some()
    {
        return false;
    }
    atx_heading_text(line).is_none()
}

fn is_list_item(trimmed: &str) -> bool {
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(marker @ ('-' | '*' | '+')) => {
            let rest: String = chars.collect();
            marker == '-' && rest.is_empty() || rest.starts_with([' ', '\t']) || rest.is_empty()
        }
        Some(c) if c.is_ascii_digit() => {
            let digits: usize = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
            let rest = &trimmed[digits..];
            rest.starts_with(". ") || rest.starts_with(") ") || rest == "." || rest == ")"
        }
        _ => false,
    }
}

fn is_thematic_break(trimmed: &str) -> bool {
    let mut chars = trimmed.chars();
    let Some(marker) = chars.next() else {
        return false;
    };
    if marker != '-' && marker != '*' && marker != '_' {
        return false;
    }
    let compact: String = trimmed
        .chars()
        .filter(|c| *c != ' ' && *c != '\t')
        .collect();
    compact.len() >= 3 && compact.bytes().all(|b| b == marker as u8)
}

/// Strips inline formatting the way the pulldown text events a heading's
/// slug is built from would read. Heuristic, not a full inline parser:
/// images and links keep their text, code spans keep their contents,
/// emphasis/strikethrough markers are dropped, HTML tags are removed
/// (autolinks keep their inner text). `_` runs pair opener/closer by
/// flanking candidates so snake_case words survive.
///
/// Known deliberate divergences from CommonMark/pulldown:
/// - an unclosed leading `---` swallows the whole document as front matter;
/// - indented lines break setext paragraph collection even though CommonMark
///   indented code cannot interrupt a paragraph;
/// - a backtick fence whose info string contains a backtick still opens a fence.
fn strip_inline_markdown(text: &str) -> String {
    struct UnderscoreRun {
        start: usize,
        end: usize,
        len: usize,
        stripped: bool,
    }

    let bytes = text.as_bytes();
    let mut result = String::with_capacity(text.len());
    let mut index = 0;
    let mut underscore_runs: Vec<UnderscoreRun> = Vec::new();
    let mut underscore_openers: Vec<usize> = Vec::new();

    while index < bytes.len() {
        let rest = &text[index..];
        let c = rest.chars().next().unwrap_or_default();
        let char_len = c.len_utf8();

        if c == '\\' {
            let mut next = rest[1..].chars();
            if let Some(escaped) = next.next()
                && escaped.is_ascii_punctuation()
            {
                result.push(escaped);
                index += 1 + escaped.len_utf8();
                continue;
            }
        } else if c == '!' && rest.starts_with("![") {
            if let Some((alt, consumed)) = bracketed_text(&rest[1..]) {
                result.push_str(&strip_inline_markdown(&alt));
                index += 1 + consumed;
                continue;
            }
        } else if c == '[' {
            if let Some((label, consumed)) = bracketed_text(rest) {
                result.push_str(&strip_inline_markdown(&label));
                index += consumed;
                continue;
            }
        } else if c == '<' {
            if let Some(end) = rest.find('>') {
                let inner = &rest[1..end];
                let is_autolink = !inner.contains([' ', '\t'])
                    && !inner.contains('=')
                    && (inner.contains("://") || inner.contains('@'));
                if is_autolink {
                    result.push_str(inner);
                }
                index += end + 1;
                continue;
            }
        } else if c == '`' {
            let run = rest.bytes().take_while(|b| *b == b'`').count();
            if let Some(start) = rest[run..].find(&"`".repeat(run)) {
                result.push_str(&rest[run..run + start]);
                index += run + start + run;
                continue;
            }
            index += run;
            continue;
        } else if c == '*' || rest.starts_with("~~") {
            index += if rest.starts_with("**") || rest.starts_with("~~") {
                2
            } else {
                1
            };
            continue;
        } else if c == '~' && !rest.starts_with("~~") {
            result.push(c);
            index += char_len;
            continue;
        } else if c == '_' {
            let run_len = rest.bytes().take_while(|b| *b == b'_').count();
            let prev = text[..index].chars().last();
            let next = rest[run_len..].chars().next();
            let (is_opener, is_closer) = if run_len == 1 {
                let at_boundary = |ch: Option<char>| ch.is_none_or(|ch| !ch.is_alphanumeric());
                (at_boundary(prev), at_boundary(next))
            } else {
                (
                    next.is_some_and(|ch| !ch.is_whitespace()),
                    prev.is_some_and(|ch| !ch.is_whitespace()),
                )
            };

            let result_start = result.len();
            result.push_str(&rest[..run_len]);
            underscore_runs.push(UnderscoreRun {
                start: result_start,
                end: result_start + run_len,
                len: run_len,
                stripped: false,
            });
            let run_index = underscore_runs.len() - 1;
            let mut paired = false;
            if is_closer
                && let Some(position) = underscore_openers
                    .iter()
                    .position(|&opener| underscore_runs[opener].len == run_len)
            {
                let opener = underscore_openers.remove(position);
                underscore_runs[opener].stripped = true;
                underscore_runs[run_index].stripped = true;
                paired = true;
            }
            if is_opener && !paired {
                underscore_openers.push(run_index);
            }
            index += run_len;
            continue;
        }

        result.push(c);
        index += char_len;
    }

    if underscore_runs.iter().all(|run| !run.stripped) {
        return result;
    }
    let mut stripped_result = String::with_capacity(result.len());
    let mut cursor = 0;
    for run in underscore_runs.iter().filter(|run| run.stripped) {
        stripped_result.push_str(&result[cursor..run.start]);
        cursor = run.end;
    }
    stripped_result.push_str(&result[cursor..]);
    stripped_result
}

/// Parses `[label]`, `[label](dest)`, or `[label][ref]` starting at `text[0] == '['`.
/// Returns the label and bytes consumed (including any `(dest)`/`[ref]` suffix).
fn bracketed_text(text: &str) -> Option<(String, usize)> {
    if !text.starts_with('[') {
        return None;
    }
    let mut depth = 0usize;
    let mut close = None;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    let label = &text[1..close];
    let after = &text[close + 1..];
    if let Some(dest) = after.strip_prefix('(') {
        let end = dest.find(')')?;
        Some((label.to_string(), close + 1 + 1 + end + 1))
    } else if let Some(reference) = after.strip_prefix('[') {
        let end = reference.find(']')?;
        Some((label.to_string(), close + 1 + 1 + end + 1))
    } else {
        Some((label.to_string(), close + 1))
    }
}

/// Builds `- [text](#slug)` lines indented two spaces per level past the
/// first. Slugs use `util::markdown::generate_heading_slug` over the
/// heading's slug text with the same `-1`, `-2`, ... duplicate suffixing
/// as the preview heading ids.
fn markdown_toc_lines(headings: &[MarkdownHeading]) -> Vec<String> {
    let mut slug_counts: HashMap<String, usize> = HashMap::new();
    let mut used_slugs: HashSet<String> = HashSet::new();
    let mut lines = Vec::with_capacity(headings.len());

    for heading in headings {
        let base_slug = generate_heading_slug(&heading.slug_text);
        let count = slug_counts.entry(base_slug.clone()).or_insert(0);
        if *count >= MAX_DUPLICATE_HEADING_SLUGS {
            continue;
        }
        let mut slug = if *count == 0 {
            base_slug.clone()
        } else {
            format!("{base_slug}-{count}")
        };
        *count += 1;
        while used_slugs.contains(&slug) {
            let count = slug_counts.entry(base_slug.clone()).or_insert(0);
            if *count >= MAX_DUPLICATE_HEADING_SLUGS {
                slug.clear();
                break;
            }
            slug = format!("{base_slug}-{count}");
            *count += 1;
        }
        if slug.is_empty() {
            continue;
        }
        used_slugs.insert(slug.clone());

        let level = heading.level.clamp(1, 6);
        let indent = "  ".repeat((level - 1) as usize);
        lines.push(format!("{indent}- [{}](#{slug})", heading.text));
    }

    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heading(level: u8, text: &str) -> MarkdownHeading {
        MarkdownHeading {
            level,
            text: text.to_string(),
            slug_text: text.to_string(),
        }
    }

    #[test]
    fn toc_lines_indent_by_level_and_slugify() {
        let headings = vec![
            heading(1, "Hello World"),
            heading(2, "Sub Section"),
            heading(3, "Deep!"),
        ];
        assert_eq!(
            markdown_toc_lines(&headings),
            [
                "- [Hello World](#hello-world)",
                "  - [Sub Section](#sub-section)",
                "    - [Deep!](#deep)",
            ]
        );
    }

    #[test]
    fn toc_lines_dedupe_duplicate_slugs() {
        let headings = vec![
            heading(1, "Intro"),
            heading(1, "Intro"),
            heading(1, "Intro 1"),
            heading(1, "Intro"),
        ];
        assert_eq!(
            markdown_toc_lines(&headings),
            [
                "- [Intro](#intro)",
                "- [Intro](#intro-1)",
                "- [Intro 1](#intro-1-1)",
                "- [Intro](#intro-2)",
            ]
        );
    }

    #[test]
    fn toc_lines_empty_for_no_headings() {
        assert!(markdown_toc_lines(&[]).is_empty());
    }

    #[test]
    fn headings_collect_atx_and_setext() {
        let text =
            "# Alpha\n\nBeta\n=====\n\n## Gamma ##\n\nDelta\n-----\n\nnot a heading\n#nope\n";
        assert_eq!(
            markdown_headings(text),
            [
                heading(1, "Alpha"),
                heading(1, "Beta"),
                heading(2, "Gamma"),
                heading(2, "Delta"),
            ]
        );
    }

    #[test]
    fn headings_skip_fenced_code_blocks() {
        let text = "# Real\n\n```\n# Fake\n```\n\nAfter\n===\n";
        assert_eq!(
            markdown_headings(text),
            [heading(1, "Real"), heading(1, "After")]
        );
    }

    #[test]
    fn headings_skip_front_matter() {
        let text = "---\ntitle: My Doc\nauthor: x\n---\n\n# Real\n";
        assert_eq!(markdown_headings(text), [heading(1, "Real")]);
    }

    #[test]
    fn headings_fence_length_must_match() {
        let text = "````\n```\n# inside\n```\n````\n# After\n";
        assert_eq!(markdown_headings(text), [heading(1, "After")]);
    }

    #[test]
    fn headings_skip_indented_code() {
        let text = "# Real\n\n    # not a heading\n\npara\n    code\n===\n";
        assert_eq!(markdown_headings(text), [heading(1, "Real")]);
    }

    #[test]
    fn headings_strip_inline_formatting() {
        let text = "# Hello **bold** [link](https://x.y) ![alt](i.png)\n";
        let headings = markdown_headings(text);
        assert_eq!(headings, [heading(1, "Hello bold link alt")]);
        assert_eq!(
            markdown_toc_lines(&headings),
            ["- [Hello bold link alt](#hello-bold-link-alt)"]
        );
    }

    #[test]
    fn headings_multiline_setext_joins_for_label_but_not_slug() {
        let text = "foo\nbar\n===\n";
        let headings = markdown_headings(text);
        assert_eq!(
            headings,
            [MarkdownHeading {
                level: 1,
                text: "foo bar".to_string(),
                slug_text: "foobar".to_string(),
            }]
        );
        assert_eq!(markdown_toc_lines(&headings), ["- [foo bar](#foobar)"]);
    }

    #[test]
    fn headings_list_item_before_dashes_is_not_setext() {
        let text = "- item one\n- item two\n---\n";
        assert!(markdown_headings(text).is_empty());
    }

    #[test]
    fn strip_inline_keeps_snake_case_and_code() {
        assert_eq!(
            strip_inline_markdown("my_function_name and `code` __bold__ _em_"),
            "my_function_name and code bold em"
        );
    }

    #[test]
    fn strip_inline_pairs_underscore_runs() {
        assert_eq!(strip_inline_markdown("__init__ _em_"), "init em");
        assert_eq!(strip_inline_markdown("foo_"), "foo_");
        assert_eq!(strip_inline_markdown("snake_case_name"), "snake_case_name");
        assert_eq!(strip_inline_markdown("_em_"), "em");
        assert_eq!(strip_inline_markdown("__a__b__c__"), "abc");
    }

    #[test]
    fn strip_inline_html_anchor_with_href_is_a_tag() {
        assert_eq!(
            strip_inline_markdown("<a href=\"https://x.y\">linked</a> kept"),
            "linked kept"
        );
    }

    #[test]
    fn strip_inline_linked_image_keeps_alt() {
        assert_eq!(
            strip_inline_markdown("[![alt](i.png)](https://x.y) head"),
            "alt head"
        );
    }
}
