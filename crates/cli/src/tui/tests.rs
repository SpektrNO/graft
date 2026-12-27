use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use backend_proot::{ProotBackend, ProotHost};
use oci_core::{HostContext, ImageRef, RegistryCredentials, RunOptions};
use ratatui::backend::TestBackend;

use super::app::{Focus, State};
use super::*;
use crate::run::common::{script_lock, FakeRegistry, Fixture, Image};

const USER: &str = "alice";
const PASSWORD: &str = "s3cret-pass";
const BASIC: &str = "Basic YWxpY2U6czNjcmV0LXBhc3M=";

struct Setup {
    fixture: Fixture,
    registry: FakeRegistry,
    session: Session,
}

impl Setup {
    fn new() -> Self {
        let fixture = Fixture::new();
        let proot = fixture.fake_proot_body("echo hello\necho oops >&2\nexit 3");
        let registry = FakeRegistry::start(Image::new());
        let context = RunContext {
            store_root: Ok(fixture.store()),
            registry_base_url: Some(registry.base_url.clone()),
            credentials: Ok(None),
            host: HostContext {
                termux_resolv_conf: None,
                android_dns: Vec::new(),
                device_root: PathBuf::from("/"),
                stdio_ttys: Vec::new(),
                fallback_dns_env: None,
            },
            term: Some("xterm".into()),
            backend: ProotBackend::with_host(ProotHost {
                proot_override: Some(proot),
                tmpdir: Some(fixture.base.clone()),
                ..ProotHost::default()
            }),
        };
        Self {
            fixture,
            registry,
            session: Session::new(context),
        }
    }

    fn fill(&mut self, image: &str, user: &str, password: &str) {
        self.session.app.image = image.into();
        self.session.app.username = user.into();
        self.session.app.focus = Focus::Password;
        self.session.app.key(Key::ClearField);
        for c in password.chars() {
            self.session.app.key(Key::Char(c));
        }
        self.session.app.focus = Focus::StartStop;
    }

    fn press(&mut self, key: Key) {
        let action = self.session.app.key(key);
        self.session.act(action);
    }

    fn wait_for(&mut self, state: State) {
        let start = Instant::now();
        while self.session.app.state != state {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "stuck in {:?}: {:?}",
                self.session.app.state,
                self.session.app.log.all()
            );
            self.session.poll();
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn log(&self) -> String {
        self.session.app.log.all().join("\n")
    }

    /// A fake `proot` that blocks on a FIFO until it is killed.
    fn block(&self) -> PathBuf {
        let fifo = self.fixture.path("fifo");
        let path = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: `path` is a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        self.fixture.fake_proot_body(&format!(
            "echo serving\nread line < '{}'\nexit 0",
            fifo.display()
        ));
        fifo
    }
}

fn open_pty() -> (fs::File, fs::File, PathBuf) {
    use std::os::fd::FromRawFd;
    let (mut master, mut slave) = (0, 0);
    let mut name = [0 as libc::c_char; 128];
    // SAFETY: every pointer refers to a live local of the expected type.
    let result = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            name.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    assert_eq!(result, 0);
    // SAFETY: openpty returned two owned descriptors and a NUL-terminated name.
    unsafe {
        let path = std::ffi::CStr::from_ptr(name.as_ptr()).to_str().unwrap();
        (
            fs::File::from_raw_fd(master),
            fs::File::from_raw_fd(slave),
            PathBuf::from(path),
        )
    }
}

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        app.key(Key::Char(c));
    }
}

fn start(app: &mut App) -> StartRequest {
    match app.key(Key::Enter) {
        Action::Start(start) => start,
        _ => panic!("did not start: {:?}", app.log.all()),
    }
}

#[test]
fn start_builds_a_plain_run_request() {
    let mut app = App::default();
    type_text(&mut app, "myuser/api");
    let request = start(&mut app).request;
    assert_eq!(request.image, "myuser/api:latest");
    assert!(!request.pull);
    assert_eq!(request.options, RunOptions::default());
    assert!(request.binds.is_empty());
    assert_eq!(app.state, State::Starting);

    let mut app = App::default();
    app.image = "localhost:5000/org/api".into();
    app.tag = "v1.2".into();
    app.focus = Focus::PullAgain;
    let request = start(&mut app).request;
    assert_eq!(request.image, "localhost:5000/org/api:v1.2");
    assert!(request.pull);
}

