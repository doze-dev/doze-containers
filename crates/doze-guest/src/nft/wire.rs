//! Netlink bytes for nf_tables: messages, attributes, and the few expressions the fixed rule shape uses.
//!
//! Every message is a 16-byte `nlmsghdr`, a 4-byte `nfgenmsg`, then attributes: 2 bytes of length (header
//! included, padding not), 2 of type, the payload, padded to 4. Numbers inside attributes are big-endian; the
//! headers are in host order. What a register holds is in the byte order the kernel keeps it in: network order
//! for what comes off the packet, host order for connection-tracking state.

/// `NLM_F_REQUEST`.
pub(super) const REQUEST: u16 = 0x1;
/// `NLM_F_ACK`: the kernel answers this message even when it succeeds.
pub(super) const ACK: u16 = 0x4;
/// `NLM_F_CREATE`.
pub(super) const CREATE: u16 = 0x400;
/// `NLM_F_APPEND`.
pub(super) const APPEND: u16 = 0x800;
/// `NLA_F_NESTED`.
const NESTED: u16 = 0x8000;
/// `NFNL_SUBSYS_NFTABLES`.
pub(super) const SUBSYSTEM: u16 = 10;
/// `NFPROTO_INET`.
pub(super) const INET: u8 = 1;
/// `NFPROTO_IPV4`.
pub(super) const IPV4: u8 = 2;
/// The 16-byte register nft itself uses first.
pub(super) const REG_1: u32 = 1;
/// The second.
pub(super) const REG_2: u32 = 2;
/// The second 32-bit register, the second word of register 1 (`NFT_REG32_01`).
const REG32_01: u32 = 9;
/// The verdict register.
const REG_VERDICT: u32 = 0;

/// Bytes being written: a batch, a message, or the inside of an attribute.
#[derive(Debug, Default)]
pub(super) struct Bytes(pub Vec<u8>);

impl Bytes {
    fn pad(&mut self) {
        while !self.0.len().is_multiple_of(4) {
            self.0.push(0);
        }
    }

    fn patch_u16(&mut self, at: usize, value: usize) {
        let bytes = u16::try_from(value).unwrap_or(u16::MAX).to_ne_bytes();
        if let Some(place) = self.0.get_mut(at..at + 2) {
            place.copy_from_slice(&bytes);
        }
    }

    /// An attribute with a payload of bytes.
    pub(super) fn attr(&mut self, kind: u16, payload: &[u8]) {
        let start = self.0.len();
        self.0.extend_from_slice(&[0, 0]);
        self.0.extend_from_slice(&kind.to_ne_bytes());
        self.0.extend_from_slice(payload);
        self.patch_u16(start, self.0.len() - start);
        self.pad();
    }

    /// An attribute holding a big-endian 32-bit number.
    pub(super) fn attr_u32(&mut self, kind: u16, value: u32) {
        self.attr(kind, &value.to_be_bytes());
    }

    /// An attribute holding a NUL-terminated string.
    pub(super) fn attr_str(&mut self, kind: u16, value: &str) {
        let mut bytes = value.as_bytes().to_vec();
        bytes.push(0);
        self.attr(kind, &bytes);
    }

    /// An attribute holding attributes.
    pub(super) fn nested(&mut self, kind: u16, inside: impl FnOnce(&mut Self)) {
        let start = self.0.len();
        self.0.extend_from_slice(&[0, 0]);
        self.0.extend_from_slice(&(kind | NESTED).to_ne_bytes());
        inside(self);
        self.patch_u16(start, self.0.len() - start);
        self.pad();
    }

    /// One whole message: the two headers, then what `inside` writes. `generic` is the second header's family
    /// and resource id.
    pub(super) fn message(
        &mut self,
        kind: u16,
        flags: u16,
        seq: u32,
        generic: (u8, u16),
        inside: impl FnOnce(&mut Self),
    ) {
        let (family, res_id) = generic;
        let start = self.0.len();
        self.0.extend_from_slice(&[0; 4]);
        self.0.extend_from_slice(&kind.to_ne_bytes());
        self.0.extend_from_slice(&flags.to_ne_bytes());
        self.0.extend_from_slice(&seq.to_ne_bytes());
        self.0.extend_from_slice(&[0; 4]); // the sender's port id: the kernel fills it in
        self.0.extend_from_slice(&[family, 0]); // nfgenmsg: family, NFNETLINK_V0
        self.0.extend_from_slice(&res_id.to_be_bytes());
        inside(self);
        let length = u32::try_from(self.0.len() - start)
            .unwrap_or(u32::MAX)
            .to_ne_bytes();
        if let Some(place) = self.0.get_mut(start..start + 4) {
            place.copy_from_slice(&length);
        }
        self.pad();
    }

