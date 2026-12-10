//! Rendering for edit mode.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph, Row, Table, Wrap};

use super::input::Input;
use super::{App, DiffLine, Focus, MatchSignal, Mode, RowValue, TagRow, TrackLabel};
use crate::{metadata, tags};

const HELP: &str = "space select · A all · e edit · E edit multi-line · a add · d remove · u revert · s save · q quit";

pub fn draw(frame: &mut Frame, app: &mut App) {
    let [header, body, footer] =
        Layout::vertical([Constraint::Length(1), Constraint::Fill(1), Constraint::Length(1)]).areas(frame.area());

    draw_header(frame, app, header);

    let [left, right] = Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)]).areas(body);
    let left = if app.album.is_some() {
        let [files, matches] = Layout::vertical([Constraint::Fill(1), Constraint::Length(3)]).areas(left);
        draw_match_line(frame, app, matches);
        files
    } else {
        left
    };
    draw_files(frame, app, left);
    draw_tags(frame, app, right);
    draw_footer(frame, app, footer);

    match app.mode {
        Mode::ConfirmSave { scroll } => draw_confirm_save(frame, app, scroll),
        Mode::ConfirmQuit => draw_confirm_quit(frame, app),
        Mode::EditText { .. } => draw_text_editor(frame, app),
        _ => {}
    }
}

fn pane_block(title: String, focused: bool) -> Block<'static> {
    let border = if focused { Color::Cyan } else { Color::DarkGray };
    Block::bordered().title(title).border_style(Style::new().fg(border))
}

fn highlight_style(focused: bool) -> Style {
    if focused {
        Style::new().add_modifier(Modifier::REVERSED)
    } else {
        // Set the foreground too, so dimmed text stays readable.
        Style::new().bg(Color::DarkGray).fg(Color::White)
    }
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect) {
    let modified = app.modified_count();
    let mut spans = match &app.album {
        Some(album) => {
            let mut spans = vec![" tuvok import · ".bold(), album.title.clone().into()];
            if !album.missing.is_empty() {
                spans.push(format!(" · {} missing", album.missing.len()).yellow());
            }
            let unmatched = app.files.iter().filter(|f| f.track.is_none()).count();
            if unmatched > 0 {
                spans.push(format!(" · {unmatched} unmatched").yellow());
            }
            if !album.warnings.is_empty() {
                spans.push(format!(" · {} warnings", album.warnings.len()).red());
            }
            spans
        }
        None => vec![" tuvok edit".bold(), format!(" · {} files", app.files.len()).into()],
    };
    if modified > 0 {
        spans.push(format!(" · {modified} modified").yellow());
    }
    frame.render_widget(Line::from(spans), area);
}

fn draw_files(frame: &mut Frame, app: &mut App, area: Rect) {
    let items: Vec<ListItem> = app
        .files
        .iter()
        .enumerate()
        .map(|(i, file)| {
            let selected = if app.selected.contains(&i) { "● " } else { "  " };
            let modified = if file.is_modified() { "* ".yellow() } else { "  ".into() };
            let mut spans = vec![selected.cyan(), modified];
            if let Some(album) = &app.album {
                spans.extend(track_spans(file.track.as_ref(), album.multi_disc));
            }
            spans.push(file.display.clone().into());
            ListItem::new(Line::from(spans))
        })
        .collect();

    let title = if app.selected.is_empty() {
        " Files ".to_string()
    } else {
        format!(" Files · {} selected ", app.selected.len())
    };
    let focused = app.focus == Focus::Files;
    let list = List::new(items)
        .block(pane_block(title, focused))
        .highlight_style(highlight_style(focused));
    frame.render_stateful_widget(list, area, &mut app.file_state);
}

