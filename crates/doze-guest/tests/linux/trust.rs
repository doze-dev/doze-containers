//! A container that trusts the doze root (doze-runspec `RunPlan::trusting`; the engine turns it on with the label
//! `dev.doze.ca=true`): the root alone and the system bundle are there, read-only, the bundle ends with the root
//! after whatever roots the image had, and the variables point at them. Its release leaves nothing behind, in the
//! VM and on a host: the two generated files go with the container's folder.

use std::path::Path;
use std::time::{Duration, Instant};

use doze_runspec::ContainerRequest;

use crate::{Agent, lines, shell};

/// Not a real certificate: the agent copies text, it does not parse it.
const ROOT: &str =
    "-----BEGIN CERTIFICATE-----\nZG96ZS1yb290LWZvci1hLXRlc3Q=\n-----END CERTIFICATE-----\n";

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_trusting_container_has_the_root_in_its_store_and_its_variables() {
    let mut agent = Agent::start("trust");
    trusts_and_leaves_nothing(&mut agent, &Agent::data("trust"));
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn on_a_host_a_released_trusting_container_leaves_nothing() {
    let data = Agent::data("trust-host");
    std::fs::create_dir_all(&data).unwrap();
    let mut agent = Agent::start_wrapped("trust-host", &data, &[], &["--host"]);
    trusts_and_leaves_nothing(&mut agent, &data);
    agent.shutdown();
}

/// Runs a trusting container, checks what it saw, releases it and checks that its folder in the agent's state
/// and its writable layer on the data disk are gone (on a host the release finishes on a thread of its own).
fn trusts_and_leaves_nothing(agent: &mut Agent, data: &Path) {
    // What the image's own bundle holds, from a container that does not trust the root.
    let own = agent.sh(
        "plain",
        "grep -c 'BEGIN CERTIFICATE' /etc/ssl/certs/ca-certificates.crt 2>/dev/null || echo 0; echo \"[$SSL_CERT_FILE]\"",
        ContainerRequest::default(),
    );
    let own_lines = lines(&own);
    let before: usize = own_lines[0].parse().unwrap();
    assert_eq!(
        own_lines[1], "[]",
        "a plain container is not touched: {own}"
    );

    let script = "cat /usr/local/share/ca-certificates/doze.crt; \
        grep -c 'BEGIN CERTIFICATE' /etc/ssl/certs/ca-certificates.crt; \
        tail -n 3 /etc/ssl/certs/ca-certificates.crt; \
        echo \"$SSL_CERT_FILE $REQUESTS_CA_BUNDLE $NODE_EXTRA_CA_CERTS\"; \
        (echo x > /etc/ssl/certs/ca-certificates.crt) 2>/dev/null; echo $?";
    agent.prepare("trusting");
    let request = ContainerRequest {
        command: Some(shell(script)),
        ..ContainerRequest::default()
    };
    let plan = agent.spec("trusting", &request).trusting(ROOT);
    let stdio = agent.ticket();
    agent
        .client
        .start("trusting", plan, &stdio)
        .unwrap_or_else(|fault| panic!("start: {}", fault.message));
    let (exit, out, err) = agent.wait(&stdio);
    agent.release("trusting");
    let folder = agent.state.join("c/trusting");
    let layer = data.join("containers/trusting");
    let deadline = Instant::now() + Duration::from_secs(10);
    while (folder.exists() || layer.exists()) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !folder.exists(),
        "a released trusting container leaves no folder in the agent's state: {:?}",
        std::fs::read_dir(folder.join("etc"))
            .map(|d| d.flatten().map(|e| e.file_name()).collect::<Vec<_>>())
    );
    assert!(
        !layer.exists(),
        "a released trusting container leaves no writable layer on the data disk"
    );
    assert_eq!(exit.code, 0, "stdout {out}\nstderr {err}");
    let got = lines(&out);
    assert_eq!(got[..3].join("\n") + "\n", ROOT, "the root alone: {out}");
    assert_eq!(
        got[3],
        (before + 1).to_string(),
        "the image's roots and the doze root: {out}"
    );
    assert_eq!(
        got[4..7].join("\n") + "\n",
        ROOT,
        "the root last in the bundle: {out}"
    );
    assert_eq!(
        got[7],
        "/etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt /usr/local/share/ca-certificates/doze.crt",
        "{out}"
    );
    assert_ne!(got[8], "0", "the bundle is read-only: {out}");
}
