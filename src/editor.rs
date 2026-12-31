use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::buffer::{
    BufferEdit, Position, Selection, TextBuffer, char_col_to_byte_offset,
    char_col_to_visual_col_str, grapheme_display_width, visual_col_to_char_col_str,
};
use crate::highlight::CommentStyle;

const MAX_BRACKET_SCAN_LINES: usize = 10_000;

/// One visual row produced by soft-wrapping a logical buffer line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedSegment {
    pub logical_line: usize,
    pub start_char: usize,
    pub end_char: usize,
    pub start_vcol: usize,
    pub end_vcol: usize,
    pub is_continuation: bool,
}

/// Per-pane editor viewport and UX settings, separated from `Document` to support
/// future multi-pane splits.
#[derive(Debug, Clone)]
pub struct EditorView {
    pub scroll_y: usize,
    pub scroll_wrap_offset: usize,
    pub scroll_x: usize,
    pub desired_visual_col: Option<usize>,
    pub soft_wrap: bool,
    pub show_whitespace: bool,
    pub auto_close_brackets: bool,
}

impl Default for EditorView {
    fn default() -> Self {
        Self {
            scroll_y: 0,
            scroll_wrap_offset: 0,
            scroll_x: 0,
            desired_visual_col: None,
            soft_wrap: false,
            show_whitespace: false,
            auto_close_brackets: true,
        }
    }
}

impl EditorView {
    /// Updates cursor/selection position, optionally extending the selection anchor.
    pub fn apply_cursor_move(&self, buf: &mut TextBuffer, target: Position, extend: bool) {
        let clamped = buf.clamp_pos(target);
        if extend {
            let sel = buf.selection();
            buf.set_selection(Selection {
                anchor: sel.anchor,
                head: clamped,
            });
        } else {
            buf.set_cursor(clamped);
        }
    }

    pub fn move_left(&mut self, buf: &mut TextBuffer, extend: bool) {
        buf.break_undo_group();
        self.desired_visual_col = None;

        if !extend && !buf.selection().is_empty() {
            let (start, _) = buf.selection().range();
            buf.set_cursor(start);
            return;
        }

        let cur = buf.cursor();
        let target = if cur.col > 0 {
            Position::new(cur.line, buf.prev_grapheme_col(cur.line, cur.col))
        } else if cur.line > 0 {
            let prev = cur.line - 1;
            Position::new(prev, buf.line_len_chars(prev))
        } else {
            cur
        };
        self.apply_cursor_move(buf, target, extend);
    }

    pub fn move_right(&mut self, buf: &mut TextBuffer, extend: bool) {
        buf.break_undo_group();
        self.desired_visual_col = None;

        if !extend && !buf.selection().is_empty() {
            let (_, end) = buf.selection().range();
            buf.set_cursor(end);
            return;
        }

        let cur = buf.cursor();
        let line_len = buf.line_len_chars(cur.line);
        let target = if cur.col < line_len {
            Position::new(cur.line, buf.next_grapheme_col(cur.line, cur.col))
        } else if cur.line + 1 < buf.len_lines() {
            Position::new(cur.line + 1, 0)
        } else {
            cur
        };
        self.apply_cursor_move(buf, target, extend);
    }

    pub fn move_up_with_width(
        &mut self,
        buf: &mut TextBuffer,
        viewport_width: usize,
        extend: bool,
    ) {
        if self.soft_wrap && viewport_width > 0 {
            self.move_visual_vertical(buf, -1, viewport_width, extend);
        } else {
            self.move_up(buf, extend);
        }
    }

    pub fn move_down_with_width(
        &mut self,
        buf: &mut TextBuffer,
        viewport_width: usize,
        extend: bool,
    ) {
        if self.soft_wrap && viewport_width > 0 {
            self.move_visual_vertical(buf, 1, viewport_width, extend);
        } else {
            self.move_down(buf, extend);
        }
    }

    fn move_visual_vertical(
        &mut self,
        buf: &mut TextBuffer,
        delta: isize,
        viewport_width: usize,
        extend: bool,
    ) {
        buf.break_undo_group();
        let cur = buf.cursor();
        let line_text = buf.line_str(cur.line);
        let segs = wrap_line(&line_text, cur.line, viewport_width, buf.tab_width());
        let cur_seg_idx = segment_index_for_col(&segs, cur.col);
        let cur_seg = &segs[cur_seg_idx];

        let desired = self.desired_visual_col.unwrap_or_else(|| {
            let slice = slice_chars(&line_text, cur_seg.start_char, cur.col);
            char_col_to_visual_col_str(slice, cur.col - cur_seg.start_char, buf.tab_width())
        });
        self.desired_visual_col = Some(desired);

        if delta < 0 {
            if cur_seg_idx > 0 {
                let target_seg = &segs[cur_seg_idx - 1];
                let slice = slice_chars(&line_text, target_seg.start_char, target_seg.end_char);
                let rel_col = visual_col_to_char_col_str(slice, desired, buf.tab_width());
                let max_rel = (target_seg.end_char - target_seg.start_char).saturating_sub(1);
                let col = target_seg.start_char + rel_col.min(max_rel);
                self.apply_cursor_move(buf, Position::new(cur.line, col), extend);
            } else if cur.line > 0 {
                let prev_line = cur.line - 1;
                let prev_text = buf.line_str(prev_line);
                let prev_segs = wrap_line(&prev_text, prev_line, viewport_width, buf.tab_width());
                let target_seg = prev_segs.last().unwrap();
                let slice = slice_chars(&prev_text, target_seg.start_char, target_seg.end_char);
                let rel_col = visual_col_to_char_col_str(slice, desired, buf.tab_width());
                self.apply_cursor_move(
                    buf,
                    Position::new(prev_line, target_seg.start_char + rel_col),
                    extend,
                );
            } else {
                self.desired_visual_col = None;
                self.apply_cursor_move(buf, Position::new(0, 0), extend);
            }
        } else if cur_seg_idx + 1 < segs.len() {
            let target_seg = &segs[cur_seg_idx + 1];
            let slice = slice_chars(&line_text, target_seg.start_char, target_seg.end_char);
            let rel_col = visual_col_to_char_col_str(slice, desired, buf.tab_width());
            let col = if cur_seg_idx + 2 < segs.len() {
                let max_rel = (target_seg.end_char - target_seg.start_char).saturating_sub(1);
                target_seg.start_char + rel_col.min(max_rel)
            } else {
                target_seg.start_char + rel_col
            };
            self.apply_cursor_move(buf, Position::new(cur.line, col), extend);
        } else if cur.line + 1 < buf.len_lines() {
            let next_line = cur.line + 1;
            let next_text = buf.line_str(next_line);
            let next_segs = wrap_line(&next_text, next_line, viewport_width, buf.tab_width());
            let target_seg = &next_segs[0];
            let slice = slice_chars(&next_text, target_seg.start_char, target_seg.end_char);
            let rel_col = visual_col_to_char_col_str(slice, desired, buf.tab_width());
            let col = if next_segs.len() > 1 {
                let max_rel = (target_seg.end_char - target_seg.start_char).saturating_sub(1);
                target_seg.start_char + rel_col.min(max_rel)
            } else {
                target_seg.start_char + rel_col
            };
            self.apply_cursor_move(buf, Position::new(next_line, col), extend);
        } else {
            self.desired_visual_col = None;
            let len = buf.line_len_chars(cur.line);
            self.apply_cursor_move(buf, Position::new(cur.line, len), extend);
        }
    }

    pub fn move_up(&mut self, buf: &mut TextBuffer, extend: bool) {
        self.move_vertical(buf, -1, extend);
    }

    pub fn move_down(&mut self, buf: &mut TextBuffer, extend: bool) {
        self.move_vertical(buf, 1, extend);
    }

    pub fn page_up(&mut self, buf: &mut TextBuffer, page_lines: usize, extend: bool) {
        let delta = -(page_lines.max(1) as isize);
        self.move_vertical(buf, delta, extend);
    }

