use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

use crate::buffer::{BufferEdit, Position, Selection, TextBuffer};
use crate::clipboard::ClipboardManager;
use crate::completion::{COMPLETION_MAX_VISIBLE_ROWS, CompletionState, is_ident_char};
use crate::config::{AppConfig, MarkdownFormatConfig};
use crate::editor::{EditorView, SearchField, SearchState, wrapped_xy_to_position};
use crate::file_tree::FileTree;
use crate::git::{
    self, GitFileSection, GitGraphLine, GitStatusSnapshot,
};
use crate::highlight::{CommentStyle, Highlighter, LanguageId};
use crate::input::{Action, map_key_event};
use crate::markdown::{format_markdown_buffer, format_table_at_line};
use crate::palette::{CommandId, Palette, PalettePayload};
use crate::shell::format_exit_status_message;

const DOUBLE_CLICK_MS: u128 = 400;
const STATUS_MSG_TTL: Duration = Duration::from_secs(4);

/// Represents an open document (buffer + file path + syntax highlighter), separated from
/// `EditorView` to keep future multi-pane splits and LSP diagnostics decoupled.
#[derive(Debug)]
pub struct Document {
    pub path: Option<PathBuf>,
    pub buffer: TextBuffer,
    pub highlighter: Highlighter,
}

impl Document {
    pub fn new_empty() -> Self {
        Self {
            path: None,
            buffer: TextBuffer::new(),
            highlighter: Highlighter::default(),
        }
    }

    pub fn from_file(path: PathBuf) -> Result<Self> {
        let buffer = TextBuffer::from_file(&path)?;
        let highlighter = Highlighter::from_path(&path, buffer.rope());
        Ok(Self {
            path: Some(path),
            buffer,
            highlighter,
        })
    }

    pub fn title(&self) -> String {
        self.path
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".to_string())
    }

    pub fn language_label(&self) -> &'static str {
        self.highlighter.language().display_name()
    }
}

/// An editor tab pairing a `Document` with its per-view state.
#[derive(Debug)]
pub struct Tab {
    pub doc: Document,
    pub view: EditorView,
}

