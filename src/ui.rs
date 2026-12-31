use std::ops::Range;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::app::{App, DialogButton, Focus, GitPanelAction, GitPanelFocus, GitPanelTab};
use crate::buffer::{Position, grapheme_display_width};
use crate::completion::{COMPLETION_MAX_VISIBLE_ROWS, CompletionKind};
use crate::config::MarkdownFormatConfig;
use crate::editor::{
    SearchField, SearchState, find_matching_bracket, position_to_wrapped_xy,
    render_grapheme_display, slice_chars, wrap_line,
};
use crate::git::GitFileSection;
use crate::palette::PaletteMode;

const BG_TAB_BAR: Color = Color::Rgb(30, 32, 40);
const BG_TAB_ACTIVE: Color = Color::Rgb(50, 56, 72);
const BG_STATUS_BAR: Color = Color::Rgb(32, 82, 132);
const BG_SELECTION: Color = Color::Rgb(48, 76, 120);
const BG_BRACKET_MATCH: Color = Color::Rgb(90, 90, 48);
const BG_SEARCH_MATCH: Color = Color::Rgb(75, 70, 35);
const BG_SEARCH_CURRENT: Color = Color::Rgb(165, 110, 30);
const BG_SEARCH_BAR: Color = Color::Rgb(36, 40, 52);
const BG_SIDEBAR: Color = Color::Rgb(24, 26, 33);
const BG_POPUP: Color = Color::Rgb(32, 36, 46);
const FG_GUTTER: Color = Color::Rgb(115, 122, 140);
const FG_TILDE: Color = Color::Rgb(80, 85, 100);
const FG_DIRTY: Color = Color::Rgb(240, 190, 90);
const FG_WHITESPACE: Color = Color::Rgb(85, 92, 110);

/// Renders the entire application UI and updates `app.layout` for mouse hit-testing.
pub fn render(frame: &mut Frame<'_>, app: &mut App) {
    let area = frame.area();
    app.layout.tab_rects.clear();
    app.layout.new_tab_rect = Rect::default();
    app.layout.terminal_btn_rect = Rect::default();
    app.layout.git_btn_rect = Rect::default();
    app.layout.dialog_buttons.clear();
    app.layout.palette_item_rects.clear();
    app.layout.settings_popup = None;
    app.layout.settings_item_rects.clear();
    app.layout.git_popup = None;
    app.layout.git_list_area = Rect::default();
    app.layout.git_tab_rects.clear();
    app.layout.git_item_rects.clear();
    app.layout.git_commit_input_rect = None;
    app.layout.git_action_buttons.clear();
    app.layout.cursor_screen_pos = None;
    app.layout.completion_popup = None;
    app.layout.completion_item_rects.clear();
    app.layout.file_tree_area = None;
    app.layout.file_tree_inner = Rect::default();

    if area.height < 3 || area.width < 10 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(area);

    app.layout.tab_bar = chunks[0];
    app.layout.status_bar = chunks[2];

    render_tab_bar(frame, app, chunks[0]);

    let body_area = chunks[1];
    let main_area = if app.file_tree.visible && area.width >= 60 {
        let tree_w = 26u16.min(body_area.width / 3);
        let h_split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(tree_w), Constraint::Min(1)])
            .split(body_area);
        app.layout.file_tree_area = Some(h_split[0]);
        render_file_tree(frame, app, h_split[0]);
        h_split[1]
    } else {
        body_area
    };

    let code_area = if app.search.active && main_area.height > 2 {
        let bar_h = if app.search.replace_mode { 2 } else { 1 };
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(bar_h), Constraint::Min(1)])
            .split(main_area);
        render_search_bar(frame, app, split[0]);
        split[1]
    } else {
        main_area
    };

    app.layout.editor_area = code_area;
    render_editor_area(frame, app, code_area);
    render_status_bar(frame, app, chunks[2]);

    match app.focus {
        Focus::ConfirmDialog => render_confirm_dialog(frame, app, area),
        Focus::SaveAsPrompt => render_save_as_prompt(frame, app, area),
        Focus::MarkdownSettings => render_markdown_settings_modal(frame, app, area),
        Focus::GitPanel => render_git_panel(frame, app, area),
        Focus::Palette => render_palette_modal(frame, app, area),
        Focus::Editor if app.completion.active => render_completion_popup(frame, app, area),
        Focus::Editor | Focus::FileTree | Focus::SearchBar => {}
    }
}

fn render_file_tree(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let border_style = if app.focus == Focus::FileTree {
        Style::default().fg(Color::LightBlue)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let block = Block::default()
        .title(" FILES ")
        .borders(Borders::RIGHT)
        .border_style(border_style)
        .style(Style::default().bg(BG_SIDEBAR));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    app.layout.file_tree_inner = inner;

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    app.file_tree.ensure_visible(inner.height as usize);

    let mut lines = Vec::with_capacity(inner.height as usize);
    for row in 0..inner.height as usize {
        let idx = app.file_tree.scroll_y + row;
        if let Some(entry) = app.file_tree.entries.get(idx) {
            let indent = "  ".repeat(entry.depth);
            let icon = if entry.is_dir {
                if entry.expanded { "▼ " } else { "▶ " }
            } else {
                "  "
            };
            let is_sel = idx == app.file_tree.selected;
            let style = if is_sel {
                Style::default()
                    .bg(if app.focus == Focus::FileTree {
                        BG_SELECTION
                    } else {
                        Color::Rgb(42, 46, 58)
                    })
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else if entry.is_dir {
                Style::default().fg(Color::LightBlue)
            } else {
                Style::default().fg(Color::Gray)
            };

            let label = format!("{indent}{icon}{}", entry.name);
            let clipped = clip_to_width(&label, inner.width as usize);
            let pad = (inner.width as usize).saturating_sub(clipped.width());
            lines.push(Line::from(Span::styled(
                format!("{clipped}{}", " ".repeat(pad)),
                style,
            )));
        } else {
            lines.push(Line::from(""));
        }
    }

    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(BG_SIDEBAR)),
        inner,
    );
}

fn render_palette_modal(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    if !app.palette.open {
        return;
    }

    let modal_w = 72u16.min(area.width.saturating_sub(4)).max(24);
    let modal_h = 17u16.min(area.height.saturating_sub(2)).max(6);
    let popup = centered_rect(modal_w, modal_h, area);
    frame.render_widget(Clear, popup);

    let title = match app.palette.mode {
        PaletteMode::Command => " Command Palette (F1 / Ctrl+Shift+P) ",
        PaletteMode::QuickOpen => " Quick Open (Ctrl+P) ",
    };
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::LightBlue))
        .style(Style::default().bg(BG_POPUP).fg(Color::White));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 3 || inner.width < 6 {
        return;
    }

    // Input line
    let prompt_prefix = "> ";
    let input_line = Line::from(vec![
        Span::styled(prompt_prefix, Style::default().fg(Color::LightCyan).bold()),
        Span::styled(app.palette.query.clone(), Style::default().fg(Color::White)),
    ]);
    frame.render_widget(
        Paragraph::new(input_line).style(Style::default().bg(Color::Rgb(44, 50, 66))),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    // Separator
    frame.render_widget(
        Paragraph::new("─".repeat(inner.width as usize)).style(Style::default().fg(Color::DarkGray)),
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
    );

    let list_y = inner.y + 2;
    let max_rows = inner.height.saturating_sub(2) as usize;
    app.palette.ensure_visible(max_rows);

    for row in 0..max_rows {
        let filtered_idx = app.palette.scroll_y + row;
        let row_rect = Rect::new(inner.x, list_y + row as u16, inner.width, 1);
        if let Some(&(item_idx, _)) = app.palette.filtered.get(filtered_idx)
            && let Some(item) = app.palette.all_items.get(item_idx)
        {
            let is_sel = filtered_idx == app.palette.selected;
            let row_style = if is_sel {
                Style::default()
                    .bg(BG_SELECTION)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().bg(BG_POPUP).fg(Color::Gray)
            };
            let detail_w = item.detail.width();
            let avail_label = (inner.width as usize).saturating_sub(detail_w + 3);
            let label = clip_to_width(&item.label, avail_label);
            let pad = (inner.width as usize).saturating_sub(label.width() + detail_w + 2);
            let line = Line::from(vec![
                Span::styled(format!(" {label}{}", " ".repeat(pad)), row_style),
                Span::styled(
                    format!("{} ", item.detail),
                    row_style.fg(if is_sel {
                        Color::LightYellow
                    } else {
                        Color::DarkGray
                    }),
                ),
            ]);
            frame.render_widget(Paragraph::new(line), row_rect);
            app.layout.palette_item_rects.push((row_rect, filtered_idx));
        }
    }

    let before_cursor: String = app
        .palette
        .query
        .chars()
        .take(app.palette.query_cursor)
        .collect();
    let cx = inner.x + (prompt_prefix.width() + before_cursor.width()) as u16;
    if cx < inner.x + inner.width {
        frame.set_cursor_position((cx, inner.y));
    }
}

