//! The launcher side of `graft run -d` and the supervisor it starts.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use backend_proot::{DetachedRun, SupervisorSignals};
use oci_core::digest::hex_encode;
use oci_core::{layers_from_manifest, remove_container, Digest, PreparedContainer, Store};
use runtime_api::RuntimeSpec;
use serde::{Deserialize, Serialize};

use super::log::{LogWriter, LOG_CAP};
use super::record::{self, State, Status};
use crate::args::{RunRequest, SuperviseRequest};
use crate::run::{exit_status, prepare, report, text, to_stderr, validate, RunContext, Setup};
use crate::spec::to_runtime_spec;
use crate::sys;

const STOP_GRACE: Duration = Duration::from_secs(10);
const REGISTRY_PREFIX: &str = "GRAFT_REGISTRY_";
/// Set by `termux-exec` when it starts programs through the system linker.
const LINKER_EXE: &str = "TERMUX_EXEC__PROC_SELF_EXE";

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum Startup {
    Ready { ready: bool },
    Failed { error: String },
}

/// `graft run -d`: prepare an image, start its supervisor, and print the id.
pub(crate) fn start(request: &RunRequest, context: &RunContext) -> u8 {
    report(launch(request, context).map(|id| {
        println!("{id}");
        0
    }))
}

fn launch(request: &RunRequest, context: &RunContext) -> Result<String, String> {
    if request.backend == crate::args::Backend::Native {
        return Err(crate::args::NATIVE_UNSUPPORTED.into());
    }
    let setup = Setup::new(request, context)?;
    record::sweep(&setup.store, &to_stderr)?;
    let image = setup.load_image(request, context, &to_stderr)?;
    let store = setup.store;
    record::create_root(&store)?;
    let id = new_id(&store)?;

    let mut binds = Vec::with_capacity(setup.options.binds.len());
    for bind in &setup.options.binds {
        let host = std::path::absolute(&bind.host).map_err(text)?;
        let host = host
            .to_str()
            .ok_or_else(|| format!("bind host {} is not valid UTF-8", host.display()))?;
        binds.push(format!("{host}:{}", bind.guest));
    }
    let supervise = SuperviseRequest {
        id: id.clone(),
        digest: image.manifest_digest.as_str(),
        run: RunRequest {
            image: request.image.clone(),
            pull: false,
            detach: true,
            backend: crate::args::Backend::Proot,
            debug: false,
            options: request.options.clone(),
            binds,
        },
    };

    let store_root = std::path::absolute(store.root()).map_err(text)?;
    let (channel, theirs) =
        UnixStream::pair().map_err(|e| format!("cannot create the startup channel: {e}"))?;
    let mut command = Command::new(own_exe()?);
    command
        .args(supervise.to_args())
        .env("GRAFT_STORE", store_root)
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, _) in std::env::vars_os() {
        if name
            .as_encoded_bytes()
            .starts_with(REGISTRY_PREFIX.as_bytes())
        {
            command.env_remove(name);
        }
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot start the detached supervisor: {e}"))?;
    // The command holds this process's copy of the supervisor's end.
    drop(command);

    let mut line = String::new();
    let read = BufReader::new(channel).read_line(&mut line);
    match serde_json::from_str::<Startup>(&line) {
        Ok(Startup::Ready { ready: true }) if read.is_ok() => Ok(id),
        Ok(Startup::Failed { error }) => {
            let _ = child.wait();
            Err(error)
        }
        _ => Err("the detached supervisor exited during startup".into()),
    }
}

fn new_id(store: &Store) -> Result<String, String> {
    let mut random =
        File::open("/dev/urandom").map_err(|e| format!("cannot open /dev/urandom: {e}"))?;
    loop {
        let mut bytes = [0u8; 6];
        random
            .read_exact(&mut bytes)
            .map_err(|e| format!("cannot read /dev/urandom: {e}"))?;
        let id = hex_encode(&bytes);
        let staging = store.tmp_dir().join(staging_name(&id));
        if fs::symlink_metadata(record::dir(store, &id)).is_err()
            && fs::symlink_metadata(staging).is_err()
        {
            return Ok(id);
        }
    }
}

fn staging_name(id: &str) -> String {
    format!("detached-{id}")
}

