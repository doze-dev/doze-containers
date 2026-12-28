//! `engine.settings` and `engine.configure`: what a person sets is checked whole, kept in the one settings file
//! across restarts beside the warm window, and put in force where each setting says (the VM's size at its next
//! start, a range for the next network, the proxy for the next container), without waking or stopping anything.

use std::sync::Arc;

use doze_containers_client::Client;
use doze_containers_proto::ErrorCode;
use doze_containers_proto::control::{
    Answer, Configure, Op, Overlap, Proxy, ProxyMode, SettingsView,
};
use doze_fs::sim::SimFs;
use doze_runspec::net::NetworkRequest;
use doze_runspec::{ContainerRequest, RestartPolicy};

use super::doze::listening;
use super::life::{made, up};
use crate::config::Config;
use crate::engine::{CreateSpec, Engine};
use crate::proxy::{Address, InForce};
use crate::testkit::{IMAGE, World, config, engine as open};
use crate::vmm::VmSize;

fn settings_file(fs: &SimFs) -> String {
    let bytes = doze_fs::fs::read_file(fs, std::path::Path::new("/data/state/settings.json"));
    String::from_utf8(bytes.unwrap().unwrap_or_default()).unwrap()
}

fn refused(engine: &Engine<SimFs>, change: Configure) -> String {
    let before = engine.settings_view();
    let fault = engine.configure(change).unwrap_err();
    assert_eq!(fault.code, ErrorCode::Invalid, "{}", fault.message);
    assert_eq!(engine.settings_view(), before, "a refusal changes nothing");
    fault.message
}

fn manual(http: &str) -> Proxy {
    Proxy {
        mode: ProxyMode::Manual,
        http: Some(http.to_owned()),
        ..Proxy::default()
    }
}

fn corp() -> Option<InForce> {
    Some(InForce {
        http: Address::parse("http://proxy.corp.test:3128").ok(),
        https: Address::parse("http://ana:hunter2@proxy.corp.test:3128").ok(),
        direct: vec![".corp.test".into()],
    })
}

#[test]
fn a_fresh_engine_says_its_own_choices_and_nothing_kept() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = open(&fs, &world, config());
    assert_eq!(
        engine.settings_view(),
        SettingsView {
            memory_auto_mb: 2048,
            memory_host_mb: 16 * 1024,
            cpus_auto: Some(4),
            cpus_host: 8,
            sized: true,
            address_pool: "172.16.0.0/12".into(),
            address_pool_default: "172.16.0.0/12".into(),
            ..SettingsView::default()
        }
    );
    assert_eq!(world.state.lock().unwrap().boots, 0, "asking wakes nothing");
    assert_eq!(settings_file(&fs), "", "and writes nothing");
}

