use std::collections::HashSet;

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::buffer::{Position, TextBuffer};
use crate::highlight::LanguageId;

/// Maximum number of candidate rows displayed at once in the completion popup.
pub const COMPLETION_MAX_VISIBLE_ROWS: usize = 8;
/// Maximum number of completion candidates retained after ranking.
pub const COMPLETION_MAX_CANDIDATES: usize = 50;

const MAX_ACTIVE_BUFFER_SCAN_LINES: usize = 20_000;
const MAX_OTHER_BUFFER_SCAN_LINES: usize = 5_000;
const MIN_IDENT_LEN: usize = 2;
const MAX_IDENT_LEN: usize = 64;

/// Category of a completion candidate (structured for future LSP completion kinds).
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum CompletionKind {
    Keyword,
    Identifier,
    Snippet,
}

impl CompletionKind {
    /// Short badge rendered next to the candidate label in the popup.
    pub fn badge(self) -> &'static str {
        match self {
            Self::Keyword => "kw",
            Self::Identifier => "id",
            Self::Snippet => "sn",
        }
    }

    fn empty_prefix_priority(self) -> u8 {
        match self {
            Self::Identifier => 0,
            Self::Keyword => 1,
            Self::Snippet => 2,
        }
    }
}

/// A single completion candidate shown in the popup and inserted upon acceptance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub insert_text: String,
    pub kind: CompletionKind,
    pub detail: String,
}

/// Returns `true` if `c` is considered part of an identifier (ASCII or Unicode word char).
pub fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Extracts the identifier prefix immediately preceding `cursor`, returning its start
/// position and text.
pub fn extract_prefix(buf: &TextBuffer, cursor: Position) -> (Position, String) {
    let line = buf.line_str(cursor.line);
    let chars: Vec<char> = line.chars().collect();
    let end = cursor.col.min(chars.len());
    let mut start = end;
    while start > 0 && is_ident_char(chars[start - 1]) {
        start -= 1;
    }
    let prefix: String = chars[start..end].iter().collect();
    (Position::new(cursor.line, start), prefix)
}

/// Completion popup state, kept decoupled from `App` so future LSP completion items
/// can populate the same structure.
pub struct CompletionState {
    pub active: bool,
    pub manual: bool,
    pub prefix: String,
    pub start_pos: Position,
    pub items: Vec<CompletionItem>,
    pub selected: usize,
    pub scroll_y: usize,
    matcher: Matcher,
}

impl Default for CompletionState {
    fn default() -> Self {
        Self::new()
    }
}

impl CompletionState {
    pub fn new() -> Self {
        Self {
            active: false,
            manual: false,
            prefix: String::new(),
            start_pos: Position::default(),
            items: Vec::new(),
            selected: 0,
            scroll_y: 0,
            matcher: Matcher::new(Config::DEFAULT),
        }
    }

    /// Dismisses the completion popup and clears its candidates.
    pub fn close(&mut self) {
        self.active = false;
        self.manual = false;
        self.prefix.clear();
        self.start_pos = Position::default();
        self.items.clear();
        self.selected = 0;
        self.scroll_y = 0;
    }