impl Tab {
    pub fn new(doc: Document) -> Self {
        Self {
            doc,
            view: EditorView::default(),
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Focus {
    Editor,
    FileTree,
    SearchBar,
    Palette,
    ConfirmDialog,
    SaveAsPrompt,
    MarkdownSettings,
    GitPanel,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum GitPanelTab {
    Changes,
    Graph,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum GitPanelFocus {
    FileList,
    CommitInput,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum GitPanelAction {
    StageAll,
    UnstageAll,
    Commit,
    Push,
    Refresh,
}

/// UI state for the Git Source Control modal (`Ctrl+G`).
#[derive(Debug, Clone)]
pub struct GitPanelState {
    pub tab: GitPanelTab,
    pub snapshot: GitStatusSnapshot,
    pub selected: usize,
    pub scroll_y: usize,
    pub graph_lines: Vec<GitGraphLine>,
    pub graph_selected: usize,
    pub graph_scroll_y: usize,
    pub focus: GitPanelFocus,
    pub commit_message: String,
    pub commit_cursor: usize,
    pub last_output: Option<String>,
    pub last_error: Option<String>,
    pub pushing: bool,
}

impl Default for GitPanelState {
    fn default() -> Self {
        Self {
            tab: GitPanelTab::Changes,
            snapshot: GitStatusSnapshot::default(),
            selected: 0,
            scroll_y: 0,
            graph_lines: Vec::new(),
            graph_selected: 0,
            graph_scroll_y: 0,
            focus: GitPanelFocus::FileList,
            commit_message: String::new(),
            commit_cursor: 0,
            last_output: None,
            last_error: None,
            pushing: false,
        }
    }
}

impl GitPanelState {
    pub fn ensure_file_visible(&mut self, max_rows: usize) {
        if max_rows == 0 {
            return;
        }
        if self.selected < self.scroll_y {
            self.scroll_y = self.selected;
        } else if self.selected >= self.scroll_y + max_rows {
            self.scroll_y = self.selected + 1 - max_rows;
        }
    }

    pub fn ensure_graph_visible(&mut self, max_rows: usize) {
        if max_rows == 0 {
            return;
        }
        if self.graph_selected < self.graph_scroll_y {
            self.graph_scroll_y = self.graph_selected;
        } else if self.graph_selected >= self.graph_scroll_y + max_rows {
            self.graph_scroll_y = self.graph_selected + 1 - max_rows;
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    CloseTab(usize),
    Quit,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DialogButton {
    Save,
    Discard,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmDialogState {
    pub action: ConfirmAction,
    pub tab_index: usize,
    pub file_label: String,
    pub selected: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveAsState {
    pub tab_index: usize,
    pub input: String,
    pub cursor: usize,
    pub then_action: Option<ConfirmAction>,
}

/// Cached screen coordinates populated by `ui::render` for exact mouse hit-testing.
#[derive(Debug, Default, Clone)]
pub struct UiLayout {
    pub tab_bar: Rect,
    pub tab_rects: Vec<(Rect, Rect)>,
    pub new_tab_rect: Rect,
    pub terminal_btn_rect: Rect,
    pub git_btn_rect: Rect,
    pub file_tree_area: Option<Rect>,
    pub file_tree_inner: Rect,
    pub editor_area: Rect,
    pub gutter_width: u16,
    pub text_area: Rect,
    pub status_bar: Rect,
    pub dialog_buttons: Vec<(Rect, DialogButton)>,
    pub palette_item_rects: Vec<(Rect, usize)>,
    pub settings_popup: Option<Rect>,
    pub settings_item_rects: Vec<(Rect, usize)>,
    pub git_popup: Option<Rect>,
    pub git_list_area: Rect,
    pub git_tab_rects: Vec<(Rect, GitPanelTab)>,
    pub git_item_rects: Vec<(Rect, usize)>,
    pub git_commit_input_rect: Option<Rect>,
    pub git_action_buttons: Vec<(Rect, GitPanelAction)>,
    pub cursor_screen_pos: Option<(u16, u16)>,
    pub completion_popup: Option<Rect>,
    pub completion_item_rects: Vec<(Rect, usize)>,
}

/// Top-level application state.
pub struct App {
    pub tabs: Vec<Tab>,
    pub active_tab: usize,
    pub workspace_root: PathBuf,
    pub focus: Focus,
    pub clipboard: ClipboardManager,
    pub search: SearchState,
    pub file_tree: FileTree,
    pub palette: Palette,
    pub completion: CompletionState,
    pub git: GitPanelState,
    git_push_rx: Option<mpsc::Receiver<Result<String, String>>>,
    pub confirm_dialog: Option<ConfirmDialogState>,
    pub save_as: Option<SaveAsState>,
    pub config: AppConfig,
    pub settings_selected: usize,
    persist_config: bool,
    pub status_message: Option<(String, Instant)>,
    pub should_quit: bool,
    pub open_terminal_requested: bool,
    pub dragging_selection: bool,
    pub layout: UiLayout,
    last_click: Option<(Instant, u16, u16)>,
}

impl App {
    /// Creates an `App` rooted at `workspace_root` with the provided initial files.
    pub fn new(workspace_root: PathBuf, initial_files: Vec<PathBuf>) -> Self {
        let mut app = Self::with_clipboard(workspace_root, initial_files, ClipboardManager::new());
        app.config = AppConfig::load_default();
        app.persist_config = true;
        app.refresh_git_status();
        app
    }

    /// Creates an `App` with an explicit `ClipboardManager` (useful for tests).
    pub fn with_clipboard(
        workspace_root: PathBuf,
        initial_files: Vec<PathBuf>,
        clipboard: ClipboardManager,
    ) -> Self {
        let file_tree = FileTree::new(workspace_root.clone());
        let mut app = Self {
            tabs: Vec::new(),
            active_tab: 0,
            workspace_root,
            focus: Focus::Editor,
            clipboard,
            search: SearchState::default(),
            file_tree,
            palette: Palette::new(),
            completion: CompletionState::new(),
            git: GitPanelState::default(),
            git_push_rx: None,
            confirm_dialog: None,
            save_as: None,
            config: AppConfig::default(),
            settings_selected: 0,
            persist_config: false,
            status_message: None,
            should_quit: false,
            open_terminal_requested: false,
            dragging_selection: false,
            layout: UiLayout::default(),
            last_click: None,
        };

        for path in initial_files {
            if let Err(err) = app.open_file(&path) {
                app.set_status(format!("Failed to open {}: {err}", path.display()));
            }
        }

        if app.tabs.is_empty() {
            app.tabs.push(Tab::new(Document::new_empty()));
        }

        app
    }

    pub fn active(&self) -> &Tab {
        &self.tabs[self.active_tab]
    }

    pub fn active_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active_tab]
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status_message = Some((msg.into(), Instant::now()));
    }

    pub fn current_status_message(&self) -> Option<&str> {
        self.status_message.as_ref().and_then(|(msg, ts)| {
            if ts.elapsed() <= STATUS_MSG_TTL {
                Some(msg.as_str())
            } else {
                None
            }
        })
    }

    /// Opens `path` in a tab, focusing an existing tab if the same file is already open.
    pub fn open_file(&mut self, path: &Path) -> Result<()> {
        self.completion.close();
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(idx) = self.tabs.iter().position(|t| {
            t.doc
                .path
                .as_deref()
                .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
                .is_some_and(|p| p == canonical)
        }) {
            self.active_tab = idx;
            self.focus = Focus::Editor;
            return Ok(());
        }

        let doc = if path.exists() {
            Document::from_file(path.to_path_buf())?
        } else {
            let mut d = Document::new_empty();
            d.highlighter = Highlighter::from_path(path, d.buffer.rope());
            d.path = Some(path.to_path_buf());
            d
        };

        // Replace a single pristine empty untitled tab when opening the first file.
        if self.tabs.len() == 1
            && self.tabs[0].doc.path.is_none()
            && !self.tabs[0].doc.buffer.is_dirty()
            && self.tabs[0].doc.buffer.len_chars() == 0
        {
            self.tabs[0] = Tab::new(doc);
            self.active_tab = 0;
        } else {
            self.tabs.push(Tab::new(doc));
            self.active_tab = self.tabs.len() - 1;
        }
        self.focus = Focus::Editor;
        Ok(())
    }

    pub fn new_tab(&mut self) {
        self.completion.close();
        self.tabs.push(Tab::new(Document::new_empty()));
        self.active_tab = self.tabs.len() - 1;
        self.focus = Focus::Editor;
    }

    pub fn next_tab(&mut self) {
        self.completion.close();
        if self.tabs.len() > 1 {
            self.active_tab = (self.active_tab + 1) % self.tabs.len();
        }
    }

    pub fn prev_tab(&mut self) {
        self.completion.close();
        if self.tabs.len() > 1 {
            self.active_tab = (self.active_tab + self.tabs.len() - 1) % self.tabs.len();
        }
    }

    /// Requests closing tab `idx`, prompting if there are unsaved changes.
    pub fn request_close_tab(&mut self, idx: usize) {
        self.completion.close();
        if idx >= self.tabs.len() {
            return;
        }
        if self.tabs[idx].doc.buffer.is_dirty() {
            self.confirm_dialog = Some(ConfirmDialogState {
                action: ConfirmAction::CloseTab(idx),
                tab_index: idx,
                file_label: self.tabs[idx].doc.title(),
                selected: 0,
            });
            self.focus = Focus::ConfirmDialog;
        } else {
            self.force_close_tab(idx);
        }
    }

    fn force_close_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        self.tabs.remove(idx);
        if self.tabs.is_empty() {
            self.tabs.push(Tab::new(Document::new_empty()));
            self.active_tab = 0;
        } else if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        } else if idx < self.active_tab {
            self.active_tab -= 1;
        }
    }

    /// Requests application exit, prompting on the first dirty tab if any exist.
    pub fn request_quit(&mut self) {
        self.completion.close();
        if let Some(dirty_idx) = self.tabs.iter().position(|t| t.doc.buffer.is_dirty()) {
            self.active_tab = dirty_idx;
            self.confirm_dialog = Some(ConfirmDialogState {
                action: ConfirmAction::Quit,
                tab_index: dirty_idx,
                file_label: self.tabs[dirty_idx].doc.title(),
                selected: 0,
            });
            self.focus = Focus::ConfirmDialog;
        } else {
            self.should_quit = true;
        }
    }

    /// Requests suspending the TUI to launch an interactive shell in `workspace_root`.
    pub fn request_open_terminal(&mut self) {
        self.completion.close();
        self.open_terminal_requested = true;
    }

    /// Consumes a pending open-terminal request, returning the shell working directory.
    pub fn take_open_terminal_request(&mut self) -> Option<PathBuf> {
        if self.open_terminal_requested {
            self.open_terminal_requested = false;
            Some(self.workspace_root.clone())
        } else {
            None
        }
    }

    /// Updates file tree and status message after returning from the interactive shell.
    pub fn on_terminal_returned(&mut self, result: std::io::Result<std::process::ExitStatus>) {
        self.file_tree.refresh();
        self.refresh_git_status();
        match result {
            Ok(status) => self.set_status(format_exit_status_message(&status)),
            Err(err) => self.set_status(format!("Failed to open terminal: {err}")),
        }
    }

    /// Polls asynchronous background jobs (e.g. `git push`) without blocking the UI loop.
    pub fn poll_background_tasks(&mut self) {
        let finished = match self.git_push_rx.as_ref() {
            Some(rx) => match rx.try_recv() {
                Ok(res) => Some(res),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Git push task disconnected unexpectedly".to_string()))
                }
            },
            None => None,
        };
        if let Some(res) = finished {
            self.git_push_rx = None;
            self.git.pushing = false;
            match res {
                Ok(msg) => {
                    let summary = msg.lines().next().unwrap_or("Pushed successfully").to_string();
                    self.git.last_output = Some(summary.clone());
                    self.git.last_error = None;
                    self.set_status(format!("Git push: {summary}"));
                }
                Err(err) => {
                    let summary = err.lines().next().unwrap_or("Push failed").to_string();
                    self.git.last_error = Some(err);
                    self.git.last_output = None;
                    self.set_status(format!("Git push failed: {summary}"));
                }
            }
            self.refresh_git_status();
            if self.focus == Focus::GitPanel && self.git.tab == GitPanelTab::Graph {
                self.refresh_git_graph();
            }
        }
    }

    /// Refreshes the Git repository status snapshot for `workspace_root`.
    pub fn refresh_git_status(&mut self) {
        match git::load_status(&self.workspace_root) {
            Ok(snapshot) => {
                let len = snapshot.entries.len();
                self.git.snapshot = snapshot;
                if len == 0 {
                    self.git.selected = 0;
                    self.git.scroll_y = 0;
                } else if self.git.selected >= len {
                    self.git.selected = len - 1;
                }
            }
            Err(err) => {
                self.git.last_error = Some(err);
            }
        }
    }

    /// Refreshes the Git commit graph lines for the active repository.
    pub fn refresh_git_graph(&mut self) {
        let Some(root) = self.git.snapshot.repo_root.clone() else {
            self.git.graph_lines.clear();
            self.git.graph_selected = 0;
            self.git.graph_scroll_y = 0;
            return;
        };
        match git::load_graph(&root, 150) {
            Ok(lines) => {
                let len = lines.len();
                self.git.graph_lines = lines;
                if len == 0 {
                    self.git.graph_selected = 0;
                    self.git.graph_scroll_y = 0;
                } else if self.git.graph_selected >= len {
                    self.git.graph_selected = len - 1;
                }
            }
            Err(err) => {
                self.git.last_error = Some(err);
            }
        }
    }

    /// Opens the Git Source Control modal on the specified tab.
    pub fn open_git_panel(&mut self, tab: GitPanelTab, focus_commit: bool) {
        self.completion.close();
        self.git.tab = tab;
        self.git.focus = if tab == GitPanelTab::Changes && focus_commit {
            GitPanelFocus::CommitInput
        } else {
            GitPanelFocus::FileList
        };
        self.git.last_output = None;
        self.git.last_error = None;
        self.refresh_git_status();
        if tab == GitPanelTab::Graph {
            self.refresh_git_graph();
        }
        self.focus = Focus::GitPanel;
    }

    /// Closes the Git Source Control modal and returns focus to the editor.
    pub fn close_git_panel(&mut self) {
        self.focus = Focus::Editor;
    }

    fn git_repo_root_or_err(&mut self) -> Option<PathBuf> {
        if self.git.snapshot.repo_root.is_none() {
            self.refresh_git_status();
        }
        if let Some(root) = self.git.snapshot.repo_root.clone() {
            Some(root)
        } else {
            let msg = "Not a git repository".to_string();
            self.git.last_error = Some(msg.clone());
            self.set_status(msg);
            None
        }
    }

    fn git_rel_path_for_active(&self, repo_root: &Path) -> Option<String> {
        let abs = self.active().doc.path.as_deref()?;
        let canon_root = std::fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
        let canon_abs = std::fs::canonicalize(abs).unwrap_or_else(|_| abs.to_path_buf());
        let rel = canon_abs.strip_prefix(&canon_root).ok()?;
        Some(rel.to_string_lossy().replace('\\', "/"))
    }

    pub fn git_toggle_selected_stage(&mut self) {
        let Some(root) = self.git_repo_root_or_err() else {
            return;
        };
        let Some(entry) = self.git.snapshot.entries.get(self.git.selected).cloned() else {
            return;
        };
        let res = match entry.section {
            GitFileSection::Staged => git::unstage_file(&root, &entry.path),
            GitFileSection::Unstaged | GitFileSection::Untracked => {
                git::stage_file(&root, &entry.path)
            }
        };
        match res {
            Ok(()) => {
                let verb = if entry.section == GitFileSection::Staged {
                    "Unstaged"
                } else {
                    "Staged"
                };
                self.git.last_output = Some(format!("{verb} {}", entry.path));
                self.git.last_error = None;
                self.refresh_git_status();
            }
            Err(err) => {
                self.git.last_error = Some(err.clone());
                self.set_status(format!("Git error: {err}"));
            }
        }
    }

    pub fn git_stage_current_file(&mut self) {
        let Some(root) = self.git_repo_root_or_err() else {
            return;
        };
        let Some(rel) = self.git_rel_path_for_active(&root) else {
            self.set_status("Current tab is not a file inside this git repository");
            return;
        };
        match git::stage_file(&root, &rel) {
            Ok(()) => {
                self.git.last_output = Some(format!("Staged {rel}"));
                self.git.last_error = None;
                self.set_status(format!("Staged {rel}"));
                self.refresh_git_status();
            }
            Err(err) => {
                self.git.last_error = Some(err.clone());
                self.set_status(format!("Git stage error: {err}"));
            }
        }
    }

    pub fn git_unstage_current_file(&mut self) {
        let Some(root) = self.git_repo_root_or_err() else {
            return;
        };
        let Some(rel) = self.git_rel_path_for_active(&root) else {
            self.set_status("Current tab is not a file inside this git repository");
            return;
        };
        match git::unstage_file(&root, &rel) {
            Ok(()) => {
                self.git.last_output = Some(format!("Unstaged {rel}"));
                self.git.last_error = None;
                self.set_status(format!("Unstaged {rel}"));
                self.refresh_git_status();
            }
            Err(err) => {
                self.git.last_error = Some(err.clone());
                self.set_status(format!("Git unstage error: {err}"));
            }
        }
    }

    pub fn git_stage_all(&mut self) {
        let Some(root) = self.git_repo_root_or_err() else {
            return;
        };
        match git::stage_all(&root) {
            Ok(()) => {
                self.git.last_output = Some("Staged all changes".to_string());
                self.git.last_error = None;
                self.set_status("Staged all changes");
                self.refresh_git_status();
            }
            Err(err) => {
                self.git.last_error = Some(err.clone());
                self.set_status(format!("Git stage all error: {err}"));
            }
        }
    }

    pub fn git_unstage_all(&mut self) {
        let Some(root) = self.git_repo_root_or_err() else {
            return;
        };
        match git::unstage_all(&root) {
            Ok(()) => {
                self.git.last_output = Some("Unstaged all changes".to_string());
                self.git.last_error = None;
                self.set_status("Unstaged all changes");
                self.refresh_git_status();
            }
            Err(err) => {
                self.git.last_error = Some(err.clone());
                self.set_status(format!("Git unstage all error: {err}"));
            }
        }
    }

    pub fn git_commit(&mut self) {
        let Some(root) = self.git_repo_root_or_err() else {
            return;
        };
        let msg = self.git.commit_message.trim().to_string();
        if msg.is_empty() {
            self.git.last_error = Some("Commit message cannot be empty".to_string());
            self.git.focus = GitPanelFocus::CommitInput;
            return;
        }
        match git::commit(&root, &msg) {
            Ok(out) => {
                let summary = out
                    .lines()
                    .next()
                    .unwrap_or("Committed successfully")
                    .to_string();
                self.git.commit_message.clear();
                self.git.commit_cursor = 0;
                self.git.focus = GitPanelFocus::FileList;
                self.git.last_output = Some(summary.clone());
                self.git.last_error = None;
                self.set_status(format!("Git commit: {summary}"));
                self.refresh_git_status();
                self.refresh_git_graph();
            }
            Err(err) => {
                self.git.last_error = Some(err.clone());
                self.git.last_output = None;
                self.set_status(format!("Git commit error: {err}"));
            }
        }
    }

    pub fn git_push(&mut self) {
        if self.git.pushing {
            self.set_status("Git push is already running...");
            return;
        }
        let Some(root) = self.git_repo_root_or_err() else {
            return;
        };
        self.git.pushing = true;
        self.git.last_output = Some("Pushing...".to_string());
        self.git.last_error = None;
        self.set_status("Git push started...");
        self.git_push_rx = Some(git::spawn_push(root));
    }

    pub fn git_execute_panel_action(&mut self, action: GitPanelAction) {
        match action {
            GitPanelAction::StageAll => self.git_stage_all(),
            GitPanelAction::UnstageAll => self.git_unstage_all(),
            GitPanelAction::Commit => self.git_commit(),
            GitPanelAction::Push => self.git_push(),
            GitPanelAction::Refresh => {
                self.refresh_git_status();
                if self.git.tab == GitPanelTab::Graph {
                    self.refresh_git_graph();
                }
                self.git.last_output = Some("Refreshed".to_string());
                self.git.last_error = None;
            }
        }
    }

    fn git_switch_tab(&mut self, tab: GitPanelTab) {
        self.git.tab = tab;
        if tab == GitPanelTab::Graph {
            self.git.focus = GitPanelFocus::FileList;
            self.refresh_git_graph();
        }
    }

    fn git_open_selected_file(&mut self) {
        let Some(root) = self.git.snapshot.repo_root.clone() else {
            return;
        };
        let Some(entry) = self.git.snapshot.entries.get(self.git.selected) else {
            return;
        };
        let full = root.join(&entry.path);
        match self.open_file(&full) {
            Ok(()) => {}
            Err(err) => self.set_status(format!("Failed to open {}: {err}", full.display())),
        }
    }

    /// Saves `tab_idx`, or opens Save As prompt if it has no path yet.
    pub fn save_tab(&mut self, tab_idx: usize, then_action: Option<ConfirmAction>) -> bool {
        if tab_idx >= self.tabs.len() {
            return false;
        }
        if let Some(path) = self.tabs[tab_idx].doc.path.clone() {
            self.maybe_format_markdown_on_save(tab_idx, &path);
            match self.tabs[tab_idx].doc.buffer.save_to_file(&path) {
                Ok(()) => {
                    self.set_status(format!("Saved {}", self.tabs[tab_idx].doc.title()));
                    self.refresh_git_status();
                    true
                }
                Err(err) => {
                    self.set_status(format!("Save error: {err}"));
                    false
                }
            }
        } else {
            let default_name = self.workspace_root.join("untitled.txt");
            let input = default_name.to_string_lossy().into_owned();
            let cursor = input.chars().count();
            self.save_as = Some(SaveAsState {
                tab_index: tab_idx,
                input,
                cursor,
                then_action,
            });
            self.focus = Focus::SaveAsPrompt;
            false
        }
    }

    /// Dispatches a `crossterm::event::Event` (already filtered or filtered here).
    pub fn handle_event(&mut self, event: Event) {
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                self.handle_key(key);
            }
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            Event::Paste(text) => self.handle_paste_event(&text),
            _ => {}
        }
    }

    pub fn handle_paste_event(&mut self, text: &str) {
        match self.focus {
            Focus::Editor => {
                self.completion.close();
                let edits = self.active_mut().doc.buffer.insert_str(text);
                self.on_buffer_edits(&edits);
                self.ensure_active_cursor_visible();
            }
            Focus::SaveAsPrompt => {
                if let Some(state) = self.save_as.as_mut() {
                    let clean: String = text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
                    let byte_idx = char_to_byte(&state.input, state.cursor);
                    state.input.insert_str(byte_idx, &clean);
                    state.cursor += clean.chars().count();
                }
            }
            Focus::SearchBar => {
                let clean: String = text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
                match self.search.active_field {
                    SearchField::Query => {
                        let b = char_to_byte(&self.search.query, self.search.query_cursor);
                        self.search.query.insert_str(b, &clean);
                        self.search.query_cursor += clean.chars().count();
                        let cur = self.tabs[self.active_tab].doc.buffer.cursor();
                        self.search
                            .update_matches(&self.tabs[self.active_tab].doc.buffer, cur);
                        self.search.jump_to_current(&mut self.tabs[self.active_tab].doc.buffer);
                        self.ensure_active_cursor_visible();
                    }
                    SearchField::Replace => {
                        let b = char_to_byte(&self.search.replacement, self.search.replace_cursor);
                        self.search.replacement.insert_str(b, &clean);
                        self.search.replace_cursor += clean.chars().count();
                    }
                }
            }
            Focus::Palette => {
                let clean: String = text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
                let b = char_to_byte(&self.palette.query, self.palette.query_cursor);
                self.palette.query.insert_str(b, &clean);
                self.palette.query_cursor += clean.chars().count();
                self.palette.update_filter();
            }
            Focus::GitPanel => {
                if self.git.tab == GitPanelTab::Changes
                    && self.git.focus == GitPanelFocus::CommitInput
                {
                    let clean: String = text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
                    let b = char_to_byte(&self.git.commit_message, self.git.commit_cursor);
                    self.git.commit_message.insert_str(b, &clean);
                    self.git.commit_cursor += clean.chars().count();
                }
            }
            Focus::FileTree | Focus::ConfirmDialog | Focus::MarkdownSettings => {}
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        match self.focus {
            Focus::ConfirmDialog => self.handle_confirm_key(key),
            Focus::SaveAsPrompt => self.handle_save_as_key(key),
            Focus::MarkdownSettings => self.handle_settings_key(key),
            Focus::GitPanel => self.handle_git_panel_key(key),
            Focus::Palette => self.handle_palette_key(key),
            Focus::FileTree => self.handle_file_tree_key(key),
            Focus::SearchBar => self.handle_search_key(key),
            Focus::Editor => {
                if self.completion.active {
                    let no_mod = !key.modifiers.intersects(
                        KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT,
                    );
                    if key.code == KeyCode::Esc
                        && !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    {
                        self.completion.close();
                        return;
                    }
                    if no_mod {
                        match key.code {
                            KeyCode::Down => {
                                self.completion.move_down(COMPLETION_MAX_VISIBLE_ROWS);
                                return;
                            }
                            KeyCode::Up => {
                                self.completion.move_up(COMPLETION_MAX_VISIBLE_ROWS);
                                return;
                            }
                            KeyCode::PageDown => {
                                self.completion.page_down(COMPLETION_MAX_VISIBLE_ROWS);
                                return;
                            }
                            KeyCode::PageUp => {
                                self.completion.page_up(COMPLETION_MAX_VISIBLE_ROWS);
                                return;
                            }
                            KeyCode::Tab | KeyCode::Enter => {
                                self.accept_completion();
                                return;
                            }
                            _ => {}
                        }
                    }
                }
                if let Some(action) = map_key_event(key) {
                    self.execute_action(action);
                }
            }
        }
    }

    fn handle_file_tree_key(&mut self, key: KeyEvent) {
        if let Some(action) = map_key_event(key)
            && matches!(
                action,
                Action::ToggleFileTree
                    | Action::OpenQuickOpen
                    | Action::OpenCommandPalette
                    | Action::OpenTerminal
                    | Action::OpenGitPanel
                    | Action::Quit
            )
        {
            self.execute_action(action);
            return;
        }

        let vh = self.layout.file_tree_inner.height.max(1) as usize;
        match key.code {
            KeyCode::Esc => self.focus = Focus::Editor,
            KeyCode::Up => self.file_tree.move_up(vh),
            KeyCode::Down => self.file_tree.move_down(vh),
            KeyCode::Right => self.file_tree.expand_selected(vh),
            KeyCode::Left => self.file_tree.collapse_or_parent(vh),
            KeyCode::Enter => {
                if let Some(path) = self.file_tree.toggle_or_open()
                    && let Err(err) = self.open_file(&path)
                {
                    self.set_status(format!("Failed to open {}: {err}", path.display()));
                }
            }
            _ => {}
        }
    }

    fn handle_palette_key(&mut self, key: KeyEvent) {
        let max_rows = 12usize;
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('v') | KeyCode::Char('V'))
        {
            let clip = self.clipboard.paste();
            self.handle_paste_event(&clip);
            return;
        }

        match key.code {
            KeyCode::Esc => {
                self.palette.close();
                self.focus = Focus::Editor;
            }
            KeyCode::Up => self.palette.move_up(max_rows),
            KeyCode::Down => self.palette.move_down(max_rows),
            KeyCode::Enter => {
                let payload = self.palette.selected_payload();
                self.palette.close();
                self.focus = Focus::Editor;
                if let Some(p) = payload {
                    self.execute_palette_payload(p);
                }
            }
            _ => {
                if edit_line_input(&mut self.palette.query, &mut self.palette.query_cursor, key) {
                    self.palette.update_filter();
                }
            }
        }
    }

    pub fn execute_palette_payload(&mut self, payload: PalettePayload) {
        match payload {
            PalettePayload::File(path) => {
                if let Err(err) = self.open_file(&path) {
                    self.set_status(format!("Failed to open {}: {err}", path.display()));
                }
            }
            PalettePayload::Command(cmd) => self.execute_command(cmd),
        }
    }

    pub fn execute_command(&mut self, cmd: CommandId) {
        match cmd {
            CommandId::Save => self.execute_action(Action::Save),
            CommandId::SaveAs => {
                let idx = self.active_tab;
                let default_name = self.tabs[idx]
                    .doc
                    .path
                    .clone()
                    .unwrap_or_else(|| self.workspace_root.join("untitled.txt"));
                let input = default_name.to_string_lossy().into_owned();
                let cursor = input.chars().count();
                self.save_as = Some(SaveAsState {
                    tab_index: idx,
                    input,
                    cursor,
                    then_action: None,
                });
                self.focus = Focus::SaveAsPrompt;
            }
            CommandId::NewTab => self.execute_action(Action::NewTab),
            CommandId::CloseTab => self.execute_action(Action::CloseTab),
            CommandId::Quit => self.execute_action(Action::Quit),
            CommandId::ToggleSoftWrap => self.execute_action(Action::ToggleSoftWrap),
            CommandId::ToggleWhitespace => self.execute_action(Action::ToggleWhitespace),
            CommandId::ToggleFileTree => self.execute_action(Action::ToggleFileTree),
            CommandId::ToggleLineEnding => {
                let tab = self.active_mut();
                let next = tab.doc.buffer.line_ending().toggle();
                tab.doc.buffer.set_line_ending(next);
                self.set_status(format!("Line ending: {}", next.display_name()));
            }
            CommandId::Find => self.execute_action(Action::OpenFind),
            CommandId::Replace => self.execute_action(Action::OpenReplace),
            CommandId::Undo => self.execute_action(Action::Undo),
            CommandId::Redo => self.execute_action(Action::Redo),
            CommandId::SelectAll => self.execute_action(Action::SelectAll),
            CommandId::NextTab => self.execute_action(Action::NextTab),
            CommandId::PrevTab => self.execute_action(Action::PrevTab),
            CommandId::RefreshFileTree => {
                self.file_tree.refresh();
                self.set_status("Refreshed file tree");
            }
            CommandId::FormatMarkdown => self.execute_action(Action::FormatMarkdown),
            CommandId::OpenMarkdownSettings => self.execute_action(Action::OpenMarkdownSettings),
            CommandId::TriggerCompletion => self.execute_action(Action::TriggerCompletion),
            CommandId::OpenTerminal => self.execute_action(Action::OpenTerminal),
            CommandId::ToggleComment => self.execute_action(Action::ToggleComment),
            CommandId::OpenGitPanel => self.open_git_panel(GitPanelTab::Changes, false),
            CommandId::OpenGitGraph => self.open_git_panel(GitPanelTab::Graph, false),
            CommandId::GitStageCurrentFile => self.git_stage_current_file(),
            CommandId::GitUnstageCurrentFile => self.git_unstage_current_file(),
            CommandId::GitStageAll => self.git_stage_all(),
            CommandId::GitCommit => self.open_git_panel(GitPanelTab::Changes, true),
            CommandId::GitPush => self.git_push(),
        }
    }

    /// Refreshes completion candidates for the active cursor position.
    pub fn trigger_completion(&mut self, manual: bool) {
        let active_idx = self.active_tab;
        let active = &self.tabs[active_idx];
        let others: Vec<&TextBuffer> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != active_idx)
            .map(|(_, t)| &t.doc.buffer)
            .collect();
        self.completion.refresh(
            &active.doc.buffer,
            &others,
            active.doc.highlighter.language(),
            manual,
        );
    }

    /// Accepts the currently selected completion candidate and replaces the prefix in a single
    /// undo step. Returns `true` if a candidate was applied.
    pub fn accept_completion(&mut self) -> bool {
        if !self.completion.active {
            return false;
        }
        let Some(item) = self.completion.selected_item() else {
            self.completion.close();
            return false;
        };
        let insert_text = item.insert_text.clone();
        let start_pos = self.completion.start_pos;
        self.completion.close();

        let cursor = self.tabs[self.active_tab].doc.buffer.cursor();
        if start_pos.line == cursor.line && start_pos.col <= cursor.col {
            let edits = self.tabs[self.active_tab]
                .doc
                .buffer
                .replace_range(start_pos, cursor, &insert_text, true);
            self.on_buffer_edits(&edits);
            self.ensure_active_cursor_visible();
        }
        true
    }

    fn maybe_format_markdown_on_save(&mut self, tab_idx: usize, path: &Path) {
        if !self.config.markdown.format_on_save || tab_idx >= self.tabs.len() {
            return;
        }
        let is_md = self.tabs[tab_idx].doc.highlighter.language() == LanguageId::Markdown
            || LanguageId::from_path(path) == LanguageId::Markdown;
        if !is_md {
            return;
        }
        let report = {
            let tab = &mut self.tabs[tab_idx];
            format_markdown_buffer(&mut tab.doc.buffer, &self.config.markdown)
        };
        if !report.edits.is_empty() {
            let doc = &mut self.tabs[tab_idx].doc;
            doc.highlighter.apply_edits(&report.edits, doc.buffer.rope());
        }
    }

    /// Formats the active buffer according to `self.config.markdown`.
    pub fn format_markdown(&mut self) {
        let report = {
            let tab = &mut self.tabs[self.active_tab];
            format_markdown_buffer(&mut tab.doc.buffer, &self.config.markdown)
        };
        if !report.edits.is_empty() {
            self.on_buffer_edits(&report.edits);
            self.ensure_active_cursor_visible();
        }
        match (report.tables_formatted, report.lines_normalized) {
            (0, 0) => self.set_status("Markdown: already formatted"),
            (t, 0) => self.set_status(format!("Formatted {t} Markdown table(s)")),
            (0, l) => self.set_status(format!("Normalized {l} Markdown line(s)")),
            (t, l) => self.set_status(format!(
                "Formatted {t} table(s), normalized {l} line(s)"
            )),
        }
    }

    pub fn open_markdown_settings(&mut self) {
        if self.settings_selected >= MarkdownFormatConfig::CHECKLIST_COUNT {
            self.settings_selected = 0;
        }
        self.focus = Focus::MarkdownSettings;
    }

    pub fn close_markdown_settings(&mut self) {
        self.focus = Focus::Editor;
        self.set_status("Markdown format settings saved");
    }

    pub fn toggle_markdown_setting(&mut self, index: usize) {
        self.config.markdown.toggle_item(index);
        if self.persist_config
            && let Err(err) = self.config.save_default()
        {
            self.set_status(format!("Failed to save settings: {err}"));
        }
    }

    fn handle_settings_key(&mut self, key: KeyEvent) {
        let count = MarkdownFormatConfig::CHECKLIST_COUNT;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.close_markdown_settings(),
            KeyCode::Up | KeyCode::Char('k') => {
                if self.settings_selected > 0 {
                    self.settings_selected -= 1;
                } else {
                    self.settings_selected = count.saturating_sub(1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.settings_selected = (self.settings_selected + 1) % count;
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                let idx = self.settings_selected;
                self.toggle_markdown_setting(idx);
            }
            _ => {}
        }
    }

    pub fn handle_git_panel_key(&mut self, key: KeyEvent) {
        let list_h = self.layout.git_list_area.height.max(1) as usize;

        if self.git.tab == GitPanelTab::Changes && self.git.focus == GitPanelFocus::CommitInput {
            if key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('v') | KeyCode::Char('V'))
            {
                let clip = self.clipboard.paste();
                self.handle_paste_event(&clip);
                return;
            }
            match key.code {
                KeyCode::Esc => {
                    if self.git.commit_message.is_empty() {
                        self.close_git_panel();
                    } else {
                        self.git.focus = GitPanelFocus::FileList;
                    }
                }
                KeyCode::Tab | KeyCode::BackTab => {
                    self.git.focus = GitPanelFocus::FileList;
                }
                KeyCode::Enter => {
                    self.git_commit();
                }
                _ => {
                    edit_line_input(
                        &mut self.git.commit_message,
                        &mut self.git.commit_cursor,
                        key,
                    );
                }
            }
            return;
        }

        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.close_git_panel(),
            KeyCode::Char('1') => self.git_switch_tab(GitPanelTab::Changes),
            KeyCode::Char('2') => self.git_switch_tab(GitPanelTab::Graph),
            KeyCode::Char('g') => {
                let next = match self.git.tab {
                    GitPanelTab::Changes => GitPanelTab::Graph,
                    GitPanelTab::Graph => GitPanelTab::Changes,
                };
                self.git_switch_tab(next);
            }
            KeyCode::Char('r') => self.git_execute_panel_action(GitPanelAction::Refresh),
            KeyCode::Char('p') => self.git_push(),
            _ => match self.git.tab {
                GitPanelTab::Changes => match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        if self.git.selected > 0 {
                            self.git.selected -= 1;
                            self.git.ensure_file_visible(list_h);
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if self.git.selected + 1 < self.git.snapshot.entries.len() {
                            self.git.selected += 1;
                            self.git.ensure_file_visible(list_h);
                        }
                    }
                    KeyCode::Char(' ') | KeyCode::Enter => self.git_toggle_selected_stage(),
                    KeyCode::Char('a') => self.git_stage_all(),
                    KeyCode::Char('u') => self.git_unstage_all(),
                    KeyCode::Char('c') | KeyCode::Tab => {
                        self.git.focus = GitPanelFocus::CommitInput;
                    }
                    KeyCode::Char('o') => self.git_open_selected_file(),
                    _ => {}
                },
                GitPanelTab::Graph => match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        if self.git.graph_selected > 0 {
                            self.git.graph_selected -= 1;
                            self.git.ensure_graph_visible(list_h);
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if self.git.graph_selected + 1 < self.git.graph_lines.len() {
                            self.git.graph_selected += 1;
                            self.git.ensure_graph_visible(list_h);
                        }
                    }
                    KeyCode::PageUp => {
                        self.git.graph_selected = self.git.graph_selected.saturating_sub(list_h);
                        self.git.ensure_graph_visible(list_h);
                    }
                    KeyCode::PageDown => {
                        let max_idx = self.git.graph_lines.len().saturating_sub(1);
                        self.git.graph_selected = (self.git.graph_selected + list_h).min(max_idx);
                        self.git.ensure_graph_visible(list_h);
                    }
                    _ => {}
                },
            },
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        if key.code == KeyCode::Esc {
            self.search.close();
            self.focus = Focus::Editor;
            return;
        }
        if key.code == KeyCode::Tab || key.code == KeyCode::BackTab {
            if self.search.replace_mode {
                self.search.active_field = match self.search.active_field {
                    SearchField::Query => SearchField::Replace,
                    SearchField::Replace => SearchField::Query,
                };
            }
            return;
        }
        if key.code == KeyCode::Enter || key.code == KeyCode::F(3) {
            if shift {
                self.search.prev_match(&mut self.tabs[self.active_tab].doc.buffer);
            } else {
                self.search.next_match(&mut self.tabs[self.active_tab].doc.buffer);
            }
            self.ensure_active_cursor_visible();
            return;
        }
        if alt && let KeyCode::Char(c) = key.code {
            match c.to_ascii_lowercase() {
                'c' => {
                    self.search.case_sensitive = !self.search.case_sensitive;
                    let cur = self.tabs[self.active_tab].doc.buffer.cursor();
                    self.search
                        .update_matches(&self.tabs[self.active_tab].doc.buffer, cur);
                    self.search
                        .jump_to_current(&mut self.tabs[self.active_tab].doc.buffer);
                    self.ensure_active_cursor_visible();
                }
                'r' => {
                    self.search.replace_mode = true;
                    let edits = self
                        .search
                        .replace_current(&mut self.tabs[self.active_tab].doc.buffer);
                    self.on_buffer_edits(&edits);
                    self.ensure_active_cursor_visible();
                }
                'a' => {
                    self.search.replace_mode = true;
                    let (count, edits) = self
                        .search
                        .replace_all(&mut self.tabs[self.active_tab].doc.buffer);
                    self.on_buffer_edits(&edits);
                    self.ensure_active_cursor_visible();
                    self.set_status(format!("Replaced {count} occurrences"));
                }
                _ => {}
            }
            return;
        }
        if ctrl && let KeyCode::Char(c) = key.code {
            match c.to_ascii_lowercase() {
                'f' => {
                    self.search.replace_mode = false;
                    self.search.active_field = SearchField::Query;
                    return;
                }
                'h' => {
                    self.search.replace_mode = true;
                    self.search.active_field = SearchField::Replace;
                    return;
                }
                'v' => {
                    let clip = self.clipboard.paste();
                    self.handle_paste_event(&clip);
                    return;
                }
                _ => {}
            }
        }

        let mutated = match self.search.active_field {
            SearchField::Query => {
                edit_line_input(&mut self.search.query, &mut self.search.query_cursor, key)
            }
            SearchField::Replace => edit_line_input(
                &mut self.search.replacement,
                &mut self.search.replace_cursor,
                key,
            ),
        };
        if mutated && self.search.active_field == SearchField::Query {
            let cur = self.tabs[self.active_tab].doc.buffer.cursor();
            self.search
                .update_matches(&self.tabs[self.active_tab].doc.buffer, cur);
            self.search
                .jump_to_current(&mut self.tabs[self.active_tab].doc.buffer);
            self.ensure_active_cursor_visible();
        }
    }

    fn handle_confirm_key(&mut self, key: KeyEvent) {
        let Some(dialog) = self.confirm_dialog.as_mut() else {
            self.focus = Focus::Editor;
            return;
        };

        match key.code {
            KeyCode::Left | KeyCode::BackTab => {
                dialog.selected = (dialog.selected + 2) % 3;
            }
            KeyCode::Right | KeyCode::Tab => {
                dialog.selected = (dialog.selected + 1) % 3;
            }
            KeyCode::Enter => {
                let btn = match dialog.selected {
                    0 => DialogButton::Save,
                    1 => DialogButton::Discard,
                    _ => DialogButton::Cancel,
                };
                self.activate_dialog_button(btn);
            }
            KeyCode::Char('s') | KeyCode::Char('S') => {
                self.activate_dialog_button(DialogButton::Save);
            }
            KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Char('n') | KeyCode::Char('N') => {
                self.activate_dialog_button(DialogButton::Discard);
            }
            KeyCode::Esc | KeyCode::Char('c') | KeyCode::Char('C') => {
                self.activate_dialog_button(DialogButton::Cancel);
            }
            _ => {}
        }
    }

    pub fn activate_dialog_button(&mut self, button: DialogButton) {
        let Some(dialog) = self.confirm_dialog.take() else {
            self.focus = Focus::Editor;
            return;
        };
        self.focus = Focus::Editor;

        match button {
            DialogButton::Cancel => {}
            DialogButton::Save => {
                if self.save_tab(dialog.tab_index, Some(dialog.action)) {
                    self.finish_confirm_action(dialog.action, dialog.tab_index);
                }
            }
            DialogButton::Discard => {
                self.finish_confirm_action(dialog.action, dialog.tab_index);
            }
        }
    }

    fn finish_confirm_action(&mut self, action: ConfirmAction, tab_index: usize) {
        match action {
            ConfirmAction::CloseTab(idx) => {
                self.force_close_tab(idx);
            }
            ConfirmAction::Quit => {
                self.force_close_tab(tab_index);
                // If another dirty tab remains, prompt for it next; otherwise quit.
                if self.tabs.iter().any(|t| t.doc.buffer.is_dirty()) {
                    self.request_quit();
                } else {
                    self.should_quit = true;
                }
            }
        }
    }

    fn handle_save_as_key(&mut self, key: KeyEvent) {
        let Some(state) = self.save_as.as_mut() else {
            self.focus = Focus::Editor;
            return;
        };

        match key.code {
            KeyCode::Esc => {
                self.save_as = None;
                self.focus = Focus::Editor;
            }
            KeyCode::Enter => {
                let state = self.save_as.take().unwrap();
                self.focus = Focus::Editor;
                let trimmed = state.input.trim();
                if trimmed.is_empty() {
                    self.set_status("Save cancelled: empty path");
                    return;
                }
                let path = PathBuf::from(trimmed);
                if state.tab_index < self.tabs.len() {
                    match self.tabs[state.tab_index].doc.buffer.save_to_file(&path) {
                        Ok(()) => {
                            let tab = &mut self.tabs[state.tab_index];
                            tab.doc
                                .highlighter
                                .set_language_from_path(&path, tab.doc.buffer.rope());
                            tab.doc.path = Some(path);
                            let title = tab.doc.title();
                            self.set_status(format!("Saved {title}"));
                            if let Some(then_action) = state.then_action {
                                self.finish_confirm_action(then_action, state.tab_index);
                            }
                        }
                        Err(err) => {
                            self.set_status(format!("Save error: {err}"));
                        }
                    }
                }
            }
            _ => {
                edit_line_input(&mut state.input, &mut state.cursor, key);
            }
        }
    }

    pub fn execute_action(&mut self, action: Action) {
        if !matches!(
            action,
            Action::InsertChar(_) | Action::Backspace | Action::TriggerCompletion
        ) {
            self.completion.close();
        }
        let vh = self.layout.text_area.height as usize;

        match action {
            Action::MoveLeft { extend } => {
                let tab = self.active_mut();
                tab.view.move_left(&mut tab.doc.buffer, extend);
                self.ensure_active_cursor_visible();
            }
            Action::MoveRight { extend } => {
                let tab = self.active_mut();
                tab.view.move_right(&mut tab.doc.buffer, extend);
                self.ensure_active_cursor_visible();
            }
            Action::MoveUp { extend } => {
                let vw = self.layout.text_area.width as usize;
                let tab = self.active_mut();
                tab.view.move_up_with_width(&mut tab.doc.buffer, vw, extend);
                self.ensure_active_cursor_visible();
            }
            Action::MoveDown { extend } => {
                let vw = self.layout.text_area.width as usize;
                let tab = self.active_mut();
                tab.view
                    .move_down_with_width(&mut tab.doc.buffer, vw, extend);
                self.ensure_active_cursor_visible();
            }
            Action::MoveWordLeft { extend } => {
                let tab = self.active_mut();
                tab.view.move_word_left(&mut tab.doc.buffer, extend);
                self.ensure_active_cursor_visible();
            }
            Action::MoveWordRight { extend } => {
                let tab = self.active_mut();
                tab.view.move_word_right(&mut tab.doc.buffer, extend);
                self.ensure_active_cursor_visible();
            }
            Action::MoveHome { extend } => {
                let tab = self.active_mut();
                tab.view.move_home(&mut tab.doc.buffer, extend);
                self.ensure_active_cursor_visible();
            }
            Action::MoveEnd { extend } => {
                let tab = self.active_mut();
                tab.view.move_end(&mut tab.doc.buffer, extend);
                self.ensure_active_cursor_visible();
            }
            Action::MoveDocStart { extend } => {
                let tab = self.active_mut();
                tab.view.move_doc_start(&mut tab.doc.buffer, extend);
                self.ensure_active_cursor_visible();
            }
            Action::MoveDocEnd { extend } => {
                let tab = self.active_mut();
                tab.view.move_doc_end(&mut tab.doc.buffer, extend);
                self.ensure_active_cursor_visible();
            }
            Action::PageUp { extend } => {
                let tab = self.active_mut();
                tab.view.page_up(&mut tab.doc.buffer, vh.max(1), extend);
                self.ensure_active_cursor_visible();
            }
            Action::PageDown { extend } => {
                let tab = self.active_mut();
                tab.view.page_down(&mut tab.doc.buffer, vh.max(1), extend);
                self.ensure_active_cursor_visible();
            }
            Action::InsertChar(ch) => {
                let tab = self.active_mut();
                let edits = tab.view.insert_char_smart(&mut tab.doc.buffer, ch);
                self.on_buffer_edits(&edits);
                self.ensure_active_cursor_visible();
                if is_ident_char(ch) {
                    self.trigger_completion(false);
                } else {
                    self.completion.close();
                }
            }
            Action::NewLine => {
                let prev_line = self.active().doc.buffer.cursor().line;
                let is_md = self.active().doc.highlighter.language() == LanguageId::Markdown;
                let edits = {
                    let tab = self.active_mut();
                    tab.view.insert_newline_auto_indent(&mut tab.doc.buffer)
                };
                self.on_buffer_edits(&edits);
                if is_md
                    && self.config.markdown.format_on_enter
                    && self.config.markdown.format_tables
                {
                    let report = format_table_at_line(
                        &mut self.tabs[self.active_tab].doc.buffer,
                        prev_line,
                        &self.config.markdown,
                    );
                    if !report.edits.is_empty() {
                        self.on_buffer_edits(&report.edits);
                    }
                }
                self.ensure_active_cursor_visible();
            }
            Action::Backspace => {
                let tab = self.active_mut();
                let edits = tab.view.backspace_smart(&mut tab.doc.buffer);
                self.on_buffer_edits(&edits);
                self.ensure_active_cursor_visible();
                if self.completion.active {
                    self.trigger_completion(self.completion.manual);
                }
            }
            Action::Delete => {
                let tab = self.active_mut();
                tab.view.desired_visual_col = None;
                let edits = tab.doc.buffer.delete_forward();
                self.on_buffer_edits(&edits);
                self.ensure_active_cursor_visible();
            }
            Action::Indent => {
                let tab = self.active_mut();
                let edits = tab.view.indent_lines(&mut tab.doc.buffer);
                self.on_buffer_edits(&edits);
                self.ensure_active_cursor_visible();
            }
            Action::Dedent => {
                let tab = self.active_mut();
                let edits = tab.view.dedent_lines(&mut tab.doc.buffer);
                self.on_buffer_edits(&edits);
                self.ensure_active_cursor_visible();
            }
            Action::Undo => {
                let tab = self.active_mut();
                tab.view.desired_visual_col = None;
                let edits = tab.doc.buffer.undo();
                self.on_buffer_edits(&edits);
                self.ensure_active_cursor_visible();
            }
            Action::Redo => {
                let tab = self.active_mut();
                tab.view.desired_visual_col = None;
                let edits = tab.doc.buffer.redo();
                self.on_buffer_edits(&edits);
                self.ensure_active_cursor_visible();
            }
            Action::SelectAll => {
                let tab = self.active_mut();
                tab.view.select_all(&mut tab.doc.buffer);
            }
            Action::Copy => {
                if let Some(text) = self.active().doc.buffer.selected_text() {
                    self.clipboard.copy(&text);
                    self.set_status("Copied selection");
                }
            }
            Action::Cut => {
                if let Some(text) = self.active().doc.buffer.selected_text() {
                    self.clipboard.copy(&text);
                    let edits = self.active_mut().doc.buffer.delete_selection();
                    self.on_buffer_edits(&edits);
                    self.ensure_active_cursor_visible();
                    self.set_status("Cut selection");
                }
            }
            Action::Paste => {
                let text = self.clipboard.paste();
                if !text.is_empty() {
                    let edits = self.active_mut().doc.buffer.insert_str(&text);
                    self.on_buffer_edits(&edits);
                    self.ensure_active_cursor_visible();
                }
            }
            Action::Save => {
                self.save_tab(self.active_tab, None);
            }
            Action::NewTab => self.new_tab(),
            Action::CloseTab => self.request_close_tab(self.active_tab),
            Action::NextTab => self.next_tab(),
            Action::PrevTab => self.prev_tab(),
            Action::Quit => self.request_quit(),
            Action::ToggleSoftWrap => {
                let tab = self.active_mut();
                tab.view.soft_wrap = !tab.view.soft_wrap;
                tab.view.scroll_wrap_offset = 0;
                tab.view.scroll_x = 0;
                let state = if tab.view.soft_wrap { "ON" } else { "OFF" };
                self.ensure_active_cursor_visible();
                self.set_status(format!("Word Wrap: {state}"));
            }
            Action::ToggleWhitespace => {
                let tab = self.active_mut();
                tab.view.show_whitespace = !tab.view.show_whitespace;
                let state = if tab.view.show_whitespace { "ON" } else { "OFF" };
                self.set_status(format!("Show Whitespace: {state}"));
            }
            Action::Escape => {
                if self.search.active {
                    self.search.close();
                } else {
                    let tab = self.active_mut();
                    let cur = tab.doc.buffer.cursor();
                    tab.doc.buffer.set_cursor(cur);
                }
            }
            Action::OpenFind => {
                let init = self.tabs[self.active_tab].doc.buffer.selected_text();
                self.search
                    .open(false, init, &self.tabs[self.active_tab].doc.buffer);
                self.focus = Focus::SearchBar;
            }
            Action::OpenReplace => {
                let init = self.tabs[self.active_tab].doc.buffer.selected_text();
                self.search
                    .open(true, init, &self.tabs[self.active_tab].doc.buffer);
                self.focus = Focus::SearchBar;
            }
            Action::ToggleFileTree => {
                self.file_tree.toggle_visible();
                if !self.file_tree.visible && self.focus == Focus::FileTree {
                    self.focus = Focus::Editor;
                }
            }
            Action::OpenQuickOpen => {
                self.palette.open_files(&self.workspace_root);
                self.focus = Focus::Palette;
            }
            Action::OpenCommandPalette => {
                self.palette.open_commands();
                self.focus = Focus::Palette;
            }
            Action::FormatMarkdown => self.format_markdown(),
            Action::OpenMarkdownSettings => self.open_markdown_settings(),
            Action::TriggerCompletion => self.trigger_completion(true),
            Action::OpenTerminal => self.request_open_terminal(),
            Action::ToggleComment => {
                let tab = self.active_mut();
                let style = CommentStyle::for_language_and_path(
                    tab.doc.highlighter.language(),
                    tab.doc.path.as_deref(),
                );
                let edits = tab.view.toggle_comment(&mut tab.doc.buffer, style);
                self.on_buffer_edits(&edits);
                self.ensure_active_cursor_visible();
            }
            Action::OpenGitPanel => self.open_git_panel(GitPanelTab::Changes, false),
        }
    }

    fn on_buffer_edits(&mut self, edits: &[BufferEdit]) {
        if edits.is_empty() {
            return;
        }
        let doc = &mut self.tabs[self.active_tab].doc;
        doc.highlighter.apply_edits(edits, doc.buffer.rope());
        if self.search.active {
            let cur = doc.buffer.cursor();
            self.search.update_matches(&doc.buffer, cur);
        }
    }

    pub fn ensure_active_cursor_visible(&mut self) {
        let vh = self.layout.text_area.height as usize;
        let vw = self.layout.text_area.width as usize;
        let tab = self.active_mut();
        if tab.view.soft_wrap {
            tab.view
                .ensure_cursor_visible_wrapped(&tab.doc.buffer, vh, vw);
        } else {
            tab.view
                .ensure_cursor_visible_basic(&tab.doc.buffer, vh, vw);
        }
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent) {
        let x = mouse.column;
        let y = mouse.row;

        if self.focus == Focus::ConfirmDialog {
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                for (rect, btn) in self.layout.dialog_buttons.clone() {
                    if rect_contains(rect, x, y) {
                        self.activate_dialog_button(btn);
                        return;
                    }
                }
            }
            return;
        }

        if self.focus == Focus::Palette {
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                for (rect, filtered_idx) in self.layout.palette_item_rects.clone() {
                    if rect_contains(rect, x, y) {
                        self.palette.selected = filtered_idx;
                        let payload = self.palette.selected_payload();
                        self.palette.close();
                        self.focus = Focus::Editor;
                        if let Some(p) = payload {
                            self.execute_palette_payload(p);
                        }
                        return;
                    }
                }
            }
            return;
        }

