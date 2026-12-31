/* Freestanding aarch64 guest: raw syscalls only, no libc and no TLS.
 * Rebuild:
 * aarch64-linux-gnu-gcc -nostdlib -static-pie -fno-stack-protector \
 *   -fno-asynchronous-unwind-tables -Wl,-z,max-page-size=16384 -Wl,-e,_start \
 *   -o vfs_guest vfs_start.S vfs_guest.c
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

static long result_fd = -1;

static void open_result(void) {
    result_fd = sys6(56, -100, (long)"/result", 0x241, 0644, 0, 0);
}

static void wr(const char *s, unsigned n) {
    sys(64, 1, (long)s, n);
    if (result_fd >= 0) {
        sys(64, result_fd, (long)s, n);
    }
}

static unsigned slen(const char *s) {
    unsigned n = 0;
    while (s[n]) {
        n++;
    }
    return n;
}

static int streq(const char *a, const char *b) {
    while (*a && *a == *b) {
        a++;
        b++;
    }
    return *a == *b;
}

static int starts(const char *s, const char *p) {
    while (*p) {
        if (*s++ != *p++) {
            return 0;
        }
    }
    return 1;
}

static void fail(const char *msg, unsigned n, long code) {
    wr(msg, n);
    sys(94, code, 0, 0);
}

static int read_all(long fd, char *buf, unsigned cap) {
    long n = sys(63, fd, (long)buf, cap);
    if (n < 0) {
        return -1;
    }
    return (int)n;
}

static void mode_escape(void) {
    long fd = sys(56, -100, (long)"/system/bin/sh", 0);
    if (fd >= 0) {
        fail("escaped\n", 8, 6);
    }
    wr("contained\n", 10);
    sys(94, 0, 0, 0);
}

static void mode_hardlink(void) {
    long fd = sys6(56, -100, (long)"/etc/hostname", 0x241 /* O_WRONLY|O_CREAT|O_TRUNC */, 0644, 0, 0);
    if (fd < 0) {
        fail("create-fail\n", 12, 2);
    }
    sys(64, fd, (long)"link-bytes\n", 11);
    sys(57, fd, 0, 0);
    if (sys6(37, -100, (long)"/etc/hostname", -100, (long)"/etc/hostname.link", 0, 0) != 0) {
        fail("link-fail\n", 10, 3);
    }
    char st[128];
    if (sys6(79, -100, (long)"/etc/hostname", (long)st, 0, 0, 0) != 0) {
        fail("stat-a-fail\n", 12, 4);
    }
    unsigned mode_a = *(unsigned *)(st + 16);
    unsigned nlink_a = *(unsigned *)(st + 20);
    if (sys6(79, -100, (long)"/etc/hostname.link", (long)st, 0, 0, 0) != 0) {
        fail("stat-b-fail\n", 12, 5);
    }
    unsigned mode_b = *(unsigned *)(st + 16);
    unsigned nlink_b = *(unsigned *)(st + 20);
    if ((mode_a & 0170000) != 0100000 || (mode_b & 0170000) != 0100000) {
        fail("not-reg\n", 8, 6);
    }
    if (nlink_a != 2 || nlink_b != 2) {
        fail("nlink\n", 6, 7);
    }
    wr("nlink=2\n", 8);
    if (sys6(35, -100, (long)"/etc/hostname", 0, 0, 0, 0) != 0) {
        fail("unlink-fail\n", 12, 8);
    }
    fd = sys(56, -100, (long)"/etc/hostname.link", 0);
    if (fd < 0) {
        fail("remain-open-fail\n", 17, 9);
    }
    char buf[32];
    int n = read_all(fd, buf, sizeof buf);
    sys(57, fd, 0, 0);
    if (n != 11) {
        fail("remain-read-fail\n", 17, 10);
    }
    wr(buf, (unsigned)n);
    sys(94, 0, 0, 0);
}

static void mode_close_range(void) {
    long dir = sys(56, -100, (long)"/etc", 0);
    if (dir < 0) {
        fail("dir-fail\n", 9, 2);
    }
    if (sys6(436, dir, dir, 0, 0, 0, 0) != 0) {
        fail("close-range-fail\n", 17, 3);
    }
    long fd = sys(56, dir, (long)"hostname", 0);
    if (fd != -9) {
        fail("not-ebadf\n", 10, 4);
    }
    wr("ebadf\n", 6);
    sys(94, 0, 0, 0);
}

void guest_main(long *sp) {
    long argc = sp[0];
    char **argv = (char **)(sp + 1);
    open_result();
    if (argc > 1 && streq(argv[1], "escape")) {
        mode_escape();
    }
    if (argc > 1 && streq(argv[1], "hardlink")) {
        mode_hardlink();
    }
    if (argc > 1 && streq(argv[1], "closerange")) {
        mode_close_range();
    }

    long dir = sys(56, -100, (long)"/etc", 0);
    if (dir < 0) {
        fail("dir-fail\n", 9, 2);
    }
    long fd = sys(56, dir, (long)"hostname", 0);
    if (fd < 0) {
        fail("rel-fail\n", 9, 3);
    }
    char buf[64];
    int n = read_all(fd, buf, sizeof buf);
    sys(57, fd, 0, 0);
    if (n > 0) {
        wr(buf, (unsigned)n);
    }
    if (sys(49, (long)"/etc", 0, 0) != 0) {
        fail("chdir-fail\n", 11, 4);
    }
    char cwd[64];
    long cn = sys(17, (long)cwd, sizeof cwd, 0);
    if (cn < 0) {
        fail("getcwd-fail\n", 12, 5);
    }
    wr("cwd=", 4);
    wr(cwd, slen(cwd));
    wr("\n", 1);
    if (!streq(cwd, "/etc") || starts(cwd, "/data") || starts(cwd, "/tmp")) {
        fail("cwd-host\n", 9, 6);
    }
    if (sys6(24, dir, 8, 0, 0, 0, 0) != 8) {
        fail("dup3-fail\n", 10, 7);
    }
    fd = sys(56, 8, (long)"hostname", 0);
    if (fd < 0) {
        fail("dup-rel-fail\n", 13, 8);
    }
    sys(57, fd, 0, 0);
    sys(57, dir, 0, 0);
    sys(57, 8, 0, 0);
    wr("ok\n", 3);
    sys(94, 0, 0, 0);
    for (;;) {
    }
}
