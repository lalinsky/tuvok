//! Rendering for edit mode.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Clear, Gauge, List, ListItem, ListState, Padding, Paragraph, Row, Table, TableState, Wrap};

use super::input::Input;
use super::textdiff::{self, Piece};
use crate::format_length;
use super::{App, CandidateRow, DiffLine, Focus, MatchValue, MissingTrack, Mode, RowValue, TagRow, TrackLabel};
use crate::tags;

pub fn draw(frame: &mut Frame, app: &mut App) {
    let [header, body, footer] =
        Layout::vertical([Constraint::Length(1), Constraint::Fill(1), Constraint::Length(1)]).areas(frame.area());

    draw_header(frame, app, header);

    let [left, right] = Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)]).areas(body);
    draw_files(frame, app, left);
    draw_tags(frame, app, right);
    draw_footer(frame, app, footer);

    match app.mode {
        Mode::ConfirmSave { .. } => draw_confirm_save(frame, app),
        Mode::ConfirmQuit { .. } => draw_confirm_quit(frame, app),
        Mode::Saving(_) => draw_saving(frame, app),
        Mode::Warnings => draw_warnings(frame, app),
        Mode::Help { .. } => draw_help(frame, app),
        Mode::Picker { .. } => draw_picker(frame, app),
        Mode::TrackPicker { .. } => draw_track_picker(frame, app),
        Mode::AskRelease { .. } => draw_ask_release(frame, app),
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
    let plural = |n: usize, word: &str| if n == 1 { format!("{n} {word}") } else { format!("{n} {word}s") };
    let mode = if app.album.is_some() { " tuvok import" } else { " tuvok edit" };
    let mut spans = vec![mode.bold(), format!(" · {}", plural(app.files.len(), "file")).into()];
    // Counts before the album title, so a long title doesn't hide them.
    if let Some(album) = &app.album {
        if !album.missing.is_empty() {
            spans.push(format!(" · {} missing", album.missing.len()).yellow());
        }
        let unmatched = app.files.iter().filter(|f| f.track.is_none()).count();
        if unmatched > 0 && app.has_release() {
            spans.push(format!(" · {unmatched} unmatched").yellow());
        }
        if !album.warnings.is_empty() {
            spans.push(format!(" · {} (w)", plural(album.warnings.len(), "warning")).red());
        }
    }
    if modified > 0 {
        spans.push(format!(" · {modified} modified").yellow());
    }
    let Some(album) = &app.album else {
        frame.render_widget(Line::from(spans), area);
        return;
    };
    spans.push(" · ".into());
    let title_x = area.x + spans.iter().map(Span::width).sum::<usize>() as u16;
    if !app.has_release() {
        spans.push("no release chosen, r to choose one".yellow());
        frame.render_widget(Line::from(spans), area);
        return;
    }
    spans.push(album.title.clone().bold());
    frame.render_widget(Line::from(spans), area);
    // The album title links to the release page.
    if title_x < area.right() {
        let title_area = Rect::new(title_x, area.y, area.right() - title_x, 1);
        link(frame.buffer_mut(), title_area, &album.title, &album.url);
    }
}

/// Turns text already rendered at `area` into an OSC 8 hyperlink, in
/// terminals that support them. The opening sequence goes into the first
/// cell and the closing one into the last, both with their width forced to
/// one column, as ratatui documents for links. Skipped for text with wide
/// characters, where one character isn't one cell.
fn link(buffer: &mut ratatui::buffer::Buffer, area: Rect, text: &str, url: &str) {
    use ratatui::buffer::CellDiffOption;
    use std::num::NonZeroU16;
    use unicode_width::UnicodeWidthChar;
    if !text.chars().all(|c| c.width() == Some(1)) {
        return;
    }
    let chars: Vec<char> = text.chars().take(area.width as usize).collect();
    let Some(last) = chars.len().checked_sub(1) else { return };
    let open = format!("\x1b]8;;{url}\x1b\\");
    let close = "\x1b]8;;\x1b\\";
    let one = CellDiffOption::ForcedWidth(NonZeroU16::MIN);
    let first = if last == 0 {
        format!("{open}{}{close}", chars[0])
    } else {
        format!("{open}{}", chars[0])
    };
    buffer[(area.x, area.y)].set_symbol(&first).set_diff_option(one);
    if last > 0 {
        buffer[(area.x + last as u16, area.y)]
            .set_symbol(&format!("{}{close}", chars[last]))
            .set_diff_option(one);
    }
}

/// A row of the track list in import mode.
enum TrackRow<'a> {
    File(usize),
    Missing(&'a MissingTrack),
}

/// The rows of the track list: files in track order with the missing tracks
/// in their place, then unmatched files.
fn track_rows<'a>(app: &App, missing: &'a [MissingTrack]) -> Vec<TrackRow<'a>> {
    let mut missing: Vec<&MissingTrack> = missing.iter().collect();
    missing.sort_by_key(|m| (m.disc, m.position));
    let mut missing = missing.into_iter().peekable();
    let mut rows = Vec::new();
    for (i, file) in app.files.iter().enumerate() {
        let key = file.track.as_ref().map(|t| (t.disc, t.position));
        while let Some(m) = missing.next_if(|m| key.is_none_or(|k| (m.disc, m.position) < k)) {
            rows.push(TrackRow::Missing(m));
        }
        rows.push(TrackRow::File(i));
    }
    rows.extend(missing.map(TrackRow::Missing));
    rows
}

