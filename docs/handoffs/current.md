# Handoff: Detached containers with list, logs, and stop

**Status:** done  
**Created:** 2026-12-28  
**Design agent:** spec complete  
**Developer agent:** complete

The parent issue currently points Spec at `README.md`. The implementable contract is this handoff, plus the design sources named below. `graft run` and `graft tui` both run a container only for as long as their own process lives. No detached mode exists yet.

All decisions for this feature are in **Locked decisions**. No open decisions remain.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `cli-detach` |
| Parent issue | #152 — https://github.com/SpektrNO/graft/issues/152 |
| Open tasks | Implementation complete. `spec` (#153), `runtime` (#154), `cli` (#155), `verify` (#156), and `docs` (#157) remain open because this environment’s GitHub token cannot write to issues. Close #153–#157 when a writer token is available. Parent #152 stays open until the PR merges. |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

`spec` is #153. The spec work is complete, but #153 remains open: this environment’s GitHub token cannot write to issues (`Resource not accessible by integration`), so neither the `status/in-progress` label nor the close could be applied. Mark #153 done when a writer token is available. The parent issue #152 stays open until implementation lands.

The issue script omits `oci` and `backend` for CLI features. **Layer ownership** assigns that work to the existing tasks.

## Intent

After this feature, a user on Termux can start a container in the background with `graft run -d`, get the shell back, and later list it, read its log, watch that log in `graft tui`, and stop it.

## Goal

Give Graft one supervisor process per detached container. Neither `proot` nor a future ptrace tracer can step out of the way while a guest runs, so a Graft process has to stay with each container after the command that started it returns.

## Scope

In scope for this feature:

- A detach flag on `graft run` that starts a supervisor and returns.
- A per-container supervisor in its own session, created with `setsid`.
- A state file holding the supervisor’s process id and a log file, both under the store.
- Commands to list detached containers, show their logs, stop them, and remove finished records.
- Cleanup of stale records after a crash or a killed Termux session.
- A `graft tui` mode that tails a detached container’s log.
- The backend changes the supervisor needs.
- Host tests that need neither Docker Hub nor `proot`, an ignored device test, and manual phone checks for Doze and the phantom process limit.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) row `cli-detach` and its limits note
- [docs/decisions/003-oci-runtime-spec.md](../decisions/003-oci-runtime-spec.md)
- [docs/decisions/004-proot-backend.md](../decisions/004-proot-backend.md)
- [docs/decisions/005-cli-run.md](../decisions/005-cli-run.md)
- [docs/decisions/006-registry-credentials.md](../decisions/006-registry-credentials.md)
- [docs/decisions/007-graft-tui.md](../decisions/007-graft-tui.md)
- [docs/handoffs/archive/2026-12-28-cli-run.md](archive/2026-12-28-cli-run.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)
- The user’s design notes for detached mode, summarized in **Requirements from the design notes**.

## Requirements from the design notes

These requirements come from the design notes:

1. Each detached container has its own supervisor, started in a new session with `setsid`.
2. Guest stdout and stderr go to a log file that `graft tui` can tail.
3. Stop, status, and login use either a state file or a Unix socket. D4 chooses a state file, and D16 defers login.
4. Phone tests for detached servers cover Android Doze, battery throttling, and the phantom process limit.
5. The supervisor is built so that its wait loop can later become the native ptrace tracer loop without reworking `graft tui`.

The backlog adds that Android may stop background processes, and that detached mode is not a daemon that survives Termux being killed unless the user arranges that separately.

## Established behavior

These points were settled by earlier features. `cli-detach` builds on them.

1. `graft run` validates flags, checks `proot`, finds or pulls the image, extracts it, prepares `<store>/containers/<id>/`, runs it, and removes that directory.
2. Graft’s own failures exit 125 with a `graft:` message on stderr.
3. The store root is `$GRAFT_STORE`, otherwise `~/.local/share/graft`.
4. `ProotBackend::exec_captured` runs `proot` in its own process group with empty stdin and piped output. `StopHandle` sends `SIGTERM` to the guest and kills the group after 10 seconds or on a second stop.
5. `ShutdownSignals` records the first `SIGHUP`, `SIGINT`, or `SIGTERM` and leaves previously ignored signals ignored.
6. The captured path in `run.rs` drops the host `TERM` and the host terminal bind.
7. Registry credentials come from `GRAFT_REGISTRY_*` and are never stored.
8. `graft tui` takes no arguments, runs one container in-process, and stops it on quit.
9. If Graft is killed with `SIGKILL`, `proot` and the guest keep running today (ADR 004).

## Locked decisions

The user accepted D1–D19 on 2026-12-28, and later that day set D7 to a 10 MiB rotating log. Implement them as written.