    pub fn page_down(&mut self, buf: &mut TextBuffer, page_lines: usize, extend: bool) {
        let delta = page_lines.max(1) as isize;
        self.move_vertical(buf, delta, extend);
    }

    fn move_vertical(&mut self, buf: &mut TextBuffer, delta: isize, extend: bool) {
        buf.break_undo_group();
        let cur = buf.cursor();
        let desired = self
            .desired_visual_col
            .unwrap_or_else(|| buf.char_col_to_visual_col(cur.line, cur.col));
        self.desired_visual_col = Some(desired);

        let max_line = buf.len_lines().saturating_sub(1);
        let target_line = if delta < 0 {
            cur.line.saturating_sub(delta.unsigned_abs())
        } else {
            (cur.line + delta as usize).min(max_line)
        };

        let target_col = if target_line == cur.line && delta < 0 && cur.line == 0 {
            self.desired_visual_col = None;
            0
        } else if target_line == cur.line && delta > 0 && cur.line == max_line {
            self.desired_visual_col = None;
            buf.line_len_chars(max_line)
        } else {
            buf.visual_col_to_char_col(target_line, desired)
        };

        self.apply_cursor_move(buf, Position::new(target_line, target_col), extend);
    }

    /// Smart Home: moves to the first non-whitespace char on the line, or col 0 if already there.
    pub fn move_home(&mut self, buf: &mut TextBuffer, extend: bool) {
        buf.break_undo_group();
        self.desired_visual_col = None;
        let cur = buf.cursor();
        let line_text = buf.line_str(cur.line);
        let first_non_ws = line_text
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .count();
        let target_col = if cur.col == first_non_ws || first_non_ws == line_text.chars().count() {
            0
        } else {
            first_non_ws
        };
        self.apply_cursor_move(buf, Position::new(cur.line, target_col), extend);
    }

    pub fn move_end(&mut self, buf: &mut TextBuffer, extend: bool) {
        buf.break_undo_group();
        self.desired_visual_col = None;
        let cur = buf.cursor();
        let len = buf.line_len_chars(cur.line);
        self.apply_cursor_move(buf, Position::new(cur.line, len), extend);
    }

    pub fn move_doc_start(&mut self, buf: &mut TextBuffer, extend: bool) {
        buf.break_undo_group();
        self.desired_visual_col = None;
        self.apply_cursor_move(buf, Position::new(0, 0), extend);
    }

    pub fn move_doc_end(&mut self, buf: &mut TextBuffer, extend: bool) {
        buf.break_undo_group();
        self.desired_visual_col = None;
        let last = buf.len_lines().saturating_sub(1);
        let len = buf.line_len_chars(last);
        self.apply_cursor_move(buf, Position::new(last, len), extend);
    }

    pub fn move_word_left(&mut self, buf: &mut TextBuffer, extend: bool) {
        buf.break_undo_group();
        self.desired_visual_col = None;
        let cur = buf.cursor();
        if cur.col == 0 {
            if cur.line > 0 {
                let prev = cur.line - 1;
                self.apply_cursor_move(
                    buf,
                    Position::new(prev, buf.line_len_chars(prev)),
                    extend,
                );
            }
            return;
        }
        let line_chars: Vec<char> = buf.line_str(cur.line).chars().collect();
        let mut idx = cur.col.min(line_chars.len());
        while idx > 0 && line_chars[idx - 1].is_whitespace() {
            idx -= 1;
        }
        if idx > 0 {
            let is_word = is_word_char(line_chars[idx - 1]);
            while idx > 0
                && !line_chars[idx - 1].is_whitespace()
                && is_word_char(line_chars[idx - 1]) == is_word
            {
                idx -= 1;
            }
        }
        self.apply_cursor_move(buf, Position::new(cur.line, idx), extend);
    }

    pub fn move_word_right(&mut self, buf: &mut TextBuffer, extend: bool) {
        buf.break_undo_group();
        self.desired_visual_col = None;
        let cur = buf.cursor();
        let line_chars: Vec<char> = buf.line_str(cur.line).chars().collect();
        let len = line_chars.len();
        if cur.col >= len {
            if cur.line + 1 < buf.len_lines() {
                self.apply_cursor_move(buf, Position::new(cur.line + 1, 0), extend);
            }
            return;
        }
        let mut idx = cur.col;
        while idx < len && line_chars[idx].is_whitespace() {
            idx += 1;
        }
        if idx < len {
            let is_word = is_word_char(line_chars[idx]);
            while idx < len
                && !line_chars[idx].is_whitespace()
                && is_word_char(line_chars[idx]) == is_word
            {
                idx += 1;
            }
        }
        self.apply_cursor_move(buf, Position::new(cur.line, idx), extend);
    }

    pub fn select_all(&mut self, buf: &mut TextBuffer) {
        buf.break_undo_group();
        self.desired_visual_col = None;
        let last = buf.len_lines().saturating_sub(1);
        let len = buf.line_len_chars(last);
        buf.set_selection(Selection {
            anchor: Position::new(0, 0),
            head: Position::new(last, len),
        });
    }

    /// Inserts a newline while preserving and adjusting indentation (and splitting `{|}` pairs).
    pub fn insert_newline_auto_indent(&mut self, buf: &mut TextBuffer) -> Vec<BufferEdit> {
        self.desired_visual_col = None;
        buf.break_undo_group();

        let (start, end) = buf.selection().range();
        let line_text = buf.line_str(start.line);
        let prefix: String = line_text.chars().take(start.col).collect();
        let base_indent: String = prefix
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();

        let prev_non_ws = prefix.trim_end_matches([' ', '\t']).chars().last();
        let suffix_first = if start == end {
            line_text.chars().nth(start.col)
        } else {
            None
        };

        let between_brackets = matches!(
            (prefix.chars().last(), suffix_first),
            (Some('{'), Some('}')) | (Some('('), Some(')')) | (Some('['), Some(']'))
        );

        let indent_unit = if base_indent.contains('\t') {
            "\t".to_string()
        } else {
            " ".repeat(buf.tab_width())
        };

        let needs_extra = matches!(prev_non_ws, Some('{') | Some('(') | Some('[') | Some(':'));

        if between_brackets {
            let inner = format!("{base_indent}{indent_unit}");
            let insert_text = format!("\n{inner}\n{base_indent}");
            let cursor_after = Position::new(start.line + 1, inner.chars().count());
            return buf.replace_range_compound(
                start,
                end,
                &insert_text,
                Some(Selection::collapsed(cursor_after)),
                false,
            );
        }

        let new_indent = if needs_extra {
            format!("{base_indent}{indent_unit}")
        } else {
            base_indent
        };
        let insert_text = format!("\n{new_indent}");
        buf.replace_range(start, end, &insert_text, true)
    }

    /// Inserts a character with optional bracket/quote auto-closing, wrapping, and skip-over.
    pub fn insert_char_smart(&mut self, buf: &mut TextBuffer, ch: char) -> Vec<BufferEdit> {
        self.desired_visual_col = None;
        if !self.auto_close_brackets {
            return buf.insert_char_grouped(ch);
        }

        // 1. If a non-empty selection exists and user types an opening bracket/quote, wrap it.
        if !buf.selection().is_empty()
            && let Some(close) = matching_close_char(ch)
        {
            let (start, end) = buf.selection().range();
            let selected = buf.selected_text().unwrap_or_default();
            let wrapped = format!("{ch}{selected}{close}");
            let new_start = Position::new(start.line, start.col + 1);
            let new_end = if start.line == end.line {
                Position::new(end.line, end.col + 1)
            } else {
                end
            };
            return buf.replace_range_compound(
                start,
                end,
                &wrapped,
                Some(Selection {
                    anchor: new_start,
                    head: new_end,
                }),
                false,
            );
        }

        // 2. Skip-over if cursor is collapsed and immediately before the same closing bracket/quote.
        if buf.selection().is_empty() && is_closing_pair_char(ch) {
            let cur = buf.cursor();
            let line_text = buf.line_str(cur.line);
            if line_text.chars().nth(cur.col) == Some(ch) {
                buf.break_undo_group();
                buf.set_cursor(Position::new(cur.line, cur.col + 1));
                return Vec::new();
            }
        }

        // 3. Auto-close when inserting an opening bracket or quote on collapsed selection.
        if buf.selection().is_empty()
            && let Some(close) = matching_close_char(ch)
        {
            let cur = buf.cursor();
            let line_text = buf.line_str(cur.line);
            let prev_char = if cur.col > 0 {
                line_text.chars().nth(cur.col - 1)
            } else {
                None
            };
            let next_char = line_text.chars().nth(cur.col);

            let is_quote = ch == '"' || ch == '\'';
            let quote_ok = !is_quote
                || (!prev_char.is_some_and(is_word_char)
                    && next_char.is_none_or(|c| {
                        c.is_whitespace() || matches!(c, ')' | ']' | '}' | ',' | ';' | ':')
                    }));

            if quote_ok {
                let pair = format!("{ch}{close}");
                let inner_pos = Position::new(cur.line, cur.col + 1);
                return buf.replace_range_compound(
                    cur,
                    cur,
                    &pair,
                    Some(Selection::collapsed(inner_pos)),
                    false,
                );
            }
        }

        buf.insert_char_grouped(ch)
    }

