/* Freestanding aarch64 guest: raw syscalls only, no libc and no TLS.
 * Rebuild:
 * aarch64-linux-gnu-gcc -nostdlib -static-pie -fno-stack-protector \
 *   -fno-asynchronous-unwind-tables -Wl,-z,max-page-size=16384 -Wl,-e,_start \
 *   -o sigsys_guest path_slice_start.S sigsys_guest.c
 *
 * Issues set_robust_list and rseq with the probe's harmless zero arguments,
 * then opens /etc/hostname. Ordinary errnos from the trapped calls are fine.
 * Death by SIGSYS is a test failure at the host.
 */

static long sys3(long nr, long a0, long a1, long a2) {
    register long x0 asm("x0") = a0;
    register long x1 asm("x1") = a1;
    register long x2 asm("x2") = a2;
    register long x8 asm("x8") = nr;
    asm volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x8) : "memory");
    return x0;
}

static long sys4(long nr, long a0, long a1, long a2, long a3) {
    register long x0 asm("x0") = a0;
    register long x1 asm("x1") = a1;
    register long x2 asm("x2") = a2;
    register long x3 asm("x3") = a3;
    register long x8 asm("x8") = nr;
    asm volatile("svc #0"
                 : "+r"(x0)
                 : "r"(x1), "r"(x2), "r"(x3), "r"(x8)
                 : "memory");
    return x0;
}

static void wr(const char *s, unsigned n) {
    sys3(64, 1, (long)s, n);
}

/* `sp` is the initial stack pointer. A C prologue would move `sp` before this
 * function could read `argc`, so `start.S` passes the original value in `x0`. */
void guest_main(long *sp) {
    (void)sp;
    /* Probe arguments: set_robust_list(0, 0) and rseq(0, 0, 0, 0). */
    (void)sys3(99, 0, 0, 0);
    (void)sys4(293, 0, 0, 0, 0);

    char buf[64];
    long fd = sys3(56, -100, (long)"/etc/hostname", 0);
    if (fd < 0) {
        wr("open-fail\n", 10);
        sys3(94, 2, 0, 0);
    }
    long n = sys3(63, fd, (long)buf, sizeof buf);
    if (n > 0) {
        wr(buf, (unsigned)n);
    }
    sys3(57, fd, 0, 0);
    wr("ok\n", 3);
    sys3(94, 0, 0, 0);
    for (;;) {
    }
}
