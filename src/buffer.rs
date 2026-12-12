use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use ropey::Rope;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const UNDO_GROUP_TIMEOUT: Duration = Duration::from_millis(1000);

/// Line ending style detected from or configured for a file.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub enum LineEnding {
    #[default]
    Lf,
    CrLf,
}

impl LineEnding {
    /// Returns the actual line ending string used when serializing to disk.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
        }
    }

    /// Returns a human-readable label for the status bar.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::CrLf => "CRLF",
        }
    }

    /// Toggles between LF and CRLF.
    pub fn toggle(self) -> Self {
        match self {
            Self::Lf => Self::CrLf,
            Self::CrLf => Self::Lf,
        }
    }

    /// Detects the dominant/first line ending in the given text.
    pub fn detect(text: &str) -> Self {
        if text.contains("\r\n") {
            Self::CrLf
        } else {
            Self::Lf
        }
    }
}

/// Logical cursor or anchor position in char-based line/column coordinates.
/// `col` is a `char` offset within `line` (excluding any trailing newline).
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    pub line: usize,
    pub col: usize,
}

impl Position {
    pub const fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

/// Selection range defined by an `anchor` (start of drag/shift) and `head` (active cursor).
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    pub anchor: Position,
    pub head: Position,
}

impl Selection {
    pub const fn collapsed(pos: Position) -> Self {
        Self {
            anchor: pos,
            head: pos,
        }
    }

    pub fn is_empty(self) -> bool {
        self.anchor == self.head
    }

    /// Returns the ordered `(start, end)` pair where `start <= end`.
    pub fn range(self) -> (Position, Position) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
}

/// Byte-based 2D point matching tree-sitter's `Point` layout.
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub struct TextPoint {
    pub row: usize,
    pub col_byte: usize,
}

/// Incremental edit descriptor compatible with `tree_sitter::InputEdit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferEdit {
    pub start_byte: usize,
    pub old_end_byte: usize,
    pub new_end_byte: usize,
    pub start_point: TextPoint,
    pub old_end_point: TextPoint,
    pub new_end_point: TextPoint,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum EditKind {
    InsertChar,
    DeleteBackward,
    Other,
}

#[derive(Debug, Clone)]
struct EditOp {
    start_char: usize,
    deleted_text: String,
    inserted_text: String,
    before_selection: Selection,
    after_selection: Selection,
}

#[derive(Debug, Clone)]
struct EditGroup {
    id: usize,
    ops: Vec<EditOp>,
    timestamp: Instant,
    kind: EditKind,
    sealed: bool,
}

/// Rope-backed text buffer supporting Unicode grapheme/width calculations,
/// grouped Undo/Redo, dirty tracking, and LF/CRLF preservation.
#[derive(Debug, Clone)]
pub struct TextBuffer {
    rope: Rope,
    line_ending: LineEnding,
    saved_line_ending: LineEnding,
    selection: Selection,
    undo_stack: Vec<EditGroup>,
    redo_stack: Vec<EditGroup>,
    next_group_id: usize,
    saved_group_id: usize,
    tab_width: usize,
}

impl Default for TextBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl TextBuffer {
    /// Creates an empty LF buffer.
    pub fn new() -> Self {
        Self::from_str("")
    }

    /// Creates a buffer from text, detecting its line ending and normalizing
    /// internal line breaks to `\n`.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Self {
        let line_ending = LineEnding::detect(text);
        let normalized = normalize_line_endings(text);
        Self {
            rope: Rope::from_str(&normalized),
            line_ending,
            saved_line_ending: line_ending,
            selection: Selection::default(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_group_id: 1,
            saved_group_id: 0,
            tab_width: 4,
        }
    }

    /// Loads a UTF-8 file into a `TextBuffer`.
    pub fn from_file(path: &Path) -> Result<Self> {
        let content = fs::read_to_string(path)?;
        Ok(Self::from_str(&content))
    }

    /// Serializes the buffer contents using the configured `LineEnding`.
    pub fn to_string_with_line_ending(&self) -> String {
        let raw = self.rope.to_string();
        match self.line_ending {
            LineEnding::Lf => raw,
            LineEnding::CrLf => raw.replace('\n', "\r\n"),
        }
    }