fn file_prefix(app: &App, i: usize) -> Vec<Span<'static>> {
    let selected = if app.selected.contains(&i) { "● " } else { "  " };
    // Edits to files saving leaves out are dimmed.
    let modified = match (app.files[i].is_modified(), app.ignored(i)) {
        (true, false) => "* ".yellow(),
        (true, true) => "* ".dark_gray(),
        (false, _) => "  ".into(),
    };
    vec![selected.cyan(), modified]
}

fn draw_files(frame: &mut Frame, app: &mut App, area: Rect) {
    if let Some(album) = app.album.clone() {
        draw_tracks(frame, app, area, &album);
        return;
    }
    let items: Vec<ListItem> = (0..app.files.len())
        .map(|i| {
            let mut spans = file_prefix(app, i);
            spans.push(app.files[i].display.clone().into());
            ListItem::new(Line::from(spans))
        })
        .collect();
    let list = List::new(items)
        .block(pane_block(files_title(app, "Files"), app.focus == Focus::Files))
        .highlight_style(highlight_style(app.focus == Focus::Files));
    frame.render_stateful_widget(list, area, &mut app.file_state);
}

fn track_number(disc: u32, position: u32, multi_disc: bool) -> String {
    if multi_disc {
        format!("{disc}-{position:02}")
    } else {
        format!("{position:>2}")
    }
}

/// The track list in import mode, with the match details of the file under
/// the cursor below it. Files and missing tracks are mixed and the cursor
/// moves over files only, so scrolling is done here to also bring missing
/// tracks at the end into view.
fn draw_tracks(frame: &mut Frame, app: &mut App, area: Rect, album: &super::AlbumInfo) {
    let [area, details] = Layout::vertical([Constraint::Fill(1), Constraint::Length(details_height(app))]).areas(area);
    draw_match_details(frame, app, details, album.multi_disc);

    let rows = track_rows(app, &album.missing);
    // Pad titles so the files line up in a column, within reason.
    let title_width = rows
        .iter()
        .map(|row| match row {
            TrackRow::File(i) => app.files[*i].track.as_ref().map_or(9, |t| t.title.chars().count()),
            TrackRow::Missing(m) => m.title.chars().count(),
        })
        .max()
        .unwrap_or(0)
        .min(area.width as usize / 2);
    let cursor = app.cursor();
    let selected = rows.iter().position(|r| matches!(r, TrackRow::File(i) if *i == cursor)).unwrap_or(0);
    let items: Vec<ListItem> = rows
        .iter()
        .map(|row| match row {
            TrackRow::File(i) => ListItem::new(track_line(
                file_prefix(app, *i),
                &app.files[*i].display,
                app.files[*i].track.as_ref(),
                album.multi_disc,
                title_width,
            )),
            TrackRow::Missing(m) => ListItem::new(Line::from(vec![
                format!(
                    "    {} ─── {}",
                    track_number(m.disc, m.position, album.multi_disc),
                    pad(&m.title, title_width)
                )
                .dark_gray(),
                "  ← ".dark_gray(),
                "missing".yellow(),
            ])),
        })
        .collect();

    let visible = (area.height.saturating_sub(2)).max(1) as usize;
    let mut offset = app.list_offset.min(selected);
    if selected >= offset + visible {
        offset = selected + 1 - visible;
    }
    // On the last file, show what comes after it too.
    let last_file = rows.iter().rposition(|r| matches!(r, TrackRow::File(_)));
    if last_file == Some(selected) {
        offset = offset.max(rows.len().saturating_sub(visible)).min(selected);
    }
    app.list_offset = offset;
    let mut state = ListState::default().with_offset(offset).with_selected(Some(selected));
    let list = List::new(items)
        .block(pane_block(files_title(app, "Tracks"), app.focus == Focus::Files))
        .highlight_style(highlight_style(app.focus == Focus::Files));
    frame.render_stateful_widget(list, area, &mut state);
}

fn files_title(app: &App, name: &str) -> String {
    if app.selected.is_empty() {
        format!(" {name} ")
    } else {
        format!(" {name} · {} selected ", app.selected.len())
    }
}

/// A file in import mode: the release track it was matched to, the match
/// quality, then the file.
/// Pads or cuts text to `width` characters.
fn pad(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len > width {
        let cut: String = text.chars().take(width.saturating_sub(1)).collect();
        format!("{cut}…")
    } else {
        format!("{text}{}", " ".repeat(width - len))
    }
}

fn track_line(
    prefix: Vec<Span<'static>>,
    display: &str,
    track: Option<&TrackLabel>,
    multi_disc: bool,
    title_width: usize,
) -> Line<'static> {
    let mut spans = prefix;
    spans.extend(track_spans(track, multi_disc, title_width));
    spans.push("  ← ".dark_gray());
    spans.push(display.to_string().into());
    Line::from(spans)
}

