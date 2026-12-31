use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

use ratatui::style::{Color, Modifier, Style};
use ropey::Rope;
use tree_sitter::{
    InputEdit, Language, Node, Parser, Point, Query, QueryCursor, StreamingIterator, TextProvider,
    Tree,
};

use crate::buffer::BufferEdit;

/// Supported syntax highlighting languages for Phase 1.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum LanguageId {
    Rust,
    Toml,
    Json,
    Markdown,
    Python,
    JavaScript,
    TypeScript,
    Tsx,
    PlainText,
}

impl LanguageId {
    pub fn from_path(path: &Path) -> Self {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return Self::PlainText;
        };
        match ext.to_ascii_lowercase().as_str() {
            "rs" => Self::Rust,
            "toml" => Self::Toml,
            "json" => Self::Json,
            "md" | "markdown" => Self::Markdown,
            "py" | "pyw" => Self::Python,
            "js" | "mjs" | "cjs" | "jsx" => Self::JavaScript,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            _ => Self::PlainText,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::Toml => "TOML",
            Self::Json => "JSON",
            Self::Markdown => "Markdown",
            Self::Python => "Python",
            Self::JavaScript => "JavaScript",
            Self::TypeScript => "TypeScript",
            Self::Tsx => "TSX",
            Self::PlainText => "Plain Text",
        }
    }

    fn tree_sitter_config(self) -> Option<(Language, String)> {
        match self {
            Self::Rust => Some((
                tree_sitter_rust::LANGUAGE.into(),
                tree_sitter_rust::HIGHLIGHTS_QUERY.to_string(),
            )),
            Self::Toml => Some((
                tree_sitter_toml_ng::LANGUAGE.into(),
                tree_sitter_toml_ng::HIGHLIGHTS_QUERY.to_string(),
            )),
            Self::Json => Some((
                tree_sitter_json::LANGUAGE.into(),
                tree_sitter_json::HIGHLIGHTS_QUERY.to_string(),
            )),
            Self::Markdown => Some((
                tree_sitter_md::LANGUAGE.into(),
                format!(
                    "{}\n{}",
                    tree_sitter_md::HIGHLIGHT_QUERY_BLOCK,
                    MARKDOWN_EXTRA_BLOCK_QUERY
                ),
            )),
            Self::Python => Some((
                tree_sitter_python::LANGUAGE.into(),
                tree_sitter_python::HIGHLIGHTS_QUERY.to_string(),
            )),
            Self::JavaScript => Some((
                tree_sitter_javascript::LANGUAGE.into(),
                tree_sitter_javascript::HIGHLIGHT_QUERY.to_string(),
            )),
            Self::TypeScript => Some((
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
                format!(
                    "{}\n{}",
                    tree_sitter_javascript::HIGHLIGHT_QUERY,
                    tree_sitter_typescript::HIGHLIGHTS_QUERY
                ),
            )),
            Self::Tsx => Some((
                tree_sitter_typescript::LANGUAGE_TSX.into(),
                format!(
                    "{}\n{}",
                    tree_sitter_javascript::HIGHLIGHT_QUERY,
                    tree_sitter_typescript::HIGHLIGHTS_QUERY
                ),
            )),
            Self::PlainText => None,
        }
    }
}