#[test]
fn settings_are_kept_across_a_restart_and_beside_the_warm_window() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = open(&fs, &world, config());
    engine.set_warm(Some(300)).unwrap();
    let change = Configure {
        memory_mb: Some(8192),
        cpus: Some(6),
        proxy: Some(manual("http://proxy.test:3128")),
        mirrors: Some(vec!["https://Mirror.test/".into()]),
        insecure: Some(vec!["reg.test:5000".into()]),
        address_pool: Some("10.200.0.0/16".into()),
    };
    let set = engine.configure(change).unwrap();
    assert_eq!(
        (set.memory_mb, set.cpus, set.address_pool.as_str()),
        (Some(8192), Some(6), "10.200.0.0/16")
    );
    assert_eq!(set.mirrors, ["https://mirror.test"]);
    assert_eq!(
        engine.engine_view().warm_secs,
        Some(300),
        "the window stays"
    );
    // The window set after the rest does not drop the rest, and one field set alone leaves the others.
    engine.set_warm(None).unwrap();
    engine
        .configure(Configure {
            cpus: Some(2),
            ..Configure::default()
        })
        .unwrap();
    assert_eq!(world.state.lock().unwrap().boots, 0, "nothing woke");
    drop(engine);
    let again = open(&fs, &world, config());
    let view = again.settings_view();
    assert_eq!((view.memory_mb, view.cpus), (Some(8192), Some(2)));
    assert_eq!(view.proxy, manual("http://proxy.test:3128"));
    assert_eq!(view.proxy_now.as_deref(), Some("http://proxy.test:3128"));
    assert_eq!(view.insecure, ["reg.test:5000"]);
    assert_eq!(view.mirrors, ["https://mirror.test"]);
    assert_eq!(view.address_pool, "10.200.0.0/16");
    assert_eq!(view.address_pool_default, "172.16.0.0/12");
    assert_eq!(again.engine_view().warm_secs, None, "always, as last set");
    assert!(settings_file(&fs).contains(r#""warm_secs":null"#));
}

#[test]
fn a_settings_file_of_an_older_engine_loads_and_keeps_its_window() {
    let fs = SimFs::new();
    let state = std::path::Path::new("/data/state");
    doze_fs::fs::create_dirs_durably(&fs, state).unwrap();
    doze_fs::fs::write_durably(&fs, &state.join("settings.json"), br#"{"warm_secs":120}"#).unwrap();
    let world = Arc::new(World::default());
    let engine = open(&fs, &world, config());
    assert_eq!(engine.engine_view().warm_secs, Some(120));
    let view = engine.settings_view();
    assert_eq!((view.memory_mb, view.cpus), (None, None));
    engine
        .configure(Configure {
            memory_mb: Some(4096),
            ..Configure::default()
        })
        .unwrap();
    assert_eq!(settings_file(&fs), r#"{"warm_secs":120,"memory_mb":4096}"#);
    // 0 takes a size back: the engine decides again.
    let view = engine
        .configure(Configure {
            memory_mb: Some(0),
            cpus: Some(0),
            ..Configure::default()
        })
        .unwrap();
    assert_eq!((view.memory_mb, view.cpus), (None, None));
    assert_eq!(settings_file(&fs), r#"{"warm_secs":120}"#);
}

#[test]
fn a_size_is_checked_against_the_machine() {
    let (_fs, _world, engine) = up();
    let low = refused(
        &engine,
        Configure {
            memory_mb: Some(1024),
            ..Configure::default()
        },
    );
    assert!(
        low.contains("from 2048 MiB") && low.contains("to 16384 MiB"),
        "{low}"
    );
    let high = refused(
        &engine,
        Configure {
            memory_mb: Some(16385),
            ..Configure::default()
        },
    );
    assert!(high.contains("16385 MiB is not"), "{high}");
    let cores = refused(
        &engine,
        Configure {
            cpus: Some(9),
            ..Configure::default()
        },
    );
    assert!(cores.contains("from 1 to 8 CPUs"), "{cores}");
    // One bad field refuses the whole change: the good one beside it is not kept.
    refused(
        &engine,
        Configure {
            memory_mb: Some(4096),
            cpus: Some(99),
            ..Configure::default()
        },
    );
}

#[test]
fn a_new_size_waits_for_the_vms_next_start_and_nothing_is_restarted() {
    let (_fs, world, engine) = up();
    let id = made(&engine, "web", RestartPolicy::No);
    engine.start(&id).unwrap();
    let before = engine.settings_view();
    assert_eq!(
        (before.memory_now_mb, before.cpus_now),
        (Some(2048), Some(4))
    );
    assert!(!before.restart);
    let set = engine
        .configure(Configure {
            memory_mb: Some(8192),
            cpus: Some(2),
            ..Configure::default()
        })
        .unwrap();
    assert!(set.restart, "the VM is up with another size");
    assert_eq!((set.memory_now_mb, set.cpus_now), (Some(2048), Some(4)));
    {
        let state = world.state.lock().unwrap();
        assert_eq!(
            (state.boots, state.stops),
            (1, 0),
            "nothing was stopped or started"
        );
        assert!(state.vm_up);
    }
    assert_eq!(
        engine.vm_size(),
        VmSize {
            memory_mb: 2048,
            cpus: 4
        },
        "what containers have now"
    );
    // Asleep and awake again, the VM has the kept size.
    engine.engine_stop(true, false).unwrap();
    let asleep = engine.settings_view();
    assert!(!asleep.restart, "no VM is up");
    assert_eq!(
        (asleep.memory_now_mb, asleep.cpus_now),
        (None, None),
        "and so no size is its: the last one's is not said"
    );
    engine.wake().unwrap();
    let awake = engine.settings_view();
    assert_eq!((awake.memory_now_mb, awake.cpus_now), (Some(8192), Some(2)));
    assert!(!awake.restart);
    assert_eq!(
        engine.vm_size(),
        VmSize {
            memory_mb: 8192,
            cpus: 2
        }
    );
    // Taken back: the engine's own size is what the next VM gets, and this one has another.
    let cleared = engine
        .configure(Configure {
            memory_mb: Some(0),
            cpus: Some(0),
            ..Configure::default()
        })
        .unwrap();
    assert!(cleared.restart, "the engine's own size is not this VM's");
}

/// With no count kept the VM starts with the engine's own choice, four fifths of the machine's cores; a kept
/// count is used as it is, up to every core; and a count handed back (0) is the engine's choice again.
#[test]
fn a_vm_with_no_cpu_count_kept_gets_four_fifths_of_the_cores() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut machine = config();
    machine.machine_cpus = 10;
    machine.size_to_machine();
    let engine = open(&fs, &world, machine);
    assert_eq!(engine.cpus_auto(), 8);
    let started = |engine: &Arc<Engine<SimFs>>| {
        engine.engine_stop(true, false).unwrap();
        engine.wake().unwrap();
        (engine.vm_size().cpus, engine.settings_view())
    };

    engine.wake().unwrap();
    let view = engine.settings_view();
    assert_eq!(
        (engine.vm_size().cpus, view.cpus, view.cpus_now),
        (8, None, Some(8))
    );
    assert!(!view.restart, "the VM has the engine's own count");

    let cpus = |n| Configure {
        cpus: Some(n),
        ..Configure::default()
    };
    assert!(engine.configure(cpus(10)).unwrap().restart);
    let (now, view) = started(&engine);
    assert_eq!(
        (now, view.cpus),
        (10, Some(10)),
        "every core may still be set"
    );
    engine.configure(cpus(3)).unwrap();
    assert_eq!(started(&engine).0, 3, "a kept count is used as it is");

    let back = engine.configure(cpus(0)).unwrap();
    assert!(back.restart, "this VM has 3, the engine's own count is 8");
    let (now, view) = started(&engine);
    assert_eq!((now, view.cpus, view.restart), (8, None, false));
    assert!(refused(&engine, cpus(11)).contains("from 1 to 10"));
}

#[test]
fn changes_made_at_once_leave_in_force_what_is_kept() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = open(&fs, &world, config());
    for round in 0..20 {
        std::thread::scope(|scope| {
            for cpus in 1..=8u32 {
                let engine = &engine;
                scope.spawn(move || {
                    let insecure = vec![format!("reg{cpus}.test")];
                    let change = Configure {
                        cpus: Some(cpus),
                        insecure: Some(insecure),
                        ..Configure::default()
                    };
                    engine.configure(change).unwrap();
                });
            }
        });
        let kept = engine.settings_view();
        let cpus = kept.cpus.unwrap();
        // The helper's next size and the way out to registries were told the change that was kept last.
        assert_eq!(
            world.state.lock().unwrap().size_next.map(|s| s.cpus),
            Some(cpus),
            "round {round}"
        );
        assert_eq!(kept.insecure, [format!("reg{cpus}.test")]);
        use crate::proxy::Outward;
        assert!(
            engine.outbound.insecure(&format!("reg{cpus}.test")),
            "round {round}"
        );
        assert!(settings_file(&fs).contains(&format!(r#""cpus":{cpus}"#)));
    }
}

#[test]
fn a_restarted_engine_starts_its_vm_with_the_kept_size() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = open(&fs, &world, config());
    engine
        .configure(Configure {
            memory_mb: Some(4096),
            ..Configure::default()
        })
        .unwrap();
    drop(engine);
    let again = open(&fs, &world, config());
    again.wake().unwrap();
    let size = world.state.lock().unwrap().size;
    assert_eq!(
        size,
        Some(VmSize {
            memory_mb: 4096,
            cpus: 4
        }),
        "the daemon's CPUs, the kept memory"
    );
}

#[test]
fn on_a_linux_host_there_is_no_size_to_set() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut hosted = Config::hosted(
        std::path::Path::new("/data"),
        std::path::Path::new("/run"),
        std::path::Path::new("/assets"),
    );
    hosted.idle_exit_ms = Some(0);
    hosted.machine_memory_mb = 32 * 1024;
    hosted.machine_cpus = 16;
    let engine = open(&fs, &world, hosted);
    let view = engine.settings_view();
    assert!(!view.sized && !view.restart);
    assert_eq!((view.memory_now_mb, view.cpus_now), (None, None));
    assert_eq!(
        (view.memory_auto_mb, view.memory_host_mb, view.cpus_host),
        (32768, 32768, 16)
    );
    assert_eq!(view.address_pool_default, "10.208.0.0/12");
    for change in [
        Configure {
            memory_mb: Some(4096),
            ..Configure::default()
        },
        Configure {
            cpus: Some(2),
            ..Configure::default()
        },
        Configure {
            memory_mb: Some(0),
            cpus: Some(1),
            ..Configure::default()
        },
    ] {
        let why = refused(&engine, change);
        assert!(why.contains("there is no VM on a Linux host"), "{why}");
    }
    // Taking a size back (what "reset" sends) asks for nothing: it is not refused, and nothing is kept.
    let reset = engine
        .configure(Configure {
            memory_mb: Some(0),
            cpus: Some(0),
            ..Configure::default()
        })
        .unwrap();
    assert_eq!((reset.memory_mb, reset.cpus), (None, None));
    assert_eq!(settings_file(&fs), "");
    // What is not a size is set as anywhere.
    let set = engine
        .configure(Configure {
            insecure: Some(vec!["reg.test".into()]),
            ..Configure::default()
        })
        .unwrap();
    assert_eq!(set.insecure, ["reg.test"]);
}

#[test]
fn a_new_network_comes_from_the_kept_range_and_an_old_one_keeps_its_own() {
    let (_fs, _world, engine) = up();
    let network = |name: &str| {
        let made = engine
            .network_create(NetworkRequest {
                name: name.into(),
                ..NetworkRequest::default()
            })
            .unwrap();
        made.ipv4.unwrap().subnet.to_string()
    };
    let old = network("old");
    assert!(old.starts_with("172."), "{old}");
    for (bad, why) in [
        ("8.8.0.0/16", "is not a private range"),
        ("10.200.0.0/28", "from /8 to /20"),
        ("10.200.0.0/22", "gives 4 networks of /24"),
        ("198.19.0.0/20", "doze's names"),
        ("nonsense", "is not a range"),
    ] {
        let said = refused(
            &engine,
            Configure {
                address_pool: Some(bad.into()),
                ..Configure::default()
            },
        );
        assert!(said.contains(why), "{bad}: {said}");
    }
    engine
        .configure(Configure {
            address_pool: Some("10.200.0.0/16".into()),
            ..Configure::default()
        })
        .unwrap();
    assert_eq!(network("new"), "10.200.0.0/24");
    assert_eq!(network("newer"), "10.200.1.0/24");
    let networks = engine.network_list();
    let (still, _, _) = networks.iter().find(|(n, _, _)| n.name == "old").unwrap();
    let still = still.ipv4.as_ref().unwrap().subnet.to_string();
    assert_eq!(still, old, "the one that was there keeps its range");
    // Empty goes back to the engine's own.
    let view = engine
        .configure(Configure {
            address_pool: Some(String::new()),
            ..Configure::default()
        })
        .unwrap();
    assert_eq!(view.address_pool, view.address_pool_default);
    assert!(network("back").starts_with("172."));
}

#[test]
fn the_machines_ranges_that_meet_the_engines_are_named() {
    fn vpn() -> Vec<crate::settings::pool::Route> {
        crate::settings::pool::parse_netstat(
            "Destination Gateway Flags Netif\n172.17.4/24 172.17.4.1 UGSc utun4\n10.200/16 10.200.0.1 UGSc utun9\n192.168.1 link#1 UCS en0\n",
        )
    }
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut settings = config();
    settings.machine_routes = vpn;
    let engine = open(&fs, &world, settings);
    let utun4 = Overlap {
        subnet: "172.17.4.0/24".into(),
        interface: "utun4".into(),
    };
    assert_eq!(
        engine.settings_view().overlaps,
        std::slice::from_ref(&utun4)
    );
    // Another range: the VPN's other route is met now, and the default bridge (a network that exists) still
    // meets the first.
    let moved = engine
        .configure(Configure {
            address_pool: Some("10.200.0.0/16".into()),
            ..Configure::default()
        })
        .unwrap();
    let utun9 = Overlap {
        subnet: "10.200.0.0/16".into(),
        interface: "utun9".into(),
    };
    assert_eq!(moved.overlaps, [utun4, utun9]);
    let clear = engine
        .configure(Configure {
            address_pool: Some("10.99.0.0/16".into()),
            ..Configure::default()
        })
        .unwrap();
    assert_eq!(
        clear.overlaps.len(),
        1,
        "only the bridge that exists: {:?}",
        clear.overlaps
    );
}

#[test]
fn a_proxys_password_is_kept_and_never_shown() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = open(&fs, &world, config());
    let secret = manual("http://ana:hunter2@proxy.test:3128");
    let set = engine
        .configure(Configure {
            proxy: Some(secret),
            ..Configure::default()
        })
        .unwrap();
    let shown = format!("{set:?}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert_eq!(
        set.proxy.http.as_deref(),
        Some("http://ana:***@proxy.test:3128")
    );
    assert_eq!(
        set.proxy_now.as_deref(),
        Some("http://ana:***@proxy.test:3128")
    );
    assert!(
        settings_file(&fs).contains("hunter2"),
        "it is kept, to be used"
    );
    // The view given back with another field changed keeps the password.
    let mut back = set.proxy.clone();
    back.no_proxy = vec![".corp.test".into()];
    engine
        .configure(Configure {
            proxy: Some(back),
            ..Configure::default()
        })
        .unwrap();
    assert!(settings_file(&fs).contains("http://ana:hunter2@proxy.test:3128"));
    // A refusal never repeats what was given.
    let bad = Configure {
        proxy: Some(manual("ftp://ana:hunter3@proxy.test")),
        ..Configure::default()
    };
    let why = refused(&engine, bad);
    assert!(
        why.contains("the proxy for http is not one") && !why.contains("hunter3"),
        "{why}"
    );
    let none = Configure {
        proxy: Some(Proxy {
            mode: ProxyMode::Manual,
            ..Proxy::default()
        }),
        ..Configure::default()
    };
    assert!(refused(&engine, none).contains("needs an address"));
    // Off: none in force, whatever is kept.
    let off = Proxy {
        mode: ProxyMode::Off,
        ..set.proxy
    };
    let view = engine
        .configure(Configure {
            proxy: Some(off),
            ..Configure::default()
        })
        .unwrap();
    assert_eq!(view.proxy_now, None);
}

fn made_with(engine: &Arc<Engine<SimFs>>, name: &str, own: &[&str]) -> String {
    let request = ContainerRequest {
        env: own.iter().map(|e| (*e).to_owned()).collect(),
        ..ContainerRequest::default()
    };
    let spec = CreateSpec {
        name: Some(name.to_owned()),
        image: IMAGE.to_owned(),
        request,
        ..CreateSpec::default()
    };
    engine.create(spec).unwrap().id
}

/// The proxy variables (and the container's own) that the process of `id` is started with, as the agent is told.
fn started_env(engine: &Arc<Engine<SimFs>>, world: &World, name: &str) -> Vec<String> {
    let id = &engine.resolve(name).unwrap();
    engine.start(id).unwrap();
    let start = world.state.lock().unwrap().last_start.clone().unwrap();
    let env = start["plan"]["process"]["env"].as_array().unwrap().clone();
    world.exit(id, 0);
    crate::testkit::eventually("it has ended", || {
        engine.inspect(id).unwrap().phase == crate::state::Phase::Exited
    });
    env.iter()
        .map(|e| e.as_str().unwrap().to_owned())
        .filter(|e| e.to_ascii_lowercase().contains("proxy"))
        .collect()
}

fn env_of(engine: &Arc<Engine<SimFs>>, world: &World, name: &str, own: &[&str]) -> Vec<String> {
    let id = made_with(engine, name, own);
    started_env(engine, world, &id)
}

fn set_proxy(engine: &Arc<Engine<SimFs>>, proxy: Proxy) {
    engine
        .configure(Configure {
            proxy: Some(proxy),
            ..Configure::default()
        })
        .unwrap();
}

#[test]
fn new_containers_get_the_proxy_in_force_when_the_setting_says_so() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut settings = config();
    settings.system_proxy = corp;
    let engine = open(&fs, &world, settings);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    assert_eq!(
        engine.settings_view().proxy_now.as_deref(),
        Some("http://ana:***@proxy.corp.test:3128"),
        "the system's, as the default mode says"
    );
    assert!(
        env_of(&engine, &world, "before", &[]).is_empty(),
        "not unless asked"
    );
    let to_containers = Proxy {
        containers: true,
        ..Proxy::default()
    };
    set_proxy(&engine, to_containers);
    let own = ["HTTPS_PROXY=http://mine:1", "no_proxy"];
    let mut env = env_of(&engine, &world, "after", &own);
    env.sort();
    assert_eq!(
        env,
        [
            "HTTPS_PROXY=http://mine:1",
            "HTTP_PROXY=http://proxy.corp.test:3128",
            "NO_PROXY=localhost,127.0.0.1,.corp.test",
            "http_proxy=http://proxy.corp.test:3128",
            "https_proxy=http://ana:hunter2@proxy.corp.test:3128",
        ],
        "each unless the container sets its own (its bare `no_proxy` is a variable with no value: not given)"
    );
    assert!(env_of(&engine, &world, "before-2", &[]).len() == 6);
    // A container made before the setting is not given it at a later start.
    assert!(started_env(&engine, &world, "before").is_empty());
    // A proxy on this Mac's loopback is named as a container reaches the Mac.
    let local = Proxy {
        containers: true,
        ..manual("http://127.0.0.1:3128")
    };
    set_proxy(&engine, local);
    assert!(
        env_of(&engine, &world, "local", &[])
            .contains(&"HTTP_PROXY=http://host.docker.internal:3128".to_owned())
    );
    // And the builder is given the proxy whether or not containers are.
    let quiet = Proxy {
        containers: false,
        ..manual("http://proxy.test:3128")
    };
    set_proxy(&engine, quiet);
    assert!(env_of(&engine, &world, "quiet", &[]).is_empty());
    let image = engine.images().remove(0);
    let builder = ContainerRequest {
        labels: [(
            doze_containers_proto::labels::MANAGED.to_owned(),
            "builder".to_owned(),
        )]
        .into(),
        ..ContainerRequest::default()
    };
    assert_eq!(engine.proxy_names(&image, &builder).len(), 6);
}

/// The proxy's address may hold a password, which is kept in the settings file alone. A container that is given
/// the proxy has the variables in its process's environment and nowhere that is stored or shown: not in its
/// record on the disk, and not in what `inspect` answers. So a password that changes reaches every container
/// at its next start.
#[test]
fn the_proxys_password_reaches_the_process_and_is_never_in_the_containers_record() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut settings = config();
    settings.system_proxy = corp;
    let engine = open(&fs, &world, settings);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let to_containers = Proxy {
        containers: true,
        ..Proxy::default()
    };
    set_proxy(&engine, to_containers);

    let id = made_with(&engine, "web", &[]);
    let env = started_env(&engine, &world, &id);
    assert!(
        env.contains(&"HTTPS_PROXY=http://ana:hunter2@proxy.corp.test:3128".to_owned()),
        "the process logs in to the proxy: {env:?}"
    );
    let record = engine.inspect(&id).unwrap();
    assert_eq!(record.proxy_env.len(), 6, "the names are kept");
    let stored = format!("/data/state/containers/{id}.json");
    let on_disk = doze_fs::fs::read_file(&fs, std::path::Path::new(&stored));
    let on_disk = String::from_utf8(on_disk.unwrap().unwrap()).unwrap();
    assert!(on_disk.contains("HTTPS_PROXY"), "{on_disk}");
    let shown = crate::docker::inspect_for_tests(&engine, &record).to_string();
    for (what, text) in [("the record", &on_disk), ("inspect", &shown)] {
        assert!(
            !text.contains("hunter2"),
            "{what} holds the password: {text}"
        );
        assert!(!text.contains("proxy.corp.test"), "{what}: {text}");
    }

    // The setting is asked at each start: turned off, a container made while it was on gets the proxy no more.
    set_proxy(&engine, Proxy::default());
    let env = started_env(&engine, &world, &id);
    assert!(env.is_empty(), "the setting is off now: {env:?}");

    // The proxy changes: the same container, started again, has the new one.
    let other = Proxy {
        containers: true,
        ..manual("http://bo:secret2@other.test:8080")
    };
    set_proxy(&engine, other);
    let env = started_env(&engine, &world, &id);
    assert!(
        env.contains(&"HTTPS_PROXY=http://bo:secret2@other.test:8080".to_owned()),
        "{env:?}"
    );
}