- **D1. Command names.** `graft run -d` or `--detach` starts a detached container. `graft ps`, `graft logs ID`, and `graft stop ID` manage it. `-d` reuses every existing `graft run` flag.
- **D2. Container identifier.** Each detached container gets a new 12-character lowercase hexadecimal id. Commands require the full id. There are no container names.
- **D3. Start command return.** `graft run -d` returns after pull, extract, and preparation have finished and `proot` has been spawned. Setup errors appear on the terminal and exit 125. Success prints the id on stdout and exits 0. A guest that exits immediately after starting is still a successful start, and its status is kept in the record (D8).
- **D4. Control channel.** A state file under the store holds status, and signals to the supervisor request a stop. There is no control socket.
- **D5. Liveness check.** The supervisor holds an exclusive `flock` on a lock file in its record for its whole life. A free lock means the supervisor is gone. The start time is also recorded so that `graft stop` can confirm which process it signals.
- **D6. Log format.** One interleaved log. Guest stdout and stderr share one pipe, and their raw bytes are stored in the order the guest writes them. `graft tui` does not mark stderr lines for a detached container.
- **D7. Log size.** The log is capped at 10 MiB. The supervisor copies output from the pipe into the log. When the log reaches 10 MiB, the supervisor rotates it and keeps the most recent 5 MiB, so the retained log holds between 5 and 10 MiB of the latest output.
- **D8. Records after a container ends.** Remove the container directory at once. Keep the state file and log with the exit status until `graft rm ID` removes them.
- **D9. `graft ps`.** Show running detached containers. `graft ps -a` also shows finished records.
- **D10. `graft logs`.** `graft logs ID` writes the whole log to stdout. `-f` keeps following until the container ends or the user interrupts.
- **D11. `graft stop`.** Send `SIGTERM` to the guest, kill it after 10 seconds, and return once the supervisor has finished cleanup. There is no timeout flag.
- **D12. Guest lifetime when the supervisor is killed.** Tie `proot` to the supervisor with `PR_SET_PDEATHSIG`, so killing the supervisor also ends `proot` and the guest. Stale cleanup still checks the recorded `proot` process as a fallback.
- **D13. Stale records.** A stale record is one whose supervisor died without recording an exit. Delete the record, its log, and its leftover container directory, and print a warning on stderr.
- **D14. Stale cleanup timing.** Run stale cleanup at the start of `graft run -d`, `ps`, `logs`, `stop`, `rm`, and `graft tui --attach`. Foreground `graft run` and plain `graft tui` do not run it.
- **D15. `graft tui` attachment.** Add `graft tui --attach ID` in this feature. It tails that container’s log. Quit leaves the container running, and Stop stops it. Plain `graft tui` is unchanged.
- **D16. Login.** Login into a running container is deferred to a later feature.
- **D17. Android background limits.** Graft does not manage wake locks. The README and the phone checks tell the user to run `termux-wake-lock` and exempt Termux from battery optimization.
- **D18. Backend contract.** Add the detached entry point to `ProotBackend` only, as `exec_captured` was added. `runtime-api` is unchanged. The supervisor reaches the backend through one function in `crates/cli`.
- **D19. Completion.** `verify` passes on the host tests. The device test and the Doze and phantom process checks are recorded as remaining manual work.

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | The user runs `graft run -d`, `graft ps`, `graft logs`, `graft stop`, `graft rm`, or `graft tui --attach`. |
| Inputs | The existing `graft run` flags and environment; a detached container id; the records under `<store>/detached/`. |
| Outputs | An id, a table, or log bytes on stdout; `graft:` messages on stderr; records under `<store>/detached/`; an exit status. |
| Acceptance | See **Acceptance criteria**. Host tests are required for `verify`. Phone checks are manual (D19). |

### Command line

```text
graft [--backend proot] run [-d|--detach] [--rm] [--pull] [-e KEY=VALUE]... [-w DIR] [-v HOST:GUEST]... IMAGE [COMMAND [ARG...]]
graft ps [-a]
graft logs [-f] ID
graft stop ID
graft rm ID
graft tui [--attach ID]
```

- `-d` and `--detach` come before `IMAGE` (D1). After `IMAGE` they are guest arguments.
- `--rm` is still accepted and changes nothing (D8).
- `ID` is exactly 12 lowercase hexadecimal characters (D2). Any other value is a usage error, so an id can never name a path outside `<store>/detached/`.
- Each new command accepts `-h` and `--help`. Extra or missing arguments are usage errors.
- `--backend proot` before a new command is accepted and has no effect. `--backend native` is still rejected.
- Help lists the new commands. The internal supervisor command is not listed.
- Foreground `graft run` and plain `graft tui` behave as before and create no detached records.

### Store layout

```text
<store>/detached/<id>/state.json
<store>/detached/<id>/log
<store>/detached/<id>/log.<generation>
<store>/detached/<id>/lock
<store>/detached/.cleanup
```

- `<store>/detached/` is created on the first detached start with mode `0700`. Each `<id>/` is `0700`, and its files are `0600`.
- Records live outside `<store>/containers/`, so the log survives removal of the container directory.
- `log` is a relative symlink to the current `log.<generation>` file. Only one generation is kept.
- `lock` is an empty file that the supervisor holds with an exclusive `flock` (D5). The descriptor is close-on-exec, so `proot` does not inherit it.
- `.cleanup` is a lock file that serializes removal of records.

`state.json` is the only control record (D4). It is replaced atomically by writing a temporary file in the same directory and renaming it.

| Field | Meaning |
|-------|---------|
| `version` | `1` |
| `id` | The detached id |
| `container_id` | `PreparedContainer.id`, naming `<store>/containers/<container_id>/` |
| `image` | The image reference as the user typed it |
| `command` | The guest argv |
| `supervisor_pid` | Process id of the supervisor. This is the PID the backlog asks for. |
| `supervisor_start` | Start time of the supervisor from `/proc/<pid>/stat` |
| `backend_pid` | Process id of `proot`, which also leads its process group |
| `backend_start` | Start time of `proot` |
| `started_at` | Unix seconds when `proot` was spawned |
| `status` | `running` or `exited` |
| `exit_code` | Guest status, or `null` while running |
| `finished_at` | Unix seconds when the container ended, or `null` |
| `error` | A backend error message, or `null` |

