# Docker's API specification

`swagger.yaml` is the Docker Engine API's own specification (Swagger 2.0), `api/swagger.yaml` of the Moby project
(`moby/moby`, Apache-2.0), kept verbatim: nothing here is edited.

| | |
|---|---|
| API version | 1.54 (`basePath: "/v1.54"`), the newest the engine serves (`Supported::DEFAULT.max`) |
| tag | `api/v1.54.2` (commit `6cbde19f7b9f0498b4e0b26bae4b88b6c77abcbe`) |
| same file at | `docker-v29.5.2`, the engine the S2 capture was made against (byte for byte) |
| fetched | 2026-12-14, `https://raw.githubusercontent.com/moby/moby/api/v1.54.2/api/swagger.yaml` |
| sha256 | `bf64312d8f900bf35a2319a5d617505ba56d662e92a5a67cb62da7653c55f388` |

Every path and method in it is one operation: 107. Each has a row in the router (`src/route/table.rs`), which
`tests/spec.rs` checks, and that test keeps `answers.tsv` (what each row answers) in step with the table.
`host-options.tsv` is what the engine does with each option of a container; `doze-containers`' tests hold it to that.
`bun tools/compat/generate.ts` turns the specification, `answers.tsv`, `host-options.tsv` and
`docs/port/containers/compatibility-notes.toml` into `docs/port/containers/COMPATIBILITY.md`, and refuses a file
whose sha256 is not the one pinned in the notes.

To move to a newer API version: fetch `api/swagger.yaml` at the newer `api/vX.Y.Z` tag, put its tag, commit and
sha256 here and in the notes' `[spec]`, run `cargo test -p doze-dockerapi --test spec` (it names each new operation
without a row), give each one an answer, then `DOZE_WRITE_ANSWERS=1 cargo test -p doze-dockerapi --test spec` and
`bun tools/compat/generate.ts`. Raising `Supported::DEFAULT.max` is a separate decision: the bodies follow 1.54.