#[test]
fn lists_are_checked_and_replaced_whole() {
    let (_fs, _world, engine) = up();
    let mirrors = |list: &[&str]| Configure {
        mirrors: Some(list.iter().map(|m| (*m).to_owned()).collect()),
        ..Configure::default()
    };
    assert!(refused(&engine, mirrors(&["mirror.test"])).contains("is not a mirror"));
    let many: Vec<String> = (0..17).map(|n| format!("https://m{n}.test")).collect();
    let too_many = Configure {
        mirrors: Some(many),
        ..Configure::default()
    };
    assert!(refused(&engine, too_many).contains("at most 16"));
    let insecure = Configure {
        insecure: Some(vec!["https://reg.test".into()]),
        ..Configure::default()
    };
    assert!(refused(&engine, insecure).contains("is not a registry"));
    engine
        .configure(mirrors(&["https://a.test", "http://b.test:5000"]))
        .unwrap();
    let view = engine.configure(mirrors(&["https://c.test"])).unwrap();
    assert_eq!(
        view.mirrors,
        ["https://c.test"],
        "the whole list, not added to"
    );
    assert!(engine.configure(mirrors(&[])).unwrap().mirrors.is_empty());
}

#[test]
fn settings_are_read_and_set_over_the_control_socket_and_wake_nothing() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = open(&fs, &world, config());
    let path = listening(&engine, "settings");
    let mut client = Client::connect_as(&path, "top", "0").unwrap();
    let Ok(Answer::Settings(view)) = client.call(Op::EngineSettings) else {
        panic!("no settings");
    };
    assert!(view.sized && view.memory_mb.is_none());
    let change = Configure {
        memory_mb: Some(4096),
        ..Configure::default()
    };
    let Ok(Answer::Settings(set)) = client.call(Op::EngineConfigure(Box::new(change))) else {
        panic!("not set");
    };
    assert_eq!(set.memory_mb, Some(4096));
    let bad = Configure {
        cpus: Some(64),
        ..Configure::default()
    };
    let refused = client.call(Op::EngineConfigure(Box::new(bad))).unwrap_err();
    assert!(
        format!("{refused:?}").contains("from 1 to 8 CPUs"),
        "{refused:?}"
    );
    assert_eq!(world.state.lock().unwrap().boots, 0, "nothing woke");
    assert_eq!(settings_file(&fs), r#"{"memory_mb":4096}"#);
}

/// `full_flush` in the file reaches the next VM, and another setting's change keeps it.
#[test]
fn full_flushes_are_off_unless_the_file_says_so() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let state = config().state();
    drop(open(&fs, &world, config()));
    assert!(!world.state.lock().unwrap().full_flush);
    doze_fs::fs::write_durably(&fs, &state.join("settings.json"), br#"{"full_flush":true}"#)
        .unwrap();
    let engine = open(&fs, &world, config());
    assert!(world.state.lock().unwrap().full_flush);
    let cpus = Configure {
        cpus: Some(2),
        ..Configure::default()
    };
    engine.configure(cpus).unwrap();
    assert!(settings_file(&fs).contains(r#""full_flush":true"#));
}
