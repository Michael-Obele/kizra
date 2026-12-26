use gpui::Pixels;
use settings::{FrontMatterMode, IntoGpui, RegisterSetting, Settings};

/// The settings for the markdown preview.
#[derive(Clone, Copy, Debug, PartialEq, RegisterSetting)]
pub struct MarkdownPreviewSettings {
    /// Whether to automatically open Markdown files in the preview.
    pub open_markdown_files_in_preview: bool,
    /// The maximum width of the rendered markdown content, or `None` to render
    /// content edge to edge.
    pub max_width: Option<Pixels>,
    /// Whether the preview scrolls when the editor selection moves.
    pub scroll_preview_with_editor: bool,
    /// Whether the editor scrolls when the preview is scrolled.
    pub scroll_editor_with_preview: bool,
    /// Whether to mark the editor's current block in the preview.
    pub mark_editors_selection: bool,
    /// Whether double-clicking the preview (outside a link) switches back to
    /// the editor.
    pub double_click_to_switch_to_editor: bool,
    /// Whether Markdown links open in the preview instead of the editor.
    pub open_markdown_links_in_preview: bool,
    /// Whether single line breaks in the source render as line breaks.
    pub breaks: bool,
    /// Whether bare URLs in the source are rendered as links.
    pub linkify: bool,
    /// How YAML front matter is rendered in the preview.
    pub front_matter: FrontMatterMode,
}

impl Default for MarkdownPreviewSettings {
    fn default() -> Self {
        Self {
            open_markdown_files_in_preview: false,
            max_width: None,
            scroll_preview_with_editor: true,
            scroll_editor_with_preview: true,
            mark_editors_selection: false,
            double_click_to_switch_to_editor: false,
            open_markdown_links_in_preview: true,
            breaks: false,
            linkify: true,
            front_matter: FrontMatterMode::Table,
        }
    }
}

impl Settings for MarkdownPreviewSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let content = content.markdown_preview.clone().unwrap_or_default();
        let max_width = if content.limit_content_width.unwrap_or(true) {
            content.max_width.map(IntoGpui::into_gpui)
        } else {
            None
        };
        Self {
            open_markdown_files_in_preview: content.open_markdown_files_in_preview.unwrap_or(false),
            max_width,
            scroll_preview_with_editor: content.scroll_preview_with_editor.unwrap_or(true),
            scroll_editor_with_preview: content.scroll_editor_with_preview.unwrap_or(true),
            mark_editors_selection: content.mark_editors_selection.unwrap_or(false),
            double_click_to_switch_to_editor: content
                .double_click_to_switch_to_editor
                .unwrap_or(false),
            open_markdown_links_in_preview: content.open_markdown_links_in_preview.unwrap_or(true),
            breaks: content.breaks.unwrap_or(false),
            linkify: content.linkify.unwrap_or(true),
            front_matter: content.front_matter.unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use settings::{FrontMatterMode, MarkdownPreviewSettingsContent, Settings as _};

    use super::MarkdownPreviewSettings;

    fn settings_with(content: Option<MarkdownPreviewSettingsContent>) -> MarkdownPreviewSettings {
        let mut settings_content = settings::SettingsContent::default();
        settings_content.markdown_preview = content;
        MarkdownPreviewSettings::from_settings(&settings_content)
    }

    #[test]
    fn defaults_preserve_preview_behavior() {
        let settings = settings_with(None);
        assert!(!settings.open_markdown_files_in_preview);
        assert!(settings.scroll_preview_with_editor);
        assert!(settings.scroll_editor_with_preview);
        assert!(!settings.mark_editors_selection);
        assert!(!settings.double_click_to_switch_to_editor);
        assert!(settings.open_markdown_links_in_preview);
        assert!(!settings.breaks);
        assert!(settings.linkify);
        assert_eq!(settings.front_matter, FrontMatterMode::Table);
        assert_eq!(settings, MarkdownPreviewSettings::default());
    }

    #[test]
    fn explicit_values_override_defaults() {
        let settings = settings_with(Some(MarkdownPreviewSettingsContent {
            scroll_preview_with_editor: Some(false),
            scroll_editor_with_preview: Some(false),
            mark_editors_selection: Some(true),
            double_click_to_switch_to_editor: Some(true),
            open_markdown_links_in_preview: Some(false),
            breaks: Some(true),
            linkify: Some(false),
            front_matter: Some(FrontMatterMode::Hide),
            ..Default::default()
        }));
        assert!(!settings.scroll_preview_with_editor);
        assert!(!settings.scroll_editor_with_preview);
        assert!(settings.mark_editors_selection);
        assert!(settings.double_click_to_switch_to_editor);
        assert!(!settings.open_markdown_links_in_preview);
        assert!(settings.breaks);
        assert!(!settings.linkify);
        assert_eq!(settings.front_matter, FrontMatterMode::Hide);
    }
}