The state file holds no environment variables and no registry credentials. `container_id` read back from disk must be a single normal path component before it is used.

### Background start

The command the user typed is the launcher. The supervisor is the same `graft` binary started again with an internal command.

1. The launcher parses and validates the request, checks credentials, and runs `ProotBackend::check_host()`, exactly as `graft run` does.
2. The launcher opens the store and runs stale cleanup (D14).
3. The launcher finds or pulls the image and extracts it. `graft: pulling <reference>` goes to the launcher’s stderr.
4. The launcher picks a new id from `/dev/urandom` that is not already present under `<store>/detached/`.
5. The launcher starts the supervisor with the id, the manifest digest, and the run flags. The store root and bind hosts are passed as absolute paths. `GRAFT_REGISTRY_USER`, `GRAFT_REGISTRY_PASSWORD`, and `GRAFT_REGISTRY_HOST` are removed from the supervisor’s environment. The rest of the environment is inherited, so `PREFIX`, `PATH`, `TMPDIR`, `GRAFT_PROOT_NO_SECCOMP`, and `termux-exec` keep working.
6. The supervisor calls `setsid()` before anything else, installs its signal handling, and changes its working directory to `/`.
7. The supervisor creates a staging directory `<store>/tmp/detached-<id>/`, takes the exclusive lock on `lock`, and creates `log`.
8. The supervisor prepares the container from the given manifest digest with no host `TERM` and no host terminal bind. It never contacts a registry.
9. The supervisor checks that the launcher is still connected. If the launcher has gone, it removes the container and the staging directory and exits.
10. The supervisor starts the backend. Once `proot` is spawned, it writes `state.json` with `status: running`, renames the staging directory to `<store>/detached/<id>/`, and reports readiness to the launcher.
11. The supervisor points its own stdin, stdout, and stderr at `/dev/null`. Its own messages go through the log writer, so they count toward the cap.
12. The launcher prints `<id>` on stdout and exits 0 (D3).

Startup channel:

- The launcher creates a `UnixStream::pair()` and gives one end to the supervisor as its stdin. The supervisor’s stdout and stderr start as `/dev/null`.
- The supervisor sends one JSON line: `{"ready":true}` or `{"error":"<message>"}`.
- On an error, the launcher prints `graft: <message>` and exits 125.
- If the channel closes without a message, the launcher exits 125 with `graft: the detached supervisor exited during startup`.
- After readiness, both sides close the channel. The supervisor holds none of the launcher’s file descriptors, so `id=$(graft run -d ...)` returns.
- If readiness cannot be delivered, the supervisor kills the guest and removes the record and container.

Re-executing the binary:

- Use `std::env::current_exe()`.
- When `TERMUX_EXEC__PROC_SELF_EXE` is set to an absolute path of an executable file, use that path instead, because in `termux-exec`’s system-linker mode `/proc/self/exe` names the system linker.
- Do not call `process_group(0)` on the supervisor command. A process group leader cannot call `setsid()`.
- The internal command is `graft __supervise ID DIGEST IMAGE [flags...] [-- COMMAND...]`, or an equivalent private encoding. It is parsed only when it is the first argument.

A failure before readiness removes the staging directory and any prepared container. A staging directory left by a crash stays under `<store>/tmp/`, like other interrupted work there. A crash between preparing the container and publishing the record can leave that container directory behind.

### Supervisor lifetime

- The supervisor waits for the backend on the same thread that spawned `proot`. Killing the supervisor also ends `proot` and the guest (D12).
- `SIGTERM`, `SIGINT`, `SIGHUP`, and `SIGQUIT` sent to the supervisor each count as one stop request. The first sends `SIGTERM` to the guest. A second, or 10 seconds passing, kills `proot`’s process group (D11).
- `SIGUSR1` and `SIGUSR2` do nothing in the supervisor, so a stray one does not kill it.
- These dispositions apply even when the launcher inherited them as ignored, for example under `nohup`. `proot` and the guest still start with default dispositions for these signals.
- When the backend returns, the supervisor removes the container directory and keeps the record (D8). It writes `status: exited` with `exit_code` and `finished_at`, and exits. A backend error is stored in `error`, appended to the log as `graft: <message>`, and recorded with `exit_code` 125. A failed container removal is appended to the log as `graft: warning: <error>`.
- The supervisor writes the final state before it releases the lock.

### Log file

- `proot`’s stdout and stderr are both connected to the write end of one pipe, and its stdin is `/dev/null` (D6).
- A reader thread in the supervisor copies bytes from that pipe into the log, unchanged and in the order read. After `proot` exits, the thread drains what is left for up to 1 second, as `exec_captured` does.
- The log starts as `log.0`, and `log` points to it. Generations count up by one.
- The writer appends to the current generation and never truncates or rewrites it.
- A program that buffers stdout when it is not writing to a terminal may show output late.

Rotation (D7):

1. When the current generation reaches exactly 10 MiB, the writer creates `log.<next>` with mode `0600` and copies the last 5 MiB of the current generation into it.
2. It creates a temporary symlink to `log.<next>` and renames that symlink over `log`, so `log` always names a complete generation.
3. It unlinks the previous generation. Readers that still have it open can finish reading it.
4. The rest of the chunk is appended to the new generation.