/// A track's number, match quality and title, or "unmatched".
fn track_spans(track: Option<&TrackLabel>, multi_disc: bool, title_width: usize) -> Vec<Span<'static>> {
    match track {
        Some(track) => {
            let dots: String = (1..=3).map(|i| if i <= track.quality { '●' } else { '○' }).collect();
            vec![
                format!("{} ", track_number(track.disc, track.position, multi_disc)).into(),
                match track.quality {
                    3 => dots.green(),
                    2 => dots.yellow(),
                    _ => dots.red(),
                },
                format!(" {}", pad(&track.title, title_width)).into(),
            ]
        }
        None => vec![format!(" ?  {}", pad("unmatched", title_width)).yellow()],
    }
}

/// The height of the match details: the most lines any file needs, so the
/// pane doesn't jump as the cursor moves, plus the borders.
fn details_height(app: &App) -> u16 {
    let lines = app
        .files
        .iter()
        .map(|f| match (&f.track, &f.closest) {
            (Some(track), _) => track.signals.len(),
            (None, Some(closest)) => closest.signals.len() + 1,
            (None, None) => 1,
        })
        .max()
        .unwrap_or(1);
    lines as u16 + 2
}

/// The evidence for the match of the file under the cursor, one signal
/// per line: whether it supports the match, and what was compared. For an
/// unmatched file, the evidence for the track that fits it best.
fn draw_match_details(frame: &mut Frame, app: &App, area: Rect, multi_disc: bool) {
    let Some(file) = app.files.get(app.cursor()) else { return };
    let block = Block::bordered()
        .border_style(Style::new().dark_gray())
        .title(format!(" Match · {} ", file.display));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let lines = match (&file.track, &file.closest) {
        (Some(track), _) => signal_lines(track),
        (None, Some(closest)) => {
            let number = track_number(closest.disc, closest.position, multi_disc);
            let holder = app.files.iter().find(|f| {
                f.track.as_ref().is_some_and(|t| (t.disc, t.position) == (closest.disc, closest.position))
            });
            let mut first = vec![" Not matched · closest ".yellow(), format!("{} {}", number.trim(), closest.title).into()];
            match holder {
                Some(holder) => first.push(format!("  on {}", holder.display).dark_gray()),
                None => first.push("  m to match".dark_gray()),
            }
            let mut lines = vec![Line::from(first)];
            lines.extend(signal_lines(closest));
            lines
        }
        (None, None) if !app.has_release() => vec![Line::from(" No release chosen yet.").yellow()],
        (None, None) => vec![Line::from(" No track on this release fits this file.").yellow()],
    };
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The evidence for a file being a track, one signal per line.
fn signal_lines(track: &TrackLabel) -> Vec<Line<'static>> {
    track
        .signals
        .iter()
        .map(|signal| {
            let mark = if signal.score > 0.5 {
                " ✓ ".green()
            } else if signal.score < -0.5 {
                " ✗ ".red()
            } else {
                " – ".dark_gray()
            };
            let mut spans = vec![mark, format!("{:<13}", signal.name).dark_gray()];
            spans.extend(match_value(&signal.value, signal.score > 0.0));
            Line::from(spans)
        })
        .collect()
}

/// A compared value: the track's, with how the file differs. A difference
/// that still supports the match, like a few seconds of length, isn't
/// shown as a warning.
fn match_value(value: &MatchValue, supports: bool) -> Vec<Span<'static>> {
    match value {
        MatchValue::Note(note) => vec![note.clone().into()],
        MatchValue::Text { track, file } if file.is_empty() => {
            vec![track.clone().into(), "  none in the file".dark_gray()]
        }
        MatchValue::Text { track, file } => match textdiff::diff(file, track) {
            Some(pieces) => pieces
                .into_iter()
                .map(|piece| match piece {
                    Piece::Same(text) => text.into(),
                    Piece::Removed(text) => text.red().crossed_out(),
                    Piece::Added(text) => text.green(),
                })
                .collect(),
            None => vec![track.clone().into(), "  file: ".dark_gray(), file.clone().red()],
        },
        MatchValue::Length { track, file } => {
            let mut spans = vec![track.map(format_length).unwrap_or_else(|| "unknown".into()).into()];
            match (track, file) {
                (Some(track), Some(file)) => {
                    let diff = file - track;
                    if diff.abs() >= 0.5 {
                        let how = if diff > 0.0 { "longer" } else { "shorter" };
                        let text = format!("  file {} {how}", format_seconds(diff.abs()));
                        spans.push(if supports { text.dark_gray() } else { text.yellow() });
                    }
                }
                (None, None) => {}
                (Some(_), None) => spans.push("  file length unknown".dark_gray()),
                (None, Some(file)) => spans.push(format!("  file {}", format_length(*file)).dark_gray()),
            }
            spans
        }
    }
}