    /// Smart backspace: removes both halves of an empty auto-closed pair when collapsed.
    pub fn backspace_smart(&mut self, buf: &mut TextBuffer) -> Vec<BufferEdit> {
        self.desired_visual_col = None;
        if self.auto_close_brackets && buf.selection().is_empty() {
            let cur = buf.cursor();
            if cur.col > 0 {
                let line_text = buf.line_str(cur.line);
                let prev = line_text.chars().nth(cur.col - 1);
                let next = line_text.chars().nth(cur.col);
                if let (Some(p), Some(n)) = (prev, next)
                    && matching_close_char(p) == Some(n)
                {
                    let start = Position::new(cur.line, cur.col - 1);
                    let end = Position::new(cur.line, cur.col + 1);
                    return buf.replace_range(start, end, "", true);
                }
            }
        }
        buf.delete_backward()
    }

    /// Indents current line / selected lines, or inserts spaces to the next tab stop when
    /// selection is collapsed.
    pub fn indent_lines(&mut self, buf: &mut TextBuffer) -> Vec<BufferEdit> {
        self.desired_visual_col = None;
        buf.break_undo_group();
        let sel = buf.selection();
        let tw = buf.tab_width();

        if sel.is_empty() {
            let cur = buf.cursor();
            let vcol = buf.char_col_to_visual_col(cur.line, cur.col);
            let spaces = tw - (vcol % tw);
            let pad = " ".repeat(spaces);
            return buf.insert_str(&pad);
        }

        let (start_line, end_line) = affected_line_range(sel);
        let indent_str = " ".repeat(tw);
        let mut all_edits = Vec::new();

        for (i, line) in (start_line..=end_line).enumerate() {
            let pos = Position::new(line, 0);
            let edits = buf.replace_range_compound(pos, pos, &indent_str, None, i > 0);
            all_edits.extend(edits);
        }

        let new_anchor = adjust_pos_after_indent(sel.anchor, start_line, end_line, tw as isize);
        let new_head = adjust_pos_after_indent(sel.head, start_line, end_line, tw as isize);
        buf.set_selection(Selection {
            anchor: new_anchor,
            head: new_head,
        });
        all_edits
    }

    /// Dedents current line or all selected lines by up to `tab_width` spaces or 1 tab.
    pub fn dedent_lines(&mut self, buf: &mut TextBuffer) -> Vec<BufferEdit> {
        self.desired_visual_col = None;
        buf.break_undo_group();
        let sel = buf.selection();
        let tw = buf.tab_width();
        let (start_line, end_line) = affected_line_range(sel);

        let mut all_edits = Vec::new();
        let mut deltas = Vec::with_capacity(end_line - start_line + 1);
        let mut merged_started = false;

        for line in start_line..=end_line {
            let text = buf.line_str(line);
            let remove_chars = if text.starts_with('\t') {
                1
            } else {
                text.chars().take(tw).take_while(|c| *c == ' ').count()
            };
            deltas.push((line, remove_chars));
            if remove_chars > 0 {
                let edits = buf.replace_range_compound(
                    Position::new(line, 0),
                    Position::new(line, remove_chars),
                    "",
                    None,
                    merged_started,
                );
                merged_started = true;
                all_edits.extend(edits);
            }
        }

        if !all_edits.is_empty() {
            let adj = |pos: Position| -> Position {
                if let Some((_, removed)) = deltas.iter().find(|(l, _)| *l == pos.line) {
                    Position::new(pos.line, pos.col.saturating_sub(*removed))
                } else {
                    pos
                }
            };
            buf.set_selection(Selection {
                anchor: adj(sel.anchor),
                head: adj(sel.head),
            });
        }

        all_edits
    }

