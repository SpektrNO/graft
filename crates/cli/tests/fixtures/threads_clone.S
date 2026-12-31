/* clone a child onto `stack` and run `fn` there. Parent returns the child tid. */
    .text
    .global clone_thread
    .type clone_thread, %function
clone_thread:
    mov x9, x2
    mov x8, #220
    mov x2, #0
    mov x3, #0
    mov x4, #0
    svc #0
    cbnz x0, 1f
    mov x29, #0
    mov x30, #0
    blr x9
    mov x8, #93
    mov x0, #0
    svc #0
1:
    ret

    .global signal_restorer
    .type signal_restorer, %function
signal_restorer:
    mov x8, #139
    svc #0

/* Runtime address of the restorer. A PC-relative ADR keeps this
 * static-pie guest free of GOT relocations: a kernel execve of a
 * -nostdlib image does not apply R_AARCH64_RELATIVE. */
    .global signal_restorer_addr
    .type signal_restorer_addr, %function
signal_restorer_addr:
    adr x0, signal_restorer
    ret
