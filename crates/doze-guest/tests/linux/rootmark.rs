//! `/.dockerenv`, by which programs tell that they are in a container: there from the first moment, the image's or
//! the user's own left alone, and not among what the container changed.

use doze_containers_proto::guest::{Change, ChangeKind, Op};
use doze_runspec::{ContainerRequest, Mount};

use crate::{Agent, request, rootfs};

const SHOW: &str = "stat -c '%F %a %u:%g' /.dockerenv";

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_container_has_an_empty_dockerenv_that_is_no_change_of_its_own() {
    let mut agent = Agent::start("rootmark");
    let empty = "regular empty file 755 0:0\n";
    agent.prepare("c");
    let stdio = agent.begin("c", &request(SHOW)).unwrap();
    assert_eq!(agent.wait(&stdio).1, empty);
    assert_eq!(agent.client.changes("c", false).unwrap(), Vec::new());

    // Written over: modified, as Docker says of a file its init layer has.
    let stdio = agent
        .begin("c", &request("echo mine > /.dockerenv"))
        .unwrap();
    assert_eq!(agent.wait(&stdio).0.code, 0);
    let modified = Change {
        path: "/.dockerenv".into(),
        kind: ChangeKind::Modified,
    };
    assert_eq!(agent.client.changes("c", false).unwrap(), [modified]);

    // Removed by the container: not made again.
    let stdio = agent.begin("c", &request("rm /.dockerenv")).unwrap();
    assert_eq!(agent.wait(&stdio).0.code, 0);
    let stdio = agent.begin("c", &request("ls /.dockerenv")).unwrap();
    assert_ne!(agent.wait(&stdio).0.code, 0);
    agent.release("c");

    // A root nothing may write to.
    agent.prepare_layers("ro", &[rootfs()], true).unwrap();
    let read_only = ContainerRequest {
        read_only_rootfs: true,
        ..request(SHOW)
    };
    let stdio = agent.begin("ro", &read_only).unwrap();
    assert_eq!(agent.wait(&stdio).1, empty);
    agent.release("ro");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn the_images_and_the_users_own_dockerenv_are_left_alone() {
    let mut agent = Agent::start("rootmark-own");
    let layer = std::path::PathBuf::from("/run/doze-guest-test/rootmark-layer");
    std::fs::create_dir_all(&layer).unwrap();
    std::fs::write(layer.join(".dockerenv"), "the image's\n").unwrap();
    let layers = [rootfs(), layer.to_string_lossy().into_owned()];
    agent.prepare_layers("image", &layers, false).unwrap();
    let stdio = agent.begin("image", &request("cat /.dockerenv")).unwrap();
    assert_eq!(agent.wait(&stdio).1, "the image's\n");
    agent.release("image");

    let source = layer.join("users");
    std::fs::write(&source, "the user's\n").unwrap();
    let bound = ContainerRequest {
        mounts: vec![Mount::Bind {
            source: source.to_string_lossy().into_owned(),
            target: "/.dockerenv".into(),
            read_only: true,
            propagation: None,
        }],
        ..request("cat /.dockerenv")
    };
    assert_eq!(agent.run("user", &bound).1, "the user's\n");
    agent.call(Op::Shutdown).unwrap();
    std::fs::remove_dir_all(&layer).unwrap();
}