    /// Collects, filters, and ranks completion candidates for the active cursor position.
    pub fn refresh(
        &mut self,
        active_buf: &TextBuffer,
        other_buffers: &[&TextBuffer],
        language: LanguageId,
        manual: bool,
    ) {
        if !active_buf.selection().is_empty() {
            self.close();
            return;
        }

        let cursor = active_buf.cursor();
        let (start_pos, prefix) = extract_prefix(active_buf, cursor);
        if !manual && prefix.is_empty() {
            self.close();
            return;
        }

        let mut seen = HashSet::new();
        let mut raw_candidates = Vec::new();

        // 1. Identifiers from the active buffer.
        collect_identifiers_from_buffer(
            active_buf,
            MAX_ACTIVE_BUFFER_SCAN_LINES,
            Some((cursor.line, start_pos.col, cursor.col)),
            "buffer",
            &mut seen,
            &mut raw_candidates,
        );

        // 2. Identifiers from other open tabs.
        for other in other_buffers {
            collect_identifiers_from_buffer(
                other,
                MAX_OTHER_BUFFER_SCAN_LINES,
                None,
                "tab",
                &mut seen,
                &mut raw_candidates,
            );
        }

        // 3. Language keywords.
        let lang_detail = language.display_name();
        for &kw in language_keywords(language) {
            if seen.insert(kw.to_string()) {
                raw_candidates.push(CompletionItem {
                    label: kw.to_string(),
                    insert_text: kw.to_string(),
                    kind: CompletionKind::Keyword,
                    detail: lang_detail.to_string(),
                });
            }
        }

        let mut items = if prefix.is_empty() {
            raw_candidates.sort_by(|a, b| {
                a.kind
                    .empty_prefix_priority()
                    .cmp(&b.kind.empty_prefix_priority())
                    .then_with(|| a.label.cmp(&b.label))
            });
            raw_candidates
        } else {
            let prefix_lower = prefix.to_lowercase();
            let pattern = Pattern::parse(&prefix, CaseMatching::Ignore, Normalization::Smart);
            let mut buf = Vec::new();
            let mut scored = Vec::new();

            for item in raw_candidates {
                if item.label == prefix {
                    continue;
                }
                let haystack = Utf32Str::new(&item.label, &mut buf);
                if let Some(score) = pattern.score(haystack, &mut self.matcher) {
                    let exact_prefix = item.label.starts_with(&prefix);
                    let ci_prefix = item.label.to_lowercase().starts_with(&prefix_lower);
                    scored.push((exact_prefix, ci_prefix, score, item));
                }
            }

            scored.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| b.2.cmp(&a.2))
                    .then_with(|| a.3.label.chars().count().cmp(&b.3.label.chars().count()))
                    .then_with(|| a.3.label.cmp(&b.3.label))
            });

            scored.into_iter().map(|(_, _, _, item)| item).collect()
        };

        items.truncate(COMPLETION_MAX_CANDIDATES);

        if items.is_empty() {
            self.close();
            return;
        }

        self.active = true;
        self.manual = manual;
        self.prefix = prefix;
        self.start_pos = start_pos;
        self.items = items;
        self.selected = 0;
        self.scroll_y = 0;
    }

    pub fn move_up(&mut self, max_rows: usize) {
        if self.items.is_empty() {
            return;
        }
        if self.selected == 0 {
            self.selected = self.items.len() - 1;
        } else {
            self.selected -= 1;
        }
        self.ensure_visible(max_rows);
    }

    pub fn move_down(&mut self, max_rows: usize) {
        if self.items.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.items.len();
        self.ensure_visible(max_rows);
    }

    pub fn page_up(&mut self, max_rows: usize) {
        if self.items.is_empty() {
            return;
        }
        let step = max_rows.max(1);
        self.selected = self.selected.saturating_sub(step);
        self.ensure_visible(max_rows);
    }

    pub fn page_down(&mut self, max_rows: usize) {
        if self.items.is_empty() {
            return;
        }
        let step = max_rows.max(1);
        self.selected = (self.selected + step).min(self.items.len() - 1);
        self.ensure_visible(max_rows);
    }

    pub fn ensure_visible(&mut self, max_rows: usize) {
        if max_rows == 0 || self.items.is_empty() {
            self.scroll_y = 0;
            return;
        }
        if self.selected < self.scroll_y {
            self.scroll_y = self.selected;
        } else if self.selected >= self.scroll_y + max_rows {
            self.scroll_y = self.selected + 1 - max_rows;
        }
    }

    pub fn selected_item(&self) -> Option<&CompletionItem> {
        self.items.get(self.selected)
    }
}