/// Language-appropriate comment syntax used for toggling comments (`Ctrl+/`).
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum CommentStyle {
    /// Line comment prefix (e.g. `"//"`, `"#"`, `"--"`).
    Line(&'static str),
    /// Block comment delimiters (e.g. `("<!--", "-->")`, `("/*", "*/")`).
    Block(&'static str, &'static str),
}

impl CommentStyle {
    /// Resolves the comment syntax for a given `LanguageId` and optional file path.
    pub fn for_language_and_path(lang: LanguageId, path: Option<&Path>) -> Self {
        match lang {
            LanguageId::Rust
            | LanguageId::JavaScript
            | LanguageId::TypeScript
            | LanguageId::Tsx
            | LanguageId::Json => Self::Line("//"),
            LanguageId::Python | LanguageId::Toml => Self::Line("#"),
            LanguageId::Markdown => Self::Block("<!--", "-->"),
            LanguageId::PlainText => {
                if let Some(p) = path {
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        match name.to_ascii_lowercase().as_str() {
                            "dockerfile" | "makefile" | ".gitignore" | ".gitattributes"
                            | ".editorconfig" | ".env" => return Self::Line("#"),
                            _ => {}
                        }
                    }
                    if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                        match ext.to_ascii_lowercase().as_str() {
                            "c" | "h" | "cpp" | "hpp" | "cc" | "cxx" | "go" | "java" | "kt"
                            | "kts" | "swift" | "cs" | "dart" | "zig" | "scala" | "php"
                            | "jsonc" | "scss" | "less" => return Self::Line("//"),
                            "sh" | "bash" | "zsh" | "fish" | "yaml" | "yml" | "rb" | "pl" | "r"
                            | "ini" | "cfg" | "conf" | "env" | "ps1" | "tf" => {
                                return Self::Line("#");
                            }
                            "sql" | "lua" | "hs" | "elm" => return Self::Line("--"),
                            "html" | "htm" | "xml" | "svg" | "vue" | "svelte" => {
                                return Self::Block("<!--", "-->");
                            }
                            "css" => return Self::Block("/*", "*/"),
                            "asm" | "s" | "lisp" | "clj" | "el" => return Self::Line(";"),
                            "tex" | "latex" | "erl" => return Self::Line("%"),
                            _ => {}
                        }
                    }
                }
                Self::Line("#")
            }
        }
    }
}

struct RopeTextProvider<'a>(&'a Rope);

impl<'a> TextProvider<&'a [u8]> for RopeTextProvider<'a> {
    type I = std::iter::Map<ropey::iter::Chunks<'a>, fn(&'a str) -> &'a [u8]>;

    fn text(&mut self, node: Node) -> Self::I {
        let len = self.0.len_bytes();
        let range = node.byte_range();
        let start = range.start.min(len);
        let end = range.end.min(len);
        self.0
            .byte_slice(start..end)
            .chunks()
            .map(str::as_bytes as fn(&'a str) -> &'a [u8])
    }
}

/// Extra Markdown block-level captures for tables, task lists, and block quotes.
const MARKDOWN_EXTRA_BLOCK_QUERY: &str = r#"
(pipe_table_header) @markup.table.header
(pipe_table_delimiter_row) @markup.table.delimiter
(pipe_table_header "|" @punctuation.delimiter)
(pipe_table_row "|" @punctuation.delimiter)
(pipe_table_delimiter_row "|" @punctuation.delimiter)
(task_list_marker_checked) @markup.task.done
(task_list_marker_unchecked) @markup.task.todo
(block_quote (paragraph) @markup.quote)
"#;

/// Incremental tree-sitter syntax highlighter bound to a document's `Rope`.
pub struct Highlighter {
    language: LanguageId,
    parser: Option<Parser>,
    tree: Option<Tree>,
    query: Option<Query>,
    capture_styles: Vec<Style>,
    inline_parser: Option<Parser>,
    inline_trees: Vec<(Range<usize>, Tree)>,
    inline_query: Option<Query>,
    inline_capture_styles: Vec<Style>,
}

impl std::fmt::Debug for Highlighter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Highlighter")
            .field("language", &self.language)
            .field("has_tree", &self.tree.is_some())
            .finish()
    }
}

impl Default for Highlighter {
    fn default() -> Self {
        Self::new(LanguageId::PlainText)
    }
}

