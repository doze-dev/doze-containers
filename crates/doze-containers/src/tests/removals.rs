//! While a volume is being removed: who makes or names one of the same name waits, and only they do.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use doze_containers_proto::control::{Create, Frame, FrameBody, Greeting, Op, Request};
use doze_containers_proto::wire;
use doze_runspec::{ContainerRequest, Mount};

use super::doze::listening;
use super::net::up;
use crate::testkit::IMAGE;

/// A connection that sends without waiting for the answers.
struct Raw(UnixStream, BufReader<UnixStream>);

impl Raw {
    fn to(socket: &std::path::Path) -> Self {
        let stream = UnixStream::connect(socket).unwrap();
        let limit = Some(Duration::from_secs(20));
        stream.set_read_timeout(limit).unwrap();
        let mut raw = Self(stream.try_clone().unwrap(), BufReader::new(stream));
        let hello = wire::encode(&Greeting::client("test", "0")).unwrap();
        raw.0.write_all(&hello).unwrap();
        raw.line();
        raw
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        self.1.read_line(&mut line).unwrap();
        line
    }

    fn send(&mut self, id: u64, op: Op) {
        let request = wire::encode(&Request { id, op }).unwrap();
        self.0.write_all(&request).unwrap();
    }

    fn answered(&mut self) -> u64 {
        let line = self.line();
        let frame: Frame = wire::decode(line.trim_end().as_bytes()).unwrap();
        assert!(matches!(frame.body, FrameBody::Ok(_)), "{line}");
        frame.id
    }
}

#[test]
fn a_create_that_waits_for_a_removal_holds_no_other_request_of_its_client() {
    let (_fs, _world, engine) = up();
    let mut client = Raw::to(&listening(&engine, "removals"));
    let mut inner = engine.lock();
    let removing = engine.mark_removing(&mut inner, &["data".to_owned()], None);
    drop(inner);
    client.send(
        1,
        Op::VolumeCreate {
            name: "data".into(),
            labels: Default::default(),
        },
    );
    let request = ContainerRequest {
        mounts: vec![Mount::Volume {
            name: Some("data".into()),
            target: "/data".into(),
            read_only: false,
            nocopy: false,
            subpath: None,
        }],
        ..ContainerRequest::default()
    };
    let create = Create {
        name: Some("db".into()),
        image: IMAGE.into(),
        request,
        sleep: Default::default(),
        stack: None,
        auto_remove: false,
    };
    client.send(2, Op::ContainerCreate(Box::new(create)));
    client.send(3, Op::ContainerList);
    assert_eq!(client.answered(), 3, "while the two wait");
    std::thread::sleep(Duration::from_millis(100));
    assert!(engine.volumes().is_empty() && engine.list().is_empty());
    drop(removing);
    let mut ended = [client.answered(), client.answered()];
    ended.sort_unstable();
    assert_eq!(ended, [1, 2]);
    assert_eq!((engine.volumes().len(), engine.list().len()), (1, 1));
}
