//! Hand-written parser for the `graft` command line.

use std::ffi::OsString;
use std::fmt;

use oci_core::RunOptions;

pub(crate) const USAGE_HINT: &str =
    "usage: graft [--backend proot] run [--rm] [--pull] [-e KEY=VALUE]... [-w DIR] [-v HOST:GUEST]... IMAGE [COMMAND [ARG...]]";

pub(crate) const HELP: &str = "\
graft - userspace OCI runner for unrooted Android

Usage:
  graft [--backend proot] run [--rm] [--pull] [-e KEY=VALUE]... [-w DIR] [-v HOST:GUEST]... IMAGE [COMMAND [ARG...]]
  graft tui
  graft --help
  graft run --help

Options:
  -h, --help          Show this help
  -b, --backend NAME  Runtime backend (proot)

Run options:
  --rm                Accepted for compatibility; containers are always removed
  --pull              Pull the image again even if it is already stored
  -e KEY=VALUE        Set an environment variable in the guest (repeatable)
  -w DIR              Set the guest working directory
  -v HOST:GUEST       Bind a host path into the guest (repeatable)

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
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RunRequest {
    pub(crate) image: String,
    pub(crate) pull: bool,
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

    loop {
        let arg = args
            .next()
            .ok_or_else(|| usage("missing command; expected `run` or `tui`"))?;
        match arg.as_str() {
            "-h" | "--help" => return Ok(Invocation::Help),
            "-b" | "--backend" => match value(&mut args, &arg)?.as_str() {
                "proot" => {}
                "native" => return Err(usage("the native backend is not available yet")),
                other => return Err(usage(format!("unknown backend `{other}`"))),
            },
            "run" => break,
            "tui" => {
                return match args.next().as_deref() {
                    None => Ok(Invocation::Tui),
                    Some("-h" | "--help") => Ok(Invocation::Help),
                    Some(_) => Err(usage("`tui` takes no arguments")),
                }
            }
            flag if flag.starts_with('-') => return Err(usage(format!("unknown flag `{flag}`"))),
            other => return Err(usage(format!("unknown command `{other}`"))),
        }
    }

    let mut pull = false;
    let mut options = RunOptions::default();
    let mut binds = Vec::new();
    let image = loop {
        let arg = args.next().ok_or_else(|| usage("`run` needs an IMAGE"))?;
        match arg.as_str() {
            "-h" | "--help" => return Ok(Invocation::Help),
            "--rm" => {}
            "--pull" => pull = true,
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
    Ok(Invocation::Run(RunRequest {
        image,
        pull,
        options,
        binds,
    }))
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
        assert_eq!(request(&["--backend", "proot", "run", "alpine"]), plain);
        assert_eq!(request(&["-b", "proot", "run", "alpine"]), plain);
        assert!(error(&["--backend", "native", "run", "alpine"]).contains("not available yet"));
        assert!(error(&["--backend", "other", "run", "alpine"]).contains("unknown backend"));
        assert!(error(&["run", "--backend", "proot", "alpine"]).contains("unknown flag"));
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

    #[test]
    fn non_utf8_argument() {
        let bad = OsString::from_vec(vec![0xff]);
        let err = parse([OsString::from("run"), bad]).unwrap_err();
        assert!(err.0.contains("UTF-8"));
    }
}