        if self.focus == Focus::MarkdownSettings {
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                for (rect, idx) in self.layout.settings_item_rects.clone() {
                    if rect_contains(rect, x, y) {
                        self.settings_selected = idx;
                        self.toggle_markdown_setting(idx);
                        return;
                    }
                }
                if let Some(popup) = self.layout.settings_popup
                    && !rect_contains(popup, x, y)
                {
                    self.close_markdown_settings();
                }
            }
            return;
        }

        if self.focus == Focus::GitPanel {
            match mouse.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    for (rect, tab) in self.layout.git_tab_rects.clone() {
                        if rect_contains(rect, x, y) {
                            self.git_switch_tab(tab);
                            return;
                        }
                    }
                    if self.git.tab == GitPanelTab::Changes {
                        if self
                            .layout
                            .git_commit_input_rect
                            .is_some_and(|r| rect_contains(r, x, y))
                        {
                            self.git.focus = GitPanelFocus::CommitInput;
                            return;
                        }
                        for (rect, action) in self.layout.git_action_buttons.clone() {
                            if rect_contains(rect, x, y) {
                                self.git_execute_panel_action(action);
                                return;
                            }
                        }
                        for (rect, entry_idx) in self.layout.git_item_rects.clone() {
                            if rect_contains(rect, x, y) {
                                self.git.focus = GitPanelFocus::FileList;
                                self.git.selected = entry_idx;
                                self.git_toggle_selected_stage();
                                return;
                            }
                        }
                    }
                    if let Some(popup) = self.layout.git_popup
                        && !rect_contains(popup, x, y)
                    {
                        self.close_git_panel();
                    }
                }
                MouseEventKind::ScrollUp => {
                    let list_h = self.layout.git_list_area.height.max(1) as usize;
                    match self.git.tab {
                        GitPanelTab::Changes => {
                            self.git.selected = self.git.selected.saturating_sub(3);
                            self.git.ensure_file_visible(list_h);
                        }
                        GitPanelTab::Graph => {
                            self.git.graph_selected = self.git.graph_selected.saturating_sub(3);
                            self.git.ensure_graph_visible(list_h);
                        }
                    }
                }
                MouseEventKind::ScrollDown => {
                    let list_h = self.layout.git_list_area.height.max(1) as usize;
                    match self.git.tab {
                        GitPanelTab::Changes => {
                            let max_idx = self.git.snapshot.entries.len().saturating_sub(1);
                            self.git.selected = (self.git.selected + 3).min(max_idx);
                            self.git.ensure_file_visible(list_h);
                        }
                        GitPanelTab::Graph => {
                            let max_idx = self.git.graph_lines.len().saturating_sub(1);
                            self.git.graph_selected = (self.git.graph_selected + 3).min(max_idx);
                            self.git.ensure_graph_visible(list_h);
                        }
                    }
                }
                _ => {}
            }
            return;
        }

        if !matches!(self.focus, Focus::Editor | Focus::SearchBar | Focus::FileTree) {
            return;
        }

        if self.focus == Focus::Editor && self.completion.active {
            match mouse.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    for (rect, idx) in self.layout.completion_item_rects.clone() {
                        if rect_contains(rect, x, y) {
                            self.completion.selected = idx;
                            self.accept_completion();
                            return;
                        }
                    }
                    if self
                        .layout
                        .completion_popup
                        .is_some_and(|r| rect_contains(r, x, y))
                    {
                        return;
                    }
                    self.completion.close();
                }
                MouseEventKind::ScrollUp
                    if self
                        .layout
                        .completion_popup
                        .is_some_and(|r| rect_contains(r, x, y)) =>
                {
                    self.completion.move_up(COMPLETION_MAX_VISIBLE_ROWS);
                    return;
                }
                MouseEventKind::ScrollDown
                    if self
                        .layout
                        .completion_popup
                        .is_some_and(|r| rect_contains(r, x, y)) =>
                {
                    self.completion.move_down(COMPLETION_MAX_VISIBLE_ROWS);
                    return;
                }
                _ => {}
            }
        }

        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(tree_area) = self.layout.file_tree_area
                    && rect_contains(tree_area, x, y)
                {
                    self.focus = Focus::FileTree;
                    if rect_contains(self.layout.file_tree_inner, x, y) {
                        let rel_y = (y - self.layout.file_tree_inner.y) as usize;
                        if let Some(path) = self.file_tree.click_row(rel_y)
                            && let Err(err) = self.open_file(&path)
                        {
                            self.set_status(format!("Failed to open {}: {err}", path.display()));
                        }
                    }
                    return;
                }
                if rect_contains(self.layout.text_area, x, y) {
                    self.focus = Focus::Editor;
                }
                if rect_contains(self.layout.tab_bar, x, y) {
                    if rect_contains(self.layout.new_tab_rect, x, y) {
                        self.new_tab();
                        return;
                    }
                    if rect_contains(self.layout.terminal_btn_rect, x, y) {
                        self.request_open_terminal();
                        return;
                    }
                    if rect_contains(self.layout.git_btn_rect, x, y) {
                        self.open_git_panel(GitPanelTab::Changes, false);
                        return;
                    }
                    for (idx, (tab_rect, close_rect)) in
                        self.layout.tab_rects.clone().into_iter().enumerate()
                    {
                        if rect_contains(close_rect, x, y) {
                            self.request_close_tab(idx);
                            return;
                        }
                        if rect_contains(tab_rect, x, y) {
                            self.active_tab = idx;
                            return;
                        }
                    }
                    return;
                }

                if rect_contains(self.layout.text_area, x, y) {
                    let pos = self.screen_to_buffer_pos(x, y);
                    let is_double = self
                        .last_click
                        .is_some_and(|(t, lx, ly)| {
                            t.elapsed().as_millis() <= DOUBLE_CLICK_MS && lx == x && ly == y
                        });
                    self.last_click = Some((Instant::now(), x, y));

                    if is_double {
                        self.select_word_at(pos);
                        self.dragging_selection = false;
                    } else {
                        let tab = self.active_mut();
                        tab.view.desired_visual_col = None;
                        tab.doc.buffer.break_undo_group();
                        tab.doc.buffer.set_cursor(pos);
                        self.dragging_selection = true;
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Middle) => {
                for (idx, (tab_rect, _)) in self.layout.tab_rects.clone().into_iter().enumerate()
                {
                    if rect_contains(tab_rect, x, y) {
                        self.request_close_tab(idx);
                        return;
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.dragging_selection => {
                let pos = self.screen_to_buffer_pos(x, y);
                let tab = self.active_mut();
                let anchor = tab.doc.buffer.selection().anchor;
                tab.doc.buffer.set_selection(Selection { anchor, head: pos });
                self.ensure_active_cursor_visible();
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.dragging_selection = false;
            }
            MouseEventKind::ScrollUp => {
                if self
                    .layout
                    .file_tree_area
                    .is_some_and(|r| rect_contains(r, x, y))
                {
                    self.file_tree.scroll_y = self.file_tree.scroll_y.saturating_sub(3);
                    return;
                }
                let vw = self.layout.text_area.width as usize;
                let tab = self.active_mut();
                if tab.view.soft_wrap && vw > 0 {
                    tab.view.scroll_wrapped_up(&tab.doc.buffer, 3, vw);
                } else {
                    tab.view.scroll_y = tab.view.scroll_y.saturating_sub(3);
                }
            }
            MouseEventKind::ScrollDown => {
                if self
                    .layout
                    .file_tree_area
                    .is_some_and(|r| rect_contains(r, x, y))
                {
                    let max_idx = self.file_tree.entries.len().saturating_sub(1);
                    self.file_tree.scroll_y = (self.file_tree.scroll_y + 3).min(max_idx);
                    return;
                }
                let vw = self.layout.text_area.width as usize;
                let tab = self.active_mut();
                if tab.view.soft_wrap && vw > 0 {
                    tab.view.scroll_wrapped_down(&tab.doc.buffer, 3, vw);
                } else {
                    let max_line = tab.doc.buffer.len_lines().saturating_sub(1);
                    tab.view.scroll_y = (tab.view.scroll_y + 3).min(max_line);
                }
            }
            MouseEventKind::ScrollLeft => {
                let tab = self.active_mut();
                tab.view.scroll_x = tab.view.scroll_x.saturating_sub(4);
            }
            MouseEventKind::ScrollRight => {
                let tab = self.active_mut();
                tab.view.scroll_x = tab.view.scroll_x.saturating_add(4);
            }
            _ => {}
        }
    }

    fn screen_to_buffer_pos(&self, x: u16, y: u16) -> Position {
        let ta = self.layout.text_area;
        let tab = self.active();
        if ta.width == 0 || ta.height == 0 {
            return tab.doc.buffer.cursor();
        }
        let rel_y = y.saturating_sub(ta.y).min(ta.height.saturating_sub(1)) as usize;
        let rel_x = x.saturating_sub(ta.x) as usize;
        if tab.view.soft_wrap {
            return wrapped_xy_to_position(
                &tab.doc.buffer,
                tab.view.scroll_y,
                tab.view.scroll_wrap_offset,
                rel_x,
                rel_y,
                ta.width as usize,
            );
        }
        let line = (tab.view.scroll_y + rel_y).min(tab.doc.buffer.len_lines().saturating_sub(1));
        let vcol = tab.view.scroll_x + rel_x;
        let col = tab.doc.buffer.visual_col_to_char_col(line, vcol);
        Position::new(line, col)
    }

    fn select_word_at(&mut self, pos: Position) {
        let tab = self.active_mut();
        let line_chars: Vec<char> = tab.doc.buffer.line_str(pos.line).chars().collect();
        if line_chars.is_empty() {
            return;
        }
        let idx = pos.col.min(line_chars.len().saturating_sub(1));
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let target_is_word = is_word(line_chars[idx]);
        let mut start = idx;
        while start > 0 && is_word(line_chars[start - 1]) == target_is_word && !line_chars[start - 1].is_whitespace() {
            start -= 1;
        }
        let mut end = idx + 1;
        while end < line_chars.len()
            && is_word(line_chars[end]) == target_is_word
            && !line_chars[end].is_whitespace()
        {
            end += 1;
        }
        tab.doc.buffer.set_selection(Selection {
            anchor: Position::new(pos.line, start),
            head: Position::new(pos.line, end),
        });
    }
}

pub fn rect_contains(rect: Rect, x: u16, y: u16) -> bool {
    x >= rect.x
        && x < rect.x.saturating_add(rect.width)
        && y >= rect.y
        && y < rect.y.saturating_add(rect.height)
}

fn edit_line_input(text: &mut String, cursor: &mut usize, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Left => {
            *cursor = cursor.saturating_sub(1);
            false
        }
        KeyCode::Right => {
            let max = text.chars().count();
            *cursor = (*cursor + 1).min(max);
            false
        }
        KeyCode::Home => {
            *cursor = 0;
            false
        }
        KeyCode::End => {
            *cursor = text.chars().count();
            false
        }
        KeyCode::Backspace => {
            if *cursor > 0 {
                let start = char_to_byte(text, *cursor - 1);
                let end = char_to_byte(text, *cursor);
                text.replace_range(start..end, "");
                *cursor -= 1;
                true
            } else {
                false
            }
        }
        KeyCode::Delete => {
            let len = text.chars().count();
            if *cursor < len {
                let start = char_to_byte(text, *cursor);
                let end = char_to_byte(text, *cursor + 1);
                text.replace_range(start..end, "");
                true
            } else {
                false
            }
        }
        KeyCode::Char(ch)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            let byte_idx = char_to_byte(text, *cursor);
            text.insert(byte_idx, ch);
            *cursor += 1;
            true
        }
        _ => false,
    }
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirty_tab_close_triggers_confirm_dialog_and_discard_closes() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.execute_action(Action::InsertChar('a'));
        assert!(app.active().doc.buffer.is_dirty());

        app.execute_action(Action::CloseTab);
        assert_eq!(app.focus, Focus::ConfirmDialog);
        assert!(app.confirm_dialog.is_some());

        // Cancel keeps tab open
        app.activate_dialog_button(DialogButton::Cancel);
        assert_eq!(app.focus, Focus::Editor);
        assert!(app.active().doc.buffer.is_dirty());

        // Discard closes and replaces with fresh untitled tab
        app.execute_action(Action::CloseTab);
        app.activate_dialog_button(DialogButton::Discard);
        assert!(!app.active().doc.buffer.is_dirty());
        assert_eq!(app.active().doc.buffer.line_str(0), "");
    }

    #[test]
    fn quit_on_clean_tabs_sets_should_quit() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.execute_action(Action::Quit);
        assert!(app.should_quit);
    }

    #[test]
    fn settings_modal_toggles_checklist_and_closes_on_esc() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.execute_action(Action::OpenMarkdownSettings);
        assert_eq!(app.focus, Focus::MarkdownSettings);
        assert_eq!(app.settings_selected, 0);
        assert!(app.config.markdown.format_tables);

        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert!(!app.config.markdown.format_tables);

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.settings_selected, 1);
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.config.markdown.format_all_tables);

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.focus, Focus::Editor);
    }

    #[test]
    fn format_markdown_action_formats_table_and_updates_highlighter() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("terminal_editor_app_fmt_{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        let md_path = dir.join("note.md");
        std::fs::write(&md_path, "| 項目 | 値 |\n| --- | ---: |\n| テスト | 42 |\n").unwrap();

        let mut app = App::with_clipboard(
            dir.clone(),
            vec![md_path.clone()],
            ClipboardManager::in_memory(),
        );
        app.execute_action(Action::FormatMarkdown);

        let text = app.active().doc.buffer.to_string_with_line_ending();
        assert_eq!(
            text,
            "| 項目   |   値 |\n| ------ | ---: |\n| テスト |   42 |\n"
        );
        assert!(app.active().doc.buffer.is_dirty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_on_enter_and_format_on_save_respect_checklist_flags() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("terminal_editor_app_auto_{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        let md_path = dir.join("table.md");
        let initial = "| a | b |\n| - | - |\n| 1234 | 5 |";
        std::fs::write(&md_path, initial).unwrap();

        let mut app = App::with_clipboard(
            dir.clone(),
            vec![md_path.clone()],
            ClipboardManager::in_memory(),
        );
        // Default: format_on_enter = false, format_on_save = false
        app.active_mut().doc.buffer.set_cursor(Position::new(2, 12));
        app.execute_action(Action::NewLine);
        assert!(app.active().doc.buffer.line_str(0).starts_with("| a | b |"));

        // Enable format_on_enter
        app.config.markdown.format_on_enter = true;
        app.active_mut().doc.buffer.set_cursor(Position::new(2, 12));
        app.execute_action(Action::NewLine);
        assert_eq!(app.active().doc.buffer.line_str(0), "| a    | b   |");

        // Test format_on_save
        app.active_mut()
            .doc
            .buffer
            .replace_range(Position::new(0, 0), Position::new(4, 0), "#見出し  \n", true);
        app.config.markdown.format_on_save = false;
        assert!(app.save_tab(0, None));
        assert_eq!(std::fs::read_to_string(&md_path).unwrap(), "#見出し  \n");

        app.config.markdown.format_on_save = true;
        assert!(app.save_tab(0, None));
        assert_eq!(std::fs::read_to_string(&md_path).unwrap(), "# 見出し\n");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn completion_auto_triggers_narrows_and_updates_on_backspace() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.active_mut()
            .doc
            .buffer
            .insert_str("alpha_one beta_two alpha_three\n");
        app.active_mut().doc.buffer.set_cursor(Position::new(1, 0));

        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert!(app.completion.active);
        // "beta_two" also contains 'a', so fuzzy match returns 3 candidates.
        assert_eq!(app.completion.items.len(), 3);

        app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        assert!(app.completion.active);
        assert_eq!(app.completion.prefix, "al");
        assert_eq!(app.completion.items.len(), 2);

        // Backspace back to "a" keeps popup open
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert!(app.completion.active);
        assert_eq!(app.completion.prefix, "a");

        // Backspace to empty closes auto-triggered popup
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert!(!app.completion.active);
    }

    #[test]
    fn completion_navigate_accept_tab_enter_and_undo() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.active_mut()
            .doc
            .buffer
            .insert_str("alpha_one alpha_two\n");
        app.active_mut().doc.buffer.set_cursor(Position::new(1, 0));

        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        assert!(app.completion.active);
        assert_eq!(app.completion.items[0].label, "alpha_one");

        // Move down to alpha_two and accept with Tab
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.completion.selected, 1);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(!app.completion.active);
        assert_eq!(app.active().doc.buffer.line_str(1), "alpha_two");

        // Undo reverts the whole replacement in one step
        app.execute_action(Action::Undo);
        assert_eq!(app.active().doc.buffer.line_str(1), "al");

        // Accept with Enter after typing another prefix
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert!(app.completion.active);
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.completion.active);
        assert_eq!(app.active().doc.buffer.line_str(1), "alpha_one");
    }

    #[test]
    fn completion_dismisses_on_esc_and_cursor_move_and_manual_trigger_works() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.active_mut().doc.buffer.insert_str("sample_word\n");
        app.active_mut().doc.buffer.set_cursor(Position::new(1, 0));

        // Manual trigger with Ctrl+Space
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL));
        assert!(app.completion.active);
        assert!(app.completion.manual);

        // Dismiss with Esc
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.completion.active);

        // Manual trigger with Alt+/
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::ALT));
        assert!(app.completion.active);

        // Dismiss on cursor movement
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert!(!app.completion.active);
    }

    #[test]
    fn completion_mouse_click_accepts_and_outside_click_dismisses() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.active_mut()
            .doc
            .buffer
            .insert_str("first_item second_item\n");
        app.active_mut().doc.buffer.set_cursor(Position::new(1, 0));
        app.execute_action(Action::TriggerCompletion);
        assert!(app.completion.active);

        // Populate cached item rects via layout
        app.layout.text_area = Rect::new(6, 1, 40, 10);
        app.layout.completion_popup = Some(Rect::new(6, 3, 28, 4));
        app.layout.completion_item_rects = vec![
            (Rect::new(7, 4, 26, 1), 0),
            (Rect::new(7, 5, 26, 1), 1),
        ];

        // Click second item
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 5,
            modifiers: KeyModifiers::NONE,
        });
        assert!(!app.completion.active);
        assert_eq!(app.active().doc.buffer.line_str(1), "second_item");

        // Re-open on a fresh position (after a space) and click outside
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        app.execute_action(Action::TriggerCompletion);
        assert!(app.completion.active);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 35,
            row: 2,
            modifiers: KeyModifiers::NONE,
        });
        assert!(!app.completion.active);
    }

    #[test]
    fn open_terminal_requests_from_shortcuts_palette_tree_and_tab_bar() {
        let root = PathBuf::from("/tmp/ws_term");
        let mut app = App::with_clipboard(
            root.clone(),
            Vec::new(),
            ClipboardManager::in_memory(),
        );

        // Ctrl+T closes active completion and sets request once
        app.active_mut().doc.buffer.insert_str("sample_ident\n");
        app.active_mut().doc.buffer.set_cursor(Position::new(1, 0));
        app.execute_action(Action::TriggerCompletion);
        assert!(app.completion.active);
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert!(!app.completion.active);
        assert_eq!(app.take_open_terminal_request(), Some(root.clone()));
        assert_eq!(app.take_open_terminal_request(), None);

        // Ctrl+` and Alt+T
        app.handle_key(KeyEvent::new(KeyCode::Char('`'), KeyModifiers::CONTROL));
        assert_eq!(app.take_open_terminal_request(), Some(root.clone()));
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::ALT));
        assert_eq!(app.take_open_terminal_request(), Some(root.clone()));

        // Command palette
        app.execute_command(CommandId::OpenTerminal);
        assert_eq!(app.take_open_terminal_request(), Some(root.clone()));

        // FileTree passthrough
        app.focus = Focus::FileTree;
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert_eq!(app.take_open_terminal_request(), Some(root.clone()));

        // Tab bar [Term] button click
        app.focus = Focus::Editor;
        app.layout.tab_bar = Rect::new(0, 0, 80, 1);
        app.layout.new_tab_rect = Rect::new(12, 0, 5, 1);
        app.layout.terminal_btn_rect = Rect::new(17, 0, 8, 1);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 19,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.take_open_terminal_request(), Some(root));

        // on_terminal_returned handles Err cleanly
        app.on_terminal_returned(Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "missing shell",
        )));
        let msg = app.current_status_message().unwrap_or("");
        assert!(msg.contains("Failed to open terminal"));
    }

    #[test]
    fn toggle_comment_respects_language_and_selection_in_app() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        let tab = app.active_mut();
        tab.doc
            .highlighter
            .set_language_from_path(Path::new("main.rs"), tab.doc.buffer.rope());
        tab.doc.buffer.insert_str("let a = 1;\nlet b = 2;");
        tab.doc.buffer.set_selection(Selection {
            anchor: Position::new(0, 0),
            head: Position::new(1, 10),
        });

        // Ctrl+/ comments both lines using //
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::CONTROL));
        assert_eq!(
            app.active().doc.buffer.rope().to_string(),
            "// let a = 1;\n// let b = 2;"
        );

        // Ctrl+_ (standard terminal fallback for Ctrl+/) uncomments both lines
        app.handle_key(KeyEvent::new(KeyCode::Char('_'), KeyModifiers::CONTROL));
        assert_eq!(
            app.active().doc.buffer.rope().to_string(),
            "let a = 1;\nlet b = 2;"
        );
    }

    #[test]
    fn git_panel_stage_commit_and_graph_tab_flow() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("terminal_editor_app_git_{unique}"));
        std::fs::create_dir_all(&dir).unwrap();

        let _ = git::run_git(&dir, &["init", "-b", "main"]).unwrap();
        let _ = git::run_git(&dir, &["config", "user.name", "Tester"]).unwrap();
        let _ = git::run_git(&dir, &["config", "user.email", "tester@example.com"]).unwrap();
        std::fs::write(dir.join("hello.rs"), "fn main() {}\n").unwrap();

        let mut app = App::with_clipboard(dir.clone(), Vec::new(), ClipboardManager::in_memory());

        // Open Git panel with Ctrl+G
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
        assert_eq!(app.focus, Focus::GitPanel);
        assert_eq!(app.git.tab, GitPanelTab::Changes);
        assert_eq!(app.git.snapshot.untracked_count(), 1);

        // Stage selected file with Space
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_eq!(app.git.snapshot.staged_count(), 1);
        assert_eq!(app.git.snapshot.untracked_count(), 0);

        // Focus commit input with 'c', type message, commit with Enter
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        assert_eq!(app.git.focus, GitPanelFocus::CommitInput);
        for ch in "feat: initial commit".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.git.snapshot.entries.is_empty());
        assert!(app.git.commit_message.is_empty());

        // Switch to Graph tab with 'g' and verify commit is visible
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
        assert_eq!(app.git.tab, GitPanelTab::Graph);
        assert!(
            app.git
                .graph_lines
                .iter()
                .any(|l| l.subject == "feat: initial commit")
        );

        // Switch back with '1' and close with Esc
        app.handle_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
        assert_eq!(app.git.tab, GitPanelTab::Changes);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.focus, Focus::Editor);

        let _ = std::fs::remove_dir_all(dir);
    }
}
