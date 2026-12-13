use unicode_width::UnicodeWidthStr;

use crate::buffer::{BufferEdit, Position, Selection, TextBuffer};
use crate::config::MarkdownFormatConfig;

/// Alignment parsed from a Markdown table delimiter row (`:---`, `:---:`, `---:`, `---`).
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ColumnAlign {
    Default,
    Left,
    Center,
    Right,
}

/// Summary of edits applied by Markdown formatting.
#[derive(Debug, Default, Clone)]
pub struct FormatReport {
    pub edits: Vec<BufferEdit>,
    pub tables_formatted: usize,
    pub lines_normalized: usize,
}

/// Returns `true` if `line` belongs to a valid Markdown pipe table (with header + delimiter row)
/// outside fenced code blocks.
pub fn is_line_in_table(buf: &TextBuffer, line: usize) -> bool {
    let lines = collect_lines(buf);
    if line >= lines.len() {
        return false;
    }
    let in_fence = compute_fenced_lines(&lines);
    find_tables(&lines, &in_fence)
        .into_iter()
        .any(|(start, end)| line >= start && line <= end)
}

/// Formats the Markdown buffer according to `cfg` and returns chronological `BufferEdit`s.
pub fn format_markdown_buffer(buf: &mut TextBuffer, cfg: &MarkdownFormatConfig) -> FormatReport {
    let lines = collect_lines(buf);
    let in_fence = compute_fenced_lines(&lines);
    let tables = find_tables(&lines, &in_fence);
    let cursor_line = buf.cursor().line;

    let mut new_lines = lines.clone();
    let mut table_line_mask = vec![false; lines.len()];
    let mut tables_formatted = 0usize;

    for &(start, end) in &tables {
        for flag in &mut table_line_mask[start..=end] {
            *flag = true;
        }
        if !cfg.format_tables {
            continue;
        }
        if !cfg.format_all_tables && !(cursor_line >= start && cursor_line <= end) {
            continue;
        }
        let formatted = format_table_lines(&lines[start..=end], cfg.align_table_cells);
        if formatted != lines[start..=end] {
            for (offset, row) in formatted.into_iter().enumerate() {
                new_lines[start + offset] = row;
            }
            tables_formatted += 1;
        }
    }

    let mut lines_normalized = 0usize;
    if cfg.normalize_headings_lists_and_ws {
        for idx in 0..lines.len() {
            if in_fence[idx] || table_line_mask[idx] {
                continue;
            }
            let normalized = normalize_non_table_line(&new_lines[idx], idx);
            if normalized != new_lines[idx] {
                new_lines[idx] = normalized;
                lines_normalized += 1;
            }
        }
    }

    let edits = apply_line_replacements(buf, &lines, &new_lines);
    FormatReport {
        edits,
        tables_formatted,
        lines_normalized,
    }
}

/// Formats only the Markdown table containing `target_line` (e.g., on `Enter`).
pub fn format_table_at_line(
    buf: &mut TextBuffer,
    target_line: usize,
    cfg: &MarkdownFormatConfig,
) -> FormatReport {
    if !cfg.format_tables {
        return FormatReport::default();
    }
    let lines = collect_lines(buf);
    if target_line >= lines.len() {
        return FormatReport::default();
    }
    let in_fence = compute_fenced_lines(&lines);
    let Some((start, end)) = find_tables(&lines, &in_fence)
        .into_iter()
        .find(|&(s, e)| target_line >= s && target_line <= e)
    else {
        return FormatReport::default();
    };

    let formatted = format_table_lines(&lines[start..=end], cfg.align_table_cells);
    if formatted == lines[start..=end] {
        return FormatReport::default();
    }

    let mut new_lines = lines.clone();
    for (offset, row) in formatted.into_iter().enumerate() {
        new_lines[start + offset] = row;
    }

    let edits = apply_line_replacements(buf, &lines, &new_lines);
    FormatReport {
        edits,
        tables_formatted: 1,
        lines_normalized: 0,
    }
}

fn collect_lines(buf: &TextBuffer) -> Vec<String> {
    (0..buf.len_lines()).map(|i| buf.line_str(i)).collect()
}

