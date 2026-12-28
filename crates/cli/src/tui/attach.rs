//! `graft tui --attach ID`: a viewer that tails one detached container's log.

use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;

use backend_proot::{OutputStream, ShutdownSignals};
use crossterm::event::{self, Event};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal};

use super::app::{Key, State};
use super::log::{sanitize, LineSplitter, Log};
use super::{translate, Output, Screen, TICK};
use crate::detach::records::{self, Status};
use crate::detach::{open_records, request_stop, LogTail, TailEvent, LOG_CAP};
use crate::run::{RunContext, GRAFT_ERROR};

/// Log bytes read when the viewer opens.
const INITIAL: u64 = 1024 * 1024;
/// Log bytes read on each tick.
const PER_TICK: usize = 64 * 1024;

pub(super) struct Viewer {
    dir: PathBuf,
    pub(super) id: String,
    pub(super) image: String,
    pub(super) state: State,
    pub(super) quit_focused: bool,
    pub(super) log: Log,
    log_height: usize,
    tail: LogTail,
    splitter: LineSplitter,
    /// Dropping the partial line at the start of a mid-file read.
    skipping: bool,
    pub(super) done: bool,
}

impl Viewer {
    pub(super) fn open(root: &std::path::Path, id: &str, cap: u64) -> Result<Self, String> {
        let store = open_records(root)?.ok_or_else(|| records::unknown(id))?;
        let record = records::find(&store, id)?;
        let dir = records::dir(&store, id);
        let fail = |err: io::Error| format!("cannot read the log of container {id}: {err}");
        let mut tail = LogTail::open(&dir, cap).map_err(fail)?;
        let skipping = tail.skip_to_last(INITIAL).map_err(fail)?;
        let mut viewer = Self {
            dir,
            id: id.to_string(),
            image: sanitize(&record.image),
            state: State::Running,
            quit_focused: false,
            log: Log::default(),
            log_height: 10,
            tail,
            splitter: LineSplitter::new(OutputStream::Stdout),
            skipping,
            done: false,
        };
        let held = records::is_held(&viewer.dir)?;
        viewer.read(INITIAL as usize).map_err(fail)?;
        if !held {
            viewer.finish();
        }
        Ok(viewer)
    }

    fn read(&mut self, limit: usize) -> io::Result<()> {
        for event in self.tail.poll(limit)? {
            match event {
                TailEvent::Bytes(bytes) => self.feed(&bytes),
                TailEvent::Gap => {
                    self.flush();
                    self.skipping = false;
                    self.log.push("graft: some log output was dropped", false);
                }
            }
        }
        Ok(())
    }

    fn feed(&mut self, mut bytes: &[u8]) {
        if self.skipping {
            let Some(end) = bytes.iter().position(|&b| b == b'\n') else {
                return;
            };
            bytes = &bytes[end + 1..];
            self.skipping = false;
        }
        let log = &mut self.log;
        self.splitter
            .feed(bytes, &mut |_, line| log.push(&line, false));
    }

    fn flush(&mut self) {
        let log = &mut self.log;
        self.splitter.finish(&mut |_, line| log.push(&line, false));
    }

    /// Read new output and notice the end of the container.
    pub(super) fn poll(&mut self) {
        if self.state == State::Exited {
            return;
        }
        let held = records::is_held(&self.dir).unwrap_or(false);
        if !held {
            self.finish();
            return;
        }
        if let Err(err) = self.read(PER_TICK) {
            self.log
                .push(&format!("graft: cannot read the log: {err}"), false);
        }
    }

    fn finish(&mut self) {
        if let Err(err) = self.read(usize::MAX) {
            self.log
                .push(&format!("graft: cannot read the log: {err}"), false);
        }
        self.flush();
        let message = match records::read(&self.dir, &self.id) {
            Ok(record) if record.status == Status::Exited => match record.error {
                Some(error) => format!("graft: {error}"),
                None => format!(
                    "graft: exited with status {}",
                    record.exit_code.unwrap_or(0)
                ),
            },
            _ => format!("graft: container {} is gone", self.id),
        };
        self.log.push(&message, false);
        self.state = State::Exited;
    }

    pub(super) fn key(&mut self, key: Key) {
        let page = self.log_height.saturating_sub(1).max(1);
        match key {
            Key::Next | Key::Previous => self.quit_focused = !self.quit_focused,
            Key::PageUp => self.log.scroll_up(page, self.log_height),
            Key::PageDown => self.log.scroll_down(page),
            Key::Interrupt => self.stop(),
            Key::Enter if self.quit_focused => self.done = true,
            Key::Enter => self.stop(),
            Key::Char(_) | Key::Backspace | Key::ClearField => {}
        }
    }

