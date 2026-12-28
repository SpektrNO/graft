# Android host and device probe

## What this feature is

Graft’s supported host is not a generic Linux desktop. It is an unrooted aarch64 Android device running F-Droid or GitHub Termux. Several OS facts change on that host: the C library is bionic, DNS does not use `/etc/resolv.conf`, apps run under a seccomp filter, `/proc` is mounted `hidepid=2`, and some devices use 16 KB pages.

Before the native backend is trusted, a **device probe** records what this phone actually allows: tracing a child, reading registers, cancelling a syscall, reading tracee memory, reading the child’s `/proc`, and observing `SIGSYS`.

This lesson ties together plan Sections 1, 2, and 7, Decision 1, and Phase 2 milestone 1. Backlog ids: `ptrace-device-probe`, `ops-android-build`, `ops-device-matrix`. The probe is implemented as `graft selftest --probe`; [The device probe](ptrace-device-probe.md) shows how it is built. The Android cross build and the device matrix are not implemented. On a desktop, `cargo build --workspace` builds for that desktop’s target.

## Where it lives

| Item | Location |
| --- | --- |
| Plan | Decisions 1 and 7; Section 2 Target environment; Phase 2 milestone 1 |
| Probe code | `crates/backend-ptrace/src/probe.rs` and `crates/cli/src/selftest.rs` |
| Build | Future `aarch64-linux-android` binary, PIE, 16 KB max page size |
| Status | `graft selftest --probe` is implemented. `ops-android-build` and `ops-device-matrix` are not. |

## Concepts

### bionic, PIE, and the Android loader

The plan ships `aarch64-linux-android`, dynamically linked, PIE. Termux’s `rustc` already targets that triple. A musl static binary is a Linux userspace binary, not an Android one: the Android loader expects PIE with interpreter `/system/bin/linker64`, TLS alignment differs, and musl DNS wants `/etc/resolv.conf`.

`ptrace` request numbers come from the Linux UAPI and are the same concern under bionic. The musl failure mode the plan cites is process startup, DNS, and CA lookup.

Link with `-Wl,-z,max-page-size=16384` so the runner loads on 16 KB page devices. Page size is also a runtime value: `getconf PAGE_SIZE`.

TLS for the pull client bundles Mozilla roots or reads Termux’s `$PREFIX/etc/tls/cert.pem`. The plan does not use `rustls-platform-verifier`, and it does not look for `/etc/ssl/certs`.

### What the app is allowed to do

- No root. No `mount`, `chroot`, `pivot_root`, or `mknod` as a normal success path.
- `untrusted_app` may ptrace its own children on stock AOSP. Some OEM builds deny `PTRACE_TRACEME`. If `strace true` fails, both backends fail.
- Zygote installs a seccomp filter for every app. A blocked syscall raises `SIGSYS`. The allowlist changes by Android release. The probe records what this device traps.
- `/proc` `hidepid=2` hides other UIDs. The tracer reads its own child.
- Store and rootfs live in Termux private storage. `/sdcard` is `noexec`.
- F-Droid / GitHub Termux (`targetSdkVersion` 28) can still execute files in app-private storage. Play Store Termux is out of scope for v1.
- Guest `resolv.conf` is generated. Clear `LD_PRELOAD` and Termux hook libraries from the guest environment.
- Containers share Android’s network namespace. Graft is not a sandbox.

### What the probe records

For each test device, record Android version, kernel, page size, and whether these worked:

- `PTRACE_TRACEME`
- `GETREGSET`
- cancel one syscall with `NT_ARM_SYSTEM_CALL`
- `process_vm_readv`
- read `/proc/<child>/cwd`
- `SIGSYS` from a blocked syscall such as `set_robust_list` or `rseq`, confirming that the call’s entry stop comes first
- whether cancelling a syscall with `-1` raises `SIGSYS`
- `PTRACE_GET_SYSCALL_INFO`, if present