fn collect_identifiers_from_buffer(
    buf: &TextBuffer,
    max_lines: usize,
    skip_token: Option<(usize, usize, usize)>,
    detail: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<CompletionItem>,
) {
    let line_count = buf.len_lines().min(max_lines);
    for line_idx in 0..line_count {
        let line = buf.line_str(line_idx);
        let mut chars = line.chars().enumerate().peekable();
        while let Some((start_col, ch)) = chars.next() {
            if !is_ident_char(ch) {
                continue;
            }
            let mut token = String::new();
            token.push(ch);
            let mut end_col = start_col + 1;
            while let Some(&(col, next_ch)) = chars.peek() {
                if is_ident_char(next_ch) {
                    token.push(next_ch);
                    end_col = col + 1;
                    chars.next();
                } else {
                    break;
                }
            }

            if let Some((skip_line, skip_start, skip_end)) = skip_token
                && line_idx == skip_line
                && start_col == skip_start
                && end_col == skip_end
            {
                continue;
            }

            let len = token.chars().count();
            if !(MIN_IDENT_LEN..=MAX_IDENT_LEN).contains(&len) {
                continue;
            }
            if seen.insert(token.clone()) {
                out.push(CompletionItem {
                    label: token.clone(),
                    insert_text: token,
                    kind: CompletionKind::Identifier,
                    detail: detail.to_string(),
                });
            }
        }
    }
}