    /// One expression of a rule: its name and its attributes, as an element of the rule's list.
    fn expression(&mut self, name: &str, inside: impl FnOnce(&mut Self)) {
        self.nested(1, |e| {
            e.attr_str(1, name); // NFTA_EXPR_NAME
            e.nested(2, inside); // NFTA_EXPR_DATA
        });
    }

    fn data(&mut self, kind: u16, value: &[u8]) {
        self.nested(kind, |d| d.attr(1, value)); // NFTA_DATA_VALUE
    }

    /// `meta`: loads a fact about the packet into register 1.
    pub(super) fn meta(&mut self, key: u32) {
        self.expression("meta", |e| {
            e.attr_u32(2, key); // NFTA_META_KEY
            e.attr_u32(1, REG_1); // NFTA_META_DREG
        });
    }

    /// `payload`: loads `length` bytes at `offset` of the network (1) or transport (2) header into register 1.
    pub(super) fn payload(&mut self, base: u32, offset: u32, length: u32) {
        self.expression("payload", |e| {
            e.attr_u32(1, REG_1); // NFTA_PAYLOAD_DREG
            e.attr_u32(2, base);
            e.attr_u32(3, offset);
            e.attr_u32(4, length);
        });
    }

    /// `fib daddr type`: loads the address type of the packet's destination (`RTN_*`, host order) into register
    /// 1.
    pub(super) fn fib_daddr_type(&mut self) {
        self.expression("fib", |e| {
            e.attr_u32(1, REG_1); // NFTA_FIB_DREG
            e.attr_u32(2, 3); // NFTA_FIB_RESULT: NFT_FIB_RESULT_ADDRTYPE
            e.attr_u32(3, 2); // NFTA_FIB_FLAGS: NFTA_FIB_F_DADDR
        });
    }

    /// `ct`: loads the connection's state (key 0) or status (key 2) into register 1, in host order.
    pub(super) fn ct(&mut self, key: u32) {
        self.expression("ct", |e| {
            e.attr_u32(2, key); // NFTA_CT_KEY
            e.attr_u32(1, REG_1); // NFTA_CT_DREG
        });
    }

    /// `bitwise`: register 1 becomes itself and `mask`.
    pub(super) fn mask(&mut self, mask: &[u8]) {
        self.expression("bitwise", |e| {
            e.attr_u32(1, REG_1); // NFTA_BITWISE_SREG
            e.attr_u32(2, REG_1); // NFTA_BITWISE_DREG
            e.attr_u32(3, u32::try_from(mask.len()).unwrap_or(0)); // NFTA_BITWISE_LEN
            e.data(4, mask); // NFTA_BITWISE_MASK
            e.data(5, &vec![0; mask.len()]); // NFTA_BITWISE_XOR
        });
    }

    /// `cmp`: the rule goes on only if register 1 equals `value` (or, with `differs`, does not).
    pub(super) fn compare(&mut self, differs: bool, value: &[u8]) {
        self.expression("cmp", |e| {
            e.attr_u32(1, REG_1); // NFTA_CMP_SREG
            e.attr_u32(2, u32::from(differs)); // NFTA_CMP_OP: NFT_CMP_EQ 0, NFT_CMP_NEQ 1
            e.data(3, value); // NFTA_CMP_DATA
        });
    }

    /// `lookup`: the rule goes on only if register 1 is an element of the named set.
    pub(super) fn lookup(&mut self, set: &str) {
        self.expression("lookup", |e| {
            e.attr_str(1, set); // NFTA_LOOKUP_SET
            e.attr_u32(2, REG_1); // NFTA_LOOKUP_SREG
        });
    }

    /// `immediate`: puts bytes into a register.
    pub(super) fn load(&mut self, register: u32, value: &[u8]) {
        self.expression("immediate", |e| {
            e.attr_u32(1, register); // NFTA_IMMEDIATE_DREG
            e.data(2, value); // NFTA_IMMEDIATE_DATA
        });
    }

