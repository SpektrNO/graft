# Scratch memory

## What this feature is

When the guest calls `openat("/etc/hostname", ...)`, the path string lives in the guest’s memory. The kernel will read that string when the syscall runs. Graft’s tracer wants the kernel to open a **host** path under the rootfs instead. The rewritten string has to live somewhere the kernel can read, inside the tracee.

That temporary buffer is **scratch memory**. The plan’s choice: inject one anonymous mapping per address space, and give each live thread a private slot inside it. The rewritten path is written into that slot, and the syscall’s path argument is pointed at the slot. The guest’s original string stays untouched.

`crates/backend-ptrace/src/scratch.rs` holds the 8 KiB slot layout. `src/tracer.rs` injects the mapping after exec. `src/mem.rs` reads and writes tracee memory. See [Static path slice](ptrace-path-slice.md). Plan Decision 2 is the spec.

## Where it lives

| Item | Location |
| --- | --- |
| Crate | `backend-ptrace`, modules `scratch` and `mem` |
| Plan | Decision 2, Scratch memory; Phase 2 milestone 2 |
| Status | `scratch` sizes 8 KiB slots. The tracer injects one mapping per address space, gives each live TID a private slot, and grows the mapping when a rewritten `execve` does not fit or a new TID needs another slot. |
| Device | Remote `mmap` injection ran on aarch64 Linux under qemu. The phone run is the ignored `device_path_slice` test. |

## Concepts

### The kernel copies the path at syscall time

A path argument is a pointer. Between syscall entry and the kernel’s copy, that pointer must stay valid. The tracer therefore cannot point the syscall at a buffer in the tracer’s own address space. The bytes must be in the tracee.

`process_vm_writev` (or `PTRACE_POKEDATA`) writes those bytes. See the memory notes in [aarch64 ptrace tracer](aarch64-ptrace-tracer.md).

### Why not below the stack pointer

`proot`’s `alloc_mem` lowers the tracee’s stack pointer, writes the host path, then restores the stack pointer and leaves the string below `sp`. That works for `proot` in the cases it handles. Graft’s plan rejects it as the default for two reasons:

- aarch64 has no red zone. Memory below `sp` is fair game for a signal frame or a compiler spill. A signal that arrives while the syscall is in flight can overwrite the rewritten path.
- Graft needs the string to stay valid until the kernel has copied it, including when other threads keep running while one thread is stopped at a syscall.

The stack pointer must also stay 16-byte aligned on aarch64. A misaligned `sp` has already broken loaders.

### The mapping and the slots

At the first syscall stop of a new address space (`mm`), the tracer arranges a remote `mmap` in the tracee:

- length `slot_count * slot_size`
- `PROT_READ | PROT_WRITE`
- `MAP_PRIVATE | MAP_ANONYMOUS`
- fd `-1`, offset 0

On aarch64, `mmap` is syscall 222. The tracer can save registers, set up that call, and run it, then replay the original syscall. The returned address is stored on the address-space group.

Slot rules:

- Slot size 8 KiB holds two `PATH_MAX` strings plus a small argv rewrite. If `execve` argv does not fit, grow by remapping.
- Slot index is a dense id of the TID inside this address space, not the raw TID number.
- A TID’s slot stays reserved from syscall entry until that TID’s syscall-exit stop. Other threads use other slots.
- The scratch page is never the guest stack.

### Address spaces change

- `execve` replaces the address space. Drop the mapping on `PTRACE_EVENT_EXEC` and allocate again at the next stop. A failed `execve` keeps the old mapping.
- `fork` or `clone` without `CLONE_VM` creates a new address space and needs a new mapping.
- `clone` with `CLONE_VM` shares the mapping and the slot table. Threads of one process share slots by dense id.

### Fallback

If remote `mmap` injection is unreliable on a device where `proot` still runs, the plan’s fallback is stack scratch that **keeps `sp` lowered until syscall exit**, then restores it. That serializes poorly with signals and is not the default. The evidence that would force the fallback is specific: remote injection fails on a device where `proot` runs.

## Example you can run on a Linux host

Anonymous memory and 16-byte alignment, in Rust:

