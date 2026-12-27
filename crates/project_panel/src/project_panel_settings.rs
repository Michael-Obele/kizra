use std::sync::Arc;

use editor::{EditorSettings, ui_scrollbar_settings_from_raw};
use gpui::Pixels;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use settings::{
    DockSide, FolderIndicator, IntoGpui, ProjectPanelEntrySpacing, ProjectPanelSortMode,
    ProjectPanelSortOrder, ProjectPanelTitleTooltipDelay, RegisterSetting, Settings,
    ShowDiagnostics, ShowIndentGuides,
};
use ui::scrollbars::{ScrollbarVisibility, ShowScrollbar};
use util::paths::{PathMatcher, PathStyle};

#[derive(Deserialize, Debug, Clone, PartialEq, RegisterSetting)]
pub struct ProjectPanelSettings {
    pub button: bool,
    pub hide_gitignore: bool,
    pub default_width: Pixels,
    pub title_tooltip_delay: ProjectPanelTitleTooltipDelay,
    pub dock: DockSide,
    pub entry_spacing: ProjectPanelEntrySpacing,
    pub file_icons: bool,
    pub folder_indicator: FolderIndicator,
    pub git_status: bool,
    pub indent_size: f32,
    pub indent_guides: IndentGuidesSettings,
    pub sticky_scroll: bool,
    pub auto_reveal_entries: bool,
    pub auto_fold_dirs: bool,
    pub bold_folder_labels: bool,
    pub starts_open: bool,
    pub scrollbar: ScrollbarSettings,
    pub show_diagnostics: ShowDiagnostics,
    pub hide_root: bool,
    pub hide_hidden: bool,
    pub drag_and_drop: bool,
    pub auto_open: AutoOpenSettings,
    pub sort_mode: ProjectPanelSortMode,
    pub sort_order: ProjectPanelSortOrder,
    pub diagnostic_badges: bool,
    pub git_status_indicator: bool,
    pub file_nesting: Arc<FileNestingSettings>,
}

/// Compiled file-nesting settings: whether nesting is on, plus the ordered
/// parent-pattern rules used to regroup sibling entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileNestingSettings {
    pub enabled: bool,
    pub patterns: Arc<Vec<CompiledFileNestingPattern>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CompiledFileNestingPattern {
    pub parent_pattern: String,
    #[serde(skip, default = "empty_parent_matcher")]
    pub parent_matcher: PathMatcher,
    pub child_patterns: Vec<String>,
}

fn empty_parent_matcher() -> PathMatcher {
    PathMatcher::new_lenient(Vec::<&str>::new(), PathStyle::Unix, |_| {})
}

impl<'de> Deserialize<'de> for FileNestingSettings {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let content =
            settings::ProjectPanelFileNestingSettingsContent::deserialize(deserializer)?;
        Ok(Self::from_content(Some(content)))
    }
}

impl FileNestingSettings {
    pub fn from_content(
        content: Option<settings::ProjectPanelFileNestingSettingsContent>,
    ) -> Self {
        let content = content.unwrap_or_default();
        let enabled = content.enabled.unwrap_or(true);
        let patterns = match content.patterns {
            Some(user_patterns) => user_patterns
                .into_iter()
                .map(|(parent, children)| (parent, children))
                .collect::<Vec<_>>(),
            None => default_file_nesting_patterns(),
        };
        Self {
            enabled,
            patterns: Arc::new(compile_file_nesting_patterns(patterns)),
        }
    }
}

pub const MAX_FILE_NESTING_PATTERNS: usize = 512;
pub const MAX_FILE_NESTING_PATTERN_LENGTH: usize = 256;

pub fn compile_file_nesting_patterns(
    patterns: Vec<(String, Vec<String>)>,
) -> Vec<CompiledFileNestingPattern> {
    let mut compiled: Vec<CompiledFileNestingPattern> = Vec::new();
    let mut warned_over_cap = false;
    for (parent_pattern, child_patterns) in patterns {
        if compiled.len() >= MAX_FILE_NESTING_PATTERNS {
            if !warned_over_cap {
                warned_over_cap = true;
                log::warn!(
                    "project_panel.file_nesting: more than {MAX_FILE_NESTING_PATTERNS} parent patterns; extra patterns dropped"
                );
            }
            continue;
        }
        if parent_pattern.chars().count() > MAX_FILE_NESTING_PATTERN_LENGTH {
            log::warn!(
                "project_panel.file_nesting: dropping over-long parent pattern"
            );
            continue;
        }
        if parent_pattern.matches('*').count() > 1 {
            log::warn!(
                "project_panel.file_nesting: dropping parent pattern with more than one '*': {parent_pattern}"
            );
            continue;
        }
        let mut compiled_children: Vec<String> = Vec::new();
        for child_pattern in child_patterns {
            let child_pattern = child_pattern.trim().to_owned();
            if child_pattern.is_empty() {
                continue;
            }
            if child_pattern.chars().count() > MAX_FILE_NESTING_PATTERN_LENGTH {
                log::warn!(
                    "project_panel.file_nesting: dropping over-long child pattern under {parent_pattern}"
                );
                continue;
            }
            if child_pattern.contains('/') {
                log::warn!(
                    "project_panel.file_nesting: dropping child pattern containing '/': {child_pattern}"
                );
                continue;
            }
            compiled_children.push(child_pattern);
        }
        compiled.push(CompiledFileNestingPattern {
            parent_matcher: PathMatcher::new_lenient(
                [&parent_pattern],
                PathStyle::Unix,
                |_| {},
            ),
            parent_pattern,
            child_patterns: compiled_children,
        });
    }
    compiled
}

