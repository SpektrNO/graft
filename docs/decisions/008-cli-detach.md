# 008 — Detached containers

## Context

`graft run` ([ADR 005](005-cli-run.md)) and `graft tui` ([ADR 007](007-graft-tui.md)) run a container only while their own process lives. A server on a phone should keep running after the shell that started it returns, and the user needs a way to find it, read its output, and stop it. `proot` has to stay with its guest for the whole run, and a future ptrace tracer will too.

## Decision

- **Commands.** `graft run -d` (`--detach`) accepts every `graft run` flag and prints a 12-character lowercase hexadecimal id once `proot` has been spawned. `graft ps [-a]`, `graft logs [-f] ID`, `graft stop ID`, and `graft rm ID` manage the container. `graft tui --attach ID` tails its log. Commands take the full id.
- **One supervisor per container.** The launcher validates the request, pulls, and extracts. It then starts the same `graft` binary again with the private `__supervise` command. The supervisor calls `setsid`, changes to `/`, prepares the container without the host terminal, and runs the backend on its main thread.
- **Startup channel.** A Unix socket pair on the supervisor's stdin carries one JSON line, `{"ready":true}` or `{"error":"..."}`. Setup failures reach the launcher's terminal and exit 125. If the launcher disappears first, the supervisor removes what it created.
- **Re-execution.** The launcher uses `std::env::current_exe()`. When `TERMUX_EXEC__PROC_SELF_EXE` names an absolute executable, that path is used instead, because in `termux-exec`'s system-linker mode `/proc/self/exe` can name the system linker.
- **Credentials.** `GRAFT_REGISTRY_*` variables are removed from the supervisor's environment. The supervisor never contacts a registry, and records hold no environment variables.
- **Records.** `<store>/detached/<id>/` holds `state.json`, a `lock` file, and the log. Directories are `0700` and files `0600`. `state.json` is replaced by rename. The supervisor holds an exclusive `flock` on `lock` for its whole life, so a free lock means it is gone. The record also stores the process ids and start times of the supervisor and `proot`, and Graft signals a process only when both still match.
- **Log.** Guest stdout and stderr share one pipe. A reader thread appends the raw bytes to `log.<generation>`, and `log` is a relative symlink to the current generation. At 10 MiB the writer copies the newest 5 MiB into the next generation, swaps the symlink, and unlinks the old file. Followers continue at offset 5 MiB of the next generation and report a gap if they fell two or more generations behind.
- **Stopping.** `graft stop` and the viewer send `SIGTERM` to the supervisor. Each of `SIGTERM`, `SIGINT`, `SIGHUP`, and `SIGQUIT` is one stop request: the first sends `SIGTERM` to the guest, and a second or 10 seconds kills `proot`'s process group. `SupervisorSignals` installs handlers even over inherited `SIG_IGN`, so the guest starts with default dispositions. If the supervisor has not finished 15 seconds after `graft stop` signaled it, Graft kills it and `proot`.
- **Lifetime.** `exec_detached` sets `PR_SET_PDEATHSIG` to `SIGKILL` in `proot`, so killing the supervisor ends `proot`, and `proot`'s `PTRACE_O_EXITKILL` ends the guest.
- **Cleanup.** The container directory is removed as soon as the guest ends. The record and log stay until `graft rm`. A record with a free lock and no recorded exit is stale. `graft run -d`, `ps`, `logs`, `stop`, `rm`, and `tui --attach` remove stale records and their container directories and print a warning.
- **Viewer.** `graft tui --attach` reads only the record, the lock, and the log. Quit leaves the container running. Stop sends a stop request.
- **Backend boundary.** `ProotBackend::exec_detached` sits beside `exec_captured`. `runtime-api` is unchanged. The supervisor calls the backend from one function, `detach::run_backend`, so a native tracer can later take the same output callback, signal source, and spawn callback.

## Alternatives considered

- Forking the launcher. Rejected: after a fork of a multithreaded Rust process only async-signal-safe work is safe.
- A control socket. Rejected: a state file and a signal cover status and stop. Login into a running container is deferred and may need a socket later.
- Checking liveness by process id alone. Rejected: process ids are reused.
- Writing guest output straight into the log file. Rejected: the supervisor could not cap its size.
- Separate stdout and stderr logs. Rejected: one pipe keeps the order the guest wrote in.
- Deleting records when the container ends. Rejected: the exit status and log would be lost.
- Taking a wake lock from Graft. Rejected: the user manages `termux-wake-lock` and battery settings.

## Consequences

- Detached mode is not a daemon that survives Termux being killed. Android may freeze or kill background processes. Users should run `termux-wake-lock` and exempt Termux from battery optimization.
- Each detached container uses at least three processes, which counts toward Android's phantom process limit.
- Output older than the retained 5 to 10 MiB is discarded. Finished records accumulate until `graft rm`.
- The wait loop polls every 10 ms while a container runs, which costs some battery.
- The guest runs as the same user and can read or change `<store>/detached/`. Records are bookkeeping.
- `-e` values appear on the supervisor's command line, as they already do on `proot`'s.
- A crash between preparing the container and publishing the record can leave a container directory behind.
- The device test and the Doze and phantom process checks are manual.
