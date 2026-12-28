# 007 — `graft tui` terminal screen

## Context

`graft run` ([ADR 005](005-cli-run.md)) attaches the guest to the terminal and takes registry credentials from environment variables ([ADR 006](006-registry-credentials.md)). Running a long-lived server on a phone is easier from one screen that takes the image and credentials, shows the server's output, and stops it again.

## Decision

- **Command.** Plain `graft tui` takes no arguments and refuses to start unless stdin and stdout are terminals. It draws one column: status, four fields, three buttons, a log, and key hints.
- **Fields.** Image is a repository such as `stefanprodan/podinfo` or `ghcr.io/stefanprodan/podinfo`. A tag or digest inside Image is rejected. Tag defaults to `latest` and accepts a plain tag. Username and password are optional as a pair and apply to the registry of Image. When both are empty, the `GRAFT_REGISTRY_*` environment credentials are used. Fields are locked while a run is active.
- **Credentials in memory only.** Nothing typed on screen is saved. The password is masked and cleared when the screen exits. Screen credentials are placed on `RunContext.credentials` for one run and never reach `RunOptions.env` or `RuntimeSpec.env`.
- **Start and Pull again.** Start runs the image's `Entrypoint` and `Cmd` and reuses a stored image, like `graft run`. Pull again does the same with `--pull`. Pull again is disabled while a run is active.
- **Worker thread.** The `graft run` sequence runs on a worker thread in the same process. `run.rs` sends its `graft:` messages to a callback that defaults to stderr.
- **Captured execution.** `ProotBackend::exec_captured` gives `proot` an empty stdin, pipes for stdout and stderr, and its own process group. `RuntimeBackend` and `RuntimeSpec` are unchanged. The captured path in `run.rs` drops the host `TERM` and the `/dev/pts/<n>` bind.
- **Stopping.** The first `StopHandle::stop` queues `SIGTERM` for the guest through the existing forwarding loop. After 10 seconds, or on a second stop, Graft kills `proot`'s process group. Captured execution does not install the forwarding signal handlers, so the screen keeps ownership of `SIGHUP`, `SIGINT`, and `SIGTERM`. `ShutdownSignals` records those signals; the screen then stops the guest, removes the container, and exits with `128 + signal`. `ShutdownSignals` catches `SIGHUP` even when it was inherited as ignored, because Android's zygote ignores `SIGHUP` and Termux passes that disposition to every program it starts. An ignored `SIGINT` or `SIGTERM` stays ignored. Terminal input is read on a separate thread, because `crossterm` 0.28 can spin forever after the terminal hangs up.
- **States.** Idle, Starting, Running, Stopping, and Exited. Stop during Starting takes effect after preparation and before the guest starts.
- **Log.** Two reader threads drain the pipes. Lines are interleaved as they arrive, stderr lines are marked `ERR`, and escape sequences and control characters are removed. The log keeps the last 2000 lines and splits lines longer than 4 KiB. Long lines wrap to the screen width, and scrolling moves by wrapped rows. It follows new output unless the user has scrolled up. The exit status is logged.
- **Lifetime.** A container started from the screen lives only while the screen is open. Quit stops it first.
- **HTTP timeouts.** Pulls allow 30 seconds for name resolution and 30 seconds to connect. Each wait for more response bytes is limited to 60 seconds. A transport wrapper enforces that per-read limit, because in `ureq` 3.2.1 `timeout_recv_response` also caps the whole body download.
- **Toolkit.** `ratatui` 0.29 with only its `crossterm` backend, and `crossterm` 0.28. `Cargo.lock` holds `instability` at 0.3.10 so the tree builds with Rust 1.87. Screen state and key handling are plain Rust in `crates/cli/src/tui/app.rs`.
- **Scope.** The screen has no environment or bind fields and no port remapping.
- **Detached viewer.** `graft tui --attach ID` later added a viewer for a detached container that keeps running after Quit. See [ADR 008](008-cli-detach.md).

## Alternatives considered

- Running `graft run` as a child process. Rejected: credentials would need another channel, and output capture would still be required.
- A detached background service. Rejected for this feature: it needs process tracking and reattachment. [ADR 008](008-cli-detach.md) later added detached containers.
- Remembering credentials or the last image on disk. Rejected for credentials; deferred for the image.
- Pulling on every Start. Rejected: slower and fails offline.
- `ureq`'s phase timeouts for reading. Rejected: they would fail long layer downloads on slow networks.
- `ratatui` 0.30. Rejected: its current releases need Rust 1.88.
- Leaving an inherited ignored `SIGHUP` ignored, as `graft run` does. Rejected: on Termux the screen would then ignore `SIGHUP`, and a closed terminal would surface as a terminal error with exit status 125. The screen cannot be used without its terminal, so `nohup` has no purpose for it.

## Consequences

- Servers should listen on port 1024 or higher. The guest shares the phone's network, so the server is reachable at `127.0.0.1:<port>`, for example `stefanprodan/podinfo` at `http://127.0.0.1:9898`.
- Data written inside the container is discarded when it stops.
- A program that buffers stdout when writing to a pipe may show output late.
- A slow but progressing pull cannot be cancelled midway. Quit during Starting waits for preparation to finish.
- `proot` started from the screen gets the default `SIGHUP` disposition, because `exec` resets a handled signal. The pseudo-terminal tests start `graft tui` with `SIGHUP` ignored to match Termux.
- `SIGKILL` of `graft tui` still leaves `proot`, the guest, and the container directory behind.
- The guest runs as the same user and could inspect Graft's memory. Only trusted images should run with credentials.
- `cli` now depends on terminal crates. A `cargo update` may pull an `instability` release that needs a newer compiler.
- Longer phone sessions benefit from `termux-wake-lock` and an exemption from battery optimization.
