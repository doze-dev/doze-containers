# 0004. One socket for both protocols

Status: taken while building (29 Nov 2026), for the owner to confirm.

## Context

The engine speaks two protocols to clients: its own control protocol (for `dzc`, later the doze CLI, the app and
doze-aws) and the Docker Engine API (for the `docker` CLI, Compose and Testcontainers). With socket activation,
each listening socket is one more launchd or systemd entry to install and keep in step.

## Decision

One listening socket, `RUN/engine.sock`; `RUN/docker.sock` is a second name for it. One accept loop tells the
protocols apart by a connection's first byte: `{` is the control protocol, anything else is HTTP.

## Consequences

- One socket held by launchd or systemd is enough, and `--inherit` takes it on standard input with no FFI.
- A control-protocol client must send its `Hello` first; an HTTP request can never begin with `{`.

## Evidence

- [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "The architecture, as built" and
  "Decisions the owner may want to change".
- Same file, "Pass 2", "What was built", item 6: socket activation simulated (`activation.py`), a bare
  `docker version` and `docker run` through a socket the script held, 504 ms to the output.