#[test]
fn invalid_fields_are_reported() {
    let digest = format!("alpine@sha256:{}", "a".repeat(64));
    let cases = [
        ("", "", "", "", "enter an image"),
        ("alpine:3.20", "", "", "", "Tag field"),
        ("ghcr.io/org/app:v1", "", "", "", "Tag field"),
        (digest.as_str(), "", "", "", "Tag field"),
        ("alpine", "a/b", "", "", "plain tag"),
        ("https://example.com/app", "", "", "", "scheme"),
        ("alpine", "", USER, "", "both a username"),
        ("alpine", "", "", PASSWORD, "both a username"),
        ("alpine", "", "a:b", PASSWORD, "cannot contain"),
    ];
    for (image, tag, user, password, expected) in cases {
        let mut app = App::default();
        app.image = image.into();
        app.tag = tag.into();
        app.username = user.into();
        app.focus = Focus::Password;
        type_text(&mut app, password);
        assert!(matches!(app.key(Key::Enter), Action::None), "{image}");
        let log = app.log.all().join("\n");
        assert!(log.contains(expected), "{image}: {log}");
        assert!(!log.contains(PASSWORD));
        assert_eq!(app.state, State::Idle);
    }
}

#[test]
fn screen_credentials_belong_to_the_image_registry() {
    let mut app = App::default();
    app.image = "ghcr.io/org/app".into();
    app.username = USER.into();
    app.focus = Focus::Password;
    type_text(&mut app, PASSWORD);
    assert_eq!(app.masked_password(), "*".repeat(PASSWORD.len()));
    let credentials = start(&mut app).credentials.unwrap();
    assert!(credentials.applies_to(&ImageRef::parse("ghcr.io/org/app").unwrap()));
    assert!(!credentials.applies_to(&ImageRef::parse("org/app").unwrap()));

    app.finished(Ok(Outcome::Exited(0)));
    assert!(matches!(app.quit(), Action::Quit));
    assert_eq!(app.masked_password(), "");
}

#[test]
fn keys_move_focus_and_edit_fields() {
    let mut app = App::default();
    type_text(&mut app, "abcx");
    app.key(Key::Backspace);
    assert_eq!(app.image, "abc");
    app.key(Key::ClearField);
    assert_eq!(app.image, "");
    app.key(Key::Next);
    assert_eq!(app.focus, Focus::Tag);
    app.key(Key::Previous);
    app.key(Key::Previous);
    assert_eq!(app.focus, Focus::Quit);
    assert!(matches!(app.key(Key::Interrupt), Action::None));
    assert!(matches!(app.key(Key::Enter), Action::Quit));
}

#[test]
fn running_locks_fields_and_stops_on_enter() {
    let mut app = App::default();
    app.image = "alpine".into();
    start(&mut app);
    app.focus = Focus::Image;
    type_text(&mut app, "x");
    assert_eq!(app.image, "alpine");
    app.focus = Focus::PullAgain;
    assert!(matches!(app.key(Key::Enter), Action::None));

    app.started();
    assert_eq!(app.state, State::Running);
    app.focus = Focus::StartStop;
    assert!(matches!(app.key(Key::Enter), Action::Stop));
    assert_eq!(app.state, State::Stopping);
    assert!(matches!(app.key(Key::Interrupt), Action::Stop));
    assert!(matches!(
        app.finished(Ok(Outcome::Exited(143))),
        Action::None
    ));
    assert_eq!(app.state, State::Exited);
    assert_eq!(
        app.log.all().last().unwrap(),
        "graft: exited with status 143"
    );
}

#[test]
fn stop_during_starting_stays_stopping() {
    let mut app = App::default();
    app.image = "alpine".into();
    start(&mut app);
    assert!(matches!(app.key(Key::Interrupt), Action::Stop));
    app.started();
    assert_eq!(app.state, State::Stopping);
}

#[test]
fn quit_stops_first() {
    let mut app = App::default();
    app.image = "alpine".into();
    start(&mut app);
    app.started();
    app.focus = Focus::Quit;
    assert!(matches!(app.key(Key::Enter), Action::Stop));
    assert!(app.is_quitting());
    assert!(matches!(
        app.finished(Ok(Outcome::Exited(143))),
        Action::Quit
    ));
}

#[test]
fn translates_terminal_keys() {
    let key = |code, modifiers| translate(KeyEvent::new(code, modifiers));
    assert_eq!(key(KeyCode::Tab, KeyModifiers::NONE), Some(Key::Next));
    assert_eq!(
        key(KeyCode::Char('c'), KeyModifiers::CONTROL),
        Some(Key::Interrupt)
    );
    assert_eq!(
        key(KeyCode::Char('A'), KeyModifiers::SHIFT),
        Some(Key::Char('A'))
    );
    assert_eq!(key(KeyCode::Char('x'), KeyModifiers::CONTROL), None);
    assert_eq!(key(KeyCode::PageUp, KeyModifiers::NONE), Some(Key::PageUp));
}