The retained log is therefore never larger than 10 MiB. During rotation the record briefly holds up to 15 MiB. The cut is at a byte offset and may fall inside a line.

The writer serializes appends and rotation with one mutex. When the record is renamed out of staging, the writer’s directory path is updated under that mutex. If writing or rotating fails, for example on a full disk, the writer drops the affected bytes and keeps draining the pipe, so the guest does not block.

### Following the log

`detach::LogTail` is shared by `graft logs -f` and `graft tui --attach`. It holds an open descriptor for one generation, that generation’s number, and its offset.

1. To open, read the target of `log`, accept only a name of the form `log.<digits>`, and open that file. If the file vanished because of a rotation, retry.
2. On each poll, read the bytes available on the held descriptor.
3. Once the held descriptor is at its end, check the target of `log`. If it is the same generation, wait for the next poll.
4. If the target is the next generation, read the held descriptor to its end once more, because the writer finishes a generation before publishing the next. Then open the next generation and continue at offset 5 MiB, skipping the bytes already read. Output is neither lost nor repeated. If that generation has already been replaced, treat it as step 5.
5. If the target is two or more generations ahead, the reader fell behind. Finish the held descriptor, report a gap, and continue at offset 0 of the current generation.
6. If `log` is gone because the record was removed, finish the held descriptor and stop.

### List

`graft ps` runs stale cleanup and prints a header and one row per running record, oldest first (D9):

```text
ID            PID    STATUS    UPTIME  IMAGE
3f9a1c0b7d2e  12345  running   2m      stefanprodan/podinfo
```

- `PID` is `supervisor_pid`.
- `UPTIME` is the time since `started_at` in the largest whole unit: `s`, `m`, `h`, or `d`.
- `graft ps -a` also lists finished records. Their `PID` is `-`, `STATUS` is `exited(<code>)`, and `UPTIME` is the time they ran.
- With no records, only the header is printed. `graft ps` does not create a missing store.

### Logs

`graft logs ID` runs stale cleanup and copies the whole retained log unchanged to stdout (D10). After a rotation, that is the most recent 5 to 10 MiB.

- `-f` then polls `LogTail` every 100 ms for new bytes and follows rotations as described in **Following the log**. A gap prints `graft: warning: some log output was dropped` on stderr, and stdout continues with the current generation.
- `-f` ends after the supervisor’s lock is free and the remaining bytes, including any final rotation, have been copied. Ctrl-C ends only `graft logs`.
- `-f` on a finished record copies the log and returns.
- The reader keeps the descriptor open, so a concurrent `graft rm` does not cut off bytes already written.
- A closed stdout, as with `| head`, ends the command with status 0.

### Stop

`graft stop ID` takes no flags (D11). It runs stale cleanup and then:

1. Fails if the record is finished: `graft: container <id> is not running`.
2. Confirms that `supervisor_pid` is alive and has the recorded start time.
3. Sends `SIGTERM` to the supervisor.
4. Waits until the lock is free.
5. Prints `<id>` on stdout and exits 0.

If the lock is still held 15 seconds after the signal, `graft stop` sends `SIGKILL` to the supervisor and to the recorded `proot` process group, after checking their start times, runs stale cleanup, and exits 125 with a `graft:` message.

Two concurrent `graft stop` calls send two signals, and the second one kills the guest at once.

### Remove

`graft rm ID` runs stale cleanup, deletes a finished record, and prints `<id>`. A running record is refused with `graft: container <id> is running; stop it first`.

### Stale-record cleanup

Cleanup runs at the start of `graft run -d`, `ps`, `logs`, `stop`, `rm`, and `graft tui --attach` (D14). It takes the `.cleanup` lock and inspects each `<store>/detached/<id>/`:

| Lock | State | Result |
|------|-------|--------|
| Held | any | Live. Left alone. |
| Free | `exited` | Finished. Left alone. |
| Free | `running` | Stale. Removed. |
| Free | missing, unreadable, or unknown `version` | Stale. The record is removed. No container directory is touched, because its id is unknown. |

For a stale record (D13):

1. If `backend_pid` is alive with the recorded `backend_start`, kill that process group and wait up to 2 seconds for it to end.
2. Remove `<store>/containers/<container_id>/` if it exists.
3. Remove `<store>/detached/<id>/`.
4. Print `graft: warning: removed stale container <id>` on stderr.

If removing the container directory fails, keep the record, print the warning, and try again on the next cleanup. Entries in `<store>/detached/` that are not 12-character ids are ignored. Container directories that no detached record names, such as leftovers of a foreground run, are never touched.

Liveness is probed with a non-blocking shared `flock`, so two readers do not mistake each other for the supervisor. Cleanup takes an exclusive lock before deleting.

### `graft tui` attachment

`graft tui --attach ID` opens a viewer for one detached container (D15).

