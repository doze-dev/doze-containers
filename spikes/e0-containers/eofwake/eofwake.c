// Is a peer's half-close on an AF_UNIX stream socket reliably delivered to the reader's wait?
// Same question as ../guest-boot/eof-wakeup.c, asked of several kinds of wait:
//   read    blocking read() with SO_RCVTIMEO (the engine's `Bounded` read; the baseline)
//   poll    poll(POLLIN) on a non-blocking socket, then read
//   kqclear kqueue EVFILT_READ with EV_CLEAR (edge), then read until EAGAIN / 0
//   kqlevel kqueue EVFILT_READ level-triggered, then read
//   select  select() for reading, then read
// A missed wake-up: the wait times out, yet a non-blocking read right after returns data or 0 at once,
// and the writer's last act (a write, or shutdown) was done at least `slack` ms before the timeout fired.
//
// usage: eofwake MODE KIND SECONDS [pairs=4] [timeout_ms=200] [order=m] [maxbytes=65536] [churn=0]
//   KIND  pair (socketpair) | accept (listening socket, connect + accept; the writer is the connecting side)
//   order r: reader waits first (writer delays 0-300 us) | w: writer first (reader starts 1 ms late) | m: no ordering
//   churn threads that open, write to and close socketpairs and connect to a listener, in a loop
// Each pair is two threads (reader + a writer per round); threads in all = 2*pairs + churn.
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/event.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

enum { M_READ, M_POLL, M_KQCLEAR, M_KQLEVEL, M_SELECT };
static int mode, use_accept, pairs = 4, timeout_ms = 200, churn = 0;
static char order = 'm';
static long maxbytes = 65536;
static double seconds;
static int bidi, reset;
static long minbytes; // env MINBYTES: sizes uniform in [MINBYTES, maxbytes]; else half 1-64, half 1-maxbytes
static atomic_int stop;
static atomic_long rounds_done, miss_eof, miss_data, late, spurious, wakes;
static char dir[512];

static long now_us(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000000L + t.tv_nsec / 1000;
}

struct conn {
    int wfd;
    long bytes;
    long delay_us;
    _Atomic long last_act_us; // when the writer finished its latest write / its shutdown
    atomic_int shut;
};

static void *writer(void *arg) {
    struct conn *c = arg;
    static char chunk[65536];
    if (c->delay_us > 0) usleep((useconds_t)c->delay_us);
    long left = c->bytes;
    while (left > 0) {
        ssize_t w = write(c->wfd, chunk, left < (long)sizeof chunk ? (size_t)left : sizeof chunk);
        if (w < 0) { if (errno == EINTR) continue; perror("write"); exit(2); }
        left -= w;
        atomic_store(&c->last_act_us, now_us());
    }
    shutdown(c->wfd, SHUT_WR);
    atomic_store(&c->last_act_us, now_us());
    atomic_store(&c->shut, 1);
    return NULL;
}

// Wait for the reader's fd to become readable; 1 readable (or said so), 0 timed out.
// For M_READ the "wait" is the read itself: returns via *r.
static int wait_readable(int fd, int kq) {
    switch (mode) {
    case M_POLL: {
        struct pollfd p = {fd, POLLIN, 0};
        for (;;) {
            int n = poll(&p, 1, timeout_ms);
            if (n < 0 && errno == EINTR) continue;
            if (n < 0) { perror("poll"); exit(2); }
            return n > 0;
        }
    }
    case M_SELECT: {
        for (;;) {
            fd_set s; FD_ZERO(&s); FD_SET(fd, &s);
            struct timeval tv = {timeout_ms / 1000, (timeout_ms % 1000) * 1000};
            int n = select(fd + 1, &s, NULL, NULL, &tv);
            if (n < 0 && errno == EINTR) continue;
            if (n < 0) { perror("select"); exit(2); }
            return n > 0;
        }
    }
    case M_KQCLEAR: case M_KQLEVEL: {
        struct timespec ts = {timeout_ms / 1000, (long)(timeout_ms % 1000) * 1000000L};
        struct kevent ev;
        for (;;) {
            int n = kevent(kq, NULL, 0, &ev, 1, &ts);
            if (n < 0 && errno == EINTR) continue;
            if (n < 0) { perror("kevent"); exit(2); }
            return n > 0;
        }
    }
    }
    return 1;
}

