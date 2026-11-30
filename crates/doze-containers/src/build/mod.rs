//! Image builds the engine runs itself. BuildKit builds go to a BuildKit in a container (buildx's
//! `docker-container` driver); `classic` is Moby's legacy builder, for `DOCKER_BUILDKIT=0` and the clients that
//! send `POST /build` without a session.

pub mod classic;
