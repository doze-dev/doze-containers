# Private registries, checked for real

`check.sh` runs the stock docker CLI against a real `doze-containersd`, against `doze-oci-registry`'s `serve`
example (in doze's SDK since sdk-v0.12.0: it builds it from a doze checkout, `DOZE_CORE`, default `../doze`) over
TLS (a CA made for the run; once asking with Bearer, once with Basic) and against Docker Hub and
ghcr.io for public images. It can be run again at any time; everything it makes is in one directory under `/tmp`,
and it stops what it starts.

```sh
spikes/e0-containers/registry-auth/check.sh            # macOS: as yourself
sudo spikes/e0-containers/registry-auth/check.sh       # a Linux host: the daemon is root there
```

It touches nothing of the person's: not `~/.docker` (its own `DOCKER_CONFIG`), not `~/.doze`, not a keychain,
not the trust store (the daemon gets the CA through `SSL_CERT_FILE`). The docker CLI runs with a `PATH` that
holds no credential helper but `docker-credential-dozefake`, a helper of this folder that keeps logins in files
of the work directory, so the CLI's `credsStore` road is walked without a real keychain.

## What it checks (48 steps)

| | |
|---|---|
| Public registries | Docker Hub (`alpine:3.20`) and ghcr.io (`containerd/busybox:1.36`) as nobody: the 401, the anonymous token, the pull. A repository that is not there, in words |
| No login | a private pull and a push each say the registry wants one |
| `docker login` | a wrong password refused in words; the right one accepted; with Bearer, the identity token the registry hands out is kept by the CLI and later exchanged with the OAuth form |
| Push | a pulled image (its registry's own blobs, same digests), in parts of 1 MiB (`--push-chunk-mb 1`); a second repository mounts them (`Mounted from team/app`); an image built here (its layer an uncompressed tar) and pulled back whole |
| Pull | with the login from `config.json`; with the login from a credential helper; a login without access; after `docker logout` |
| Compose | `docker compose pull` of a private image |
| Build | `docker build` (the legacy builder) `FROM` a private image: the login arrives in `X-Registry-Config` |
| 429 | told with the registry's `Retry-After`; the registry was asked once |
| `docker search` | refused in words |
| Secrets | the password, its Basic form and the registry's tokens are in none of: the daemon's log, its output, everything the CLI printed, `docker events`, the lists and inspects |

## Results

| Host | docker CLI | Steps |
|---|---|---|
| macOS 27 arm64 (7 Dec 2026) | 29.7.1, Compose 5.4.0 | 48 of 48 |
| Ubuntu 24.04 arm64 in Lima, the engine as root without a VM (7 Dec 2026) | 29.1.3, Compose 2.40.3 | 48 of 48 |

On a network whose IPv6 goes nowhere, the Docker Hub steps (and every step that uses the image they pull) need
the engine to try address families in turn (pull request 29): without it the pull ends in `timeout: connect`.
The macOS run was repeated with it on such a network, at `sdk-v0.4.0`: 48 of 48.

## Not checked here

- A real credential helper (`osxkeychain`, `desktop`, `pass`, `secretservice`). The engine never sees a helper:
  the CLI asks it and sends the engine the same `X-Registry-Auth` either way, which is what the fake proves.
- A login to a real account anywhere: Docker Hub, ghcr.io, ECR, GCR, ACR, Harbor, Artifactory. Their token
  services are known only from the public, anonymous road. ECR and GCR logins are a user name and a password
  to the CLI (`AWS`, `oauth2accesstoken`), the road checked here against the test registry.
- A real rate limit (Docker Hub's 429): the test registry's stands in.
- BuildKit (`docker buildx`, `DOCKER_BUILDKIT=1`): it gets logins through its own session, not this API.
- No container runs: a login, a pull, a push and this build are the host's work, so no VM boots.