```bash
cat > /tmp/graft-scratch.rs << 'EOF'
fn main() {
    // A slot is just bytes the writer owns. Here the "tracee" is this process.
    let mut slot = vec![0u8; 8192];
    let host_path = b"/tmp/graft-rootfs/etc/hostname\0";
    slot[..host_path.len()].copy_from_slice(host_path);

    let sp = &slot as *const _ as usize; // not a real stack pointer; just an address
    println!("slot bytes start with: {}", std::str::from_utf8(&slot[..host_path.len() - 1]).unwrap());
    println!("slot length: {}", slot.len());
    println!("example address low bits (alignment demo): {}", sp & 0xf);

    // aarch64 sp must be 16-byte aligned. Show the mask a tracer would check.
    let pretend_sp: u64 = 0x0000_ffff_ffff_0010;
    println!("pretend sp aligned: {}", pretend_sp % 16 == 0);
    let bad_sp: u64 = pretend_sp + 8;
    println!("bad sp aligned: {}", bad_sp % 16 == 0);
}
EOF
rustc /tmp/graft-scratch.rs -o /tmp/graft-scratch && /tmp/graft-scratch
```

Expected: the slot prints the host path, length 8192, and the alignment check distinguishes a multiple of 16 from `+ 8`.

See what an anonymous mapping looks like in your own process:

```bash
python3 - << 'PY'
import mmap, os
m = mmap.mmap(-1, 8192)  # anonymous private mapping
m.write(b"/guest/path\0")
print("mapping size", len(m))
print("first bytes", m[:11])
# Show this process map line for anonymous regions if /proc is available.
pid = os.getpid()
with open(f"/proc/{pid}/maps") as f:
    anon = [line for line in f if "rw-p" in line and "00:00" in line]
print("anonymous rw maps:", len(anon))
m.close()
PY
```

This mapping belongs to the process that created it. A tracer’s job is to make the **child** create one, then write into it. The Python snippet only shows what the mapping is.

Dense slot ids, as a model:

```bash
python3 - << 'PY'
# Two threads enter syscalls. Each needs a stable slot until its own exit.
slots = {}
next_id = 0

def slot_for(tid):
    global next_id
    if tid not in slots:
        slots[tid] = next_id
        next_id += 1
    return slots[tid]

print("tid 4021 ->", slot_for(4021))
print("tid 4099 ->", slot_for(4099))
print("tid 4021 again ->", slot_for(4021))
print("slots", slots)
PY
```

Expected: the first thread gets 0, the second gets 1, and the first thread keeps 0. Raw TIDs are not used as array indexes, because TIDs are sparse and can be reused later.

## Exercises

### 1. Why the pointer must be in the tracee

The tracer has the host path in a Rust `String`. Why can’t it set the tracee’s `x0` to the address of that `String`’s buffer?

**Check.** That address is in the tracer’s address space. The tracee’s kernel copy reads the tracee’s memory. The bytes have to be written into the tracee first, and the register must hold the tracee address.

### 2. Slot lifetime

Thread A is stopped at `openat` entry and its path has been rewritten into slot 0. Thread B then enters `openat`. May the tracer reuse slot 0 for thread B?

**Check.** No. Slot 0 stays reserved until thread A’s syscall-exit stop. Thread B uses a different slot.

### 3. exec replaces memory

A guest successfully `execve`s a new program. What happens to the scratch mapping?

**Check.** The old address space is gone. Drop the recorded mapping on `PTRACE_EVENT_EXEC` and allocate again at the next stop. If `execve` fails, the old mapping remains valid.

### 4. CLONE_VM

Two threads share an address space (`CLONE_VM`). Do they share one scratch mapping or get two?

**Check.** They share the mapping and the slot table. Each live TID still gets its own slot.

### 5. Read the plan’s rejection

In one or two sentences, why is “write the path below `sp` and restore `sp` immediately” unsafe for Graft’s default design?

**Check.** aarch64 has no red zone, so a signal or spill can overwrite bytes below `sp`. Other threads may also be running. The string must remain valid until the kernel has copied it.

## Phone note

**Needs an Android phone** to prove remote `mmap` injection. `graft selftest --probe` measures whether `process_vm_writev` works for the tracer. Until `scratch.rs` is implemented, the module is an empty stub. The first native milestone is one static binary, absolute paths, no threads: that milestone is where slots must work.
