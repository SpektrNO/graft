# Handoff: Detached containers with list, logs, and stop

**Status:** spec  
**Created:** 2026-12-28  
**Design agent:** spec complete  
**Developer agent:** pending

The parent issue currently points Spec at `README.md`. The implementable contract is this handoff, plus the design sources named below. `graft run` and `graft tui` both run a container only for as long as their own process lives. No detached mode exists yet.

**Open decisions remain.** Every choice in **Open decisions** is waiting for the user. The behavior, crate contract, and acceptance criteria below describe the recommended option for each one. Do not start implementation until the user has accepted or changed those decisions and this handoff has been updated to record them as locked.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `cli-detach` |
| Parent issue | #152 — https://github.com/SpektrNO/graft/issues/152 |
| Open tasks | `spec` (#153), `runtime` (#154), `cli` (#155), `verify` (#156), `docs` (#157) |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

`spec` is #153. It stays open until the open decisions are locked. This environment’s GitHub token cannot write to issues (`Resource not accessible by integration`), so the `status/in-progress` label could not be applied. The parent issue #152 stays open until implementation lands.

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

These are given and are not open:

1. Each detached container has its own supervisor, started in a new session with `setsid`.
2. Guest stdout and stderr go to a log file that `graft tui` can tail.
3. Stop, status, and login use either a state file or a Unix socket. Which one is D4.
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

## Open decisions

Each item changes behavior the user can observe, or fixes a contract later features depend on. The recommended option is the one the rest of this handoff describes.

### D1. Command names

| Option | Behavior |
|--------|----------|
| **A (recommended)** | `graft run -d` or `--detach`, then `graft ps`, `graft logs ID`, and `graft stop ID`. |
| B | Only `-d`, matching the short-only value flags of `graft run`. |
| C | A separate `graft start IMAGE` command for background containers, and `graft list` instead of `graft ps`. |

Recommendation: **A**. These are the names Docker users already know, and `-d` reuses every existing `graft run` flag.

### D2. Container identifier

`PreparedContainer.id` has the form `<pid>-<nanoseconds>-<n>`, which is about 25 characters and starts with a process id.

| Option | Behavior |
|--------|----------|
| **A (recommended)** | A new 12-character lowercase hexadecimal id for each detached container. Commands require the full id. |
| B | Reuse `PreparedContainer.id` unchanged. |
| C | A short id plus an optional `--name NAME`, accepted wherever an id is. |

Recommendation: **A**. It is short enough to read on a phone and needs no name registry. C is the alternative if the user expects to keep several servers running.

### D3. When the start command returns

| Option | Behavior |
|--------|----------|
| **A (recommended)** | After pull, extract, and preparation have finished and `proot` has been spawned. Setup errors appear on the terminal and exit 125. Success prints the id on stdout and exits 0. |
| B | Immediately after the supervisor process is spawned. Setup errors appear only in the log. |
| C | Like A, and also wait a fixed short interval to report a guest that exits at once. |

Recommendation: **A**. A typo or a failed pull is reported where the user typed the command. A guest that exits immediately after starting is still a successful start; its status is kept in the record (D8).

### D4. Control channel

| Option | Behavior |
|--------|----------|
| **A (recommended)** | A state file under the store for status, and signals to the supervisor for stop. |
| B | A Unix socket per container for status and stop, plus a state file for the process id and finished records. |
| C | A Unix socket only, with no state file. |

Recommendation: **A**. The backlog already requires the process id under the store, and a state file also describes finished containers. A socket path is limited to 108 bytes, and the default Termux store path already uses about half of that. B is the better choice if login (D16) is wanted soon, because a socket can carry requests and file descriptors.

### D5. Liveness check

| Option | Behavior |
|--------|----------|
| **A (recommended)** | The supervisor holds an exclusive `flock` on a lock file in its record for its whole life. A free lock means the supervisor is gone. |
| B | Compare the recorded process id and its start time from `/proc/<pid>/stat`. |

Recommendation: **A**. The kernel releases the lock when the supervisor dies, and a reused process id cannot look alive. The start time is still recorded so that `graft stop` can confirm which process it signals.

### D6. Log format

| Option | Behavior |
|--------|----------|
| **A (recommended)** | One file. Guest stdout and stderr are connected directly to it and written as raw bytes in the order the guest writes them. |
| B | Two files, one for stdout and one for stderr. `graft logs` writes each to the matching stream, and `graft tui` keeps the `ERR` mark. |
| C | One file with a per-line stream marker, written by the supervisor from pipes. |

Recommendation: **A**. It matches the design notes, keeps the interleaving the guest produced, and needs no reader threads in the supervisor. The cost is that `graft tui` cannot mark stderr lines for a detached container.

### D7. Log size

| Option | Behavior |
|--------|----------|
| **A (recommended)** | No limit. The log grows until the container ends. |
| B | A fixed cap, such as 10 MiB. The supervisor copies output from pipes and rotates or truncates the file. |
| C | The supervisor truncates the directly written file when it passes a cap. |

Recommendation: **A** for this first version. B and C both lose output and complicate tailing. The risk is a chatty server filling phone storage; the README should say so. Choose B if unattended long runs are the main use.

### D8. Records after a container ends

| Option | Behavior |
|--------|----------|
| **A (recommended)** | Remove the container directory at once. Keep the state file and log with the exit status until `graft rm ID` removes them. |
| B | Remove the container directory, state file, and log as soon as the container ends. |
| C | Keep finished records and delete the oldest automatically beyond a fixed number, such as 10. |
| D | Remove everything when `--rm` is given, otherwise keep the record. |

Recommendation: **A**. Without the log and exit status, a server that crashes in the background leaves no trace. The container directory is still always removed, as in ADR 005. C is the alternative if forgotten logs are a concern.

### D9. What `graft ps` shows

| Option | Behavior |
|--------|----------|
| **A (recommended)** | Running detached containers. `graft ps -a` also shows finished records. |
| B | Only running containers, with no way to list finished ones. |
| C | Running and finished containers by default. |

Recommendation: **A**. The backlog asks for running containers, and `-a` makes the records kept by D8 findable.

### D10. `graft logs`

| Option | Behavior |
|--------|----------|
| **A (recommended)** | `graft logs ID` writes the whole log to stdout. `-f` keeps following until the container ends or the user interrupts. |
| B | Only the one-shot form. |
| C | A plus `--tail N`. |

Recommendation: **A**. Following is the usual way to watch a server, and `--tail` can be replaced by piping to `tail`.

### D11. `graft stop`

| Option | Behavior |
|--------|----------|
| **A (recommended)** | Send `SIGTERM` to the guest, kill it after 10 seconds, and return once the supervisor has finished cleanup. No timeout flag. |
| B | A plus `-t SECONDS` to choose the grace period. |
| C | Request the stop and return immediately. |

Recommendation: **A**. It reuses the stop behavior of `graft tui`, and when the command returns the container is gone.

### D12. Guest lifetime when the supervisor is killed

| Option | Behavior |
|--------|----------|
| **A (recommended)** | Tie `proot` to the supervisor with `PR_SET_PDEATHSIG`, so killing the supervisor also ends `proot` and the guest. |
| B | Leave `proot` running. Stale cleanup finds the recorded `proot` process and kills it. |
| C | Leave `proot` running and do not touch it. |

Recommendation: **A**. An orphaned server would keep its port and run from a directory that cleanup wants to delete. Cleanup still checks the recorded `proot` process as a fallback.

### D13. Stale records

A stale record is one whose supervisor died without recording an exit.

| Option | Behavior |
|--------|----------|
| **A (recommended)** | Delete the record, its log, and its leftover container directory, and print a warning on stderr. |
| B | Delete the leftover container directory and keep the record and log, marked `lost`, until `graft rm`. |
| C | Delete everything silently. |

Recommendation: **A**. The backlog says stale records are removed. The warning tells the user that a container disappeared. B keeps the evidence of a crash.

### D14. When stale cleanup runs

| Option | Behavior |
|--------|----------|
| **A (recommended)** | At the start of `graft run -d`, `ps`, `logs`, `stop`, `rm`, and `graft tui --attach`. |
| B | A plus every foreground `graft run` and plain `graft tui`. |
| C | Only through an explicit `graft prune` command. |

Recommendation: **A**. Foreground `graft run` and plain `graft tui` keep their current behavior. The cost is that leftovers stay on disk until the next detached command.

### D15. `graft tui` attachment

| Option | Behavior |
|--------|----------|
| **A (recommended)** | Add `graft tui --attach ID` in this feature. It tails that container’s log. Quit leaves the container running, and Stop stops it. Plain `graft tui` is unchanged. |
| B | Define the log and state contract now and leave the `graft tui` change to a later feature. |
| C | Make plain `graft tui` start detached containers, so quitting the screen leaves them running. |

Recommendation: **A**. It delivers the tailing the design notes describe without changing what plain `graft tui` does today. B keeps this feature smaller.

### D16. Login into a running container

The design notes mention login alongside stop and status.

| Option | Behavior |
|--------|----------|
| **A (recommended)** | Defer login to a later feature. |
| B | Add `graft exec ID COMMAND` now. |

Recommendation: **A**. `proot` has no way to join an existing traced process tree, so a login would be a second `proot` on the same rootfs. That needs its own design.

### D17. Android background limits

| Option | Behavior |
|--------|----------|
| **A (recommended)** | Graft does not manage wake locks. README and the phone checks tell the user to run `termux-wake-lock` and exempt Termux from battery optimization. |
| B | The supervisor runs `termux-wake-lock` on start and `termux-wake-unlock` on exit. |

Recommendation: **A**. The wake lock is shared by the whole Termux app, so releasing it when one container ends could drop a lock the user or another container relies on.

### D18. Backend contract for the supervisor

| Option | Behavior |
|--------|----------|
| **A (recommended)** | Add the detached entry point to `ProotBackend` only, as `exec_captured` was added. `runtime-api` is unchanged. The supervisor reaches the backend through one function in `crates/cli`. |
| B | Add a detached execution method and its types to `runtime-api` now, implemented by `ProotBackend`. |

Recommendation: **A**. The native backend does not exist yet, so a shared trait would be guessed. `cli-backend-select` can lift the entry point into `runtime-api` once there are two backends.

### D19. Whether the phone run gates completion

| Option | Behavior |
|--------|----------|
| **A (recommended)** | `verify` passes on the host tests. The device test and the Doze and phantom process checks are recorded as remaining manual work. |
| B | The feature is not done until the device test and the manual phone checks have passed. |

Recommendation: **A**. It follows `proot-backend` and `cli-run`.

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

- `-d` and `--detach` come before `IMAGE`. After `IMAGE` they are guest arguments.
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
<store>/detached/<id>/lock
<store>/detached/.cleanup
```

- `<store>/detached/` is created on the first detached start with mode `0700`. Each `<id>/` is `0700`, and its files are `0600`.
- Records live outside `<store>/containers/`, so the log survives removal of the container directory.
- `lock` is an empty file that the supervisor holds with an exclusive `flock` (D5). The descriptor is close-on-exec, so `proot` does not inherit it.
- `.cleanup` is a lock file that serializes removal of records.

`state.json` is replaced atomically by writing a temporary file in the same directory and renaming it.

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
11. The supervisor points its own stdin at `/dev/null` and its own stdout and stderr at `log`.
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

- The supervisor waits for the backend on the same thread that spawned `proot`.
- `SIGTERM`, `SIGINT`, `SIGHUP`, and `SIGQUIT` sent to the supervisor each count as one stop request. The first sends `SIGTERM` to the guest. A second, or 10 seconds passing, kills `proot`’s process group (D11).
- `SIGUSR1` and `SIGUSR2` do nothing in the supervisor, so a stray one does not kill it.
- These dispositions apply even when the launcher inherited them as ignored, for example under `nohup`. `proot` and the guest still start with default dispositions for these signals.
- When the backend returns, the supervisor removes the container directory, writes `status: exited` with `exit_code` and `finished_at`, and exits. A backend error is stored in `error`, appended to the log as `graft: <message>`, and recorded with `exit_code` 125. A failed container removal is appended to the log as `graft: warning: <error>`.
- The supervisor writes the final state before it releases the lock.

### Log file

- `log` is opened with `O_APPEND`. `proot`’s stdout and stderr are both connected to it, and its stdin is `/dev/null` (D6).
- Bytes are stored unchanged. The file has no size limit (D7).
- The file is never renamed or truncated while the record exists, so a reader can keep one open descriptor and remember its offset.
- A program that buffers stdout when it is not writing to a terminal may show output late.

### List

`graft ps` runs stale cleanup and prints a header and one row per running record, oldest first:

```text
ID            PID    STATUS    UPTIME  IMAGE
3f9a1c0b7d2e  12345  running   2m      stefanprodan/podinfo
```

- `PID` is `supervisor_pid`.
- `UPTIME` is the time since `started_at` in the largest whole unit: `s`, `m`, `h`, or `d`.
- `graft ps -a` also lists finished records. Their `PID` is `-`, `STATUS` is `exited(<code>)`, and `UPTIME` is the time they ran.
- With no records, only the header is printed. `graft ps` does not create a missing store.

### Logs

`graft logs ID` runs stale cleanup and copies `log` unchanged to stdout.

- `-f` then polls every 100 ms for new bytes. It ends after the supervisor’s lock is free and the remaining bytes have been copied. Ctrl-C ends only `graft logs`.
- `-f` on a finished record copies the log and returns.
- The reader keeps the descriptor open, so a concurrent `graft rm` does not cut off bytes already written.
- A closed stdout, as with `| head`, ends the command with status 0.

### Stop

`graft stop ID` runs stale cleanup and then:

1. Fails if the record is finished: `graft: container <id> is not running`.
2. Confirms that `supervisor_pid` is alive and has the recorded start time.
3. Sends `SIGTERM` to the supervisor.
4. Waits until the lock is free.
5. Prints `<id>` on stdout and exits 0.

If the lock is still held 15 seconds after the signal, `graft stop` sends `SIGKILL` to the supervisor and to the recorded `proot` process group, after checking their start times, runs stale cleanup, and exits 125 with a `graft:` message.

Two concurrent `graft stop` calls send two signals, and the second one kills the guest at once.

### Remove

`graft rm ID` deletes a finished record and prints `<id>`. A running record is refused with `graft: container <id> is running; stop it first`.

### Stale-record cleanup

Cleanup takes the `.cleanup` lock and inspects each `<store>/detached/<id>/`:

| Lock | State | Result |
|------|-------|--------|
| Held | any | Live. Left alone. |
| Free | `exited` | Finished. Left alone. |
| Free | `running` | Stale. Removed. |
| Free | missing, unreadable, or unknown `version` | Stale. The record is removed. No container directory is touched, because its id is unknown. |

For a stale record:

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
- On open, it reads at most the last 1 MiB of `log`, dropping the first partial line when it started mid-file. It then reads new bytes on each 50 ms tick, up to 64 KiB per tick.
- Bytes pass through the existing `LineSplitter` and `Log`, so sanitizing, wrapping, scrolling, and the 2000-line limit are unchanged. All lines are shown without the `ERR` mark (D6).
- Stop sends one stop request to the supervisor. A second Stop sends another, which kills the guest.
- Quit, and `SIGHUP`, `SIGINT`, or `SIGTERM` sent to the viewer, close the viewer and leave the container running. Ctrl-C acts as Stop, as it does in plain `graft tui`.
- When the supervisor’s lock is free, the viewer reads the remaining bytes, flushes a trailing partial line, and shows `graft: exited with status <n>`, the recorded error, or `graft: container <id> is gone` if the record was removed. The state becomes Exited.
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

1. **Detached execution.** A new `ProotBackend::exec_detached` builds the same `proot` command, connects stdin to `/dev/null` and stdout and stderr to the log file, and starts `proot` in its own process group.
2. **Spawn notification.** `exec_detached` calls back with `proot`’s process id right after spawning it, so the supervisor can record it and report readiness. The existing `Capture.started` hook runs before the spawn and cannot report a spawn failure.
3. **Supervisor signals.** A new `SupervisorSignals` guard installs handlers for `SIGTERM`, `SIGINT`, `SIGHUP`, and `SIGQUIT` even when they were ignored, counts them, and installs a handler that discards `SIGUSR1` and `SIGUSR2`. Handlers are used throughout because `exec` resets a handler to the default, while `SIG_IGN` would be inherited by the guest. `ShutdownSignals` keeps its current behavior for `graft tui`.
4. **Stop handling.** The detached wait loop turns each counted signal into a stop request and reuses the existing `SIGTERM`-then-kill logic. A signal received before the spawn prevents the spawn and returns `128 + SIGTERM`.
5. **Parent-death signal.** `exec_detached` sets `PR_SET_PDEATHSIG` to `SIGKILL` in the child before `exec`, then checks that the parent is still the supervisor. This is the first use of `pre_exec` in `backend-proot`, and the closure lives in `sys.rs` and calls only async-signal-safe functions (D12).

`backend-ptrace` is unchanged. When the native backend exists, its detached entry point should accept the same log file, signal source, and spawn callback, and run its tracer loop on the supervisor’s main thread.

## Crate contract

Exact internal names may vary. The public entry points below must exist.

### `backend-proot`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `ProotBackend::exec_detached(&spec, &DetachedRun)` | `Result<i32, String>` | supervisor | Holds `EXEC_LOCK` like the other entry points. |
| `DetachedRun.log` | `&File` | supervisor | Opened for appending. Cloned for stdout and stderr. |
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
| `detach::records` | read, list, sweep, remove | `<store>/detached` | Shared by the commands and the viewer. |
| `detach::LogTail` | open descriptor and offset | `log` | Shared by `graft logs -f` and the viewer. |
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
- Record, liveness, and tail tests in `crates/cli/src/detach/`.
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

These cannot be automated in a unit test. The `docs` task records them in the README or the lesson.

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
8. **Log:** stdout and stderr from the fake `proot` both appear in `log` and in `graft logs`. `graft logs -f` prints later output and returns after the container ends.
9. **List:** `graft ps` shows running records only, `graft ps -a` also shows finished ones with their exit status, and `graft ps` on a missing store creates nothing.
10. **Exit:** a fake `proot` that exits 7 leaves an `exited` record with `exit_code` 7 and no container directory.
11. **Stop:** `graft stop` delivers `SIGTERM` to the guest and returns after cleanup. A guest that ignores `SIGTERM` is killed after the grace period. Stopping a finished record exits 125.
12. **Signals:** a supervisor started with `SIGTERM` ignored still stops on `graft stop`.
13. **Remove:** `graft rm` deletes a finished record and refuses a running one.
14. **Stale cleanup:** after `SIGKILL` of the supervisor, the fake `proot` ends, and the next `graft ps` removes the record and container directory and prints the warning. A malformed record is removed. An unrelated directory under `<store>/containers/` is kept.
15. **PID reuse:** a record whose `supervisor_pid` names a live process with a different start time is never signaled.
16. **Several containers:** two detached containers run at once and stop independently.
17. **Viewer:** `graft tui --attach` shows existing and new log lines, Quit leaves the container running, Stop ends it, and the exit status is shown. An unknown id exits 125 before the screen opens. Plain `graft tui` tests pass unchanged.
18. **Boundaries:** `cargo tree -p oci-core` shows no `runtime-api` or backend dependency. `runtime-api` and `backend-ptrace` are unchanged.
19. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed. The device tests are reported as ignored.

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
- **File descriptors and redirection.** Connecting stdout and stderr to one append-only file, and why an inherited descriptor can keep a pipe open.
- **Liveness.** `flock` as a lock the kernel releases on exit, process id reuse, and start times in `/proc/<pid>/stat`.
- **Stopping a process tree.** `SIGTERM`, a grace period, `SIGKILL` to a process group, and `PR_SET_PDEATHSIG`.
- **Tailing a file.** Remembering an offset and polling for new bytes.
- **Android background limits.** Doze, battery optimization, wake locks, and the phantom process limit.

Include host examples that run with `sh`, `python3`, or `rustc`, and one phone exercise that starts a detached server and checks it after the screen has been off.

## Touchpoints

- Likely edits: `crates/cli/Cargo.toml`, `Cargo.lock`, `crates/cli/src/main.rs`, `crates/cli/src/args.rs`, `crates/cli/src/run.rs`, new `crates/cli/src/detach/` and `crates/cli/src/sys.rs`, `crates/cli/src/tui/`, new `crates/cli/tests/detach.rs` and `crates/cli/tests/device_detach.rs`, `crates/cli/tests/common/mod.rs`, `crates/backend-proot/src/lib.rs`, `capture.rs`, `signals.rs`, `sys.rs` and their tests, and `crates/oci-core/src/container.rs`, `store.rs`, and `lib.rs`.
- Docs edits: `README.md` (status, detached commands, host and device test commands, phone checks), new `docs/decisions/008-cli-detach.md`, new `docs/learn/cli-detach.md`, `docs/learn/README.md`, and short notes in `docs/decisions/004-proot-backend.md` and `docs/decisions/007-graft-tui.md` pointing to ADR 008.
- Host tests vs device tests: the lifecycle, records, cleanup, and viewer run on the host with a fake `proot`. A real server, Doze, and the phantom process limit are checked on a phone.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- `crates/cli/src/args.rs` accepts only `run` and `tui`.
- `crates/backend-proot` has `exec` and `exec_captured`, and no detached entry point or parent-death signal.
- `crates/backend-ptrace` is a stub `exec`.
- Pull, store, extract, container preparation, `graft run`, and `graft tui` **are** implemented.

## Risks

- The detached wait loop reuses the existing 10 ms polling, which wakes the supervisor 100 times a second for as long as a container runs. This costs battery on a phone. A blocking wait can replace it later without changing the commands.
- An unlimited log can fill storage (D7).
- Finished records accumulate until `graft rm` (D8).
- The guest runs as the same user and can read or change `<store>/detached/`. The records are bookkeeping, not protection.
- `PR_SET_PDEATHSIG` and `flock` on Android storage should be confirmed by the device test.
- The supervisor’s command line is visible in `/proc/<pid>/cmdline`, so `-e` values passed to it are visible to the same user, as they already are on `proot`’s command line.

## Out of scope

- Restart policies, restarting a finished container, or keeping a container directory
- Login or `exec` into a running container (D16)
- Tracking foreground `graft run` or plain `graft tui` containers
- Changing what plain `graft tui` does
- Port publishing, health checks, and log rotation
- Managing `termux-wake-lock` or Android battery settings (D17)
- Native backend selection (`cli-backend-select`) and `graft selftest`
- Marking `cli-detach` implemented or ✅ in the backlog during spec

---

## Implementation result

*(Developer agent fills this section.)*

### Changes

-

### Verification

- [ ] How tested
- [ ] What remains manual (including device checks)

### Deviations from spec

- None / list with rationale

### Follow-ups

-

---

## Handoff summary

- `graft run -d` starts a per-container supervisor in its own session and returns a 12-character id once `proot` is spawned. `graft ps`, `logs`, `stop`, and `rm` manage it.
- Each record is `<store>/detached/<id>/` with `state.json`, a raw combined `log`, and a `flock`-held `lock`. A free lock on a running record marks it stale.
- `backend-proot` gains `exec_detached` and `SupervisorSignals`, with file-backed output, a spawn callback, and a parent-death signal. `oci-core` gains removal by id. `runtime-api` is unchanged.
- `graft tui --attach ID` tails the log and leaves the container running on quit.
- D1–D19 are open. Implementation waits until the user locks them.
