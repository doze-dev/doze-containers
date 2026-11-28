//! Nothing a client can send makes the router, a decoder or a parser panic, and what is encoded decodes to itself.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use doze_dockerapi::body::{
    AuthConfig, ContainerCreateRequest, ExecCreateRequest, HostConfig, NetworkCreateRequest,
    VolumeCreateRequest, decode_registry_auth, decode_registry_config, encode_registry_auth,
    parse_body, parse_body_or_default, to_json,
};
use doze_dockerapi::events::{EventFilter, EventMessage};
use doze_dockerapi::parse::{
    ContainerPort, Timestamp, parse_bind, parse_detach_keys, parse_go_duration,
    parse_port_bindings, parse_restart_policy, parse_signal, parse_timestamp, resolve_id,
    validate_container_name, validate_mount,
};
use doze_dockerapi::route::route;
use doze_dockerapi::stream::{
    ChunkedDecoder, Frame, FrameDecoder, LineDecoder, ProgressMessage, StreamKind, encode_chunk,
    encode_frame, encode_last_chunk,
};
use doze_dockerapi::{ApiVersion, ENDPOINTS, Filters, Query, Supported, percent_decode};
use proptest::prelude::*;

fn bytes(max: usize) -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(any::<u8>(), 0..max)
}

fn kind() -> impl Strategy<Value = StreamKind> {
    (0_u8..4).prop_map(|b| StreamKind::from_byte(b).unwrap())
}

/// Cuts `wire` at the given points (taken modulo its length).
fn pieces<'a>(wire: &'a [u8], cuts: &[usize]) -> Vec<&'a [u8]> {
    let mut at: Vec<usize> = cuts.iter().map(|c| c % (wire.len() + 1)).collect();
    at.sort_unstable();
    let mut out = Vec::new();
    let mut from = 0;
    for cut in at {
        out.push(&wire[from..cut]);
        from = cut;
    }
    out.push(&wire[from..]);
    out
}