    /// Toggles line or block comments on the current line or selected lines as a single
    /// undo step, adjusting cursor/selection columns to stay anchored to the content.
    pub fn toggle_comment(
        &mut self,
        buf: &mut TextBuffer,
        style: CommentStyle,
    ) -> Vec<BufferEdit> {
        self.desired_visual_col = None;
        buf.break_undo_group();
        let sel = buf.selection();
        let (start_line, end_line) = affected_line_range(sel);

        let non_empty: Vec<(usize, String)> = (start_line..=end_line)
            .map(|l| (l, buf.line_str(l)))
            .filter(|(_, text)| !text.trim().is_empty())
            .collect();

        let mut all_edits = Vec::new();
        let mut merged_started = false;
        // Per-line column adjustment functions captured as (line, edits_in_application_order).
        enum ColOp {
            Insert { col: usize, len: usize },
            Remove { start: usize, len: usize },
        }
        let mut line_ops: Vec<(usize, Vec<ColOp>)> = Vec::new();

        match style {
            CommentStyle::Line(prefix) => {
                let prefix_chars = prefix.chars().count();
                if non_empty.is_empty() {
                    let insert_str = format!("{prefix} ");
                    let insert_len = prefix_chars + 1;
                    let edits = buf.replace_range_compound(
                        Position::new(start_line, 0),
                        Position::new(start_line, 0),
                        &insert_str,
                        None,
                        false,
                    );
                    all_edits.extend(edits);
                    line_ops.push((
                        start_line,
                        vec![ColOp::Insert {
                            col: 0,
                            len: insert_len,
                        }],
                    ));
                } else {
                    let all_commented = non_empty
                        .iter()
                        .all(|(_, text)| text.trim_start_matches([' ', '\t']).starts_with(prefix));

                    if all_commented {
                        for (line, text) in &non_empty {
                            let ws_chars = leading_indent_chars(text);
                            let after_ws = text.trim_start_matches([' ', '\t']);
                            let remove_chars = if after_ws
                                .strip_prefix(prefix)
                                .is_some_and(|rest| rest.starts_with(' '))
                            {
                                prefix_chars + 1
                            } else {
                                prefix_chars
                            };
                            let edits = buf.replace_range_compound(
                                Position::new(*line, ws_chars),
                                Position::new(*line, ws_chars + remove_chars),
                                "",
                                None,
                                merged_started,
                            );
                            merged_started = true;
                            all_edits.extend(edits);
                            line_ops.push((
                                *line,
                                vec![ColOp::Remove {
                                    start: ws_chars,
                                    len: remove_chars,
                                }],
                            ));
                        }
                    } else {
                        let min_indent = non_empty
                            .iter()
                            .map(|(_, text)| leading_indent_chars(text))
                            .min()
                            .unwrap_or(0);
                        let insert_str = format!("{prefix} ");
                        let insert_len = prefix_chars + 1;
                        for (line, _) in &non_empty {
                            let edits = buf.replace_range_compound(
                                Position::new(*line, min_indent),
                                Position::new(*line, min_indent),
                                &insert_str,
                                None,
                                merged_started,
                            );
                            merged_started = true;
                            all_edits.extend(edits);
                            line_ops.push((
                                *line,
                                vec![ColOp::Insert {
                                    col: min_indent,
                                    len: insert_len,
                                }],
                            ));
                        }
                    }
                }
            }
            CommentStyle::Block(open, close) => {
                let open_chars = open.chars().count();
                let close_chars = close.chars().count();
                if non_empty.is_empty() {
                    let insert_str = format!("{open} {close}");
                    let total_len = open_chars + 1 + close_chars;
                    let after_sel = if sel.is_empty() {
                        Some(Selection::collapsed(Position::new(
                            start_line,
                            open_chars + 1,
                        )))
                    } else {
                        None
                    };
                    let edits = buf.replace_range_compound(
                        Position::new(start_line, 0),
                        Position::new(start_line, 0),
                        &insert_str,
                        after_sel,
                        false,
                    );
                    all_edits.extend(edits);
                    if !sel.is_empty() {
                        line_ops.push((
                            start_line,
                            vec![ColOp::Insert {
                                col: 0,
                                len: total_len,
                            }],
                        ));
                    } else {
                        return all_edits;
                    }
                } else {
                    let all_commented = non_empty.iter().all(|(_, text)| {
                        let trimmed = text.trim();
                        trimmed.len() >= open.len() + close.len()
                            && trimmed.starts_with(open)
                            && trimmed.ends_with(close)
                    });

                    if all_commented {
                        for (line, text) in &non_empty {
                            let open_start_char =
                                text.chars().take_while(|c| c.is_whitespace()).count();
                            let trimmed_start = text.trim_start();
                            let trimmed_end = text.trim_end_matches(char::is_whitespace);
                            let close_end_char = trimmed_end.chars().count();
                            let close_start_char = close_end_char.saturating_sub(close_chars);

                            let remove_open_chars = if trimmed_start
                                .strip_prefix(open)
                                .is_some_and(|rest| rest.starts_with(' '))
                                && open_start_char + open_chars < close_start_char
                            {
                                open_chars + 1
                            } else {
                                open_chars
                            };
                            let open_remove_end = open_start_char + remove_open_chars;

                            let remove_close_chars = if close_start_char > open_remove_end
                                && trimmed_end
                                    .strip_suffix(close)
                                    .is_some_and(|before| before.ends_with(' '))
                            {
                                close_chars + 1
                            } else {
                                close_chars
                            };
                            let close_remove_start = close_end_char - remove_close_chars;

                            // Remove closing delimiter before opening delimiter to keep indices valid.
                            let close_edits = buf.replace_range_compound(
                                Position::new(*line, close_remove_start),
                                Position::new(*line, close_end_char),
                                "",
                                None,
                                merged_started,
                            );
                            merged_started = true;
                            all_edits.extend(close_edits);

                            let open_edits = buf.replace_range_compound(
                                Position::new(*line, open_start_char),
                                Position::new(*line, open_remove_end),
                                "",
                                None,
                                merged_started,
                            );
                            all_edits.extend(open_edits);

                            line_ops.push((
                                *line,
                                vec![
                                    ColOp::Remove {
                                        start: close_remove_start,
                                        len: remove_close_chars,
                                    },
                                    ColOp::Remove {
                                        start: open_start_char,
                                        len: remove_open_chars,
                                    },
                                ],
                            ));
                        }
                    } else {
                        let open_str = format!("{open} ");
                        let close_str = format!(" {close}");
                        let open_len = open_chars + 1;
                        for (line, text) in &non_empty {
                            let ws_chars = leading_indent_chars(text);
                            let line_len = text.chars().count();

                            // Insert closing delimiter before opening delimiter to keep indices valid.
                            let close_edits = buf.replace_range_compound(
                                Position::new(*line, line_len),
                                Position::new(*line, line_len),
                                &close_str,
                                None,
                                merged_started,
                            );
                            merged_started = true;
                            all_edits.extend(close_edits);

                            let open_edits = buf.replace_range_compound(
                                Position::new(*line, ws_chars),
                                Position::new(*line, ws_chars),
                                &open_str,
                                None,
                                merged_started,
                            );
                            all_edits.extend(open_edits);

                            line_ops.push((
                                *line,
                                vec![ColOp::Insert {
                                    col: ws_chars,
                                    len: open_len,
                                }],
                            ));
                        }
                    }
                }
            }
        }

        if !all_edits.is_empty() {
            let adj = |pos: Position| -> Position {
                let Some((_, ops)) = line_ops.iter().find(|(l, _)| *l == pos.line) else {
                    return pos;
                };
                let mut col = pos.col;
                for op in ops {
                    match *op {
                        ColOp::Insert {
                            col: insert_col,
                            len,
                        } => {
                            if col >= insert_col {
                                col += len;
                            }
                        }
                        ColOp::Remove { start, len } => {
                            if col >= start + len {
                                col -= len;
                            } else if col > start {
                                col = start;
                            }
                        }
                    }
                }
                Position::new(pos.line, col)
            };
            buf.set_selection(Selection {
                anchor: adj(sel.anchor),
                head: adj(sel.head),
            });
        }

        all_edits
    }

    /// Ensures the cursor stays inside the visible non-wrapped viewport.
    pub fn ensure_cursor_visible_basic(
        &mut self,
        buf: &TextBuffer,
        viewport_height: usize,
        viewport_width: usize,
    ) {
        if viewport_height == 0 || viewport_width == 0 {
            return;
        }
        self.scroll_wrap_offset = 0;
        let cur = buf.cursor();
        if cur.line < self.scroll_y {
            self.scroll_y = cur.line;
        } else if cur.line >= self.scroll_y + viewport_height {
            self.scroll_y = cur.line + 1 - viewport_height;
        }

        let vcol = buf.char_col_to_visual_col(cur.line, cur.col);
        if vcol < self.scroll_x {
            self.scroll_x = vcol;
        } else if vcol >= self.scroll_x + viewport_width {
            self.scroll_x = vcol + 1 - viewport_width;
        }
    }

    /// Ensures the cursor stays inside the visible soft-wrapped viewport.
    pub fn ensure_cursor_visible_wrapped(
        &mut self,
        buf: &TextBuffer,
        viewport_height: usize,
        viewport_width: usize,
    ) {
        if viewport_height == 0 || viewport_width == 0 {
            return;
        }
        self.scroll_x = 0;
        let cur = buf.cursor();
        let cur_line_text = buf.line_str(cur.line);
        let cur_segs = wrap_line(&cur_line_text, cur.line, viewport_width, buf.tab_width());
        let cur_seg_idx = segment_index_for_col(&cur_segs, cur.col);

        if cur.line < self.scroll_y
            || (cur.line == self.scroll_y && cur_seg_idx < self.scroll_wrap_offset)
        {
            self.scroll_y = cur.line;
            self.scroll_wrap_offset = cur_seg_idx;
            return;
        }

        // Count visual rows from (scroll_y, scroll_wrap_offset) to (cur.line, cur_seg_idx).
        let mut rows_from_top = 0usize;
        if cur.line == self.scroll_y {
            rows_from_top = cur_seg_idx.saturating_sub(self.scroll_wrap_offset);
        } else {
            let first_text = buf.line_str(self.scroll_y);
            let first_segs = wrap_line(&first_text, self.scroll_y, viewport_width, buf.tab_width());
            rows_from_top += first_segs.len().saturating_sub(self.scroll_wrap_offset);
            for line in (self.scroll_y + 1)..cur.line {
                let text = buf.line_str(line);
                rows_from_top += wrap_line(&text, line, viewport_width, buf.tab_width()).len();
            }
            rows_from_top += cur_seg_idx;
        }

        if rows_from_top >= viewport_height {
            let advance = rows_from_top + 1 - viewport_height;
            self.scroll_wrapped_down(buf, advance, viewport_width);
        }
    }

