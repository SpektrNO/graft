/* Freestanding aarch64 guest: raw syscalls only, no libc and no TLS.
 * Rebuild:
 * aarch64-linux-gnu-gcc -nostdlib -static-pie -fno-stack-protector \
 *   -fno-asynchronous-unwind-tables -Wl,-z,max-page-size=16384 -Wl,-e,_start \
 *   -o threads_guest threads_start.S threads_clone.S threads_guest.c
 * Keep the image free of runtime relocations. This start has no crt
 * relocator, and a kernel execve does not apply R_AARCH64_RELATIVE.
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
static volatile int worker_done;
static volatile int worker_ok;
static volatile int sig_got;
static char worker_stack[65536] __attribute__((aligned(16)));
static char exec_stack[65536] __attribute__((aligned(16)));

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

long clone_thread(long flags, void *stack_top, void (*fn)(void));
void *signal_restorer_addr(void);

static void worker_open(void) {
    long pid = sys(172, 0, 0, 0);
    long tid = sys(178, 0, 0, 0);
    long fd = sys(56, -100, (long)"/etc/hostname", 0);
    worker_ok = (tid != pid && fd >= 0);
    if (fd >= 0) {
        sys(57, fd, 0, 0);
        wr("worker-open\n", 12);
    }
    worker_done = 1;
}

static void handler(int sig) {
    (void)sig;
    sig_got = 1;
}

static void contain_worker(void) {
    long fd = sys(56, -100, (long)"/system/bin/sh", 0);
    worker_ok = fd < 0;
    worker_done = 1;
}

static void mode_contain(void) {
    worker_done = 0;
    worker_ok = 0;
    long tid = clone_thread(0x50f00, worker_stack + sizeof worker_stack, contain_worker);
    if (tid < 0) {
        fail("clone-fail\n", 11, 2);
    }
    while (!worker_done) {
        sys(124, 0, 0, 0);
    }
    if (!worker_ok) {
        fail("escaped\n", 8, 3);
    }
    long child = sys6(220, 17, 0, 0, 0, 0, 0);
    if (child == 0) {
        long fd = sys(56, -100, (long)"/system/bin/sh", 0);
        sys(94, fd < 0 ? 0 : 4, 0, 0);
    }
    if (child < 0) {
        fail("fork-fail\n", 10, 4);
    }
    int status = 0;
    sys6(260, child, (long)&status, 0, 0, 0, 0);
    if (status != 0) {
        fail("child-escaped\n", 14, 5);
    }
    wr("contained\n", 10);
    sys(94, 0, 0, 0);
}

static void worker_exec(void) {
    char *argv[] = {"/bin/next", 0};
    sys(221, (long)"/bin/next", (long)argv, 0);
    sys(93, 11, 0, 0);
}

void guest_main(long *sp) {
    long argc = sp[0];
    char **argv = (char **)(sp + 1);
    open_result();
    if (argc > 1 && argv[1][0] == 'c') {
        mode_contain();
    }

    long pid = sys(172, 0, 0, 0);
    long fd = sys(56, -100, (long)"/etc/hostname", 0);
    if (fd < 0) {
        fail("leader-open\n", 12, 2);
    }
    sys(57, fd, 0, 0);
    wr("leader-open\n", 12);

    worker_done = 0;
    worker_ok = 0;
    long tid = clone_thread(0x50f00, worker_stack + sizeof worker_stack, worker_open);
    if (tid < 0) {
        fail("thread-fail\n", 12, 3);
    }
    while (!worker_done) {
        sys(124, 0, 0, 0);
    }
    if (!worker_ok) {
        fail("worker-open\n", 12, 4);
    }
    wr("thread-open\n", 12);
    if (sys(178, 0, 0, 0) != pid) {
        fail("leader-tid\n", 11, 5);
    }

    long child = sys6(220, 17, 0, 0, 0, 0, 0);
    if (child == 0) {
        wr("child\n", 6);
        sys(94, 0, 0, 0);
    }
    if (child < 0) {
        fail("fork-fail\n", 10, 6);
    }
    int status = 0;
    sys6(260, child, (long)&status, 0, 0, 0, 0);
    wr("fork-wait\n", 10);

    unsigned long act[4];
    act[0] = (unsigned long)handler;
    act[1] = 0x04000000;
    act[2] = (unsigned long)signal_restorer_addr();
    act[3] = 0;
    sys6(134, 10, (long)act, 0, 8, 0, 0);
    sys(129, sys(173, 0, 0, 0), 10, 0);
    for (int i = 0; i < 1000000 && !sig_got; i++) {
        sys(124, 0, 0, 0);
    }
    if (!sig_got) {
        fail("no-signal\n", 10, 7);
    }
    wr("signal\n", 7);

    tid = clone_thread(0x50f00, exec_stack + sizeof exec_stack, worker_exec);
    if (tid < 0) {
        fail("exec-clone\n", 11, 8);
    }
    for (;;) {
        sys(124, 0, 0, 0);
    }
}