/// A difference in length: "2s", or "1:05" from a minute up.
fn format_seconds(seconds: f64) -> String {
    if seconds < 59.5 { format!("{}s", seconds.round()) } else { format_length(seconds) }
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
            rows.push(TagRow::new_field(input.text().to_string()));
            Some((rows.len() - 1, Cell::Name, input))
        }
        Mode::EditValue { field, input, .. } => {
            let index = match rows.iter().position(|r| &r.name == field) {
                Some(index) => index,
                None => {
                    rows.push(TagRow::new_field(field.clone()));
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
        .map(|r| r.label.chars().count() + 1)
        .max()
        .unwrap_or(0)
        .clamp(8, 30) as u16;
    // marker, spacing, name, spacing, value
    let value_x = inner.x + 1 + 1 + name_width + 1;
    let value_width = (inner.x + inner.width).saturating_sub(value_x);

    let edit_style = Style::new().bg(Color::DarkGray).fg(Color::White);
    let mut cursor = None;
    // Rows are as tall as their number of values.
    let mut heights: Vec<u16> = Vec::new();
    let table_rows: Vec<Row> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let removed = i < existing_rows && row.removed();
            let marker = if removed {
                "✗".red()
            } else if row.modified {
                "✎".yellow()
            } else {
                " ".into()
            };
            // Fields tuvok doesn't interpret show the name the file uses.
            let mut name = if row.native {
                Line::from(row.name.clone()).gray()
            } else {
                Line::from(row.label.clone()).magenta().italic()
            };
            // One line per value.
            let show = |value: &RowValue| -> Text<'static> {
                match value {
                    RowValue::Same(values) => {
                        Text::from_iter(values.iter().map(|v| Line::from(v.replace('\n', " ⏎ "))))
                    }
                    RowValue::Mixed(n) => Text::from(Line::from(format!("‹{n} values›")).dark_gray().italic()),
                }
            };
            let mut value = if i >= existing_rows {
                Text::default()
            } else if removed {
                // What saving would remove.
                show(&row.original).dark_gray().crossed_out()
            } else {
                show(&row.value)
            };
            if removed {
                name = name.dark_gray().crossed_out();
            }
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
                        value = Text::from(line);
                    }
                }
                cursor = Some((cell, column));
            }
            let height = value.lines.len().max(1) as u16;
            heights.push(height);
            Row::new(vec![Text::from(Line::from(marker)), Text::from(name), value]).height(height)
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
            let y = inner.y + heights[state.offset()..index].iter().sum::<u16>();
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
            Line::from(" Enter apply to all files · Esc cancel · empty keeps values · Ctrl-N another value").dark_gray()
        }
        Mode::EditValue { .. } => Line::from(" Enter apply · Esc cancel · Ctrl-N another value").dark_gray(),
        _ => match &app.status {
            Some(status) => status_line(status),
            None => Line::from(format!(" {}", help(app))).dark_gray(),
        },
    };
    frame.render_widget(line, area);
}

fn status_line(status: &super::Status) -> Line<'static> {
    let mut line = Line::from(format!(" {}", status.text)).yellow();
    if let Some(remaining) = status.remaining() {
        let max = super::NOTICE_DOTS as usize;
        let dots = (remaining * max as f64).ceil() as usize;
        line.push_span(Span::from(format!(" {}", "·".repeat(dots.min(max)))).dark_gray());
    }
    line
}

/// The most used keys where the focus is; `?` shows them all.
fn help(app: &App) -> String {
    let mut keys: Vec<&str> = match app.focus {
        Focus::Files => vec!["space select", "Enter tags"],
        Focus::Tags => vec!["e edit", "a add", "d remove", "u revert"],
    };
    // The release keys are listed with the tracks, though they work anywhere.
    if app.album.is_some() && app.focus == Focus::Files {
        if app.has_release() {
            keys.push("m match");
        }
        keys.push("r release");
        if app.album.as_ref().is_some_and(|a| !a.warnings.is_empty()) {
            keys.push("w warnings");
        }
    }
    keys.extend(["Tab switch", "? help", "s save", "q quit"]);
    keys.join(" · ")
}

/// All keys, by where they work, for the help window. Import-only keys
/// are left out when editing, and the ones that need a release before
/// one is chosen.
fn key_help(import: bool, release: bool) -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
    let mut tracks = vec![
        ("space", "select the file, for editing several at once"),
        ("A", "select all files, or none"),
        ("Esc", "clear the selection"),
        ("Enter", "go to the tags"),
    ];
    if release {
        tracks.extend([
            ("m", "match the file to a track by hand"),
            ("R", "match all files automatically again"),
        ]);
    }
    let undo = if import { "undo your change, or keep a field import removes" } else { "undo your change" };
    let mut sections = vec![
        (if import { "Tracks" } else { "Files" }, tracks),
        (
            "Tags",
            vec![
                ("e  Enter", "edit the value"),
                ("E", "edit all values, one per line"),
                ("a  +", "add a field"),
                ("d  Del", "remove the field"),
                ("u", undo),
            ],
        ),
    ];
    if import {
        let mut keys = vec![("r", "choose another release, or paste one")];
        if release {
            keys.push(("o", "open the release on MusicBrainz"));
        }
        keys.push(("w", "show the import warnings"));
        sections.push(("Release", keys));
    }
    sections.push((
        "Everywhere",
        vec![
            ("↑ ↓  j k", "move"),
            ("PgUp PgDn", "move by a page"),
            ("Home End  g G", "go to the first or last"),
            ("Tab  ← →  h l", "switch between the panes"),
            ("s", "review and save"),
            ("q  Ctrl-C", "quit"),
            ("?", "this help"),
        ],
    ));
    sections
}

