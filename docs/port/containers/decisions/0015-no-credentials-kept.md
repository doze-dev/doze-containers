# 0015. The engine keeps no registry credentials

Status: decided with the owner's brief for track E3 (7 Dec 2026: "never store a secret in plain text"); the
coordinator's calls on loopback, private CAs, uncompressed uploads and one-platform pushes are of the same day.

## Context

`docker login` was refused and every pull was anonymous. A Docker client keeps credentials itself, in its
`config.json` or in a credential helper (the macOS keychain's among them), and sends them with each request
that may need them: `X-Registry-Auth` on a pull or a push, `X-Registry-Config` on a build. `POST /auth` only
checks them, and `docker logout` never reaches the engine. The engine pulls only when a client asks: nothing
pulls later by itself, not a wake and not a restart policy.

## Decision

- Nothing of a login is kept past the request that carried it: not on disk, not in the engine's memory, not in
  a log, an event, a notice, an inspect or an error. A `remote::Session` holds the login and the tokens it buys
  for one request and is dropped with it.
- `POST /auth` is a real check against the registry and stores nothing.
- Plain HTTP to this machine's own names only (`localhost`, `127.0.0.1`, `[::1]`), as `doze-oci` has them; every
  other registry is HTTPS against the system's trust store or `SSL_CERT_FILE`. No `certs.d`, no
  insecure-registries setting.
- A push sends what the store holds and compresses nothing again; one platform's manifest under the tag.
- A refusal is told in words and nothing is tried again; a 429 is told with its `Retry-After`.

## Consequences

- A pull over the control protocol (`image.pull`) carries no login: a Docker client is the way to pull a private
  image. Giving the protocol a login field, and a client that reads the CLI's config or helper, is an owner's
  call not taken.
- If the engine ever pulls by itself (a container declared to be pulled again later), it will need a login it
  does not have. The store to propose then is the user's keychain through their session, never a file.
- A layer built here is uploaded uncompressed: larger than Docker's gzip, with the digest the image already has.

## Evidence

- `crates/doze-containers/ARCHITECTURE.md`, "Registries that ask for a login".
- `crates/doze-containers/src/tests/secrets.rs`: every kind of login walked, and the daemon's log and
  everything a client can read searched for what was planted.
- `spikes/e0-containers/registry-auth/`: the stock docker CLI, a real daemon, TLS; 48 of 48 on macOS and on a
  Linux host.
- Docker Engine API, "Authentication" and `POST /auth`: https://docs.docker.com/reference/api/engine/ ;
  token authentication: https://distribution.github.io/distribution/spec/auth/token/ and `/spec/auth/oauth/`;
  the OCI distribution specification: https://github.com/opencontainers/distribution-spec/blob/main/spec.md
