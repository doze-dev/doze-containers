# The EROFS oracle

Checks `doze-oci`'s layer conversion against a real Linux kernel and against Docker's own unpacking of the same image.

```
./fetch.sh library/postgres 16                       # manifest, config and layers from Docker Hub into ./library_postgres-16
cargo build --release -p doze-oci --example image_to_erofs
../../../target/release/examples/image_to_erofs library_postgres-16 out-postgres-16
./oracle.sh postgres-16 postgres                      # needs a Docker engine that allows --privileged
```

`oracle.sh` runs `fsck.erofs` on every image, loop-mounts them, stacks them with overlayfs (lower layers only), and
compares every path's type, mode, owner, time, size, device numbers and link target, and every file's sha256, with a
`docker export` of the same image digest unpacked by GNU tar.

Result on 2026-11-28 (Linux 6.8 in Colima, erofs-utils from Alpine 3.20), `linux/arm64`:

| Image | Layers | Paths | Files compared | Differences |
|---|---|---|---|---|
| `alpine:3.20` | 1 | 511 | 87 | `/etc`'s time only |
| `node:22-slim` | 5 | 7,282 | 5,771 | `/etc`'s time only |
| `postgres:16` | 13 | 10,272 | 8,211 | `/etc`'s time only |

`/etc` differs because `docker export` adds `hosts`, `hostname` and `resolv.conf` to it. Symbolic links' times are not
compared (tar does not restore them on the reference side).

Not covered: images with extended attributes, device nodes or hard links across directories in quantity; zstd layers;
`linux/amd64`; kernels other than 6.8.