fn apply_line_replacements(
    buf: &mut TextBuffer,
    old_lines: &[String],
    new_lines: &[String],
) -> Vec<BufferEdit> {
    let mut changed_ranges: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < old_lines.len() {
        if old_lines[i] != new_lines[i] {
            let start = i;
            while i + 1 < old_lines.len() && old_lines[i + 1] != new_lines[i + 1] {
                i += 1;
            }
            changed_ranges.push((start, i));
        }
        i += 1;
    }

    if changed_ranges.is_empty() {
        return Vec::new();
    }

    let saved_cursor = buf.cursor();
    let mut all_edits = Vec::new();
    buf.break_undo_group();

    for (idx, (start, end)) in changed_ranges.into_iter().rev().enumerate() {
        let end_col = buf.line_len_chars(end);
        let replacement = new_lines[start..=end].join("\n");
        let edits = buf.replace_range_compound(
            Position::new(start, 0),
            Position::new(end, end_col),
            &replacement,
            Some(Selection::collapsed(saved_cursor)),
            idx > 0,
        );
        all_edits.extend(edits);
    }

    all_edits
}

/// Computes which lines lie inside (or delimit) fenced code blocks (```` ``` ```` or `~~~`).
fn compute_fenced_lines(lines: &[String]) -> Vec<bool> {
    let mut in_fence = vec![false; lines.len()];
    let mut active_fence: Option<(char, usize)> = None;

    for (idx, line) in lines.iter().enumerate() {
        let trimmed_start = trim_up_to_3_spaces(line);
        if let Some((fence_ch, open_len)) = active_fence {
            in_fence[idx] = true;
            if is_closing_fence(trimmed_start, fence_ch, open_len) {
                active_fence = None;
            }
        } else if let Some((fence_ch, open_len)) = parse_opening_fence(trimmed_start) {
            in_fence[idx] = true;
            active_fence = Some((fence_ch, open_len));
        }
    }

    in_fence
}

fn trim_up_to_3_spaces(s: &str) -> &str {
    let mut count = 0;
    let mut byte_idx = 0;
    for (idx, ch) in s.char_indices() {
        if ch == ' ' && count < 3 {
            count += 1;
            byte_idx = idx + 1;
        } else {
            break;
        }
    }
    &s[byte_idx..]
}

fn parse_opening_fence(s: &str) -> Option<(char, usize)> {
    let first = s.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = s.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    let rest = &s[count * first.len_utf8()..];
    if first == '`' && rest.contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_closing_fence(s: &str, fence_ch: char, open_len: usize) -> bool {
    let count = s.chars().take_while(|&c| c == fence_ch).count();
    if count < open_len {
        return false;
    }
    s[count * fence_ch.len_utf8()..].trim().is_empty()
}

/// Finds `(start_line, end_line)` inclusive spans for all pipe tables outside fenced code blocks.
fn find_tables(lines: &[String], in_fence: &[bool]) -> Vec<(usize, usize)> {
    let mut tables = Vec::new();
    let mut i = 0;
    while i + 1 < lines.len() {
        if !in_fence[i]
            && !in_fence[i + 1]
            && !lines[i].trim().is_empty()
            && has_unescaped_pipe(&lines[i])
            && parse_delimiter_row(&lines[i + 1]).is_some()
        {
            let mut end = i + 1;
            while end + 1 < lines.len()
                && !in_fence[end + 1]
                && !lines[end + 1].trim().is_empty()
                && has_unescaped_pipe(&lines[end + 1])
            {
                end += 1;
            }
            tables.push((i, end));
            i = end + 1;
        } else {
            i += 1;
        }
    }
    tables
}

/// Returns `true` if `line` contains at least one unescaped `|` outside backtick code spans.
fn has_unescaped_pipe(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_code_ticks: usize = 0;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if b == b'\\' && in_code_ticks == 0 {
            escaped = true;
            i += 1;
            continue;
        }
        if b == b'`' {
            let mut run = 0;
            while i + run < bytes.len() && bytes[i + run] == b'`' {
                run += 1;
            }
            if in_code_ticks == 0 {
                in_code_ticks = run;
            } else if in_code_ticks == run {
                in_code_ticks = 0;
            }
            i += run;
            continue;
        }
        if b == b'|' && in_code_ticks == 0 {
            return true;
        }
        i += 1;
    }
    false
}