- It requires a terminal, like plain `graft tui`. It runs stale cleanup and resolves the id before entering the alternate screen, so an unknown id is an ordinary 125 error.
- The screen shows the status, the id and image, Stop and Quit buttons, the log, and key hints. The image and credential fields and Pull again are absent.
- On open, it reads at most the last 1 MiB of the current generation, dropping the first partial line when it started mid-file. It then reads new bytes from `LogTail` on each 50 ms tick, up to 64 KiB per tick.
- Rotation is followed as described in **Following the log**. The viewer moves to the next generation only after it has consumed the held one, even when that takes several ticks. The same `LineSplitter` continues across a rotation, so a line split by it stays whole.
- On a gap, the viewer flushes its pending partial line, shows `graft: some log output was dropped`, and continues with the current generation. Lines already on screen stay.
- Bytes pass through the existing `LineSplitter` and `Log`, so sanitizing, wrapping, scrolling, and the 2000-line limit are unchanged. All lines are shown without the `ERR` mark (D6).
- Stop sends one stop request to the supervisor. A second Stop sends another, which kills the guest.
- Quit, and `SIGHUP`, `SIGINT`, or `SIGTERM` sent to the viewer, close the viewer and leave the container running. Ctrl-C acts as Stop, as it does in plain `graft tui`.
- When the supervisor’s lock is free, the viewer reads the remaining bytes, including any final rotation, flushes a trailing partial line, and shows `graft: exited with status <n>`, the recorded error, or `graft: container <id> is gone` if the record was removed. The state becomes Exited.
- Attaching to a finished record shows its log and exit status.
- The viewer reads only the state file, the lock, and the log. It does not depend on which backend the supervisor runs.

### Exit status

| Outcome | Status |
|---------|--------|
| `--help` | 0 |
| Successful `run -d`, `ps`, `logs`, `stop`, or `rm` | 0 |
| Usage error or malformed id | 125 |
| Unknown id | 125 |
| Setup or startup failure of `run -d` | 125 |
| `stop` on a finished record, `rm` on a running record, or a stop that timed out | 125 |
| Store or I/O error | 125 |

`graft run -d` and `graft stop` do not return the guest’s status. It is available in `graft ps -a` and in `state.json`.

## Backend changes

`cli-detach` needs these changes in `backend-proot`. `exec` and `exec_captured` keep their behavior.

1. **Detached execution.** A new `ProotBackend::exec_detached` builds the same `proot` command, connects stdin to `/dev/null` and stdout and stderr to one shared pipe, and starts `proot` in its own process group. One reader thread passes the pipe’s bytes to an output callback while the backend waits. The backend does not know about the log file or rotation.
2. **Spawn notification.** `exec_detached` calls back with `proot`’s process id right after spawning it, so the supervisor can record it and report readiness. The existing `Capture.started` hook runs before the spawn and cannot report a spawn failure.
3. **Supervisor signals.** A new `SupervisorSignals` guard installs handlers for `SIGTERM`, `SIGINT`, `SIGHUP`, and `SIGQUIT` even when they were ignored, counts them, and installs a handler that discards `SIGUSR1` and `SIGUSR2`. Handlers are used throughout because `exec` resets a handler to the default, while `SIG_IGN` would be inherited by the guest. `ShutdownSignals` keeps its current behavior for `graft tui`.
4. **Stop handling.** The detached wait loop turns each counted signal into a stop request and reuses the existing `SIGTERM`-then-kill logic. A signal received before the spawn prevents the spawn and returns `128 + SIGTERM`.
5. **Parent-death signal.** `exec_detached` sets `PR_SET_PDEATHSIG` to `SIGKILL` in the child before `exec`, then checks that the parent is still the supervisor. This is the first use of `pre_exec` in `backend-proot`, and the closure lives in `sys.rs` and calls only async-signal-safe functions (D12).

`backend-ptrace` is unchanged. When the native backend exists, its detached entry point should accept the same output callback, signal source, and spawn callback, and run its tracer loop on the supervisor’s main thread.

## Crate contract

Exact internal names may vary. The public entry points below must exist.

### `backend-proot`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `ProotBackend::exec_detached(&spec, &DetachedRun)` | `Result<i32, String>` | supervisor | Holds `EXEC_LOCK` like the other entry points. |
| `DetachedRun.output` | `&(dyn Fn(&[u8]) + Sync)` | supervisor | Receives the combined stdout and stderr bytes in order. The supervisor passes them to the log writer. |
| `DetachedRun.signals` | `&SupervisorSignals` | supervisor | Source of stop requests. |
| `DetachedRun.spawned` | `&dyn Fn(u32) -> Result<(), String>` | supervisor | Called once with `proot`’s process id. An error kills `proot`’s process group and is returned. |
| `DetachedRun.grace` | `Duration` | supervisor | 10 seconds in production. Tests may shorten it. |
| `SupervisorSignals::install()` | `io::Result<SupervisorSignals>` | process | Restores previous dispositions on drop. |
| `SupervisorSignals::requests()` | `u32` | handler | Number of stop signals received. |

### `oci-core`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `remove_container_id(store, id)` | `Result<()>` | cleanup | Removes `<store>/containers/<id>` with the checks of `remove_container`. Rejects an id that is not one normal path component. |
| `Store::detached_dir()` | `PathBuf` | store | `<store>/detached`. Not created by `Store::open`. |

`prepare_container`, `remove_container`, `extract`, and `layers_from_manifest` keep their behavior.

### `graft` (cli)

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `Invocation` | new variants | parser | `Ps`, `Logs`, `Stop`, `Rm`, `TuiAttach`, and the internal supervisor command. |
| `RunRequest.detach` | `bool` | `-d`, `--detach` | `false` for plain `graft tui`. |
| `detach::start` | launcher sequence | `RunRequest`, `RunContext` | Returns the exit status. |
| `detach::supervise` | supervisor sequence | internal command | Owns the container from preparation to removal. |
| `detach::run_backend` | the one call to `ProotBackend::exec_detached` | supervisor | The only place the supervisor names a backend (D18). |
| `detach::records` | read, list, sweep, remove | `<store>/detached` | Shared by the commands and the viewer. |
| `detach::LogWriter` | append and rotate | output callback | Enforces the 10 MiB cap. The cap is a parameter so tests can use a smaller one. |
| `detach::LogTail` | open descriptor, generation, and offset | `log` | Shared by `graft logs -f` and the viewer. Reports bytes and gaps. |
| `detach::request_stop` | one `SIGTERM` to a verified supervisor | `state.json` | Shared by `graft stop` and the viewer. |
| `sys` | private module | `libc` | The only `unsafe` code in the `graft` binary: `setsid`, `flock`, `kill`, and `dup2`. |

