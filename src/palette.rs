use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

const MAX_QUICK_OPEN_FILES: usize = 20_000;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum PaletteMode {
    Command,
    QuickOpen,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum CommandId {
    Save,
    SaveAs,
    NewTab,
    CloseTab,
    Quit,
    ToggleSoftWrap,
    ToggleWhitespace,
    ToggleFileTree,
    ToggleLineEnding,
    Find,
    Replace,
    Undo,
    Redo,
    SelectAll,
    NextTab,
    PrevTab,
    RefreshFileTree,
    FormatMarkdown,
    OpenMarkdownSettings,
    TriggerCompletion,
    OpenTerminal,
    ToggleComment,
    OpenGitPanel,
    OpenGitGraph,
    GitStageCurrentFile,
    GitUnstageCurrentFile,
    GitStageAll,
    GitCommit,
    GitPush,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PalettePayload {
    Command(CommandId),
    File(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub label: String,
    pub detail: String,
    pub payload: PalettePayload,
}

/// Fuzzy-searchable Command Palette (`F1` / `Ctrl+Shift+P`) and Quick Open (`Ctrl+P`).
pub struct Palette {
    pub open: bool,
    pub mode: PaletteMode,
    pub query: String,
    pub query_cursor: usize,
    pub all_items: Vec<PaletteItem>,
    pub filtered: Vec<(usize, u32)>,
    pub selected: usize,
    pub scroll_y: usize,
    matcher: Matcher,
}

impl Default for Palette {
    fn default() -> Self {
        Self::new()
    }
}

impl Palette {
    pub fn new() -> Self {
        Self {
            open: false,
            mode: PaletteMode::Command,
            query: String::new(),
            query_cursor: 0,
            all_items: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            scroll_y: 0,
            matcher: Matcher::new(Config::DEFAULT),
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.query_cursor = 0;
        self.all_items.clear();
        self.filtered.clear();
        self.selected = 0;
        self.scroll_y = 0;
    }

    /// Opens the Command Palette with all built-in editor commands.
    pub fn open_commands(&mut self) {
        self.open = true;
        self.mode = PaletteMode::Command;
        self.query.clear();
        self.query_cursor = 0;
        self.matcher.config = Config::DEFAULT;

        let cmds = [
            ("File: Save", "Ctrl+S", CommandId::Save),
            ("File: Save As...", "", CommandId::SaveAs),
            ("File: New Tab", "Ctrl+N", CommandId::NewTab),
            ("File: Close Tab", "Ctrl+W", CommandId::CloseTab),
            ("File: Quit", "Ctrl+Q", CommandId::Quit),
            ("View: Toggle Word Wrap (Soft Wrap)", "Alt+Z", CommandId::ToggleSoftWrap),
            ("View: Toggle Whitespace Visualization", "Alt+W", CommandId::ToggleWhitespace),
            ("View: Toggle File Tree Sidebar", "Ctrl+B", CommandId::ToggleFileTree),
            ("File: Toggle Line Ending (LF / CRLF)", "", CommandId::ToggleLineEnding),
            ("Search: Find", "Ctrl+F", CommandId::Find),
            ("Search: Replace", "Ctrl+H", CommandId::Replace),
            ("Edit: Undo", "Ctrl+Z", CommandId::Undo),
            ("Edit: Redo", "Ctrl+Y / Ctrl+Shift+Z", CommandId::Redo),
            ("Edit: Select All", "Ctrl+A", CommandId::SelectAll),
            ("View: Next Tab", "Ctrl+PageDown", CommandId::NextTab),
            ("View: Previous Tab", "Ctrl+PageUp", CommandId::PrevTab),
            ("Files: Refresh File Tree", "", CommandId::RefreshFileTree),
            ("Markdown: Format Document / Table", "Alt+Shift+F", CommandId::FormatMarkdown),
            (
                "Settings: Markdown Format Settings...",
                "Ctrl+, / Alt+,",
                CommandId::OpenMarkdownSettings,
            ),
            (
                "Edit: Trigger Completion",
                "Ctrl+Space / Alt+/",
                CommandId::TriggerCompletion,
            ),
            (
                "Terminal: Open Shell",
                "Ctrl+T / Ctrl+` / Alt+T",
                CommandId::OpenTerminal,
            ),
            (
                "Edit: Toggle Line Comment",
                "Ctrl+/",
                CommandId::ToggleComment,
            ),
            (
                "Git: Open Source Control",
                "Ctrl+G",
                CommandId::OpenGitPanel,
            ),
            ("Git: Show Commit Graph", "", CommandId::OpenGitGraph),
            (
                "Git: Stage Current File",
                "",
                CommandId::GitStageCurrentFile,
            ),
            (
                "Git: Unstage Current File",
                "",
                CommandId::GitUnstageCurrentFile,
            ),
            ("Git: Stage All Changes", "", CommandId::GitStageAll),
            ("Git: Commit...", "", CommandId::GitCommit),
            ("Git: Push", "", CommandId::GitPush),
        ];

        self.all_items = cmds
            .into_iter()
            .map(|(label, shortcut, id)| PaletteItem {
                label: label.to_string(),
                detail: shortcut.to_string(),
                payload: PalettePayload::Command(id),
            })
            .collect();

        self.update_filter();
    }

    /// Opens Quick Open, scanning workspace files while respecting `.gitignore`.
    pub fn open_files(&mut self, root: &Path) {
        self.open = true;
        self.mode = PaletteMode::QuickOpen;
        self.query.clear();
        self.query_cursor = 0;
        self.matcher.config = Config::DEFAULT.match_paths();

        let mut items = Vec::new();
        let walker = WalkBuilder::new(root)
            .hidden(false)
            .git_ignore(true)
            .filter_entry(|entry| entry.file_name() != ".git")
            .build();

        for result in walker {
            let Ok(entry) = result else {
                continue;
            };
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let abs = entry.path().to_path_buf();
            let rel = abs
                .strip_prefix(root)
                .unwrap_or(&abs)
                .to_string_lossy()
                .into_owned();
            items.push(PaletteItem {
                label: rel,
                detail: String::new(),
                payload: PalettePayload::File(abs),
            });
            if items.len() >= MAX_QUICK_OPEN_FILES {
                break;
            }
        }

        items.sort_by_key(|a| a.label.to_lowercase());
        self.all_items = items;
        self.update_filter();
    }

    /// Recomputes fuzzy matches using `nucleo-matcher` and resets selection to top.
    pub fn update_filter(&mut self) {
        self.filtered.clear();
        if self.query.trim().is_empty() {
            for idx in 0..self.all_items.len() {
                self.filtered.push((idx, 0));
            }
        } else {
            let pattern = Pattern::parse(&self.query, CaseMatching::Ignore, Normalization::Smart);
            let mut buf = Vec::new();
            for (idx, item) in self.all_items.iter().enumerate() {
                let haystack = Utf32Str::new(&item.label, &mut buf);
                if let Some(score) = pattern.score(haystack, &mut self.matcher) {
                    self.filtered.push((idx, score));
                }
            }
            self.filtered.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        }
        self.selected = 0;
        self.scroll_y = 0;
    }

    pub fn move_up(&mut self, max_rows: usize) {
        if self.selected > 0 {
            self.selected -= 1;
            self.ensure_visible(max_rows);
        }
    }

    pub fn move_down(&mut self, max_rows: usize) {
        if self.selected + 1 < self.filtered.len() {
            self.selected += 1;
            self.ensure_visible(max_rows);
        }
    }

    pub fn ensure_visible(&mut self, max_rows: usize) {
        if max_rows == 0 {
            return;
        }
        if self.selected < self.scroll_y {
            self.scroll_y = self.selected;
        } else if self.selected >= self.scroll_y + max_rows {
            self.scroll_y = self.selected + 1 - max_rows;
        }
    }

    pub fn selected_payload(&self) -> Option<PalettePayload> {
        let (item_idx, _) = *self.filtered.get(self.selected)?;
        Some(self.all_items.get(item_idx)?.payload.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn command_palette_fuzzy_matches_wrap_and_whitespace() {
        let mut pal = Palette::new();
        pal.open_commands();
        assert!(!pal.filtered.is_empty());

        pal.query = "wrap".to_string();
        pal.update_filter();
        assert_eq!(
            pal.selected_payload(),
            Some(PalettePayload::Command(CommandId::ToggleSoftWrap))
        );

        pal.query = "crlf".to_string();
        pal.update_filter();
        assert_eq!(
            pal.selected_payload(),
            Some(PalettePayload::Command(CommandId::ToggleLineEnding))
        );

        pal.query = "term".to_string();
        pal.update_filter();
        assert_eq!(
            pal.selected_payload(),
            Some(PalettePayload::Command(CommandId::OpenTerminal))
        );

        pal.query = "comment".to_string();
        pal.update_filter();
        assert_eq!(
            pal.selected_payload(),
            Some(PalettePayload::Command(CommandId::ToggleComment))
        );

        pal.query = "graph".to_string();
        pal.update_filter();
        assert_eq!(
            pal.selected_payload(),
            Some(PalettePayload::Command(CommandId::OpenGitGraph))
        );

        pal.query = "push".to_string();
        pal.update_filter();
        assert_eq!(
            pal.selected_payload(),
            Some(PalettePayload::Command(CommandId::GitPush))
        );
    }

    #[test]
    fn quick_open_scans_files_and_ranks_nested_paths() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("terminal_editor_pal_{unique}"));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("Cargo.toml"), "").unwrap();
        fs::write(root.join("src").join("buffer.rs"), "").unwrap();
        fs::write(root.join("src").join("editor.rs"), "").unwrap();

        let mut pal = Palette::new();
        pal.open_files(&root);
        assert_eq!(pal.filtered.len(), 3);

        pal.query = "buf".to_string();
        pal.update_filter();
        assert_eq!(
            pal.selected_payload(),
            Some(PalettePayload::File(root.join("src").join("buffer.rs")))
        );

        let _ = fs::remove_dir_all(root);
    }
}
