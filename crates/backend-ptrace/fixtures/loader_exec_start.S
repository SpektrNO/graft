/* Pass the initial stack pointer to guest_main before any C prologue moves sp. */
    .text
    .global _start
    .type _start, %function
_start:
    mov x0, sp
    b guest_main
