/* Freestanding dynamic aarch64 guest: raw syscalls only, no libc and no TLS.
 * Rebuild:
 * aarch64-linux-gnu-gcc -nostdlib -pie -fPIC -fno-stack-protector \
 *   -fno-asynchronous-unwind-tables -Wl,-z,max-page-size=16384 \
 *   -Wl,--dynamic-linker,/lib/ld-musl-aarch64.so.1 -Wl,-e,_start \
 *   -o loader_exec_guest loader_exec_start.S loader_exec_guest.c
 *
 * Prints argv[0], the readlinkat result of /proc/self/exe, and /etc/hostname.
 * Also writes the same text to /result so the device test can assert it.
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

static unsigned slen(const char *s) {
    unsigned n = 0;
    while (s[n]) {
        n++;
    }
    return n;
}

static void wr(long fd, const char *s, unsigned n) {
    sys3(64, fd, (long)s, n);
}

static void both(long out, const char *s, unsigned n) {
    wr(1, s, n);
    if (out >= 0) {
        wr(out, s, n);
    }
}

void guest_main(long *sp) {
    long argc = sp[0];
    char **argv = (char **)(sp + 1);
    /* First guest instruction path: record that the loader reached the guest. */
    long mark = sys4(56, -100, (long)"/graft-guest.log", 1 | 0x40 | 0x200, 0644);
    if (mark >= 0) {
        sys3(64, mark, (long)"guest-entered\n", 14);
        sys3(57, mark, 0, 0);
    }
    /* O_WRONLY|O_CREAT|O_TRUNC */
    long out = sys4(56, -100, (long)"/result", 1 | 0x40 | 0x200, 0644);
    if (argc < 1 || !argv[0]) {
        both(out, "no-argv0\n", 9);
        sys3(94, 2, 0, 0);
    }
    both(out, "argv0=", 6);
    both(out, argv[0], slen(argv[0]));
    both(out, "\n", 1);

    char buf[256];
    long n = sys4(78, -100, (long)"/proc/self/exe", (long)buf, sizeof buf);
    if (n < 0) {
        both(out, "exe-fail\n", 9);
        sys3(94, 3, 0, 0);
    }
    both(out, "exe=", 4);
    both(out, buf, (unsigned)n);
    both(out, "\n", 1);

    long fd = sys3(56, -100, (long)"/etc/hostname", 0);
    if (fd < 0) {
        both(out, "open-fail\n", 10);
        sys3(94, 4, 0, 0);
    }
    n = sys3(63, fd, (long)buf, sizeof buf);
    if (n > 0) {
        both(out, buf, (unsigned)n);
    }
    sys3(57, fd, 0, 0);
    if (out >= 0) {
        sys3(57, out, 0, 0);
    }
    sys3(94, 0, 0, 0);
    for (;;) {
    }
}