    /// `immediate` into the verdict register: `NF_ACCEPT` (1) or `NF_DROP` (0).
    pub(super) fn verdict(&mut self, accept: bool) {
        self.expression("immediate", |e| {
            e.attr_u32(1, REG_VERDICT);
            // NFTA_IMMEDIATE_DATA { NFTA_DATA_VERDICT { NFTA_VERDICT_CODE } }
            e.nested(2, |d| d.nested(2, |v| v.attr_u32(1, u32::from(accept))));
        });
    }

    /// `nat`, destination: the address in register 1 and the port in register 2. `family` is `NFPROTO_IPV4`
    /// (2) or `NFPROTO_IPV6` (10).
    pub(super) fn dnat(&mut self, family: u32) {
        self.expression("nat", |e| {
            e.attr_u32(1, 1); // NFTA_NAT_TYPE: NFT_NAT_DNAT
            e.attr_u32(2, family); // NFTA_NAT_FAMILY
            e.attr_u32(3, REG_1); // NFTA_NAT_REG_ADDR_MIN
            e.attr_u32(5, REG_2); // NFTA_NAT_REG_PROTO_MIN
        });
    }

    /// `masq`: the source becomes the address of the interface the packet leaves by.
    pub(super) fn masquerade(&mut self) {
        self.expression("masq", |_| {});
    }

    /// The packet's IPv4 destination and port as one 32-bit word in register 1, in the bytes `p1 p2 c d` (the
    /// port, big-endian, then the last two octets of the address), for the connection's mark
    /// ([`Self::set_ct_mark`]). The last two octets go into the first 32-bit register (`c d 0 0`) and the source and
    /// destination ports into the second (`s1 s2 p1 p2`); the two are then shifted left by 16 bits as one 64-bit
    /// value. The kernel's shift counts the first word as the more significant and works on each word in the host's
    /// order, so on a little-endian machine (arm64 and x86_64, every machine the agent runs on) the first word
    /// becomes `p1 p2 c d`. Proven on a real kernel by the root test
    /// `udp_to_the_mac_and_the_zone_keeps_its_destination_in_each_datagrams_mark`.
    pub(super) fn destination_word(&mut self) {
        self.payload(1, 18, 2);
        self.expression("payload", |e| {
            e.attr_u32(1, REG32_01); // NFTA_PAYLOAD_DREG
            e.attr_u32(2, 2); // the transport header
            e.attr_u32(3, 0); // both ports
            e.attr_u32(4, 4);
        });
        self.expression("bitwise", |e| {
            e.attr_u32(1, REG_1); // NFTA_BITWISE_SREG
            e.attr_u32(2, REG_1); // NFTA_BITWISE_DREG
            e.attr_u32(3, 8); // NFTA_BITWISE_LEN: both words
            e.attr_u32(6, 1); // NFTA_BITWISE_OP: NFT_BITWISE_LSHIFT
            e.data(7, &16u32.to_ne_bytes()); // NFTA_BITWISE_DATA: the shift, a u32 in the host's order
        });
    }

    /// `bitwise`: register 1 (4 bytes) becomes itself and `mask`, exclusive-or `xor`.
    pub(super) fn mask_xor(&mut self, mask: [u8; 4], xor: [u8; 4]) {
        self.expression("bitwise", |e| {
            e.attr_u32(1, REG_1);
            e.attr_u32(2, REG_1);
            e.attr_u32(3, 4);
            e.data(4, &mask);
            e.data(5, &xor);
        });
    }

    /// `ct mark set`: the connection's mark becomes register 1.
    pub(super) fn set_ct_mark(&mut self) {
        self.expression("ct", |e| {
            e.attr_u32(2, 3); // NFTA_CT_KEY: NFT_CT_MARK
            e.attr_u32(4, REG_1); // NFTA_CT_SREG
        });
    }

    /// `meta mark set ct mark`: the packet's mark becomes its connection's.
    pub(super) fn mark_from_ct(&mut self) {
        self.ct(3);
        self.expression("meta", |e| {
            e.attr_u32(2, 3); // NFTA_META_KEY: NFT_META_MARK
            e.attr_u32(3, REG_1); // NFTA_META_SREG
        });
    }
}