    /// Scrolls downward by `visual_rows` wrapped rows.
    pub fn scroll_wrapped_down(
        &mut self,
        buf: &TextBuffer,
        mut visual_rows: usize,
        viewport_width: usize,
    ) {
        let max_line = buf.len_lines().saturating_sub(1);
        while visual_rows > 0 {
            let text = buf.line_str(self.scroll_y);
            let segs = wrap_line(&text, self.scroll_y, viewport_width, buf.tab_width());
            let remaining = segs.len().saturating_sub(1).saturating_sub(self.scroll_wrap_offset);
            if visual_rows <= remaining {
                self.scroll_wrap_offset += visual_rows;
                break;
            }
            if self.scroll_y >= max_line {
                self.scroll_wrap_offset = segs.len().saturating_sub(1);
                break;
            }
            visual_rows -= remaining + 1;
            self.scroll_y += 1;
            self.scroll_wrap_offset = 0;
        }
    }

    /// Scrolls upward by `visual_rows` wrapped rows.
    pub fn scroll_wrapped_up(
        &mut self,
        buf: &TextBuffer,
        mut visual_rows: usize,
        viewport_width: usize,
    ) {
        while visual_rows > 0 {
            if visual_rows <= self.scroll_wrap_offset {
                self.scroll_wrap_offset -= visual_rows;
                break;
            }
            if self.scroll_y == 0 {
                self.scroll_wrap_offset = 0;
                break;
            }
            visual_rows -= self.scroll_wrap_offset + 1;
            self.scroll_y -= 1;
            let text = buf.line_str(self.scroll_y);
            let segs = wrap_line(&text, self.scroll_y, viewport_width, buf.tab_width());
            self.scroll_wrap_offset = segs.len().saturating_sub(1);
        }
    }
}

/// Soft-wraps a single logical line into visual segments of width <= `viewport_width`
/// without splitting multi-cell wide characters across line breaks.
pub fn wrap_line(
    line_text: &str,
    logical_line: usize,
    viewport_width: usize,
    tab_width: usize,
) -> Vec<WrappedSegment> {
    let max_w = viewport_width.max(1);
    let mut segments = Vec::new();
    let mut seg_start_char = 0usize;
    let mut seg_start_vcol = 0usize;
    let mut seg_width = 0usize;
    let mut cur_char = 0usize;

    for (_, g) in line_text.grapheme_indices(true) {
        let g_chars = g.chars().count();
        let mut w = grapheme_display_width(g, seg_width, tab_width);
        if seg_width > 0 && seg_width + w > max_w {
            segments.push(WrappedSegment {
                logical_line,
                start_char: seg_start_char,
                end_char: cur_char,
                start_vcol: seg_start_vcol,
                end_vcol: seg_start_vcol + seg_width,
                is_continuation: !segments.is_empty(),
            });
            seg_start_char = cur_char;
            seg_start_vcol += seg_width;
            seg_width = 0;
            w = grapheme_display_width(g, 0, tab_width);
        }
        seg_width += w;
        cur_char += g_chars;
    }

    segments.push(WrappedSegment {
        logical_line,
        start_char: seg_start_char,
        end_char: cur_char,
        start_vcol: seg_start_vcol,
        end_vcol: seg_start_vcol + seg_width,
        is_continuation: !segments.is_empty(),
    });
    segments
}

/// Returns the index of the wrapped segment containing `col`.
pub fn segment_index_for_col(segs: &[WrappedSegment], col: usize) -> usize {
    for (idx, seg) in segs.iter().enumerate() {
        let is_last = idx + 1 == segs.len();
        if col >= seg.start_char && (col < seg.end_char || is_last) {
            return idx;
        }
    }
    segs.len().saturating_sub(1)
}

/// Maps a logical `Position` into viewport-relative `(rel_x, rel_y)` under soft wrap.
pub fn position_to_wrapped_xy(
    buf: &TextBuffer,
    scroll_y: usize,
    scroll_wrap_offset: usize,
    pos: Position,
    viewport_width: usize,
) -> Option<(usize, usize)> {
    if pos.line < scroll_y {
        return None;
    }
    let tw = buf.tab_width();
    let mut rel_y = 0usize;

    for line in scroll_y..pos.line {
        let text = buf.line_str(line);
        let segs = wrap_line(&text, line, viewport_width, tw);
        let skip = if line == scroll_y {
            scroll_wrap_offset.min(segs.len())
        } else {
            0
        };
        rel_y += segs.len().saturating_sub(skip);
    }

    let text = buf.line_str(pos.line);
    let segs = wrap_line(&text, pos.line, viewport_width, tw);
    let seg_idx = segment_index_for_col(&segs, pos.col);
    if pos.line == scroll_y && seg_idx < scroll_wrap_offset {
        return None;
    }
    let skip = if pos.line == scroll_y {
        scroll_wrap_offset
    } else {
        0
    };
    rel_y += seg_idx - skip;

    let seg = &segs[seg_idx];
    let slice = slice_chars(&text, seg.start_char, pos.col.min(seg.end_char));
    let rel_x = char_col_to_visual_col_str(slice, pos.col.saturating_sub(seg.start_char), tw);
    Some((rel_x, rel_y))
}

/// Maps viewport-relative `(rel_x, rel_y)` to a logical `Position` under soft wrap.
pub fn wrapped_xy_to_position(
    buf: &TextBuffer,
    scroll_y: usize,
    scroll_wrap_offset: usize,
    rel_x: usize,
    rel_y: usize,
    viewport_width: usize,
) -> Position {
    let tw = buf.tab_width();
    let total_lines = buf.len_lines();
    let mut row_cursor = 0usize;

    for line in scroll_y..total_lines {
        let text = buf.line_str(line);
        let segs = wrap_line(&text, line, viewport_width, tw);
        let start_seg = if line == scroll_y {
            scroll_wrap_offset.min(segs.len().saturating_sub(1))
        } else {
            0
        };
        for (idx, seg) in segs.iter().enumerate().skip(start_seg) {
            if row_cursor == rel_y {
                let slice = slice_chars(&text, seg.start_char, seg.end_char);
                let rel_col = visual_col_to_char_col_str(slice, rel_x, tw);
                let col = if idx + 1 < segs.len() {
                    let max_rel = (seg.end_char - seg.start_char).saturating_sub(1);
                    seg.start_char + rel_col.min(max_rel)
                } else {
                    seg.start_char + rel_col
                };
                return Position::new(line, col);
            }
            row_cursor += 1;
        }
    }

    let last = total_lines.saturating_sub(1);
    Position::new(last, buf.line_len_chars(last))
}

/// Slices `s` by `[start_char, end_char)`.
pub fn slice_chars(s: &str, start_char: usize, end_char: usize) -> &str {
    let start_b = char_col_to_byte_offset(s, start_char);
    let end_b = char_col_to_byte_offset(s, end_char);
    if start_b <= end_b && end_b <= s.len() {
        &s[start_b..end_b]
    } else {
        ""
    }
}

/// One match found by incremental search.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct SearchMatch {
    pub start: Position,
    pub end: Position,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub enum SearchField {
    #[default]
    Query,
    Replace,
}

/// Incremental search and replace state.
#[derive(Debug, Clone, Default)]
pub struct SearchState {
    pub active: bool,
    pub replace_mode: bool,
    pub query: String,
    pub query_cursor: usize,
    pub replacement: String,
    pub replace_cursor: usize,
    pub active_field: SearchField,
    pub case_sensitive: bool,
    pub matches: Vec<SearchMatch>,
    pub current_match: Option<usize>,
}

impl SearchState {
    pub fn open(&mut self, replace_mode: bool, initial_query: Option<String>, buf: &TextBuffer) {
        self.active = true;
        self.replace_mode = replace_mode;
        self.active_field = SearchField::Query;
        if let Some(q) = initial_query
            && !q.is_empty()
            && !q.contains('\n')
        {
            self.query_cursor = q.chars().count();
            self.query = q;
        } else {
            self.query_cursor = self.query.chars().count();
        }
        self.replace_cursor = self.replacement.chars().count();
        self.update_matches(buf, buf.cursor());
    }

    pub fn close(&mut self) {
        self.active = false;
        self.matches.clear();
        self.current_match = None;
    }