Split `execute_with` in `run.rs` so the launcher can reuse validation, pull, and extract, and the supervisor can reuse preparation. Foreground and captured runs keep their behavior.

`crates/cli/Cargo.toml` moves `libc` from `[dev-dependencies]` to `[dependencies]` and adds `serde` and `serde_json`, which are already in `Cargo.lock`.

Suggested layout: `src/detach/mod.rs`, `src/detach/record.rs`, `src/detach/supervisor.rs`, `src/sys.rs`, and `src/tui/attach.rs`.

### Other crates

| Crate | This feature |
|-------|----------------|
| `runtime-api` | No change to `BindMount`, `RuntimeSpec`, or `RuntimeBackend` (D18). |
| `backend-ptrace` | No change. |

## Host tests

Host tests run on Linux and on Termux without `proot` or network access.

- Parser tests in `crates/cli/src/args.rs`.
- Record, liveness, log writer, and tail tests in `crates/cli/src/detach/`. Rotation tests use a small cap.
- Viewer tests in `crates/cli/src/tui/tests.rs`, driving the viewer state without a terminal.
- `crates/cli/tests/detach.rs`, which starts the built binary through `env!("CARGO_BIN_EXE_graft")` with the fixture, fake registry, and fake `proot` from `crates/cli/tests/common/mod.rs`.
- `backend-proot` tests for `exec_detached` and `SupervisorSignals` in `tests/backend.rs` and `tests/signals.rs`.
- `oci-core` tests for `remove_container_id`.

Fixtures:

- A long-running fake `proot` prints a line and blocks on a FIFO, as the existing `tui` tests do.
- To check that `SIGTERM` reaches the guest, the fake `proot` starts a separate guest executable, following the `own_sleep` and system-linker handling in `crates/backend-proot/tests/signals.rs`.
- Every test that starts a detached container has a drop guard that kills the recorded supervisor and backend processes, so a failed assertion leaves no process behind.
- Wait for conditions with a bounded poll. Do not rely on fixed sleeps.
- Run `graft run -d` with `Command::output()`. A supervisor that kept the launcher’s stdout open would hang that call, so bound it with a timeout.

## Device test

File: `crates/cli/tests/device_detach.rs`. One test named `detached_server`, marked `#[test]` and `#[ignore = "needs an aarch64 Termux device with proot and network access"]`.

```bash
pkg install proot
cargo test -p graft --test device_detach -- --ignored --nocapture
```

Steps inside the test:

1. Fail immediately unless `cfg!(target_arch = "aarch64")`.
2. Use a unique fixture store, as `device_run.rs` does.
3. Run `graft run -d stefanprodan/podinfo:latest` and read the id from stdout.
4. Assert that `graft ps` lists the id and that the supervisor leads its own session.
5. Poll `127.0.0.1:9898` with a plain HTTP request until it answers.
6. Assert that `graft logs <id>` is non-empty.
7. Run `graft stop <id>`. Assert that `graft ps` no longer lists it, `graft ps -a` shows it as exited, and `<store>/containers` is empty.
8. Run `graft rm <id>` and assert that the record is gone.
9. Start a second detached server, send `SIGKILL` to its supervisor, and assert that `proot` ends. Assert that the next `graft ps` removes the stale record and leaves `<store>/containers` empty.

### Manual phone checks

These cannot be automated in a unit test. The `docs` task records them in the README or the lesson. Graft itself does not take a wake lock (D17).

1. **Closed session.** Start a detached server, close the Termux session that started it, open a new one, and confirm that `graft ps` still lists it and the server answers.
2. **Doze and battery throttling.** With `termux-wake-lock` held and Termux exempt from battery optimization, leave the phone idle with the screen off and check that the server still answers afterward. Repeat without the wake lock and record whether the server was frozen or killed. A frozen process still holds its lock, so `graft ps` reports it as running.
3. **Phantom process limit.** On Android 12 and later, many builds cap child processes across apps at 32 and can kill them without notice. Each detached container uses at least three processes: the supervisor, `proot`, and the guest. Run a multi-process workload, record whether processes disappear, and confirm that the next `graft ps` cleans up any stale record.
4. **Killed Termux.** Force-stop Termux while a detached server runs. Reopen Termux and confirm that `graft ps` removes the stale record and leaves no container directory.

## Acceptance criteria

Host tests must cover at least the following.