#[test]
fn draws_a_narrow_screen_with_a_masked_password() {
    let mut app = App::default();
    app.image = "myuser/api".into();
    app.focus = Focus::Password;
    type_text(&mut app, PASSWORD);
    app.log.push("listening on :8080", false);
    app.log.push("\u{1b}[31mwarning", true);
    let mut terminal = Terminal::new(TestBackend::new(40, 16)).unwrap();
    terminal.draw(|frame| view::draw(frame, &mut app)).unwrap();
    let screen: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    for expected in [
        "Graft",
        "[Idle]",
        "myuser/api",
        "***********",
        "[ Start ]",
        "listening on :8080",
        "ERR  warning",
    ] {
        assert!(screen.contains(expected), "{expected} missing: {screen}");
    }
    assert!(!screen.contains(PASSWORD));

    let mut tiny = Terminal::new(TestBackend::new(8, 4)).unwrap();
    tiny.draw(|frame| view::draw(frame, &mut app)).unwrap();
}

fn screen_rows(terminal: &mut Terminal<TestBackend>, app: &mut App) -> Vec<String> {
    terminal.draw(|frame| view::draw(frame, app)).unwrap();
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect()
}

#[test]
fn long_log_lines_wrap_at_40_columns() {
    let mut app = App::default();
    let mut terminal = Terminal::new(TestBackend::new(40, 24)).unwrap();
    let error = "graft: authentication failed for `registry-1.docker.io/org/app:latest`: token service rejected the credentials (HTTP 401)";
    let json = r#"{"level":"info","ts":"2026-12-27T23:43:00Z","caller":"podinfo/main.go","msg":"Starting podinfo"}"#;
    app.log.push(error, true);
    app.log.push(json, true);
    let rows = screen_rows(&mut terminal, &mut app);
    let text: String = rows.iter().map(|row| row.trim_end()).collect();
    for expected in ["(HTTP 401)", r#""msg":"Starting"#, "podinfo\"}"] {
        assert!(text.contains(expected), "{expected} missing: {rows:#?}");
    }
    assert_eq!(
        rows.iter().filter(|row| row.starts_with("ERR  ")).count(),
        2
    );

    // Following shows the end of a line taller than the log window.
    let mut app = App::default();
    screen_rows(&mut terminal, &mut app);
    let height = app.log_height;
    let tall: String = (0..height + 3).map(|i| format!("{i:0>40}")).collect();
    app.log.push(&tall, false);
    let rows = screen_rows(&mut terminal, &mut app);
    let row = |i: usize| format!("{i:0>40}");
    assert!(rows.contains(&row(height + 2)));
    assert!(!rows.contains(&row(0)));

    app.key(Key::PageUp);
    let before = screen_rows(&mut terminal, &mut app);
    assert!(before.contains(&row(0)));
    app.log.push(&"x".repeat(100), false);
    assert_eq!(screen_rows(&mut terminal, &mut app), before);

    for _ in 0..5 {
        app.key(Key::PageDown);
    }
    assert!(app.log.is_following());
    let rows = screen_rows(&mut terminal, &mut app);
    assert!(rows.iter().any(|row| row.trim_end() == "x".repeat(20)));
}

#[test]
fn session_runs_and_reuses_the_image() {
    let _lock = script_lock();
    let mut s = Setup::new();
    s.fill("alpine", "", "");
    s.press(Key::Enter);
    s.wait_for(State::Exited);
    let log = s.log();
    for expected in [
        "graft: pulling alpine:latest",
        "hello",
        "oops",
        "graft: exited with status 3",
    ] {
        assert!(log.contains(expected), "{expected} missing: {log}");
    }
    assert!(s
        .session
        .app
        .log
        .visible(100)
        .iter()
        .any(|l| l.text == "oops" && l.stderr));
    let args = s.fixture.recorded();
    assert!(args.ends_with(&["sh".into(), "-c".into(), "true".into()]));
    assert!(!args.iter().any(|arg| arg.starts_with("TERM=")));
    assert_eq!(s.fixture.containers(), 0);

    let requests = s.registry.requests();
    s.press(Key::Enter);
    s.wait_for(State::Exited);
    assert_eq!(s.registry.requests(), requests);

    s.session.app.focus = Focus::PullAgain;
    s.press(Key::Enter);
    s.wait_for(State::Exited);
    assert!(s.registry.requests() > requests);
}

