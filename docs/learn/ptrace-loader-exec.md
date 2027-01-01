# Shebang, guest loader, and /proc/self/exe

## What this feature is

A Linux `execve` replaces the current program. If the file is a script that starts with `#!`, the kernel runs the interpreter named on that line. If the file is a **dynamic** ELF, the kernel runs the loader named in `PT_INTERP` and lets that loader map the program. Inside a Graft guest those paths are guest paths. The native backend therefore classifies the file, starts the guest loader from the rootfs, keeps the original `argv[0]` with `--argv0`, and answers `readlinkat` of `/proc/self/exe` with the guest program path. Ordinary `readlinkat` paths are rewritten by [Dirfds, guest cwd, and hard links](ptrace-vfs.md); the exe-name answers stay.

The ignored `device_loader_exec` test calls `PtraceBackend::exec` directly. A phone can also start a foreground guest with `graft --backend native run`; see [CLI backend selection](cli-backend-select.md).

[execve and dynamic loaders](execve-and-dynamic-loaders.md) is the concept note. [Static path slice](ptrace-path-slice.md), [Android SIGSYS repair](ptrace-sigsys.md), [Scratch memory](scratch-memory.md), and [fd and cwd tracking](fd-and-cwd-tracking.md) are the earlier slices this feature extends.

## Where it lives

| Item | Location |
| --- | --- |
| ELF and shebang inspect | `crates/backend-ptrace/src/elf.rs` |
| Classification and argv rewrite | `crates/backend-ptrace/src/exec.rs` |
| Tracer | `crates/backend-ptrace/src/tracer.rs`: guest `execve`, `readlinkat` of the exe names, scratch grow |
| Syscall numbers | `crates/backend-ptrace/src/syscalls.rs`: `execve` 221, `execveat` 281, `readlinkat` 78 |
| Userspace start | `crates/backend-ptrace/src/sys/load.rs`: still refuses a file that has `PT_INTERP` |
| Fixtures | `crates/backend-ptrace/fixtures/`: dynamic musl guest and `ld-musl-aarch64.so.1` |
| Decisions | [docs/decisions/012-ptrace-loader-exec.md](../decisions/012-ptrace-loader-exec.md) |
| Tests | `backend-ptrace` unit tests, `crates/cli/tests/device_loader_exec.rs` |
| Runs on | Inspect, shebang, argv rewrite, and scripted `execve` / `readlinkat` on any host. Real `exec` on aarch64 Linux or Android. |

## Concepts

### Why the kernel opens PT_INTERP on the host

`execve` of a dynamic binary does not jump to the program’s entry. The kernel reads `PT_INTERP`, opens that path, and starts the loader. The open uses the **host** mount namespace. In a guest, `/lib/ld-musl-aarch64.so.1` lives under the rootfs. An unre written exec looks for that path on the phone itself and fails, or worse, finds a host file of the same name.

Graft therefore execs the translated host path of the **guest** loader. The loader’s later `openat` calls are guest paths, and the path slice already rewrites those.

### Static ELF, PT_INTERP, and shebang

| File | What Graft does |
| --- | --- |
| Static aarch64 ELF, no `PT_INTERP` | Exec the translated host path. Remember the guest path. |
| Dynamic aarch64 ELF | Resolve `PT_INTERP` in guest space. Exec that loader with the `--argv0` vector. |
| Bytes starting with `#!` | Parse the interpreter, resolve it in guest space, and repeat. Cap 4. Overflow is `ELOOP`. |
| Anything else | `ENOEXEC`, or `ENOENT` / `EACCES` when the file is missing or not executable. |

`elf.rs` stays host-testable and does not call ptrace.

### Why --argv0 exists

BusyBox is one binary with many names. It looks at `argv[0]` to decide whether it is `sh`, `ls`, or `wget`. If the tracer execs the loader as `ld.so /bin/busybox`, a careless rewrite would make `argv[0]` the loader path or the host path. musl and glibc both accept `--argv0`. Graft writes:

```text
[guest_interpreter_path, "--argv0", original_argv0, guest_path_of_program, args...]
```

The `execve` pathname is a **host** path, because the kernel opens that file before the new image runs. The program path in argv is a **guest** path, because the loader opens it with `openat`.

### Why /proc/self/exe names the loader

