# 005 — `graft run`: pull policy, container lifetime, and exit status

## Context

`cli-run` is the last Phase 1 feature. Pull, extract, container preparation, and the `proot` backend existed as library APIs, and the `graft` binary was a scaffold. Connecting them required deciding when to pull, what happens to a container after its run, how failures are reported, and which flags the command accepts.

## Decision

- **Automatic pull.** `graft run` pulls an image the first time it sees a reference and reuses the stored manifest afterward. `--pull` forces a fresh pull.
- **Reference mapping.** `<store>/refs/sha256/<key>` holds `sha256:<manifest-hex>\n`. `<key>` is the SHA-256 of `<registry>\n<repository>\n<reference>` from `ImageRef::parse`, so equivalent spellings share one entry and unvalidated text never becomes a file name. The file is written under `<store>/tmp/` and renamed into place.
- **Lookup and recording.** `oci_core::cached_image` returns the recorded image only when the mapping is valid and the manifest, config, and every layer blob are stored. Any other state is a miss. `oci_core::pull_and_record` calls the unchanged `pull` and then records the mapping, so a failed pull keeps the earlier one. The CLI prints `graft: pulling <reference>` on stderr only when it pulls.
- **Container removal.** The container is always removed after `exec` returns, on success and on error. `--rm` is accepted and ignored. A failed removal prints `graft: warning: <error>` and keeps the guest’s status.
- **Backend.** `proot` is the only backend. `--backend proot` is accepted, and `--backend native` is rejected as not available yet. `ProotBackend::check_host()` runs the existing `proot` lookup and host environment checks before the store is opened.
- **Exit status.** `graft` returns the guest’s status unchanged. Every Graft failure, including usage errors, exits 125 with a `graft:` message on stderr. `main` returns an `ExitCode` after cleanup.
- **Flags.** Flags come before the image. `-e`, `-w`, and `-v` each take the next argument. Everything after the image is the guest command. `-i`, `-t`, and `-it` are unknown flags because stdio is always inherited.
- **Defaults.** A non-empty host `TERM` is passed before the user’s `-e` overrides. Fake root is always on. `GRAFT_DNS_FALLBACK` and `GRAFT_STORE` remain the only DNS and store overrides.
- **Implementation.** The CLI uses a hand-written parser over `std::env::args_os()` and plain string errors, with no new runtime dependency. `RunContext` carries the store root, an optional registry URL, the host context, `TERM`, and the backend so tests can inject them.
- **Architecture.** There is no architecture check. Host tests run the real binary on x86_64 against a fake `proot`.
- **Detached runs.** [ADR 008](008-cli-detach.md) later added `graft run -d`. That mode returns once the container has started, writes guest output to a log, and does not pass the host `TERM`. The exit status, stdio, and `TERM` rules above describe foreground runs.

## Alternatives considered

- Pulling on every run. Rejected: a phone should be able to rerun an image offline.
- Keeping containers unless `--rm` is given. Rejected: Graft had no command to list, reuse, or delete a kept container. [ADR 008](008-cli-detach.md) later added listing and removal of detached records, and container directories are still removed when the guest ends.
- Naming mapping files after the reference text. Rejected: reference text is not validated for use as a path.
- `lexopt` and `anyhow`. Rejected: this grammar and error flow do not need them.
- A production setting for the registry URL. Rejected: tests inject it through `RunContext` or seed the store beforehand.

## Consequences

A tag stays stale until the user passes `--pull`. Files the user wants to keep must go through a `-v` bind.

Signals outside `exec` keep their default behavior. Ctrl-C during pull, extract, or preparation can leave a work directory under `<store>/tmp/`. A signal just before or after `exec`, or `SIGKILL` of `graft`, can leave a container directory. Leftovers of foreground runs are removed by hand. Leftovers named by a stale detached record are cleaned up automatically ([ADR 008](008-cli-detach.md)). Two concurrent runs extracting the same image can race while publishing the image tree, and no lock prevents that.

On a host other than aarch64, the run proceeds and `proot` fails to start the guest.

Host tests verify this feature. The Phase 1 exit is checked by the ignored `crates/cli/tests/device_run.rs` on a phone, and Phase 2 waits for that run to pass. [ADR 009](009-ptrace-device-probe.md) later moved that gate: the device probe was built first, and `ptrace-path-slice` now waits for the `device_run` pass and a recorded phone probe result. Graft remains a compatibility shim, and the guest shares Android’s network.
