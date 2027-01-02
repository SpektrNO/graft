//! Screen state and key handling, independent of any terminal.

use oci_core::{ImageRef, RegistryCredentials, RunOptions};

use super::log::Log;
use crate::args::RunRequest;
use crate::run::Outcome;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Idle,
    Starting,
    Running,
    Stopping,
    Exited,
}

impl State {
    pub(super) fn label(self) -> &'static str {
        match self {
            State::Idle => "Idle",
            State::Starting => "Starting",
            State::Running => "Running",
            State::Stopping => "Stopping",
            State::Exited => "Exited",
        }
    }

    pub(super) fn is_active(self) -> bool {
        matches!(self, State::Starting | State::Running | State::Stopping)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Focus {
    Image,
    Tag,
    Username,
    Password,
    StartStop,
    PullAgain,
    Quit,
}

const ORDER: [Focus; 7] = [
    Focus::Image,
    Focus::Tag,
    Focus::Username,
    Focus::Password,
    Focus::StartStop,
    Focus::PullAgain,
    Focus::Quit,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Key {
    Char(char),
    Backspace,
    ClearField,
    Next,
    Previous,
    Enter,
    PageUp,
    PageDown,
    Interrupt,
}

/// Work the screen asks its driver to do.
pub(super) enum Action {
    None,
    Start(StartRequest),
    Stop,
    Quit,
}

pub(super) struct StartRequest {
    pub(super) request: RunRequest,
    /// Credentials typed on screen. `None` falls back to the environment.
    pub(super) credentials: Option<RegistryCredentials>,
}

pub(super) struct App {
    pub(super) image: String,
    pub(super) tag: String,
    pub(super) username: String,
    password: String,
    pub(super) focus: Focus,
    pub(super) state: State,
    pub(super) log: Log,
    pub(super) log_height: usize,
    quitting: bool,
}

impl Default for App {
    fn default() -> Self {
        Self {
            image: String::new(),
            tag: String::new(),
            username: String::new(),
            password: String::new(),
            focus: Focus::Image,
            state: State::Idle,
            log: Log::default(),
            log_height: 10,
            quitting: false,
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.clear_password();
    }
}

impl App {
    pub(super) fn masked_password(&self) -> String {
        "*".repeat(self.password.chars().count())
    }

    pub(super) fn clear_password(&mut self) {
        self.password.clear();
    }

    pub(super) fn is_quitting(&self) -> bool {
        self.quitting
    }

    pub(super) fn key(&mut self, key: Key) -> Action {
        match key {
            Key::Next => self.move_focus(1),
            Key::Previous => self.move_focus(ORDER.len() - 1),
            Key::PageUp => {
                let page = self.log_height.saturating_sub(1).max(1);
                self.log.scroll_up(page, self.log_height);
            }
            Key::PageDown => {
                let page = self.log_height.saturating_sub(1).max(1);
                self.log.scroll_down(page);
            }
            Key::Interrupt => return self.stop(),
            Key::Enter => {
                return match self.focus {
                    Focus::PullAgain => self.start(true),
                    Focus::Quit => self.quit(),
                    _ if self.state.is_active() => self.stop(),
                    _ => self.start(false),
                }
            }
            Key::Char(c) => {
                if let Some(field) = self.field() {
                    if !c.is_control() {
                        field.push(c);
                    }
                }
            }
            Key::Backspace => {
                if let Some(field) = self.field() {
                    field.pop();
                }
            }
            Key::ClearField => {
                if let Some(field) = self.field() {
                    field.clear();
                }
            }
        }
        Action::None
    }

    fn move_focus(&mut self, by: usize) {
        let at = ORDER.iter().position(|f| *f == self.focus).unwrap_or(0);
        self.focus = ORDER[(at + by) % ORDER.len()];
    }

    fn field(&mut self) -> Option<&mut String> {
        if self.state.is_active() {
            return None;
        }
        match self.focus {
            Focus::Image => Some(&mut self.image),
            Focus::Tag => Some(&mut self.tag),
            Focus::Username => Some(&mut self.username),
            Focus::Password => Some(&mut self.password),
            _ => None,
        }
    }

    fn start(&mut self, pull: bool) -> Action {
        if self.state.is_active() || self.quitting {
            return Action::None;
        }
        match self.start_request(pull) {
            Ok(start) => {
                self.state = State::Starting;
                self.focus = Focus::StartStop;
                self.log.follow();
                self.log
                    .push(&format!("graft: starting {}", start.request.image), false);
                Action::Start(start)
            }
            Err(message) => {
                self.log.follow();
                self.log.push(&format!("graft: {message}"), true);
                Action::None
            }
        }
    }

    fn start_request(&self, pull: bool) -> Result<StartRequest, String> {
        let image = self.image.trim();
        if image.is_empty() {
            return Err("enter an image".into());
        }
        let last = image.rsplit('/').next().unwrap_or(image);
        if image.contains('@') || (last.contains(':') && !image.contains("://")) {
            return Err("put the tag in the Tag field".into());
        }
        let tag = match self.tag.trim() {
            "" => "latest",
            tag => tag,
        };
        if tag.contains(['/', '@', ':']) {
            return Err("the Tag field takes a plain tag such as `latest`".into());
        }
        let reference = format!("{image}:{tag}");
        let parsed = ImageRef::parse(&reference).map_err(|e| e.to_string())?;

        let credentials = match (self.username.is_empty(), self.password.is_empty()) {
            (true, true) => None,
            (false, false) => Some(
                RegistryCredentials::new(&parsed.registry, &self.username, &self.password)
                    .map_err(|e| e.to_string())?,
            ),
            _ => return Err("enter both a username and a password, or neither".into()),
        };
        Ok(StartRequest {
            request: RunRequest {
                image: reference,
                pull,
                detach: false,
                backend: crate::args::Backend::Proot,
                debug: false,
                options: RunOptions::default(),
                binds: Vec::new(),
            },
            credentials,
        })
    }

    fn stop(&mut self) -> Action {
        if !self.state.is_active() {
            return Action::None;
        }
        let message = match self.state {
            State::Starting => "graft: stopping once preparation finishes",
            State::Running => "graft: stopping",
            _ => "graft: killing the container",
        };
        self.state = State::Stopping;
        self.log.push(message, false);
        Action::Stop
    }

    /// Stop any container, then leave.
    pub(super) fn quit(&mut self) -> Action {
        if !self.state.is_active() {
            self.clear_password();
            return Action::Quit;
        }
        if self.quitting {
            return self.stop();
        }
        self.quitting = true;
        if self.state == State::Stopping {
            return Action::None;
        }
        self.stop()
    }

    pub(super) fn started(&mut self) {
        if self.state == State::Starting {
            self.state = State::Running;
        }
    }

    /// Record the end of a run. Returns `Quit` when the user is leaving.
    pub(super) fn finished(&mut self, result: Result<Outcome, String>) -> Action {
        match result {
            Ok(Outcome::Exited(status)) => self
                .log
                .push(&format!("graft: exited with status {status}"), false),
            Ok(Outcome::Cancelled) => self.log.push("graft: stopped before starting", false),
            Err(message) => self.log.push(&format!("graft: {message}"), true),
        }
        self.state = State::Exited;
        if self.quitting {
            self.clear_password();
            Action::Quit
        } else {
            Action::None
        }
    }
}
