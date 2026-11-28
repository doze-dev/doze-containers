# S2: capture the Docker Engine API traffic of real clients

A logging proxy sits in front of a real Docker engine's socket. The real clients run through it and the proxy writes one JSON line per
HTTP request (method, path, query, headers of interest, body framing, hijack, response status and headers, timing, and the JSON body of
small create-style requests). `analyze.py` turns the log into the endpoint matrix in
[`docs/port/containers/spikes/s2-api-matrix.md`](../../../docs/port/containers/spikes/s2-api-matrix.md). Results and what they mean:
[`S2-api-capture.md`](../../../docs/port/containers/spikes/S2-api-capture.md).

Standard library only (the proxy and the analyzer). The proxy is byte-transparent: it forwards everything untouched and only reads the
HTTP framing to log it, so it can sit in front of any engine, including Docker Desktop on Windows through WSL 2 (run it where the engine's
unix socket is).

## Run it

```
# 1. start the proxy in front of the engine you want to measure (a short socket path: unix sockets are limited to about 104 bytes)
mkdir -p ~/.dz2 && python3 proxy.py ~/.dz2/p.sock /path/to/real/docker.sock api-all.jsonl mylabel &

# 2. a docker config with the Compose and buildx plugins (never your own ~/.docker): put the plugin binaries in dockercfg/cli-plugins/
mkdir -p dockercfg/cli-plugins && echo '{}' > dockercfg/config.json     # then add docker-compose and docker-buildx there
python3 -m venv venv && ./venv/bin/pip install testcontainers           # for the Testcontainers step

# 3. drive the clients (every resource is named doze-s2-* or labelled dev.doze.s2=1; the script cleans up)
DZ_PROXY_SOCK=$HOME/.dz2/p.sock ./run_all.sh

# 4. analyse
python3 analyze.py api-all.jsonl steps.log matrix.md
```

Notes that cost time:
- A Go program (the docker CLI) ignores `SIGALRM`, so a timeout wrapper must `kill -TERM`, not use `alarm`.
- Compose bind-mounts files into containers, and an engine in a VM only sees the folders that are shared with it. Keep project files
  under a shared folder (on macOS with Colima, `$HOME`), or use inline `configs` and `secrets`, as this project does.
- Testcontainers bind-mounts the client's `DOCKER_HOST` socket path into its cleanup helper (Ryuk). Through a proxy socket that path does
  not exist inside the VM and the container fails to start. That is a finding (S12), not a bug in the harness.
- `docker system df` can take many seconds on an engine with thousands of volumes.
