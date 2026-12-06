# doze-oci-registry: notes

What this crate decided where the spec is silent, what it leaves out, what real clients have shown, and what nobody
has checked.
The spec is the OCI Distribution Spec v1.1.0 (`spec.md` at that tag), read while writing this; "the reference registry"
is distribution/distribution, whose behaviour is quoted here from memory, not from a run.

## Tested here

Everything in `tests/*.rs` runs against the simulated disk, with a test client that sends the requests the spec
describes. `tests/real-clients.sh` runs real clients against `examples/serve.rs` (a small blocking HTTP/1.1 server over
the registry on the real disk); its last run is recorded below.

## Checked against real clients (2026-11-28)

Run with `crates/doze-oci-registry/tests/real-clients.sh` on macOS (arm64), clients in containers on Docker Engine 29.5.2
in Colima, reaching the server over plain HTTP at the host's address. Every step passed.

**OCI distribution-spec conformance suite**, image `ghcr.io/opencontainers/distribution-spec/conformance:v1.1.1`
(`sha256:609201aab0905b1e90ded490e5f0dbaadc9a4bef98aca4cd38ff308f588ed27a`; `v1.1.0` was run first with the same
result apart from one more Pull spec, 24). All four workflows on, 80 specs, on an empty registry:

| Workflow | Passed | Failed | Skipped |
|---|---|---|---|
| Pull | 23 | 0 | 1 |
| Push | 27 | 0 | 2 |
| Content Discovery | 15 | 0 | 1 |
| Content Management | 10 | 0 | 0 |

That is with `OCI_AUTOMATIC_CROSSMOUNT=0`, which declares what this registry does (a mount with no `from` mounts
nothing). With the variable unset, as the suite runs by default, Push is 26 passed and 3 skipped. The specs the suite
skips, none of them for something this registry lacks:

- *Pull: Get tag name from environment*: only runs when `OCI_TAG_NAME` is set (pull without push).
- *Content Discovery: Populate registry with test tags (no push)*: only runs when push is off.
- *Push: Cross-mounting of nonexistent blob should yield session id*: only runs when the mount before it was answered
  202; this registry mounted it (201).
- *Push: Cross-mounting without from, and automatic content discovery enabled should return a 201*: only runs with
  `OCI_AUTOMATIC_CROSSMOUNT=1`. It would fail here: this registry does not search other repositories for a blob.
- (variable unset only) *... automatic content discovery disabled should return a 202*.

**skopeo 1.25.1** (`quay.io/skopeo/stable`): `copy --all` of `docker://alpine:3.20` (an index and the 16
manifests it lists, 17 manifest pushes in all) into the registry; `inspect --raw` by tag and by digest returned the upstream index
byte for byte (`sha256:d9e853e8...`); `inspect`; `copy --all` back out to an `oci:` directory, whose index digest is
the one that went in and whose every blob hashes to its name; `list-tags`; `delete` by tag (skopeo resolves the tag
and deletes by digest), after which the tag does not resolve.

**crane** (`gcr.io/go-containerregistry/crane`, `v0.0.0-20261125222725-c2b85492d37d`), with `--insecure`: `pull` of
one platform to a tarball, `push` of the tarball to another repository, `ls`, `catalog`, `digest`, `manifest`,
`validate --remote`, `copy` to a third repository (the server's log shows both blobs mounted with
`POST ...?from=crane%2Fapp&mount=...` answered 201 and nothing uploaded), `delete` by digest, and the copy intact after.

**doze's own client**: `examples/pull_with_doze_oci.rs` uses `doze_oci::Puller` over a `TcpStream` to pull
`localhost:<port>/real/alpine:3.20` for the host's platform into a second `BlobStore` and verifies every blob.

What the clients sent, so what is now known to work with them: uploads as `POST`, one `PATCH`, `PUT ?digest=`
(the server's log records methods, paths and statuses, not headers, so which of them framed the body with chunked
transfer encoding and which sent `Content-Range` was not recorded; the suite's out-of-order chunks got their 416); relative `Location` headers; the
`0-0` range of an empty session; percent-encoded digests and repository names in queries; `HEAD` before every blob;
manifests by tag and by digest with the clients' own `Accept` lists; `tags/list?n=1000` and `_catalog?n=1000`.

**The one bug they found:** a mount with no `from` answered 201 when the target repository already had the blob; the
suite (with `OCI_AUTOMATIC_CROSSMOUNT=0`) expects 202. Fixed: no `from`, no mount. Regression test:
`a_blob_is_mounted_from_another_repository` in `tests/push_pull.rs`.

## Decisions the spec leaves open

- **`MANIFEST_BLOB_UNKNOWN` is a 400.** The spec names the code and no status (its endpoint table lists 404 among the
  failures of a manifest `PUT`). The reference registry answers 400.
- **A missing `subject` is accepted** (the spec requires it); missing config, layers and index entries are refused.
  Blobs and child manifests must be in the *same repository*, not merely in the store.
- **An empty upload's `Range` is `0-0`**, which is also what one byte looks like. The spec's `0-<end>` form cannot say
  "nothing yet"; the reference registry sends `0-0` too.
- **Out-of-order chunk: 416** with `Range`, `Location` and `Docker-Upload-UUID`, and an error body with the code
  `RANGE_INVALID`. The spec requires the 416 and names no code for it; `RANGE_INVALID` is not in the spec's table (the
  task asked for it).
