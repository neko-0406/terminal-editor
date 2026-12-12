use crate::buffer::{BufferEdit, Position, Selection, TextBuffer};

const MAX_BRACKET_SCAN_LINES: usize = 10_000;

/// Per-pane editor viewport and UX settings, separated from `Document` to support
/// future multi-pane splits.
#[derive(Debug, Clone)]
pub struct EditorView {
    pub scroll_y: usize,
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
}
