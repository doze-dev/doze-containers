//! Image builds. BuildKit builds (`docker build` on a current CLI) are relayed to a BuildKit the engine runs as a
//! container of its own (`kit`); `classic` is Moby's legacy builder, for `DOCKER_BUILDKIT=0` and the clients
//! without buildx, which send `POST /build`.

pub mod classic;
pub mod kit;
