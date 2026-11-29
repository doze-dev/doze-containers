// Does a read() blocked on an AF_UNIX stream socket always wake when the peer shuts down its writing side?
// One thread writes `bytes` and calls shutdown(SHUT_WR); the other reads to the end with a receive timeout.
// A timeout after every byte has arrived, followed by a read that returns 0 at once, is a wake-up that was lost.
#include <errno.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>

static size_t bytes;
static long again_ms;
static void *writer(void *arg) {
    int fd = *(int *)arg;
    static char chunk[65536];
    size_t left = bytes;
    while (left > 0) {
        ssize_t w = write(fd, chunk, left < sizeof chunk ? left : sizeof chunk);
        if (w < 0) { if (errno == EINTR) continue; perror("write"); exit(2); }
        left -= (size_t)w;
    }
    shutdown(fd, SHUT_WR);
    // The remedy under test: say it again a little later. A reader that slept through the first is woken.
    if (again_ms > 0) { usleep((useconds_t)again_ms * 1000); shutdown(fd, SHUT_WR); }
    return NULL;
}

int main(int argc, char **argv) {
    long rounds = argc > 1 ? atol(argv[1]) : 100000;
    bytes = argc > 2 ? (size_t)atol(argv[2]) : 1 << 20;
    again_ms = argc > 3 ? atol(argv[3]) : 0;
    long lost = 0, late_data = 0;
    char *buffer = malloc(1 << 20);
    for (long round = 0; round < rounds; round++) {
        int pair[2];
        if (socketpair(AF_UNIX, SOCK_STREAM, 0, pair) != 0) { perror("socketpair"); return 2; }
        struct timeval limit = {2, 0};
        setsockopt(pair[0], SOL_SOCKET, SO_RCVTIMEO, &limit, sizeof limit);
        pthread_t thread;
        pthread_create(&thread, NULL, writer, &pair[1]);
        size_t got = 0;
        for (;;) {
            ssize_t r = read(pair[0], buffer, 1 << 20);
            if (r > 0) { got += (size_t)r; continue; }
            if (r == 0) break;
            if (errno == EINTR) continue;
            if (errno == EAGAIN) {
                if (got == bytes) { lost++; printf("round %ld: every byte read, then no end for 2 s\n", round); }
                else { late_data++; printf("round %ld: no byte for 2 s after %zu of %zu\n", round, got, bytes); }
                fflush(stdout);
                continue;
            }
            perror("read"); return 2;
        }
        pthread_join(thread, NULL);
        close(pair[0]); close(pair[1]);
    }
    printf("%ld rounds of %zu bytes: %ld ends not woken for, %ld waits for data\n", rounds, bytes, lost, late_data);
    return 0;
}