/// The help window. Sections go side by side when they don't fit below
/// each other, and scroll when that's not enough either.
fn draw_help(frame: &mut Frame, app: &mut App) {
    let sections = key_help(app.source.is_some(), app.has_release());
    let key_width = sections.iter().flat_map(|(_, keys)| keys.iter().map(|(k, _)| k.chars().count())).max().unwrap_or(0);
    let render = |sections: &[(&str, Vec<(&str, &str)>)]| -> Vec<Line<'static>> {
        let mut lines: Vec<Line> = Vec::new();
        for (title, keys) in sections {
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            lines.push(Line::from(format!(" {title}")).bold());
            for (key, what) in keys {
                lines.push(Line::from(vec![format!("   {key:<key_width$}  ").cyan(), what.to_string().into()]));
            }
        }
        lines
    };
    let area = frame.area();
    let room = area.height.saturating_sub(4) as usize;
    let width = |lines: &[Line]| lines.iter().map(|l| l.width()).max().unwrap_or(0) as u16;

    let one = render(&sections);
    let half = sections.len().div_ceil(2);
    let (left, right) = (render(&sections[..half]), render(&sections[half..]));
    let side_by_side = width(&left) + width(&right) + 7 <= area.width.saturating_sub(4)
        && left.len().max(right.len()) + 2 <= room;
    let columns: Vec<Vec<Line>> = if one.len() + 2 <= room || !side_by_side {
        vec![one]
    } else {
        vec![left, right]
    };
    let widths: Vec<u16> = columns.iter().map(|c| width(c) + 2).collect();
    let lines = columns.iter().map(Vec::len).max().unwrap_or(0);
    let popup = centered(area, (widths.iter().sum::<u16>() + 2).min(area.width), (lines as u16 + 2).min(room as u16 + 2));
    let visible = popup.height.saturating_sub(2) as usize;
    let max_offset = lines.saturating_sub(visible);
    let offset = match &mut app.mode {
        Mode::Help { offset } => {
            *offset = (*offset).min(max_offset);
            *offset
        }
        _ => 0,
    };
    let bottom = if max_offset == 0 {
        " any key closes ".to_string()
    } else if offset < max_offset {
        " ↓ more · j k scroll · any other key closes ".to_string()
    } else {
        " j k scroll · any other key closes ".to_string()
    };
    let block = Block::bordered()
        .title(" Keys ")
        .title_bottom(bottom)
        .border_style(Style::new().fg(Color::Cyan));
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    let areas = Layout::horizontal(widths.iter().map(|&w| Constraint::Length(w))).split(inner);
    for (lines, area) in columns.into_iter().zip(areas.iter()) {
        frame.render_widget(Paragraph::new(lines).scroll((offset as u16, 0)), *area);
    }
}