    /// Recomputes all matches across the buffer and selects the closest match at or after `cursor`.
    pub fn update_matches(&mut self, buf: &TextBuffer, cursor: Position) {
        self.matches.clear();
        self.current_match = None;
        if self.query.is_empty() {
            return;
        }

        let query_lower: Vec<char> = if self.case_sensitive {
            Vec::new()
        } else {
            self.query.chars().flat_map(|c| c.to_lowercase()).collect()
        };

        for line in 0..buf.len_lines() {
            let line_str = buf.line_str(line);
            if line_str.is_empty() {
                continue;
            }
            if self.case_sensitive {
                for (byte_idx, matched) in line_str.match_indices(&self.query) {
                    let start_col = line_str[..byte_idx].chars().count();
                    let end_col = start_col + matched.chars().count();
                    self.matches.push(SearchMatch {
                        start: Position::new(line, start_col),
                        end: Position::new(line, end_col),
                    });
                }
            } else {
                let mut lower_chars: Vec<(usize, char)> = Vec::new();
                let mut orig_char_len = 0usize;
                for (orig_idx, ch) in line_str.chars().enumerate() {
                    orig_char_len = orig_idx + 1;
                    for lc in ch.to_lowercase() {
                        lower_chars.push((orig_idx, lc));
                    }
                }
                let qlen = query_lower.len();
                if qlen == 0 || lower_chars.len() < qlen {
                    continue;
                }
                let mut i = 0usize;
                while i + qlen <= lower_chars.len() {
                    let is_match = (0..qlen).all(|j| lower_chars[i + j].1 == query_lower[j]);
                    if is_match {
                        let start_col = lower_chars[i].0;
                        let end_col = if i + qlen < lower_chars.len() {
                            lower_chars[i + qlen].0
                        } else {
                            orig_char_len
                        };
                        self.matches.push(SearchMatch {
                            start: Position::new(line, start_col),
                            end: Position::new(line, end_col),
                        });
                        i += qlen;
                    } else {
                        i += 1;
                    }
                }
            }
        }

        if !self.matches.is_empty() {
            let idx = self
                .matches
                .iter()
                .position(|m| m.start >= cursor)
                .unwrap_or(0);
            self.current_match = Some(idx);
        }
    }

    pub fn jump_to_current(&self, buf: &mut TextBuffer) {
        if let Some(idx) = self.current_match
            && let Some(m) = self.matches.get(idx)
        {
            buf.set_selection(Selection {
                anchor: m.start,
                head: m.end,
            });
        }
    }

    pub fn next_match(&mut self, buf: &mut TextBuffer) {
        if self.matches.is_empty() {
            return;
        }
        let next = match self.current_match {
            Some(idx) => (idx + 1) % self.matches.len(),
            None => 0,
        };
        self.current_match = Some(next);
        self.jump_to_current(buf);
    }

    pub fn prev_match(&mut self, buf: &mut TextBuffer) {
        if self.matches.is_empty() {
            return;
        }
        let prev = match self.current_match {
            Some(idx) => (idx + self.matches.len() - 1) % self.matches.len(),
            None => self.matches.len() - 1,
        };
        self.current_match = Some(prev);
        self.jump_to_current(buf);
    }

    pub fn replace_current(&mut self, buf: &mut TextBuffer) -> Vec<BufferEdit> {
        let Some(idx) = self.current_match else {
            return Vec::new();
        };
        let Some(m) = self.matches.get(idx).copied() else {
            return Vec::new();
        };

        let edits = buf.replace_range(m.start, m.end, &self.replacement, true);
        let after_cursor = buf.cursor();
        self.update_matches(buf, after_cursor);
        self.jump_to_current(buf);
        edits
    }

    pub fn replace_all(&mut self, buf: &mut TextBuffer) -> (usize, Vec<BufferEdit>) {
        if self.matches.is_empty() {
            return (0, Vec::new());
        }
        buf.break_undo_group();
        let count = self.matches.len();
        let mut all_edits = Vec::new();
        for (i, m) in self.matches.iter().rev().enumerate() {
            let edits = buf.replace_range_compound(
                m.start,
                m.end,
                &self.replacement,
                None,
                i > 0,
            );
            all_edits.extend(edits);
        }
        self.update_matches(buf, buf.cursor());
        (count, all_edits)
    }
}

/// Renders a single grapheme cluster to its display string (handling tabs and optional
/// whitespace visualization while preserving exact terminal cell width).
pub fn render_grapheme_display(
    g: &str,
    seg_vcol: usize,
    tab_width: usize,
    show_whitespace: bool,
) -> (String, bool) {
    if g == "\t" {
        let w = grapheme_display_width("\t", seg_vcol, tab_width);
        if show_whitespace {
            return (format!("→{}", " ".repeat(w.saturating_sub(1))), true);
        }
        return (" ".repeat(w), false);
    }

    if show_whitespace {
        if g == " " {
            return ("·".to_string(), true);
        }
        if g == "\u{3000}" {
            let target_w = UnicodeWidthStr::width(g);
            let marker = "□";
            let marker_w = UnicodeWidthStr::width(marker);
            let pad = target_w.saturating_sub(marker_w);
            return (format!("{marker}{}", " ".repeat(pad)), true);
        }
    }

    (g.to_string(), false)
}

/// Finds the matching bracket pair `(open_or_cursor_pos, matching_pos)` for `()`, `[]`, `{}`
/// adjacent to `cursor`.
pub fn find_matching_bracket(buf: &TextBuffer, cursor: Position) -> Option<(Position, Position)> {
    let cur = buf.clamp_pos(cursor);
    let line_text = buf.line_str(cur.line);
    let chars: Vec<char> = line_text.chars().collect();

    let candidate = if cur.col < chars.len() && is_bracket(chars[cur.col]) {
        Some((cur, chars[cur.col]))
    } else if cur.col > 0 && is_bracket(chars[cur.col - 1]) {
        Some((Position::new(cur.line, cur.col - 1), chars[cur.col - 1]))
    } else {
        None
    }?;

    let (pos, ch) = candidate;
    let total_lines = buf.len_lines();

    if let Some(close) = matching_open_to_close(ch) {
        let mut depth = 0usize;
        let max_line = (pos.line + MAX_BRACKET_SCAN_LINES).min(total_lines);
        for line in pos.line..max_line {
            let line_s = buf.line_str(line);
            let start_col = if line == pos.line { pos.col } else { 0 };
            for (col, c) in line_s.chars().enumerate().skip(start_col) {
                if c == ch {
                    depth += 1;
                } else if c == close {
                    depth -= 1;
                    if depth == 0 {
                        return Some((pos, Position::new(line, col)));
                    }
                }
            }
        }
    } else if let Some(open) = matching_close_to_open(ch) {
        let mut depth = 0usize;
        let min_line = pos.line.saturating_sub(MAX_BRACKET_SCAN_LINES);
        for line in (min_line..=pos.line).rev() {
            let line_s = buf.line_str(line);
            let line_chars: Vec<char> = line_s.chars().collect();
            let end_col = if line == pos.line {
                pos.col
            } else {
                line_chars.len().saturating_sub(1)
            };
            if line_chars.is_empty() {
                continue;
            }
            for col in (0..=end_col.min(line_chars.len() - 1)).rev() {
                let c = line_chars[col];
                if c == ch {
                    depth += 1;
                } else if c == open {
                    depth -= 1;
                    if depth == 0 {
                        return Some((pos, Position::new(line, col)));
                    }
                }
            }
        }
    }

    None
}

fn leading_indent_chars(s: &str) -> usize {
    s.chars().take_while(|c| *c == ' ' || *c == '\t').count()
}

fn affected_line_range(sel: Selection) -> (usize, usize) {
    let (start, end) = sel.range();
    let end_line = if end.line > start.line && end.col == 0 {
        end.line - 1
    } else {
        end.line
    };
    (start.line, end_line)
}

