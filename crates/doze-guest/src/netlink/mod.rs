//! The one netlink message the agent sends: "bring interface 1 up". Interface 1 of a new network namespace is
//! always its loopback. Built as bytes here so that sending it needs no unsafe code and the bytes are tested.

/// `RTM_NEWLINK` for interface `index` with `IFF_UP` set: a `nlmsghdr` and an `ifinfomsg`, 32 bytes, native
/// byte order.
#[must_use]
pub fn link_up(index: i32) -> Vec<u8> {
    const RTM_NEWLINK: u16 = 16;
    const NLM_F_REQUEST: u16 = 0x01;
    const NLM_F_ACK: u16 = 0x04;
    const IFF_UP: u32 = 0x1;
    let mut message = Vec::with_capacity(32);
    message.extend_from_slice(&32u32.to_ne_bytes()); // nlmsg_len
    message.extend_from_slice(&RTM_NEWLINK.to_ne_bytes()); // nlmsg_type
    message.extend_from_slice(&(NLM_F_REQUEST | NLM_F_ACK).to_ne_bytes()); // nlmsg_flags
    message.extend_from_slice(&1u32.to_ne_bytes()); // nlmsg_seq
    message.extend_from_slice(&0u32.to_ne_bytes()); // nlmsg_pid: the kernel
    message.extend_from_slice(&[0, 0]); // ifi_family (AF_UNSPEC) and padding
    message.extend_from_slice(&0u16.to_ne_bytes()); // ifi_type
    message.extend_from_slice(&index.to_ne_bytes()); // ifi_index
    message.extend_from_slice(&IFF_UP.to_ne_bytes()); // ifi_flags
    message.extend_from_slice(&IFF_UP.to_ne_bytes()); // ifi_change
    message
}

/// Reads the kernel's acknowledgement (`NLMSG_ERROR`): `Ok` for error 0, the errno otherwise, and `None` for a
/// reply that is not an acknowledgement.
#[must_use]
pub fn ack(reply: &[u8]) -> Option<Result<(), i32>> {
    const NLMSG_ERROR: u16 = 2;
    let kind = u16::from_ne_bytes(reply.get(4..6)?.try_into().ok()?);
    if kind != NLMSG_ERROR {
        return None;
    }
    let error = i32::from_ne_bytes(reply.get(16..20)?.try_into().ok()?);
    Some(if error == 0 {
        Ok(())
    } else {
        Err(error.saturating_neg())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_is_the_32_bytes_iproute2_sends() {
        let message = link_up(1);
        assert_eq!(message.len(), 32);
        if cfg!(target_endian = "little") {
            assert_eq!(
                message,
                [
                    32, 0, 0, 0, 16, 0, 5, 0, 1, 0, 0, 0, 0, 0, 0, 0, // nlmsghdr
                    0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, // ifinfomsg
                ]
            );
        }
    }

    #[test]
    fn acknowledgements_read() {
        let mut ok = vec![36, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 9, 0, 0, 0];
        ok.extend_from_slice(&0i32.to_ne_bytes());
        assert_eq!(ack(&ok), Some(Ok(())));
        let mut refused = ok.clone();
        refused.truncate(16);
        refused.extend_from_slice(&(-1i32).to_ne_bytes());
        assert_eq!(ack(&refused), Some(Err(1)));
        assert_eq!(ack(&[0; 8]), None);
        assert_eq!(ack(&[0; 20]), None);
    }
}