After the rewrite, the process image the kernel started is the loader. `readlink("/proc/self/exe")` would return the loader path. Many programs, including musl and some language runtimes, use that link to find their own file. Graft remembers the guest path of the ELF that ran, after shebang resolution, and answers `readlinkat` of `/proc/self/exe`, `/proc/<pid>/exe`, `/proc/thread-self/exe`, and `/proc/<pid>/task/<tid>/exe`. aarch64 has `readlinkat`, not `readlink`.

`AT_EXECFN` in the auxiliary vector can also name the program. This slice leaves it alone until a named guest test fails.

### Shebang in guest space

`#!/bin/sh` must resolve `/bin/sh` inside the rootfs. Alpine’s `/bin/sh` is often a symlink to `/bin/busybox`. The resolver follows that symlink with the same policy as any other guest path. A relative interpreter is resolved against the tracked guest cwd. The host’s `/bin/sh` is not used.

### 16 KB ENOEXEC and Android EACCES

A 16 KB kernel can reject a guest ELF whose `PT_LOAD` alignment is 4 KB. That result is a probe, not a mapper, in this slice. If loader `execve` returns `ENOEXEC`, Graft reports it and stops.

The recorded phone returned `EACCES` for `execve` of a mode `755` file under Termux app storage. The initial start reuses the userspace mapper when the file the child was told to exec has no `PT_INTERP`. For a dynamic guest that file is the musl loader. The mapper must apply the loader’s `GLOB_DAT` and `JUMP_SLOT` relocations as well as `RELATIVE`; otherwise the start fails and the original `EACCES` is what the parent sees. The mapper maps those segments from the file and builds a kernel-like stack, including `AT_UID` through `AT_EGID`. A dynamic start also maps the guest and enters the loader as the interpreter, with `AT_PHDR` naming the guest and `AT_BASE` naming the loader. musl then uses that mapping instead of reserving a file range past the end of the guest, which raises `SIGBUS` if those pages are touched. Unlike `execve`, that start does not replace the address space. The musl loader replaces the thread pointer before the guest runs. The phone then faulted inside the leftover `linker64` after the guest RELRO `mprotect`, before the guest ran. The mapper therefore resets caught signals and unmaps `linker64` before the jump. Bionic stays mapped until that jump, because the graft child is still using it. The static guest never replaces the thread pointer. A later guest `execve` that returns `EACCES` uses that same mapping: a static image is mapped as the program, and a rewritten dynamic image maps the loader and the guest the way the first start does. The tracer starts that mapping when the register return or the syscall-exit value is `EACCES`. If the prepared image cannot be read or is not a static aarch64 ELF, Graft reports the error. It does not hand the original `EACCES` back to the guest.

## Examples you can run on a Linux host

### See PT_INTERP and a shebang

```bash
printf '#!/bin/sh\necho shebang-ok\n' > /tmp/graft-shebang
chmod +x /tmp/graft-shebang
head -n 1 /tmp/graft-shebang
readelf -l /bin/sh | grep -A2 INTERP || echo 'no PT_INTERP on this host sh'
```

Expected: the script’s first line is `#!/bin/sh`. A dynamic host `sh` prints an interpreter path. A static `sh` prints `no PT_INTERP`.

### Inspect the vendored guest

```bash
readelf -l crates/backend-ptrace/fixtures/loader_exec_guest | grep -A2 INTERP
readelf -l crates/backend-ptrace/fixtures/ld-musl-aarch64.so.1 | grep INTERP || echo 'loader has no PT_INTERP'
```

Expected: the guest requests `/lib/ld-musl-aarch64.so.1`. The loader itself has no `PT_INTERP`.

### Rebuild the musl loader

The checked-in loader was built from musl 1.2.5 with `max-page-size=16384`. musl is MIT; see `crates/backend-ptrace/fixtures/MUSL-COPYRIGHT`.

```bash
# Needs gcc-aarch64-linux-gnu
curl -fsSL -o /tmp/musl.tar.gz https://musl.libc.org/releases/musl-1.2.5.tar.gz
tar -C /tmp -xf /tmp/musl.tar.gz
cd /tmp/musl-1.2.5
./configure --target=aarch64 CC=aarch64-linux-gnu-gcc --prefix=/tmp/musl-aarch64
make -j"$(nproc)" LDFLAGS="-Wl,-z,max-page-size=16384"
# libc.so is the musl loader
```

Rebuild the guest with the command in `loader_exec_guest.c`.

### Host tests of the rewrite

```bash
cargo test -p backend-ptrace --lib
```

Expected: inspect, shebang, `--argv0`, scripted dynamic and static `execve`, `execveat` `-ENOSYS`, `/proc/self/exe`, and later `execve` `EACCES` intercept tests pass. Real `exec` of the musl guest needs an aarch64 host.