/// Returns built-in keywords for the given language.
pub fn language_keywords(language: LanguageId) -> &'static [&'static str] {
    match language {
        LanguageId::Rust => &[
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
            "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
            "move", "mut", "pub", "ref", "return", "Self", "self", "static", "struct", "super",
            "trait", "true", "type", "unsafe", "use", "where", "while", "Option", "Some", "None",
            "Result", "Ok", "Err", "String", "Vec", "println", "format",
        ],
        LanguageId::Python => &[
            "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
            "continue", "def", "del", "elif", "else", "except", "finally", "for", "from",
            "global", "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass",
            "raise", "return", "try", "while", "with", "yield", "self", "print", "len", "range",
        ],
        LanguageId::JavaScript => &[
            "async", "await", "break", "case", "catch", "class", "const", "continue", "default",
            "delete", "do", "else", "export", "extends", "false", "finally", "for", "function",
            "if", "import", "in", "instanceof", "let", "new", "null", "return", "static", "super",
            "switch", "this", "throw", "true", "try", "typeof", "undefined", "var", "void",
            "while", "yield", "console",
        ],
        LanguageId::TypeScript | LanguageId::Tsx => &[
            "abstract", "any", "as", "async", "await", "boolean", "break", "case", "catch",
            "class", "const", "continue", "declare", "default", "delete", "do", "else", "enum",
            "export", "extends", "false", "finally", "for", "function", "if", "implements",
            "import", "in", "instanceof", "interface", "keyof", "let", "namespace", "never", "new",
            "null", "number", "object", "private", "protected", "public", "readonly", "return",
            "static", "string", "super", "switch", "this", "throw", "true", "try", "type",
            "typeof", "undefined", "unknown", "var", "void", "while", "yield", "console",
        ],
        LanguageId::Toml => &["true", "false"],
        LanguageId::Json => &["true", "false", "null"],
        LanguageId::Markdown => &["TODO", "FIXME", "NOTE", "TIP", "IMPORTANT", "WARNING"],
        LanguageId::PlainText => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_prefix_handles_ascii_and_japanese() {
        let mut buf = TextBuffer::from_str("let hello_world = こんに");
        buf.set_cursor(Position::new(0, 15));
        let (start, prefix) = extract_prefix(&buf, buf.cursor());
        assert_eq!(start, Position::new(0, 4));
        assert_eq!(prefix, "hello_world");

        let end_col = buf.line_len_chars(0);
        buf.set_cursor(Position::new(0, end_col));
        let (start_jp, prefix_jp) = extract_prefix(&buf, buf.cursor());
        assert_eq!(start_jp, Position::new(0, 18));
        assert_eq!(prefix_jp, "こんに");
    }

    #[test]
    fn refresh_collects_buffer_tabs_and_keywords_and_skips_current_token() {
        let mut active = TextBuffer::from_str("let alpha_one = 1;\nlet al");
        active.set_cursor(Position::new(1, 6));
        let other = TextBuffer::from_str("fn alpha_two() {}\nfn beta() {}");

        let mut state = CompletionState::new();
        state.refresh(&active, &[&other], LanguageId::Rust, false);

        assert!(state.active);
        let labels: Vec<&str> = state.items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"alpha_one"));
        assert!(labels.contains(&"alpha_two"));
        assert!(!labels.contains(&"al"));

        let tab_item = state.items.iter().find(|i| i.label == "alpha_two").unwrap();
        assert_eq!(tab_item.kind, CompletionKind::Identifier);
        assert_eq!(tab_item.detail, "tab");

        // Keyword completion on Rust buffer
        let mut kw_buf = TextBuffer::from_str("mat");
        kw_buf.set_cursor(Position::new(0, 3));
        state.refresh(&kw_buf, &[], LanguageId::Rust, false);
        assert!(state.active);
        assert_eq!(state.items[0].label, "match");
        assert_eq!(state.items[0].kind, CompletionKind::Keyword);
    }

    #[test]
    fn refresh_ranks_exact_prefix_then_ci_prefix_then_fuzzy() {
        let mut buf = TextBuffer::from_str("foo_bar\nFooBar\nmy_foo_baz\nfo");
        buf.set_cursor(Position::new(3, 2));

        let mut state = CompletionState::new();
        state.refresh(&buf, &[], LanguageId::PlainText, false);

        let labels: Vec<&str> = state.items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, vec!["foo_bar", "FooBar", "my_foo_baz"]);
    }

    #[test]
    fn refresh_manual_with_empty_prefix_sorts_identifiers_before_keywords() {
        let mut buf = TextBuffer::from_str("zebra_var\n");
        buf.set_cursor(Position::new(1, 0));

        let mut state = CompletionState::new();
        state.refresh(&buf, &[], LanguageId::Rust, true);
        assert!(state.active);
        assert_eq!(state.items[0].label, "zebra_var");
        assert_eq!(state.items[0].kind, CompletionKind::Identifier);
        assert!(state.items.iter().any(|i| i.kind == CompletionKind::Keyword));
    }

    #[test]
    fn refresh_closes_when_selection_is_non_empty_or_auto_with_empty_prefix() {
        let mut buf = TextBuffer::from_str("hello world");
        buf.set_cursor(Position::new(0, 11));
        let mut state = CompletionState::new();

        // Auto with empty prefix (after space)
        buf.insert_char_grouped(' ');
        state.refresh(&buf, &[], LanguageId::PlainText, false);
        assert!(!state.active);

        // Non-empty selection
        buf.set_selection(crate::buffer::Selection {
            anchor: Position::new(0, 0),
            head: Position::new(0, 5),
        });
        state.refresh(&buf, &[], LanguageId::Rust, true);
        assert!(!state.active);
    }

    #[test]
    fn navigation_wraps_and_scrolls_properly() {
        let mut state = CompletionState::new();
        state.active = true;
        state.items = (0..12)
            .map(|i| CompletionItem {
                label: format!("item_{i:02}"),
                insert_text: format!("item_{i:02}"),
                kind: CompletionKind::Identifier,
                detail: "buffer".to_string(),
            })
            .collect();

        state.move_up(4);
        assert_eq!(state.selected, 11);
        assert_eq!(state.scroll_y, 8);

        state.move_down(4);
        assert_eq!(state.selected, 0);
        assert_eq!(state.scroll_y, 0);

        state.page_down(4);
        assert_eq!(state.selected, 4);
        assert_eq!(state.scroll_y, 1);

        state.page_up(4);
        assert_eq!(state.selected, 0);
        assert_eq!(state.scroll_y, 0);
    }
}
