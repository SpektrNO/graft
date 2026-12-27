//! Draws the screen in one column.

use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use super::app::{App, Focus, State};
use super::log::STDERR_MARK;

const LABEL_WIDTH: usize = 10;

pub(super) fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let width = usize::from(area.width);
    let [header, fields, buttons, top, log, bottom, help] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(4),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(2),
    ])
    .areas(area);
    app.log_height = usize::from(log.height).max(1);
    app.log
        .resize(usize::from(log.width).max(1), app.log_height);

    let status = format!("[{}]", app.state.label());
    let gap = width.saturating_sub(5 + status.len()).max(1);
    let color = match app.state {
        State::Running => Color::Green,
        State::Starting | State::Stopping => Color::Yellow,
        State::Idle | State::Exited => Color::Gray,
    };
    frame.render_widget(
        Line::from(vec![
            Span::styled("Graft", Style::new().add_modifier(Modifier::BOLD)),
            Span::raw(" ".repeat(gap)),
            Span::styled(status, Style::new().fg(color)),
        ]),
        header,
    );

    let password = app.masked_password();
    let rows = [
        (
            Focus::Image,
            "Image",
            app.image.as_str(),
            "stefanprodan/podinfo",
        ),
        (Focus::Tag, "Tag", app.tag.as_str(), "latest"),
        (
            Focus::Username,
            "Username",
            app.username.as_str(),
            "optional",
        ),
        (Focus::Password, "Password", password.as_str(), "optional"),
    ];
    let lines: Vec<Line> = rows
        .into_iter()
        .map(|(focus, label, value, hint)| field(app, focus, label, value, hint, width))
        .collect();
    frame.render_widget(Paragraph::new(lines), fields);

    let active = app.state.is_active();
    let buttons_row = [
        (
            Focus::StartStop,
            if active { "Stop" } else { "Start" },
            true,
        ),
        (Focus::PullAgain, "Pull again", !active),
        (Focus::Quit, "Quit", true),
    ];
    let mut spans = Vec::new();
    for (focus, label, enabled) in buttons_row {
        let mut style = Style::new();
        if !enabled {
            style = style.fg(Color::DarkGray);
        }
        if app.focus == focus {
            style = style.add_modifier(Modifier::REVERSED);
        }
        spans.push(Span::styled(format!("[ {label} ]"), style));
        spans.push(Span::raw(" "));
    }
    frame.render_widget(Line::from(spans), buttons);

    let rule = "-".repeat(width);
    let title = if app.log.is_following() {
        rule.clone()
    } else {
        let label = "-- scrolled --";
        format!("{label}{}", "-".repeat(width.saturating_sub(label.len())))
    };
    frame.render_widget(Line::raw(title), top);
    frame.render_widget(Line::raw(rule), bottom);

    let lines: Vec<Line> = app
        .log
        .visible(app.log_height)
        .into_iter()
        .map(|row| {
            if row.marked {
                Line::from(vec![
                    Span::styled(STDERR_MARK, Style::new().fg(Color::Red)),
                    Span::raw(row.text),
                ])
            } else {
                Line::raw(row.text)
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), log);

    let first = if app.is_quitting() {
        "Stopping before exit"
    } else {
        "Tab: next field  Enter: start/stop"
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::raw(first),
            Line::raw("PgUp/PgDn: scroll log  Ctrl-C: stop"),
        ])
        .style(Style::new().fg(Color::Gray)),
        help,
    );
}

fn field<'a>(
    app: &App,
    focus: Focus,
    label: &'a str,
    value: &'a str,
    hint: &'a str,
    width: usize,
) -> Line<'a> {
    let focused = app.focus == focus;
    let label_style = if focused {
        Style::new().add_modifier(Modifier::REVERSED)
    } else {
        Style::new()
    };
    let mut spans = vec![Span::styled(format!("{label:<LABEL_WIDTH$}"), label_style)];
    let room = width.saturating_sub(LABEL_WIDTH + 1);
    if value.is_empty() && !focused {
        spans.push(Span::styled(hint, Style::new().fg(Color::DarkGray)));
    } else {
        spans.push(Span::raw(tail(value, room)));
    }
    if focused && !app.state.is_active() {
        spans.push(Span::styled(
            "_",
            Style::new().add_modifier(Modifier::SLOW_BLINK),
        ));
    }
    Line::from(spans)
}

/// The last `room` characters of `value`.
fn tail(value: &str, room: usize) -> &str {
    let count = value.chars().count();
    if count <= room {
        return value;
    }
    value
        .char_indices()
        .nth(count - room)
        .map_or("", |(at, _)| &value[at..])
}