    /// Writes the buffer contents to `path` and updates saved revision state.
    pub fn save_to_file(&mut self, path: &Path) -> Result<()> {
        let content = self.to_string_with_line_ending();
        fs::write(path, content)?;
        self.mark_saved();
        Ok(())
    }

    /// Marks the current buffer state as saved and seals the active undo group.
    pub fn mark_saved(&mut self) {
        self.break_undo_group();
        self.saved_group_id = self.current_group_id();
        self.saved_line_ending = self.line_ending;
    }

    fn current_group_id(&self) -> usize {
        self.undo_stack.last().map(|g| g.id).unwrap_or(0)
    }

    /// Returns `true` if the buffer content or line ending differs from the last saved state.
    pub fn is_dirty(&self) -> bool {
        self.current_group_id() != self.saved_group_id || self.line_ending != self.saved_line_ending
    }

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    pub fn set_line_ending(&mut self, line_ending: LineEnding) {
        self.line_ending = line_ending;
    }

    pub fn tab_width(&self) -> usize {
        self.tab_width
    }

    pub fn set_tab_width(&mut self, tab_width: usize) {
        self.tab_width = tab_width.max(1);
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    pub fn cursor(&self) -> Position {
        self.selection.head
    }

    /// Sets selection (clamped to valid buffer bounds).
    pub fn set_selection(&mut self, selection: Selection) {
        self.selection = Selection {
            anchor: self.clamp_pos(selection.anchor),
            head: self.clamp_pos(selection.head),
        };
    }

    /// Collapses selection to `pos` (clamped to valid buffer bounds).
    pub fn set_cursor(&mut self, pos: Position) {
        let clamped = self.clamp_pos(pos);
        self.selection = Selection::collapsed(clamped);
    }

    /// Returns the number of logical lines in the buffer (always >= 1).
    pub fn len_lines(&self) -> usize {
        self.rope.len_lines().max(1)
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    /// Returns the contents of `line` without its trailing `\n` or `\r\n`.
    pub fn line_str(&self, line: usize) -> String {
        if line >= self.len_lines() {
            return String::new();
        }
        let slice = self.rope.line(line);
        let mut s = slice.to_string();
        if s.ends_with('\n') {
            s.pop();
        }
        if s.ends_with('\r') {
            s.pop();
        }
        s
    }

    /// Returns the number of `char`s on `line`, excluding any trailing newline.
    pub fn line_len_chars(&self, line: usize) -> usize {
        if line >= self.len_lines() {
            return 0;
        }
        let slice = self.rope.line(line);
        let mut len = slice.len_chars();
        if len > 0 && slice.char(len - 1) == '\n' {
            len -= 1;
        }
        if len > 0 && slice.char(len - 1) == '\r' {
            len -= 1;
        }
        len
    }

    /// Clamps `pos` to a valid line and column within that line.
    pub fn clamp_pos(&self, pos: Position) -> Position {
        let line = pos.line.min(self.len_lines().saturating_sub(1));
        let col = pos.col.min(self.line_len_chars(line));
        Position::new(line, col)
    }

    /// Converts a logical `Position` to a global `char` index in the rope.
    pub fn pos_to_char(&self, pos: Position) -> usize {
        let clamped = self.clamp_pos(pos);
        self.rope.line_to_char(clamped.line) + clamped.col
    }

    /// Converts a global `char` index in the rope to a `Position`.
    pub fn char_to_pos(&self, char_idx: usize) -> Position {
        let idx = char_idx.min(self.rope.len_chars());
        let line = self.rope.char_to_line(idx);
        let line_start = self.rope.line_to_char(line);
        let col = (idx - line_start).min(self.line_len_chars(line));
        Position::new(line, col)
    }

    /// Converts a `Position` to a byte offset in the rope.
    pub fn pos_to_byte(&self, pos: Position) -> usize {
        let char_idx = self.pos_to_char(pos);
        self.rope.char_to_byte(char_idx)
    }

    /// Converts a `Position` to a byte-column `TextPoint`.
    pub fn pos_to_point(&self, pos: Position) -> TextPoint {
        let clamped = self.clamp_pos(pos);
        let char_idx = self.pos_to_char(clamped);
        let byte_idx = self.rope.char_to_byte(char_idx);
        let line_start_byte = self.rope.line_to_byte(clamped.line);
        TextPoint {
            row: clamped.line,
            col_byte: byte_idx - line_start_byte,
        }
    }

    fn char_to_point(rope: &Rope, char_idx: usize) -> TextPoint {
        let idx = char_idx.min(rope.len_chars());
        let row = rope.char_to_line(idx);
        let byte_idx = rope.char_to_byte(idx);
        let line_start_byte = rope.line_to_byte(row);
        TextPoint {
            row,
            col_byte: byte_idx - line_start_byte,
        }
    }

    /// Returns the char column of the previous grapheme cluster boundary on `line`.
    pub fn prev_grapheme_col(&self, line: usize, col: usize) -> usize {
        let text = self.line_str(line);
        let clamped_col = col.min(text.chars().count());
        if clamped_col == 0 {
            return 0;
        }
        let target_byte = char_col_to_byte_offset(&text, clamped_col);
        let mut prev_char_col = 0;
        for (byte_idx, _) in text.grapheme_indices(true) {
            if byte_idx >= target_byte {
                break;
            }
            prev_char_col = text[..byte_idx].chars().count();
        }
        prev_char_col
    }

    /// Returns the char column of the next grapheme cluster boundary on `line`.
    pub fn next_grapheme_col(&self, line: usize, col: usize) -> usize {
        let text = self.line_str(line);
        let total_chars = text.chars().count();
        let clamped_col = col.min(total_chars);
        if clamped_col >= total_chars {
            return total_chars;
        }
        let target_byte = char_col_to_byte_offset(&text, clamped_col);
        for (byte_idx, g) in text.grapheme_indices(true) {
            let end_byte = byte_idx + g.len();
            if end_byte > target_byte {
                return text[..end_byte].chars().count();
            }
        }
        total_chars
    }

    /// Converts a logical `char` column on `line` into a 0-based terminal display column.
    pub fn char_col_to_visual_col(&self, line: usize, col: usize) -> usize {
        let text = self.line_str(line);
        char_col_to_visual_col_str(&text, col, self.tab_width)
    }

    /// Converts a target terminal display column on `line` into the nearest valid
    /// grapheme-aligned `char` column.
    pub fn visual_col_to_char_col(&self, line: usize, target_vcol: usize) -> usize {
        let text = self.line_str(line);
        visual_col_to_char_col_str(&text, target_vcol, self.tab_width)
    }

    /// Returns the total terminal display width of `line`.
    pub fn line_visual_width(&self, line: usize) -> usize {
        let text = self.line_str(line);
        char_col_to_visual_col_str(&text, text.chars().count(), self.tab_width)
    }

    /// Returns the currently selected text, or `None` if the selection is empty.
    pub fn selected_text(&self) -> Option<String> {
        if self.selection.is_empty() {
            return None;
        }
        let (start, end) = self.selection.range();
        let start_char = self.pos_to_char(start);
        let end_char = self.pos_to_char(end);
        Some(self.rope.slice(start_char..end_char).to_string())
    }

    /// Seals the current undo group so the next edit starts a fresh undo step.
    pub fn break_undo_group(&mut self) {
        if let Some(last) = self.undo_stack.last_mut() {
            last.sealed = true;
        }
    }

    /// Inserts `text` at the current selection (replacing any selected text) as a
    /// standalone undo step.
    pub fn insert_str(&mut self, text: &str) -> Vec<BufferEdit> {
        let (start, end) = self.selection.range();
        self.replace_range_internal(start, end, text, EditKind::Other, true)
    }

    /// Inserts a single character, merging contiguous non-whitespace typing into
    /// natural Undo groups.
    pub fn insert_char_grouped(&mut self, ch: char) -> Vec<BufferEdit> {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        if !self.selection.is_empty() {
            let (start, end) = self.selection.range();
            let edits = self.replace_range_internal(start, end, s, EditKind::Other, true);
            self.break_undo_group();
            return edits;
        }

        let breaks_group = ch.is_whitespace();
        let pos = self.cursor();
        let edits = self.replace_range_internal(pos, pos, s, EditKind::InsertChar, breaks_group);
        if breaks_group {
            self.break_undo_group();
        }
        edits
    }

    /// Deletes the active selection if non-empty.
    pub fn delete_selection(&mut self) -> Vec<BufferEdit> {
        if self.selection.is_empty() {
            return Vec::new();
        }
        let (start, end) = self.selection.range();
        self.replace_range_internal(start, end, "", EditKind::Other, true)
    }

    /// Deletes the active selection or the grapheme cluster (or newline) immediately
    /// before the cursor.
    pub fn delete_backward(&mut self) -> Vec<BufferEdit> {
        if !self.selection.is_empty() {
            return self.delete_selection();
        }
        let head = self.cursor();
        if head.line == 0 && head.col == 0 {
            return Vec::new();
        }
        let start = if head.col > 0 {
            Position::new(head.line, self.prev_grapheme_col(head.line, head.col))
        } else {
            let prev_line = head.line - 1;
            Position::new(prev_line, self.line_len_chars(prev_line))
        };
        let cross_line = start.line != head.line;
        self.replace_range_internal(start, head, "", EditKind::DeleteBackward, cross_line)
    }

    /// Deletes the active selection or the grapheme cluster (or newline) immediately
    /// after the cursor.
    pub fn delete_forward(&mut self) -> Vec<BufferEdit> {
        if !self.selection.is_empty() {
            return self.delete_selection();
        }
        let head = self.cursor();
        let line_len = self.line_len_chars(head.line);
        let end = if head.col < line_len {
            Position::new(head.line, self.next_grapheme_col(head.line, head.col))
        } else if head.line + 1 < self.len_lines() {
            Position::new(head.line + 1, 0)
        } else {
            return Vec::new();
        };
        self.replace_range_internal(head, end, "", EditKind::Other, true)
    }

    /// Replaces `[start, end)` with `text`, moving cursor to the end of the inserted text.
    pub fn replace_range(
        &mut self,
        start: Position,
        end: Position,
        text: &str,
        force_new_group: bool,
    ) -> Vec<BufferEdit> {
        self.replace_range_internal(start, end, text, EditKind::Other, force_new_group)
    }

    /// Applies an edit without adding an undo group boundary (or appends to the
    /// currently open undo group when `merge_into_last_group` is true). Useful for
    /// compound commands like Replace All or paired bracket insertion.
    pub fn replace_range_compound(
        &mut self,
        start: Position,
        end: Position,
        text: &str,
        after_selection: Option<Selection>,
        merge_into_last_group: bool,
    ) -> Vec<BufferEdit> {
        let before_selection = self.selection;
        let start = self.clamp_pos(start);
        let end = self.clamp_pos(end);
        let (s, e) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let start_char = self.pos_to_char(s);
        let end_char = self.pos_to_char(e);
        let normalized = normalize_line_endings(text);
        let deleted_text = self.rope.slice(start_char..end_char).to_string();

        if deleted_text == normalized {
            if let Some(sel) = after_selection {
                self.set_selection(sel);
            }
            return Vec::new();
        }

        let edit = self.apply_raw_edit(start_char, end_char, &normalized);
        let default_after =
            Selection::collapsed(self.char_to_pos(start_char + normalized.chars().count()));
        let final_sel = after_selection.map(|sel| Selection {
            anchor: self.clamp_pos(sel.anchor),
            head: self.clamp_pos(sel.head),
        });
        let after_sel = final_sel.unwrap_or(default_after);
        self.selection = after_sel;

        let op = EditOp {
            start_char,
            deleted_text,
            inserted_text: normalized,
            before_selection,
            after_selection: after_sel,
        };

        self.redo_stack.clear();
        if merge_into_last_group && let Some(group) = self.undo_stack.last_mut() {
            group.ops.push(op);
            group.timestamp = Instant::now();
        } else {
            let id = self.next_group_id;
            self.next_group_id += 1;
            self.undo_stack.push(EditGroup {
                id,
                ops: vec![op],
                timestamp: Instant::now(),
                kind: EditKind::Other,
                sealed: true,
            });
        }

        vec![edit]
    }

    fn replace_range_internal(
        &mut self,
        start: Position,
        end: Position,
        text: &str,
        kind: EditKind,
        force_new_group: bool,
    ) -> Vec<BufferEdit> {
        let before_selection = self.selection;
        let start = self.clamp_pos(start);
        let end = self.clamp_pos(end);
        let (s, e) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let start_char = self.pos_to_char(s);
        let end_char = self.pos_to_char(e);
        let normalized = normalize_line_endings(text);
        let deleted_text = self.rope.slice(start_char..end_char).to_string();

        if deleted_text.is_empty() && normalized.is_empty() {
            return Vec::new();
        }

        let edit = self.apply_raw_edit(start_char, end_char, &normalized);
        let after_pos = self.char_to_pos(start_char + normalized.chars().count());
        let after_selection = Selection::collapsed(after_pos);
        self.selection = after_selection;

        let op = EditOp {
            start_char,
            deleted_text,
            inserted_text: normalized,
            before_selection,
            after_selection,
        };

        self.push_undo_op(op, kind, force_new_group);
        vec![edit]
    }

    fn push_undo_op(&mut self, op: EditOp, kind: EditKind, force_new_group: bool) {
        self.redo_stack.clear();
        let now = Instant::now();

        let can_merge = !force_new_group
            && matches!(kind, EditKind::InsertChar | EditKind::DeleteBackward)
            && self.undo_stack.last().is_some_and(|group| {
                !group.sealed
                    && group.kind == kind
                    && now.duration_since(group.timestamp) <= UNDO_GROUP_TIMEOUT
                    && group.ops.last().is_some_and(|prev| match kind {
                        EditKind::InsertChar => {
                            op.start_char == prev.start_char + prev.inserted_text.chars().count()
                        }
                        EditKind::DeleteBackward => {
                            op.start_char + op.deleted_text.chars().count() == prev.start_char
                        }
                        EditKind::Other => false,
                    })
            });

        if can_merge && let Some(group) = self.undo_stack.last_mut() {
            group.ops.push(op);
            group.timestamp = now;
            return;
        }

        let id = self.next_group_id;
        self.next_group_id += 1;
        self.undo_stack.push(EditGroup {
            id,
            ops: vec![op],
            timestamp: now,
            kind,
            sealed: false,
        });
    }

    fn apply_raw_edit(
        &mut self,
        start_char: usize,
        end_char: usize,
        new_text: &str,
    ) -> BufferEdit {
        let start_byte = self.rope.char_to_byte(start_char);
        let old_end_byte = self.rope.char_to_byte(end_char);
        let start_point = Self::char_to_point(&self.rope, start_char);
        let old_end_point = Self::char_to_point(&self.rope, end_char);

        if start_char < end_char {
            self.rope.remove(start_char..end_char);
        }
        if !new_text.is_empty() {
            self.rope.insert(start_char, new_text);
        }

        let new_end_char = start_char + new_text.chars().count();
        let new_end_byte = start_byte + new_text.len();
        let new_end_point = Self::char_to_point(&self.rope, new_end_char);

        BufferEdit {
            start_byte,
            old_end_byte,
            new_end_byte,
            start_point,
            old_end_point,
            new_end_point,
        }
    }

    /// Undoes the most recent edit group and returns the resulting `BufferEdit`s.
    pub fn undo(&mut self) -> Vec<BufferEdit> {
        let Some(mut group) = self.undo_stack.pop() else {
            return Vec::new();
        };
        group.sealed = true;

        let mut edits = Vec::with_capacity(group.ops.len());
        for op in group.ops.iter().rev() {
            let end_char = op.start_char + op.inserted_text.chars().count();
            let edit = self.apply_raw_edit(op.start_char, end_char, &op.deleted_text);
            edits.push(edit);
        }
        if let Some(first_op) = group.ops.first() {
            self.set_selection(first_op.before_selection);
        }
        self.redo_stack.push(group);
        edits
    }

    /// Redoes the most recently undone edit group and returns the resulting `BufferEdit`s.
    pub fn redo(&mut self) -> Vec<BufferEdit> {
        let Some(mut group) = self.redo_stack.pop() else {
            return Vec::new();
        };
        group.sealed = true;

        let mut edits = Vec::with_capacity(group.ops.len());
        for op in &group.ops {
            let end_char = op.start_char + op.deleted_text.chars().count();
            let edit = self.apply_raw_edit(op.start_char, end_char, &op.inserted_text);
            edits.push(edit);
        }
        if let Some(last_op) = group.ops.last() {
            self.set_selection(last_op.after_selection);
        }
        self.undo_stack.push(group);
        edits
    }
}

/// Normalizes CRLF and lone CR into LF.
pub fn normalize_line_endings(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_string();
    }
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Converts a `char` column offset inside `line_text` into a UTF-8 byte offset.
pub fn char_col_to_byte_offset(line_text: &str, col: usize) -> usize {
    if col == 0 {
        return 0;
    }
    line_text
        .char_indices()
        .nth(col)
        .map(|(idx, _)| idx)
        .unwrap_or(line_text.len())
}

/// Computes the visual cell width of a single grapheme cluster starting at `vcol`.
pub fn grapheme_display_width(grapheme: &str, vcol: usize, tab_width: usize) -> usize {
    if grapheme == "\t" {
        let tw = tab_width.max(1);
        tw - (vcol % tw)
    } else {
        UnicodeWidthStr::width(grapheme)
    }
}

/// Computes the terminal display column for `char` offset `col` in `line_text`.
pub fn char_col_to_visual_col_str(line_text: &str, col: usize, tab_width: usize) -> usize {
    let target_byte = char_col_to_byte_offset(line_text, col);
    let mut vcol = 0;
    for (byte_idx, g) in line_text.grapheme_indices(true) {
        if byte_idx >= target_byte {
            break;
        }
        vcol += grapheme_display_width(g, vcol, tab_width);
    }
    vcol
}

/// Finds the nearest grapheme-aligned `char` offset in `line_text` for `target_vcol`.
pub fn visual_col_to_char_col_str(line_text: &str, target_vcol: usize, tab_width: usize) -> usize {
    let mut vcol = 0;
    for (byte_idx, g) in line_text.grapheme_indices(true) {
        let w = grapheme_display_width(g, vcol, tab_width);
        let next_vcol = vcol + w;
        if target_vcol < next_vcol {
            // Snap to start or end of this grapheme/tab depending on midpoint.
            let char_start = line_text[..byte_idx].chars().count();
            if w > 1 && target_vcol - vcol > w / 2 {
                return char_start + g.chars().count();
            }
            return char_start;
        }
        vcol = next_vcol;
    }
    line_text.chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn insert_and_delete_ascii_and_japanese() {
        let mut buf = TextBuffer::from_str("hello\n");
        buf.set_cursor(Position::new(0, 5));
        buf.insert_str(" 世界");
        assert_eq!(buf.line_str(0), "hello 世界");
        assert_eq!(buf.cursor(), Position::new(0, 8));

        buf.delete_backward();
        assert_eq!(buf.line_str(0), "hello 世");
        assert_eq!(buf.cursor(), Position::new(0, 7));

        buf.set_cursor(Position::new(0, 5));
        buf.delete_forward();
        assert_eq!(buf.line_str(0), "hello世");
    }

    #[test]
    fn unicode_grapheme_and_visual_width_calculations() {
        // "aあ\t　b" -> 'a'(1) + 'あ'(2) = 3, '\t' -> next stop 4 (width 1), '　'(2) = 6, 'b'(1) = 7
        let buf = TextBuffer::from_str("aあ\t\u{3000}b");
        assert_eq!(buf.char_col_to_visual_col(0, 0), 0);
        assert_eq!(buf.char_col_to_visual_col(0, 1), 1);
        assert_eq!(buf.char_col_to_visual_col(0, 2), 3);
        assert_eq!(buf.char_col_to_visual_col(0, 3), 4);
        assert_eq!(buf.char_col_to_visual_col(0, 4), 6);
        assert_eq!(buf.char_col_to_visual_col(0, 5), 7);

        // Visual -> Char snapping without landing inside wide char
        assert_eq!(buf.visual_col_to_char_col(0, 0), 0);
        assert_eq!(buf.visual_col_to_char_col(0, 1), 1); // start of 'あ'
        assert_eq!(buf.visual_col_to_char_col(0, 2), 1); // middle/end of 'あ' (w=2, offset=1 <= w/2)
        assert_eq!(buf.visual_col_to_char_col(0, 3), 2); // '\t'
        assert_eq!(buf.visual_col_to_char_col(0, 4), 3); // '　'
        assert_eq!(buf.visual_col_to_char_col(0, 6), 4); // 'b'
        assert_eq!(buf.visual_col_to_char_col(0, 20), 5);
    }

    #[test]
    fn combining_grapheme_cluster_navigation_and_deletion() {
        // "e\u{0301}x" (e + combining acute accent = 1 grapheme, 2 chars)
        let mut buf = TextBuffer::from_str("e\u{0301}x");
        assert_eq!(buf.next_grapheme_col(0, 0), 2);
        assert_eq!(buf.prev_grapheme_col(0, 2), 0);
        buf.set_cursor(Position::new(0, 2));
        buf.delete_backward();
        assert_eq!(buf.line_str(0), "x");
    }

    #[test]
    fn selection_delete_and_replace_across_lines() {
        let mut buf = TextBuffer::from_str("alpha\nbeta\ngamma");
        buf.set_selection(Selection {
            anchor: Position::new(0, 2),
            head: Position::new(2, 3),
        });
        assert_eq!(buf.selected_text().as_deref(), Some("pha\nbeta\ngam"));
        buf.insert_str("X");
        assert_eq!(buf.to_string_with_line_ending(), "alXma");
        assert_eq!(buf.cursor(), Position::new(0, 3));
    }

    #[test]
    fn undo_redo_grouping_and_dirty_tracking() {
        let mut buf = TextBuffer::from_str("");
        assert!(!buf.is_dirty());

        // Consecutive non-whitespace typing merges into one group
        buf.insert_char_grouped('a');
        buf.insert_char_grouped('b');
        buf.insert_char_grouped('c');
        assert_eq!(buf.line_str(0), "abc");
        assert!(buf.is_dirty());

        // Space breaks the undo group
        buf.insert_char_grouped(' ');
        buf.insert_char_grouped('d');
        assert_eq!(buf.line_str(0), "abc d");

        buf.undo();
        assert_eq!(buf.line_str(0), "abc ");
        buf.undo();
        assert_eq!(buf.line_str(0), "abc");
        buf.undo();
        assert_eq!(buf.line_str(0), "");
        assert!(!buf.is_dirty());

        buf.redo();
        assert_eq!(buf.line_str(0), "abc");
        assert!(buf.is_dirty());

        buf.mark_saved();
        assert!(!buf.is_dirty());

        // New edit clears redo stack and diverges from saved_group_id
        buf.undo();
        assert!(buf.is_dirty());
        buf.insert_str("xyz");
        assert!(buf.is_dirty());
        assert!(buf.redo().is_empty());
    }

    #[test]
    fn line_ending_detection_preservation_and_roundtrip() {
        let mut buf = TextBuffer::from_str("one\r\ntwo\r\n");
        assert_eq!(buf.line_ending(), LineEnding::CrLf);
        assert!(!buf.is_dirty());
        assert_eq!(buf.to_string_with_line_ending(), "one\r\ntwo\r\n");

        buf.set_line_ending(LineEnding::Lf);
        assert!(buf.is_dirty());
        assert_eq!(buf.to_string_with_line_ending(), "one\ntwo\n");

        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_path = std::env::temp_dir().join(format!("terminal_editor_test_{unique}.txt"));
        buf.save_to_file(&temp_path).unwrap();
        assert!(!buf.is_dirty());

        let loaded = TextBuffer::from_file(&temp_path).unwrap();
        assert_eq!(loaded.line_ending(), LineEnding::Lf);
        assert_eq!(loaded.to_string_with_line_ending(), "one\ntwo\n");
        let _ = fs::remove_file(&temp_path);
    }

    #[test]
    fn buffer_edit_offsets_and_points_for_utf8() {
        let mut buf = TextBuffer::from_str("あいう\nえお");
        buf.set_cursor(Position::new(1, 1)); // after 'え' (line 1, byte col 3)
        let edits = buf.insert_str("かき");
        assert_eq!(edits.len(), 1);
        let edit = &edits[0];
        // "あいう\n" = 3*3 + 1 = 10 bytes; "え" = 3 bytes -> start_byte = 13
        assert_eq!(edit.start_byte, 13);
        assert_eq!(edit.old_end_byte, 13);
        assert_eq!(edit.new_end_byte, 19); // +6 bytes for "かき"
        assert_eq!(
            edit.start_point,
            TextPoint {
                row: 1,
                col_byte: 3
            }
        );
        assert_eq!(
            edit.new_end_point,
            TextPoint {
                row: 1,
                col_byte: 9
            }
        );
    }
}