// Reads one connection to its end. Returns after EOF.
static void read_to_end(int rfd, struct conn *c, char *buf) {
    int kq = -1;
    if (mode == M_KQCLEAR || mode == M_KQLEVEL) {
        kq = kqueue();
        struct kevent ch;
        EV_SET(&ch, rfd, EVFILT_READ, EV_ADD | (mode == M_KQCLEAR ? EV_CLEAR : 0), 0, 0, NULL);
        if (kevent(kq, &ch, 1, NULL, 0, NULL) < 0) { perror("kevent add"); exit(2); }
    }
    long got = 0;
    int need_wait = 1; // event modes: wait before reading (for EV_CLEAR, only after EAGAIN)
    for (;;) {
        ssize_t r;
        long began = now_us();
        int timed_out = 0;
        if (mode == M_READ) {
            if (reset) {
                struct timeval tv = {timeout_ms / 1000, (timeout_ms % 1000) * 1000};
                setsockopt(rfd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
            }
            r = read(rfd, buf, 65536);
            if (r < 0 && errno == EAGAIN) timed_out = 1;
        } else {
            if (need_wait) {
                if (!wait_readable(rfd, kq)) timed_out = 1;
                else atomic_fetch_add(&wakes, 1);
            }
            r = timed_out ? -1 : read(rfd, buf, 65536);
            if (!timed_out && r < 0 && errno == EAGAIN) {
                // said readable but nothing: spurious for level waits; for EV_CLEAR this is just "drained"
                if (mode != M_KQCLEAR || need_wait) atomic_fetch_add(&spurious, 1);
                need_wait = 1;
                continue;
            }
            if (mode == M_KQCLEAR) need_wait = 0; // drain until EAGAIN before waiting again
        }
        if (timed_out) {
            long fired = now_us();
            ssize_t r2 = recv(rfd, buf, 65536, MSG_DONTWAIT);
            long last = atomic_load(&c->last_act_us);
            if (r2 >= 0) {
                long deadline = began + timeout_ms * 1000L;
                long slack = timeout_ms * 100L > 1000 ? timeout_ms * 100L : 1000; // timeout/10, at least 1 ms
                int real = last != 0 && last < deadline - slack;
                if (real) {
                    if (r2 == 0) atomic_fetch_add(&miss_eof, 1); else atomic_fetch_add(&miss_data, 1);
                    fprintf(stderr, "MISS %s: wait of %ld ms timed out; recv then gave %zd at once (got %ld of %ld; writer's last act %ld ms before; shut=%d)\n",
                            r2 == 0 ? "eof" : "data", (fired - began) / 1000, r2, got, c->bytes,
                            (fired - last) / 1000, atomic_load(&c->shut));
                    fflush(stderr);
                } else {
                    atomic_fetch_add(&late, 1);
                }
                if (r2 == 0) break;
                got += r2;
                if (mode == M_KQCLEAR) need_wait = 0;
            }
            continue;
        }
        if (r > 0) { got += r; continue; }
        if (r == 0) break;
        if (errno == EINTR) continue;
        perror("read"); exit(2);
    }
    if (got != c->bytes) { fprintf(stderr, "short: %ld of %ld\n", got, c->bytes); exit(2); }
    if (kq >= 0) close(kq);
}

static void make_conn(int idx, int lfd, int *rfd, int *wfd) {
    if (!use_accept) {
        int p[2];
        if (socketpair(AF_UNIX, SOCK_STREAM, 0, p) != 0) { perror("socketpair"); exit(2); }
        *rfd = p[0]; *wfd = p[1];
        return;
    }
    struct sockaddr_un a = {0};
    a.sun_family = AF_UNIX;
    snprintf(a.sun_path, sizeof a.sun_path, "%s/l%d.sock", dir, idx);
    int c = socket(AF_UNIX, SOCK_STREAM, 0);
    if (c < 0) { perror("socket"); exit(2); }
    while (connect(c, (struct sockaddr *)&a, sizeof a) != 0) {
        if (errno == EINTR) continue;
        perror("connect"); exit(2);
    }
    int s;
    while ((s = accept(lfd, NULL, NULL)) < 0) { if (errno != EINTR) { perror("accept"); exit(2); } }
    *rfd = s; *wfd = c;
}

static int make_listener(int idx) {
    struct sockaddr_un a = {0};
    a.sun_family = AF_UNIX;
    snprintf(a.sun_path, sizeof a.sun_path, "%s/l%d.sock", dir, idx);
    unlink(a.sun_path);
    int l = socket(AF_UNIX, SOCK_STREAM, 0);
    if (bind(l, (struct sockaddr *)&a, sizeof a) != 0) { perror("bind"); exit(2); }
    if (listen(l, 16) != 0) { perror("listen"); exit(2); }
    return l;
}

// The engine writes the container's output to the same connection while its reader waits for the client's input.
struct reply { int fd; atomic_int done; };
static void *replier(void *arg) {
    struct reply *r = arg;
    char b[64] = {0};
    long sent = 0;
    while (!atomic_load(&r->done) && sent < 6000) {
        ssize_t w = send(r->fd, b, sizeof b, MSG_DONTWAIT);
        if (w > 0) sent += w;
        usleep(20);
    }
    return NULL;
}

static void *pair_loop(void *arg) {
    int idx = (int)(long)arg;
    unsigned seed = (unsigned)(now_us() ^ (idx * 7919));
    int lfd = use_accept ? make_listener(idx) : -1;
    char *buf = malloc(65536);
    while (!atomic_load(&stop)) {
        int rfd, wfd;
        make_conn(idx, lfd, &rfd, &wfd);
        if (mode == M_READ) {
            struct timeval tv = {timeout_ms / 1000, (timeout_ms % 1000) * 1000};
            setsockopt(rfd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
        } else {
            fcntl(rfd, F_SETFL, fcntl(rfd, F_GETFL) | O_NONBLOCK);
        }
        struct conn c = {.wfd = wfd};
        // sizes: half small (1-64 bytes), half up to maxbytes
        c.bytes = minbytes > 0 ? minbytes + rand_r(&seed) % (maxbytes - minbytes + 1)
                : (rand_r(&seed) & 1) ? 1 + rand_r(&seed) % 64 : 1 + rand_r(&seed) % maxbytes;
        char o = order == 'm' ? "rw"[rand_r(&seed) & 1] : order;
        c.delay_us = o == 'r' ? rand_r(&seed) % 300 : 0;
        pthread_t t, rt;
        struct reply rep = {.fd = rfd};
        if (bidi) pthread_create(&rt, NULL, replier, &rep);
        pthread_create(&t, NULL, writer, &c);
        if (o == 'w') usleep(1000);
        read_to_end(rfd, &c, buf);
        pthread_join(t, NULL);
        if (bidi) { atomic_store(&rep.done, 1); pthread_join(rt, NULL); }
        close(rfd); close(wfd);
        atomic_fetch_add(&rounds_done, 1);
    }
    if (lfd >= 0) {
        close(lfd);
        char p[600]; snprintf(p, sizeof p, "%s/l%d.sock", dir, idx); unlink(p);
    }
    free(buf);
    return NULL;
}

// Background churn: short-lived Unix sockets, opened and closed, as an engine's other connections would be.
static void *churn_loop(void *arg) {
    int idx = 1000 + (int)(long)arg;
    int l = make_listener(idx);
    fcntl(l, F_SETFL, fcntl(l, F_GETFL) | O_NONBLOCK);
    struct sockaddr_un a = {0};
    a.sun_family = AF_UNIX;
    snprintf(a.sun_path, sizeof a.sun_path, "%s/l%d.sock", dir, idx);
    char b[256] = {0};
    while (!atomic_load(&stop)) {
        int p[2];
        if (socketpair(AF_UNIX, SOCK_STREAM, 0, p) == 0) {
            write(p[1], b, sizeof b); shutdown(p[1], SHUT_WR); read(p[0], b, sizeof b); close(p[0]); close(p[1]);
        }
        int c = socket(AF_UNIX, SOCK_STREAM, 0);
        if (connect(c, (struct sockaddr *)&a, sizeof a) == 0) {
            int s = accept(l, NULL, NULL);
            write(c, b, 16);
            if (s >= 0) { read(s, b, sizeof b); close(s); }
        }
        close(c);
        usleep(200);
    }
    close(l); unlink(a.sun_path);
    return NULL;
}

int main(int argc, char **argv) {
    if (argc < 4) { fprintf(stderr, "usage: %s read|poll|kqclear|kqlevel|select pair|accept SECONDS [pairs] [timeout_ms] [order r|w|m] [maxbytes] [churn]\n", argv[0]); return 2; }
    const char *m = argv[1];
    mode = !strcmp(m, "read") ? M_READ : !strcmp(m, "poll") ? M_POLL : !strcmp(m, "kqclear") ? M_KQCLEAR
         : !strcmp(m, "kqlevel") ? M_KQLEVEL : !strcmp(m, "select") ? M_SELECT : -1;
    if (mode < 0) { fprintf(stderr, "bad mode\n"); return 2; }
    use_accept = !strcmp(argv[2], "accept");
    seconds = atof(argv[3]);
    if (argc > 4) pairs = atoi(argv[4]);
    if (argc > 5) timeout_ms = atoi(argv[5]);
    if (argc > 6) order = argv[6][0];
    if (argc > 7) maxbytes = atol(argv[7]);
    if (argc > 8) churn = atoi(argv[8]);
    bidi = getenv("BIDI") != NULL;
    reset = getenv("RESET") != NULL;
    if (getenv("MINBYTES")) minbytes = atol(getenv("MINBYTES"));
    if ((bidi ? 3 : 2) * pairs + churn > 8) { fprintf(stderr, "at most 8 threads\n"); return 2; }
    const char *d = getenv("EOFWAKE_DIR");
    snprintf(dir, sizeof dir, "%s", d ? d : ".");
    pthread_t th[16];
    for (int i = 0; i < pairs; i++) pthread_create(&th[i], NULL, pair_loop, (void *)(long)i);
    for (int i = 0; i < churn; i++) pthread_create(&th[pairs + i], NULL, churn_loop, (void *)(long)i);
    usleep((useconds_t)(seconds * 1e6));
    atomic_store(&stop, 1);
    for (int i = 0; i < pairs + churn; i++) pthread_join(th[i], NULL);
    printf("minbytes=%ld bidi=%d reset=%d mode=%s kind=%s secs=%.0f pairs=%d timeout=%dms order=%c maxbytes=%ld churn=%d rounds=%ld miss_eof=%ld miss_data=%ld late=%ld spurious=%ld\n",
           minbytes, bidi, reset, m, argv[2], seconds, pairs, timeout_ms, order, maxbytes, churn,
           atomic_load(&rounds_done), atomic_load(&miss_eof), atomic_load(&miss_data), atomic_load(&late), atomic_load(&spurious));
    return 0;
}