fn adjust_pos_after_indent(
    pos: Position,
    start_line: usize,
    end_line: usize,
    delta: isize,
) -> Position {
    if pos.line >= start_line && pos.line <= end_line {
        let new_col = if delta >= 0 {
            pos.col + delta as usize
        } else {
            pos.col.saturating_sub(delta.unsigned_abs())
        };
        Position::new(pos.line, new_col)
    } else {
        pos
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn matching_close_char(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' => Some('"'),
        '\'' => Some('\''),
        _ => None,
    }
}

fn is_closing_pair_char(c: char) -> bool {
    matches!(c, ')' | ']' | '}' | '"' | '\'')
}

fn is_bracket(c: char) -> bool {
    matches!(c, '(' | ')' | '[' | ']' | '{' | '}')
}

fn matching_open_to_close(c: char) -> Option<char> {
    match c {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

fn matching_close_to_open(c: char) -> Option<char> {
    match c {
        ')' => Some('('),
        ']' => Some('['),
        '}' => Some('{'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_movement_preserves_desired_visual_col_with_wide_chars() {
        // Line 0: "あいうえお" (visual width 10, char 5)
        // Line 1: "x" (visual width 1)
        // Line 2: "abcdefghi" (visual width 9)
        let mut buf = TextBuffer::from_str("あいうえお\nx\nabcdefghi");
        let mut view = EditorView::default();

        // Start at char col 3 ('え' starts at visual col 6)
        buf.set_cursor(Position::new(0, 3));
        view.move_down(&mut buf, false);
        assert_eq!(buf.cursor(), Position::new(1, 1));
        assert_eq!(view.desired_visual_col, Some(6));

        view.move_down(&mut buf, false);
        assert_eq!(buf.cursor(), Position::new(2, 6));
    }

    #[test]
    fn auto_indent_on_enter_and_between_brackets() {
        let mut buf = TextBuffer::from_str("    fn foo() {}");
        let mut view = EditorView::default();
        buf.set_cursor(Position::new(0, 14)); // between '{' and '}'
        view.insert_newline_auto_indent(&mut buf);

        assert_eq!(buf.to_string_with_line_ending(), "    fn foo() {\n        \n    }");
        assert_eq!(buf.cursor(), Position::new(1, 8));

        // Plain newline preserves indentation
        let mut buf2 = TextBuffer::from_str("    let x = 1;");
        buf2.set_cursor(Position::new(0, 14));
        view.insert_newline_auto_indent(&mut buf2);
        assert_eq!(buf2.to_string_with_line_ending(), "    let x = 1;\n    ");
    }

    #[test]
    fn auto_close_skip_over_and_paired_backspace() {
        let mut buf = TextBuffer::new();
        let mut view = EditorView::default();

        view.insert_char_smart(&mut buf, '(');
        assert_eq!(buf.line_str(0), "()");
        assert_eq!(buf.cursor(), Position::new(0, 1));

        // Typing ')' skips over instead of inserting duplicate
        view.insert_char_smart(&mut buf, ')');
        assert_eq!(buf.line_str(0), "()");
        assert_eq!(buf.cursor(), Position::new(0, 2));

        // Paired backspace deletes both
        view.move_left(&mut buf, false);
        assert_eq!(buf.cursor(), Position::new(0, 1));
        view.backspace_smart(&mut buf);
        assert_eq!(buf.line_str(0), "");
        assert_eq!(buf.cursor(), Position::new(0, 0));
    }

    #[test]
    fn matching_bracket_finds_nested_pairs() {
        let buf = TextBuffer::from_str("fn a() {\n  let v = [1, (2 + 3)];\n}");
        assert_eq!(
            find_matching_bracket(&buf, Position::new(0, 7)),
            Some((Position::new(0, 7), Position::new(2, 0)))
        );
        // Cursor on ')' (col 20) matches '(' (col 14)
        assert_eq!(
            find_matching_bracket(&buf, Position::new(1, 20)),
            Some((Position::new(1, 20), Position::new(1, 14)))
        );
        // Cursor right after ']' (col 22, on ';') matches ']' (col 21) -> '[' (col 10)
        assert_eq!(
            find_matching_bracket(&buf, Position::new(1, 22)),
            Some((Position::new(1, 21), Position::new(1, 10)))
        );
        // No bracket nearby
        assert_eq!(find_matching_bracket(&buf, Position::new(0, 1)), None);
    }

    #[test]
    fn multiline_indent_and_dedent_preserve_selection() {
        let mut buf = TextBuffer::from_str("one\ntwo\nthree");
        let mut view = EditorView::default();
        buf.set_selection(Selection {
            anchor: Position::new(0, 1),
            head: Position::new(2, 2),
        });

        view.indent_lines(&mut buf);
        assert_eq!(buf.to_string_with_line_ending(), "    one\n    two\n    three");
        assert_eq!(
            buf.selection(),
            Selection {
                anchor: Position::new(0, 5),
                head: Position::new(2, 6),
            }
        );

        view.dedent_lines(&mut buf);
        assert_eq!(buf.to_string_with_line_ending(), "one\ntwo\nthree");
        assert_eq!(
            buf.selection(),
            Selection {
                anchor: Position::new(0, 1),
                head: Position::new(2, 2),
            }
        );

        // Single undo reverts entire dedent
        buf.undo();
        assert_eq!(buf.to_string_with_line_ending(), "    one\n    two\n    three");
    }

    #[test]
    fn wrap_line_handles_wide_japanese_chars_without_splitting() {
        // "aあいう" widths: 'a'(1) + 'あ'(2) + 'い'(2) + 'う'(2) = 7
        // At viewport_width = 4:
        // seg 0: "aあ" (width 3, adding 'い' would be 5 > 4)
        // seg 1: "いう" (width 4)
        let segs = wrap_line("aあいう", 0, 4, 4);
        assert_eq!(segs.len(), 2);
        assert_eq!((segs[0].start_char, segs[0].end_char, segs[0].is_continuation), (0, 2, false));
        assert_eq!((segs[1].start_char, segs[1].end_char, segs[1].is_continuation), (2, 4, true));
        assert_eq!(segs[0].end_vcol - segs[0].start_vcol, 3);
        assert_eq!(segs[1].end_vcol - segs[1].start_vcol, 4);

        // Empty line yields 1 segment
        let empty = wrap_line("", 3, 10, 4);
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].logical_line, 3);
    }

    #[test]
    fn wrapped_xy_round_trip_and_scroll_visibility() {
        let mut buf = TextBuffer::from_str("あいうえお\nabcdef");
        let mut view = EditorView {
            soft_wrap: true,
            ..Default::default()
        };
        // Viewport width = 4 -> line 0 wraps into 3 segments: "あい"(0..2), "うえ"(2..4), "お"(4..5)
        // line 1 wraps into 2 segments: "abcd"(0..4), "ef"(4..6)
        let pos = Position::new(1, 5); // 'f' -> second segment of line 1, rel_x = 1
        let xy = position_to_wrapped_xy(&buf, 0, 0, pos, 4).unwrap();
        assert_eq!(xy, (1, 4));
        assert_eq!(wrapped_xy_to_position(&buf, 0, 0, xy.0, xy.1, 4), pos);

        buf.set_cursor(pos);
        view.ensure_cursor_visible_wrapped(&buf, 3, 4);
        assert!(position_to_wrapped_xy(&buf, view.scroll_y, view.scroll_wrap_offset, pos, 4).is_some());
    }

    #[test]
    fn whitespace_visualization_preserves_exact_cell_width() {
        let (half_sp, is_ws1) = render_grapheme_display(" ", 0, 4, true);
        assert!(is_ws1);
        assert_eq!(half_sp.width(), 1);

        let (full_sp, is_ws2) = render_grapheme_display("\u{3000}", 0, 4, true);
        assert!(is_ws2);
        assert_eq!(full_sp.width(), "\u{3000}".width());

        let (tab_str, is_ws3) = render_grapheme_display("\t", 1, 4, true);
        assert!(is_ws3);
        assert_eq!(tab_str.width(), 3);
    }

    #[test]
    fn incremental_search_next_prev_and_case_toggle() {
        let mut buf = TextBuffer::from_str("Hello hello\n日本語テスト\nHELLO");
        let mut search = SearchState::default();
        search.open(false, Some("hello".to_string()), &buf);
        assert_eq!(search.matches.len(), 3);
        assert_eq!(search.current_match, Some(0));

        search.next_match(&mut buf);
        assert_eq!(search.current_match, Some(1));
        assert_eq!(buf.selected_text().as_deref(), Some("hello"));

        search.next_match(&mut buf);
        assert_eq!(search.current_match, Some(2));
        assert_eq!(buf.selected_text().as_deref(), Some("HELLO"));

        // Wrap around
        search.next_match(&mut buf);
        assert_eq!(search.current_match, Some(0));

        search.prev_match(&mut buf);
        assert_eq!(search.current_match, Some(2));

        // Case-sensitive mode matches only exact lowercase "hello"
        search.case_sensitive = true;
        search.update_matches(&buf, Position::new(0, 0));
        assert_eq!(search.matches.len(), 1);
        assert_eq!(search.matches[0].start, Position::new(0, 6));

        // Japanese search
        search.query = "テスト".to_string();
        search.update_matches(&buf, Position::new(0, 0));
        assert_eq!(search.matches.len(), 1);
        assert_eq!(search.matches[0].start, Position::new(1, 3));
        assert_eq!(search.matches[0].end, Position::new(1, 6));
    }

    #[test]
    fn replace_single_and_replace_all_with_single_undo() {
        let mut buf = TextBuffer::from_str("foo bar foo baz foo");
        let mut search = SearchState::default();
        search.open(true, Some("foo".to_string()), &buf);
        search.replacement = "qux".to_string();

        // Single replace replaces first match and advances to next
        search.replace_current(&mut buf);
        assert_eq!(buf.line_str(0), "qux bar foo baz foo");
        assert_eq!(search.matches.len(), 2);

        // Replacement containing the query string does not cause an infinite loop
        search.replacement = "foobar".to_string();
        let (count, _) = search.replace_all(&mut buf);
        assert_eq!(count, 2);
        assert_eq!(buf.line_str(0), "qux bar foobar baz foobar");

        // Single undo reverts entire replace_all
        buf.undo();
        assert_eq!(buf.line_str(0), "qux bar foo baz foo");
    }

    #[test]
    fn toggle_comment_single_line_round_trip() {
        let mut buf = TextBuffer::from_str("    let x = 1;");
        let mut view = EditorView::default();
        buf.set_cursor(Position::new(0, 8)); // on 'x'

        view.toggle_comment(&mut buf, CommentStyle::Line("//"));
        assert_eq!(buf.line_str(0), "    // let x = 1;");
        assert_eq!(buf.cursor(), Position::new(0, 11));

        view.toggle_comment(&mut buf, CommentStyle::Line("//"));
        assert_eq!(buf.line_str(0), "    let x = 1;");
        assert_eq!(buf.cursor(), Position::new(0, 8));
    }

    #[test]
    fn toggle_comment_multiline_min_indent_skips_blank_and_single_undo() {
        let mut buf = TextBuffer::from_str("    fn a() {\n\n        let x = 1;\n    }");
        let mut view = EditorView::default();
        buf.set_selection(Selection {
            anchor: Position::new(0, 4),
            head: Position::new(3, 5),
        });

        view.toggle_comment(&mut buf, CommentStyle::Line("//"));
        assert_eq!(
            buf.to_string_with_line_ending(),
            "    // fn a() {\n\n    //     let x = 1;\n    // }"
        );
        assert_eq!(
            buf.selection(),
            Selection {
                anchor: Position::new(0, 7),
                head: Position::new(3, 8),
            }
        );

        // Single undo reverts all commented lines
        buf.undo();
        assert_eq!(
            buf.to_string_with_line_ending(),
            "    fn a() {\n\n        let x = 1;\n    }"
        );

        // Redo then uncomment all lines in one toggle
        buf.redo();
        buf.set_selection(Selection {
            anchor: Position::new(0, 7),
            head: Position::new(3, 8),
        });
        view.toggle_comment(&mut buf, CommentStyle::Line("//"));
        assert_eq!(
            buf.to_string_with_line_ending(),
            "    fn a() {\n\n        let x = 1;\n    }"
        );
    }

    #[test]
    fn toggle_comment_mixed_lines_comments_all() {
        let mut buf = TextBuffer::from_str("# already\nnot yet");
        let mut view = EditorView::default();
        buf.set_selection(Selection {
            anchor: Position::new(0, 0),
            head: Position::new(1, 7),
        });

        view.toggle_comment(&mut buf, CommentStyle::Line("#"));
        assert_eq!(buf.to_string_with_line_ending(), "# # already\n# not yet");
    }

    #[test]
    fn toggle_comment_uncomments_without_trailing_space() {
        let mut buf = TextBuffer::from_str("#foo\n# bar");
        let mut view = EditorView::default();
        buf.set_selection(Selection {
            anchor: Position::new(0, 0),
            head: Position::new(1, 5),
        });

        view.toggle_comment(&mut buf, CommentStyle::Line("#"));
        assert_eq!(buf.to_string_with_line_ending(), "foo\nbar");
    }

    #[test]
    fn toggle_comment_block_html_and_css_single_and_multiline() {
        let mut html = TextBuffer::from_str("  <p>hi</p>");
        let mut view = EditorView::default();
        html.set_selection(Selection {
            anchor: Position::new(0, 2),
            head: Position::new(0, 11),
        });

        view.toggle_comment(&mut html, CommentStyle::Block("<!--", "-->"));
        assert_eq!(html.line_str(0), "  <!-- <p>hi</p> -->");
        assert_eq!(
            html.selection(),
            Selection {
                anchor: Position::new(0, 7),
                head: Position::new(0, 16),
            }
        );

        view.toggle_comment(&mut html, CommentStyle::Block("<!--", "-->"));
        assert_eq!(html.line_str(0), "  <p>hi</p>");
        assert_eq!(
            html.selection(),
            Selection {
                anchor: Position::new(0, 2),
                head: Position::new(0, 11),
            }
        );

        let mut css = TextBuffer::from_str("color: red;\nmargin: 0;");
        css.set_selection(Selection {
            anchor: Position::new(0, 0),
            head: Position::new(1, 10),
        });
        view.toggle_comment(&mut css, CommentStyle::Block("/*", "*/"));
        assert_eq!(
            css.to_string_with_line_ending(),
            "/* color: red; */\n/* margin: 0; */"
        );
        view.toggle_comment(&mut css, CommentStyle::Block("/*", "*/"));
        assert_eq!(css.to_string_with_line_ending(), "color: red;\nmargin: 0;");

        // Single undo reverts full multi-line block uncomment
        css.undo();
        assert_eq!(
            css.to_string_with_line_ending(),
            "/* color: red; */\n/* margin: 0; */"
        );
    }

    #[test]
    fn toggle_comment_japanese_wide_chars_and_selection() {
        let mut buf = TextBuffer::from_str("  let メッセージ = \"こんにちは\";");
        let mut view = EditorView::default();
        buf.set_selection(Selection {
            anchor: Position::new(0, 6), // 'メ'
            head: Position::new(0, 11),  // end of 'メッセージ'
        });
        assert_eq!(buf.selected_text().as_deref(), Some("メッセージ"));

        view.toggle_comment(&mut buf, CommentStyle::Line("//"));
        assert_eq!(buf.line_str(0), "  // let メッセージ = \"こんにちは\";");
        assert_eq!(buf.selected_text().as_deref(), Some("メッセージ"));

        view.toggle_comment(&mut buf, CommentStyle::Line("//"));
        assert_eq!(buf.line_str(0), "  let メッセージ = \"こんにちは\";");
        assert_eq!(buf.selected_text().as_deref(), Some("メッセージ"));
    }

    #[test]
    fn toggle_comment_blank_lines() {
        let mut buf = TextBuffer::from_str("");
        let mut view = EditorView::default();
        view.toggle_comment(&mut buf, CommentStyle::Line("//"));
        assert_eq!(buf.line_str(0), "// ");
        assert_eq!(buf.cursor(), Position::new(0, 3));

        let mut html = TextBuffer::from_str("");
        view.toggle_comment(&mut html, CommentStyle::Block("<!--", "-->"));
        assert_eq!(html.line_str(0), "<!-- -->");
        assert_eq!(html.cursor(), Position::new(0, 5));
    }
}