proptest! {
    #[test]
    fn router_never_panics(method in "\\PC{0,8}", target in "\\PC{0,200}") {
        let _ = route(&method, &target);
    }

    #[test]
    fn router_never_panics_on_path_like_text(
        method in prop_oneof!["GET", "HEAD", "POST", "PUT", "DELETE"],
        target in "(/v[0-9.]{0,5})?(/[a-z_%{}:.0-9@-]{0,12}){0,5}(\\?[a-zA-Z%=&+{}\\[\\]\":,0-9-]{0,60})?",
    ) {
        if let Ok(r) = route(&method, &target) {
            prop_assert_eq!(r.info.method.as_str(), method.as_str());
        }
    }

    #[test]
    fn every_endpoint_routes_any_name(row in 0..ENDPOINTS.len(), name in "[a-zA-Z0-9][a-zA-Z0-9_.:/@-]{0,40}", query in "[a-z=&0-9%]{0,30}") {
        let info = &ENDPOINTS[row];
        let path = info.pattern.replace("{id}", &name).replace("{name}", &name);
        // Whatever it becomes, it is a route or an error, and a route found is under the same method.
        if let Ok(r) = route(info.method.as_str(), &format!("/v1.54{path}?{query}")) {
            prop_assert_eq!(r.version, Some(ApiVersion::new(1, 54)));
            prop_assert_eq!(r.info.method, info.method);
        }
    }

    #[test]
    fn text_parsers_never_panic(s in "\\PC{0,120}") {
        let _ = percent_decode(&s, true);
        let _ = Query::parse(&s).map(|q| (q.flag("a"), q.int("a"), q.filters()));
        let _ = Filters::parse(&s);
        let _ = s.parse::<ApiVersion>().map(|v| Supported::DEFAULT.negotiate(Some(v)));
        let _ = s.parse::<ContainerPort>();
        let _ = parse_bind(&s);
        let _ = parse_signal(&s);
        let _ = parse_go_duration(&s);
        let _ = parse_timestamp(&s, Timestamp::from_secs(1_700_000_000));
        let _ = parse_detach_keys(&s);
        let _ = parse_restart_policy(&s, 0);
        let _ = validate_container_name(&s);
        let _ = resolve_id("container", &s, [("abc", "/web"), ("abd", "/db")]);
        let _ = decode_registry_auth(&s);
        let _ = decode_registry_config(&s);
    }

    #[test]
    fn near_miss_text_never_panics(
        time in "[0-9T:Z.+-]{0,35}",
        duration in "[0-9.hmsnuµ+-]{0,24}",
        bind in "[a-zA-Z/:.,\\\\_-]{0,40}",
        port in "[0-9/a-z-]{0,12}",
    ) {
        let _ = parse_timestamp(&time, Timestamp::from_secs(0));
        let _ = parse_timestamp(&duration, Timestamp { secs: i64::MIN, nanos: 0 });
        let _ = parse_go_duration(&duration);
        let _ = parse_bind(&bind);
        let _ = port.parse::<ContainerPort>();
    }

    #[test]
    fn body_parsers_never_panic(body in bytes(600)) {
        let _ = parse_body::<ContainerCreateRequest>(&body);
        let _ = parse_body::<NetworkCreateRequest>(&body);
        let _ = parse_body::<VolumeCreateRequest>(&body);
        let _ = parse_body_or_default::<ExecCreateRequest>(&body);
        let _ = ProgressMessage::parse_line(&body);
        let _ = serde_json::from_slice::<EventMessage>(&body);
    }

    #[test]
    fn json_shaped_bodies_never_panic(body in "[\\[\\]{}\",:a-zA-Z0-9 .-]{0,200}") {
        if let Ok(r) = parse_body::<ContainerCreateRequest>(body.as_bytes()) {
            // What parsed can be checked and written back.
            let _ = parse_port_bindings(&r.host_config.port_bindings);
            for m in &r.host_config.mounts {
                let _ = validate_mount(m);
            }
            let again: ContainerCreateRequest = parse_body(&to_json(&r).unwrap()).unwrap();
            prop_assert_eq!(again, r);
        }
        let _ = parse_body::<HostConfig>(body.as_bytes());
        if let Ok(f) = Filters::parse(&body) {
            prop_assert_eq!(Filters::parse(&f.to_json()).unwrap(), f.clone());
            let _ = EventFilter::new(f, None, None).map(|ef| ef.matches(&EventMessage::default()));
        }
    }

    #[test]
    fn decoders_never_panic(input in bytes(400), cuts in proptest::collection::vec(any::<usize>(), 0..4), max in 0_usize..64) {
        let mut mux = FrameDecoder::with_max_frame(max);
        let mut chunked = ChunkedDecoder::new();
        let mut lines = LineDecoder::with_max_line(max);
        let (mut frames, mut body, mut out, mut ok) = (Vec::new(), Vec::new(), Vec::new(), [true; 3]);
        for piece in pieces(&input, &cuts) {
            ok[0] = ok[0] && mux.push(piece, &mut frames).is_ok();
            ok[1] = ok[1] && chunked.push(piece, &mut body).is_ok();
            ok[2] = ok[2] && lines.push(piece, &mut out).is_ok();
        }
        let _ = (mux.finish(), chunked.finish());
        prop_assert!(frames.iter().all(|f| f.payload.len() <= max));
        prop_assert!(out.iter().all(|l| l.len() <= max));
        prop_assert!(body.len() <= input.len());
    }

    #[test]
    fn mux_round_trips(frames in proptest::collection::vec((kind(), bytes(200)), 0..8), cuts in proptest::collection::vec(any::<usize>(), 0..5)) {
        let mut wire = Vec::new();
        for (kind, payload) in &frames {
            encode_frame(*kind, payload, &mut wire).unwrap();
        }
        let mut d = FrameDecoder::new();
        let mut got = Vec::new();
        for piece in pieces(&wire, &cuts) {
            d.push(piece, &mut got).unwrap();
        }
        d.finish().unwrap();
        let want: Vec<Frame> = frames.into_iter().map(|(kind, payload)| Frame { kind, payload }).collect();
        prop_assert_eq!(got, want);
    }

    #[test]
    fn chunked_round_trips(chunks in proptest::collection::vec(bytes(300), 0..8), tail in bytes(20), cuts in proptest::collection::vec(any::<usize>(), 0..5)) {
        let mut wire = Vec::new();
        for c in &chunks {
            encode_chunk(c, &mut wire);
        }
        encode_last_chunk(&mut wire);
        let end = wire.len();
        wire.extend_from_slice(&tail);
        let mut d = ChunkedDecoder::new();
        let (mut got, mut used) = (Vec::new(), 0);
        for piece in pieces(&wire, &cuts) {
            used += d.push(piece, &mut got).unwrap();
        }
        prop_assert!(d.is_done());
        prop_assert_eq!(used, end);
        prop_assert_eq!(got, chunks.concat());
    }

    #[test]
    fn progress_round_trips(status in "\\PC{0,40}", id in "[a-f0-9]{0,12}", stream in any::<String>(), current in 0_i64..1_000_000, total in 0_i64..1_000_000, cuts in proptest::collection::vec(any::<usize>(), 0..4)) {
        let messages = vec![
            ProgressMessage::layer_progress(&id, &status, current, total),
            ProgressMessage::stream(&stream),
            ProgressMessage::error(&status),
            ProgressMessage::status(&status),
        ];
        let wire: Vec<u8> = messages.iter().flat_map(ProgressMessage::to_line).collect();
        prop_assert_eq!(wire.iter().filter(|b| **b == b'\n').count(), messages.len());
        let mut d = LineDecoder::new();
        let mut lines = Vec::new();
        for piece in pieces(&wire, &cuts) {
            d.push(piece, &mut lines).unwrap();
        }
        d.finish(&mut lines);
        let back: Vec<ProgressMessage> = lines.iter().map(|l| ProgressMessage::parse_line(l).unwrap()).collect();
        prop_assert_eq!(back, messages);
    }

    #[test]
    fn events_round_trip(kind in "[a-z]{1,10}", action in "\\PC{0,30}", id in "[a-f0-9]{0,64}", nanos in any::<i64>(), key in "\\PC{0,10}", val in any::<String>()) {
        let e = EventMessage::new(&kind, &action, &id, Timestamp::from_nanos(nanos)).with(&key, &val);
        let line = e.to_line();
        prop_assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1);
        let back: EventMessage = serde_json::from_slice(&line).unwrap();
        prop_assert_eq!(&back, &e);
        prop_assert!(EventFilter::default().matches(&back));
    }

    #[test]
    fn registry_auth_round_trips(username in any::<String>(), password in any::<String>(), token in any::<String>(), server in "\\PC{0,30}") {
        let auth = AuthConfig { username, password, identitytoken: token, serveraddress: server, ..AuthConfig::default() };
        prop_assert_eq!(decode_registry_auth(&encode_registry_auth(&auth)).unwrap(), auth);
    }

    #[test]
    fn small_values_round_trip(port in any::<u16>(), proto in prop_oneof!["tcp", "udp", "sctp"], major in 0_u32..100, minor in 0_u32..1000, signal in 1_u8..=64, nanos in any::<i64>()) {
        let p: ContainerPort = format!("{port}/{proto}").parse().unwrap();
        prop_assert_eq!(p.to_string().parse::<ContainerPort>().unwrap(), p);
        let v = ApiVersion::new(major, minor);
        prop_assert_eq!(v.to_string().parse::<ApiVersion>().unwrap(), v);
        prop_assert_eq!(parse_signal(&signal.to_string()).unwrap().0, signal);
        prop_assert_eq!(Timestamp::from_nanos(nanos).as_nanos(), nanos);
        let t = Timestamp::from_nanos(nanos.rem_euclid(4_000_000_000_000_000_000));
        let text = format!("{}.{:09}", t.secs, t.nanos);
        prop_assert_eq!(parse_timestamp(&text, Timestamp::default()).unwrap(), t);
        let d = nanos.checked_abs().unwrap_or(0);
        prop_assert_eq!(parse_go_duration(&format!("{d}ns")).unwrap(), d);
    }

    #[test]
    fn percent_decoding_inverts_encoding(text in any::<String>()) {
        let encoded: String = text.bytes().map(|b| format!("%{b:02X}")).collect();
        prop_assert_eq!(percent_decode(&encoded, true).unwrap(), text.clone());
        let q = Query::parse(&format!("k={encoded}&k=second")).unwrap();
        prop_assert_eq!(q.get("k"), Some(text.as_str()));
    }
}