impl Highlighter {
    pub fn new(language: LanguageId) -> Self {
        let Some((ts_lang, query_src)) = language.tree_sitter_config() else {
            return Self {
                language,
                parser: None,
                tree: None,
                query: None,
                capture_styles: Vec::new(),
                inline_parser: None,
                inline_trees: Vec::new(),
                inline_query: None,
                inline_capture_styles: Vec::new(),
            };
        };

        let mut parser = Parser::new();
        if parser.set_language(&ts_lang).is_err() {
            return Self {
                language: LanguageId::PlainText,
                parser: None,
                tree: None,
                query: None,
                capture_styles: Vec::new(),
                inline_parser: None,
                inline_trees: Vec::new(),
                inline_query: None,
                inline_capture_styles: Vec::new(),
            };
        }

        // Compile highlight query; for TypeScript/TSX, fall back to TS-only query if
        // combined JS+TS query has an incompatible pattern.
        let query = Query::new(&ts_lang, &query_src).ok().or_else(|| {
            if matches!(language, LanguageId::TypeScript | LanguageId::Tsx) {
                Query::new(&ts_lang, tree_sitter_typescript::HIGHLIGHTS_QUERY).ok()
            } else {
                None
            }
        });

        let capture_styles = query
            .as_ref()
            .map(|q| {
                q.capture_names()
                    .iter()
                    .map(|name| style_for_capture(name))
                    .collect()
            })
            .unwrap_or_default();

        let (inline_parser, inline_query, inline_capture_styles) =
            if language == LanguageId::Markdown {
                let inline_lang: Language = tree_sitter_md::INLINE_LANGUAGE.into();
                let mut ip = Parser::new();
                if ip.set_language(&inline_lang).is_ok() {
                    let iq = Query::new(&inline_lang, tree_sitter_md::HIGHLIGHT_QUERY_INLINE).ok();
                    let is = iq
                        .as_ref()
                        .map(|q| {
                            q.capture_names()
                                .iter()
                                .map(|name| style_for_capture(name))
                                .collect()
                        })
                        .unwrap_or_default();
                    (Some(ip), iq, is)
                } else {
                    (None, None, Vec::new())
                }
            } else {
                (None, None, Vec::new())
            };

        Self {
            language,
            parser: Some(parser),
            tree: None,
            query,
            capture_styles,
            inline_parser,
            inline_trees: Vec::new(),
            inline_query,
            inline_capture_styles,
        }
    }

    pub fn from_path(path: &Path, rope: &Rope) -> Self {
        let mut h = Self::new(LanguageId::from_path(path));
        h.parse_full(rope);
        h
    }

    pub fn language(&self) -> LanguageId {
        self.language
    }

    /// Reconfigures language if the file path changed (e.g. Save As) and re-parses.
    pub fn set_language_from_path(&mut self, path: &Path, rope: &Rope) {
        let next = LanguageId::from_path(path);
        if next != self.language {
            *self = Self::from_path(path, rope);
        }
    }

    /// Parses the entire rope from scratch.
    pub fn parse_full(&mut self, rope: &Rope) {
        let Some(parser) = self.parser.as_mut() else {
            return;
        };
        self.tree = parse_rope(parser, rope, None);
        self.reparse_inline(rope);
    }

    /// Incrementally updates the syntax tree using `BufferEdit`s and re-parses.
    pub fn apply_edits(&mut self, edits: &[BufferEdit], rope: &Rope) {
        if edits.is_empty() {
            return;
        }
        let Some(parser) = self.parser.as_mut() else {
            return;
        };
        if let Some(tree) = self.tree.as_mut() {
            for e in edits {
                tree.edit(&InputEdit {
                    start_byte: e.start_byte,
                    old_end_byte: e.old_end_byte,
                    new_end_byte: e.new_end_byte,
                    start_position: Point {
                        row: e.start_point.row,
                        column: e.start_point.col_byte,
                    },
                    old_end_position: Point {
                        row: e.old_end_point.row,
                        column: e.old_end_point.col_byte,
                    },
                    new_end_position: Point {
                        row: e.new_end_point.row,
                        column: e.new_end_point.col_byte,
                    },
                });
            }
            self.tree = parse_rope(parser, rope, Some(tree));
        } else {
            self.tree = parse_rope(parser, rope, None);
        }
        self.reparse_inline(rope);
    }

