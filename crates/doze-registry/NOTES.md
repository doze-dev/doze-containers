# doze-registry: notes

What this crate decided where the spec is silent, what it leaves out, and what nobody has checked against a real client.
The spec is the OCI Distribution Spec v1.1.0 (`spec.md` at that tag), read while writing this; "the reference registry"
is distribution/distribution, whose behaviour is quoted here from memory, not from a run.

## Tested here

Everything in `tests/` runs against the simulated disk, with a test client that sends the requests the spec describes.
No real client (docker, containerd, skopeo, crane, oras) and no conformance suite has been run against this crate: it
has no listener yet. The tests are organised by the conformance categories (pull, push, content discovery, content
management) but they are this crate's own tests, not the OCI conformance tests. **No conformance is claimed.**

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
- **A mount with no `from`** succeeds only if the target repository already links the blob; it never searches other
  repositories. A mount whose digest is malformed is 400 `DIGEST_INVALID` rather than a fall back to an upload.
- **`Location` headers are relative** (`/v2/...`). The transport may make them absolute.
- **`+` in a query is a plus**, not a space, so `artifactType=application/x+json` works unencoded.
- **Foreign layers (`urls`) and schema 1 manifests are refused**, because `doze_oci::Manifest::parse` refuses them.
- **A descriptor's `size` is not compared** with the size of the blob it names.
- **Session ids** are sha256 of the time, the process id, a counter and a per-process random seed from the standard
  library, cut to the shape of a UUID. They are unique; they are not a secret to build access control on.

## Not done

- No authentication, no `WWW-Authenticate`, no `UNAUTHORIZED`/`DENIED`: the transport or the ECR face owns that.
- No `OCI-Chunk-Min-Length`, no `ETag`/conditional requests, no `OCI-Tag` or `?digest=` extras on a manifest `PUT`
  (later than v1.1.0), no referrers tag-schema fallback (the API itself is served), no paging of referrers.
- No way to delete a repository, no tag immutability, no non-HTTP API for listing images: the ECR face will need them.
- Deletion cannot be switched off (the spec allows a registry to answer 405).
- An upload's bytes are written twice: once into the session's file and once more into the blob store when it is
  finished, because `doze_oci::BlobStore` can only take a blob from a reader (see "doze-oci gaps" in the report).
- One registry per directory. Two processes on one directory are not safe against each other (session ids and the
  metadata lock are per process).

## Not verified

- **Against any real client.** Not docker, containerd, skopeo, crane, oras or buildx. In particular: that docker accepts
  relative `Location` headers from this registry, the `0-0` range of an empty session, and the exact headers it needs
  on each step.
- **Against the OCI conformance suite.**
- **What the reference registry does**, wherever this file says it does: written from memory.
- **The 404/406 split on `Accept`**, and whether any client depends on either.
- **Whether a 400 for `MANIFEST_BLOB_UNKNOWN`** is what clients expect (the spec's table suggests 404).
- **The real disk.** Every test runs on `SimFs`. `RealFs` has not been under this crate: file-name lengths (a sha512
  link name is 135 bytes), and on Windows, removing a blob that a download still has open (garbage collection during a
  `GET`), are untested.
- **The race the lock is for.** `pushes_from_many_threads_and_a_collector_leave_the_registry_whole` runs pushes against
  a collector that is sweeping the same digests, and passes, but it cannot show that the interleaving it is meant to
  catch (a collection between the store taking a blob and the repository linking it) happened in any given run. The
  argument in `gc.rs` is by construction, not by exhaustive test.
- **Two requests on one upload session at once** (the 409) has no test.
- **Sorting of tags with non-ASCII**: tags cannot contain any, so only ASCII case folding is done.
- **Time going backwards.** Ages are computed with saturating arithmetic from the injected clock; a clock that jumps
  back makes sessions and links look younger, never older. Not tested.
