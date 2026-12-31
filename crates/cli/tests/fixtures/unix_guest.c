/* Freestanding aarch64 guest: raw syscalls only, no libc and no TLS.
 * Rebuild:
 * aarch64-linux-gnu-gcc -nostdlib -static-pie -fno-stack-protector \
 *   -fno-asynchronous-unwind-tables -Wl,-z,max-page-size=16384 -Wl,-e,_start \
 *   -o unix_guest unix_start.S unix_guest.c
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

static void copy(char *dst, const char *src, unsigned n) {
    unsigned i;
    for (i = 0; i < n; i++) {
        dst[i] = src[i];
    }
}

static unsigned pack_unix(char *addr, const char *path, int abstract) {
    unsigned n = slen(path);
    unsigned i;
    addr[0] = 1;
    addr[1] = 0;
    if (abstract) {
        addr[2] = 0;
        copy(addr + 3, path, n);
        return 2 + 1 + n;
    }
    copy(addr + 2, path, n);
    addr[2 + n] = 0;
    return 2 + n + 1;
}

static void mode_contain(void) {
    long fd = sys(56, -100, (long)"/system/bin/sh", 0);
    if (fd >= 0) {
        fail("escaped\n", 8, 2);
    }
    char addr[110];
    unsigned len = pack_unix(addr, "/system/bin/graft.sock", 0);
    long sock = sys(198, 1, 1, 0);
    if (sock < 0) {
        fail("sock-fail\n", 10, 3);
    }
    long rc = sys(200, sock, (long)addr, len);
    if (rc == 0) {
        fail("bind-escaped\n", 13, 4);
    }
    wr("contained\n", 10);
    wr("bind-miss\n", 10);
    sys(94, 0, 0, 0);
}

static void child_main(void) {
    char addr[110];
    unsigned len = pack_unix(addr, "/tmp/graft.sock", 0);
    long sock = sys(198, 1, 1, 0);
    if (sock < 0) {
        sys(94, 10, 0, 0);
    }
    if (sys(203, sock, (long)addr, len) != 0) {
        sys(94, 11, 0, 0);
    }
    char payload = 0;
    if (sys(63, sock, (long)&payload, 1) != 1 || payload != 0x5a) {
        sys(94, 12, 0, 0);
    }
    long dirfd = sys6(56, -100, (long)"/etc", 0x4000, 0, 0, 0);
    if (dirfd < 0) {
        sys(94, 13, 0, 0);
    }
    char iov_base[4];
    iov_base[0] = 'f';
    iov_base[1] = 'd';
    iov_base[2] = 0;
    unsigned long iov[2];
    iov[0] = (unsigned long)iov_base;
    iov[1] = 2;
    char control[24];
    unsigned i;
    for (i = 0; i < 24; i++) {
        control[i] = 0;
    }
    unsigned long cmsg_len = 20;
    copy(control, (char *)&cmsg_len, 8);
    int level = 1;
    int type = 1;
    copy(control + 8, (char *)&level, 4);
    copy(control + 12, (char *)&type, 4);
    int passed = (int)dirfd;
    copy(control + 16, (char *)&passed, 4);
    unsigned long msg[7];
    msg[0] = 0;
    msg[1] = 0;
    msg[2] = (unsigned long)iov;
    msg[3] = 1;
    msg[4] = (unsigned long)control;
    msg[5] = 24;
    msg[6] = 0;
    if (sys(211, sock, (long)msg, 0) < 0) {
        sys(94, 14, 0, 0);
    }
    sys(57, dirfd, 0, 0);
    sys(57, sock, 0, 0);
    sys(94, 0, 0, 0);
}

void guest_main(long *sp) {
    long argc = sp[0];
    char **argv = (char **)(sp + 1);
    open_result();
    if (argc > 1 && argv[1][0] == 'c') {
        mode_contain();
    }

    char addr[110];
    unsigned len = pack_unix(addr, "/tmp/graft.sock", 0);
    long srv = sys(198, 1, 1, 0);
    if (srv < 0) {
        fail("socket-fail\n", 12, 2);
    }
    if (sys(200, srv, (long)addr, len) != 0) {
        fail("bind-fail\n", 10, 3);
    }
    if (sys(201, srv, 1, 0) != 0) {
        fail("listen-fail\n", 12, 4);
    }

    char name[110];
    int namelen = 110;
    if (sys(204, srv, (long)name, (long)&namelen) != 0) {
        fail("getsockname-fail\n", 17, 5);
    }
    if (namelen < 3 || name[0] != 1 || name[2] != '/') {
        fail("getsockname-raw\n", 16, 6);
    }
    if (!starts(name + 2, "/tmp/graft.sock")) {
        fail("getsockname-path\n", 17, 7);
    }
    wr("bind-connect\n", 13);
    wr("getsockname\n", 12);

    long child = sys6(220, 17, 0, 0, 0, 0, 0);
    if (child == 0) {
        child_main();
    }
    if (child < 0) {
        fail("fork-fail\n", 10, 8);
    }
    long conn = sys(202, srv, 0, 0);
    if (conn < 0) {
        fail("accept-fail\n", 12, 9);
    }
    char payload = 0x5a;
    if (sys(64, conn, (long)&payload, 1) != 1) {
        fail("write-fail\n", 11, 10);
    }
    wr("accept-byte\n", 12);

    char iov_base[8];
    unsigned long iov[2];
    iov[0] = (unsigned long)iov_base;
    iov[1] = 8;
    char control[24];
    unsigned i;
    for (i = 0; i < 24; i++) {
        control[i] = 0;
    }
    unsigned long msg[7];
    msg[0] = 0;
    msg[1] = 0;
    msg[2] = (unsigned long)iov;
    msg[3] = 1;
    msg[4] = (unsigned long)control;
    msg[5] = 24;
    msg[6] = 0;
    if (sys(212, conn, (long)msg, 0) < 0) {
        fail("recvmsg-fail\n", 13, 11);
    }
    int recvd = -1;
    copy((char *)&recvd, control + 16, 4);
    if (recvd < 0) {
        fail("scm-fail\n", 9, 12);
    }
    long file = sys6(56, recvd, (long)"hostname", 0, 0, 0, 0);
    if (file < 0) {
        fail("openat-fail\n", 12, 13);
    }
    char buf[32];
    long n = sys(63, file, (long)buf, 31);
    if (n <= 0) {
        fail("read-fail\n", 10, 14);
    }
    wr("scm-open\n", 9);

    char abs[110];
    unsigned abs_len = pack_unix(abs, "graftabs", 1);
    long as = sys(198, 1, 1, 0);
    long ac = sys(198, 1, 1, 0);
    if (as < 0 || ac < 0) {
        fail("abs-socket\n", 11, 15);
    }
    if (sys(200, as, (long)abs, abs_len) != 0 || sys(201, as, 1, 0) != 0) {
        fail("abs-bind\n", 9, 16);
    }
    if (sys(203, ac, (long)abs, abs_len) != 0) {
        fail("abs-connect\n", 12, 17);
    }
    char abit = 0x11;
    if (sys(64, ac, (long)&abit, 1) != 1) {
        fail("abs-write\n", 10, 18);
    }
    long acc = sys(202, as, 0, 0);
    char got = 0;
    if (acc < 0 || sys(63, acc, (long)&got, 1) != 1 || got != 0x11) {
        fail("abs-read\n", 9, 19);
    }
    wr("abstract\n", 9);

    unsigned long how[3];
    how[0] = 0;
    how[1] = 0;
    how[2] = 0;
    long o2 = sys6(437, -100, (long)"/etc/hostname", (long)how, 24, 0, 0);
    if (o2 != -38) {
        fail("openat2\n", 8, 20);
    }
    wr("openat2\n", 8);

    int status = 0;
    sys6(260, child, (long)&status, 0, 0, 0, 0);
    if (status != 0) {
        fail("child-status\n", 13, 21);
    }
    sys(94, 0, 0, 0);
}