fn clip_to_width(s: &str, max_w: usize) -> String {
    let mut out = String::new();
    let mut cur_w = 0usize;
    for g in s.graphemes(true) {
        let w = g.width();
        if cur_w + w > max_w {
            break;
        }
        out.push_str(g);
        cur_w += w;
    }
    out
}

fn render_search_bar(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let s = &app.search;
    let count_str = if s.matches.is_empty() {
        if s.query.is_empty() {
            "0/0".to_string()
        } else {
            "No matches".to_string()
        }
    } else {
        let cur = s.current_match.map(|i| i + 1).unwrap_or(0);
        format!("{cur}/{}", s.matches.len())
    };
    let case_badge = if s.case_sensitive { "[Aa:ON]" } else { "[Aa:OFF]" };

    let query_style = if app.focus == Focus::SearchBar && s.active_field == SearchField::Query {
        Style::default().bg(Color::Rgb(54, 62, 82)).fg(Color::White)
    } else {
        Style::default().bg(BG_SEARCH_BAR).fg(Color::Gray)
    };

    let mut lines = Vec::new();
    let find_prefix = " Find: ";
    let find_line = Line::from(vec![
        Span::styled(find_prefix, Style::default().fg(Color::LightCyan).bold()),
        Span::styled(format!("{:<24}", s.query), query_style),
        Span::styled(format!("  {count_str}  "), Style::default().fg(Color::Yellow)),
        Span::styled(case_badge, Style::default().fg(Color::LightGreen)),
        Span::styled(
            "  (Enter/F3:Next  Alt+C:Case  Esc:Close)",
            Style::default().fg(Color::DarkGray),
        ),
    ]);
    lines.push(find_line);

    if s.replace_mode && area.height >= 2 {
        let rep_style = if app.focus == Focus::SearchBar && s.active_field == SearchField::Replace {
            Style::default().bg(Color::Rgb(54, 62, 82)).fg(Color::White)
        } else {
            Style::default().bg(BG_SEARCH_BAR).fg(Color::Gray)
        };
        let rep_prefix = " Repl: ";
        let rep_line = Line::from(vec![
            Span::styled(rep_prefix, Style::default().fg(Color::LightMagenta).bold()),
            Span::styled(format!("{:<24}", s.replacement), rep_style),
            Span::styled(
                "  (Tab:Switch  Alt+R:Replace  Alt+A:All)",
                Style::default().fg(Color::DarkGray),
            ),
        ]);
        lines.push(rep_line);
    }

    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(BG_SEARCH_BAR)),
        area,
    );

    if app.focus == Focus::SearchBar {
        match s.active_field {
            SearchField::Query => {
                let before: String = s.query.chars().take(s.query_cursor).collect();
                let cx = area.x + (" Find: ".width() + before.width()) as u16;
                if cx < area.x + area.width {
                    frame.set_cursor_position((cx, area.y));
                }
            }
            SearchField::Replace if s.replace_mode && area.height >= 2 => {
                let before: String = s.replacement.chars().take(s.replace_cursor).collect();
                let cx = area.x + (" Repl: ".width() + before.width()) as u16;
                if cx < area.x + area.width {
                    frame.set_cursor_position((cx, area.y + 1));
                }
            }
            _ => {}
        }
    }
}

fn render_tab_bar(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let mut spans = Vec::new();
    let mut x_cursor = area.x;
    let max_x = area.x + area.width;

    for (idx, tab) in app.tabs.iter().enumerate() {
        let is_active = idx == app.active_tab;
        let dirty_mark = if tab.doc.buffer.is_dirty() { " ●" } else { "" };
        let title = tab.doc.title();
        let prefix = format!(" {title}{dirty_mark} ");
        let close_btn = "× ";
        let full_w = (prefix.width() + close_btn.width()) as u16;

        if x_cursor + full_w > max_x.saturating_sub(4) && idx > 0 {
            break;
        }

        let base_style = if is_active {
            Style::default()
                .bg(BG_TAB_ACTIVE)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().bg(BG_TAB_BAR).fg(Color::Gray)
        };

        let close_style = if is_active {
            base_style.fg(Color::LightRed)
        } else {
            base_style.fg(Color::DarkGray)
        };

        let tab_rect = Rect::new(x_cursor, area.y, full_w, 1);
        let close_x = x_cursor + prefix.width() as u16;
        let close_rect = Rect::new(close_x, area.y, close_btn.width() as u16, 1);
        app.layout.tab_rects.push((tab_rect, close_rect));

        if tab.doc.buffer.is_dirty() {
            let name_part = format!(" {title} ");
            spans.push(Span::styled(name_part, base_style));
            spans.push(Span::styled("● ", base_style.fg(FG_DIRTY)));
        } else {
            spans.push(Span::styled(prefix, base_style));
        }
        spans.push(Span::styled(close_btn, close_style));
        spans.push(Span::styled("│", Style::default().bg(BG_TAB_BAR).fg(Color::DarkGray)));

        x_cursor = x_cursor.saturating_add(full_w + 1);
    }

    let plus = " [+] ";
    let plus_w = plus.width() as u16;
    if x_cursor + plus_w <= max_x {
        app.layout.new_tab_rect = Rect::new(x_cursor, area.y, plus_w, 1);
        spans.push(Span::styled(
            plus,
            Style::default().bg(BG_TAB_BAR).fg(Color::LightGreen),
        ));
        x_cursor = x_cursor.saturating_add(plus_w);
    } else {
        app.layout.new_tab_rect = Rect::default();
    }

    let term_lbl = " [Term] ";
    let term_w = term_lbl.width() as u16;
    if app.layout.new_tab_rect.width > 0 && x_cursor.saturating_add(term_w) <= max_x {
        app.layout.terminal_btn_rect = Rect::new(x_cursor, area.y, term_w, 1);
        spans.push(Span::styled(
            term_lbl,
            Style::default().bg(BG_TAB_BAR).fg(Color::LightCyan),
        ));
        x_cursor = x_cursor.saturating_add(term_w);
    } else {
        app.layout.terminal_btn_rect = Rect::default();
    }

    let git_lbl = " [Git] ";
    let git_w = git_lbl.width() as u16;
    if app.layout.terminal_btn_rect.width > 0 && x_cursor.saturating_add(git_w) <= max_x {
        app.layout.git_btn_rect = Rect::new(x_cursor, area.y, git_w, 1);
        spans.push(Span::styled(
            git_lbl,
            Style::default().bg(BG_TAB_BAR).fg(Color::LightYellow),
        ));
    } else {
        app.layout.git_btn_rect = Rect::default();
    }

    let line = Line::from(spans);
    let widget = Paragraph::new(line).style(Style::default().bg(BG_TAB_BAR));
    frame.render_widget(widget, area);
}