- **`Content-Range` on a chunk** is `<start>-<end>` as the spec says; `bytes <start>-<end>` and a `/total` suffix are let
  through as well.
- **A finish with a wrong digest removes the session** (the reference registry cancels the upload). A finish with a
  missing or malformed digest leaves the session to be finished properly.
- **`Accept` on a manifest `GET`.** The spec does not say. No `Accept`, `*/*`, `application/*` or the stored type: 200.
  Otherwise 404 `MANIFEST_UNKNOWN` if the stored manifest is an OCI type (as the reference registry does), and 406 with
  the same code if it is a Docker type (the reference registry would convert to schema 1; this one cannot).
- **Deleting a manifest by digest removes the tags that point at it** (first), so no tag is ever left dangling.
  Deleting a tag removes only the tag. Deleting a blob removes one repository's link. All answer 202; bytes go only in
  garbage collection.
- **Tags and the catalog are sorted case-insensitively** (the spec's "lexical order (i.e. case-insensitive alphanumeric
  order)"), with the exact bytes breaking ties. With no `n` the whole list is returned; `n=0` is an empty list with no
  `Link`. A bad `n` is 400 `PAGINATION_NUMBER_INVALID` (the reference registry's code; not in the spec's table).
- **Referrers never answer 404**, also for a repository that does not exist (the spec: "MUST NOT return a 404"). The
  list is not paged: it is always one index.
- **Too many upload sessions: 429 `TOOMANYREQUESTS`.** A second request for a session another request is using: 409
  `BLOB_UPLOAD_INVALID` (invented; the spec has nothing for it).
- **Over a size limit: 413**, with `SIZE_INVALID` for a blob and `MANIFEST_INVALID` for a manifest. The spec asks for the
  413 on manifests and names no code. `SIZE_INVALID` with 400 is used for a body whose length is not what
  `Content-Length` or `Content-Range` said.
- **A path or query over the limit: 414; headers over the limit: 431; an unknown path: 404; a known path with another
  method: 405**; all with the code `UNSUPPORTED`, for want of a better one.
- **A bad reference** on a manifest `PUT` is 400 `MANIFEST_INVALID` (400 `DIGEST_INVALID` if it has a colon); on
  `GET`/`HEAD`/`DELETE` a bad tag is 404 `MANIFEST_UNKNOWN`.
- **A repository that does not exist**: `tags/list` and a manifest by tag answer 404 `NAME_UNKNOWN`; a blob answers 404
  `BLOB_UNKNOWN` and a manifest by digest 404 `MANIFEST_UNKNOWN`.
- **A mount with no `from`** mounts nothing and starts an upload session (202), also when the target repository already
  has the blob: the conformance suite expects that of a registry without "automatic content discovery". A mount whose
  digest is malformed is 400 `DIGEST_INVALID` rather than a fall back to an upload.
- **`Location` headers are relative** (`/v2/...`). The transport may make them absolute.
- **`+` in a query is a plus**, not a space, so `artifactType=application/x+json` works unencoded.
- **Foreign layers (`urls`) and schema 1 manifests are refused.** Layers of any media type are accepted, under the
  OCI and the Docker manifest types alike. A manifest whose own `mediaType` is not one of the four manifest types is
  refused even with no `Content-Type`.
- **A descriptor's `size` is not compared** with the size of the blob it names.
- **A chunked upload is written once.** Finishing renames the session's file into the blob store
  (`BlobStore::check_staged` and `adopt`); the session records the digest it is `finishing` as before the file moves,
  so a finish cut short between the rename and the link is completed by the next `PUT` or the next opening of the
  registry, and garbage collection keeps such a blob while its session lives. A repeated `PUT` on such a session with
  a *different* digest is 400 `DIGEST_INVALID` and ends the session; a `PATCH` on it is 400 `BLOB_UPLOAD_INVALID`.
  A blob pushed whole in one `POST` is streamed straight into the store, as before.
