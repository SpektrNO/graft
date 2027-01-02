//! Hand-written parser for the `graft` command line.

use std::ffi::OsString;
use std::fmt;

use oci_core::RunOptions;

pub(crate) const USAGE_HINT: &str =
    "usage: graft [--debug] [--backend proot|native] run [-d] [--rm] [--pull] [-e KEY=VALUE]... [-w DIR] [-v HOST:GUEST]... IMAGE [COMMAND [ARG...]]";

pub(crate) const HELP: &str = "\
graft - userspace OCI runner for unrooted Android

Usage:
  graft [--debug] [--backend proot|native] run [-d] [--rm] [--pull] [-e KEY=VALUE]... [-w DIR] [-v HOST:GUEST]... IMAGE [COMMAND [ARG...]]
  graft ps [-a]
  graft logs [-f] ID
  graft stop ID
  graft rm ID
  graft tui [--attach ID]
  graft selftest --probe
  graft --help
  graft run --help

Options:
  -h, --help          Show this help
  -b, --backend NAME  Runtime backend (proot|native); default proot
  --debug             Print native-tracer diagnostics

Run options:
  -d, --detach        Run in the background and print the container id
  --rm                Accepted for compatibility; containers are always removed
  --pull              Pull the image again even if it is already stored
  -e KEY=VALUE        Set an environment variable in the guest (repeatable)
  -w DIR              Set the guest working directory
  -v HOST:GUEST       Bind a host path into the guest (repeatable)

Detached containers:
  ps [-a]             List running detached containers (-a includes finished ones)
  logs [-f] ID        Print a container's log (-f follows it)
  stop ID             Stop a detached container
  rm ID               Remove a finished container's record
  tui --attach ID     Watch a detached container's log on the terminal screen

Diagnostics:
  selftest --probe    Report whether this device supports the native ptrace backend

Environment:
  GRAFT_STORE             Store directory (default ~/.local/share/graft)
  GRAFT_DNS_FALLBACK      Comma-separated nameservers used when the host has none
  GRAFT_PROOT_NO_SECCOMP  Set to 1 to disable proot's seccomp acceleration
  GRAFT_REGISTRY_USER     Registry username for private images
  GRAFT_REGISTRY_PASSWORD Registry password or access token
  GRAFT_REGISTRY_HOST     Registry the credentials belong to (default docker.io)
";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Invocation {
    Help,
    Run(RunRequest),
    Tui,
    TuiAttach(String),
    Ps { all: bool },
    Logs { id: String, follow: bool },
    Stop(String),
    Rm(String),
    SelftestProbe,
    Supervise(SuperviseRequest),
}

/// The internal command that starts a detached supervisor.
pub(crate) const SUPERVISE: &str = "__supervise";

/// Native `run -d` and native `tui` are not implemented yet (D2 A).
pub(crate) const NATIVE_UNSUPPORTED: &str = "the native backend does not support this command yet";

/// Runtime chosen by `--backend`. Missing flag means [`Backend::Proot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Backend {
    #[default]
    Proot,
    Native,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SuperviseRequest {
    pub(crate) id: String,
    pub(crate) digest: String,
    pub(crate) run: RunRequest,
}

impl SuperviseRequest {
    /// The arguments that [`parse`] reads back as this request.
    pub(crate) fn to_args(&self) -> Vec<String> {
        let mut args = vec![
            SUPERVISE.to_string(),
            self.id.clone(),
            self.digest.clone(),
            self.run.image.clone(),
        ];
        for env in &self.run.options.env {
            args.extend(["-e".to_string(), env.clone()]);
        }
        if let Some(dir) = &self.run.options.workdir {
            args.extend(["-w".to_string(), dir.clone()]);
        }
        for bind in &self.run.binds {
            args.extend(["-v".to_string(), bind.clone()]);
        }
        if let Some(command) = &self.run.options.command {
            args.push("--".to_string());
            args.extend(command.iter().cloned());
        }
        args
    }
}