1. **Parsing:** `-d` and `--detach` set `detach`; `-d` after `IMAGE` is a guest argument; each new command parses, accepts `--help`, and rejects malformed ids and extra arguments with 125.
2. **Start:** `graft run -d` prints a 12-character id and exits 0 while the fake `proot` is still running. `state.json` names a live supervisor whose session id equals its process id.
3. **Startup errors:** a missing `proot`, a failed pull, an image without a command, and an image without `env` exit 125 with a `graft:` message and leave no record and no container.
4. **Launcher independence:** closing the launcher’s output pipes returns promptly. Sending `SIGHUP` to the launcher’s process group after start does not end the container.
5. **Abandoned start:** if the startup channel closes before readiness, the supervisor leaves no record and no container.
6. **Credentials:** `GRAFT_REGISTRY_*` values are absent from the supervisor’s environment, `state.json`, and `log`.
7. **Guest setup:** the fake `proot` receives the `-e`, `-w`, and `-v` values and the command, no host `TERM`, and an empty stdin.
8. **Log:** stdout and stderr from the fake `proot` both appear in `log` and in `graft logs`. `graft logs -f` prints later output and returns after the container ends. A fake `proot` that alternates writes to stdout and stderr produces that same order in the log.
9. **Rotation:** writing past the cap leaves one generation no larger than the cap, holding the most recent bytes. `LogTail` across one rotation returns every byte once and in order. Across two or more rotations it reports a gap and continues with the current generation. The viewer keeps a line that spans a rotation intact and shows the gap message.
10. **List:** `graft ps` shows running records only, `graft ps -a` also shows finished ones with their exit status, and `graft ps` on a missing store creates nothing.
11. **Exit:** a fake `proot` that exits 7 leaves an `exited` record with `exit_code` 7 and no container directory.
12. **Stop:** `graft stop` delivers `SIGTERM` to the guest and returns after cleanup. A guest that ignores `SIGTERM` is killed after the grace period. Stopping a finished record exits 125.
13. **Signals:** a supervisor started with `SIGTERM` ignored still stops on `graft stop`.
14. **Remove:** `graft rm` deletes a finished record and refuses a running one.
15. **Stale cleanup:** after `SIGKILL` of the supervisor, the fake `proot` ends, and the next `graft ps` removes the record and container directory and prints the warning. A malformed record is removed. An unrelated directory under `<store>/containers/` is kept.
16. **PID reuse:** a record whose `supervisor_pid` names a live process with a different start time is never signaled.
17. **Several containers:** two detached containers run at once and stop independently.
18. **Viewer:** `graft tui --attach` shows existing and new log lines, Quit leaves the container running, Stop ends it, and the exit status is shown. An unknown id exits 125 before the screen opens. Plain `graft tui` tests pass unchanged.
19. **Boundaries:** `cargo tree -p oci-core` shows no `runtime-api` or backend dependency. `runtime-api` and `backend-ptrace` are unchanged.
20. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed. The device tests are reported as ignored.

Manual device acceptance: on a phone, `cargo test -p graft --test device_detach -- --ignored --nocapture` reports `1 passed`, and the manual phone checks are recorded.

## How this fits the roadmap

`cli-detach` follows Phase 1 and runs on the existing `cli-run` path. Building the supervisor before the native backend lets the native tracer later run inside that same supervisor, while `graft ps`, `graft logs`, `graft stop`, and the `graft tui` viewer keep reading the same record and log.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `runtime` | #154 | **Implement** the `backend-proot` changes and the two `oci-core` additions, with tests. `runtime-api` itself is unchanged (D18). |
| `cli` | #155 | **Implement** the parser changes, launcher, supervisor, records, commands, viewer, host tests, and `crates/cli/tests/device_detach.rs`. |
| `verify` | #156 | **Run** workspace format, build, and test and the acceptance list. Record the phone checks as manual (D19). |
| `docs` | #157 | **Update** README, add `docs/decisions/008-cli-detach.md`, and add `docs/learn/cli-detach.md`. Do not describe Graft as a sandbox. |

## Teaching (spec-level)

The `docs` task adds `docs/learn/cli-detach.md` in the existing lesson format: what the feature is, where it lives, concepts, runnable examples, and exercises with checks. Do not add the lesson during spec. The lesson should teach:

- **Sessions and process groups.** What `setsid` changes, why closing a terminal sends `SIGHUP`, and why the supervisor needs its own session.
- **Re-executing a program.** Why Graft starts its own binary again instead of forking a Rust process, and how a socket pair reports startup success.
- **File descriptors and redirection.** Connecting stdout and stderr to one pipe, and why an inherited descriptor can keep a pipe open.
- **Log rotation.** Capping a log by replacing it with a new generation that keeps the newest bytes.
- **Liveness.** `flock` as a lock the kernel releases on exit, process id reuse, and start times in `/proc/<pid>/stat`.
- **Stopping a process tree.** `SIGTERM`, a grace period, `SIGKILL` to a process group, and `PR_SET_PDEATHSIG`.
- **Tailing a file.** Remembering an offset, polling for new bytes, and continuing across a rotation.
- **Android background limits.** Doze, battery optimization, wake locks, and the phantom process limit.

Include host examples that run with `sh`, `python3`, or `rustc`, and one phone exercise that starts a detached server and checks it after the screen has been off.

## Touchpoints

