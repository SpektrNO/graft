# 004 — proot invocation, separate environments, and signal forwarding

## Context

`proot-backend` runs the `RuntimeSpec` produced by `oci-runtime-spec` with Termux `proot`. Plan 4.4 named the flags `-0`, `-r`, `-w`, and `-b`, a cleaned environment, signal forwarding, and the child status. It left open how `proot`’s own variables stay apart from the guest’s, how hard links work on Android, and where forwarded signals go. ADR 003 requires that the guest sees exactly `RuntimeSpec.env`.

The behavior of `proot` was checked against the Termux `proot` fork. `proot` hands its own environment to the guest and sets `PWD`, and its event loop ignores `SIGINT`, `SIGTERM`, and `SIGHUP`.

## Decision

- **API.** `ProotBackend::exec` implements the unchanged `RuntimeBackend` trait. `ProotBackend::default()` reads `PREFIX`, `PATH`, `TMPDIR`, and `GRAFT_PROOT_NO_SECCOMP` on each call. Tests pass a `ProotHost` with `ProotBackend::with_host`. This slice did not wire the `graft` CLI. `cli-run` later did; see [ADR 005](005-cli-run.md).
- **Invocation.** `proot --kill-on-exit --link2symlink [-0] -r <rootfs> -w <cwd> (-b <host>:<guest>)* <env> -i -- (KEY=VALUE)* <argv...>`. `-0` is present only when `fake_root` is true. `--kill-on-exit` makes `exec` return when the main guest command ends and report that command’s status. `--link2symlink` lets the guest create hard links on Android. `meta_db` is ignored because `proot` has no sidecar support.
- **Validation.** Empty argv, NUL bytes, an `argv[0]` containing `=` or equal to `-`, relative or missing host paths, a relative cwd, invalid env keys, and bind paths that contain `:` are errors. A bind guest may not normalize to `/` or end in `!`. Paths are passed through unchanged.
- **Finding `proot`.** `$PREFIX/bin/proot`, then the first executable `proot` on `PATH`. `ProotHost.proot_override` exists for tests.
- **`proot` environment.** `proot` starts with an empty environment plus `PROOT_TMP_DIR`, chosen from `$TMPDIR`, `$PREFIX/tmp`, and `/tmp`. `PROOT_NO_SECCOMP=1` is added only when `GRAFT_PROOT_NO_SECCOMP=1`. `PROOT_LOADER` and `PROOT_L2S_DIR` are not set. When `termux-exec` starts programs through Android’s system linker, it adds `TERMUX_EXEC__PROC_SELF_EXE` to `proot`’s environment during `execve`. Graft leaves that alone, and the guest’s `env -i` removes it.
- **Guest environment.** The guest’s own `/usr/bin/env`, or else `/bin/env`, runs with `-i --` and the `KEY=VALUE` pairs before the guest argv. The candidate is resolved in guest space, following symlinks inside the rootfs and binds. Lookup canonicalizes bind hosts and resolves bind guest paths as `proot` does, and it maps `--link2symlink` host targets back into the guest so a container can run again after its `env` binary was hard-linked. An image with neither binary fails before `proot` starts.
- **Signals.** `SIGHUP`, `SIGINT`, `SIGQUIT`, `SIGUSR1`, `SIGUSR2`, and `SIGTERM` are forwarded to the direct child of `proot`, found through `/proc/<pid>/stat`. Children that still run `proot`’s executable are skipped, so signals wait out `proot`’s startup probes until the guest has been executed. If a guest’s main thread has exited, its executable is read from a live thread under `/proc/<pid>/task`. Signals with `si_code == SI_KERNEL`, such as terminal Ctrl-C, are not forwarded because the guest is in the same process group and already received them. Previously ignored signals stay ignored. Other previous dispositions are restored when `exec` returns.
- **Signal mechanism.** A handler sets a bit in an `AtomicU32`. The wait loop polls `Child::try_wait` every 10 ms and forwards pending bits. A process-wide mutex serializes `exec`.
- **Unsafe code.** Every `unsafe` block in the `backend-proot` library lives in the private `crates/backend-proot/src/sys.rs` and uses the existing `libc` dependency. The signal integration tests in `tests/signals.rs` also call `libc` directly. This is an exception to the plan’s note that `backend-ptrace/src/sys/` is the only unsafe module. That note still governs ptrace. `oci-core` already uses `libc` for `mkfifo` and `getuid`.
- **Exit status.** `proot`’s exit code is returned as is. If the `proot` process itself dies from a signal, the status is `128 + signal`. Termux `proot` 5.1.107.104 and later already report a guest signal death that way. Older builds, including the one packaged by Play Store Termux, instead return the status of the last guest process that exited normally, or 255 if none did. On 5.1.107.98, `sh -c '/bin/true; kill -TERM $$'` returns 0. Graft returns that code unchanged.
- **Tests.** Host tests run `exec` against a fake `proot`, and signal tests run in a re-executed child process. The fake `proot` that checks the environment is the test binary itself, which records the `envp` it received. A shell script would need a helper such as `cat`, and without `LD_PRELOAD` that helper cannot start when `termux-exec`’s system-linker mode is required. For the same reason, the signal tests start their fake guest through the system linker in that mode. `crates/cli/tests/device_proot.rs` is an ignored test that runs Alpine on a phone.

