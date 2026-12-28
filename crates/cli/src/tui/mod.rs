//! `graft tui`: a full-screen view that runs one container at a time.

mod app;
mod attach;
mod log;
mod view;

use std::cell::Cell;
use std::io::{self, IsTerminal};
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use backend_proot::{OutputStream, ShutdownSignals, StopHandle};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

pub(crate) use attach::run as attach;

use crate::run::{run_captured, Capture, Outcome, RunContext, GRAFT_ERROR};
use app::{Action, App, Key, StartRequest};
use log::LineSplitter;

const TICK: Duration = Duration::from_millis(50);
/// Events buffered between the worker and the screen.
const QUEUE: usize = 1024;
/// Events handled per frame, so heavy output cannot starve input.
const BATCH: usize = 4096;

enum WorkerEvent {
    Message(String),
    Output(OutputStream, String),
    Started,
}

struct Worker {
    stop: StopHandle,
    events: Receiver<WorkerEvent>,
    handle: JoinHandle<(RunContext, Result<Outcome, String>)>,
}

/// The screen together with its worker thread.
struct Session {
    app: App,
    context: Option<RunContext>,
    worker: Option<Worker>,
    done: bool,
}

impl Session {
    fn new(context: RunContext) -> Self {
        Self {
            app: App::default(),
            context: Some(context),
            worker: None,
            done: false,
        }
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::None => {}
            Action::Start(start) => self.start(start, StopHandle::new()),
            Action::Stop => {
                if let Some(worker) = &self.worker {
                    worker.stop.stop();
                }
            }
            Action::Quit => self.done = true,
        }
    }

    fn start(&mut self, start: StartRequest, stop: StopHandle) {
        let Some(mut context) = self.context.take() else {
            return;
        };
        let (sender, events) = mpsc::sync_channel(QUEUE);
        let handle_stop = stop.clone();
        let handle = thread::spawn(move || {
            let result = work(start, &mut context, &handle_stop, &sender);
            (context, result)
        });
        self.worker = Some(Worker {
            stop,
            events,
            handle,
        });
    }

    /// Apply pending worker events and collect a finished worker.
    fn poll(&mut self) {
        let Some(worker) = &self.worker else {
            return;
        };
        let finished = worker.handle.is_finished();
        let limit = if finished { usize::MAX } else { BATCH };
        for event in worker.events.try_iter().take(limit) {
            match event {
                WorkerEvent::Message(message) => self.app.log.push(&message, false),
                WorkerEvent::Output(stream, line) => {
                    self.app.log.push(&line, stream == OutputStream::Stderr)
                }
                WorkerEvent::Started => self.app.started(),
            }
        }
        if finished {
            let worker = self.worker.take().expect("worker is present");
            let result = match worker.handle.join() {
                Ok((context, result)) => {
                    self.context = Some(context);
                    result
                }
                Err(_) => Err("the run worker failed".into()),
            };
            let action = self.app.finished(result);
            self.act(action);
        }
    }

    /// Stop any run and wait until its container is removed.
    fn shutdown(&mut self) {
        if let Some(worker) = self.worker.take() {
            if !worker.stop.is_requested() {
                worker.stop.stop();
            }
            drop(worker.events);
            let _ = worker.handle.join();
        }
        self.app.clear_password();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn work(
    start: StartRequest,
    context: &mut RunContext,
    stop: &StopHandle,
    sender: &SyncSender<WorkerEvent>,
) -> Result<Outcome, String> {
    let send = |event| {
        let _ = sender.send(event);
    };
    let splitters = Mutex::new([
        LineSplitter::new(OutputStream::Stdout),
        LineSplitter::new(OutputStream::Stderr),
    ]);
    let mut emit = |stream, line| send(WorkerEvent::Output(stream, line));
    let output = |stream, bytes: &[u8]| {
        let index = usize::from(stream == OutputStream::Stderr);
        let mut splitters = splitters.lock().unwrap_or_else(|e| e.into_inner());
        splitters[index].feed(bytes, &mut |stream, line| {
            send(WorkerEvent::Output(stream, line))
        });
    };
    let messages = |message: &str| send(WorkerEvent::Message(message.to_string()));
    let started = || send(WorkerEvent::Started);
    let capture = Capture {
        messages: &messages,
        output: &output,
        started: &started,
        stop,
    };

    let environment = start
        .credentials
        .map(|credentials| std::mem::replace(&mut context.credentials, Ok(Some(credentials))));
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        run_captured(&start.request, context, &capture)
    }))
    .unwrap_or_else(|_| Err("the run worker failed".into()));
    if let Some(environment) = environment {
        context.credentials = environment;
    }

    let mut splitters = splitters.into_inner().unwrap_or_else(|e| e.into_inner());
    for splitter in &mut splitters {
        splitter.finish(&mut emit);
    }
    result
}