fn render_editor_area(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let tab = &app.tabs[app.active_tab];
    let buf = &tab.doc.buffer;
    let total_lines = buf.len_lines();
    let digits = total_lines.max(1).to_string().len().max(2);
    // Format: " {:>digits$} │ " -> 1 + digits + 3
    let gutter_width = (digits + 4) as u16;
    let gutter_width = gutter_width.min(area.width.saturating_sub(1));
    let text_width = area.width.saturating_sub(gutter_width);

    app.layout.gutter_width = gutter_width;
    app.layout.text_area = Rect::new(area.x + gutter_width, area.y, text_width, area.height);

    let sel_range = (!buf.selection().is_empty()).then(|| buf.selection().range());
    let bracket_pair = find_matching_bracket(buf, buf.cursor());
    let cursor = buf.cursor();
    let show_ws = tab.view.show_whitespace;
    let search = &app.search;
    let visible_end_line = (tab.view.scroll_y + area.height as usize).min(total_lines);
    let syntax_map =
        tab.doc
            .highlighter
            .highlight_lines(buf.rope(), tab.view.scroll_y, visible_end_line);

    let mut lines_out = Vec::with_capacity(area.height as usize);
    if tab.view.soft_wrap && text_width > 0 {
        let mut line_idx = tab.view.scroll_y;
        let mut seg_skip = tab.view.scroll_wrap_offset;

        while lines_out.len() < area.height as usize && line_idx < total_lines {
            let line_text = buf.line_str(line_idx);
            let segs = wrap_line(&line_text, line_idx, text_width as usize, buf.tab_width());
            for seg in segs.into_iter().skip(seg_skip) {
                if lines_out.len() >= area.height as usize {
                    break;
                }
                let gutter_str = if !seg.is_continuation {
                    format!(" {:>digits$} ", line_idx + 1)
                } else {
                    " ".repeat(digits + 2)
                };
                let line_num_style = if line_idx == cursor.line {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(FG_GUTTER)
                };
                let mut spans = vec![
                    Span::styled(gutter_str, line_num_style),
                    Span::styled("│ ", Style::default().fg(Color::DarkGray)),
                ];
                let seg_slice = slice_chars(&line_text, seg.start_char, seg.end_char);
                let line_syntax = syntax_map.get(&line_idx).map(Vec::as_slice).unwrap_or(&[]);
                let content_spans = build_segment_spans(
                    seg_slice,
                    line_idx,
                    seg.start_char,
                    0,
                    text_width as usize,
                    buf.tab_width(),
                    show_ws,
                    sel_range,
                    bracket_pair,
                    search,
                    line_syntax,
                );
                spans.extend(content_spans);
                lines_out.push(Line::from(spans));
            }
            seg_skip = 0;
            line_idx += 1;
        }

        while lines_out.len() < area.height as usize {
            let blank_num = " ".repeat(digits + 2);
            lines_out.push(Line::from(vec![
                Span::styled(blank_num, Style::default().fg(FG_GUTTER)),
                Span::styled("│ ", Style::default().fg(Color::DarkGray)),
                Span::styled("~", Style::default().fg(FG_TILDE)),
            ]));
        }

        frame.render_widget(Paragraph::new(lines_out), area);

        if app.focus == Focus::Editor
            && let Some((rx, ry)) = position_to_wrapped_xy(
                buf,
                tab.view.scroll_y,
                tab.view.scroll_wrap_offset,
                cursor,
                text_width as usize,
            )
            && ry < area.height as usize
            && rx < text_width as usize
        {
            let cx = app.layout.text_area.x + rx as u16;
            let cy = app.layout.text_area.y + ry as u16;
            frame.set_cursor_position((cx, cy));
            app.layout.cursor_screen_pos = Some((cx, cy));
        }
        return;
    }

    for row in 0..area.height as usize {
        let line_idx = tab.view.scroll_y + row;
        if line_idx < total_lines {
            let line_num_style = if line_idx == cursor.line {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(FG_GUTTER)
            };
            let gutter_str = format!(" {:>digits$} ", line_idx + 1);
            let mut spans = vec![
                Span::styled(gutter_str, line_num_style),
                Span::styled("│ ", Style::default().fg(Color::DarkGray)),
            ];

            let line_text = buf.line_str(line_idx);
            let line_syntax = syntax_map.get(&line_idx).map(Vec::as_slice).unwrap_or(&[]);
            let content_spans = build_segment_spans(
                &line_text,
                line_idx,
                0,
                tab.view.scroll_x,
                text_width as usize,
                buf.tab_width(),
                show_ws,
                sel_range,
                bracket_pair,
                search,
                line_syntax,
            );
            spans.extend(content_spans);
            lines_out.push(Line::from(spans));
        } else {
            let blank_num = " ".repeat(digits + 2);
            lines_out.push(Line::from(vec![
                Span::styled(blank_num, Style::default().fg(FG_GUTTER)),
                Span::styled("│ ", Style::default().fg(Color::DarkGray)),
                Span::styled("~", Style::default().fg(FG_TILDE)),
            ]));
        }
    }

    frame.render_widget(Paragraph::new(lines_out), area);

    // Position terminal hardware cursor when Editor is focused and cursor is inside viewport.
    if app.focus == Focus::Editor && text_width > 0 {
        let cur_vcol = buf.char_col_to_visual_col(cursor.line, cursor.col);
        if cursor.line >= tab.view.scroll_y
            && cursor.line < tab.view.scroll_y + area.height as usize
            && cur_vcol >= tab.view.scroll_x
            && cur_vcol < tab.view.scroll_x + text_width as usize
        {
            let cx = app.layout.text_area.x + (cur_vcol - tab.view.scroll_x) as u16;
            let cy = app.layout.text_area.y + (cursor.line - tab.view.scroll_y) as u16;
            frame.set_cursor_position((cx, cy));
            app.layout.cursor_screen_pos = Some((cx, cy));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_segment_spans(
    line_text: &str,
    line_idx: usize,
    base_char_col: usize,
    scroll_x: usize,
    viewport_width: usize,
    tab_width: usize,
    show_whitespace: bool,
    sel_range: Option<(Position, Position)>,
    bracket_pair: Option<(Position, Position)>,
    search: &SearchState,
    syntax_spans: &[(Range<usize>, Style)],
) -> Vec<Span<'static>> {
    if viewport_width == 0 {
        return Vec::new();
    }

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cur_run = String::new();
    let mut cur_style: Option<Style> = None;
    let mut vcol = 0usize;
    let mut char_col = base_char_col;
    let view_end = scroll_x + viewport_width;

    let flush = |run: &mut String, style: &mut Option<Style>, out: &mut Vec<Span<'static>>| {
        if !run.is_empty() {
            out.push(Span::styled(
                std::mem::take(run),
                style.unwrap_or_default(),
            ));
        }
    };

    for g in line_text.graphemes(true) {
        let g_chars = g.chars().count();
        let w = grapheme_display_width(g, vcol, tab_width);
        let g_end_vcol = vcol + w;

        if g_end_vcol <= scroll_x {
            vcol = g_end_vcol;
            char_col += g_chars;
            continue;
        }
        if vcol >= view_end {
            break;
        }

        let pos = Position::new(line_idx, char_col);
        let (ws_text, is_ws) = render_grapheme_display(g, vcol, tab_width, show_whitespace);
        let mut style = cell_style(pos, sel_range, bracket_pair, search, syntax_spans);
        if is_ws {
            style = style.fg(FG_WHITESPACE);
        }

        let rendered = if vcol < scroll_x || g_end_vcol > view_end {
            // Partially clipped wide character or tab at left or right viewport edge.
            let vis_start = vcol.max(scroll_x);
            let vis_end = g_end_vcol.min(view_end);
            " ".repeat(vis_end.saturating_sub(vis_start))
        } else {
            ws_text
        };

        if cur_style == Some(style) {
            cur_run.push_str(&rendered);
        } else {
            flush(&mut cur_run, &mut cur_style, &mut spans);
            cur_style = Some(style);
            cur_run = rendered;
        }

        vcol = g_end_vcol;
        char_col += g_chars;
    }

    flush(&mut cur_run, &mut cur_style, &mut spans);

    // If selection extends past EOL onto the next line, highlight 1 trailing cell.
    if vcol >= scroll_x
        && vcol < view_end
        && let Some((s, e)) = sel_range
    {
        let eol_pos = Position::new(line_idx, char_col);
        if s <= eol_pos && eol_pos < e {
            spans.push(Span::styled(" ", Style::default().bg(BG_SELECTION)));
        }
    }

    spans
}

fn cell_style(
    pos: Position,
    sel_range: Option<(Position, Position)>,
    bracket_pair: Option<(Position, Position)>,
    search: &SearchState,
    syntax_spans: &[(Range<usize>, Style)],
) -> Style {
    let mut style = syntax_spans
        .iter()
        .rev()
        .find(|(range, _)| range.contains(&pos.col))
        .map(|(_, s)| *s)
        .unwrap_or_default();
    if search.active && !search.matches.is_empty() {
        for (idx, m) in search.matches.iter().enumerate() {
            if pos >= m.start && pos < m.end {
                let bg = if search.current_match == Some(idx) {
                    BG_SEARCH_CURRENT
                } else {
                    BG_SEARCH_MATCH
                };
                style = style.bg(bg);
                break;
            }
        }
    }
    if let Some((a, b)) = bracket_pair
        && (pos == a || pos == b)
    {
        style = style
            .bg(BG_BRACKET_MATCH)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
    }
    if let Some((start, end)) = sel_range
        && pos >= start
        && pos < end
    {
        style = style.bg(BG_SELECTION);
    }
    style
}

fn render_status_bar(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let tab = app.active();
    let cursor = tab.doc.buffer.cursor();
    let dirty = if tab.doc.buffer.is_dirty() { " *" } else { "" };
    let vcol = tab.doc.buffer.char_col_to_visual_col(cursor.line, cursor.col);

    let mut left = if let Some(badge) = app.git.snapshot.status_badge() {
        format!(
            " {badge} | [{}{}]  Ln {}, Col {}",
            tab.doc.title(),
            dirty,
            cursor.line + 1,
            vcol + 1
        )
    } else {
        format!(
            " [{}{}]  Ln {}, Col {}",
            tab.doc.title(),
            dirty,
            cursor.line + 1,
            vcol + 1
        )
    };
    if let Some(msg) = app.current_status_message() {
        left.push_str("  |  ");
        left.push_str(msg);
    }

    let wrap_lbl = if tab.view.soft_wrap { "ON" } else { "OFF" };
    let ws_lbl = if tab.view.show_whitespace { "ON" } else { "OFF" };
    let right = format!(
        "UTF-8 | {} | {} | Wrap:{} | WS:{} ",
        tab.doc.buffer.line_ending().display_name(),
        tab.doc.language_label(),
        wrap_lbl,
        ws_lbl
    );

    let total_w = area.width as usize;
    let right_w = right.width();
    let left_w = left.width();

    let text = if left_w + right_w <= total_w {
        let padding = total_w - (left_w + right_w);
        format!("{left}{}{right}", " ".repeat(padding))
    } else if total_w > right_w + 10 {
        let avail_left = total_w - right_w - 1;
        let truncated: String = left.chars().take(avail_left).collect();
        let used = truncated.width() + right_w;
        let pad = total_w.saturating_sub(used);
        format!("{truncated}{}{right}", " ".repeat(pad))
    } else {
        left
    };

    let widget = Paragraph::new(text).style(
        Style::default()
            .bg(BG_STATUS_BAR)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );
    frame.render_widget(widget, area);
}

fn render_confirm_dialog(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let Some(dialog) = &app.confirm_dialog else {
        return;
    };

    let popup = centered_rect(54, 7, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(" Unsaved Changes ")
        .borders(Borders::ALL)
        .style(Style::default().bg(Color::Rgb(36, 40, 50)).fg(Color::White));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 3 || inner.width < 10 {
        return;
    }

    let prompt = format!("Save changes to '{}' before closing?", dialog.file_label);
    frame.render_widget(
        Paragraph::new(prompt),
        Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), 2),
    );

    let btn_y = inner.y + inner.height - 1;
    let labels = [
        (" [S]ave ", DialogButton::Save),
        (" [D]on't Save ", DialogButton::Discard),
        (" [C]ancel ", DialogButton::Cancel),
    ];

    let mut bx = inner.x + 1;
    for (idx, (lbl, btn)) in labels.iter().enumerate() {
        let w = lbl.width() as u16;
        if bx + w > inner.x + inner.width {
            break;
        }
        let rect = Rect::new(bx, btn_y, w, 1);
        let style = if idx == dialog.selected {
            Style::default()
                .bg(Color::LightBlue)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().bg(Color::Rgb(55, 60, 74)).fg(Color::White)
        };
        frame.render_widget(Paragraph::new(*lbl).style(style), rect);
        app.layout.dialog_buttons.push((rect, *btn));
        bx += w + 2;
    }
}

