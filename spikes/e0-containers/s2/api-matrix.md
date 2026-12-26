# S2: Docker Engine API traffic of the real clients

423 requests, 54 distinct endpoints, API versions requested: 1.54 (273), (none) (150)

Clients driven through a logging proxy in front of a real Docker engine (server 29.5.2, API 1.54): docker CLI 29.7.1, Compose 5.4.0, buildx 0.39.1, Testcontainers for Python.

| Method | Endpoint | Calls | Steps that use it | Clients | Query parameters seen | Body in | Streams out | Hijack | Status | Notes |
|---|---|---|---|---|---|---|---|---|---|---|
| HEAD | `/_ping` | 130 | basics, pull, run-detached-everything, run-tty… | docker-cli, moby-client, compose |  | none |  |  | 200 |  |
| POST | `/build` | 1 | build-legacy | docker-cli | dockerfile, labels, t, version | chunked | 1 |  | 200 | x-registry-config |
| POST | `/commit` | 1 | image-ops | docker-cli | container, repo, tag | none |  |  | 201 |  |
| POST | `/containers/create` | 16 | run-detached-everything, run-tty, run-stdin, run-hardened… | docker-cli, moby-client, compose, python-sdk | name | sized |  |  | 201 |  |
| GET | `/containers/json` | 18 | basics, inspect-and-stats, compose-up, compose-run-profile… | docker-cli, compose | filters, all | none | 16 |  | 200 |  |
| DELETE | `/containers/{id}` | 11 | buildx-container-driver, compose-down, cleanup | moby-client, compose, docker-cli | force, v | none | 1 |  | 200/204/404 |  |
| GET | `/containers/{id}/archive` | 2 | cp | docker-cli | path | none | 1 |  | 200 | application/x-tar |
| HEAD | `/containers/{id}/archive` | 1 | cp | docker-cli | path | none |  |  | 200 |  |
| PUT | `/containers/{id}/archive` | 6 | cp, buildx-container-driver, compose-up, compose-run-profile | docker-cli, moby-client, compose | noOverwriteDirNonDir, path | chunked/sized |  |  | 200 |  |
| POST | `/containers/{id}/attach` | 8 | run-tty, run-stdin, run-hardened, run-privileged… | docker-cli, compose | stderr, stdout, stream, stdin | none |  | 8 | 101 | upgrade=tcp, application/vnd.docker.raw-stream, application/vnd.docker.multiplexed-stream |
| GET | `/containers/{id}/changes` | 1 | inspect-and-stats | docker-cli |  | none |  |  | 200 |  |
| POST | `/containers/{id}/exec` | 8 | exec, buildx-container-driver, compose-up | docker-cli, moby-client, compose |  | sized |  |  | 201 |  |
| GET | `/containers/{id}/export` | 1 | image-ops | docker-cli |  | none | 1 |  | 200 | application/octet-stream |
| GET | `/containers/{id}/json` | 46 | exec, logs, attach, inspect-and-stats… | docker-cli, moby-client, compose, python-sdk |  | none | 42 |  | 200/404/(misparsed) |  |
| POST | `/containers/{id}/kill` | 2 | attach, lifecycle | docker-cli | signal | none |  |  | 204 |  |
| GET | `/containers/{id}/logs` | 6 | logs, compose-up | docker-cli, compose | stderr, stdout, tail, since, timestamps, follow | none | 5 |  | 200/(misparsed) | application/vnd.docker.multiplexed-stream |
| POST | `/containers/{id}/pause` | 1 | lifecycle | docker-cli |  | none |  |  | 204 |  |
| POST | `/containers/{id}/rename` | 1 | lifecycle | docker-cli | name | none |  |  | 204 |  |
| POST | `/containers/{id}/restart` | 2 | lifecycle, compose-run-profile | docker-cli, compose |  | none |  |  | 204 |  |
| POST | `/containers/{id}/start` | 20 | run-detached-everything, run-tty, run-stdin, run-hardened… | docker-cli, moby-client, compose, python-sdk |  | none |  |  | 204/500 |  |
| GET | `/containers/{id}/stats` | 1 | inspect-and-stats | docker-cli | stream | none |  |  | 200 |  |
| POST | `/containers/{id}/stop` | 8 | lifecycle, buildx-container-driver, compose-run-profile, compose-down | docker-cli, moby-client, compose |  | none |  |  | 304/204 |  |
| GET | `/containers/{id}/top` | 4 | inspect-and-stats, compose-up | docker-cli, compose |  | none |  |  | 200 |  |
| POST | `/containers/{id}/unpause` | 1 | lifecycle | docker-cli |  | none |  |  | 204 |  |
| POST | `/containers/{id}/update` | 1 | lifecycle | docker-cli |  | sized |  |  | 200 |  |
| POST | `/containers/{id}/wait` | 12 | run-detached-everything, run-tty, run-stdin, run-hardened… | docker-cli, compose | condition | none | 12 |  | 200 |  |
| GET | `/events` | 2 | events, compose-run-profile | docker-cli, compose | filters | none | 2 |  | 200 | application/jsonl |
| GET | `/exec/{id}/json` | 6 | exec, buildx-container-driver, compose-up | docker-cli, moby-client, compose |  | none |  |  | 200 |  |
| POST | `/exec/{id}/start` | 8 | exec, buildx-container-driver, compose-up | docker-cli, moby-client, compose |  | sized |  | 8 | 101 | upgrade=tcp, application/vnd.docker.multiplexed-stream |
| POST | `/grpc` | 11 | build-buildkit-docker-driver, build-output-local, compose-up | moby-client |  | none |  | 11 | 101 | upgrade=h2c |
| POST | `/images/create` | 6 | pull, buildx-container-driver, registry-push | docker-cli, moby-client | fromImage, tag | none | 6 |  | 200 | x-registry-auth |
| GET | `/images/get` | 1 | image-ops | docker-cli | names | none | 1 |  | 200 | application/x-tar |
| GET | `/images/json` | 1 | basics | docker-cli | manifests | none | 1 |  | 200 |  |
| POST | `/images/load` | 2 | image-ops, buildx-container-driver | docker-cli, moby-client | quiet | chunked | 2 |  | 200 |  |
| POST | `/images/prune` | 1 | image-ops | docker-cli | filters | none |  |  | 200 |  |
| DELETE | `/images/{name}` | 8 | image-ops, registry-push, cleanup | docker-cli | force | none |  |  | 200/404 |  |
| GET | `/images/{name}/history` | 1 | image-ops | docker-cli |  | none | 1 |  | 200 |  |
| GET | `/images/{name}/json` | 13 | image-ops, buildx-container-driver, compose-up, compose-run-profile | docker-cli, moby-client, compose | manifests, platform | none | 8 |  | 200 |  |
| POST | `/images/{name}/push` | 1 | registry-push | docker-cli | tag | none | 1 |  | 200 | x-registry-auth |
| POST | `/images/{name}/tag` | 2 | image-ops, registry-push | docker-cli | repo, tag | none |  |  | 201 |  |
| GET | `/info` | 5 | basics, build-buildkit-docker-driver, buildx-container-driver, compose-up | docker-cli, moby-client |  | none | 5 |  | 200/(misparsed) |  |
| GET | `/networks` | 5 | basics, compose-up, compose-run-profile, compose-down | docker-cli, compose | filters | none | 1 |  | 200 |  |
| POST | `/networks/create` | 3 | networks, compose-up | docker-cli, compose |  | sized |  |  | 201 |  |
| DELETE | `/networks/{id}` | 3 | compose-down, cleanup | compose, docker-cli |  | none |  |  | 204 |  |
| GET | `/networks/{id}` | 6 | networks, compose-up, compose-down, cleanup | docker-cli, compose |  | none |  |  | 200/404 |  |
| POST | `/networks/{id}/connect` | 1 | networks | docker-cli |  | sized |  |  | 200 |  |
| POST | `/networks/{id}/disconnect` | 1 | networks | docker-cli |  | sized |  |  | 200 |  |
| POST | `/session` | 6 | build-buildkit-docker-driver, build-output-local, compose-up | moby-client |  | none |  | 6 | 101 | upgrade=h2c |
| GET | `/system/df` | 1 | basics | docker-cli |  | none | 1 |  | 200 |  |
| GET | `/version` | 7 | basics, build-buildkit-docker-driver, build-output-local, compose-up… | docker-cli, moby-client, python-sdk |  | none |  |  | 200 |  |
| GET | `/volumes` | 4 | basics, volumes, compose-up, compose-run-profile | docker-cli, compose | filters | none | 1 |  | 200 |  |
| POST | `/volumes/create` | 2 | volumes, compose-up | docker-cli, compose |  | sized |  |  | 201 |  |
| DELETE | `/volumes/{name}` | 4 | volumes, buildx-container-driver, compose-down, cleanup | docker-cli, moby-client, compose | force | none |  |  | 204/(misparsed) |  |
| GET | `/volumes/{name}` | 3 | volumes, compose-up, compose-down | docker-cli, compose |  | none |  |  | 200/404 |  |

