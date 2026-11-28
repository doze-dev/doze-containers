use std::time::{Duration, Instant};

use doze_runspec::ContainerRequest;

use crate::{Image, Vm, command, images};

/// "what: median, worst, best" in milliseconds, to three places.
pub(crate) fn summary(what: &str, samples: &mut [Duration]) -> String {
    samples.sort();
    let ms = |d: &Duration| d.as_secs_f64() * 1000.0;
    let median = (ms(&samples[(samples.len() - 1) / 2]) + ms(&samples[samples.len() / 2])) / 2.0;
    format!(
        "{what}: median {median:.3} ms, worst {:.3} ms, best {:.3} ms",
        ms(samples.last().unwrap()),
        ms(&samples[0])
    )
}

fn report(what: &str, mut samples: Vec<Duration>) {
    let in_order: Vec<String> = samples
        .iter()
        .map(|d| format!("{:.0}", d.as_secs_f64() * 1000.0))
        .collect();
    samples.sort();
    let ms = |d: &Duration| d.as_secs_f64() * 1000.0;
    let median = (ms(&samples[samples.len() / 2 - 1]) + ms(&samples[samples.len() / 2])) / 2.0;
    println!(
        "{what}: median {median:.1} ms, worst {:.1} ms, best {:.1} ms  (n={}, in the order run: {})",
        ms(samples.last().unwrap()),
        ms(&samples[0]),
        samples.len(),
        in_order.join(" ")
    );
}

fn boots(what: &str, images: &[&Image]) {
    let mut samples = Vec::new();
    for _ in 0..10 {
        let vm = Vm::boot(images, 1024);
        samples.push(vm.ready_after());
        vm.shutdown();
    }
    report(what, samples);
}

/// Start to first byte of output, and prepare to exit, for 10 fresh containers in one VM.
fn starts(vm: &mut Vm, what: &str, image: &Image, request: &ContainerRequest) {
    let (mut first, mut whole) = (Vec::new(), Vec::new());
    for n in 0..10 {
        let container = format!("b{n}");
        let began = Instant::now();
        vm.prepare(&container, image);
        let spec = vm.spec(&container, image, request);
        let asked = Instant::now();
        let stdio = vm.start(&container, spec).unwrap();
        let exit = vm.client.wait_exit(&stdio).unwrap();
        assert_eq!(exit.code, 0);
        first.push(
            vm.client.output[&stdio.0]
                .first_byte
                .unwrap()
                .duration_since(asked),
        );
        vm.release(&container);
        whole.push(began.elapsed());
    }
    report(&format!("{what}: start to first output"), first);
    report(&format!("{what}: prepare, start, exit, release"), whole);
}

pub(crate) fn run() {
    let all = images();
    let [alpine, node, _] = all.as_slice() else {
        panic!()
    };
    boots("VM start to ready, 1 layer disk", &[alpine]);
    boots(
        "VM start to ready, 19 layer disks",
        &all.iter().collect::<Vec<_>>(),
    );
    let mut vm = Vm::boot(&[alpine, node], 1024);
    // The same start three ways: both filters (the default), the device program alone, and neither.
    let unconfined = |request: ContainerRequest| ContainerRequest {
        security_opts: vec!["seccomp=unconfined".into()],
        ..request
    };
    let privileged = |request: ContainerRequest| ContainerRequest {
        privileged: true,
        ..request
    };
    let echo = || command(&["echo", "hi"]);
    let js = || command(&["node", "-e", "console.log(1)"]);
    for round in 1..=2 {
        println!("round {round}");
        starts(
            &mut vm,
            "alpine `echo hi`, device rules + seccomp (default)",
            alpine,
            &echo(),
        );
        starts(
            &mut vm,
            "alpine `echo hi`, device rules only (seccomp=unconfined)",
            alpine,
            &unconfined(echo()),
        );
        starts(
            &mut vm,
            "alpine `echo hi`, no filters (privileged)",
            alpine,
            &privileged(echo()),
        );
        starts(
            &mut vm,
            "node `console.log`, device rules + seccomp (default)",
            node,
            &js(),
        );
        starts(
            &mut vm,
            "node `console.log`, no filters (privileged)",
            node,
            &privileged(js()),
        );
    }
    vm.shutdown();
}
