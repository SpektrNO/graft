/* Freestanding aarch64 image started by a non-leader execve.
 * Rebuild:
 * aarch64-linux-gnu-gcc -nostdlib -static-pie -fno-stack-protector \
 *   -fno-asynchronous-unwind-tables -Wl,-z,max-page-size=16384 -Wl,-e,_start \
 *   -o threads_next threads_start.S threads_next.c
 */

static long sys6(long nr, long a0, long a1, long a2, long a3, long a4, long a5) {
    register long x0 asm("x0") = a0;
    register long x1 asm("x1") = a1;
    register long x2 asm("x2") = a2;
    register long x3 asm("x3") = a3;
    register long x4 asm("x4") = a4;
    register long x5 asm("x5") = a5;
    register long x8 asm("x8") = nr;
    asm volatile("svc #0"
                 : "+r"(x0)
                 : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x8)
                 : "memory");
    return x0;
}

static long sys(long nr, long a0, long a1, long a2) {
    return sys6(nr, a0, a1, a2, 0, 0, 0);
}

void guest_main(long *sp) {
    (void)sp;
    long fd = sys6(56, -100, (long)"/result", 0x441, 0644, 0, 0);
    const char *msg = "exec\n";
    sys(64, 1, (long)msg, 5);
    if (fd >= 0) {
        sys(64, fd, (long)msg, 5);
    }
    sys(94, 0, 0, 0);
    for (;;) {
    }
}
