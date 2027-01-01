# 018 — Sidecar file type, vfork resume, and a later native exec

## Context

`graft --backend native run` can start Alpine. A later guest `execve` is rewritten to the rootfs musl loader. The recorded phone returns `EACCES` for that kernel `execve`, and the tracer maps the image in the stopped tracee ([ADR 012](012-ptrace-loader-exec.md), [ADR 015](015-ptrace-threads.md)). The phone command `graft --backend native run alpine:latest /bin/sh -c 'id -u; cat /etc/os-release'` still failed after that mapper existed. Three separate facts stopped the shell: fake-root `stat` dropped the file type, `PTRACE_EVENT_VFORK_DONE` was delivered as `SIGTRAP`, and a vfork child still shared the parent when the later mapper ran.

## Decision

- **Sidecar mode.** Extract records tar permission bits without a file type. When the sidecar mode has no `S_IFMT` bits, keep the kernel file type and apply only the sidecar permission bits. A sidecar mode that already includes a file type still replaces `st_mode`.
- **`VFORK_DONE`.** Resume `PTRACE_EVENT_VFORK_DONE` with signal 0. That stop is `SIGTRAP` on the vfork parent.
- **Vfork detach.** When a vfork child reaches the later mapper, exec `/system/bin/linker64` first. That kernel exec gives the child a private address space and releases the parent. Then map the guest. A child start does not become the session leader.
- **Diagnostics.** Print the useful `graft-ptrace:` lines only when `--debug` is set. The default native run stays quiet.
- **Unchanged.** Path rewrite, the later `EACCES` mapper, fake-root ownership, and `runtime-api` stay as they were. `--backend native` stays a foreground run.

## Alternatives considered

- Writing the sidecar mode over all of `st_mode`. Rejected: permission bits alone become mode `0o777`, and ash rejects `/usr/bin/id` as a non-regular file before `execve`.
- Delivering the `VFORK_DONE` `SIGTRAP`. Rejected: the shell dies after the child finishes.
- Mapping the guest into the shared vfork address space. Rejected: `MAP_FIXED` replaces the parent shell, and making the child the session leader ends the run when that child exits.
- Leaving the investigation logs always on. Rejected: the phone proof is done, and a normal run should not print every tracer stop.

## Consequences

- The phone command can print `0` and an os-release line, and the shell continues after `id`.
- A later vfork start briefly runs the host linker, then replaces that image with the guest mapper.
- `--debug` is the switch for native-tracer diagnostics.
- Graft remains a compatibility shim.
