//! The track E1c additions as a client sees them over the control socket: the client's name on a wake it asked
//! for, and the warm window set over it.

use doze_containers_client::Client;
use doze_containers_proto::control::{Answer, Op};

use super::doze::listening;
use super::net::up;

#[test]
fn a_wake_asked_over_the_control_socket_names_the_client_from_its_hello() {
    let (_, _world, engine) = up();
    let path = listening(&engine, "e1c-wake");
    let mut client = Client::connect_as(&path, "top", "0").unwrap();
    let Ok(Answer::Engine(view)) = client.call(Op::EngineWake) else {
        panic!("not woken");
    };
    let woke = view.last_wake.unwrap();
    assert_eq!(woke.client.as_deref(), Some("top"));
    // Setting the warm window over the socket answers the engine with it.
    let Ok(Answer::Engine(view)) = client.call(Op::EngineWarm { secs: Some(600) }) else {
        panic!("not set");
    };
    assert_eq!(view.warm_secs, Some(600));
}
