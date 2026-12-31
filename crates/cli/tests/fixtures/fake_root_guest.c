/* Freestanding aarch64 guest: raw syscalls only, no libc and no TLS.
 * Rebuild:
 * aarch64-linux-gnu-gcc -nostdlib -static-pie -fno-stack-protector \
 *   -fno-asynchronous-unwind-tables -Wl,-z,max-page-size=16384 -Wl,-e,_start \
 *   -o fake_root_guest fake_root_start.S fake_root_guest.c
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

static void fail(const char *msg, unsigned n, long code) {
    wr(msg, n);
    sys(94, code, 0, 0);
}

static void write_uint(unsigned value) {
    char buf[12];
    unsigned n = 0;
    unsigned v = value;
    if (v == 0) {
        wr("0", 1);
        return;
    }
    while (v > 0 && n < sizeof buf) {
        buf[n++] = (char)('0' + (v % 10));
        v /= 10;
    }
    while (n > 0) {
        n--;
        wr(&buf[n], 1);
    }
}

static void mode_contain(void) {
    long fd = sys(56, -100, (long)"/system/bin/sh", 0);
    if (fd >= 0) {
        fail("escaped\n", 8, 6);
    }
    char st[128];
    if (sys6(43, (long)"/system/bin/sh", (long)st, 0, 0, 0, 0) != -2) {
        fail("statfs-host\n", 12, 7);
    }
    if (sys6(54, -100, (long)"/system/bin/sh", 0, 0, 0, 0) != -2) {
        fail("chown-host\n", 11, 8);
    }
    wr("contained\n", 10);
    sys(94, 0, 0, 0);
}

void guest_main(long *sp) {
    long argc = sp[0];
    char **argv = (char **)(sp + 1);
    open_result();
    if (argc > 1 && argv[1][0] == 'c') {
        mode_contain();
    }

    long uid = sys(174, 0, 0, 0);
    wr("uid=", 4);
    write_uint((unsigned)uid);
    wr("\n", 1);
    if (uid != 0) {
        fail("uid-not-0\n", 10, 2);
    }

    char st[128];
    if (sys6(79, -100, (long)"/etc/hostname", (long)st, 0, 0, 0) != 0) {
        fail("stat-fail\n", 10, 3);
    }
    unsigned file_uid = *(unsigned *)(st + 24);
    unsigned file_gid = *(unsigned *)(st + 28);
    wr("owner=", 6);
    write_uint(file_uid);
    wr(":", 1);
    write_uint(file_gid);
    wr("\n", 1);
    if (file_uid != 0 || file_gid != 0) {
        fail("owner-not-root\n", 15, 4);
    }

    if (sys6(54, -100, (long)"/etc/hostname", 0, 0, 0, 0) != 0) {
        fail("chown-fail\n", 11, 5);
    }
    if (sys6(79, -100, (long)"/etc/hostname", (long)st, 0, 0, 0) != 0) {
        fail("stat2-fail\n", 11, 6);
    }
    file_uid = *(unsigned *)(st + 24);
    file_gid = *(unsigned *)(st + 28);
    wr("chown=", 6);
    write_uint(file_uid);
    wr(":", 1);
    write_uint(file_gid);
    wr("\n", 1);
    if (file_uid != 0 || file_gid != 0) {
        fail("chown-owner\n", 12, 7);
    }

    if (sys6(33, -100, (long)"/dev/graftnull", 0020666, (1 << 8) | 3, 0, 0) != 0) {
        fail("mknod-fail\n", 11, 8);
    }
    if (sys6(79, -100, (long)"/dev/graftnull", (long)st, 0, 0, 0) != 0) {
        fail("dev-stat-fail\n", 14, 9);
    }
    unsigned mode = *(unsigned *)(st + 16);
    if ((mode & 0170000) != 0020000) {
        fail("not-chr\n", 8, 10);
    }
    wr("chr\n", 4);
    sys(94, 0, 0, 0);
    for (;;) {
    }
}