/// Splits a Markdown pipe table row into trimmed cells, preserving `\|` and inline code spans.
fn split_table_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let mut segments = Vec::new();
    let mut cur_start = 0;
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    let mut in_code_ticks: usize = 0;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if b == b'\\' && in_code_ticks == 0 {
            escaped = true;
            i += 1;
            continue;
        }
        if b == b'`' {
            let mut run = 0;
            while i + run < bytes.len() && bytes[i + run] == b'`' {
                run += 1;
            }
            if in_code_ticks == 0 {
                in_code_ticks = run;
            } else if in_code_ticks == run {
                in_code_ticks = 0;
            }
            i += run;
            continue;
        }
        if b == b'|' && in_code_ticks == 0 {
            segments.push(&trimmed[cur_start..i]);
            cur_start = i + 1;
        }
        i += 1;
    }
    segments.push(&trimmed[cur_start..]);

    let start_idx = usize::from(segments.first().is_some_and(|s| s.is_empty()));
    let end_idx = if segments.len() > start_idx && segments.last().is_some_and(|s| s.is_empty()) {
        segments.len() - 1
    } else {
        segments.len()
    };

    segments[start_idx..end_idx]
        .iter()
        .map(|s| s.trim().to_string())
        .collect()
}

fn parse_delimiter_row(line: &str) -> Option<Vec<ColumnAlign>> {
    if !has_unescaped_pipe(line) {
        return None;
    }
    let cells = split_table_row(line);
    if cells.is_empty() {
        return None;
    }

    let mut aligns = Vec::with_capacity(cells.len());
    for cell in cells {
        if cell.is_empty() {
            return None;
        }
        let left = cell.starts_with(':');
        let right = cell.ends_with(':');
        let inner = &cell[usize::from(left)..cell.len() - usize::from(right)];
        if inner.is_empty() || !inner.bytes().all(|b| b == b'-') {
            return None;
        }
        let align = match (left, right) {
            (true, true) => ColumnAlign::Center,
            (true, false) => ColumnAlign::Left,
            (false, true) => ColumnAlign::Right,
            (false, false) => ColumnAlign::Default,
        };
        aligns.push(align);
    }

    Some(aligns)
}

fn format_table_lines(table_lines: &[String], align_cells: bool) -> Vec<String> {
    if table_lines.len() < 2 {
        return table_lines.to_vec();
    }

    let first = &table_lines[0];
    let indent_len = first.len() - first.trim_start().len();
    let indent = &first[..indent_len];

    let mut aligns = parse_delimiter_row(&table_lines[1]).unwrap_or_default();
    let parsed_rows: Vec<Vec<String>> = table_lines
        .iter()
        .enumerate()
        .map(|(idx, line)| {
            if idx == 1 {
                Vec::new()
            } else {
                split_table_row(line)
            }
        })
        .collect();

    let num_cols = parsed_rows
        .iter()
        .map(Vec::len)
        .max()
        .unwrap_or(0)
        .max(aligns.len());
    if num_cols == 0 {
        return table_lines.to_vec();
    }
    aligns.resize(num_cols, ColumnAlign::Default);

    let mut col_widths: Vec<usize> = aligns
        .iter()
        .map(|a| match a {
            ColumnAlign::Default => 3,
            ColumnAlign::Left | ColumnAlign::Right => 4,
            ColumnAlign::Center => 5,
        })
        .collect();

    for (row_idx, cells) in parsed_rows.iter().enumerate() {
        if row_idx == 1 {
            continue;
        }
        for (col_idx, cell) in cells.iter().enumerate() {
            let w = UnicodeWidthStr::width(cell.as_str());
            if w > col_widths[col_idx] {
                col_widths[col_idx] = w;
            }
        }
    }

    let mut out = Vec::with_capacity(table_lines.len());
    for (row_idx, cells) in parsed_rows.iter().enumerate() {
        if row_idx == 1 {
            let delim_cells: Vec<String> = (0..num_cols)
                .map(|c| {
                    let w = col_widths[c];
                    match aligns[c] {
                        ColumnAlign::Default => "-".repeat(w),
                        ColumnAlign::Left => format!(":{}", "-".repeat(w - 1)),
                        ColumnAlign::Right => format!("{}:", "-".repeat(w - 1)),
                        ColumnAlign::Center => format!(":{}:", "-".repeat(w - 2)),
                    }
                })
                .collect();
            out.push(format!("{indent}| {} |", delim_cells.join(" | ")));
        } else {
            let formatted_cells: Vec<String> = (0..num_cols)
                .map(|c| {
                    let text = cells.get(c).map(String::as_str).unwrap_or("");
                    let w = UnicodeWidthStr::width(text);
                    let pad = col_widths[c].saturating_sub(w);
                    if !align_cells {
                        return format!("{text}{}", " ".repeat(pad));
                    }
                    match aligns[c] {
                        ColumnAlign::Default | ColumnAlign::Left => {
                            format!("{text}{}", " ".repeat(pad))
                        }
                        ColumnAlign::Right => format!("{}{text}", " ".repeat(pad)),
                        ColumnAlign::Center => {
                            let left_pad = pad / 2;
                            let right_pad = pad - left_pad;
                            format!("{}{text}{}", " ".repeat(left_pad), " ".repeat(right_pad))
                        }
                    }
                })
                .collect();
            out.push(format!("{indent}| {} |", formatted_cells.join(" | ")));
        }
    }
    out
}