/// One signal in the match line: name, values when they disagree, and a
/// mark for whether it supports the match.
fn signal_spans(signal: &MatchSignal) -> Vec<Span<'static>> {
    let mark = if signal.score > 0.5 {
        "✓".green()
    } else if signal.score < -0.5 {
        "✗".red()
    } else {
        "–".dark_gray()
    };
    let mut spans = vec![format!("{} ", signal.name).dark_gray()];
    let detail = if signal.track.is_empty() || signal.track == signal.file {
        signal.file.clone()
    } else if signal.file.is_empty() {
        format!("{} vs none", signal.track)
    } else {
        format!("{} vs {}", signal.track, signal.file)
    };
    // A matching title would only repeat the track name.
    let redundant = signal.name == "title" && signal.score > 0.5;
    if !detail.is_empty() && !redundant {
        spans.push(format!("{detail} ").into());
    }
    spans.push(mark);
    spans
}

/// The evidence for the highlighted file's match, in import mode.
fn draw_match_line(frame: &mut Frame, app: &App, area: Rect) {
    let block = Block::bordered().border_style(Style::new().dark_gray()).title(" Match ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let Some(file) = app.files.get(app.cursor()) else { return };
    let line = match &file.track {
        Some(track) => {
            let mut spans = vec![" ".into()];
            for (i, signal) in track.signals.iter().enumerate() {
                if i > 0 {
                    spans.push(" · ".dark_gray());
                }
                spans.extend(signal_spans(signal));
            }
            Line::from(spans)
        }
        None => Line::from(" No track on this release fits this file.").yellow(),
    };
    frame.render_widget(Paragraph::new(line).wrap(Wrap { trim: false }), inner);
}

/// The release track of a file in import mode: number, title and match
/// quality, or a marker for an unmatched file.
fn track_spans(track: Option<&TrackLabel>, multi_disc: bool) -> Vec<Span<'static>> {
    let Some(track) = track else {
        return vec!["   ?  unmatched  ".yellow(), "← ".dark_gray()];
    };
    let number = if multi_disc {
        format!("{}-{:02}", track.disc, track.position)
    } else {
        format!("{:>2}", track.position)
    };
    let dots: String = (1..=3).map(|i| if i <= track.quality { '●' } else { '○' }).collect();
    let dots = match track.quality {
        3 => dots.green(),
        2 => dots.yellow(),
        _ => dots.red(),
    };
    vec![
        format!("{number} {} ", track.title).into(),
        dots,
        " ← ".dark_gray(),
    ]
}