/// Whether `id` is exactly 12 lowercase hexadecimal characters.
pub(crate) fn is_id(id: &str) -> bool {
    id.len() == 12 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn id(value: String) -> Result<String, UsageError> {
    if is_id(&value) {
        Ok(value)
    } else {
        Err(usage(format!(
            "invalid container id `{value}`; expected 12 lowercase hexadecimal characters"
        )))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RunRequest {
    pub(crate) image: String,
    pub(crate) pull: bool,
    pub(crate) detach: bool,
    pub(crate) backend: Backend,
    pub(crate) debug: bool,
    pub(crate) options: RunOptions,
    /// Raw `-v` values, parsed during validation.
    pub(crate) binds: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct UsageError(pub(crate) String);

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn usage(message: impl Into<String>) -> UsageError {
    UsageError(message.into())
}

/// Parse the arguments that follow the program name.
pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Invocation, UsageError> {
    let args = args
        .into_iter()
        .map(|arg| {
            arg.into_string().map_err(|arg| {
                usage(format!(
                    "argument `{}` is not valid UTF-8",
                    arg.to_string_lossy()
                ))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut args = args.into_iter();
    if args.as_slice().first().map(String::as_str) == Some(SUPERVISE) {
        args.next();
        return supervise(args).map(Invocation::Supervise);
    }

    let mut backend = Backend::Proot;
    let mut debug = false;
    loop {
        let arg = args
            .next()
            .ok_or_else(|| usage("missing command; expected `run` or `tui`"))?;
        match arg.as_str() {
            "-h" | "--help" => return Ok(Invocation::Help),
            "--debug" => debug = true,
            "-b" | "--backend" => {
                backend = match value(&mut args, &arg)?.as_str() {
                    "proot" => Backend::Proot,
                    "native" => Backend::Native,
                    other => return Err(usage(format!("unknown backend `{other}`"))),
                };
            }
            "run" => break,
            "tui" => {
                if backend == Backend::Native {
                    return Err(usage(NATIVE_UNSUPPORTED));
                }
                return match args.next().as_deref() {
                    None => Ok(Invocation::Tui),
                    Some("-h" | "--help") => Ok(Invocation::Help),
                    Some("--attach") => {
                        let target = id(value(&mut args, "--attach")?)?;
                        match args.next().as_deref() {
                            None => Ok(Invocation::TuiAttach(target)),
                            Some("-h" | "--help") => Ok(Invocation::Help),
                            Some(extra) => Err(usage(format!("unexpected argument `{extra}`"))),
                        }
                    }
                    Some(_) => Err(usage("`tui` takes no arguments")),
                };
            }
            "ps" => {
                let (all, _) = manage(&mut args, "ps", Some("-a"), false)?;
                return Ok(all.map_or(Invocation::Help, |all| Invocation::Ps { all }));
            }
            "logs" => {
                let (follow, target) = manage(&mut args, "logs", Some("-f"), true)?;
                return Ok(match (follow, target) {
                    (Some(follow), Some(id)) => Invocation::Logs { id, follow },
                    _ => Invocation::Help,
                });
            }
            "stop" => {
                let (_, target) = manage(&mut args, "stop", None, true)?;
                return Ok(target.map_or(Invocation::Help, Invocation::Stop));
            }
            "rm" => {
                let (_, target) = manage(&mut args, "rm", None, true)?;
                return Ok(target.map_or(Invocation::Help, Invocation::Rm));
            }
            "selftest" => {
                return match manage(&mut args, "selftest", Some("--probe"), false)?.0 {
                    None => Ok(Invocation::Help),
                    Some(true) => Ok(Invocation::SelftestProbe),
                    Some(false) => Err(usage(
                        "selftest needs --probe; the full selftest is not available yet",
                    )),
                };
            }
            flag if flag.starts_with('-') => return Err(usage(format!("unknown flag `{flag}`"))),
            other => return Err(usage(format!("unknown command `{other}`"))),
        }
    }

    let mut pull = false;
    let mut detach = false;
    let mut options = RunOptions::default();
    let mut binds = Vec::new();
    let image = loop {
        let arg = args.next().ok_or_else(|| usage("`run` needs an IMAGE"))?;
        match arg.as_str() {
            "-h" | "--help" => return Ok(Invocation::Help),
            "--debug" => debug = true,
            "--rm" => {}
            "--pull" => pull = true,
            "-d" | "--detach" => detach = true,
            "-e" => options.env.push(value(&mut args, &arg)?),
            "-w" => options.workdir = Some(value(&mut args, &arg)?),
            "-v" => binds.push(value(&mut args, &arg)?),
            flag if flag.starts_with('-') => return Err(usage(format!("unknown flag `{flag}`"))),
            _ => break arg,
        }
    };

    let command: Vec<String> = args.collect();
    if !command.is_empty() {
        options.command = Some(command);
    }
    if backend == Backend::Native && detach {
        return Err(usage(NATIVE_UNSUPPORTED));
    }
    Ok(Invocation::Run(RunRequest {
        image,
        pull,
        detach,
        backend,
        debug,
        options,
        binds,
    }))
}

/// Parse a management command. A `None` flag means help was requested.
fn manage(
    args: &mut impl Iterator<Item = String>,
    command: &str,
    flag: Option<&str>,
    needs_id: bool,
) -> Result<(Option<bool>, Option<String>), UsageError> {
    let mut set = false;
    let mut target = None;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => return Ok((None, None)),
            given if Some(given) == flag => set = true,
            given if given.starts_with('-') => {
                return Err(usage(format!("unknown flag `{given}`")))
            }
            _ if needs_id && target.is_none() => target = Some(id(arg)?),
            _ => return Err(usage(format!("unexpected argument `{arg}`"))),
        }
    }
    if needs_id && target.is_none() {
        return Err(usage(format!("`{command}` needs a container ID")));
    }
    Ok((Some(set), target))
}

fn supervise(mut args: impl Iterator<Item = String>) -> Result<SuperviseRequest, UsageError> {
    let mut next = |name: &str| {
        args.next()
            .ok_or_else(|| usage(format!("`{SUPERVISE}` needs {name}")))
    };
    let target = id(next("an ID")?)?;
    let digest = next("a DIGEST")?;
    let image = next("an IMAGE")?;
    let mut options = RunOptions::default();
    let mut binds = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-e" => options.env.push(value(&mut args, &arg)?),
            "-w" => options.workdir = Some(value(&mut args, &arg)?),
            "-v" => binds.push(value(&mut args, &arg)?),
            "--" => {
                let command: Vec<String> = args.collect();
                if !command.is_empty() {
                    options.command = Some(command);
                }
                break;
            }
            other => return Err(usage(format!("unknown flag `{other}`"))),
        }
    }
    Ok(SuperviseRequest {
        id: target,
        digest,
        run: RunRequest {
            image,
            pull: false,
            detach: true,
            backend: Backend::Proot,
            debug: false,
            options,
            binds,
        },
    })
}

fn value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, UsageError> {
    args.next()
        .ok_or_else(|| usage(format!("`{flag}` needs a value")))
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStringExt;

    use super::*;

    fn parse_str(args: &[&str]) -> Result<Invocation, UsageError> {
        parse(args.iter().map(OsString::from))
    }

    fn request(args: &[&str]) -> RunRequest {
        match parse_str(args).unwrap() {
            Invocation::Run(request) => request,
            other => panic!("unexpected {other:?} for {args:?}"),
        }
    }

    fn error(args: &[&str]) -> String {
        parse_str(args).unwrap_err().0
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn help() {
        for args in [
            &["--help"][..],
            &["-h"],
            &["run", "--help"],
            &["run", "--rm", "-h"],
            &["--backend", "proot", "--help"],
        ] {
            assert_eq!(parse_str(args), Ok(Invocation::Help), "{args:?}");
        }
    }

    #[test]
    fn tui() {
        assert_eq!(parse_str(&["tui"]), Ok(Invocation::Tui));
        assert_eq!(parse_str(&["-b", "proot", "tui"]), Ok(Invocation::Tui));
        assert_eq!(parse_str(&["tui", "--help"]), Ok(Invocation::Help));
        assert!(error(&["tui", "alpine"]).contains("no arguments"));
    }

    #[test]
    fn selftest() {
        assert_eq!(
            parse_str(&["selftest", "--probe"]),
            Ok(Invocation::SelftestProbe)
        );
        assert_eq!(
            parse_str(&["--backend", "proot", "selftest", "--probe"]),
            Ok(Invocation::SelftestProbe)
        );
        assert_eq!(
            parse_str(&["--backend", "native", "selftest", "--probe"]),
            Ok(Invocation::SelftestProbe)
        );
        assert_eq!(
            error(&["selftest"]),
            "selftest needs --probe; the full selftest is not available yet"
        );
        for args in [
            &["selftest", "--help"][..],
            &["selftest", "-h"],
            &["selftest", "--probe", "--help"],
        ] {
            assert_eq!(parse_str(args), Ok(Invocation::Help), "{args:?}");
        }
        assert!(error(&["selftest", "--bogus"]).contains("unknown flag"));
        assert!(error(&["selftest", "--probe", "--bogus"]).contains("unknown flag"));
        assert!(error(&["selftest", "--probe", "extra"]).contains("unexpected argument"));
        assert!(HELP.contains("graft selftest --probe"));
        assert!(HELP.contains("selftest --probe    Report"));
    }

    #[test]
    fn defaults() {
        let r = request(&["run", "--rm", "alpine"]);
        assert_eq!(r.image, "alpine");
        assert!(!r.pull);
        assert!(r.binds.is_empty());
        assert_eq!(r.options, RunOptions::default());
        assert!(r.options.fake_root);
        assert_eq!(r.options.fallback_dns, None);
    }

    #[test]
    fn repeated_flags() {
        let r = request(&[
            "run", "--pull", "-e", "A=1", "-v", "a:/a", "-w", "/one", "-e", "B=2", "-v", "b:/b",
            "-w", "/two", "alpine",
        ]);
        assert!(r.pull);
        assert_eq!(r.options.env, strings(&["A=1", "B=2"]));
        assert_eq!(r.binds, strings(&["a:/a", "b:/b"]));
        assert_eq!(r.options.workdir.as_deref(), Some("/two"));
    }

    #[test]
    fn values_are_taken_verbatim() {
        let r = request(&["run", "-e", "--help", "alpine"]);
        assert_eq!(r.options.env, strings(&["--help"]));
    }

    #[test]
    fn arguments_after_the_image_are_the_command() {
        let r = request(&["run", "alpine", "ls", "-la", "--help", "-e"]);
        assert_eq!(
            r.options.command,
            Some(strings(&["ls", "-la", "--help", "-e"]))
        );
        let r = request(&["run", "alpine", "--help"]);
        assert_eq!(r.options.command, Some(strings(&["--help"])));
    }

    #[test]
    fn backend_flag() {
        let plain = request(&["run", "alpine"]);
        assert_eq!(plain.backend, Backend::Proot);
        assert_eq!(request(&["--backend", "proot", "run", "alpine"]), plain);
        assert_eq!(request(&["-b", "proot", "run", "alpine"]), plain);
        let native = request(&["--backend", "native", "run", "alpine"]);
        assert_eq!(native.backend, Backend::Native);
        assert_eq!(native.image, "alpine");
        assert_eq!(
            request(&["-b", "native", "run", "alpine"]).backend,
            Backend::Native
        );
        assert!(error(&["--backend", "other", "run", "alpine"]).contains("unknown backend"));
        assert!(error(&["--backend", "ptrace", "run", "alpine"]).contains("unknown backend"));
        assert!(error(&["run", "--backend", "proot", "alpine"]).contains("unknown flag"));
        assert_eq!(
            error(&["--backend", "native", "run", "-d", "alpine"]),
            NATIVE_UNSUPPORTED
        );
        assert_eq!(error(&["--backend", "native", "tui"]), NATIVE_UNSUPPORTED);
        assert!(HELP.contains("proot|native"));
        assert!(USAGE_HINT.contains("proot|native"));
        assert!(!plain.debug);
        assert!(request(&["--debug", "--backend", "native", "run", "alpine"]).debug);
        assert!(request(&["--backend", "native", "run", "--debug", "alpine"]).debug);
        assert!(HELP.contains("--debug"));
    }

    #[test]
    fn usage_errors() {
        assert!(error(&[]).contains("missing command"));
        assert!(error(&["-b", "proot"]).contains("missing command"));
        assert!(error(&["pull", "alpine"]).contains("unknown command"));
        assert!(error(&["run"]).contains("IMAGE"));
        assert!(error(&["run", "--rm"]).contains("IMAGE"));
        for flag in ["-e", "-w", "-v"] {
            assert!(error(&["run", flag]).contains("needs a value"));
        }
        assert!(error(&["--backend"]).contains("needs a value"));
        for flag in ["-i", "-t", "-it", "--", "-eA=1", "--env", "--bogus"] {
            assert!(error(&["run", flag, "alpine"]).contains("unknown flag"));
        }
        assert!(error(&["--bogus"]).contains("unknown flag"));
    }

    const ID: &str = "3f9a1c0b7d2e";

    #[test]
    fn detach_flag() {
        assert!(!request(&["run", "alpine"]).detach);
        assert!(request(&["run", "-d", "alpine"]).detach);
        assert!(request(&["run", "--rm", "--detach", "alpine"]).detach);
        let r = request(&["run", "alpine", "-d"]);
        assert!(!r.detach);
        assert_eq!(r.options.command, Some(strings(&["-d"])));
    }

    #[test]
    fn management_commands() {
        let cases: [(&[&str], Invocation); 7] = [
            (&["ps"], Invocation::Ps { all: false }),
            (&["ps", "-a"], Invocation::Ps { all: true }),
            (
                &["logs", ID],
                Invocation::Logs {
                    id: ID.into(),
                    follow: false,
                },
            ),
            (
                &["logs", "-f", ID],
                Invocation::Logs {
                    id: ID.into(),
                    follow: true,
                },
            ),
            (&["stop", ID], Invocation::Stop(ID.into())),
            (&["rm", ID], Invocation::Rm(ID.into())),
            (&["tui", "--attach", ID], Invocation::TuiAttach(ID.into())),
        ];
        for (args, expected) in cases {
            assert_eq!(parse_str(args).as_ref(), Ok(&expected), "{args:?}");
            let with_backend: Vec<&str> =
                ["--backend", "proot"].iter().chain(args).copied().collect();
            assert_eq!(parse_str(&with_backend).as_ref(), Ok(&expected), "{args:?}");
            let native: Vec<&str> = ["--backend", "native"]
                .iter()
                .chain(args)
                .copied()
                .collect();
            if matches!(expected, Invocation::Tui | Invocation::TuiAttach(_)) {
                assert_eq!(error(&native), NATIVE_UNSUPPORTED, "{args:?}");
            } else {
                assert_eq!(parse_str(&native).as_ref(), Ok(&expected), "{args:?}");
            }
        }
        for command in ["ps", "logs", "stop", "rm"] {
            for help in ["-h", "--help"] {
                assert_eq!(parse_str(&[command, help]), Ok(Invocation::Help));
            }
        }
        assert!(!HELP.contains(SUPERVISE));
        for command in [
            "graft ps",
            "graft logs",
            "graft stop",
            "graft rm",
            "--attach",
        ] {
            assert!(HELP.contains(command), "{command}");
        }
    }

    #[test]
    fn management_usage_errors() {
        for command in ["logs", "stop", "rm"] {
            assert!(error(&[command]).contains("needs a container ID"));
            assert!(error(&[command, ID, ID]).contains("unexpected argument"));
            for bad in [
                "",
                "3f9a1c0b7d2",
                "3f9a1c0b7d2e0",
                "3F9A1C0B7D2E",
                "3f9a1c0b7d2g",
                "../../etc/xx",
            ] {
                assert!(
                    error(&[command, bad]).contains("invalid container id"),
                    "{bad}"
                );
                assert!(error(&["tui", "--attach", bad]).contains("invalid container id"));
            }
        }
        assert!(error(&["ps", ID]).contains("unexpected argument"));
        assert!(error(&["ps", "-f"]).contains("unknown flag"));
        assert!(error(&["stop", "-t", "1", ID]).contains("unknown flag"));
        assert!(error(&["tui", "--attach"]).contains("needs a value"));
        assert!(error(&["tui", "--attach", ID, "x"]).contains("unexpected argument"));
    }

    #[test]
    fn supervisor_command_round_trips() {
        let supervise = SuperviseRequest {
            id: ID.into(),
            digest: "sha256:abc".into(),
            run: request(&[
                "run", "-d", "-e", "A=1", "-w", "/w", "-v", "/h:/g", "alpine", "ls", "--", "-e",
            ]),
        };
        let args = supervise.to_args();
        let parsed = parse(args.iter().map(OsString::from));
        assert_eq!(parsed, Ok(Invocation::Supervise(supervise)));
        assert!(error(&["-b", "proot", SUPERVISE, ID, "d", "alpine"]).contains("unknown command"));
        assert!(error(&[SUPERVISE, "bad", "d", "alpine"]).contains("invalid container id"));
    }

    #[test]
    fn non_utf8_argument() {
        let bad = OsString::from_vec(vec![0xff]);
        let err = parse([OsString::from("run"), bad]).unwrap_err();
        assert!(err.0.contains("UTF-8"));
    }
}
