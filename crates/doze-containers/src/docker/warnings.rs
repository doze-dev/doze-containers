//! What a Docker client is told at create (`Warnings`, which `docker run` prints): what was asked for and does nothing, or
//! may not mean what it looks like. The container is made all the same.

use doze_containers_proto::labels;
use doze_dockerapi::body::ContainerCreateRequest;

/// The most seconds a container may be given to become ready: a bare number up to this may have been meant as seconds.
const SECONDS_MOST: u64 = 3600;

/// The warnings of one create.
pub(super) fn of(body: &ContainerCreateRequest) -> Vec<String> {
    let mut said = Vec::new();
    if !body.host_config.device_requests.is_empty() {
        said.push(
            "This engine gives a container no graphics card and no other device: --gpus is accepted and does nothing."
                .to_owned(),
        );
    }
    let within = body.config.labels.get(labels::READY_WITHIN);
    let bare = within.and_then(|v| v.trim().parse::<u64>().ok());
    if let Some(n) = bare.filter(|n| *n <= SECONDS_MOST) {
        let label = labels::READY_WITHIN;
        said.push(format!(
            "{label}={n} is {n} milliseconds: write {label}={n}s for seconds, or {label}={n}ms to say so."
        ));
    }
    said
}