pub fn default_file_nesting_patterns() -> Vec<(String, Vec<String>)> {
    DEFAULT_FILE_NESTING_PATTERNS
        .iter()
        .map(|(parent, children)| {
            (
                parent.to_string(),
                children
                    .split(',')
                    .map(|child| child.trim().to_owned())
                    .filter(|child| !child.is_empty())
                    .collect(),
            )
        })
        .collect()
}

/// The substring of `name` matched by the single `*` in `parent_pattern`,
/// or `None` when the pattern does not match `name` at all.
pub fn nesting_parent_capture(parent_pattern: &str, name: &str) -> Option<String> {
    let Some(star) = parent_pattern.find('*') else {
        return (parent_pattern == name).then(String::new);
    };
    let (prefix, suffix) = (&parent_pattern[..star], &parent_pattern[star + 1..]);
    let rest = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
    Some(rest.to_owned())
}

/// Substitutes VS Code file-nesting tokens in a child pattern. AntFu's
/// defaults spell the capture token `$(capture)` (no brace), so that form
/// is accepted alongside `${capture}`.
pub fn substitute_nesting_tokens(
    pattern: &str,
    capture: &str,
    basename: &str,
    extname: &str,
    dirname: &str,
) -> String {
    pattern
        .replace("${capture}", capture)
        .replace("$(capture)", capture)
        .replace("${basename}", basename)
        .replace("${extname}", extname)
        .replace("${dirname}", dirname)
}

#[derive(Copy, Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct IndentGuidesSettings {
    pub show: ShowIndentGuides,
}

#[derive(Copy, Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct ScrollbarSettings {
    /// When to show the scrollbar in the project panel.
    ///
    /// Default: inherits editor scrollbar settings
    pub show: Option<ShowScrollbar>,
    /// Whether to allow horizontal scrolling in the project panel.
    /// When false, the view is locked to the leftmost position and long file names are clipped.
    ///
    /// Default: true
    pub horizontal_scroll: bool,
}

#[derive(Copy, Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct AutoOpenSettings {
    pub on_create: bool,
    pub on_paste: bool,
    pub on_drop: bool,
}

impl AutoOpenSettings {
    #[inline]
    pub fn should_open_on_create(self) -> bool {
        self.on_create
    }

    #[inline]
    pub fn should_open_on_paste(self) -> bool {
        self.on_paste
    }

    #[inline]
    pub fn should_open_on_drop(self) -> bool {
        self.on_drop
    }
}

#[derive(Default)]
pub(crate) struct ProjectPanelScrollbarProxy;

impl ScrollbarVisibility for ProjectPanelScrollbarProxy {
    fn visibility(&self, cx: &ui::App) -> ShowScrollbar {
        ProjectPanelSettings::get_global(cx)
            .scrollbar
            .show
            .unwrap_or_else(|| EditorSettings::get_global(cx).scrollbar.show)
    }
}

impl Settings for ProjectPanelSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let project_panel = content.project_panel.clone().unwrap();
        Self {
            button: project_panel.button.unwrap(),
            hide_gitignore: project_panel.hide_gitignore.unwrap(),
            default_width: project_panel.default_width.unwrap().into_gpui(),
            dock: project_panel.dock.unwrap(),
            title_tooltip_delay: project_panel.title_tooltip_delay.unwrap(),
            entry_spacing: project_panel.entry_spacing.unwrap(),
            file_icons: project_panel.file_icons.unwrap(),
            folder_indicator: project_panel.folder_indicator.unwrap(),
            git_status: project_panel.git_status.unwrap()
                && content
                    .git
                    .as_ref()
                    .unwrap()
                    .enabled
                    .unwrap()
                    .is_git_status_enabled(),
            indent_size: *project_panel.indent_size.unwrap(),
            indent_guides: IndentGuidesSettings {
                show: project_panel.indent_guides.unwrap().show.unwrap(),
            },
            sticky_scroll: project_panel.sticky_scroll.unwrap(),
            auto_reveal_entries: project_panel.auto_reveal_entries.unwrap(),
            auto_fold_dirs: project_panel.auto_fold_dirs.unwrap(),
            bold_folder_labels: project_panel.bold_folder_labels.unwrap(),
            starts_open: project_panel.starts_open.unwrap(),
            scrollbar: {
                let scrollbar = project_panel.scrollbar.unwrap();
                ScrollbarSettings {
                    show: scrollbar.show.map(ui_scrollbar_settings_from_raw),
                    horizontal_scroll: scrollbar.horizontal_scroll.unwrap(),
                }
            },
            show_diagnostics: project_panel.show_diagnostics.unwrap(),
            hide_root: project_panel.hide_root.unwrap(),
            hide_hidden: project_panel.hide_hidden.unwrap(),
            drag_and_drop: project_panel.drag_and_drop.unwrap(),
            auto_open: {
                let auto_open = project_panel.auto_open.unwrap();
                AutoOpenSettings {
                    on_create: auto_open.on_create.unwrap(),
                    on_paste: auto_open.on_paste.unwrap(),
                    on_drop: auto_open.on_drop.unwrap(),
                }
            },
            sort_mode: project_panel.sort_mode.unwrap(),
            sort_order: project_panel.sort_order.unwrap(),
            diagnostic_badges: project_panel.diagnostic_badges.unwrap(),
            git_status_indicator: project_panel.git_status_indicator.unwrap(),
            file_nesting: Arc::new(FileNestingSettings::from_content(
                project_panel.file_nesting,
            )),
        }
    }
}