    /// Parses Markdown `inline` and `pipe_table_cell` nodes individually using `INLINE_LANGUAGE`.
    fn reparse_inline(&mut self, rope: &Rope) {
        self.inline_trees.clear();
        let (Some(inline_parser), Some(tree)) = (self.inline_parser.as_mut(), self.tree.as_ref())
        else {
            return;
        };

        let mut stack = vec![tree.root_node()];
        let mut nodes = Vec::new();
        while let Some(node) = stack.pop() {
            match node.kind() {
                "inline" | "pipe_table_cell" => {
                    if node.start_byte() < node.end_byte() {
                        nodes.push(node);
                    }
                }
                _ => {
                    let mut cursor = node.walk();
                    for child in node.children(&mut cursor) {
                        stack.push(child);
                    }
                }
            }
        }
        nodes.sort_by_key(|n| n.start_byte());

        for node in nodes {
            let ranges = inline_ranges_without_continuations(node);
            if ranges.is_empty() || inline_parser.set_included_ranges(&ranges).is_err() {
                continue;
            }
            if let Some(inline_tree) = parse_rope(inline_parser, rope, None) {
                self.inline_trees.push((node.byte_range(), inline_tree));
            }
        }
    }

    /// Queries highlight spans `(char_range_in_line, Style)` for visible lines
    /// `[start_line, end_line)`.
    pub fn highlight_lines(
        &self,
        rope: &Rope,
        start_line: usize,
        end_line: usize,
    ) -> HashMap<usize, Vec<(Range<usize>, Style)>> {
        let mut result: HashMap<usize, Vec<(Range<usize>, Style)>> = HashMap::new();
        let (Some(tree), Some(query)) = (&self.tree, &self.query) else {
            return result;
        };

        let total_lines = rope.len_lines();
        if start_line >= end_line || start_line >= total_lines {
            return result;
        }
        let clamped_end = end_line.min(total_lines);
        let start_byte = rope.line_to_byte(start_line);
        let end_byte = if clamped_end < total_lines {
            rope.line_to_byte(clamped_end)
        } else {
            rope.len_bytes()
        };

        collect_query_spans(
            tree,
            query,
            &self.capture_styles,
            rope,
            start_line,
            clamped_end,
            start_byte,
            end_byte,
            &mut result,
        );

        if let Some(inline_query) = &self.inline_query {
            for (byte_range, inline_tree) in &self.inline_trees {
                if byte_range.start < end_byte && byte_range.end > start_byte {
                    collect_query_spans(
                        inline_tree,
                        inline_query,
                        &self.inline_capture_styles,
                        rope,
                        start_line,
                        clamped_end,
                        start_byte,
                        end_byte,
                        &mut result,
                    );
                }
            }
        }

        result
    }
}

fn inline_ranges_without_continuations(node: Node<'_>) -> Vec<tree_sitter::Range> {
    let mut ranges = Vec::new();
    let mut pos_byte = node.start_byte();
    let mut pos_point = node.start_position();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "block_continuation" {
            let cs = child.start_byte();
            let ce = child.end_byte();
            if cs > pos_byte && cs <= node.end_byte() {
                ranges.push(tree_sitter::Range {
                    start_byte: pos_byte,
                    end_byte: cs,
                    start_point: pos_point,
                    end_point: child.start_position(),
                });
            }
            if ce > pos_byte && ce <= node.end_byte() {
                pos_byte = ce;
                pos_point = child.end_position();
            }
        }
    }
    if pos_byte < node.end_byte() {
        ranges.push(tree_sitter::Range {
            start_byte: pos_byte,
            end_byte: node.end_byte(),
            start_point: pos_point,
            end_point: node.end_position(),
        });
    }
    ranges
}