/// The path of this binary. Under `termux-exec`'s system-linker mode
/// `/proc/self/exe` may name the linker, so its recorded path wins.
fn own_exe() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os(LINKER_EXE).and_then(|p| linker_exe(&p)) {
        return Ok(path);
    }
    std::env::current_exe().map_err(|e| format!("cannot find the graft binary: {e}"))
}

fn linker_exe(value: &OsStr) -> Option<PathBuf> {
    let path = Path::new(value);
    let usable = path.is_absolute()
        && fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
    usable.then(|| path.to_path_buf())
}

/// The startup channel to the launcher.
struct Channel(Option<UnixStream>);

impl Channel {
    fn from_stdin() -> io::Result<Self> {
        let fd = io::stdin().as_fd().try_clone_to_owned()?;
        Ok(Self(Some(UnixStream::from(fd))))
    }

    fn connected(&self) -> bool {
        let Some(stream) = &self.0 else {
            return false;
        };
        if stream.set_nonblocking(true).is_err() {
            return false;
        }
        let mut byte = [0u8; 1];
        let open = match (&*stream).read(&mut byte) {
            Ok(0) => false,
            Ok(_) => true,
            Err(err) => matches!(
                err.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ),
        };
        open && stream.set_nonblocking(false).is_ok()
    }

    fn send(&mut self, message: &Startup) -> io::Result<()> {
        let Some(mut stream) = self.0.take() else {
            return Err(io::ErrorKind::NotConnected.into());
        };
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        stream.write_all(&line)
    }

    fn fail(&mut self, error: String) -> u8 {
        let _ = self.send(&Startup::Failed { error });
        crate::run::GRAFT_ERROR
    }
}

/// Run one detached container from preparation to removal.
pub(crate) fn supervise(request: &SuperviseRequest) -> u8 {
    let session = sys::setsid();
    let Ok(mut channel) = Channel::from_stdin() else {
        return crate::run::GRAFT_ERROR;
    };
    let signals = match SupervisorSignals::install() {
        Ok(signals) => signals,
        Err(err) => return channel.fail(format!("cannot install signal handlers: {err}")),
    };
    if let Err(err) = session {
        return channel.fail(format!("cannot start a new session: {err}"));
    }
    if let Err(err) = std::env::set_current_dir("/") {
        return channel.fail(format!("cannot change to /: {err}"));
    }
    let detached = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")
        .and_then(|null| sys::redirect_stdio(&null));
    if let Err(err) = detached {
        return channel.fail(format!("cannot redirect to /dev/null: {err}"));
    }

    let context = RunContext::from_process();
    let store = match context
        .store_root
        .clone()
        .and_then(|root| Store::open(root).map_err(text))
    {
        Ok(store) => store,
        Err(err) => return channel.fail(err),
    };
    let staging = store.tmp_dir().join(staging_name(&request.id));
    if let Err(err) = record::private_dir(&staging) {
        return channel.fail(format!("cannot create {}: {err}", staging.display()));
    }
    let mut owned = Owned {
        store: &store,
        dir: staging,
        lock: None,
        container: None,
    };
    let prepared = (|| {
        owned.lock = Some(record::hold_lock(&owned.dir).map_err(text)?);
        let log = LogWriter::create(&owned.dir, LOG_CAP).map_err(text)?;
        let digest = Digest::parse(&request.digest).map_err(text)?;
        let layers = layers_from_manifest(&store, &digest).map_err(text)?;
        let image = oci_core::extract(&store, &digest, &layers).map_err(text)?;
        let options = validate(&request.run).map_err(text)?;
        let container = prepare(&store, &image, options, &context, false)?;
        owned.container = Some(container.clone());
        Ok::<_, String>((log, container))
    })();
    let (log, container) = match prepared {
        Ok(prepared) => prepared,
        Err(err) => {
            owned.discard();
            return channel.fail(err);
        }
    };
    if !channel.connected() {
        owned.discard();
        return crate::run::GRAFT_ERROR;
    }

    let spec = to_runtime_spec(container.clone());
    let supervisor_pid = std::process::id();
    let Some(supervisor_start) = record::start_time(supervisor_pid) else {
        owned.discard();
        return channel.fail("cannot read the supervisor's start time from /proc".into());
    };
    let published = RefCell::new(None::<State>);
    let channel = RefCell::new(channel);
    let target = record::dir(&store, &request.id);
    let moved = std::cell::Cell::new(false);
    let spawned = |backend_pid: u32| -> Result<(), String> {
        let state = State {
            version: record::VERSION,
            id: request.id.clone(),
            container_id: container.id.clone(),
            image: request.run.image.clone(),
            command: container.entrypoint_argv.clone(),
            supervisor_pid,
            supervisor_start,
            backend_pid,
            backend_start: record::child_start_time(backend_pid)
                .ok_or("cannot read the backend's start time from /proc")?,
            started_at: record::now(),
            status: Status::Running,
            exit_code: None,
            finished_at: None,
            error: None,
        };
        record::write(&owned.dir, &state)?;
        log.relocate(&target)
            .map_err(|e| format!("cannot publish {}: {e}", target.display()))?;
        moved.set(true);
        channel
            .borrow_mut()
            .send(&Startup::Ready { ready: true })
            .map_err(|_| "the launcher went away during startup".to_string())?;
        *published.borrow_mut() = Some(state);
        Ok(())
    };
    let output = |bytes: &[u8]| log.append(bytes);
    let result = run_backend(&context, &spec, &output, &signals, &spawned);
    if moved.get() {
        owned.dir = target;
    }

    let Some(mut state) = published.into_inner() else {
        owned.discard();
        let error = match result {
            Err(err) => err,
            Ok(_) => "the detached supervisor was stopped during startup".into(),
        };
        return channel.into_inner().fail(error);
    };

    if let Err(err) = remove_container(&store, &container) {
        log.append(format!("graft: warning: {err}\n").as_bytes());
    }
    let code = match result.and_then(exit_status) {
        Ok(code) => code,
        Err(err) => {
            log.append(format!("graft: {err}\n").as_bytes());
            state.error = Some(err);
            crate::run::GRAFT_ERROR
        }
    };
    state.status = Status::Exited;
    state.exit_code = Some(code);
    state.finished_at = Some(record::now());
    let written = record::write(&owned.dir, &state);
    drop(owned.lock.take());
    if written.is_ok() {
        0
    } else {
        crate::run::GRAFT_ERROR
    }
}