    fn stop(&mut self) {
        if !self.state.is_active() {
            return;
        }
        let sent =
            records::read(&self.dir, &self.id).and_then(|record| request_stop(&self.dir, &record));
        match sent {
            Ok(()) => {
                let message = if self.state == State::Running {
                    "graft: stopping"
                } else {
                    "graft: killing the container"
                };
                self.state = State::Stopping;
                self.log.push(message, false);
            }
            Err(err) => self.log.push(&format!("graft: {err}"), false),
        }
    }
}

pub(super) fn draw(frame: &mut Frame, viewer: &mut Viewer) {
    let area = frame.area();
    let width = usize::from(area.width);
    let [header, info, buttons, top, log, bottom, help] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(2),
    ])
    .areas(area);
    viewer.log_height = usize::from(log.height).max(1);
    viewer
        .log
        .resize(usize::from(log.width).max(1), viewer.log_height);

    let status = format!("[{}]", viewer.state.label());
    let gap = width.saturating_sub(5 + status.len()).max(1);
    let color = match viewer.state {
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
    frame.render_widget(Line::raw(format!("{}  {}", viewer.id, viewer.image)), info);

    let button = |label: &str, focused: bool, enabled: bool| {
        let mut style = Style::new();
        if !enabled {
            style = style.fg(Color::DarkGray);
        }
        if focused {
            style = style.add_modifier(Modifier::REVERSED);
        }
        Span::styled(format!("[ {label} ]"), style)
    };
    frame.render_widget(
        Line::from(vec![
            button("Stop", !viewer.quit_focused, viewer.state.is_active()),
            Span::raw(" "),
            button("Quit", viewer.quit_focused, true),
        ]),
        buttons,
    );

    let rule = "-".repeat(width);
    let title = if viewer.log.is_following() {
        rule.clone()
    } else {
        let label = "-- scrolled --";
        format!("{label}{}", "-".repeat(width.saturating_sub(label.len())))
    };
    frame.render_widget(Line::raw(title), top);
    frame.render_widget(Line::raw(rule), bottom);
    let lines: Vec<Line> = viewer
        .log
        .visible(viewer.log_height)
        .into_iter()
        .map(|row| Line::raw(row.text))
        .collect();
    frame.render_widget(Paragraph::new(lines), log);
    frame.render_widget(
        Paragraph::new(vec![
            Line::raw("Tab: next button  Enter: select"),
            Line::raw("PgUp/PgDn: scroll log  Ctrl-C: stop"),
        ])
        .style(Style::new().fg(Color::Gray)),
        help,
    );
}

/// Open the viewer and return the process exit status.
pub(crate) fn run(context: RunContext, id: &str) -> u8 {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        eprintln!("graft: tui needs a terminal on stdin and stdout");
        return GRAFT_ERROR;
    }
    let opened = context
        .store_root
        .and_then(|root| Viewer::open(&root, id, LOG_CAP));
    let mut viewer = match opened {
        Ok(viewer) => viewer,
        Err(err) => {
            eprintln!("graft: {err}");
            return GRAFT_ERROR;
        }
    };
    let shutdown = match ShutdownSignals::install() {
        Ok(shutdown) => shutdown,
        Err(err) => {
            eprintln!("graft: cannot install signal handlers: {err}");
            return GRAFT_ERROR;
        }
    };
    let result = Screen::open()
        .and_then(|mut screen| event_loop(&mut screen.terminal, &mut viewer, &shutdown));
    if let Some(signal) = shutdown.received() {
        return u8::try_from(128 + signal).unwrap_or(GRAFT_ERROR);
    }
    match result {
        Ok(()) => 0,
        Err(err) => {
            use std::io::Write;
            let _ = writeln!(io::stderr(), "graft: terminal error: {err}");
            GRAFT_ERROR
        }
    }
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<Output>>,
    viewer: &mut Viewer,
    shutdown: &ShutdownSignals,
) -> io::Result<()> {
    // Read input on its own thread for the same reason as the plain screen.
    let (sender, input) = mpsc::channel();
    thread::spawn(move || loop {
        let event = event::read();
        let failed = event.is_err();
        if sender.send(event).is_err() || failed {
            return;
        }
    });
    while !viewer.done && shutdown.received().is_none() {
        viewer.poll();
        terminal.draw(|frame| draw(frame, viewer))?;
        match input.recv_timeout(TICK) {
            Ok(event) => {
                if let Event::Key(key) = event? {
                    if let Some(key) = translate(key) {
                        viewer.key(key);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(())
}
