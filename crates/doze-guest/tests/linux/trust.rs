//! A container that trusts the doze root (doze-runspec `RunPlan::trusting`; the engine turns it on with the label
//! `dev.doze.ca=true`): the root alone and the system bundle are there, read-only, the bundle ends with the root
//! after whatever roots the image had, and the variables point at them.

use doze_runspec::ContainerRequest;

use crate::{Agent, lines, shell};

/// Not a real certificate: the agent copies text, it does not parse it.
const ROOT: &str =
    "-----BEGIN CERTIFICATE-----\nZG96ZS1yb290LWZvci1hLXRlc3Q=\n-----END CERTIFICATE-----\n";

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_trusting_container_has_the_root_in_its_store_and_its_variables() {
    let mut agent = Agent::start("trust");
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
    agent.shutdown();
}