// Default file-nesting patterns, ported from antfu/vscode-file-nesting-config:
// https://github.com/antfu/vscode-file-nesting-config (README patterns block,
// updated 2026-06-24). Child values keep VS Code comma-separated form.
pub static DEFAULT_FILE_NESTING_PATTERNS: &[(&str, &str)] = &[
    (".agent", ".agent, .claude, .cline, .codebuddy, .codex, .commandcode, .continue, .crush, .cursor, .factory, .gemini, .goose, .junie, .kilocode, .kiro, .kode, .mcpjam, .mux, .neovate, .opencode, .openhands, .pi, .pochi, .qoder, .qwen, .roo, .trae, .windsurf, .zencoder"),
    (".clang-tidy", ".clang-format, .clangd, compile_commands.json"),
    (".env", "*.env, .env.*, .envrc, env.d.ts"),
    (".gitignore", ".gitattributes, .gitmodules, .gitmessage, .lfsconfig, .mailmap, .git-blame*"),
    (".project", ".classpath"),
    ("+layout.svelte", "+layout.ts,+layout.js,+layout.server.ts,+layout.server.js,+layout.gql"),
    ("+page.svelte", "+page.server.ts,+page.server.js,+page.ts,+page.js,+page.gql"),
    ("AGENTS.md", ".clinerules, .cursorrules, .replit.md, .windsurfrules, AGENT.md, CLAUDE.local.md, CLAUDE.md, GEMINI.md"),
    ("ansible.cfg", "ansible.cfg, .ansible-lint, requirements.yml"),
    ("app.config.*", "*.env, .babelrc*, .codecov, .cssnanorc*, .env.*, .envrc, .htmlnanorc*, .lighthouserc.*, .mocha*, .postcssrc*, .terserrc*, api-extractor.json, ava.config.*, babel.config.*, capacitor.config.*, content.config.*, contentlayer.config.*, cssnano.config.*, cypress.*, env.d.ts, formkit.config.*, formulate.config.*, histoire.config.*, htmlnanorc.*, i18n.config.*, ionic.config.*, jasmine.*, jest.config.*, jsconfig.*, karma*, lighthouserc.*, panda.config.*, playwright.config.*, postcss.config.*, puppeteer.config.*, react-router.config.*, rspack.config.*, sst.config.*, svgo.config.*, tailwind.config.*, tsconfig.*, tsdoc.*, uno.config.*, unocss.config.*, vitest.config.*, vuetify.config.*, webpack.config.*, windi.config.*"),
    ("application.properties", "*.properties"),
    ("artisan", "*.env, .babelrc*, .codecov, .cssnanorc*, .env.*, .envrc, .htmlnanorc*, .lighthouserc.*, .mocha*, .postcssrc*, .terserrc*, api-extractor.json, ava.config.*, babel.config.*, capacitor.config.*, content.config.*, contentlayer.config.*, cssnano.config.*, cypress.*, env.d.ts, formkit.config.*, formulate.config.*, histoire.config.*, htmlnanorc.*, i18n.config.*, ionic.config.*, jasmine.*, jest.config.*, jsconfig.*, karma*, lighthouserc.*, panda.config.*, playwright.config.*, postcss.config.*, puppeteer.config.*, react-router.config.*, rspack.config.*, server.php, sst.config.*, svgo.config.*, tailwind.config.*, tsconfig.*, tsdoc.*, uno.config.*, unocss.config.*, vitest.config.*, vuetify.config.*, webpack.config.*, webpack.mix.js, windi.config.*"),
    ("astro.config.*", "*.env, .babelrc*, .codecov, .cssnanorc*, .env.*, .envrc, .htmlnanorc*, .lighthouserc.*, .mocha*, .postcssrc*, .terserrc*, api-extractor.json, ava.config.*, babel.config.*, capacitor.config.*, content.config.*, contentlayer.config.*, cssnano.config.*, cypress.*, env.d.ts, formkit.config.*, formulate.config.*, histoire.config.*, htmlnanorc.*, i18n.config.*, ionic.config.*, jasmine.*, jest.config.*, jsconfig.*, karma*, lighthouserc.*, panda.config.*, playwright.config.*, postcss.config.*, puppeteer.config.*, react-router.config.*, rspack.config.*, sst.config.*, svgo.config.*, tailwind.config.*, tsconfig.*, tsdoc.*, uno.config.*, unocss.config.*, vitest.config.*, vuetify.config.*, webpack.config.*, windi.config.*"),
    ("build-wrapper.log", "build-wrapper*.log, build-wrapper-dump*.json, build-wrapper-win*.exe, build-wrapper-linux*, build-wrapper-macosx*"),
    ("BUILD.bazel", "*.bzl, *.bazel, *.bazelrc, bazel.rc, .bazelignore, .bazelproject, .bazelversion, MODULE.bazel.lock, WORKSPACE"),
    ("build.gradle", "settings.gradle, gradlew, gradlew.bat, gradle.properties, gradle.lockfile"),
    ("build.gradle.kts", "settings.gradle.kts, gradlew, gradlew.bat, gradle.properties, gradle.lockfile"),
    ("Cargo.toml", ".clippy.toml, .rustfmt.toml, Cargo.Bazel.lock, Cargo.lock, clippy.toml, cross.toml, insta.yaml, rust-toolchain.toml, rustfmt.toml"),
    ("CMakeLists.txt", "*.cmake, *.cmake.in, .cmake-format.yaml, CMakePresets.json, CMakeCache.txt"),
    ("composer.json", ".php*.cache, composer.lock, phpunit.xml*, psalm*.xml"),
    ("default.nix", "shell.nix"),
    ("deno.json*", "*.env, .env.*, .envrc, api-extractor.json, deno.lock, env.d.ts, import-map.json, import_map.json, jsconfig.*, tsconfig.*, tsdoc.*"),
    ("Dockerfile", "*.dockerfile, .devcontainer.*, .dockerignore, Dockerfile*, captain-definition, compose.*, docker-compose.*, dockerfile*"),
    ("flake.nix", "default.nix, shell.nix, flake.lock"),
    ("gatsby-config.*", "*.env, .babelrc*, .codecov, .cssnanorc*, .env.*, .envrc, .htmlnanorc*, .lighthouserc.*, .mocha*, .postcssrc*, .terserrc*, api-extractor.json, ava.config.*, babel.config.*, capacitor.config.*, content.config.*, contentlayer.config.*, cssnano.config.*, cypress.*, env.d.ts, formkit.config.*, formulate.config.*, gatsby-browser.*, gatsby-node.*, gatsby-ssr.*, gatsby-transformer.*, histoire.config.*, htmlnanorc.*, i18n.config.*, ionic.config.*, jasmine.*, jest.config.*, jsconfig.*, karma*, lighthouserc.*, panda.config.*, playwright.config.*, postcss.config.*, puppeteer.config.*, react-router.config.*, rspack.config.*, sst.config.*, svgo.config.*, tailwind.config.*, tsconfig.*, tsdoc.*, uno.config.*, unocss.config.*, vitest.config.*, vuetify.config.*, webpack.config.*, windi.config.*"),
    ("gemfile", ".ruby-version, gemfile.lock"),
    ("go.mod", ".air*, go.sum"),
    ("go.work", "go.work.sum"),
    ("hatch.toml", ".editorconfig, .flake8, .isort.cfg, .python-version, hatch.toml, requirements*.in, requirements*.pip, requirements*.txt, tox.ini"),
    ("I*.cs", "$(capture).cs"),
    ("justfile", "*.just, .justfile"),
    ("Makefile", "*.mk"),
    ("mix.exs", ".credo.exs, .dialyzer_ignore.exs, .formatter.exs, .iex.exs, .tool-versions, mix.lock"),
    ("next.config.*", "*.env, .babelrc*, .codecov, .cssnanorc*, .env.*, .envrc, .htmlnanorc*, .lighthouserc.*, .mocha*, .postcssrc*, .terserrc*, api-extractor.json, ava.config.*, babel.config.*, capacitor.config.*, content.config.*, contentlayer.config.*, cssnano.config.*, cypress.*, env.d.ts, formkit.config.*, formulate.config.*, histoire.config.*, htmlnanorc.*, i18n.config.*, ionic.config.*, jasmine.*, jest.config.*, jsconfig.*, karma*, lighthouserc.*, next-env.d.ts, next-i18next.config.*, panda.config.*, playwright.config.*, postcss.config.*, puppeteer.config.*, react-router.config.*, rspack.config.*, sst.config.*, svgo.config.*, tailwind.config.*, tsconfig.*, tsdoc.*, uno.config.*, unocss.config.*, vitest.config.*, vuetify.config.*, webpack.config.*, windi.config.*"),
    ("nuxt.config.*", "*.env, .babelrc*, .codecov, .cssnanorc*, .env.*, .envrc, .htmlnanorc*, .lighthouserc.*, .mocha*, .nuxtignore, .nuxtrc, .postcssrc*, .terserrc*, api-extractor.json, ava.config.*, babel.config.*, capacitor.config.*, content.config.*, contentlayer.config.*, cssnano.config.*, cypress.*, env.d.ts, formkit.config.*, formulate.config.*, histoire.config.*, htmlnanorc.*, i18n.config.*, ionic.config.*, jasmine.*, jest.config.*, jsconfig.*, karma*, lighthouserc.*, nuxt.schema.*, panda.config.*, playwright.config.*, postcss.config.*, puppeteer.config.*, react-router.config.*, rspack.config.*, sst.config.*, svgo.config.*, tailwind.config.*, tsconfig.*, tsdoc.*, uno.config.*, unocss.config.*, vitest.config.*, vuetify.config.*, webpack.config.*, windi.config.*"),
    ("package.json", "*.code-workspace, .autocorrectignore, .autocorrectrc, .browserslist*, .circleci*, .commitlint*, .cspell*, .cursor*, .cz-config.js, .czrc, .dlint.json, .dprint.json*, .editorconfig, .eslint*, .firebase*, .flowconfig, .github*, .gitlab*, .gitmojirc.json, .gitpod*, .huskyrc*, .jslint*, .knip.*, .lintstagedrc*, .ls-lint.yml, .markdownlint*, .node-version, .nodemon*, .npm*, .nvmrc, .oxfmtrc.json, .oxfmtrc.json.bak, .oxfmtrc.jsonc, .oxlintrc.json, .oxlintrc.json.bak, .oxlintrc.jsonc, .pm2*, .pnp.*, .pnpm*, .prettier*, .pylintrc, .release-please*.json, .releaserc*, .ruff.toml, .sentry*, .shellcheckrc, .simple-git-hooks*, .stackblitz*, .styleci*, .stylelint*, .swcrc, .tazerc*, .textlint*, .tool-versions, .travis*, .versionrc*, .vscode*, .vsls.json, .watchman*, .windsurfrules, .xo-config*, .yamllint*, .yarnrc*, Procfile, alejandra.toml, apollo.config.*, appveyor*, azure-pipelines*, biome.json*, bower.json, build.config.*, bun.lock, bun.lockb, bunfig.toml, colada.options.ts, commitlint*, crowdin*, cspell*, cz.config.*, dangerfile*, dlint.json, dprint.json*, ec.config.*, electron-builder.*, eslint*, firebase.json, grunt*, gulp*, jenkins*, knip.*, lefthook.*, lerna*, lint-staged*, nest-cli.*, netlify*, nixpacks*, nodemon*, npm-shrinkwrap.json, nx.*, oxfmt.config.*, oxlint.config.*, package-lock.json, package.nls*.json, phpcs.xml, pm2.*, pnpm*, prettier*, pullapprove*, pyrightconfig.json, release-please*.json, release-tasks.sh, release.config.*, renovate*, rolldown.config.*, rollup.config.*, rspack*, ruff.toml, sentry.*.config.ts, simple-git-hooks*, sonar-project.properties, stylelint*, taze.config.*, tsdown.config.*, tslint*, tsup.config.*, turbo*, typedoc*, unlighthouse*, vercel*, vetur.config.*, webpack*, workspace.json, wrangler.*, xo.config.*, yarn*"),
    ("Pipfile", ".editorconfig, .flake8, .isort.cfg, .python-version, Pipfile, Pipfile.lock, requirements*.in, requirements*.pip, requirements*.txt, tox.ini"),
    ("pom.xml", "mvnw*"),
    ("pubspec.yaml", ".metadata, .packages, all_lint_rules.yaml, analysis_options.yaml, build.yaml, pubspec.lock, pubspec_overrides.yaml"),
    ("pyproject.toml", ".autocorrectignore, .autocorrectrc, .commitlint*, .cspell*, .dlint.json, .dprint.json*, .editorconfig, .eslint*, .flake8, .flowconfig, .isort.cfg, .jslint*, .lintstagedrc*, .ls-lint.yml, .markdownlint*, .oxfmtrc.json, .oxfmtrc.json.bak, .oxfmtrc.jsonc, .oxlintrc.json, .oxlintrc.json.bak, .oxlintrc.jsonc, .pdm-python, .pdm.toml, .prettier*, .pylintrc, .python-version, .ruff.toml, .shellcheckrc, .stylelint*, .textlint*, .xo-config*, .yamllint*, MANIFEST.in, Pipfile, Pipfile.lock, alejandra.toml, biome.json*, commitlint*, cspell*, dangerfile*, dlint.json, dprint.json*, eslint*, hatch.toml, lint-staged*, oxfmt.config.*, oxlint.config.*, pdm.lock, phpcs.xml, poetry.lock, poetry.toml, prettier*, pyproject.toml, pyrightconfig.json, requirements*.in, requirements*.pip, requirements*.txt, ruff.toml, setup.cfg, setup.py, stylelint*, tox.ini, tslint*, uv.lock, uv.toml, xo.config.*"),
    ("quasar.conf*", "*.env, .babelrc*, .codecov, .cssnanorc*, .env.*, .envrc, .htmlnanorc*, .lighthouserc.*, .mocha*, .postcssrc*, .terserrc*, api-extractor.json, ava.config.*, babel.config.*, capacitor.config.*, content.config.*, contentlayer.config.*, cssnano.config.*, cypress.*, env.d.ts, formkit.config.*, formulate.config.*, histoire.config.*, htmlnanorc.*, i18n.config.*, ionic.config.*, jasmine.*, jest.config.*, jsconfig.*, karma*, lighthouserc.*, panda.config.*, playwright.config.*, postcss.config.*, puppeteer.config.*, quasar.extensions.json, react-router.config.*, rspack.config.*, sst.config.*, svgo.config.*, tailwind.config.*, tsconfig.*, tsdoc.*, uno.config.*, unocss.config.*, vitest.config.*, vuetify.config.*, webpack.config.*, windi.config.*"),
    ("readme*", "AUTHORS, Authors, BACKERS*, Backers*, CHANGELOG*, CITATION*, CODEOWNERS, CODE_OF_CONDUCT*, CONTRIBUTING*, CONTRIBUTORS, CONTRIBUTORS.MD, CONTRIBUTORS.TXT, COPYING*, CREDITS, Changelog*, Citation*, Code_Of_Conduct*, Codeowners, Contributing*, Contributors, Contributors.md, Contributors.txt, Copying*, Credits, GOVERNANCE.MD, Governance.md, HISTORY.MD, History.md, LICENSE, LICENSE.MD, LICENSE.txt, License, License.md, License.txt, MAINTAINERS, Maintainers, README-*, README_*, RELEASE_NOTES*, ROADMAP.MD, Readme-*, Readme_*, Release_Notes*, Roadmap.md, SECURITY.MD, SPONSORS*, Security.md, Sponsors*, authors, backers*, changelog*, citation*, code_of_conduct*, codeowners, contributing*, contributors, contributors.md, contributors.txt, copying*, credits, governance.md, history.md, license, license.md, license.txt, maintainers, readme-*, readme_*, release_notes*, roadmap.md, security.md, sponsors*"),
    ("Readme*", "AUTHORS, Authors, BACKERS*, Backers*, CHANGELOG*, CITATION*, CODEOWNERS, CODE_OF_CONDUCT*, CONTRIBUTING*, CONTRIBUTORS, CONTRIBUTORS.MD, CONTRIBUTORS.TXT, COPYING*, CREDITS, Changelog*, Citation*, Code_Of_Conduct*, Codeowners, Contributing*, Contributors, Contributors.md, Contributors.txt, Copying*, Credits, GOVERNANCE.MD, Governance.md, HISTORY.MD, History.md, LICENSE, LICENSE.MD, LICENSE.txt, License, License.md, License.txt, MAINTAINERS, Maintainers, README-*, README_*, RELEASE_NOTES*, ROADMAP.MD, Readme-*, Readme_*, Release_Notes*, Roadmap.md, SECURITY.MD, SPONSORS*, Security.md, Sponsors*, authors, backers*, changelog*, citation*, code_of_conduct*, codeowners, contributing*, contributors, contributors.md, contributors.txt, copying*, credits, governance.md, history.md, license, license.md, license.txt, maintainers, readme-*, readme_*, release_notes*, roadmap.md, security.md, sponsors*"),
    ("README*", "AUTHORS, Authors, BACKERS*, Backers*, CHANGELOG*, CITATION*, CODEOWNERS, CODE_OF_CONDUCT*, CONTRIBUTING*, CONTRIBUTORS, CONTRIBUTORS.MD, CONTRIBUTORS.TXT, COPYING*, CREDITS, Changelog*, Citation*, Code_Of_Conduct*, Codeowners, Contributing*, Contributors, Contributors.md, Contributors.txt, Copying*, Credits, GOVERNANCE.MD, Governance.md, HISTORY.MD, History.md, LICENSE, LICENSE.MD, LICENSE.txt, License, License.md, License.txt, MAINTAINERS, Maintainers, README-*, README_*, RELEASE_NOTES*, ROADMAP.MD, Readme-*, Readme_*, Release_Notes*, Roadmap.md, SECURITY.MD, SPONSORS*, Security.md, Sponsors*, authors, backers*, changelog*, citation*, code_of_conduct*, codeowners, contributing*, contributors, contributors.md, contributors.txt, copying*, credits, governance.md, history.md, license, license.md, license.txt, maintainers, readme-*, readme_*, release_notes*, roadmap.md, security.md, sponsors*"),
    ("remix.config.*", "*.env, .babelrc*, .codecov, .cssnanorc*, .env.*, .envrc, .htmlnanorc*, .lighthouserc.*, .mocha*, .postcssrc*, .terserrc*, api-extractor.json, ava.config.*, babel.config.*, capacitor.config.*, content.config.*, contentlayer.config.*, cssnano.config.*, cypress.*, env.d.ts, formkit.config.*, formulate.config.*, histoire.config.*, htmlnanorc.*, i18n.config.*, ionic.config.*, jasmine.*, jest.config.*, jsconfig.*, karma*, lighthouserc.*, panda.config.*, playwright.config.*, postcss.config.*, puppeteer.config.*, react-router.config.*, remix.*, rspack.config.*, sst.config.*, svgo.config.*, tailwind.config.*, tsconfig.*, tsdoc.*, uno.config.*, unocss.config.*, vitest.config.*, vuetify.config.*, webpack.config.*, windi.config.*"),
    ("requirements.txt", ".editorconfig, .flake8, .isort.cfg, .python-version, requirements*.in, requirements*.pip, requirements*.txt, tox.ini"),
    ("rush.json", "*.code-workspace, .autocorrectignore, .autocorrectrc, .browserslist*, .circleci*, .commitlint*, .cspell*, .cursor*, .cz-config.js, .czrc, .dlint.json, .dprint.json*, .editorconfig, .eslint*, .firebase*, .flowconfig, .github*, .gitlab*, .gitmojirc.json, .gitpod*, .huskyrc*, .jslint*, .knip.*, .lintstagedrc*, .ls-lint.yml, .markdownlint*, .node-version, .nodemon*, .npm*, .nvmrc, .oxfmtrc.json, .oxfmtrc.json.bak, .oxfmtrc.jsonc, .oxlintrc.json, .oxlintrc.json.bak, .oxlintrc.jsonc, .pm2*, .pnp.*, .pnpm*, .prettier*, .pylintrc, .release-please*.json, .releaserc*, .ruff.toml, .sentry*, .shellcheckrc, .simple-git-hooks*, .stackblitz*, .styleci*, .stylelint*, .swcrc, .tazerc*, .textlint*, .tool-versions, .travis*, .versionrc*, .vscode*, .vsls.json, .watchman*, .windsurfrules, .xo-config*, .yamllint*, .yarnrc*, Procfile, alejandra.toml, apollo.config.*, appveyor*, azure-pipelines*, biome.json*, bower.json, build.config.*, bun.lock, bun.lockb, bunfig.toml, colada.options.ts, commitlint*, crowdin*, cspell*, cz.config.*, dangerfile*, dlint.json, dprint.json*, ec.config.*, electron-builder.*, eslint*, firebase.json, grunt*, gulp*, jenkins*, knip.*, lefthook.*, lerna*, lint-staged*, nest-cli.*, netlify*, nixpacks*, nodemon*, npm-shrinkwrap.json, nx.*, oxfmt.config.*, oxlint.config.*, package-lock.json, package.nls*.json, phpcs.xml, pm2.*, pnpm*, prettier*, pullapprove*, pyrightconfig.json, release-please*.json, release-tasks.sh, release.config.*, renovate*, rolldown.config.*, rollup.config.*, rspack*, ruff.toml, sentry.*.config.ts, simple-git-hooks*, sonar-project.properties, stylelint*, taze.config.*, tsdown.config.*, tslint*, tsup.config.*, turbo*, typedoc*, unlighthouse*, vercel*, vetur.config.*, webpack*, workspace.json, wrangler.*, xo.config.*, yarn*"),
    ("sanity.config.*", "sanity.cli.*, sanity.types.ts, schema.json"),
    ("setup.cfg", ".editorconfig, .flake8, .isort.cfg, .python-version, MANIFEST.in, requirements*.in, requirements*.pip, requirements*.txt, setup.cfg, tox.ini"),
    ("setup.py", ".editorconfig, .flake8, .isort.cfg, .python-version, MANIFEST.in, requirements*.in, requirements*.pip, requirements*.txt, setup.cfg, setup.py, tox.ini"),
    ("shims.d.ts", "*.d.ts"),
    ("svelte.config.*", "*.env, .babelrc*, .codecov, .cssnanorc*, .env.*, .envrc, .htmlnanorc*, .lighthouserc.*, .mocha*, .postcssrc*, .terserrc*, api-extractor.json, ava.config.*, babel.config.*, capacitor.config.*, content.config.*, contentlayer.config.*, cssnano.config.*, cypress.*, env.d.ts, formkit.config.*, formulate.config.*, histoire.config.*, houdini.config.*, htmlnanorc.*, i18n.config.*, ionic.config.*, jasmine.*, jest.config.*, jsconfig.*, karma*, lighthouserc.*, mdsvex.config.js, panda.config.*, playwright.config.*, postcss.config.*, puppeteer.config.*, react-router.config.*, rspack.config.*, sst.config.*, svgo.config.*, tailwind.config.*, tsconfig.*, tsdoc.*, uno.config.*, unocss.config.*, vite.config.*, vitest.config.*, vuetify.config.*, webpack.config.*, windi.config.*"),
    ("tauri.conf.json", "tauri.*.conf.json"),
    ("tauri.conf.json5", "tauri.*.conf.json5"),
    ("Tauri.toml", "Tauri.*.toml"),
    ("tsconfig.json", "tsconfig*.tsbuildinfo, tsconfig.*.json"),
    ("vite.config.*", "*.env, .babelrc*, .codecov, .cssnanorc*, .env.*, .envrc, .htmlnanorc*, .lighthouserc.*, .mocha*, .postcssrc*, .terserrc*, api-extractor.json, ava.config.*, babel.config.*, capacitor.config.*, content.config.*, contentlayer.config.*, cssnano.config.*, cypress.*, env.d.ts, formkit.config.*, formulate.config.*, histoire.config.*, htmlnanorc.*, i18n.config.*, ionic.config.*, jasmine.*, jest.config.*, jsconfig.*, karma*, lighthouserc.*, panda.config.*, playwright.config.*, postcss.config.*, puppeteer.config.*, react-router.config.*, rspack.config.*, sst.config.*, svgo.config.*, tailwind.config.*, tsconfig.*, tsdoc.*, uno.config.*, unocss.config.*, vitest.config.*, vuetify.config.*, webpack.config.*, windi.config.*"),
    ("vue.config.*", "*.env, .babelrc*, .codecov, .cssnanorc*, .env.*, .envrc, .htmlnanorc*, .lighthouserc.*, .mocha*, .postcssrc*, .terserrc*, api-extractor.json, ava.config.*, babel.config.*, capacitor.config.*, content.config.*, contentlayer.config.*, cssnano.config.*, cypress.*, env.d.ts, formkit.config.*, formulate.config.*, histoire.config.*, htmlnanorc.*, i18n.config.*, ionic.config.*, jasmine.*, jest.config.*, jsconfig.*, karma*, lighthouserc.*, panda.config.*, playwright.config.*, postcss.config.*, puppeteer.config.*, react-router.config.*, rspack.config.*, sst.config.*, svgo.config.*, tailwind.config.*, tsconfig.*, tsdoc.*, uno.config.*, unocss.config.*, vitest.config.*, vuetify.config.*, webpack.config.*, windi.config.*"),
    ("*.asax", "$(capture).*.cs, $(capture).*.vb"),
    ("*.ascx", "$(capture).*.cs, $(capture).*.vb"),
    ("*.ashx", "$(capture).*.cs, $(capture).*.vb"),
    ("*.aspx", "$(capture).*.cs, $(capture).*.vb"),
    ("*.axaml", "$(capture).axaml.cs"),
    ("*.bloc.dart", "$(capture).event.dart, $(capture).state.dart"),
    ("*.c", "$(capture).h"),
    ("*.cc", "$(capture).hpp, $(capture).h, $(capture).hxx, $(capture).hh"),
    ("*.cjs", "$(capture).cjs.map, $(capture).*.cjs, $(capture)_*.cjs"),
    ("*.component.ts", "$(capture).component.html, $(capture).component.spec.ts, $(capture).component.css, $(capture).component.scss, $(capture).component.sass, $(capture).component.less"),
    ("*.cpp", "$(capture).hpp, $(capture).h, $(capture).hxx, $(capture).hh"),
    ("*.cs", "$(capture).*.cs, $(capture).cs.uid"),
    ("*.cshtml", "$(capture).cshtml.cs, $(capture).cshtml.css"),
    ("*.csproj", "*.config, *proj.user, appsettings.*, bundleconfig.json, packages.lock.json"),
    ("*.css", "$(capture).css.map, $(capture).*.css"),
    ("*.cxx", "$(capture).hpp, $(capture).h, $(capture).hxx, $(capture).hh"),
    ("*.dart", "$(capture).freezed.dart, $(capture).g.dart, $(capture).mapper.dart"),
    ("*.db", "*.db-shm, *.db-wal"),
    ("*.ex", "$(capture).html.eex, $(capture).html.heex, $(capture).html.leex"),
    ("*.fs", "$(capture).fs.js, $(capture).fs.js.map, $(capture).fs.jsx, $(capture).fs.ts, $(capture).fs.tsx, $(capture).fs.rs, $(capture).fs.php, $(capture).fs.dart"),
    ("*.fsproj", "*.config, *proj.user, appsettings.*, bundleconfig.json, packages.lock.json"),
    ("*.gd", "$(capture).gd.uid"),
    ("*.gdshader", "$(capture).gdshader.uid"),
    ("*.gdshaderinc", "$(capture).gdshaderinc.uid"),
    ("*.go", "$(capture)_test.go"),
    ("*.java", "$(capture).class"),
    ("*.js", "$(capture).js.map, $(capture).*.js, $(capture)_*.js, $(capture).d.ts, $(capture).d.ts.map, $(capture).js.flow"),
    ("*.jsx", "$(capture).js, $(capture).*.jsx, $(capture)_*.js, $(capture)_*.jsx, $(capture).css, $(capture).module.css, $(capture).less, $(capture).module.less, $(capture).module.less.d.ts, $(capture).scss, $(capture).module.scss, $(capture).module.scss.d.ts"),
    ("*.master", "$(capture).*.cs, $(capture).*.vb"),
    ("*.md", "$(capture).*"),
    ("*.mjs", "$(capture).mjs.map, $(capture).*.mjs, $(capture)_*.mjs"),
    ("*.module.ts", "$(capture).resolver.ts, $(capture).controller.ts, $(capture).service.ts"),
    ("*.mts", "$(capture).mts.map, $(capture).*.mts, $(capture)_*.mts"),
    ("*.proto", "$(capture).pb.go, $(capture).pb.micro.go"),
    ("*.pubxml", "$(capture).pubxml.user"),
    ("*.py", "$(capture).pyi"),
    ("*.razor", "$(capture).razor.cs, $(capture).razor.css, $(capture).razor.scss"),
    ("*.resx", "$(capture).*.resx, $(capture).designer.cs, $(capture).designer.vb"),
    ("*.tex", "$(capture).acn, $(capture).acr, $(capture).alg, $(capture).aux, $(capture).bbl, $(capture).bbl-SAVE-ERROR, $(capture).bcf, $(capture).bib, $(capture).blg, $(capture).fdb_latexmk, $(capture).fls, $(capture).glg, $(capture).glo, $(capture).gls, $(capture).idx, $(capture).ind, $(capture).ist, $(capture).lof, $(capture).log, $(capture).lot, $(capture).nav, $(capture).out, $(capture).run.xml, $(capture).snm, $(capture).synctex.gz, $(capture).toc, $(capture).xdv"),
    ("*.ts", "$(capture).js, $(capture).d.ts.map, $(capture).*.ts, $(capture)_*.js, $(capture)_*.ts"),
    ("*.tsx", "$(capture).ts, $(capture).*.ts, $(capture).*.tsx, $(capture)_*.ts, $(capture)_*.tsx, $(capture).css, $(capture).module.css, $(capture).less, $(capture).module.less, $(capture).module.less.d.ts, $(capture).scss, $(capture).module.scss, $(capture).module.scss.d.ts, $(capture).css.ts"),
    ("*.vbproj", "*.config, *proj.user, appsettings.*, bundleconfig.json, packages.lock.json"),
    ("*.vue", "$(capture).*.ts, $(capture).*.js, $(capture).story.vue"),
    ("*.w", "$(capture).*.w, I$(capture).w"),
    ("*.wat", "$(capture).wasm"),
    ("*.xaml", "$(capture).xaml.cs"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_file_nesting_defaults_when_absent() {
        let settings = FileNestingSettings::from_content(None);
        assert!(settings.enabled);
        assert!(!settings.patterns.is_empty());
        assert!(
            settings
                .patterns
                .iter()
                .any(|pattern| pattern.parent_pattern == "*.ts"),
            "antfu defaults include the *.ts rule"
        );
        assert!(
            settings
                .patterns
                .iter()
                .any(|pattern| pattern.parent_pattern == ".env"),
            "antfu defaults include the .env rule"
        );
    }

    #[test]
    fn test_file_nesting_user_patterns_replace_defaults() {
        let mut user_patterns = collections::IndexMap::default();
        user_patterns.insert("mine".to_string(), vec!["mine.child".to_string()]);
        let settings = FileNestingSettings::from_content(Some(
            settings::ProjectPanelFileNestingSettingsContent {
                enabled: None,
                patterns: Some(user_patterns),
            },
        ));
        assert_eq!(settings.patterns.len(), 1);
        assert_eq!(settings.patterns[0].parent_pattern, "mine");

        let empty = FileNestingSettings::from_content(Some(
            settings::ProjectPanelFileNestingSettingsContent {
                enabled: Some(false),
                patterns: Some(collections::IndexMap::default()),
            },
        ));
        assert!(!empty.enabled);
        assert!(empty.patterns.is_empty());
    }

    #[test]
    fn test_compile_drops_dead_and_over_cap_patterns() {
        let over_long = "x".repeat(MAX_FILE_NESTING_PATTERN_LENGTH + 1);
        let compiled = compile_file_nesting_patterns(vec![
            // More than one '*' cannot produce a capture: dropped.
            ("a*b*c".to_string(), vec!["child".to_string()]),
            // Slash children and over-long children dropped; valid kept.
            (
                "ok".to_string(),
                vec!["a/b".to_string(), "fine".to_string(), over_long.clone()],
            ),
            // Over-long parent dropped.
            (over_long, vec!["x".to_string()]),
        ]);
        assert_eq!(compiled.len(), 1);
        assert_eq!(compiled[0].parent_pattern, "ok");
        assert_eq!(compiled[0].child_patterns, vec!["fine".to_string()]);

        let many: Vec<(String, Vec<String>)> = (0..(MAX_FILE_NESTING_PATTERNS + 10))
            .map(|index| (format!("parent{index}"), vec!["child".to_string()]))
            .collect();
        assert_eq!(
            compile_file_nesting_patterns(many).len(),
            MAX_FILE_NESTING_PATTERNS
        );
    }

    #[test]
    fn test_nesting_parent_capture() {
        assert_eq!(
            nesting_parent_capture("*.ts", "foo.test.ts").as_deref(),
            Some("foo.test")
        );
        assert_eq!(nesting_parent_capture("package.json", "package.json").as_deref(), Some(""));
        assert_eq!(nesting_parent_capture("package.json", "other.json"), None);
        assert_eq!(nesting_parent_capture("*.ts", "foo.js"), None);
    }

    #[test]
    fn test_substitute_nesting_tokens() {
        assert_eq!(
            substitute_nesting_tokens("$(capture).js", "foo", "foo", "ts", "src"),
            "foo.js"
        );
        assert_eq!(
            substitute_nesting_tokens("${capture}.js.map", "foo", "foo", "ts", "src"),
            "foo.js.map"
        );
        assert_eq!(
            substitute_nesting_tokens("${basename}.${extname}", "", "foo", "ts", "src"),
            "foo.ts"
        );
    }
}