/// Open the screen and return the process exit status.
pub(crate) fn run(context: RunContext) -> u8 {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        eprintln!("graft: tui needs a terminal on stdin and stdout");
        return GRAFT_ERROR;
    }
    let shutdown = match ShutdownSignals::install() {
        Ok(shutdown) => shutdown,
        Err(err) => {
            eprintln!("graft: cannot install signal handlers: {err}");
            return GRAFT_ERROR;
        }
    };
    let result = Screen::open().and_then(|mut screen| {
        let mut session = Session::new(context);
        let result = event_loop(&mut screen.terminal, &mut session, &shutdown);
        session.shutdown();
        result
    });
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
    session: &mut Session,
    shutdown: &ShutdownSignals,
) -> io::Result<()> {
    // crossterm can spin forever once the terminal hangs up, so input is read
    // on its own thread and this loop stays free to notice shutdown signals.
    let (sender, input) = mpsc::channel();
    thread::spawn(move || loop {
        let event = event::read();
        let failed = event.is_err();
        if sender.send(event).is_err() || failed {
            return;
        }
    });
    while !session.done {
        if shutdown.received().is_some() {
            break;
        }
        session.poll();
        if session.done {
            break;
        }
        terminal.draw(|frame| view::draw(frame, &mut session.app))?;
        match input.recv_timeout(TICK) {
            Ok(event) => {
                if let Event::Key(key) = event? {
                    if let Some(key) = translate(key) {
                        let action = session.app.key(key);
                        session.act(action);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(())
}

fn translate(key: KeyEvent) -> Option<Key> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    Some(match key.code {
        KeyCode::Char('c') if control => Key::Interrupt,
        KeyCode::Char('u') if control => Key::ClearField,
        KeyCode::Char(_) if control || key.modifiers.contains(KeyModifiers::ALT) => return None,
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Tab | KeyCode::Down => Key::Next,
        KeyCode::BackTab | KeyCode::Up => Key::Previous,
        KeyCode::Enter => Key::Enter,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        _ => return None,
    })
}

/// Raw mode and the alternate screen, restored on drop.
struct Screen {
    closing: Rc<Cell<bool>>,
    terminal: Terminal<CrosstermBackend<Output>>,
}

impl Screen {
    fn open() -> io::Result<Self> {
        let previous = panic::take_hook();
        let main = thread::current().id();
        panic::set_hook(Box::new(move |info| {
            if thread::current().id() == main {
                restore();
                previous(info);
            }
        }));
        enable_raw_mode()?;
        let closing = Rc::new(Cell::new(false));
        let opened = execute!(io::stdout(), EnterAlternateScreen).and_then(|()| {
            Terminal::new(CrosstermBackend::new(Output {
                closing: closing.clone(),
            }))
        });
        match opened {
            Ok(terminal) => Ok(Self { terminal, closing }),
            Err(err) => {
                restore();
                Err(err)
            }
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        // ratatui reports a failed cursor restore with `eprintln!`, which
        // panics once the terminal is gone.
        self.closing.set(true);
        let _ = self.terminal.show_cursor();
        restore();
    }
}

/// Stdout that ignores write errors while the screen is closing.
struct Output {
    closing: Rc<Cell<bool>>,
}

impl io::Write for Output {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match io::stdout().write(buf) {
            Err(_) if self.closing.get() => Ok(buf.len()),
            result => result,
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match io::stdout().flush() {
            Err(_) if self.closing.get() => Ok(()),
            result => result,
        }
    }
}

fn restore() {
    let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
    let _ = disable_raw_mode();
}

#[cfg(test)]
mod tests;
