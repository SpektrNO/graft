# 013 — dirfd resolver, guest cwd, and hard-link emulation

## Context

The loader-exec slice runs a static or dynamic aarch64 guest, but a relative `openat` whose dirfd is not `AT_FDCWD` still returns `-ENOSYS`. `getcwd` and `fchdir` pass through, so a guest can see a host cwd. Ordinary `readlinkat` is not rewritten except for the `/proc/.../exe` names. Hard-link creation still reaches the kernel, and Android refuses `link` for an untrusted app. Phase 2 milestone 5 is the dirfd and procfs resolver, `chdir` / `getcwd`, and `dup3` / `close_range`. The backlog also puts hard-link emulation on this row. Plan Open decision 4 left the on-disk form to this spec.

## Decision

The user accepted D1 A, D2 A, D3 A, D4 A, D5 A, D6 A, D7 A, D8 A, D9 A, D10 A, D11 A, and D12 A on 2026-12-31.

- **Path syscalls (D1 A).** Translate `openat`, `newfstatat`, `statx`, `fstat`, `faccessat`, `readlinkat`, `mkdirat`, `unlinkat`, `renameat`, `renameat2`, `symlinkat`, `linkat`, `fchmodat`, `utimensat`, `truncate`, `getcwd`, `chdir`, `fchdir`, and `getdents64`. Leave `fchownat`, `fchown`, `mknodat`, `statfs`, and `fstatfs` for `ptrace-fake-root` unless a named test fails. Leave `faccessat2` and `fchmodat2` on the ADR 011 `SIGSYS` path.
- **Hard links (D2 A).** Try real `linkat`. On success, keep the kernel result. On `EACCES` or `EPERM`, emulate with backing files: one shared content file named `.graft-hl.<n>`, guest names as symlinks to that file, and `stat` / `getdents64` patched so the guest sees a regular file. Resolution follows any guest name to the shared content. Guest `readlink` of an emulated name is answered as if the name were not a symlink.
- **Procfs fallback (D3 A).** Read `/proc/<tid>/fd/<n>` first. If that read fails, use the virtual table. If neither names a directory, return `ENOENT` for that relative open and record the miss.
- **Fd calls (D4 A).** Let allowed `dup`, `dup3`, `fcntl`, `close`, and `close_range` run. The next dirfd lookup re-reads procfs. The side table stores `O_CLOEXEC` and directory-ness. A trapped `close_range` keeps the ADR 011 `-ENOSYS` repair.
- **Reverse-map miss (D5 A).** A relative open, or `fchdir`, against an fd whose host path does not reverse-map returns `ENOENT`. Do not show the host path to the guest.
- **`readlinkat` (D6 A).** Rewrite ordinary `readlinkat` paths. Detranslate a result that is a host path under the rootfs or a bind, including `/proc/self/cwd`, `/proc/self/fd/<n>`, and a D2 backing target. Leave a relative symlink target unchanged. Keep the loader-exec exe-name answers.
- **Virtual table (D7 A).** Store guest cwd, guest `/proc/self/exe`, `O_CLOEXEC`, and directory-ness. On successful `execve`, drop `CLOEXEC` entries.
- **Empty path (D8 A).** An empty path without `AT_EMPTY_PATH` stays `ENOENT`. An empty path with `AT_EMPTY_PATH` operates on the dirfd. The same rule applies to `fstatat` with `AT_EMPTY_PATH`.
- **Emulated `stat` (D9 A).** Report the backing file’s `st_ino` and `st_dev`, the shared type, and `st_nlink` equal to the number of guest names.
- **`getdents64` (D10 A).** Hide backing names. Report each guest name as the shared file’s type.
- **Device fixture (D11 A).** Check in a freestanding static aarch64 guest. No network.
- **Device depth (D12 A).** Dirfd relative open, `getcwd` after `chdir`, `dup3` then relative open, `close_range`, hard link plus unlink of one name, and static containment.
- **Unchanged.** Path-slice rewrite, `SIGSYS` repair, loader exec, `openat2` `-ENOSYS`, `execveat` `-ENOSYS`, one TID, and `runtime-api` stay as they were. `--backend native` stays rejected. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2.

## Alternatives considered

- Translating only the backlog title and the hard-link exit list. Rejected: an untranslated `mkdirat` can still name a host path.
- Always emulating hard links, or copying on refusal. Rejected: real `linkat` should stand when the filesystem allows it, and a copy does not share later writes.
- Failing `exec` when child procfs cannot be read. Rejected: Decision 4 falls back to the virtual table.
- Intercepting every `dup` / `close` to maintain a full virtual fd table. Rejected: procfs already tracks those calls when the read works.
- Passing through a reverse-map miss. Rejected: that can leak a host path.
- Leaving ordinary `readlinkat` untranslated. Rejected: a D2 backing symlink can contain a host path.

## Consequences

- A guest under `PtraceBackend::exec` can open relative to a directory fd, read a guest cwd, and create a hard link that shares content.
- `oci-core` gains reverse-map and resolve-from-directory. It stays free of ptrace.
- `--backend native` remains unavailable from the CLI.
- The phone run of `device_vfs` is manual.
- Emulated hard links use hidden `.graft-hl.` backing files. `getdents64` hides those names.
- Graft remains a compatibility shim.