- **Session ids** are sha256 of the time, the process id, a counter and a per-process random seed from the standard
  library, cut to the shape of a UUID. They are unique; they are not a secret to build access control on.

## Not done

- No authentication, no `WWW-Authenticate`, no `UNAUTHORIZED`/`DENIED`: the transport or the ECR face owns that.
  For tests of a client there is a guard behind the feature `test-auth` (`src/testauth.rs`): Basic, Bearer with a
  token endpoint (`GET` and the OAuth form, refresh tokens, tokens that expire and carry a scope), and 429 on demand.
  No shipped program is built with it; the `serve` example is, and takes `--auth`, `--account`, `--tls`. Its tokens
  are predictable on purpose and it checks no signature: it is not a way to protect a registry.
- No `OCI-Chunk-Min-Length`, no `ETag`/conditional requests, no `OCI-Tag` or `?digest=` extras on a manifest `PUT`
  (later than v1.1.0), no referrers tag-schema fallback (the API itself is served), no paging of referrers.
- No way to delete a repository, no tag immutability, no non-HTTP API for listing images: the ECR face will need them.
- Deletion cannot be switched off (the spec allows a registry to answer 405).
- One registry per directory. Two processes on one directory are not safe against each other (session ids and the
  metadata lock are per process).

## Not verified

- **docker and containerd themselves** (`docker push`, `docker pull`, buildx, nerdctl). The engine needs the registry
  listed as insecure, or TLS, before it will talk to it; that was not set up. skopeo and crane share libraries with
  much of that ecosystem but are not those clients. oras, cosign and Helm have not been run either, so referrers and
  artifact pushes are covered by the conformance suite and this crate's tests only.
- **The conformance suite with `OCI_AUTOMATIC_CROSSMOUNT=1`** was not run; one spec would fail, by design.
- **What the reference registry does**, wherever this file says it does: written from memory.
- **The 404/406 split on `Accept`**: no real client sent an `Accept` that excluded what was stored.
- **Large blobs.** The largest blob a real client pushed was alpine's layer (about 4 MB). Multi-gigabyte layers, slow
  clients and uploads in several `PATCH`es from a real client (all of these sent one) are untested outside `SimFs`.
- **The real disk under faults.** `RealFs` has now carried the registry through the runs above on macOS (APFS), but
  crashes and power cuts are only simulated. Linux and Windows have not run it at all; on Windows, removing a blob
  that a download still has open (garbage collection during a `GET`) is untested. A sha512 link name is 135 bytes.
- **`examples/serve.rs` is a test rig.** It has no TLS, no limit on connections, and a fixed 120 second read timeout.
- **The race the lock is for.** `pushes_from_many_threads_and_a_collector_leave_the_registry_whole` runs pushes against
  a collector that is sweeping the same digests, and passes, but it cannot show that the interleaving it is meant to
  catch (a collection between the store taking a blob and the repository linking it) happened in any given run. The
  argument in `gc.rs` is by construction, not by exhaustive test.
- **Garbage collection with a real client mid-push** has not been tried.
- **Two requests on one upload session at once** (the 409) has no test.
- **Time going backwards.** Ages are computed with saturating arithmetic from the injected clock; a clock that jumps
  back makes sessions and links look younger, never older. Not tested.

## Large and many-chunk uploads from a real client (2026-11-28)

Run by hand with regclient's `regctl` (image `ghcr.io/regclient/regctl:alpine`) against `examples/serve.rs`:

- A 2.5 GiB blob of random bytes pushed in 640 chunks of 4 MiB (`--blob-chunk 4194304`): 20 s up, 9 s down, the
  bytes read back hash to what was sent.
- The whole of `postgres:16` (16 platforms, 153 blobs) copied in 4 MiB chunks from Docker Hub, and then six times
  from one instance of this registry to another in 1 MiB chunks: about 7,400 chunk requests, the index digest equal
  to Docker Hub's every time, no upload session left behind.

**A bug this found.** regclient sometimes gives a chunk up half-sent and sends it again at once. The first request
still held the upload session until the server saw its connection close, so the second was answered 409 on the spot.
The client then asked where the upload stood and, for an upload with nothing in it yet, read our `Range: 0-0` as
"one byte received", resent from byte 1 and was refused with 416 until it gave up: one image copy in four failed.
A request for a session another request holds now waits for it (`Config::session_wait_ms`, 10 s by default) before
answering 409. With that, no 409 or 416 was seen in eight further copies.

Not changed: an empty upload still reports `Range: 0-0`, which is what the reference registry sends and what the
conformance suite accepts, though it cannot be told from "one byte". Not verified: uploads over 2.5 GiB; a client
that really does send two chunks of one upload at the same time.