/// The one place the supervisor runs a backend.
fn run_backend(
    context: &RunContext,
    spec: &RuntimeSpec,
    output: &(dyn Fn(&[u8]) + Sync),
    signals: &SupervisorSignals,
    spawned: &dyn Fn(u32) -> Result<(), String>,
) -> Result<i32, String> {
    context.backend.exec_detached(
        spec,
        &DetachedRun {
            output,
            signals,
            spawned,
            grace: STOP_GRACE,
        },
    )
}

/// What a supervisor must remove when startup fails.
struct Owned<'a> {
    store: &'a Store,
    dir: PathBuf,
    lock: Option<File>,
    container: Option<PreparedContainer>,
}

impl Owned<'_> {
    fn discard(self) {
        if let Some(container) = &self.container {
            let _ = remove_container(self.store, container);
        }
        let _ = fs::remove_dir_all(&self.dir);
        drop(self.lock);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::common::Fixture;

    #[test]
    fn linker_path_must_be_an_absolute_executable() {
        let f = Fixture::new();
        let exe = f.fake_proot(0);
        assert_eq!(linker_exe(exe.as_os_str()), Some(exe.clone()));
        assert_eq!(linker_exe(OsStr::new("proot")), None);
        assert_eq!(linker_exe(f.base.as_os_str()), None);
        assert_eq!(linker_exe(f.path("missing").as_os_str()), None);
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(linker_exe(exe.as_os_str()), None);
    }

    #[test]
    fn startup_messages_use_the_documented_shape() {
        let ready = serde_json::to_string(&Startup::Ready { ready: true }).unwrap();
        assert_eq!(ready, r#"{"ready":true}"#);
        let failed = serde_json::to_string(&Startup::Failed { error: "x".into() }).unwrap();
        assert_eq!(failed, r#"{"error":"x"}"#);
    }

    #[test]
    fn channel_notices_a_closed_launcher() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let channel = Channel(Some(ours));
        assert!(channel.connected());
        theirs.shutdown(std::net::Shutdown::Both).unwrap();
        assert!(!channel.connected());
    }
}