#[test]
fn captured_runs_do_not_bind_the_terminal() {
    let _lock = script_lock();
    let mut s = Setup::new();
    let (_master, _slave, pts) = open_pty();
    let bound = format!(":{}", pts.display());
    s.session.context.as_mut().unwrap().host.stdio_ttys = vec![pts];

    let request = crate::args::RunRequest {
        image: "alpine".into(),
        pull: false,
        options: RunOptions::default(),
        binds: Vec::new(),
    };
    s.fixture.fake_proot(0);
    crate::run::run(&request, s.session.context.as_ref().unwrap());
    assert!(s.fixture.recorded().iter().any(|a| a.ends_with(&bound)));

    s.fill("alpine", "", "");
    s.press(Key::Enter);
    s.wait_for(State::Exited);
    assert!(!s.fixture.recorded().iter().any(|a| a.ends_with(&bound)));
}

#[test]
fn session_keeps_credentials_private() {
    let _lock = script_lock();
    let mut s = Setup::new();
    s.registry.require_basic(BASIC);
    s.fill("org/app", USER, PASSWORD);
    s.press(Key::Enter);
    s.wait_for(State::Exited);
    assert!(s.log().contains("exited with status 3"), "{}", s.log());
    let seen = s.log() + &s.fixture.recorded().join("\n");
    for secret in [USER, PASSWORD, &BASIC[6..]] {
        assert!(!seen.contains(secret), "{secret} leaked: {seen}");
    }
    assert!(s
        .session
        .context
        .as_ref()
        .unwrap()
        .credentials
        .as_ref()
        .unwrap()
        .is_none());

    s.session.context.as_mut().unwrap().credentials = Ok(Some(
        RegistryCredentials::new("docker.io", USER, PASSWORD).unwrap(),
    ));
    s.fill("org/app", "", "");
    s.session.app.focus = Focus::PullAgain;
    s.press(Key::Enter);
    s.wait_for(State::Exited);
    assert_eq!(
        s.log().matches("exited with status 3").count(),
        2,
        "{}",
        s.log()
    );

    s.fill("org/app", USER, "wrong-pass");
    s.session.app.focus = Focus::PullAgain;
    s.press(Key::Enter);
    s.wait_for(State::Exited);
    assert!(s.log().contains("rejected the credentials"), "{}", s.log());
    assert!(!s.log().contains("wrong-pass"));
}

#[test]
fn stop_during_preparation_skips_the_guest() {
    let _lock = script_lock();
    let mut s = Setup::new();
    s.fill("alpine", "", "");
    let Action::Start(start) = s.session.app.key(Key::Enter) else {
        panic!("did not start");
    };
    let stop = StopHandle::new();
    stop.stop();
    s.session.start(start, stop);
    s.wait_for(State::Exited);
    assert!(s.log().contains("stopped before starting"), "{}", s.log());
    assert!(!s.fixture.was_run());
    assert_eq!(s.fixture.containers(), 0);
}

#[test]
fn quitting_stops_the_container_and_removes_it() {
    let _lock = script_lock();
    let mut s = Setup::new();
    s.block();
    s.fill("alpine", "", "");
    let Action::Start(start) = s.session.app.key(Key::Enter) else {
        panic!("did not start");
    };
    s.session
        .start(start, StopHandle::with_grace(Duration::from_millis(100)));
    s.wait_for(State::Running);
    let begun = Instant::now();
    while !s.log().contains("serving") {
        assert!(begun.elapsed() < Duration::from_secs(10));
        s.session.poll();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(s.fixture.containers(), 1);
    s.session.app.focus = Focus::Quit;
    s.press(Key::Enter);
    s.wait_for(State::Exited);
    assert!(s.session.done);
    assert!(s.log().contains("exited with status 137"), "{}", s.log());
    assert_eq!(s.fixture.containers(), 0);
}

#[test]
fn shutdown_cleans_up_a_running_container() {
    let _lock = script_lock();
    let mut s = Setup::new();
    s.block();
    s.fill("alpine", "", "");
    let Action::Start(start) = s.session.app.key(Key::Enter) else {
        panic!("did not start");
    };
    s.session
        .start(start, StopHandle::with_grace(Duration::from_millis(100)));
    s.wait_for(State::Running);
    s.session.shutdown();
    assert_eq!(s.fixture.containers(), 0);
}