#[allow(clippy::too_many_arguments)]
fn collect_query_spans(
    tree: &Tree,
    query: &Query,
    capture_styles: &[Style],
    rope: &Rope,
    start_line: usize,
    clamped_end: usize,
    start_byte: usize,
    end_byte: usize,
    result: &mut HashMap<usize, Vec<(Range<usize>, Style)>>,
) {
    let mut cursor = QueryCursor::new();
    cursor.set_byte_range(start_byte..end_byte);
    let mut captures = cursor.captures(query, tree.root_node(), RopeTextProvider(rope));

    while let Some((m, capture_idx)) = captures.next() {
        let capture = m.captures()[*capture_idx];
        let style = capture_styles
            .get(capture.index as usize)
            .copied()
            .unwrap_or_default();
        if style == Style::default() {
            continue;
        }

        let node = capture.node;
        let sp = node.start_position();
        let ep = node.end_position();
        let first_row = sp.row.max(start_line);
        let last_row = ep.row.min(clamped_end.saturating_sub(1));

        for row in first_row..=last_row {
            let line_slice = rope.line(row);
            let line_str = line_slice.to_string();
            let trimmed = line_str.trim_end_matches(['\r', '\n']);

            let sb = if row == sp.row { sp.column } else { 0 };
            let eb = if row == ep.row {
                ep.column
            } else {
                trimmed.len()
            };

            let sb_clamped = clamp_to_char_boundary(trimmed, sb);
            let eb_clamped = clamp_to_char_boundary(trimmed, eb);
            if sb_clamped >= eb_clamped {
                continue;
            }

            let start_col = trimmed[..sb_clamped].chars().count();
            let end_col = start_col + trimmed[sb_clamped..eb_clamped].chars().count();
            if start_col < end_col {
                result.entry(row).or_default().push((start_col..end_col, style));
            }
        }
    }
}

fn parse_rope(parser: &mut Parser, rope: &Rope, old_tree: Option<&Tree>) -> Option<Tree> {
    let total_bytes = rope.len_bytes();
    let mut cb = |byte_idx: usize, _point: Point| -> &[u8] {
        if byte_idx >= total_bytes {
            &[]
        } else {
            let (chunk, chunk_byte, _, _) = rope.chunk_at_byte(byte_idx);
            &chunk.as_bytes()[byte_idx - chunk_byte..]
        }
    };
    parser.parse_with_options(&mut cb, old_tree, None)
}

fn clamp_to_char_boundary(s: &str, mut byte_idx: usize) -> usize {
    byte_idx = byte_idx.min(s.len());
    while byte_idx > 0 && !s.is_char_boundary(byte_idx) {
        byte_idx -= 1;
    }
    byte_idx
}