fn render_save_as_prompt(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let Some(state) = &app.save_as else {
        return;
    };

    let popup = centered_rect(60, 5, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(" Save As (Enter to confirm, Esc to cancel) ")
        .borders(Borders::ALL)
        .style(Style::default().bg(Color::Rgb(36, 40, 50)).fg(Color::White));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.width > 2 && inner.height >= 1 {
        let prefix = "Path: ";
        let line = format!("{prefix}{}", state.input);
        frame.render_widget(
            Paragraph::new(line),
            Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), 1),
        );
        let before_cursor: String = state.input.chars().take(state.cursor).collect();
        let cx = inner.x + 1 + (prefix.width() + before_cursor.width()) as u16;
        if cx < inner.x + inner.width {
            frame.set_cursor_position((cx, inner.y));
        }
    }
}

pub fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

fn render_markdown_settings_modal(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let popup = centered_rect(
        76,
        (MarkdownFormatConfig::CHECKLIST_COUNT + 5) as u16,
        area,
    );
    app.layout.settings_popup = Some(popup);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(" Markdown Format Settings ")
        .borders(Borders::ALL)
        .style(Style::default().bg(BG_POPUP).fg(Color::White));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 3 || inner.width < 12 {
        return;
    }

    let items = app.config.markdown.checklist_items();
    let max_items = (inner.height as usize).saturating_sub(2);
    for (idx, (label, enabled)) in items.iter().enumerate().take(max_items) {
        let y = inner.y + idx as u16;
        let row_rect = Rect::new(inner.x, y, inner.width, 1);
        let is_selected = idx == app.settings_selected;
        let row_bg = if is_selected {
            Color::Rgb(54, 72, 108)
        } else {
            BG_POPUP
        };

        let (mark, mark_fg) = if *enabled {
            ("[x]", Color::Rgb(152, 195, 121))
        } else {
            ("[ ]", Color::DarkGray)
        };

        let line = Line::from(vec![
            Span::styled(" ", Style::default().bg(row_bg)),
            Span::styled(
                mark,
                Style::default()
                    .bg(row_bg)
                    .fg(mark_fg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" {label}"),
                Style::default().bg(row_bg).fg(if is_selected {
                    Color::White
                } else {
                    Color::Rgb(215, 220, 230)
                }),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(line).style(Style::default().bg(row_bg)),
            row_rect,
        );
        app.layout.settings_item_rects.push((row_rect, idx));
    }

    let footer_y = inner.y + inner.height - 1;
    let footer = Paragraph::new(" ↑/↓: Move   Space/Click: Toggle   Alt+Shift+F: Format   Esc: Close ")
        .style(Style::default().bg(BG_POPUP).fg(Color::DarkGray));
    frame.render_widget(footer, Rect::new(inner.x, footer_y, inner.width, 1));
}

fn render_completion_popup(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let Some((cx, cy)) = app.layout.cursor_screen_pos else {
        return;
    };
    if app.completion.items.is_empty() || area.width < 10 || area.height < 5 {
        return;
    }

    let visible_rows = app.completion.items.len().min(COMPLETION_MAX_VISIBLE_ROWS);
    app.completion.ensure_visible(visible_rows);

    let max_item_w = app
        .completion
        .items
        .iter()
        .skip(app.completion.scroll_y)
        .take(visible_rows)
        .map(|item| {
            // " [kw] " (6) + label + "  " (2) + detail + " " (1) + borders (2)
            6 + item.label.width() + 2 + item.detail.width() + 1 + 2
        })
        .max()
        .unwrap_or(24) as u16;
    let max_allowed_w = area.width.saturating_sub(2);
    if max_allowed_w < 8 {
        return;
    }
    let popup_w = max_item_w.clamp(24, 48).min(max_allowed_w);

    let mut popup_h = (visible_rows as u16) + 2;
    let status_y = area.y + area.height.saturating_sub(1);
    let space_below = status_y.saturating_sub(cy.saturating_add(1));
    let space_above = cy.saturating_sub(area.y);

    let y = if space_below >= popup_h {
        cy + 1
    } else if space_above >= popup_h {
        cy - popup_h
    } else if space_below >= space_above {
        popup_h = space_below;
        if popup_h < 3 {
            return;
        }
        cy + 1
    } else {
        popup_h = space_above;
        if popup_h < 3 {
            return;
        }
        cy - popup_h
    };

    let prefix_w = app.completion.prefix.width() as u16;
    let max_x = area.x + area.width.saturating_sub(popup_w);
    let x = cx.saturating_sub(prefix_w).max(area.x).min(max_x);

    let popup = Rect::new(x, y, popup_w, popup_h);
    app.layout.completion_popup = Some(popup);
    frame.render_widget(Clear, popup);

    let title = format!(
        " Completion ({}/{}) ",
        app.completion.selected + 1,
        app.completion.items.len()
    );
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::LightBlue))
        .style(Style::default().bg(BG_POPUP).fg(Color::White));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let inner_rows = inner.height as usize;
    if inner_rows == 0 || inner.width < 6 {
        return;
    }
    app.completion.ensure_visible(inner_rows);

    for row in 0..inner_rows {
        let item_idx = app.completion.scroll_y + row;
        let Some(item) = app.completion.items.get(item_idx) else {
            break;
        };
        let row_rect = Rect::new(inner.x, inner.y + row as u16, inner.width, 1);
        let is_sel = item_idx == app.completion.selected;
        let row_bg = if is_sel { BG_SELECTION } else { BG_POPUP };
        let row_style = if is_sel {
            Style::default()
                .bg(row_bg)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().bg(row_bg).fg(Color::Rgb(215, 220, 230))
        };

        let badge_fg = match item.kind {
            CompletionKind::Keyword => Color::LightMagenta,
            CompletionKind::Identifier => Color::LightCyan,
            CompletionKind::Snippet => Color::LightGreen,
        };
        let badge_text = format!(" [{}] ", item.kind.badge());
        let badge_w = badge_text.width();
        let detail_text = if inner.width as usize > badge_w + 10 {
            format!(" {} ", item.detail)
        } else {
            String::new()
        };
        let detail_w = detail_text.width();
        let avail_label_w = (inner.width as usize).saturating_sub(badge_w + detail_w);
        let label = clip_to_width(&item.label, avail_label_w);
        let pad = avail_label_w.saturating_sub(label.width());

        let detail_fg = if is_sel {
            Color::LightYellow
        } else {
            Color::DarkGray
        };
        let line = Line::from(vec![
            Span::styled(badge_text, Style::default().bg(row_bg).fg(badge_fg)),
            Span::styled(format!("{label}{}", " ".repeat(pad)), row_style),
            Span::styled(detail_text, Style::default().bg(row_bg).fg(detail_fg)),
        ]);
        frame.render_widget(
            Paragraph::new(line).style(Style::default().bg(row_bg)),
            row_rect,
        );
        app.layout.completion_item_rects.push((row_rect, item_idx));
    }
}

