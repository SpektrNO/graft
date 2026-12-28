//! `graft selftest --probe`.

use std::io::{self, Write};

use backend_ptrace::probe::{self, ProbeError, ProbeReport, Trap};

use crate::run::GRAFT_ERROR;

/// Run the device probe, print its report, and return the exit status.
pub(crate) fn probe() -> u8 {
    finish(probe::run(), &mut io::stdout(), &mut io::stderr())
}

fn finish(
    result: Result<ProbeReport, ProbeError>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> u8 {
    match result {
        Ok(report) => {
            let _ = out.write_all(render(&report).as_bytes());
            let _ = out.flush();
            if report.passed() {
                0
            } else {
                1
            }
        }
        Err(error) => {
            let _ = writeln!(err, "graft: {error}");
            GRAFT_ERROR
        }
    }
}

fn line(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push('=');
    out.push_str(&value.replace(['\n', '\r'], " "));
    out.push('\n');
}

/// Render a report as `key=value` lines.
pub(crate) fn render(report: &ProbeReport) -> String {
    let mut out = String::new();
    line(&mut out, "probe.version", "1");
    let device = &report.device;
    for (key, value) in [
        ("device.arch", &device.arch),
        ("device.os", &device.os),
        ("device.android", &device.android),
        ("device.android_sdk", &device.android_sdk),
        ("device.kernel", &device.kernel),
        ("device.page_size", &device.page_size),
        ("device.seccomp", &device.seccomp),
    ] {
        line(&mut out, key, value);
    }

    let candidates = |out: &mut String| {
        for candidate in &report.sigsys {
            let value = match candidate.outcome {
                Trap::Trapped => "trapped".to_owned(),
                Trap::Allowed(result) => format!("allowed {result}"),
            };
            line(out, &format!("sigsys.{}", candidate.name), &value);
        }
    };
    let mut placed = false;
    for check in &report.checks {
        if check.name == "sigsys_order" {
            candidates(&mut out);
            placed = true;
        }
        line(
            &mut out,
            &format!("check.{}", check.name),
            check.status.as_str(),
        );
        if let Some(detail) = &check.detail {
            line(&mut out, &format!("check.{}.detail", check.name), detail);
        }
    }
    if !placed {
        candidates(&mut out);
    }
    let result = if report.passed() { "pass" } else { "fail" };
    line(&mut out, "probe.result", result);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend_ptrace::probe::{Candidate, Check, DeviceInfo, Status};

    fn report(status: Status) -> ProbeReport {
        let s = |v: &str| v.to_owned();
        ProbeReport {
            device: DeviceInfo {
                arch: s("aarch64"),
                os: s("android"),
                android: s("14"),
                android_sdk: s("34"),
                kernel: s("5.15.104"),
                page_size: s("4096"),
                seccomp: s("2"),
            },
            checks: vec![
                Check {
                    name: "traceme",
                    status,
                    detail: None,
                },
                Check {
                    name: "cancel",
                    status: Status::Pass,
                    detail: Some(s("dup3 result=-2\nclose=-9")),
                },
                Check {
                    name: "sigsys_order",
                    status: Status::Pass,
                    detail: Some(s("entry,exit,sigsys")),
                },
            ],
            sigsys: vec![
                Candidate {
                    name: "rseq",
                    nr: 293,
                    outcome: Trap::Trapped,
                },
                Candidate {
                    name: "close_range",
                    nr: 436,
                    outcome: Trap::Allowed(-22),
                },
            ],
        }
    }

    #[test]
    fn renders_key_value_lines() {
        let text = render(&report(Status::Pass));
        assert_eq!(
            text,
            "probe.version=1
device.arch=aarch64
device.os=android
device.android=14
device.android_sdk=34
device.kernel=5.15.104
device.page_size=4096
device.seccomp=2
check.traceme=pass
check.cancel=pass
check.cancel.detail=dup3 result=-2 close=-9
sigsys.rseq=trapped
sigsys.close_range=allowed -22
check.sigsys_order=pass
check.sigsys_order.detail=entry,exit,sigsys
probe.result=pass
"
        );
        assert!(text.lines().all(|l| l.contains('=')));
        assert!(render(&report(Status::Fail)).ends_with("probe.result=fail\n"));
    }

    #[test]
    fn exit_status() {
        let run = |result| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let status = finish(result, &mut out, &mut err);
            (
                status,
                String::from_utf8(out).unwrap(),
                String::from_utf8(err).unwrap(),
            )
        };
        let (status, out, err) = run(Ok(report(Status::Pass)));
        assert_eq!(status, 0);
        assert!(out.starts_with("probe.version=1\n") && err.is_empty());

        assert_eq!(run(Ok(report(Status::Fail))).0, 1);

        let (status, out, err) = run(Err(ProbeError::Setup(io::Error::other("no pipe"))));
        assert_eq!(status, 125);
        assert!(out.is_empty());
        assert!(err.starts_with("graft: ") && err.contains("no pipe"));

        let (status, out, err) = run(Err(ProbeError::UnsupportedHost));
        assert_eq!(status, 125);
        assert!(out.is_empty());
        assert_eq!(
            err,
            "graft: selftest --probe needs an aarch64 Linux or Android host\n"
        );
    }
}