/// Maps tree-sitter capture names to readable terminal colors.
pub fn style_for_capture(name: &str) -> Style {
    if name.starts_with("comment") {
        Style::default()
            .fg(Color::Rgb(110, 120, 140))
            .add_modifier(Modifier::ITALIC)
    } else if name.starts_with("string") {
        Style::default().fg(Color::Rgb(152, 195, 121))
    } else if name.starts_with("keyword") {
        Style::default().fg(Color::Rgb(198, 120, 221))
    } else if name.starts_with("function.macro") || name.starts_with("macro") {
        Style::default().fg(Color::Rgb(86, 182, 194))
    } else if name.starts_with("function") {
        Style::default().fg(Color::Rgb(97, 175, 239))
    } else if name.starts_with("type") || name.starts_with("constructor") {
        Style::default().fg(Color::Rgb(229, 192, 123))
    } else if name.starts_with("number")
        || name.starts_with("float")
        || name.starts_with("boolean")
        || name.starts_with("constant")
    {
        Style::default().fg(Color::Rgb(209, 154, 102))
    } else if name.starts_with("attribute") || name.starts_with("label") {
        Style::default().fg(Color::Rgb(229, 192, 123))
    } else if name.starts_with("property") || name.starts_with("field") {
        Style::default().fg(Color::Rgb(224, 108, 117))
    } else if name.starts_with("variable.parameter") {
        Style::default().fg(Color::Rgb(224, 145, 117))
    } else if name.starts_with("variable.builtin") {
        Style::default().fg(Color::Rgb(224, 108, 117))
    } else if name.starts_with("operator") {
        Style::default().fg(Color::Rgb(86, 182, 194))
    } else if name.starts_with("punctuation.special") {
        Style::default()
            .fg(Color::Rgb(110, 120, 140))
            .add_modifier(Modifier::BOLD)
    } else if name.starts_with("punctuation.delimiter") {
        Style::default().fg(Color::Rgb(115, 125, 145))
    } else if name.starts_with("punctuation") {
        Style::default().fg(Color::Rgb(171, 178, 191))
    } else if name.starts_with("markup.heading") || name.starts_with("text.title") {
        Style::default()
            .fg(Color::Rgb(224, 108, 117))
            .add_modifier(Modifier::BOLD)
    } else if name.starts_with("markup.bold") || name.starts_with("text.strong") {
        Style::default()
            .fg(Color::Rgb(229, 192, 123))
            .add_modifier(Modifier::BOLD)
    } else if name.starts_with("markup.italic") || name.starts_with("text.emphasis") {
        Style::default()
            .fg(Color::Rgb(198, 120, 221))
            .add_modifier(Modifier::ITALIC)
    } else if name.starts_with("markup.raw") || name.starts_with("text.literal") {
        Style::default().fg(Color::Rgb(152, 195, 121))
    } else if name.starts_with("markup.link") || name.starts_with("text.uri") {
        Style::default()
            .fg(Color::Rgb(86, 182, 194))
            .add_modifier(Modifier::UNDERLINED)
    } else if name.starts_with("text.reference") {
        Style::default().fg(Color::Rgb(97, 175, 239))
    } else if name.starts_with("markup.table.header") {
        Style::default()
            .fg(Color::Rgb(229, 192, 123))
            .add_modifier(Modifier::BOLD)
    } else if name.starts_with("markup.table.delimiter") {
        Style::default().fg(Color::Rgb(110, 120, 140))
    } else if name.starts_with("markup.task.done") {
        Style::default()
            .fg(Color::Rgb(152, 195, 121))
            .add_modifier(Modifier::BOLD)
    } else if name.starts_with("markup.task.todo") {
        Style::default()
            .fg(Color::Rgb(229, 192, 123))
            .add_modifier(Modifier::BOLD)
    } else if name.starts_with("markup.quote") {
        Style::default()
            .fg(Color::Rgb(150, 160, 180))
            .add_modifier(Modifier::ITALIC)
    } else if name.starts_with("tag") {
        Style::default().fg(Color::Rgb(224, 108, 117))
    } else {
        Style::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::{Position, TextBuffer};

    #[test]
    fn all_supported_languages_compile_parsers_and_queries() {
        let langs = [
            LanguageId::Rust,
            LanguageId::Toml,
            LanguageId::Json,
            LanguageId::Markdown,
            LanguageId::Python,
            LanguageId::JavaScript,
            LanguageId::TypeScript,
            LanguageId::Tsx,
        ];
        for lang in langs {
            let h = Highlighter::new(lang);
            assert!(h.parser.is_some(), "parser missing for {lang:?}");
            assert!(h.query.is_some(), "query failed to compile for {lang:?}");
        }
    }

    #[test]
    fn highlights_rust_json_python_markdown_and_ts() {
        let cases = [
            ("main.rs", "fn main() {\n    let s = \"こんにちは\";\n}"),
            ("config.toml", "[package]\nname = \"demo\""),
            ("data.json", "{\"ok\": true, \"num\": 42}"),
            ("README.md", "# Title\n\n`code`"),
            ("app.py", "def hello(x):\n    return x + 1"),
            ("index.js", "function f(a) { return 'hi'; }"),
            ("index.ts", "const x: number = 10;"),
            ("App.tsx", "export const App = () => <div />;"),
        ];

        for (file, code) in cases {
            let rope = Rope::from_str(code);
            let h = Highlighter::from_path(Path::new(file), &rope);
            let spans = h.highlight_lines(&rope, 0, rope.len_lines());
            assert!(
                !spans.is_empty(),
                "expected highlight spans for {file}, got none"
            );
        }
    }

    #[test]
    fn incremental_edit_matches_full_reparse() {
        let mut buf = TextBuffer::from_str("fn main() {\n    let x = 1;\n}");
        let mut inc = Highlighter::from_path(Path::new("main.rs"), buf.rope());

        buf.set_cursor(Position::new(1, 12));
        let edits = buf.insert_str("\"hello\"");
        inc.apply_edits(&edits, buf.rope());

        let full = Highlighter::from_path(Path::new("main.rs"), buf.rope());
        let inc_spans = inc.highlight_lines(buf.rope(), 0, buf.len_lines());
        let full_spans = full.highlight_lines(buf.rope(), 0, buf.len_lines());

        assert_eq!(inc_spans, full_spans);
    }

    #[test]
    fn markdown_highlights_inline_tables_quotes_and_tasks() {
        let md = "\
# 見出し
**太字** と *斜体* と `code` と [リンク](https://example.com)

> 引用テキスト

- [x] 完了タスク
- [ ] 未完了タスク

| 項目 | 値 |
| :--- | ---: |
| `a` | **100** |
";
        let rope = Rope::from_str(md);
        let h = Highlighter::from_path(Path::new("README.md"), &rope);
        assert!(h.inline_query.is_some());
        assert!(!h.inline_trees.is_empty());

        let spans = h.highlight_lines(&rope, 0, rope.len_lines());
        // Line 1: inline bold, italic, code, link
        let line1 = spans.get(&1).expect("expected inline highlights on line 1");
        assert!(line1.iter().any(|(_, s)| *s == style_for_capture("text.strong")));
        assert!(line1.iter().any(|(_, s)| *s == style_for_capture("text.emphasis")));
        assert!(line1.iter().any(|(_, s)| *s == style_for_capture("text.literal")));
        assert!(line1.iter().any(|(_, s)| *s == style_for_capture("text.uri")));

        // Line 3: block quote
        let line3 = spans.get(&3).expect("expected block quote highlight on line 3");
        assert!(line3.iter().any(|(_, s)| *s == style_for_capture("markup.quote")));

        // Line 5-6: task list markers
        let line5 = spans.get(&5).expect("expected checked task highlight");
        assert!(line5.iter().any(|(_, s)| *s == style_for_capture("markup.task.done")));
        let line6 = spans.get(&6).expect("expected unchecked task highlight");
        assert!(line6.iter().any(|(_, s)| *s == style_for_capture("markup.task.todo")));

        // Line 8-10: table header, delimiter, and inline inside cell
        let line8 = spans.get(&8).expect("expected table header highlight");
        assert!(line8.iter().any(|(_, s)| *s == style_for_capture("markup.table.header")));
        let line9 = spans.get(&9).expect("expected table delimiter highlight");
        assert!(line9.iter().any(|(_, s)| *s == style_for_capture("markup.table.delimiter")));
        let line10 = spans.get(&10).expect("expected table body highlight");
        assert!(line10.iter().any(|(_, s)| *s == style_for_capture("text.literal")));
        assert!(line10.iter().any(|(_, s)| *s == style_for_capture("text.strong")));
    }

    #[test]
    fn markdown_incremental_edit_updates_inline_highlights() {
        let mut buf = TextBuffer::from_str("# Title\n\nhello ");
        let mut inc = Highlighter::from_path(Path::new("doc.md"), buf.rope());

        buf.set_cursor(Position::new(2, 6));
        let edits = buf.insert_str("**world**");
        inc.apply_edits(&edits, buf.rope());

        let full = Highlighter::from_path(Path::new("doc.md"), buf.rope());
        let inc_spans = inc.highlight_lines(buf.rope(), 0, buf.len_lines());
        let full_spans = full.highlight_lines(buf.rope(), 0, buf.len_lines());
        assert_eq!(inc_spans, full_spans);
    }

    #[test]
    fn comment_style_for_known_languages() {
        assert_eq!(
            CommentStyle::for_language_and_path(LanguageId::Rust, None),
            CommentStyle::Line("//")
        );
        assert_eq!(
            CommentStyle::for_language_and_path(LanguageId::JavaScript, None),
            CommentStyle::Line("//")
        );
        assert_eq!(
            CommentStyle::for_language_and_path(LanguageId::TypeScript, None),
            CommentStyle::Line("//")
        );
        assert_eq!(
            CommentStyle::for_language_and_path(LanguageId::Tsx, None),
            CommentStyle::Line("//")
        );
        assert_eq!(
            CommentStyle::for_language_and_path(LanguageId::Json, None),
            CommentStyle::Line("//")
        );
        assert_eq!(
            CommentStyle::for_language_and_path(LanguageId::Python, None),
            CommentStyle::Line("#")
        );
        assert_eq!(
            CommentStyle::for_language_and_path(LanguageId::Toml, None),
            CommentStyle::Line("#")
        );
        assert_eq!(
            CommentStyle::for_language_and_path(LanguageId::Markdown, None),
            CommentStyle::Block("<!--", "-->")
        );
    }

    #[test]
    fn comment_style_for_plaintext_filenames_and_extensions() {
        let cases: &[(&str, CommentStyle)] = &[
            ("Dockerfile", CommentStyle::Line("#")),
            ("Makefile", CommentStyle::Line("#")),
            (".gitignore", CommentStyle::Line("#")),
            (".gitattributes", CommentStyle::Line("#")),
            (".editorconfig", CommentStyle::Line("#")),
            (".env", CommentStyle::Line("#")),
            ("main.c", CommentStyle::Line("//")),
            ("main.CPP", CommentStyle::Line("//")),
            ("main.go", CommentStyle::Line("//")),
            ("App.java", CommentStyle::Line("//")),
            ("script.kt", CommentStyle::Line("//")),
            ("styles.scss", CommentStyle::Line("//")),
            ("run.sh", CommentStyle::Line("#")),
            ("config.yaml", CommentStyle::Line("#")),
            ("config.YML", CommentStyle::Line("#")),
            ("main.tf", CommentStyle::Line("#")),
            ("query.sql", CommentStyle::Line("--")),
            ("init.lua", CommentStyle::Line("--")),
            ("Main.hs", CommentStyle::Line("--")),
            ("index.html", CommentStyle::Block("<!--", "-->")),
            ("icon.svg", CommentStyle::Block("<!--", "-->")),
            ("App.vue", CommentStyle::Block("<!--", "-->")),
            ("App.svelte", CommentStyle::Block("<!--", "-->")),
            ("style.css", CommentStyle::Block("/*", "*/")),
            ("boot.asm", CommentStyle::Line(";")),
            ("init.el", CommentStyle::Line(";")),
            ("paper.tex", CommentStyle::Line("%")),
            ("mod.erl", CommentStyle::Line("%")),
            ("unknown.xyz", CommentStyle::Line("#")),
        ];
        for (file, expected) in cases {
            assert_eq!(
                CommentStyle::for_language_and_path(LanguageId::PlainText, Some(Path::new(file))),
                *expected,
                "unexpected comment style for {file}"
            );
        }
        assert_eq!(
            CommentStyle::for_language_and_path(LanguageId::PlainText, None),
            CommentStyle::Line("#")
        );
    }
}
