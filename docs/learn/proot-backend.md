# proot backend

## What this feature is

Phase 1 does not invent a container runtime from scratch. After Graft has a rootfs and a `RuntimeSpec`, the **proot backend** starts the guest by executing Termux `proot`. `proot` is an existing userspace program that uses `ptrace` to translate paths, so a process can run with a different root directory without the `chroot` syscall and without root.

Graft’s job in Phase 1 is to invoke `proot` correctly: root, working directory, binds, a cleaned environment, signal forwarding, and the child’s exit status. Replacing `proot` with Graft’s own tracer is Phase 2.

On `main`, `crates/backend-proot/src/lib.rs` implements `RuntimeBackend` and returns `Err("backend-proot is a scaffold stub")`. It does not invoke `proot`. Plan Section 4.4 is the spec. Backlog id: `proot-backend`.

## Where it lives

| Item | Location |
| --- | --- |
| Crate | `backend-proot` |
| Plan | Section 4 Phase 1, especially 4.4; Phase 1 exit criteria |
| Status | Stub |
| Runs on | **Needs an Android phone** with Termux `proot` for the real backend. The ideas can be studied on a desktop if `proot` is installed, but Graft’s supported host is Termux. |

## Concepts

### What proot changes

A normal process sees the host filesystem. `chroot` would change the root, but `chroot` needs privilege Graft does not have. `proot` lets the guest run as the app user and rewrites path arguments when the guest makes syscalls such as `openat`. The guest asks for `/etc/hostname`; `proot` turns that into a path under the `-r` rootfs, unless a bind says otherwise.

Important flags the plan names:

| Flag | Role |
| --- | --- |
| `-r` | Guest root is this host directory |
| `-w` | Guest working directory |
| `-b` | Bind a host path into the guest, once per bind |
| `-0` | Present uid 0 inside the guest (fake root) |

The backend passes a cleaned environment and returns the child status. It forwards signals so Ctrl-C reaches the guest.

### What Phase 1 deliberately does not do

Phase 1 does not reimplement `proot`’s seccomp handling. Android apps run under a seccomp filter. A blocked syscall raises `SIGSYS` (“Bad system call”) instead of running. `proot` already turns many of those traps into `ENOSYS` so libc can fall back. If `apk` dies with `Bad system call`, the plan says the bug is the invocation or the Termux `proot` build, and Phase 1 stops until that is understood.

The native backend will have to do that repair itself. That is [syscall cancel and SIGSYS](syscall-cancel-and-sigsys.md).

### ptrace must be allowed

`proot` traces its child. On stock AOSP, an app may `ptrace` its own children. Some OEM builds deny `PTRACE_TRACEME`. If `strace true` fails on the device, both backends fail. Probe that at startup and say so.

Graft is not a sandbox. The guest shares Android’s network namespace. Binds can expose host paths on purpose. A determined guest can still interfere with its own process. Do not describe `proot` mode as isolation.

### Supported Termux host

v1 targets F-Droid or GitHub Termux (`targetSdkVersion` 28), which can still execute files in app-private storage. Play Store Termux is out of scope until that host decision is reopened. The plan records why: newer `targetSdk` values block `execve` of app-data files. That is a platform rule, not something Phase 1 works around.

### Exit criteria

Phase 1 is done when, on an unrooted device, Graft can pull `alpine:latest` for `linux/arm64`, run `sh`, `apk add`, resolve a name, complete a TLS fetch, and read back a file from a `-v` bind.

## Example

### Host observation, if `proot` is installed

This is optional on a desktop. It shows the flags, not Graft.

```bash
command -v proot && proot --help | head
```

If `proot` is missing on the desktop, skip to the exercises. Installing distro packages is optional and not required to learn the invocation.

A rootfs directory is enough to see `-r`:

```bash
mkdir -p /tmp/graft-proot-root/bin /tmp/graft-proot-root/etc
# Only if proot and a static or compatible busybox/sh exist on this host:
# proot -r /tmp/graft-proot-root -w / /bin/sh
```

On a normal glibc desktop, `/bin/sh` from the host is not an Alpine guest. The command above is a sketch of the flag shape. The real Phase 1 command uses the unpacked `linux/arm64` rootfs on the phone.

### What the stub does today

From a Graft checkout on a Linux host:

```bash
cargo test -p backend-proot
# The library has no behavior tests yet. The CLI still refuses to run:
cargo run -p graft -- run
echo $?
```

`ProotBackend::exec` ignores the spec and returns the stub error. The CLI does not call it yet; `graft run` exits 1 because the CLI itself is a stub.

### Needs an Android phone

On Termux, after `pkg install proot` (package names can vary; use the Termux `proot` package the device provides):

```bash
strace -e trace=none true
proot --version
```

`strace true` succeeding means this device allows tracing a child. That check is a prerequisite, not a Graft feature.

A manual preview of the Phase 1 invocation, once a rootfs exists, looks like:

```text
proot -0 -r "$ROOTFS" -w / \
  -b /dev/null -b /dev/zero -b /dev/urandom \
  -b /proc \
  /bin/sh
```

Graft will build that argument list from `RuntimeSpec`. Until `proot-backend` is implemented, run this only as a manual experiment on your own rootfs, and only on the supported Termux host.

If the device needs it, the plan allows `PROOT_NO_SECCOMP=1` rather than writing a second tracer during Phase 1.

## Exercises

### 1. Who translates the path in Phase 1?

The guest opens `/etc/resolv.conf`. Which program rewrites that path while Graft is still in Phase 1?

**Check.** Termux `proot`, started by `backend-proot`. Graft prepared the rootfs and the flags. Phase 1 does not yet rewrite the syscall itself.

### 2. Flag to spec

Map these `RuntimeSpec` fields to `proot` flags: `rootfs`, `cwd`, `binds`, `fake_root`.

**Check.** `rootfs` → `-r`. `cwd` → `-w`. Each bind → one `-b`. `fake_root` → `-0`.

### 3. Stub behavior

Read `crates/backend-proot/src/lib.rs` on `main`. What happens if a future CLI calls `ProotBackend.exec` before the feature is implemented?

**Check.** It returns `Err` with the message `backend-proot is a scaffold stub`. It does not spawn `proot`.

### 4. Bad system call

Phase 1 runs `apk` and the process dies with `Bad system call`. According to the plan, what should you investigate first?

**Check.** The `proot` invocation or the Termux `proot` build, including whether this device needs `PROOT_NO_SECCOMP=1`. Phase 1 does not start by writing a new seccomp bridge.

### 5. Phone check

**Needs an Android phone.** Run `strace true` in Termux. Record whether it works. If it fails, record that both Graft backends are expected to fail on this device until tracing a child is allowed.

**Check.** Success: `strace` runs `true` and exits 0. Failure: a permission error from ptrace. Either result is a valid observation; write down the Android version and the result. Do not change device security settings as part of this exercise.

## What comes next

When Phase 1 exit passes on a device, Phase 2 starts. The native tracer has to do the path rewrite, the fake root, and the `SIGSYS` repair that `proot` currently provides. The next lesson is [aarch64 ptrace tracer](aarch64-ptrace-tracer.md).
