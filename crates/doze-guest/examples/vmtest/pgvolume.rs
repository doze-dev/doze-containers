//! postgres with its data directory on a named volume: across containers, and across a power cut.

use std::time::{Duration, Instant};

use doze_containers_proto::guest::Op;
use doze_containers_proto::{ErrorCode, StreamTicket};
use doze_runspec::ContainerRequest;

use crate::scenarios::{Tally, signal, start};
use crate::servers::server_ready;
use crate::volumes::{DISK, volume, volumes};
use crate::{Image, Vm, command, shell};

fn exec(
    vm: &mut Vm,
    container: &str,
    image: &Image,
    request: &ContainerRequest,
) -> (i32, String, String) {
    let plan = vm.spec(container, image, request);
    let stdio = vm
        .exec(container, plan)
        .unwrap_or_else(|fault| panic!("exec in {container}: {}", fault.message));
    let exit = vm.client.wait_exit(&stdio).unwrap();
    (
        exit.code,
        vm.client.stdout(&stdio),
        vm.client.stderr(&stdio),
    )
}

fn psql(vm: &mut Vm, container: &str, image: &Image, sql: &str) -> String {
    let query = ContainerRequest {
        entrypoint: Some(vec![String::new()]),
        ..command(&["psql", "-U", "postgres", "-Atc", sql])
    };
    let (code, out, err) = exec(vm, container, image, &query);
    assert_eq!(code, 0, "{sql}: {err}");
    out
}

fn postgres_request() -> ContainerRequest {
    ContainerRequest {
        env: vec!["POSTGRES_PASSWORD=doze".into()],
        mounts: vec![volume("pgdata", "/var/lib/postgresql/data")],
        ..ContainerRequest::default()
    }
}

fn start_postgres(vm: &mut Vm, container: &str, image: &Image) -> StreamTicket {
    let server = start(vm, container, image, &postgres_request());
    if let Err(fault) = vm.client.wait_output(&server, server_ready) {
        panic!(
            "postgres did not come up: {}\n{}",
            fault.message,
            vm.client.stderr(&server)
        );
    }
    server
}

fn stop_postgres(vm: &mut Vm, container: &str, server: &StreamTicket) -> i32 {
    signal(vm, container, 2, false);
    let code = vm.client.wait_exit(server).unwrap().code;
    vm.release(container);
    code
}

/// postgres with its data directory on a named volume: a row written by one container is there for the next.
pub(crate) fn postgres_keeps_its_data(vm: &mut Vm, image: &Image, t: &mut Tally) {
    let first = start_postgres(vm, "pg1", image);
    psql(
        vm,
        "pg1",
        image,
        "create table kept (n int primary key); insert into kept values (42)",
    );
    t.check(
        "postgres on a named volume: initdb, a table, a row, a clean stop",
        stop_postgres(vm, "pg1", &first) == 0,
        (),
    );
    let second = start_postgres(vm, "pg2", image);
    let skipped = vm
        .client
        .stdout(&second)
        .contains("Skipping initialization");
    let row = psql(vm, "pg2", image, "select n from kept");
    t.check(
        "a NEW container on the same volume finds the database and the row",
        skipped && row == "42\n",
        (&row, skipped),
    );
    let (listed, _, _) = volumes(vm, true);
    let pgdata = listed.iter().find(|v| v.name == "pgdata").unwrap();
    t.check(
        "the volume is listed with its size and who uses it",
        pgdata.used_by == ["pg2"] && pgdata.bytes.unwrap() > 20 << 20 && pgdata.complete,
        pgdata,
    );
    let refused = vm
        .call(Op::VolumeRemove {
            name: "pgdata".into(),
        })
        .unwrap_err();
    t.check(
        "a mounted volume cannot be removed",
        refused.code == ErrorCode::Conflict
            && refused.message == "remove pgdata: volume is in use - [pg2]",
        &refused,
    );
    stop_postgres(vm, "pg2", &second);
}

/// Committed rows, an open transaction and heavy writing, and then the power goes.
pub(crate) fn power_cut_mid_transaction(mut vm: Vm, image: &Image, t: &mut Tally) {
    let _server = start_postgres(&mut vm, "pg3", image);
    psql(
        &mut vm,
        "pg3",
        image,
        "insert into kept select generate_series(1000, 1999)",
    );
    // A transaction that never commits, held open on a connection of its own.
    let open = ContainerRequest {
        entrypoint: Some(vec![String::new()]),
        open_stdin: true,
        ..command(&["psql", "-U", "postgres"])
    };
    let plan = vm.spec("pg3", image, &open);
    let session = vm.exec("pg3", plan).unwrap();
    vm.client
        .input(
            &session,
            b"begin; insert into kept values (-1); select 'in-transaction';\n",
        )
        .unwrap();
    vm.client
        .wait_output(&session, |o| {
            o.stdout.windows(14).any(|w| w == b"in-transaction")
        })
        .unwrap();
    // And heavy writing to the same disk: more committed rows in a loop, and a file being written flat out.
    let writer = ContainerRequest {
        entrypoint: Some(vec![String::new()]),
        ..shell("dd if=/dev/urandom of=/var/lib/postgresql/data/junk bs=1M count=2000 2>/dev/null")
    };
    let plan = vm.spec("pg3", image, &writer);
    vm.exec("pg3", plan).unwrap();
    let mut committed = 1001;
    let until = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < until {
        psql(
            &mut vm,
            "pg3",
            image,
            &format!("insert into kept values ({})", 100_000 + committed),
        );
        committed += 1;
    }
    vm.power_cut();
    println!(
        "    power cut with {committed} rows committed, one transaction open, and a file being written"
    );
    t.check("(the VM's process was killed)", true, ());
    let _ = committed_after(image, committed, t);
}

/// Boots again on the same disk and counts what postgres has after its own recovery.
pub(crate) fn committed_after(image: &Image, committed: u32, t: &mut Tally) -> Vm {
    let disk = DISK.with(|d| d.borrow().clone()).unwrap();
    let mut vm = Vm::boot_with(&[image], 1024, std::slice::from_ref(&disk.1));
    t.check(
        "after the cut the agent mounts the disk again (the journal is replayed) and is ready",
        vm.capabilities.features.iter().any(|f| f == "data-disk"),
        &vm.capabilities.features,
    );
    let server = start_postgres(&mut vm, "pg4", image);
    let recovered = vm
        .client
        .stderr(&server)
        .contains("automatic recovery in progress");
    let count = psql(
        &mut vm,
        "pg4",
        image,
        "select count(*), count(*) filter (where n = -1) from kept",
    );
    t.check(
        "postgres recovers: every committed row is there, the open transaction's is not",
        recovered && count == format!("{committed}|0\n"),
        (&count, recovered),
    );
    stop_postgres(&mut vm, "pg4", &server);
    vm
}
