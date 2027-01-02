# 020 — Bare `graft selftest`

## Context

`graft selftest --probe` reports whether an aarch64 device supports the tracing the native backend needs ([ADR 009](009-ptrace-device-probe.md)). Bare `graft selftest` is still a usage error. The backlog row `cli-selftest` asks for a host and device selftest covering extract, path policy, and probe results. Plan Section 5.6 item 5 names the native guest checks: symlink escape, dirfd across `dup3` and `O_CLOEXEC`, `SCM_RIGHTS`, a shebang to a dynamic binary, threaded opens, and `SIGINT` / `SIGTERM`. Plan Decision 4 also requires `dup3` then relative open, `O_CLOEXEC` across exec, `SCM_RIGHTS` then relative open, `close_range`, and `openat` with `O_PATH|O_DIRECTORY`. Device tests already cover parts of that list. The single command does not exist yet.

## Decision

The implementable contract is [docs/handoffs/current.md](../handoffs/current.md). Spec review locks the choices below. Implementation waits until that review accepts them.

- **Command (D1 A).** Bare `graft selftest` runs the full suite. `--probe` stays the probe-only command.
- **Hosts (D2 A).** Extract and path policy run on every host. Probe and native guest checks run on aarch64 Linux or Android. Elsewhere those checks print `skip`, and the command can still exit 0.
- **Isolation of the run (D3 A).** Use a temporary directory. Do not open `GRAFT_STORE`. Do not pull an image.
- **Checks (D4 A).** Include extract, path policy, the existing probe results, Section 5.6 item 5, and Decision 4’s fd list.
- **Fixtures (D5 A).** Embed checked-in aarch64 guests in the `graft` binary. Reuse existing fixtures where they already prove a check. Add fixtures for the gaps: planted runtime symlink escape, `O_CLOEXEC` across exec, `O_PATH|O_DIRECTORY`, `SIGINT`, and `SIGTERM`.
- **Output (D6 A).** Stable `key=value` lines with `selftest.version=1`. Exit 0 on pass, 1 on a failed check, 125 on usage or setup failure.
- **Backend flag (D7 A).** `--backend` before `selftest` is accepted and ignored. Guest checks use the native tracer.
- **Runtime API (D8 A).** Leave `runtime-api` unchanged.
- **Phone proof (D9 A).** On GitHub Termux, save `./target/debug/graft selftest`. `apk add curl` and a glibc guest stay later Phase 2 exit gates.

## Alternatives considered

- Making bare `graft selftest` an alias of `--probe`. Rejected: the backlog names extract and path policy, and Section 5.6 names guest checks the probe does not run.
- Failing the whole command on x86_64 because guest checks cannot run. Rejected: the backlog asks for a host selftest, and extract plus path policy can run there.
- Pulling Alpine for the guest checks. Rejected: the device tests already use offline fixtures, and a phone selftest should not need the network.
- Driving the existing ignored cargo device tests from the CLI. Rejected: those tests are developer checks. The user command must be one binary with no extra files.
- Starting `proot` for extract checks. Rejected: extract and path policy are library calls.

## Consequences

- A phone user can run one command and see extract, path policy, probe, and native guest results.
- `--probe` stays available for the device-matrix record.
- An x86_64 host can run the host half and see skips for the rest.
- The `docs` task writes `docs/learn/cli-selftest.md`. The spec only outlines that lesson.
- Graft remains a compatibility shim. A passing selftest does not isolate a guest.