## Alternatives considered

- Passing the guest environment to `proot` directly. Rejected: the guest would see `PROOT_TMP_DIR` and `PWD`, and guest `LD_*` values would affect `proot`.
- Falling back to `proot`’s environment when the image has no `env`. Rejected for the same reason.
- Sending signals to `proot`. Rejected: `proot` ignores most of them, `SIGQUIT` makes it kill every guest process, and `SIGUSR1`/`SIGUSR2` print debug output.
- Identifying the guest by `TracerPid`. Rejected: the fake-`proot` host tests would then need `ptrace`. Comparing `/proc/<pid>/exe` also skips the startup probes.
- `signal-hook` or `ctrlc`. Rejected: they add crates, `signal-hook` does not cleanly restore a previous disposition, and `ctrlc` covers only interrupt signals.
- A blocking `waitpid` interrupted by the handler. Rejected: the handler may run on another thread, where the wait would not be interrupted.
- Setting `PROOT_L2S_DIR`. Rejected: `--link2symlink` works without it, and Graft writes nothing into the rootfs before starting.
- Disabling `proot`’s seccomp acceleration by default. Rejected: the plan treats it as a device-specific need, and proot-distro makes it opt-in.
- A startup `ptrace` probe. Rejected: `proot` reports its own error and exits 1.

## Consequences

Scratch and distroless images without `/usr/bin/env` or `/bin/env` cannot run with this backend. Only one `exec` runs at a time in a process, and exit detection can lag by up to one 10 ms polling interval.

Without `PROOT_L2S_DIR`, hard-link backing files sit next to the linked file. Removing a directory that holds the backing file can leave another name of that link dangling.

`--link2symlink` also affects bound host directories. A hard link created inside a bind rewrites the host file into a symlink and adds `.l2s.*` files beside it. A hard link from the rootfs into a bind succeeds even across filesystems and leaves a host entry that points into the container copy, which dangles once that container is removed. Preventing either effect would require changing `proot`.

Signal forwarding has limits. A `kill` aimed at Graft’s whole process group reaches the guest twice. Ctrl-\ still sends `SIGQUIT` to `proot`, which kills every guest process and exits 255. Identical signals within one polling interval are forwarded once. If `/proc` cannot be read, no signal is forwarded.

If Graft is killed by `SIGKILL` or by a fatal signal it does not forward, `proot` and the guest keep running. Killing `proot` itself does end the guest through `PTRACE_O_EXITKILL`. Tying `proot`’s lifetime to Graft would need `pre_exec`, which `exec` and `exec_captured` do not use. Detached execution, `exec_detached`, does use it to set a parent-death signal; see [ADR 008](008-cli-detach.md).

`graft run` calls `ProotBackend::default().exec(&spec)` and exits with the returned status ([ADR 005](005-cli-run.md)). Graft remains a compatibility shim. `proot` translates paths and does not isolate the guest.
