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