fn draw_tags(frame: &mut Frame, app: &mut App, area: Rect) {
    let mut rows = app.rows();
    let targets = app.targets();

    let title = match targets.as_slice() {
        [] => " Tags ".to_string(),
        [single] => format!(" Tags · {} · {} ", app.files[*single].display, app.files[*single].format.name()),
        many => format!(" Tags · {} files ", many.len()),
    };

    // The row being edited inline, if any. A field that is being added gets
    // a temporary row at the end.
    let existing_rows = rows.len();
    let editing = match &app.mode {
        Mode::AddField { input, .. } => {
            rows.push(TagRow {
                name: input.text().to_string(),
                value: RowValue::Same(vec![]),
                modified: true,
            });
            Some((rows.len() - 1, Cell::Name, input))
        }
        Mode::EditValue { field, input, .. } => {
            let index = match rows.iter().position(|r| &r.name == field) {
                Some(index) => index,
                None => {
                    rows.push(TagRow {
                        name: field.clone(),
                        value: RowValue::Same(vec![]),
                        modified: true,
                    });
                    rows.len() - 1
                }
            };
            Some((index, Cell::Value, input))
        }
        _ => None,
    };

    let block = pane_block(title, app.focus == Focus::Tags);
    let inner = block.inner(area);
    let name_width = rows
        .iter()
        .map(|r| r.name.chars().count() + 1)
        .max()
        .unwrap_or(0)
        .clamp(8, 30) as u16;
    // marker, spacing, name, spacing, value
    let value_x = inner.x + 1 + 1 + name_width + 1;
    let value_width = (inner.x + inner.width).saturating_sub(value_x);

    let edit_style = Style::new().bg(Color::DarkGray).fg(Color::White);
    let mut cursor = None;
    let table_rows: Vec<Row> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let marker = if row.modified { "✎".yellow() } else { " ".into() };
            let mut name = Line::from(row.name.clone()).gray();
            let mut value = match &row.value {
                _ if i >= existing_rows => Line::default(),
                RowValue::Same(values) if values.is_empty() => Line::from("(removed)").dark_gray().italic(),
                RowValue::Same(values) => Line::from(metadata::join_values(values).replace('\n', " ⏎ ")),
                RowValue::Mixed(n) => Line::from(format!("‹{n} values›")).dark_gray().italic(),
            };
            if let Some((index, cell, input)) = editing
                && index == i
            {
                let width = match cell {
                    Cell::Name => name_width,
                    Cell::Value => value_width,
                };
                let (visible, column) = visible_input(input, width);
                let line = Line::from(visible).style(edit_style);
                match cell {
                    Cell::Name => name = line,
                    Cell::Value => {
                        name = name.bold();
                        value = line;
                    }
                }
                cursor = Some((cell, column));
            }
            Row::new(vec![Line::from(marker), name, value])
        })
        .collect();

    let mut state = app.tag_state;
    let highlight = match editing {
        Some((index, ..)) => {
            state.select(Some(index));
            Style::new()
        }
        None => highlight_style(app.focus == Focus::Tags),
    };
    let table = Table::new(
        table_rows,
        [Constraint::Length(1), Constraint::Length(name_width), Constraint::Fill(1)],
    )
    .block(block)
    .row_highlight_style(highlight);
    frame.render_stateful_widget(table, area, &mut state);

    match (editing, cursor) {
        (Some((index, ..)), Some((cell, column))) => {
            let y = inner.y + (index - state.offset()) as u16;
            let x = match cell {
                Cell::Name => inner.x + 2,
                Cell::Value => value_x,
            };
            frame.set_cursor_position(Position::new(x + column, y));
            if let Cell::Name = cell {
                draw_completion_menu(frame, app, Position::new(x, y), area);
            }
        }
        _ => app.tag_state = state,
    }
}

#[derive(Debug, Clone, Copy)]
enum Cell {
    Name,
    Value,
}

/// Draws the completion menu for a field name being typed at `anchor` (the
/// name cell), below it or, if there is no room, above it. It stays within
/// `bounds` vertically.
fn draw_completion_menu(frame: &mut Frame, app: &App, anchor: Position, bounds: Rect) {
    let Mode::AddField {
        input,
        choice,
        menu: true,
    } = &app.mode
    else {
        return;
    };
    let names = app.field_completions(input.text());
    if names.is_empty() {
        return;
    }

    const MAX_ROWS: usize = 8;
    let name_width = names.iter().map(|n| n.chars().count()).max().unwrap_or(0);
    let items: Vec<ListItem> = names
        .iter()
        .map(|name| {
            let description = tags::description(name).unwrap_or("");
            ListItem::new(Line::from(vec![
                Span::from(format!("{name:name_width$}")),
                Span::from(format!("  {description}")).dark_gray(),
            ]))
        })
        .collect();
    let content_width = items.iter().map(ListItem::width).max().unwrap_or(0) as u16;

    let screen = frame.area();
    let wanted = names.len().min(MAX_ROWS) as u16 + 2;
    let width = (content_width + 2).min(screen.width);
    // Never cover the row being typed in: go below if it fits, else above
    // if it fits, else on the side with more room, shortened.
    let space_below = bounds.bottom().saturating_sub(anchor.y + 1);
    let space_above = anchor.y.saturating_sub(bounds.y);
    let (y, height) = if space_below >= wanted {
        (anchor.y + 1, wanted)
    } else if space_above >= wanted {
        (anchor.y - wanted, wanted)
    } else if space_below >= space_above {
        (anchor.y + 1, space_below)
    } else {
        (bounds.y, space_above)
    };
    if height < 3 {
        return;
    }
    // Align the text with the name cell, inside the border.
    let x = anchor.x.saturating_sub(1).min(screen.right().saturating_sub(width));
    let area = Rect::new(x, y, width, height);

    let mut block = Block::bordered().border_style(Style::new().fg(Color::Cyan));
    if names.len() > (height - 2) as usize {
        block = block.title_bottom(format!(" {}/{} ", choice + 1, names.len()));
    }
    let list = List::new(items)
        .block(block)
        .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default().with_selected(Some(*choice));
    frame.render_widget(Clear, area);
    frame.render_stateful_widget(list, area, &mut state);
}

