//! The two real servers: node through its entrypoint, and postgres through its own (initdb, then the server).

use doze_containers_proto::guest::Op;
use doze_runspec::ContainerRequest;

use crate::scenarios::{Tally, signal, start, stats};
use crate::{Image, Vm, command};

pub(crate) fn node(vm: &mut Vm, image: &Image, t: &mut Tally) {
    println!("node:22-slim (5 layers, the image's entrypoint)");
    let script = "console.log('node', process.version, process.arch, [1,2,3].map(x => x * 2), require('fs').readdirSync('/usr/local/lib/node_modules'), process.pid)";
    let (exit, out, err) = vm.run("n-1", image, &command(&["node", "-e", script]));
    t.check(
        "node runs through docker-entrypoint.sh",
        exit.code == 0 && out == "node v22.23.5 arm64 [ 2, 4, 6 ] [ 'corepack', 'npm' ] 1\n",
        (&out, &err),
    );
    vm.call(Op::Prepare {
        container: "n-ro".into(),
        layers: image
            .layers
            .iter()
            .map(
                |(serial, _)| doze_containers_proto::guest::LayerSource::Device {
                    device: serial.clone(),
                },
            )
            .collect(),
        read_only: true,
    })
    .unwrap();
    let spec = vm.spec(
        "n-ro",
        image,
        &command(&[
            "node",
            "-e",
            "try { require('fs').writeFileSync('/x', '') } catch (e) { console.log(e.code) }",
        ]),
    );
    let stdio = vm.start("n-ro", spec).unwrap();
    let exit = vm.client.wait_exit(&stdio).unwrap();
    t.check(
        "prepared read-only: the program cannot write to the root",
        exit.code == 0 && vm.client.stdout(&stdio) == "EROFS\n",
        vm.client.stdout(&stdio),
    );
    vm.release("n-ro");
}

pub(crate) fn postgres(vm: &mut Vm, image: &Image, t: &mut Tally) {
    println!("postgres:16 (13 layers, the image's entrypoint: initdb, then the server)");
    let request = ContainerRequest {
        env: vec!["POSTGRES_PASSWORD=doze".into()],
        ..ContainerRequest::default()
    };
    let begun = std::time::Instant::now();
    let server = start(vm, "pg", image, &request);
    let ready = server_ready;
    if let Err(fault) = vm.client.wait_output(&server, ready) {
        panic!(
            "postgres did not come up: {}\n{}\n{}",
            fault.message,
            vm.client.stdout(&server),
            vm.client.stderr(&server)
        );
    }
    println!(
        "    initdb and the server ready {:?} after start",
        begun.elapsed()
    );
    let query = ContainerRequest {
        entrypoint: Some(vec![String::new()]),
        ..command(&["psql", "-U", "postgres", "-Atc", "select version(), 6*7"])
    };
    let spec = vm.spec("pg", image, &query);
    let psql = vm.exec("pg", spec).unwrap();
    let exit = vm.client.wait_exit(&psql).unwrap();
    let out = vm.client.stdout(&psql);
    t.check(
        "a query through exec: 6*7",
        exit.code == 0 && out.starts_with("PostgreSQL 16.") && out.trim_end().ends_with("|42"),
        (&out, vm.client.stderr(&psql)),
    );
    let pids = stats(vm, "pg").pids;
    t.check("the server's processes are in its cgroup", pids >= 6, pids);
    // The image's stop signal (SIGINT: a fast shutdown), as `docker stop` would send.
    let stop = i32::from(vm.spec("pg", image, &request).process.stop_signal.number());
    signal(vm, "pg", stop, false);
    let exit = vm.client.wait_exit(&server).unwrap();
    t.check(
        "the image's stop signal shuts the server down cleanly: exit 0",
        stop == 2
            && exit.code == 0
            && vm
                .client
                .stderr(&server)
                .contains("database system is shut down"),
        exit,
    );
    vm.release("pg");
}

/// Whether postgres's log says the real server is up. The entrypoint runs a first server on the unix socket
/// only, for its setup (when the data directory is new); the one that listens on TCP is the real one.
pub(crate) fn server_ready(o: &doze_guest::client::Output) -> bool {
    let log = String::from_utf8_lossy(&o.stderr);
    log.split("listening on IPv4 address")
        .nth(1)
        .is_some_and(|rest| rest.contains("database system is ready to accept connections"))
}