fn draw_text_editor(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let popup = centered(area, area.width.saturating_sub(8).max(40), area.height.saturating_sub(4).max(10));
    let targets = app.targets().len();
    if let Mode::EditText {
        field,
        mixed,
        list,
        editor,
    } = &mut app.mode
    {
        let scope = if targets > 1 {
            format!(" · {targets} files")
        } else {
            String::new()
        };
        let kind = if *list { " · one value per line" } else { " · one multi-line value" };
        let hint = if *mixed {
            " Ctrl-S apply · Esc cancel · empty keeps values "
        } else {
            " Ctrl-S apply · Esc cancel "
        };
        editor.set_block(
            Block::bordered()
                .title(format!(" {field}{scope}{kind} "))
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

/// The save overview: each file with its tag changes and where it goes,
/// with the changes themselves for the expanded ones.
fn draw_confirm_save(frame: &mut Frame, app: &mut App) {
    let Mode::ConfirmSave {
        plans,
        cursor,
        expanded,
        offset,
    } = &app.mode
    else {
        return;
    };
    let area = frame.area();
    let popup = centered(area, area.width.saturating_sub(8).max(40), area.height.saturating_sub(4).max(10));
    let library = app.naming.as_ref().and_then(|n| n.library.as_deref());

    // Each file's lines; the highlighted file's first line stays in view.
    let items: Vec<Vec<Line>> = plans
        .iter()
        .enumerate()
        .map(|(i, plan)| {
            let file = &app.files[plan.file];
            let open = expanded.contains(&i);
            let arrow = match (plan.changes, open) {
                (0, _) => "  ",
                (_, true) => "▾ ",
                (_, false) => "▸ ",
            };
            let changes = match plan.changes {
                0 => Span::from("  tags unchanged").dark_gray(),
                1 => Span::from("  1 tag change").yellow(),
                n => Span::from(format!("  {n} tag changes")).yellow(),
            };
            let mut name = Span::from(file.display.clone());
            if i == *cursor {
                name = name.reversed();
            }
            let mut lines = vec![Line::from(vec![arrow.into(), name, changes])];
            if let Some(target) = &plan.target {
                // Moved files show the path in the library, renamed ones the name.
                let shown = match library.and_then(|l| target.strip_prefix(l).ok()) {
                    Some(relative) => relative.display().to_string(),
                    None => target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                };
                let style = if plan.problem.is_some() { Style::new().dark_gray().crossed_out() } else { Style::new().cyan() };
                lines.push(Line::from(vec!["    → ".cyan(), Span::styled(shown, style)]));
            }
            if let Some(problem) = &plan.problem {
                // A copy that can't be made gets no tags either.
                let copying = app.naming.as_ref().is_some_and(|n| n.mode == crate::config::FileMode::Copy)
                    && !file.copied;
                let what = if copying { "not copying, tags not saved" } else { "not moving" };
                lines.push(Line::from(format!("    ⚠ {problem}, {what}")).red());
            }
            if open {
                for line in app.file_diff(plan.file) {
                    // Names as in the tag panel: fields tuvok doesn't
                    // interpret under their stored name, in magenta italic.
                    let (sign, field, color) = match line {
                        DiffLine::Removed(f) => ("-", f, Color::Red),
                        DiffLine::Added(f) => ("+", f, Color::Green),
                    };
                    let name = if field.native {
                        Span::styled(field.name, Style::new().fg(color))
                    } else {
                        field.name.magenta().italic()
                    };
                    lines.push(Line::from(vec![
                        Span::styled(format!("      {sign} "), Style::new().fg(color)),
                        name,
                        Span::styled(format!(": {}", field.value), Style::new().fg(color)),
                    ]));
                }
            }
            lines
        })
        .collect();

    let moving = plans.iter().filter(|p| p.target.is_some()).count();
    let mut title = format!(" Save {} files", plans.len());
    if moving > 0 {
        let verb = match app.naming.as_ref().map(|n| n.mode) {
            Some(crate::config::FileMode::Copy) => "copying",
            Some(crate::config::FileMode::Move) => "moving",
            _ => "renaming",
        };
        title.push_str(&format!(" · {verb} {moving}"));
        if let Some(library) = library {
            title.push_str(&format!(" into {}", library.display()));
        }
    }
    let ignored = app.ignored_edits();
    if ignored > 0 {
        title.push_str(&format!(" · edits to {ignored} unmatched not saved"));
    }
    title.push(' ');
    let block = Block::bordered()
        .title(title)
        .title_bottom(" y save · Esc cancel · Enter details · a all details ")
        .border_style(Style::new().fg(Color::Cyan));
    let height = block.inner(popup).height as usize;
    let start: usize = items[..*cursor].iter().map(Vec::len).sum();
    let end = start + items.get(*cursor).map_or(0, Vec::len);
    let lines: Vec<Line> = items.into_iter().flatten().collect();
    let mut offset = *offset;
    if start < offset {
        offset = start;
    } else if end > offset + height {
        offset = start.min(end - height);
    }
    offset = offset.min(lines.len().saturating_sub(height));
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block).scroll((offset as u16, 0)), popup);
    if let Mode::ConfirmSave { offset: kept, .. } = &mut app.mode {
        *kept = offset;
    }
}

/// The release picker: candidates with the facts that tell editions apart.
fn draw_picker(frame: &mut Frame, app: &App) {
    let Mode::Picker {
        rows,
        choice,
        filter,
        filtering,
        paste,
    } = &app.mode
    else {
        return;
    };
    let area = frame.area();
    let popup = centered(area, area.width.saturating_sub(4), area.height.saturating_sub(4));
    frame.render_widget(Clear, popup);

    let current = app.source.as_ref().and_then(|s| s.current());
    let visible: Vec<&CandidateRow> = rows.iter().filter(|r| r.matches(filter.text())).collect();
    let header = Row::new(["", "score", "date", "country", "format", "label", "barcode", "tracks", "length", "release"])
        .style(Style::new().dark_gray().bold());
    let table_rows = visible.iter().map(|r| {
        let mark = if Some(r.index) == current { "●" } else { "" };
        let score = match (r.score, &r.error) {
            (Some(s), _) => format!("{s:.1}"),
            (None, Some(_)) => "error".into(),
            (None, None) => "–".into(),
        };
        let length = r.length_diff.map(|d| format!("±{d:.1}s")).unwrap_or_default();
        let row = Row::new(vec![
            mark.to_string(),
            score,
            r.date.clone(),
            r.country.clone(),
            r.format.clone(),
            r.label.clone(),
            r.barcode.clone(),
            r.tracks.clone(),
            length,
            r.title.clone(),
        ]);
        // Releases not fetched yet are dimmed; they're fetched when chosen.
        if r.score.is_some() { row } else { row.style(Style::new().dark_gray()) }
    });
    let widths = [
        Constraint::Length(1),
        Constraint::Length(6),
        Constraint::Length(10),
        Constraint::Length(7),
        Constraint::Length(12),
        Constraint::Length(28),
        Constraint::Length(13),
        Constraint::Length(6),
        Constraint::Length(7),
        Constraint::Fill(1),
    ];

    let (bottom, input) = match paste {
        Some(input) => (" Release or release group URL: ".to_string(), Some(input)),
        None if *filtering => (" Filter: ".to_string(), Some(filter)),
        None if !filter.text().is_empty() => (
            format!(" Filter: {} · Enter choose · / filter · p paste URL · Esc close ", filter.text()),
            None,
        ),
        None => (" Enter choose · / filter · p paste URL · Esc close ".to_string(), None),
    };
    // Why the release under the cursor couldn't be fetched.
    let bottom = match visible.get(*choice).and_then(|r| r.error.as_deref()) {
        Some(error) if input.is_none() => format!(" {error} "),
        _ => bottom,
    };
    let mut block = Block::bordered()
        .title(format!(" Releases · {} ", visible.len()))
        .border_style(Style::new().fg(Color::Cyan));
    if input.is_none() {
        block = block.title_bottom(bottom.clone());
    }
    let inner = block.inner(popup);
    let table = Table::new(table_rows, widths)
        .header(header)
        .block(block)
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let mut state = TableState::default().with_selected(Some(*choice));
    frame.render_stateful_widget(table, popup, &mut state);

    // The URL or filter being typed, on the bottom border.
    if let Some(input) = input {
        let y = popup.bottom().saturating_sub(1);
        let width = inner.width.saturating_sub(bottom.chars().count() as u16 + 1);
        let (text, cursor) = visible_input(input, width);
        let line = Line::from(vec![bottom.clone().cyan(), text.into()]);
        frame.render_widget(line, Rect::new(inner.x, y, inner.width, 1));
        frame.set_cursor_position(Position::new(inner.x + bottom.chars().count() as u16 + cursor, y));
    }
}

/// Asks for the release when import has none, saying why.
fn draw_ask_release(frame: &mut Frame, app: &App) {
    let Mode::AskRelease { input, error } = &app.mode else { return };
    let area = frame.area();
    let width = area.width.saturating_sub(4).min(90);
    let text_width = width.saturating_sub(4);
    let wrapped = |lines: Vec<Line<'static>>| Paragraph::new(lines).wrap(Wrap { trim: false });
    let intro = wrapped(vec![
        Line::from(app.no_release_reason.clone()).yellow(),
        Line::default(),
        Line::from(
            "Paste the release's MusicBrainz URL or MBID. A release group's URL lists its \
             releases to choose from.",
        ),
    ]);
    let error = error.as_ref().map(|e| wrapped(vec![Line::from(e.clone()).red()]));
    let intro_height = intro.line_count(text_width) as u16;
    let error_height = error.as_ref().map_or(0, |e| e.line_count(text_width) as u16 + 1);
    // Borders and margins, a blank line, the input line.
    let height = (intro_height + error_height + 6).min(area.height);
    let popup = centered(area, width, height);

    let suggested = app.source.as_ref().map_or(0, |s| s.candidates().len());
    let mut bottom = String::from(" Enter use it · ");
    if suggested > 0 {
        bottom.push_str(&format!("Tab suggested releases ({suggested}) · "));
    }
    bottom.push_str("Esc look at the files · Ctrl-C quit ");
    let block = Block::bordered()
        .title(" No release ")
        .title_bottom(bottom)
        .border_style(Style::new().fg(Color::Yellow));
    let inner = block.inner(popup).inner(ratatui::layout::Margin::new(1, 1));
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    // The input line comes first when the screen is short; the intro
    // gives way.
    let [intro_area, input_area, error_area] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(error_height),
    ])
    .areas(inner);
    frame.render_widget(intro, intro_area);
    let prompt = "› ";
    let (text, cursor) = visible_input(input, input_area.width.saturating_sub(2));
    frame.render_widget(Line::from(vec![prompt.cyan(), text.into()]), input_area);
    frame.set_cursor_position(Position::new(input_area.x + 2 + cursor, input_area.y));
    if let Some(error) = error {
        let [_, area] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(error_area);
        frame.render_widget(error, area);
    }
}