## Fields clients send in create-style requests

Only non-empty fields. `n` is how many requests were seen.

| Request | Client | n | Top-level and Config fields | HostConfig fields | Mount sources |
|---|---|---|---|---|---|
| POST `/containers/create` | compose | 4 | AttachStdout, AttachStderr, Image, Labels, Healthcheck, Env, ExposedPorts, AttachStdin, OpenStdin, StdinOnce, Cmd | LogConfig, NetworkMode, RestartPolicy, ConsoleSize, Binds, Memory, PortBindings, AutoRemove | bind doze-s2c_cachedata |
| POST `/containers/create` | docker-cli | 9 | Image, Labels, Cmd, AttachStdout, AttachStderr, ExposedPorts, Env, Healthcheck, Tty, AttachStdin, OpenStdin, StdinOnce, User | LogConfig, NetworkMode, RestartPolicy, ConsoleSize, MemorySwappiness, AutoRemove, PortBindings, Binds, Memory, NanoCpus, CapDrop, ReadonlyRootfs, SecurityOpt, Tmpfs, Init, Privileged | bind doze-s2-vol |
| POST `/containers/create` | moby-client | 2 | Image, Entrypoint, Cmd | LogConfig, RestartPolicy, ConsoleSize, NetworkMode, AutoRemove, DeviceRequests, Privileged, CgroupParent, Mounts, Init | volume buildx_buildkit_doze-s2-builder0_state |
| POST `/containers/create` | python-sdk | 1 | ExposedPorts, Env, Image, Volumes, Labels | NetworkMode, Binds, PortBindings, AutoRemove | bind <the client's DOCKER_HOST socket path> |
| POST `/containers/{id}/update` | docker-cli | 1 | Memory, RestartPolicy |  |  |
| POST `/networks/create` | compose | 2 | Name, Labels |  |  |
| POST `/networks/create` | docker-cli | 1 | Name, Driver, IPAM, Labels |  |  |
| POST `/volumes/create` | compose | 1 | Labels, Name |  |  |
| POST `/volumes/create` | docker-cli | 1 | Driver, Labels, Name |  |  |