- Likely edits: `crates/cli/Cargo.toml`, `Cargo.lock`, `crates/cli/src/main.rs`, `crates/cli/src/args.rs`, `crates/cli/src/run.rs`, new `crates/cli/src/detach/` and `crates/cli/src/sys.rs`, `crates/cli/src/tui/`, new `crates/cli/tests/detach.rs` and `crates/cli/tests/device_detach.rs`, `crates/cli/tests/common/mod.rs`, `crates/backend-proot/src/lib.rs`, `capture.rs`, `signals.rs`, `sys.rs` and their tests, and `crates/oci-core/src/container.rs`, `store.rs`, and `lib.rs`.
- Docs edits: `README.md` (status, detached commands, host and device test commands, phone checks, the 10 MiB log cap from D7, and the wake lock advice from D17), new `docs/decisions/008-cli-detach.md`, new `docs/learn/cli-detach.md`, `docs/learn/README.md`, and short notes in `docs/decisions/004-proot-backend.md` and `docs/decisions/007-graft-tui.md` pointing to ADR 008.
- Host tests vs device tests: the lifecycle, records, cleanup, and viewer run on the host with a fake `proot`. A real server, Doze, and the phantom process limit are checked on a phone.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- `crates/cli/src/args.rs` accepts only `run` and `tui`.
- `crates/backend-proot` has `exec` and `exec_captured`, and no detached entry point or parent-death signal.
- `crates/backend-ptrace` is a stub `exec`.
- Pull, store, extract, container preparation, `graft run`, and `graft tui` **are** implemented.

## Risks

- The detached wait loop reuses the existing 10 ms polling, which wakes the supervisor 100 times a second for as long as a container runs. This costs battery on a phone. A blocking wait can replace it later without changing the commands.
- Output older than the retained 5 to 10 MiB is discarded (D7). Each finished record can still hold up to 10 MiB.
- Finished records accumulate until `graft rm` (D8).
- The guest runs as the same user and can read or change `<store>/detached/`. The records are bookkeeping, not protection.
- `PR_SET_PDEATHSIG` and `flock` on Android storage should be confirmed by the device test.
- The supervisor’s command line is visible in `/proc/<pid>/cmdline`, so `-e` values passed to it are visible to the same user, as they already are on `proot`’s command line.

## Out of scope

- Restart policies, restarting a finished container, or keeping a container directory
- Login or `exec` into a running container (D16)
- Tracking foreground `graft run` or plain `graft tui` containers
- Changing what plain `graft tui` does
- Port publishing, health checks, and a configurable log size
- Managing `termux-wake-lock` or Android battery settings (D17)
- Native backend selection (`cli-backend-select`) and `graft selftest`
- Marking `cli-detach` implemented or ✅ in the backlog during spec

## Open decisions

None. Every choice for this feature is in **Locked decisions** and **Behavior spec**.

---

## Implementation result

### Changes

- `backend-proot` adds `ProotBackend::exec_detached`, `DetachedRun`, and `SupervisorSignals`. `proot` gets one shared output pipe, its own process group, and a `PR_SET_PDEATHSIG` of `SIGKILL`. The detached wait loop reuses the captured stop logic.
- `oci-core` adds `remove_container_id` and `Store::detached_dir()`.
- `graft` adds `-d`/`--detach`, `ps`, `logs`, `stop`, `rm`, `tui --attach`, and the private `__supervise` command. `src/detach/` holds the launcher, supervisor, records, log writer, and tail. `src/sys.rs` wraps `setsid`, `flock`, `kill`, and `dup2`. `src/tui/attach.rs` is the viewer. `run.rs` is split into `Setup` and `prepare`.
- `crates/cli/tests/detach.rs` and the ignored `crates/cli/tests/device_detach.rs` cover the feature. `tests/common/mod.rs` gains the system-linker-aware `launch` helper.
- README, ADR 008, notes in ADRs 004 and 007, and `docs/learn/cli-detach.md` describe the feature.

### Verification

- [x] How tested: on rustc 1.87.0, `cargo fmt --all -- --check`, `cargo build --workspace --locked`, `cargo test --workspace --locked` (251 passed, 3 ignored device tests), and `cargo check --workspace --all-targets --target aarch64-linux-android` with the Android NDK compiler. The detach and signal tests also passed with `bash` as `sh`. `cargo tree -p oci-core` shows no `runtime-api` or backend dependency. `runtime-api` and `backend-ptrace` are unchanged. The lesson’s host examples were run.
- [x] What remains manual: `cargo test -p graft --test device_detach -- --ignored --nocapture` on an aarch64 Termux phone, and the four manual phone checks for a closed session, Doze and battery throttling, the phantom process limit, and a killed Termux.

### Deviations from spec

- None in the locked decisions. Clarifications: the supervisor moves the startup channel to a close-on-exec duplicate and points its standard streams at `/dev/null` before preparation, so no child can inherit the channel. Every `GRAFT_REGISTRY_*` variable is removed from the supervisor’s environment. The grace-period kill is tested in `backend-proot` with a shortened grace, and the CLI test covers the second-stop kill. A record with an invalid `container_id` is treated as malformed.

### Follow-ups

- Run the `device_detach` test and the manual phone checks on a phone.
- Replace the 10 ms polling wait loop with a blocking wait to save battery.
- Close task issues #153–#157 with a writer token.

---

## Handoff summary

- `graft run -d` starts a per-container supervisor in its own session and returns a 12-character id once `proot` is spawned. `graft ps`, `logs`, `stop`, and `rm` manage it.
- Each record is `<store>/detached/<id>/` with `state.json`, a raw combined `log` capped at 10 MiB by rotation, and a `flock`-held `lock`. A free lock on a running record marks it stale.
- `backend-proot` gains `exec_detached` and `SupervisorSignals`, with one shared output pipe, a spawn callback, and a parent-death signal. `oci-core` gains removal by id. `runtime-api` is unchanged.
- `graft tui --attach ID` tails the log and leaves the container running on quit.
- D1–D19 are locked, and no open decisions remain.
