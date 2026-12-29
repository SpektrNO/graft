/* Freestanding aarch64 guest: raw syscalls only, no libc and no TLS.
 * Rebuild:
 * aarch64-linux-gnu-gcc -nostdlib -static-pie -fno-stack-protector \
 *   -fno-asynchronous-unwind-tables -Wl,-z,max-page-size=16384 -Wl,-e,_start \
 *   -o path_slice_guest path_slice_start.S path_slice_guest.c
 */

static long sys(long nr, long a0, long a1, long a2) {
    register long x0 asm("x0") = a0;
    register long x1 asm("x1") = a1;
    register long x2 asm("x2") = a2;
    register long x8 asm("x8") = nr;
    asm volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x8) : "memory");
    return x0;
}

static void wr(const char *s, unsigned n) {
    sys(64, 1, (long)s, n);
}

static int streq(const char *a, const char *b) {
    while (*a && *a == *b) {
        a++;
        b++;
    }
    return *a == *b;
}

/* `sp` is the initial stack pointer. A C prologue would move `sp` before this
 * function could read `argc`, so `start.S` passes the original value in `x0`. */
void guest_main(long *sp) {
    long argc = sp[0];
    char **argv = (char **)(sp + 1);
    if (argc > 1 && streq(argv[1], "escape")) {
        long fd = sys(56, -100, (long)"/system/bin/sh", 0);
        if (fd >= 0) {
            wr("escaped\n", 8);
            sys(94, 6, 0, 0);
        }
        wr("contained\n", 10);
        sys(94, 0, 0, 0);
    }

    char buf[64];
    long fd = sys(56, -100, (long)"/etc/hostname", 0);
    if (fd < 0) {
        wr("open-fail\n", 10);
        sys(94, 2, 0, 0);
    }
    long n = sys(63, fd, (long)buf, sizeof buf);
    if (n > 0) {
        wr(buf, (unsigned)n);
    }
    sys(57, fd, 0, 0);
    if (sys(49, (long)"/etc", 0, 0) != 0) {
        wr("chdir-fail\n", 11);
        sys(94, 3, 0, 0);
    }
    fd = sys(56, -100, (long)"hostname", 0);
    if (fd < 0) {
        wr("rel-fail\n", 9);
        sys(94, 4, 0, 0);
    }
    sys(57, fd, 0, 0);
    wr("ok\n", 3);
    sys(94, 0, 0, 0);
    for (;;) {
    }
}