/// The release's tracks to match a file to, in release order, with the
/// evidence for the one under the cursor below.
fn draw_track_picker(frame: &mut Frame, app: &mut App) {
    let multi_disc = app.album.as_ref().is_some_and(|a| a.multi_disc);
    let Mode::TrackPicker { file, choices, cursor, offset } = &app.mode else { return };
    let display = |source: usize| app.files.iter().find(|f| f.source == source).map(|f| f.display.clone());

    // The evidence keeps its height, also on "no track", so the list
    // doesn't jump; on a small screen the list keeps at least 3 rows.
    let details_height = choices.iter().map(|c| c.label.signals.len()).max().unwrap_or(0) as u16 + 1;
    let rows = choices.len() as u16 + 1;
    let area = frame.area();
    let popup = centered(
        area,
        area.width.saturating_sub(4).min(120),
        (rows + details_height + 2).min(area.height.saturating_sub(4)),
    );
    frame.render_widget(Clear, popup);
    let block = Block::bordered()
        .title(format!(" Match {} to ", display(*file).unwrap_or_default()))
        .title_bottom(" Enter match · Esc cancel · G no track ")
        .border_style(Style::new().fg(Color::Cyan));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let [list_area, details_area] =
        Layout::vertical([Constraint::Min(3), Constraint::Length(details_height)]).areas(inner);

    let title_width = choices.iter().map(|c| c.label.title.chars().count()).max().unwrap_or(0).min(50);
    let mut items: Vec<ListItem> = choices
        .iter()
        .map(|choice| {
            let mut spans = vec![" ".into()];
            spans.extend(track_spans(Some(&choice.label), multi_disc, title_width));
            let length = choice.length.map(crate::format_length).unwrap_or_default();
            spans.push(format!("  {length:>5}").dark_gray());
            match choice.file {
                Some(f) if f == *file => spans.push("  ← this file".cyan()),
                Some(f) => spans.push(format!("  ← {}", display(f).unwrap_or_default()).dark_gray()),
                None => {}
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    items.push(ListItem::new(Line::from("    no track").dark_gray()));
    let list = List::new(items).highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default().with_offset(*offset).with_selected(Some(*cursor));

    let mut lines = vec![Line::from("─".repeat(details_area.width as usize)).dark_gray()];
    lines.extend(choices.get(*cursor).map(|c| signal_lines(&c.label)).unwrap_or_default());
    frame.render_widget(Paragraph::new(lines), details_area);

    frame.render_stateful_widget(list, list_area, &mut state);
    if let Mode::TrackPicker { offset, .. } = &mut app.mode {
        *offset = state.offset();
    }
}

fn draw_warnings(frame: &mut Frame, app: &App) {
    let warnings = app.album.as_ref().map(|a| a.warnings.as_slice()).unwrap_or_default();
    let area = frame.area();
    let popup = centered(area, area.width.saturating_sub(8).min(120), (warnings.len() as u16 + 2).min(area.height.saturating_sub(4)));
    let text: Vec<Line> = warnings.iter().map(|w| Line::from(format!(" {w}"))).collect();
    let block = Block::bordered()
        .title(" Warnings ")
        .title_bottom(" any key closes ")
        .border_style(Style::new().fg(Color::Red));
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(text).block(block).wrap(Wrap { trim: false }), popup);
}

/// How far saving got, and the file being saved.
fn draw_saving(frame: &mut Frame, app: &App) {
    let Mode::Saving(saving) = &app.mode else { return };
    let total = saving.plans.len();
    let name = saving.plans.get(saving.done).map(|p| app.files[p.file].display.as_str()).unwrap_or_default();
    let popup = centered(frame.area(), 64, 5);
    let block = Block::bordered()
        .title(" Saving ")
        .border_style(Style::new().fg(Color::Cyan))
        .padding(Padding::horizontal(1));
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    let [file, _, bar] = Layout::vertical([Constraint::Length(1); 3]).areas(inner);
    frame.render_widget(Line::from(name.to_string()), file);
    let gauge = Gauge::default()
        .ratio(if total == 0 { 1.0 } else { saving.done as f64 / total as f64 })
        .label(format!("{} of {total}", saving.done))
        .gauge_style(Style::new().fg(Color::Cyan).bg(Color::DarkGray))
        .use_unicode(true);
    frame.render_widget(gauge, bar);
}

fn draw_confirm_quit(frame: &mut Frame, app: &App) {
    let Mode::ConfirmQuit { saving, ignored } = app.mode else { return };
    let mut text = Vec::new();
    match saving {
        0 => {}
        1 => text.push(Line::from("1 file has unsaved changes.")),
        n => text.push(Line::from(format!("{n} files have unsaved changes."))),
    }
    match ignored {
        0 => {}
        1 => text.push(Line::from("1 unmatched file has edits that aren't saved.")),
        n => text.push(Line::from(format!("{n} unmatched files have edits that aren't saved."))),
    }
    text.push(Line::from(""));
    text.push(Line::from("y quit without saving · s save · n cancel").dark_gray());
    let popup = centered(frame.area(), 56, text.len() as u16 + 2);
    let block = Block::bordered()
        .title(" Quit? ")
        .border_style(Style::new().fg(Color::Yellow));
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(text).block(block).centered(), popup);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(spans: Vec<Span>) -> String {
        spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn length_differences() {
        let length = |track, file| text(match_value(&MatchValue::Length { track, file }, true));
        assert_eq!(length(Some(401.0), Some(401.3)), "6:41");
        assert_eq!(length(Some(401.0), Some(403.4)), "6:41  file 2s longer");
        assert_eq!(length(Some(401.0), Some(330.0)), "6:41  file 1:11 shorter");
        assert_eq!(length(Some(401.0), None), "6:41  file length unknown");
        assert_eq!(length(None, None), "unknown");
        assert_eq!(format_seconds(59.4), "59s");
        assert_eq!(format_seconds(59.6), "1:00");
    }
}
