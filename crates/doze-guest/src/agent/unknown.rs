//! A line from the engine that is not a request this agent knows.
//!
//! An engine newer than the agent may ask for something the agent has no op for (they are built together, but
//! a test or a hand may pair them otherwise). The request is answered, with its own id when the line has one,
//! so the engine's call ends in a fault and never waits for an answer that cannot come.

use doze_containers_proto::guest::Frame;
use doze_containers_proto::{ErrorCode, Fault};

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(serde::Deserialize)]
struct Numbered {
    id: u64,
    #[serde(default)]
    op: Option<String>,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
/// The answer to a line that did not decode as a request: `protocol`, naming the op, to the request's own id
/// when the line is an object with one; otherwise the decoding fault, as id 0.
pub(crate) fn refusal(line: &[u8], fault: Fault) -> Frame {
    match serde_json::from_slice::<Numbered>(line) {
        Ok(Numbered { id, op }) if id != 0 => {
            let op = op.unwrap_or_default();
            let text = format!(
                "this agent does not know the request {op:?}, or it is malformed: {}",
                fault.message
            );
            Frame::Err {
                id,
                fault: Fault::new(ErrorCode::Protocol, text),
            }
        }
        _ => Frame::Err { id: 0, fault },
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn an_op_the_agent_does_not_know_is_refused_to_its_own_id() {
        let line = br#"{"id":7,"op":"engine-ports-later","container":"b","ports":[]}"#;
        let fault =
            doze_containers_proto::wire::decode::<doze_containers_proto::guest::Request>(line)
                .unwrap_err();
        let Frame::Err { id, fault } = refusal(line, fault) else {
            panic!("not an error");
        };
        assert_eq!((id, fault.code), (7, ErrorCode::Protocol));
        assert!(
            fault.message.contains("engine-ports-later"),
            "{}",
            fault.message
        );
    }

    #[test]
    fn a_line_with_no_id_is_refused_as_id_0() {
        for line in [&br"not json"[..], br#"{"op":"x"}"#, br#"{"id":0,"op":"x"}"#] {
            let fault = Fault::new(ErrorCode::Protocol, "bad");
            assert!(matches!(refusal(line, fault), Frame::Err { id: 0, .. }));
        }
    }

    #[test]
    fn engine_ports_decodes_as_a_request_this_agent_knows() {
        let line = br#"{"id":8,"op":"engine-ports","container":"b","ports":[{"port":5000,"name":"registry"}]}"#;
        assert!(
            doze_containers_proto::wire::decode::<doze_containers_proto::guest::Request>(line)
                .is_ok()
        );
    }
}