### A small Rust sketch of --argv0

Save this as `/tmp/argv0.rs`:

```rust
fn rewrite(interp: &str, argv0: &str, program: &str, rest: &[&str]) -> Vec<String> {
    let mut out = vec![
        interp.to_string(),
        "--argv0".into(),
        argv0.to_string(),
        program.to_string(),
    ];
    out.extend(rest.iter().map(|s| s.to_string()));
    out
}

fn main() {
    println!("{:?}", rewrite("/lib/ld-musl-aarch64.so.1", "sh", "/bin/busybox", &["-c", "echo"]));
}
```

```bash
rustc --edition 2021 /tmp/argv0.rs -o /tmp/argv0 && /tmp/argv0
```

Expected: the printed vector starts with the loader path, then `--argv0`, then `sh`, then `/bin/busybox`.

## Exercises

### 1. Host versus guest loader path

The guest rootfs is `/data/root`. `PT_INTERP` is `/lib/ld-musl-aarch64.so.1`. Which path does the kernel open if the tracer does not rewrite `execve`, and which host path should the rewrite exec?

**Check.** Unrewritten, the kernel opens the host path `/lib/ld-musl-aarch64.so.1`. The rewrite execs `/data/root/lib/ld-musl-aarch64.so.1`.

### 2. Why the program path in argv is a guest path

The rewritten `execve` pathname is the host path of the loader. Why is the program path in argv still `/bin/guest` rather than `/data/root/bin/guest`?

**Check.** After the loader starts, it opens the program with `openat`. That is a guest path, and the path slice rewrites it. A host path in argv would miss the rootfs or escape it.

### 3. BusyBox argv0

The guest execs `/bin/busybox` with `argv[0] = "sh"`. What four leading argv strings does Graft pass to the loader?

**Check.** `/lib/ld-musl-aarch64.so.1`, `--argv0`, `sh`, `/bin/busybox`.

### 4. Shebang to busybox

A guest file starts with `#!/bin/sh`. `/bin/sh` is a symlink to `/bin/busybox`, and busybox is dynamic. What does the tracer do, and which host file must it refuse to exec?

**Check.** Resolve `/bin/sh` in guest space, follow the symlink to guest busybox, then apply the loader rewrite. Do not exec the host `/bin/sh`.

### 5. /proc/self/exe after the rewrite

A dynamic guest asks `readlinkat` of `/proc/self/exe`. The kernel started the loader. What should Graft return, and why?

**Check.** The guest path of the program ELF. The kernel link names the loader, which is not the path the guest expects for itself.

### 6. AT_EXECFN

Why does this slice leave `AT_EXECFN` unchanged?

**Check.** Patch it only if a named guest test shows the auxv string is what the runtime uses.

### 7. Device run

**Needs an Android phone.** The guest and loader are already in the repository.

```bash
cargo test -p graft --test device_loader_exec -- --ignored --nocapture
```

The test installs the dynamic musl guest and loader, binds host `/proc`, starts the guest, starts a shebang that names that guest, then repeats the path-slice containment check for `/system/bin/sh`.

The guest prints `argv0=` and `exe=`. `argv0` must be the original guest name, not `/lib/ld-musl-aarch64.so.1`. `exe` must be `/bin/guest`. Those two checks show that `--argv0` and the remembered `/proc/self/exe` path both worked. If loader `execve` returns `ENOEXEC`, the test fails and prints the page size; this slice does not add a mapper.

**Check.** The test reports `1 passed`. Save the output.

### 8. Later exec after the shell starts

The first start maps the guest when the child's `execve` returns `EACCES`. A later command such as Alpine `id` is a second `execve` from the running shell. That call is rewritten to the same musl loader. Why must the tracer start the later mapper from the syscall-exit value as well as from `x0`, and what should happen if the prepared loader file cannot be read?

**Check.** If the tracer looks only at `x0` and that register is not `-EACCES`, the mapper never runs and ash prints `Permission denied`. The syscall-exit value is the other record of the failed call. An unreadable prepared image is a Graft error, not a guest `EACCES`. The phone rerun is:

```bash
./target/debug/graft --backend native run alpine:latest /bin/sh -c 'id -u; cat /etc/os-release'
```

That command should print `0` and an os-release line.

## Scope

The host examples inspect binaries and run tests in this repository. They do not change how the host kernel loads programs outside Graft. The native backend is a compatibility shim.