/// Normalizes ATX headings (`#Title` -> `# Title`), list markers (`-item` -> `- item`,
/// `1.item` -> `1. item`), and strips trailing spaces/tabs.
fn normalize_non_table_line(line: &str, line_idx: usize) -> String {
    let trimmed = line.trim_end_matches([' ', '\t']);
    if line_idx == 0 && trimmed.starts_with("#!") {
        return trimmed.to_string();
    }

    if let Some(normalized) = try_normalize_heading(trimmed) {
        return normalized;
    }
    if let Some(normalized) = try_normalize_list(trimmed) {
        return normalized;
    }
    trimmed.to_string()
}

fn try_normalize_heading(line: &str) -> Option<String> {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let after_spaces = &line[leading_spaces..];
    let hashes = after_spaces.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &after_spaces[hashes..];
    let first_rest = rest.chars().next()?;
    if first_rest == '#' {
        return None;
    }

    let content = rest.trim_start_matches([' ', '\t']);
    if content.is_empty() {
        return Some(format!("{}{}", &line[..leading_spaces], &after_spaces[..hashes]));
    }
    Some(format!(
        "{}{} {content}",
        &line[..leading_spaces],
        &after_spaces[..hashes]
    ))
}

fn try_normalize_list(line: &str) -> Option<String> {
    let leading_ws_len = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let indent = &line[..leading_ws_len];
    let rest = &line[leading_ws_len..];

    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    if matches!(first, '-' | '+' | '*') {
        let after_marker = &rest[1..];
        let next = after_marker.chars().next()?;
        if next == ' ' || next == '\t' {
            let content = after_marker.trim_start_matches([' ', '\t']);
            if content.is_empty() {
                return None;
            }
            return Some(format!("{indent}{first} {content}"));
        }
        if first == '-' && next != '-' && !next.is_ascii_digit() {
            return Some(format!("{indent}- {after_marker}"));
        }
        return None;
    }

    // Ordered list: 1+ ASCII digits followed by '.'
    let digit_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_len > 0 && rest.as_bytes().get(digit_len) == Some(&b'.') {
        let after_dot = &rest[digit_len + 1..];
        let next = after_dot.chars().next()?;
        if next == ' ' || next == '\t' {
            let content = after_dot.trim_start_matches([' ', '\t']);
            if content.is_empty() {
                return None;
            }
            return Some(format!("{indent}{} {content}", &rest[..=digit_len]));
        }
        if next != '.' && !next.is_ascii_digit() {
            return Some(format!("{indent}{} {after_dot}", &rest[..=digit_len]));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_pipes_aligned(table_text: &str) {
        let pipe_cols: Vec<Vec<usize>> = table_text
            .lines()
            .map(|line| {
                let mut cols = Vec::new();
                let mut vcol = 0;
                for ch in line.chars() {
                    if ch == '|' {
                        cols.push(vcol);
                    }
                    let mut buf = [0u8; 4];
                    vcol += UnicodeWidthStr::width(ch.encode_utf8(&mut buf) as &str);
                }
                cols
            })
            .collect();
        assert!(!pipe_cols.is_empty());
        for cols in &pipe_cols[1..] {
            assert_eq!(cols, &pipe_cols[0], "pipes misaligned:\n{table_text}");
        }
    }

    #[test]
    fn formats_japanese_and_ascii_table_with_exact_visual_alignment() {
        let input = "\
| 名前 | 値 | メモ |
| :--- | :---: | ---: |
| りんご | 100 | 赤い果物 |
| A | 2000 | ok |
";
        let mut buf = TextBuffer::from_str(input);
        let cfg = MarkdownFormatConfig::default();
        let report = format_markdown_buffer(&mut buf, &cfg);

        assert_eq!(report.tables_formatted, 1);
        let out = buf.to_string_with_line_ending();
        let expected = "\
| 名前   |  値   |     メモ |
| :----- | :---: | -------: |
| りんご |  100  | 赤い果物 |
| A      | 2000  |       ok |
";
        assert_eq!(out, expected);
        assert_pipes_aligned(out.trim_end());
    }

    #[test]
    fn aligns_cells_left_when_align_table_cells_is_disabled() {
        let input = "\
| 名前 | 値 |
| :---: | ---: |
| A | 1 |
";
        let mut buf = TextBuffer::from_str(input);
        let cfg = MarkdownFormatConfig {
            align_table_cells: false,
            ..Default::default()
        };
        format_markdown_buffer(&mut buf, &cfg);

        let expected = "\
| 名前  | 値   |
| :---: | ---: |
| A     | 1    |
";
        assert_eq!(buf.to_string_with_line_ending(), expected);
    }

    #[test]
    fn preserves_escaped_pipes_inline_code_and_indentation() {
        let input = "  | 式 | 説明 |\n  | --- | --- |\n  | `a | b` | escaped \\| pipe |\n";
        let mut buf = TextBuffer::from_str(input);
        format_markdown_buffer(&mut buf, &MarkdownFormatConfig::default());

        let expected = "  | 式      | 説明            |\n  | ------- | --------------- |\n  | `a | b` | escaped \\| pipe |\n";
        assert_eq!(buf.to_string_with_line_ending(), expected);
    }

    #[test]
    fn formats_only_cursor_table_when_format_all_tables_is_false() {
        let input = "\
| a | b |
| - | - |
| 1234 | 5 |

| c | d |
| - | - |
| 6789 | 0 |
";
        let mut buf = TextBuffer::from_str(input);
        buf.set_cursor(Position::new(5, 2)); // inside second table
        let cfg = MarkdownFormatConfig {
            format_all_tables: false,
            normalize_headings_lists_and_ws: false,
            ..Default::default()
        };
        let report = format_markdown_buffer(&mut buf, &cfg);

        assert_eq!(report.tables_formatted, 1);
        let out = buf.to_string_with_line_ending();
        assert!(out.starts_with("| a | b |\n| - | - |\n| 1234 | 5 |"));
        assert!(out.contains("| c    | d   |\n| ---- | --- |\n| 6789 | 0   |"));
    }

    #[test]
    fn ignores_fenced_code_blocks_and_normalizes_headings_lists_and_trailing_ws() {
        let input = "\
#見出し   
##   サブ見出し\t
-項目1
-   項目2
1.番号付き
*斜体* と --flag と 1.5 はそのまま

```markdown
#コード内見出し   
| a | b |
| - | - |
```
";
        let mut buf = TextBuffer::from_str(input);
        let report = format_markdown_buffer(&mut buf, &MarkdownFormatConfig::default());

        assert_eq!(report.tables_formatted, 0);
        assert_eq!(report.lines_normalized, 5);
        let expected = "\
# 見出し
## サブ見出し
- 項目1
- 項目2
1. 番号付き
*斜体* と --flag と 1.5 はそのまま

```markdown
#コード内見出し   
| a | b |
| - | - |
```
";
        assert_eq!(buf.to_string_with_line_ending(), expected);
    }

    #[test]
    fn single_undo_reverts_entire_format_operation() {
        let input = "#タイトル  \n\n| a | b |\n| - | - |\n| 123 | 4 |\n";
        let mut buf = TextBuffer::from_str(input);
        format_markdown_buffer(&mut buf, &MarkdownFormatConfig::default());
        assert_ne!(buf.to_string_with_line_ending(), input);

        buf.undo();
        assert_eq!(buf.to_string_with_line_ending(), input);
    }
}