The minimum validation matrix is one Android 12–14 phone on a 4 KB kernel, and one 16 KB page emulator or device. Android 11 with kernel 5.4 is best-effort if `PTRACE_TRACEME` works.

If guest `execve` returns `ENOEXEC` on a 16 KB kernel while the same file runs on 4 KB, stop and treat a userspace ELF mapper as a new milestone. Do not write that mapper before the probe fails.

### Syscall ABI on aarch64

Numbers you will see in Graft’s aarch64 code, from the plan and the Linux aarch64 table:

| Syscall | aarch64 number |
| --- | --- |
| `mmap` | 222 |
| `openat` | 56 |
| `execve` | 221 |
| `getpid` | 172 |
| `clone` | 220 |

A desktop x86_64 exercise uses different numbers. Do not copy x86 numbers into the aarch64 tracer.

## Example

### Linux host checks

These do not replace the phone probe. They show the same questions on a normal machine.

```bash
uname -m
getconf PAGE_SIZE
# Tracing your own child, if strace is installed:
strace -e trace=none true && echo "ptrace of a child worked"
```

Expected on this kind of host: an architecture name, page size `4096` or `16384`, and `strace` success if ptrace of children is allowed.

Build the workspace:

```bash
# in a Graft checkout
cargo build --workspace
cargo run -p graft -- --help
```

On a desktop, that build produces a binary for the desktop’s target. It is not an Android binary.

### Needs an Android phone

In Termux:

```bash
uname -m
getconf PAGE_SIZE
echo "PREFIX=$PREFIX"
ls -l "$PREFIX/etc/tls/cert.pem" 2>/dev/null || echo "Termux CA bundle not installed"
strace -e trace=none true && echo "child ptrace worked"
getprop ro.build.version.release
uname -r
```

Record every line. `uname -m` should be `aarch64` for a supported device. `strace true` failing means both Graft backends will fail until tracing a child is allowed on that build.

Run `graft selftest --probe` on the phone and save its output. The report already includes the Android version, kernel, and page size. Saved reports from several devices make up the device matrix.

## Exercises

### 1. Why not musl static?

Give two reasons the plan ships `aarch64-linux-android` rather than a musl static Linux binary.

**Check.** Any two of: Termux rustc already targets Android; Android’s loader expects PIE and `/system/bin/linker64`; musl TLS alignment and DNS via `/etc/resolv.conf` do not match Android. ptrace request numbers are not the reason; those come from the Linux UAPI.

### 2. Page size

Why is the runner linked with a 16 KB max page size even when one test phone uses 4 KB pages?

**Check.** The same binary must load on 16 KB page devices. 4 KB kernels accept the stricter alignment. Guest ELF alignment is a separate runtime probe.

### 3. Probe before path translation

Name three probe results that would block the native backend even if the VFS code were finished.

**Check.** Any three of: `PTRACE_TRACEME` denied, `GETREGSET` failing, `NT_ARM_SYSTEM_CALL` failing, `process_vm_readv` and the peek fallback both failing, child `/proc` unreadable, `SIGSYS` repair impossible. The plan’s exact fallback rules differ per item; the point is to measure first.

### 4. hidepid

Android mounts `/proc` with `hidepid=2`. Can the Graft tracer read `/proc/<child>/cwd` for a child it started, in the expected case?

**Check.** Yes. Same-UID processes remain visible, and the tracer is the parent. Other apps’ `/proc` entries are not assumed readable.

### 5. Current status

Does the repository contain `selftest --probe` or an `aarch64-linux-android` release build?

**Check.** `graft --help` lists `graft selftest --probe`, which `ptrace-device-probe` added. There is no release cross build yet; `ops-android-build` is still a backlog item.

## Scope

The probe observes the device Graft is about to run on. These notes do not cover changing SELinux, disabling seccomp, or gaining privileges. If the probe fails, record the failure and treat that device as unsupported for the backend that needs the missing facility.