fn render_git_panel(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let modal_w = 92u16.min(area.width.saturating_sub(4)).max(32);
    let modal_h = 26u16.min(area.height.saturating_sub(2)).max(10);
    let popup = centered_rect(modal_w, modal_h, area);
    app.layout.git_popup = Some(popup);
    frame.render_widget(Clear, popup);

    let title = match app.git.snapshot.branch.as_deref() {
        Some(branch) => {
            let mut sync = Vec::new();
            if app.git.snapshot.ahead > 0 {
                sync.push(format!("↑{}", app.git.snapshot.ahead));
            }
            if app.git.snapshot.behind > 0 {
                sync.push(format!("↓{}", app.git.snapshot.behind));
            }
            if sync.is_empty() {
                format!(" Git Source Control — {branch} ")
            } else {
                format!(" Git Source Control — {branch} ({}) ", sync.join(" "))
            }
        }
        None => " Git Source Control ".to_string(),
    };

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::LightBlue))
        .style(Style::default().bg(BG_POPUP).fg(Color::White));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 6 || inner.width < 20 {
        return;
    }

    // Tab bar: [1: Changes (N)]  [2: Graph]
    let total_changes = app.git.snapshot.entries.len();
    let changes_lbl = format!(" 1: Changes ({total_changes}) ");
    let graph_lbl = " 2: Graph ";
    let tab_y = inner.y;
    let changes_w = changes_lbl.width() as u16;
    let graph_w = graph_lbl.width() as u16;
    let changes_rect = Rect::new(inner.x + 1, tab_y, changes_w, 1);
    let graph_rect = Rect::new(
        inner.x + 1 + changes_w + 2,
        tab_y,
        graph_w.min(inner.width.saturating_sub(changes_w + 3)),
        1,
    );

    let active_tab_style = Style::default()
        .bg(BG_TAB_ACTIVE)
        .fg(Color::White)
        .add_modifier(Modifier::BOLD);
    let inactive_tab_style = Style::default().bg(BG_TAB_BAR).fg(Color::Gray);

    frame.render_widget(
        Paragraph::new(changes_lbl).style(if app.git.tab == GitPanelTab::Changes {
            active_tab_style
        } else {
            inactive_tab_style
        }),
        changes_rect,
    );
    app.layout
        .git_tab_rects
        .push((changes_rect, GitPanelTab::Changes));

    if graph_rect.width > 0 {
        frame.render_widget(
            Paragraph::new(graph_lbl).style(if app.git.tab == GitPanelTab::Graph {
                active_tab_style
            } else {
                inactive_tab_style
            }),
            graph_rect,
        );
        app.layout
            .git_tab_rects
            .push((graph_rect, GitPanelTab::Graph));
    }

    // Separator under tab bar
    frame.render_widget(
        Paragraph::new("─".repeat(inner.width as usize))
            .style(Style::default().fg(Color::DarkGray)),
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
    );

    if !app.git.snapshot.is_repo() {
        let msg = " Not a git repository. Initialize with `git init` or open a repo directory.";
        frame.render_widget(
            Paragraph::new(clip_to_width(msg, inner.width as usize))
                .style(Style::default().fg(Color::Yellow)),
            Rect::new(inner.x, inner.y + 3, inner.width, 1),
        );
        let footer_y = inner.y + inner.height - 1;
        frame.render_widget(
            Paragraph::new(" Esc/q:Close ").style(Style::default().bg(BG_POPUP).fg(Color::DarkGray)),
            Rect::new(inner.x, footer_y, inner.width, 1),
        );
        return;
    }

    match app.git.tab {
        GitPanelTab::Changes => render_git_changes_tab(frame, app, inner),
        GitPanelTab::Graph => render_git_graph_tab(frame, app, inner),
    }
}

