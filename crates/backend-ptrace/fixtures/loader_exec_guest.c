/* Freestanding dynamic aarch64 guest: raw syscalls only, no libc and no TLS.
 * Rebuild:
 * aarch64-linux-gnu-gcc -nostdlib -pie -fPIC -fno-stack-protector \
 *   -fno-asynchronous-unwind-tables -Wl,-z,max-page-size=16384 \
 *   -Wl,--dynamic-linker,/lib/ld-musl-aarch64.so.1 -Wl,-e,_start \
 *   -o loader_exec_guest path_slice_start.S loader_exec_guest.c
 *
 * Prints argv[0], the readlinkat result of /proc/self/exe, and /etc/hostname.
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

static void wr(const char *s, unsigned n) {
    sys3(64, 1, (long)s, n);
}

void guest_main(long *sp) {
    long argc = sp[0];
    char **argv = (char **)(sp + 1);
    if (argc < 1 || !argv[0]) {
        wr("no-argv0\n", 9);
        sys3(94, 2, 0, 0);
    }
    wr("argv0=", 6);
    wr(argv[0], slen(argv[0]));
    wr("\n", 1);

    char buf[256];
    long n = sys4(78, -100, (long)"/proc/self/exe", (long)buf, sizeof buf);
    if (n < 0) {
        wr("exe-fail\n", 9);
        sys3(94, 3, 0, 0);
    }
    wr("exe=", 4);
    wr(buf, (unsigned)n);
    wr("\n", 1);

    long fd = sys3(56, -100, (long)"/etc/hostname", 0);
    if (fd < 0) {
        wr("open-fail\n", 10);
        sys3(94, 4, 0, 0);
    }
    n = sys3(63, fd, (long)buf, sizeof buf);
    if (n > 0) {
        wr(buf, (unsigned)n);
    }
    sys3(57, fd, 0, 0);
    sys3(94, 0, 0, 0);
    for (;;) {
    }
}