/// The part of the input that fits in `width` columns, scrolled so the
/// cursor stays visible, and the cursor column within it.
fn visible_input(input: &Input, width: u16) -> (String, u16) {
    let width = (width as usize).max(2);
    // Leave room for the cursor after the last character.
    let offset = input.cursor().saturating_sub(width - 1);
    let visible = input.text().chars().skip(offset).take(width).collect();
    (visible, (input.cursor() - offset) as u16)
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let line = match &app.mode {
        Mode::AddField { input, menu, .. } => {
            let open = *menu && !app.field_completions(input.text()).is_empty();
            if open {
                Line::from(" Enter select · Tab complete · ↑↓ choose · Esc close list").dark_gray()
            } else {
                Line::from(" Field name · Enter next · Esc cancel").dark_gray()
            }
        }
        Mode::EditValue { mixed: true, .. } => {
            Line::from(" Enter apply to all files · Esc cancel · separate values with ; · empty keeps values").dark_gray()
        }
        Mode::EditValue { .. } => Line::from(" Enter apply · Esc cancel · separate values with ;").dark_gray(),
        _ => match &app.status {
            Some(status) => Line::from(format!(" {status}")).yellow(),
            None => Line::from(format!(" {HELP}")).dark_gray(),
        },
    };
    frame.render_widget(line, area);
}

fn draw_text_editor(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let popup = centered(area, area.width.saturating_sub(8).max(40), area.height.saturating_sub(4).max(10));
    let targets = app.targets().len();
    if let Mode::EditText { field, mixed, editor } = &mut app.mode {
        let scope = if targets > 1 {
            format!(" · {targets} files")
        } else {
            String::new()
        };
        let hint = if *mixed {
            " Ctrl-S apply · Esc cancel · empty keeps values "
        } else {
            " Ctrl-S apply · Esc cancel "
        };
        editor.set_block(
            Block::bordered()
                .title(format!(" {field}{scope} "))
                .title_bottom(hint)
                .border_style(Style::new().fg(Color::Cyan)),
        );
        frame.render_widget(Clear, popup);
        frame.render_widget(&**editor, popup);
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

fn draw_confirm_save(frame: &mut Frame, app: &App, scroll: u16) {
    let area = frame.area();
    let popup = centered(area, area.width.saturating_sub(8).max(40), area.height.saturating_sub(4).max(10));

    let lines: Vec<Line> = app
        .diff()
        .into_iter()
        .map(|(kind, text)| match kind {
            DiffLine::File => Line::from(text).bold(),
            DiffLine::Removed => Line::from(format!("  - {text}")).red(),
            DiffLine::Added => Line::from(format!("  + {text}")).green(),
        })
        .collect();

    let title = format!(" Save {} files? ", app.modified_count());
    let block = Block::bordered()
        .title(title)
        .title_bottom(" y save · n cancel · j/k scroll ")
        .border_style(Style::new().fg(Color::Cyan));
    let paragraph = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0));
    frame.render_widget(Clear, popup);
    frame.render_widget(paragraph, popup);
}

fn draw_confirm_quit(frame: &mut Frame, app: &App) {
    let popup = centered(frame.area(), 50, 5);
    let text = vec![
        Line::from(format!("{} files have unsaved changes.", app.modified_count())),
        Line::from(""),
        Line::from("y quit without saving · s save · n cancel").dark_gray(),
    ];
    let block = Block::bordered()
        .title(" Quit? ")
        .border_style(Style::new().fg(Color::Yellow));
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(text).block(block).centered(), popup);
}