fn render_git_changes_tab(frame: &mut Frame<'_>, app: &mut App, inner: Rect) {
    // Layout inside inner:
    // y+0: tab bar
    // y+1: separator
    // y+2 .. list_end: file list
    // footer rows (5): separator, commit input, action buttons, status/error, help
    let footer_rows = 5u16.min(inner.height.saturating_sub(3));
    let list_y = inner.y + 2;
    let list_h = inner.height.saturating_sub(2 + footer_rows);
    let list_area = Rect::new(inner.x, list_y, inner.width, list_h);
    app.layout.git_list_area = list_area;

    if list_h > 0 {
        // Build visual rows (section headers + entry items)
        enum DisplayRow {
            Header(String, Color),
            Entry(usize),
            Empty(String),
        }

        let mut rows: Vec<DisplayRow> = Vec::new();
        let staged_n = app.git.snapshot.staged_count();
        let unstaged_n = app.git.snapshot.unstaged_count();
        let untracked_n = app.git.snapshot.untracked_count();

        if app.git.snapshot.entries.is_empty() {
            rows.push(DisplayRow::Empty("  Working tree clean".to_string()));
        } else {
            let mut cur_section: Option<GitFileSection> = None;
            for (idx, entry) in app.git.snapshot.entries.iter().enumerate() {
                if cur_section != Some(entry.section) {
                    cur_section = Some(entry.section);
                    let (label, color) = match entry.section {
                        GitFileSection::Staged => (
                            format!(" Staged Changes ({staged_n})"),
                            Color::LightGreen,
                        ),
                        GitFileSection::Unstaged => (
                            format!(" Changes ({unstaged_n})"),
                            Color::LightYellow,
                        ),
                        GitFileSection::Untracked => (
                            format!(" Untracked ({untracked_n})"),
                            Color::LightCyan,
                        ),
                    };
                    rows.push(DisplayRow::Header(label, color));
                }
                rows.push(DisplayRow::Entry(idx));
            }
        }

        app.git.ensure_file_visible(list_h as usize);
        let selected_row_pos = rows
            .iter()
            .position(|r| matches!(r, DisplayRow::Entry(i) if *i == app.git.selected))
            .unwrap_or(0);
        let max_rows = list_h as usize;
        let row_scroll = if selected_row_pos >= max_rows {
            // Keep selected row visible while showing preceding header when possible.
            selected_row_pos + 1 - max_rows
        } else {
            0
        };

        for screen_row in 0..max_rows {
            let Some(item) = rows.get(row_scroll + screen_row) else {
                break;
            };
            let rect = Rect::new(inner.x, list_y + screen_row as u16, inner.width, 1);
            match item {
                DisplayRow::Header(text, color) => {
                    frame.render_widget(
                        Paragraph::new(clip_to_width(text, inner.width as usize))
                            .style(Style::default().fg(*color).add_modifier(Modifier::BOLD)),
                        rect,
                    );
                }
                DisplayRow::Empty(text) => {
                    frame.render_widget(
                        Paragraph::new(clip_to_width(text, inner.width as usize))
                            .style(Style::default().fg(Color::DarkGray)),
                        rect,
                    );
                }
                DisplayRow::Entry(entry_idx) => {
                    let entry = &app.git.snapshot.entries[*entry_idx];
                    let is_sel = *entry_idx == app.git.selected;
                    let marker = if is_sel && app.git.focus == GitPanelFocus::FileList {
                        ">"
                    } else {
                        " "
                    };
                    let badge_color = match entry.section {
                        GitFileSection::Staged => Color::LightGreen,
                        GitFileSection::Unstaged => Color::LightYellow,
                        GitFileSection::Untracked => Color::LightCyan,
                    };
                    let path_display = match entry.orig_path.as_deref() {
                        Some(orig) => format!("{orig} -> {}", entry.path),
                        None => entry.path.clone(),
                    };
                    let bg = if is_sel {
                        if app.git.focus == GitPanelFocus::FileList {
                            BG_SELECTION
                        } else {
                            Color::Rgb(42, 46, 58)
                        }
                    } else {
                        BG_POPUP
                    };
                    let prefix = format!(" {marker} [{}] ", entry.status_code);
                    let avail_w = (inner.width as usize).saturating_sub(prefix.width());
                    let clipped = clip_to_width(&path_display, avail_w);
                    let pad = avail_w.saturating_sub(clipped.width());
                    let line = Line::from(vec![
                        Span::styled(
                            prefix,
                            Style::default()
                                .bg(bg)
                                .fg(badge_color)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("{clipped}{}", " ".repeat(pad)),
                            Style::default().bg(bg).fg(if is_sel {
                                Color::White
                            } else {
                                Color::Gray
                            }),
                        ),
                    ]);
                    frame.render_widget(Paragraph::new(line).style(Style::default().bg(bg)), rect);
                    app.layout.git_item_rects.push((rect, *entry_idx));
                }
            }
        }
    }

    let footer_top = list_y + list_h;
    // Separator
    if footer_top < inner.y + inner.height {
        frame.render_widget(
            Paragraph::new("─".repeat(inner.width as usize))
                .style(Style::default().fg(Color::DarkGray)),
            Rect::new(inner.x, footer_top, inner.width, 1),
        );
    }

    // Commit message input
    let commit_y = footer_top + 1;
    if commit_y < inner.y + inner.height {
        let prompt = " Commit message: ";
        let input_focused = app.git.focus == GitPanelFocus::CommitInput;
        let input_bg = if input_focused {
            Color::Rgb(50, 58, 78)
        } else {
            Color::Rgb(38, 42, 54)
        };
        let rect = Rect::new(inner.x, commit_y, inner.width, 1);
        app.layout.git_commit_input_rect = Some(rect);
        let avail = (inner.width as usize).saturating_sub(prompt.width());
        let clipped_msg = clip_to_width(&app.git.commit_message, avail);
        let pad = avail.saturating_sub(clipped_msg.width());
        let line = Line::from(vec![
            Span::styled(
                prompt,
                Style::default()
                    .bg(input_bg)
                    .fg(Color::LightCyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{clipped_msg}{}", " ".repeat(pad)),
                Style::default().bg(input_bg).fg(Color::White),
            ),
        ]);
        frame.render_widget(Paragraph::new(line), rect);

        if input_focused {
            let before: String = app
                .git
                .commit_message
                .chars()
                .take(app.git.commit_cursor)
                .collect();
            let cx = inner.x + (prompt.width() + before.width()) as u16;
            if cx < inner.x + inner.width {
                frame.set_cursor_position((cx, commit_y));
            }
        }
    }

    // Action buttons
    let btn_y = footer_top + 2;
    if btn_y < inner.y + inner.height {
        let push_lbl = if app.git.pushing {
            " [Pushing...] "
        } else {
            " [Push(p)] "
        };
        let buttons = [
            (" [Stage All(a)] ", GitPanelAction::StageAll, Color::LightGreen),
            (" [Unstage All(u)] ", GitPanelAction::UnstageAll, Color::LightYellow),
            (" [Commit(Enter)] ", GitPanelAction::Commit, Color::LightBlue),
            (push_lbl, GitPanelAction::Push, Color::LightMagenta),
            (" [Refresh(r)] ", GitPanelAction::Refresh, Color::LightCyan),
        ];
        let mut bx = inner.x + 1;
        let max_bx = inner.x + inner.width;
        for (lbl, action, fg) in buttons {
            let w = lbl.width() as u16;
            if bx + w > max_bx {
                break;
            }
            let rect = Rect::new(bx, btn_y, w, 1);
            frame.render_widget(
                Paragraph::new(lbl).style(
                    Style::default()
                        .bg(Color::Rgb(46, 52, 68))
                        .fg(fg)
                        .add_modifier(Modifier::BOLD),
                ),
                rect,
            );
            app.layout.git_action_buttons.push((rect, action));
            bx = bx.saturating_add(w + 1);
        }
    }

    // Status / error message row
    let status_y = footer_top + 3;
    if status_y < inner.y + inner.height {
        let (msg, color) = if let Some(err) = app.git.last_error.as_deref() {
            (
                format!(" Error: {}", err.lines().next().unwrap_or(err)),
                Color::LightRed,
            )
        } else if let Some(out) = app.git.last_output.as_deref() {
            (format!(" {out}"), Color::LightGreen)
        } else {
            (String::new(), Color::DarkGray)
        };
        frame.render_widget(
            Paragraph::new(clip_to_width(&msg, inner.width as usize))
                .style(Style::default().fg(color)),
            Rect::new(inner.x, status_y, inner.width, 1),
        );
    }

    // Help footer
    let help_y = footer_top + 4;
    if help_y < inner.y + inner.height {
        let help = " Space:Stage/Unstage  c/Tab:Message  g:Graph  o:Open  r:Refresh  Esc:Close ";
        frame.render_widget(
            Paragraph::new(clip_to_width(help, inner.width as usize))
                .style(Style::default().bg(BG_POPUP).fg(Color::DarkGray)),
            Rect::new(inner.x, help_y, inner.width, 1),
        );
    }
}

fn render_git_graph_tab(frame: &mut Frame<'_>, app: &mut App, inner: Rect) {
    let footer_rows = 2u16.min(inner.height.saturating_sub(3));
    let list_y = inner.y + 2;
    let list_h = inner.height.saturating_sub(2 + footer_rows);
    app.layout.git_list_area = Rect::new(inner.x, list_y, inner.width, list_h);

    let lane_colors = [
        Color::LightCyan,
        Color::LightGreen,
        Color::LightMagenta,
        Color::LightYellow,
        Color::LightBlue,
    ];

    if list_h > 0 {
        if app.git.graph_lines.is_empty() {
            frame.render_widget(
                Paragraph::new("  No commits yet")
                    .style(Style::default().fg(Color::DarkGray)),
                Rect::new(inner.x, list_y, inner.width, 1),
            );
        } else {
            app.git.ensure_graph_visible(list_h as usize);
            let max_rows = list_h as usize;
            for screen_row in 0..max_rows {
                let idx = app.git.graph_scroll_y + screen_row;
                let Some(entry) = app.git.graph_lines.get(idx) else {
                    break;
                };
                let rect = Rect::new(inner.x, list_y + screen_row as u16, inner.width, 1);
                let is_sel = idx == app.git.graph_selected;
                let bg = if is_sel { BG_SELECTION } else { BG_POPUP };

                let mut spans = Vec::new();
                spans.push(Span::styled(" ", Style::default().bg(bg)));
                let mut used_w = 1usize;

                // Render graph lane characters with rotating lane colors.
                let mut lane_idx = 0usize;
                for ch in entry.graph.chars() {
                    let color = if ch == ' ' {
                        Color::DarkGray
                    } else {
                        let c = lane_colors[lane_idx % lane_colors.len()];
                        lane_idx += 1;
                        c
                    };
                    let mut buf = [0u8; 4];
                    let s = ch.encode_utf8(&mut buf);
                    spans.push(Span::styled(
                        s.to_string(),
                        Style::default().bg(bg).fg(color),
                    ));
                    used_w += s.width();
                }

                if let Some(hash) = entry.hash.as_deref() {
                    let hash_str = format!("{hash} ");
                    used_w += hash_str.width();
                    spans.push(Span::styled(
                        hash_str,
                        Style::default()
                            .bg(bg)
                            .fg(Color::LightYellow)
                            .add_modifier(Modifier::BOLD),
                    ));

                    let total_w = inner.width as usize;
                    let date_str = if !entry.date.is_empty() && total_w > used_w + 18 {
                        format!(" {}", entry.date)
                    } else {
                        String::new()
                    };
                    let date_w = date_str.width();

                    if !entry.refs.is_empty() && total_w > used_w + date_w + 4 {
                        let max_refs_w = (total_w - used_w - date_w).saturating_sub(2);
                        let clipped_refs = clip_to_width(&entry.refs, max_refs_w);
                        let refs_str = format!("{clipped_refs} ");
                        used_w += refs_str.width();
                        spans.push(Span::styled(
                            refs_str,
                            Style::default().bg(bg).fg(Color::LightCyan),
                        ));
                    }

                    let avail_subj = total_w.saturating_sub(used_w + date_w);
                    let subj = clip_to_width(&entry.subject, avail_subj);
                    let pad = avail_subj.saturating_sub(subj.width());
                    spans.push(Span::styled(
                        format!("{subj}{}", " ".repeat(pad)),
                        Style::default().bg(bg).fg(if is_sel {
                            Color::White
                        } else {
                            Color::Rgb(220, 224, 232)
                        }),
                    ));
                    if !date_str.is_empty() {
                        spans.push(Span::styled(
                            date_str,
                            Style::default().bg(bg).fg(Color::DarkGray),
                        ));
                    }
                } else {
                    let pad = (inner.width as usize).saturating_sub(used_w);
                    if pad > 0 {
                        spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
                    }
                }

                frame.render_widget(
                    Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
                    rect,
                );
            }
        }
    }

    let footer_top = list_y + list_h;
    if footer_top < inner.y + inner.height {
        let msg = if let Some(err) = app.git.last_error.as_deref() {
            (
                format!(" Error: {}", err.lines().next().unwrap_or(err)),
                Color::LightRed,
            )
        } else if let Some(out) = app.git.last_output.as_deref() {
            (format!(" {out}"), Color::LightGreen)
        } else {
            (
                "─".repeat(inner.width as usize),
                Color::DarkGray,
            )
        };
        frame.render_widget(
            Paragraph::new(clip_to_width(&msg.0, inner.width as usize))
                .style(Style::default().fg(msg.1)),
            Rect::new(inner.x, footer_top, inner.width, 1),
        );
    }

    let help_y = footer_top + 1;
    if help_y < inner.y + inner.height {
        let help = " ↑/↓/PgUp/PgDn:Scroll  1/g:Changes  p:Push  r:Refresh  Esc:Close ";
        frame.render_widget(
            Paragraph::new(clip_to_width(help, inner.width as usize))
                .style(Style::default().bg(BG_POPUP).fg(Color::DarkGray)),
            Rect::new(inner.x, help_y, inner.width, 1),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::ClipboardManager;
    use crate::input::Action;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::path::PathBuf;

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            let mut x = 0;
            while x < buf.area.width {
                let sym = buf[(x, y)].symbol();
                out.push_str(sym);
                let w = sym.width().max(1) as u16;
                x += w;
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_tab_bar_japanese_text_gutter_and_status_bar() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.active_mut()
            .doc
            .buffer
            .insert_str("fn main() {\n    println!(\"こんにちは\");\n}");

        let backend = TestBackend::new(72, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let screen = buffer_text(&terminal);
        assert!(screen.contains("untitled"));
        assert!(screen.contains("●"));
        assert!(screen.contains("fn main()"));
        assert!(screen.contains("こんにちは"));
        assert!(screen.contains("UTF-8 | LF | Plain Text | Wrap:OFF | WS:OFF"));
    }

    #[test]
    fn renders_confirm_dialog_on_dirty_close() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.execute_action(Action::InsertChar('x'));
        app.execute_action(Action::CloseTab);

        let backend = TestBackend::new(72, 16);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let screen = buffer_text(&terminal);
        assert!(screen.contains("Unsaved Changes"));
        assert!(screen.contains("[S]ave"));
        assert!(screen.contains("[D]on't Save"));
        assert!(screen.contains("[C]ancel"));
    }

    #[test]
    fn renders_soft_wrap_and_whitespace_markers() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.active_mut()
            .doc
            .buffer
            .insert_str("a \u{3000}\tb\n0123456789abcdef");
        app.execute_action(Action::ToggleSoftWrap);
        app.execute_action(Action::ToggleWhitespace);

        let backend = TestBackend::new(20, 10);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let screen = buffer_text(&terminal);
        assert!(screen.contains("·□"));
        assert!(screen.contains("→"));
        // Line 2 ("0123456789abcdef") wraps inside narrow text area
        assert!(screen.contains("0123456789"));

        let wide_backend = TestBackend::new(90, 10);
        let mut wide_terminal = Terminal::new(wide_backend).unwrap();
        wide_terminal.draw(|f| render(f, &mut app)).unwrap();
        let wide_screen = buffer_text(&wide_terminal);
        assert!(wide_screen.contains("Wrap:ON"));
        assert!(wide_screen.contains("WS:ON"));
    }

    #[test]
    fn renders_search_and_replace_bar_with_match_counts() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.active_mut().doc.buffer.insert_str("alpha beta alpha");
        app.execute_action(Action::OpenReplace);
        app.search.query = "alpha".to_string();
        app.search.query_cursor = 5;
        app.search.update_matches(
            &app.tabs[app.active_tab].doc.buffer,
            Position::new(0, 0),
        );

        let backend = TestBackend::new(80, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let screen = buffer_text(&terminal);
        assert!(screen.contains("Find:"));
        assert!(screen.contains("Repl:"));
        assert!(screen.contains("1/2"));
    }

    #[test]
    fn renders_file_tree_and_command_palette() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.execute_action(Action::OpenCommandPalette);

        let backend = TestBackend::new(90, 22);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let screen = buffer_text(&terminal);
        assert!(screen.contains("FILES"));
        assert!(screen.contains("Command Palette"));
        assert!(screen.contains("File: Save"));
    }

    #[test]
    fn renders_markdown_settings_checklist_modal() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.execute_action(Action::OpenMarkdownSettings);

        let backend = TestBackend::new(90, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let screen = buffer_text(&terminal);
        assert!(screen.contains("Markdown Format Settings"));
        assert!(screen.contains("[x]"));
        assert!(screen.contains("[ ]"));
        assert!(screen.contains("テーブルの列幅"));
        assert_eq!(app.layout.settings_item_rects.len(), 6);
    }

    #[test]
    fn renders_completion_popup_near_cursor_with_japanese_and_ascii() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.active_mut()
            .doc
            .buffer
            .insert_str("hello_world\nこんにちは世界\n");
        app.active_mut().doc.buffer.set_cursor(Position::new(2, 0));
        app.execute_action(Action::TriggerCompletion);
        assert!(app.completion.active);

        let backend = TestBackend::new(80, 16);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let screen = buffer_text(&terminal);
        assert!(screen.contains("Completion (1/"));
        assert!(screen.contains("hello_world"));
        assert!(screen.contains("こんにちは世界"));
        assert!(app.layout.completion_popup.is_some());
        assert!(!app.layout.completion_item_rects.is_empty());
        let popup = app.layout.completion_popup.unwrap();
        let (_, cy) = app.layout.cursor_screen_pos.unwrap();
        assert_eq!(popup.y, cy + 1);
    }

    #[test]
    fn completion_popup_flips_above_cursor_near_bottom() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        let mut content = String::from("alpha_one\nalpha_two\n");
        for i in 0..10 {
            content.push_str(&format!("line_{i}\n"));
        }
        app.active_mut().doc.buffer.insert_str(&content);
        let last_line = app.active().doc.buffer.len_lines() - 1;
        app.active_mut()
            .doc
            .buffer
            .set_cursor(Position::new(last_line, 0));
        // Scroll so the last line is at the bottom row of the 12-row editor viewport.
        app.active_mut().view.scroll_y = last_line.saturating_sub(11);
        app.execute_action(Action::TriggerCompletion);
        assert!(app.completion.active);

        let backend = TestBackend::new(80, 14);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let popup = app.layout.completion_popup.unwrap();
        let (_, cy) = app.layout.cursor_screen_pos.unwrap();
        assert!(popup.y + popup.height <= cy);
    }

    #[test]
    fn renders_terminal_button_in_tab_bar() {
        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        let backend = TestBackend::new(80, 10);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let screen = buffer_text(&terminal);
        assert!(screen.contains("[Term]"));
        assert!(screen.contains("[Git]"));
        assert!(app.layout.terminal_btn_rect.width > 0);
        assert!(app.layout.git_btn_rect.width > 0);
    }

    #[test]
    fn renders_git_branch_in_status_bar_and_panels() {
        use crate::git::{GitFileEntry, GitGraphLine, GitStatusSnapshot};

        let mut app = App::with_clipboard(
            PathBuf::from("."),
            Vec::new(),
            ClipboardManager::in_memory(),
        );
        app.git.snapshot = GitStatusSnapshot {
            repo_root: Some(PathBuf::from("/tmp/repo")),
            branch: Some("main".to_string()),
            upstream: Some("origin/main".to_string()),
            ahead: 1,
            behind: 0,
            entries: vec![
                GitFileEntry {
                    path: "src/editor.rs".to_string(),
                    orig_path: None,
                    status_code: 'M',
                    section: GitFileSection::Staged,
                },
                GitFileEntry {
                    path: "src/app.rs".to_string(),
                    orig_path: None,
                    status_code: 'M',
                    section: GitFileSection::Unstaged,
                },
                GitFileEntry {
                    path: "src/git.rs".to_string(),
                    orig_path: None,
                    status_code: '?',
                    section: GitFileSection::Untracked,
                },
            ],
        };
        app.git.graph_lines = vec![
            GitGraphLine {
                graph: "* ".to_string(),
                hash: Some("abc1234".to_string()),
                refs: "(HEAD -> main)".to_string(),
                subject: "feat: add git panel".to_string(),
                author: "Tester".to_string(),
                date: "2026-12-31".to_string(),
            },
            GitGraphLine {
                graph: "|\\".to_string(),
                hash: None,
                refs: String::new(),
                subject: String::new(),
                author: String::new(),
                date: String::new(),
            },
        ];

        // Changes tab
        app.focus = Focus::GitPanel;
        app.git.tab = GitPanelTab::Changes;
        let backend = TestBackend::new(96, 26);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let screen = buffer_text(&terminal);
        assert!(screen.contains("git:main ↑1"));
        assert!(screen.contains("Staged Changes (1)"));
        assert!(screen.contains("src/editor.rs"));
        assert!(screen.contains("src/app.rs"));
        assert!(screen.contains("src/git.rs"));
        assert!(screen.contains("[Stage All(a)]"));
        assert_eq!(app.layout.git_item_rects.len(), 3);
        assert_eq!(app.layout.git_tab_rects.len(), 2);

        // Graph tab
        app.git.tab = GitPanelTab::Graph;
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let screen = buffer_text(&terminal);
        assert!(screen.contains("abc1234"));
        assert!(screen.contains("(HEAD -> main)"));
        assert!(screen.contains("feat: add git panel"));
        assert!(screen.contains("2026-12-31"));
        assert!(screen.contains("|\\"));
    }
}
