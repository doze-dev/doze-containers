// idleinject.dylib: loaded with DYLD_INSERT_LIBRARIES into our daemon or helper (both ad-hoc signed, no hardened
// runtime), so that experiments can add a tick or change thread QoS without editing the engine's crate.
//
//   IDLE_PROC=doze-containersd,doze-vmm   only processes whose name is listed act (the variable is inherited)
//   IDLE_TICK_MS=1000                       a thread that wakes every N ms ...
//   IDLE_TICK_KIND=sleep|syscall|spin|io    ... and does nothing / getppid+fstat / ~0.2 ms of arithmetic / a
//                                           write+read through a pipe pair to a second thread (a cross-thread wake)
//   IDLE_QOS=ui|ii|default|utility         every thread this process creates (and the main thread) runs at this QoS
//   IDLE_LOG=path                           one line per tick: monotonic ns and how late the wake was (us)
#include <dispatch/dispatch.h>
#include <pthread.h>
#include <pthread/qos.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

static qos_class_t want = QOS_CLASS_UNSPECIFIED;
static int pipes[2][2];

static qos_class_t parse_qos(const char *s) {
    if (!s) return QOS_CLASS_UNSPECIFIED;
    if (!strcmp(s, "ui")) return QOS_CLASS_USER_INTERACTIVE;
    if (!strcmp(s, "ii")) return QOS_CLASS_USER_INITIATED;
    if (!strcmp(s, "default")) return QOS_CLASS_DEFAULT;
    if (!strcmp(s, "utility")) return QOS_CLASS_UTILITY;
    return QOS_CLASS_UNSPECIFIED;
}

static uint64_t now_ns(void) { return clock_gettime_nsec_np(CLOCK_UPTIME_RAW); }

static void *echo(void *arg) {
    (void)arg;
    char b;
    while (read(pipes[0][0], &b, 1) == 1) write(pipes[1][1], &b, 1);
    return NULL;
}

static void *tick(void *arg) {
    (void)arg;
    const char *k = getenv("IDLE_TICK_KIND");
    const char *lp = getenv("IDLE_LOG");
    long ms = atol(getenv("IDLE_TICK_MS"));
    FILE *log = lp ? fopen(lp, "a") : NULL;
    if (log) setvbuf(log, NULL, _IOLBF, 0);
    int kind = !k || !strcmp(k, "sleep") ? 0 : !strcmp(k, "syscall") ? 1 : !strcmp(k, "spin") ? 2 : 3;
    if (kind == 3) {
        pipe(pipes[0]); pipe(pipes[1]);
        pthread_t t; pthread_create(&t, NULL, echo, NULL);
    }
    volatile double x = 1.0;
    for (;;) {
        uint64_t due = now_ns() + (uint64_t)ms * 1000000ull;
        struct timespec ts = {ms / 1000, (ms % 1000) * 1000000};
        nanosleep(&ts, NULL);
        uint64_t woke = now_ns();
        if (kind == 1) { struct stat st; getppid(); fstat(0, &st); }
        else if (kind == 2) { for (int i = 0; i < 20000; i++) x = x * 1.0000001 + 0.5; }
        else if (kind == 3) { char b = 1; write(pipes[0][1], &b, 1); read(pipes[1][0], &b, 1); }
        if (log) fprintf(log, "%llu late_us=%lld done_us=%lld\n", (unsigned long long)woke,
                         (long long)((int64_t)(woke - due) / 1000), (long long)((now_ns() - woke) / 1000));
    }
    return NULL;
}

// Every thread the process creates starts at the wanted QoS.
struct start { void *(*fn)(void *); void *arg; };
static void *trampoline(void *p) {
    struct start s = *(struct start *)p;
    free(p);
    if (want != QOS_CLASS_UNSPECIFIED) pthread_set_qos_class_self_np(want, 0);
    return s.fn(s.arg);
}
static int my_pthread_create(pthread_t *t, const pthread_attr_t *a, void *(*fn)(void *), void *arg) {
    if (want == QOS_CLASS_UNSPECIFIED) return pthread_create(t, a, fn, arg);
    struct start *s = malloc(sizeof *s);
    s->fn = fn; s->arg = arg;
    return pthread_create(t, a, trampoline, s);
}
__attribute__((used)) static struct { const void *replacement; const void *replacee; } interposers[]
    __attribute__((section("__DATA,__interpose"))) = {{(const void *)my_pthread_create, (const void *)pthread_create}};

__attribute__((constructor)) static void init(void) {
    const char *p = getenv("IDLE_PROC");
    if (!p || !strstr(p, getprogname())) { want = QOS_CLASS_UNSPECIFIED; return; }
    want = parse_qos(getenv("IDLE_QOS"));
    if (want != QOS_CLASS_UNSPECIFIED) {
        pthread_set_qos_class_self_np(want, 0);
        // the main dispatch queue and the global queues follow their own QoS; the main thread is set above
    }
    const char *ms = getenv("IDLE_TICK_MS");
    if (ms && atol(ms) > 0) {
        pthread_t t;
        pthread_create(&t, NULL, tick, NULL);
        pthread_detach(t);
    }
}
