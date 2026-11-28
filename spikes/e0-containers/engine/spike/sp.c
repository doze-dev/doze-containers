// sp: the guest-side helper of the layer-delivery spike (LAYERS.md). Static, aarch64 musl:
//   zig cc -target aarch64-linux-musl -static -O2 -o out/sp spike/sp.c
// Subcommands:
//   erofs FILE|DEV DIR [OPTS]   mount(2) EROFS read-only (a regular file is a file-backed mount: no loop device)
//   nbd PORT DEV BYTES          connect AF_VSOCK to the host (CID 2) PORT, hand the socket to DEV (NBD_SET_SOCK), serve in a child
//   dm NAME DEV START LEN       a dm-linear device /dev/mapper-NAME over sectors [START, START+LEN) of DEV; prints its node
//   ask PORT "text"             one line to the harness's command port, prints the one-line answer
//   catall DIR                  reads every regular file under DIR; prints files, bytes, ms
//   walk DIR                    lstat of every entry under DIR; prints entries, ms
//   now                         CLOCK_MONOTONIC in microseconds
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <time.h>
#include <unistd.h>
#include <linux/dm-ioctl.h>
#include <linux/nbd.h>
#include <linux/vm_sockets.h>

static uint64_t now_us(void) {
  struct timespec t;
  clock_gettime(CLOCK_MONOTONIC, &t);
  return (uint64_t)t.tv_sec * 1000000 + t.tv_nsec / 1000;
}
static void die(const char *what) {
  fprintf(stderr, "sp: %s: %s\n", what, strerror(errno));
  exit(1);
}
static int vsock(unsigned port) {
  int s = socket(AF_VSOCK, SOCK_STREAM, 0);
  if (s < 0) die("socket(AF_VSOCK)");
  struct sockaddr_vm a = {.svm_family = AF_VSOCK, .svm_cid = 2, .svm_port = port};
  if (connect(s, (struct sockaddr *)&a, sizeof a) < 0) die("connect");
  return s;
}
static uint64_t files, bytes;
static char buffer[1 << 20];
static void tree(const char *dir, int read_them) {
  DIR *d = opendir(dir);
  if (!d) return;
  struct dirent *e;
  char path[4096];
  while ((e = readdir(d))) {
    if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
    snprintf(path, sizeof path, "%s/%s", dir, e->d_name);
    struct stat st;
    if (lstat(path, &st) < 0) continue;
    files++;
    if (S_ISDIR(st.st_mode)) tree(path, read_them);
    else if (read_them && S_ISREG(st.st_mode)) {
      int f = open(path, O_RDONLY);
      if (f < 0) continue;
      ssize_t n;
      while ((n = read(f, buffer, sizeof buffer)) > 0) bytes += n;
      close(f);
    }
  }
  closedir(d);
}
static int dm(const char *name, const char *dev, uint64_t start, uint64_t len) {
  struct stat st;
  if (stat(dev, &st) < 0) die(dev);
  int c = open("/dev/mapper-control", O_RDWR);
  if (c < 0) {
    // misc device 10:236 is dm's control node
    mknod("/dev/mapper-control", S_IFCHR | 0600, makedev(10, 236));
    c = open("/dev/mapper-control", O_RDWR);
    if (c < 0) die("dm control");
  }
  char buf[4096];
  struct dm_ioctl *io = (struct dm_ioctl *)buf;
#define INIT() memset(buf, 0, sizeof buf); io->version[0] = 4; io->data_size = sizeof buf; io->data_start = sizeof *io; strncpy(io->name, name, sizeof io->name - 1)
  INIT();
  if (ioctl(c, DM_DEV_CREATE, io) < 0) die("DM_DEV_CREATE");
  INIT();
  io->target_count = 1;
  io->flags = DM_READONLY_FLAG;
  struct dm_target_spec *t = (struct dm_target_spec *)(buf + sizeof *io);
  t->sector_start = 0;
  t->length = len;
  strcpy(t->target_type, "linear");
  char *params = (char *)(t + 1);
  int n = snprintf(params, 256, "%u:%u %llu", major(st.st_rdev), minor(st.st_rdev), (unsigned long long)start);
  t->next = (sizeof *t + n + 1 + 7) & ~7u;
  if (ioctl(c, DM_TABLE_LOAD, io) < 0) die("DM_TABLE_LOAD");
  INIT();
  if (ioctl(c, DM_DEV_SUSPEND, io) < 0) die("DM_DEV_SUSPEND(resume)");
  char node[256];
  snprintf(node, sizeof node, "/dev/mapper-%s", name);
  unlink(node);
  if (mknod(node, S_IFBLK | 0600, io->dev) < 0) die("mknod");
  printf("%s\n", node);
  return 0;
}
int main(int argc, char **argv) {
  if (argc < 2) return 64;
  if (!strcmp(argv[1], "now")) { printf("%llu\n", (unsigned long long)now_us()); return 0; }
  if (!strcmp(argv[1], "erofs") && (argc == 4 || argc == 5)) {
    if (mount(argv[2], argv[3], "erofs", MS_RDONLY, argc == 5 ? argv[4] : NULL) < 0) die("mount erofs");
    return 0;
  }
  if (!strcmp(argv[1], "nbd") && argc == 5) {
    int s = vsock(atoi(argv[2]));
    int d = open(argv[3], O_RDWR);
    if (d < 0) die(argv[3]);
    if (ioctl(d, NBD_SET_SOCK, s) < 0) die("NBD_SET_SOCK");
    if (ioctl(d, NBD_SET_BLKSIZE, 4096UL) < 0) die("NBD_SET_BLKSIZE");
    if (ioctl(d, NBD_SET_SIZE_BLOCKS, strtoull(argv[4], 0, 10) / 4096) < 0) die("NBD_SET_SIZE_BLOCKS");
    ioctl(d, NBD_SET_FLAGS, (unsigned long)(NBD_FLAG_HAS_FLAGS | NBD_FLAG_READ_ONLY));
    if (fork() == 0) { setsid(); ioctl(d, NBD_DO_IT); _exit(0); }
    return 0;
  }
  if (!strcmp(argv[1], "dm") && argc == 6) return dm(argv[2], argv[3], strtoull(argv[4], 0, 10), strtoull(argv[5], 0, 10));
  if (!strcmp(argv[1], "ask") && argc == 4) {
    int s = vsock(atoi(argv[2]));
    dprintf(s, "%s\n", argv[3]);
    char line[512];
    ssize_t n = read(s, line, sizeof line - 1);
    if (n > 0) { line[n] = 0; fputs(line, stdout); }
    return 0;
  }
  if ((!strcmp(argv[1], "catall") || !strcmp(argv[1], "walk")) && argc == 3) {
    uint64_t t = now_us();
    tree(argv[2], argv[1][0] == 'c');
    uint64_t ms = (now_us() - t) / 1000;
    printf("%s entries=%llu bytes=%llu ms=%llu", argv[1], (unsigned long long)files, (unsigned long long)bytes, (unsigned long long)ms);
    if (bytes && ms) printf(" MB/s=%llu", (unsigned long long)(bytes / 1048576 * 1000 / ms));
    printf("\n");
    return 0;
  }
  return 64;
}
