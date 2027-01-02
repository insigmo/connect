//! Everything here runs on loopback and needs no internet. The tests live inside
//! the crate because hostile peers speak the wire format directly and the local
//! relay has a self-signed certificate.

use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use connect_core::{
    DecodeError,
    identity::{DeviceRecord, NodeId, ProfileKey},
    quantum::End,
};
use iroh::{
    RelayMode,
    endpoint::{SendStream, presets},
    test_utils::run_relay_server,
    tls::CaTlsConfig,
};
use rustls::crypto::{
    CryptoProvider,
    aws_lc_rs::{self, kx_group},
};
use tokio::{net::UdpSocket, time::timeout};

use crate::{
    ALPN, BindError, CloseReason, Config, ConnectError, Connection, DatagramError, DeviceKey,
    Endpoint, InvalidAddress, MAX_ADDRESS_TEXT_LEN, MAX_MESSAGE_LEN, MAX_SIGNAL_LEN, MessageError,
    PROVEN_ALPN, PathKind, Paths, PeerAddress, Rates, RelayState, RelayUrl, Relays,
    connection::{read_frame, write_frame, write_part},
    key,
};

const SOON: Duration = Duration::from_secs(10);
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(1);

fn loopback() -> SocketAddr {
    (Ipv4Addr::LOCALHOST, 0).into()
}

fn config(relays: Relays) -> Config {
    Config {
        bind: vec![loopback()],
        connect_timeout: SOON,
        ..Config::new(relays)
    }
}

/// A new profile, on the device `node`.
fn signed(node: NodeId) -> (ProfileKey, DeviceRecord) {
    let profile = ProfileKey::generate().unwrap();
    let record = DeviceRecord::issue(&profile, node, 1, 0);
    (profile, record)
}

fn record_for(node: NodeId) -> DeviceRecord {
    signed(node).1
}

async fn start(config: Config) -> (Endpoint, DeviceRecord) {
    let key = DeviceKey::generate();
    let (profile, record) = signed(key.node_id());
    let trusted = Some(CaTlsConfig::insecure_skip_verify());
    let endpoint = Endpoint::bind_with(key, &profile, &record, config, trusted)
        .await
        .unwrap();
    (endpoint, record)
}

async fn start_direct() -> (Endpoint, DeviceRecord) {
    start(config(Relays::None)).await
}

async fn accept(endpoint: &Endpoint) -> Result<Connection, ConnectError> {
    endpoint.accept().await.unwrap().accept().await
}

async fn connect_pair(dialer: &Endpoint, listener: &Endpoint) -> (Connection, Connection) {
    let address = listener.address();
    let (at_dialer, at_listener) = tokio::join!(dialer.connect(&address), accept(listener));
    (at_dialer.unwrap(), at_listener.unwrap())
}

/// Run by hand: `cargo test -p connect-net -- --ignored local_network`.
#[tokio::test]
#[ignore = "sends multicast into the local network"]
async fn devices_find_each_other_in_the_local_network() {
    let local = || Config {
        local_discovery: true,
        connect_timeout: SOON,
        ..Config::new(Relays::None)
    };
    let (a, _) = start(local()).await;
    let (b, _) = start(local()).await;
    // Nothing but the id is known.
    let address = PeerAddress::new(b.node_id(), Vec::new(), Vec::new());
    // Without the other side the listener would wait for ever.
    let both = async { tokio::join!(a.connect(&address), accept(&b)) };
    let (at_a, at_b) = tokio::time::timeout(SOON, both)
        .await
        .expect("nobody was found");
    at_a.unwrap();
    at_b.unwrap();
}

/// An endpoint without our handshake, to play a hostile peer.
async fn raw_peer(alpn: &[u8]) -> iroh::Endpoint {
    iroh::Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr(loopback())
        .unwrap()
        .alpns(vec![alpn.to_vec()])
        .bind()
        .await
        .unwrap()
}

/// Only X25519, which a quantum computer would break.
pub(crate) fn classical_only() -> Arc<CryptoProvider> {
    Arc::new(CryptoProvider {
        kx_groups: vec![kx_group::X25519],
        ..aws_lc_rs::default_provider()
    })
}

async fn classical_peer() -> iroh::Endpoint {
    iroh::Endpoint::builder(presets::Minimal)
        .crypto_provider(classical_only())
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr(loopback())
        .unwrap()
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await
        .unwrap()
}

#[tokio::test]
async fn a_caller_without_post_quantum_keys_is_turned_away() {
    let (listener, _) = start_direct().await;
    let peer = classical_peer().await;
    let address = listener.address().to_iroh();

    let dial = async {
        // The refusal can come before or after the dialer is done.
        if let Ok(conn) = peer.connect(address, ALPN).await {
            timeout(SOON, conn.closed()).await.unwrap();
        }
    };
    let (answer, ()) = tokio::join!(accept(&listener), dial);
    assert!(
        matches!(answer, Err(ConnectError::NotPostQuantum)),
        "{answer:?}"
    );
}

#[tokio::test]
async fn nothing_is_said_to_a_device_without_post_quantum_keys() {
    let (dialer, _) = start_direct().await;
    let peer = classical_peer().await;
    let address = PeerAddress::from_iroh(raw_node(&peer), &peer.addr());

    let listen = async {
        let Ok(conn) = peer.accept().await.unwrap().await else {
            return;
        };
        // It never learns who called.
        assert!(timeout(SOON, conn.accept_bi()).await.unwrap().is_err());
    };
    let (answer, ()) = tokio::join!(dialer.connect(&address), listen);
    assert!(
        matches!(answer, Err(ConnectError::NotPostQuantum)),
        "{answer:?}"
    );
}

fn raw_node(peer: &iroh::Endpoint) -> NodeId {
    key::node_id(peer.id()).unwrap()
}

/// How a listener with a one second limit answers a dialer that sends `bytes`
/// as its handshake and then, if `finish`, ends the stream.
async fn answer_to(bytes: impl AsyncFnOnce(NodeId, &mut SendStream), finish: bool) -> ConnectError {
    let (listener, _) = start(Config {
        connect_timeout: HANDSHAKE_LIMIT,
        ..config(Relays::None)
    })
    .await;
    let peer = raw_peer(ALPN).await;
    let address = listener.address().to_iroh();
    let hostile = async {
        let conn = peer.connect(address, ALPN).await.unwrap();
        let (mut send, recv) = conn.open_bi().await.unwrap();
        bytes(raw_node(&peer), &mut send).await;
        if finish {
            send.finish().unwrap();
        }
        let closed = timeout(SOON, conn.closed()).await.unwrap();
        assert_eq!(CloseReason::from(closed), CloseReason::Refused);
        drop((send, recv));
    };
    let started = Instant::now();
    let (error, ()) = tokio::join!(async { accept(&listener).await.unwrap_err() }, hostile);
    assert!(started.elapsed() < HANDSHAKE_LIMIT * 3);
    listener.close().await;
    peer.close().await;
    error
}

#[tokio::test]
async fn both_sides_learn_the_verified_profile_over_a_direct_path() {
    let (a, record_a) = start_direct().await;
    let (b, record_b) = start_direct().await;
    let (at_a, at_b) = connect_pair(&a, &b).await;

    assert_eq!(at_a.record(), &record_b);
    assert_eq!(at_b.record(), &record_a);
    assert_eq!(at_a.profile(), record_b.profile());
    assert_eq!(at_b.node_id(), a.node_id());
    for conn in [&at_a, &at_b] {
        let path = timeout(SOON, conn.path_changes().next()).await;
        assert_eq!(path.unwrap().unwrap().kind, PathKind::Direct);
        let path = conn.path().unwrap();
        assert_eq!(path.kind, PathKind::Direct);
        assert!(path.rtt > Duration::ZERO && path.rtt < Duration::from_secs(1));
        assert!(path.remote().starts_with("127.0.0.1:"));
        assert!(!format!("{path:?}").contains("127.0.0.1"));
    }
    a.close().await;
    b.close().await;
}

#[tokio::test]
async fn messages_arrive_complete_and_in_order() {
    let (a, _) = start_direct().await;
    let (b, _) = start_direct().await;
    let (at_a, at_b) = connect_pair(&a, &b).await;

    let mut messages: Vec<Vec<u8>> = (0..100u8).map(|n| vec![n; 10]).collect();
    messages.push(Vec::new());
    messages.push(vec![7; MAX_MESSAGE_LEN]);
    let send = async {
        for message in &messages {
            at_a.send_message(message).await.unwrap();
        }
    };
    let receive = async {
        for message in &messages {
            assert_eq!(&at_b.recv_message().await.unwrap(), message);
        }
    };
    timeout(SOON, async { tokio::join!(send, receive) })
        .await
        .unwrap();

    at_b.send_message(b"back").await.unwrap();
    assert_eq!(at_a.recv_message().await.unwrap(), b"back");
    assert_eq!(
        at_a.send_message(&vec![0; MAX_MESSAGE_LEN + 1]).await,
        Err(MessageError::TooLarge {
            max: MAX_MESSAGE_LEN
        })
    );
    a.close().await;
    b.close().await;
}

#[tokio::test]
async fn signals_overtake_messages() {
    let (a, _) = start_direct().await;
    let (b, _) = start_direct().await;
    let (at_a, at_b) = connect_pair(&a, &b).await;

    // A message that never ends holds up only the other messages.
    let mut stream = at_a.inner.open_uni().await.unwrap();
    stream.write_all(&[0, 0, 0, 9, 1, 2]).await.unwrap();
    at_a.send_message(b"behind it").await.unwrap();
    let signals: Vec<Vec<u8>> = (0..50u8).map(|n| vec![n; 20]).collect();
    let send = async {
        for signal in &signals {
            at_a.send_signal(signal).await.unwrap();
        }
    };
    let receive = async {
        for signal in &signals {
            assert_eq!(&at_b.recv_signal().await.unwrap(), signal);
        }
    };
    timeout(SOON, async { tokio::join!(send, receive) })
        .await
        .unwrap();
    at_b.send_signal(b"back").await.unwrap();
    assert_eq!(at_a.recv_signal().await.unwrap(), b"back");

    let max = MAX_SIGNAL_LEN;
    let large = vec![0; max + 1];
    let refused = Err(MessageError::TooLarge { max });
    assert_eq!(at_a.send_signal(&large).await, refused);
    let (mut stream, _) = at_a.inner.open_bi().await.unwrap();
    stream.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
    let refused = Err(MessageError::TooLarge { max });
    assert_eq!(at_b.recv_signal().await, refused);
    at_a.send_signal(b"still works").await.unwrap();
    assert_eq!(at_b.recv_signal().await.unwrap(), b"still works");
    a.close().await;
    b.close().await;
}

#[tokio::test]
async fn a_bad_message_does_not_break_the_connection() {
    let (a, _) = start_direct().await;
    let (b, _) = start_direct().await;
    let (at_a, at_b) = connect_pair(&a, &b).await;

    let mut stream = at_a.inner.open_uni().await.unwrap();
    stream.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
    assert_eq!(
        at_b.recv_message().await,
        Err(MessageError::TooLarge {
            max: MAX_MESSAGE_LEN
        })
    );

    // A cancelled send looks like this: the length, part of the data, the end.
    let mut stream = at_a.inner.open_uni().await.unwrap();
    stream.write_all(&[0, 0, 0, 9, 1, 2]).await.unwrap();
    drop(stream);
    assert_eq!(at_b.recv_message().await, Err(MessageError::Incomplete));

    let mut stream = at_a.inner.open_uni().await.unwrap();
    stream.write_all(&[0, 0, 0, 1, 1, 2, 3]).await.unwrap();
    stream.finish().unwrap();
    assert_eq!(at_b.recv_message().await, Err(MessageError::Incomplete));

    at_a.send_message(b"still works").await.unwrap();
    assert_eq!(at_b.recv_message().await.unwrap(), b"still works");
    a.close().await;
    b.close().await;
}

#[tokio::test]
async fn datagrams_arrive() {
    let (a, _) = start_direct().await;
    let (b, _) = start_direct().await;
    let (at_a, at_b) = connect_pair(&a, &b).await;

    // Any one of them may be lost, so keep sending until one arrives.
    let send = async {
        loop {
            at_a.send_datagram(&b"media"[..]).unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let received = timeout(SOON, async {
        tokio::select! {
            datagram = at_b.recv_datagram() => datagram.unwrap(),
            () = send => unreachable!(),
        }
    });
    assert_eq!(received.await.unwrap(), &b"media"[..]);

    let max = at_a.max_datagram_len().unwrap();
    assert!(max >= 1000, "too small for media: {max}");
    assert_eq!(
        at_a.send_datagram(vec![0; 65_000]),
        Err(DatagramError::TooLarge)
    );
    a.close().await;
    b.close().await;
}

#[tokio::test]
async fn a_call_controls_the_rate_and_gives_messages_the_smaller_one() {
    const ALONE: u64 = 8_000_000;
    const SHARED: u64 = 4_000_000;
    const RATES: Rates = Rates {
        alone: ALONE,
        shared: SHARED,
        messages: 1_000_000,
        files: 0,
    };
    let (a, _) = start_direct().await;
    let (b, _) = start_direct().await;
    let (at_a, at_b) = connect_pair(&a, &b).await;
    let granted = || {
        let bare = at_a.inner.iroh().unwrap();
        let path = bare.paths().iter().next().unwrap().id();
        let state = bare.congestion_state(path).unwrap();
        state.metrics().pacing_rate.map(|rate| rate * 8)
    };
    let is_usual = |rate| rate != Some(ALONE) && rate != Some(SHARED);
    assert!(is_usual(granted()));

    let mut control = at_a.start_media().unwrap();
    assert!(at_a.start_media().is_none(), "one call at a time");
    timeout(SOON, async {
        // First it makes sure that no message from before is on its way.
        while is_usual(granted()) {
            control.set_rates(RATES);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(granted(), Some(ALONE));
    at_a.send_message(b"a file").await.unwrap();
    assert_eq!(at_b.recv_message().await.unwrap(), b"a file");
    control.set_rates(RATES);
    assert_eq!(granted(), Some(SHARED));
    timeout(SOON, async {
        while granted() != Some(ALONE) {
            tokio::time::sleep(Duration::from_millis(50)).await;
            control.set_rates(RATES);
        }
    })
    .await
    .expect("the transfer is over");

    drop(control);
    assert!(is_usual(granted()));
    assert!(at_a.start_media().is_some());
    a.close().await;
    b.close().await;
}

#[tokio::test]
async fn both_sides_learn_the_second_key_of_the_other() {
    let dialer_key = DeviceKey::generate();
    let listener_key = DeviceKey::generate();
    let (dialer_profile, dialer_record) = signed(dialer_key.node_id());
    let (listener_profile, listener_record) = signed(listener_key.node_id());
    let dialer = Endpoint::bind(
        dialer_key,
        &dialer_profile,
        &dialer_record,
        config(Relays::None),
    )
    .await
    .unwrap();
    let listener = Endpoint::bind(
        listener_key,
        &listener_profile,
        &listener_record,
        config(Relays::None),
    )
    .await
    .unwrap();

    let (at_dialer, at_listener) = connect_pair(&dialer, &listener).await;

    assert_eq!(
        at_dialer.quantum_id(),
        Some(listener_profile.quantum().id())
    );
    assert_eq!(
        at_listener.quantum_id(),
        Some(dialer_profile.quantum().id())
    );
    dialer.close().await;
    listener.close().await;
}

#[tokio::test]
async fn an_app_without_second_keys_is_still_served() {
    let (current, current_record) = start_direct().await;
    let old = raw_peer(ALPN).await;
    let old_record = record_for(raw_node(&old));

    let address = current.address().to_iroh();
    let dial = async {
        let conn = old.connect(address, ALPN).await.unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        write_frame(&mut send, &old_record.encode()).await.unwrap();
        let answer = read_frame(&mut recv, 256).await.unwrap();
        (conn, answer)
    };
    let (accepted, (_conn, answer)) = tokio::join!(accept(&current), dial);
    let accepted = accepted.unwrap();
    assert_eq!(accepted.quantum_id(), None);
    assert_eq!(accepted.record(), &old_record);
    assert_eq!(answer, current_record.encode());

    let address = PeerAddress::from_iroh(raw_node(&old), &old.addr());
    let listen = async {
        let conn = old.accept().await.unwrap().await.unwrap();
        let (mut send, mut recv) = conn.accept_bi().await.unwrap();
        read_frame(&mut recv, 256).await.unwrap();
        write_frame(&mut send, &old_record.encode()).await.unwrap();
        conn
    };
    let (dialed, _conn) = tokio::join!(current.connect(&address), listen);
    assert_eq!(dialed.unwrap().quantum_id(), None);
    current.close().await;
    old.close().await;
}

/// A peer in the middle, which holds two connections, cannot pass the proof of
/// one on to the other: each is bound to the keys of its connection.
#[tokio::test]
async fn a_proof_made_for_another_connection_is_refused() {
    let (listener, _) = start_direct().await;
    let peer = raw_peer(PROVEN_ALPN).await;
    let (profile, record) = signed(raw_node(&peer));
    let proof = profile
        .quantum()
        .prove(profile.public(), End::Dialer, &[0; 32]);
    let proof = postcard::to_stdvec(&proof).unwrap();

    let address = listener.address().to_iroh();
    let hostile = async {
        let conn = peer.connect(address, PROVEN_ALPN).await.unwrap();
        let (mut send, recv) = conn.open_bi().await.unwrap();
        write_part(&mut send, &record.encode()).await.unwrap();
        write_frame(&mut send, &proof).await.unwrap();
        let closed = timeout(SOON, conn.closed()).await.unwrap();
        drop(recv);
        CloseReason::from(closed)
    };
    let (answer, closed) = tokio::join!(accept(&listener), hostile);
    assert!(matches!(answer, Err(ConnectError::BadProof)), "{answer:?}");
    assert_eq!(closed, CloseReason::Refused);
    listener.close().await;
    peer.close().await;
}

#[tokio::test]
async fn listener_refuses_a_record_of_another_device() {
    let error = answer_to(
        async |_, stream| {
            let stolen = record_for(DeviceKey::generate().node_id());
            write_frame(stream, &stolen.encode()).await.unwrap();
        },
        false,
    )
    .await;
    assert!(matches!(error, ConnectError::WrongNode), "{error:?}");
}

#[tokio::test]
async fn dialer_refuses_a_record_of_another_device() {
    let (dialer, _) = start_direct().await;
    let peer = raw_peer(ALPN).await;
    let address = PeerAddress::from_iroh(raw_node(&peer), &peer.addr());
    let hostile = async {
        let conn = peer.accept().await.unwrap().await.unwrap();
        let (mut send, _recv) = conn.accept_bi().await.unwrap();
        let stolen = record_for(DeviceKey::generate().node_id());
        write_frame(&mut send, &stolen.encode()).await.unwrap();
        CloseReason::from(conn.closed().await)
    };
    let (result, closed) = tokio::join!(dialer.connect(&address), hostile);
    let error = result.unwrap_err();
    assert!(matches!(error, ConnectError::WrongNode), "{error:?}");
    assert_eq!(closed, CloseReason::Refused);
    dialer.close().await;
    peer.close().await;
}

#[tokio::test]
async fn oversized_handshake_is_refused() {
    let error = answer_to(
        async |_, stream| write_frame(stream, &[0; 10_000]).await.unwrap(),
        false,
    )
    .await;
    assert!(
        matches!(
            error,
            ConnectError::BadMessage(MessageError::TooLarge { max: 256 })
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn malformed_handshakes_are_refused() {
    let garbage = answer_to(
        async |_, stream| write_frame(stream, &[1; 100]).await.unwrap(),
        false,
    )
    .await;
    assert!(
        matches!(garbage, ConnectError::BadRecord(DecodeError::Malformed)),
        "{garbage:?}"
    );

    let forged = answer_to(
        async |node, stream| {
            let mut record = record_for(node).encode();
            *record.last_mut().unwrap() ^= 1;
            write_frame(stream, &record).await.unwrap();
        },
        false,
    )
    .await;
    assert!(
        matches!(forged, ConnectError::BadRecord(DecodeError::BadSignature)),
        "{forged:?}"
    );

    let cut_short = answer_to(
        async |node, stream| {
            let record = record_for(node).encode();
            let len = u32::try_from(record.len()).unwrap();
            stream.write_all(&len.to_be_bytes()).await.unwrap();
            stream.write_all(&record[..20]).await.unwrap();
        },
        true,
    )
    .await;
    assert!(
        matches!(
            cut_short,
            ConnectError::BadMessage(MessageError::Incomplete)
        ),
        "{cut_short:?}"
    );
}

#[tokio::test]
async fn silent_peers_are_refused_in_time() {
    let nothing = answer_to(async |_, _| {}, false).await;
    assert!(matches!(nothing, ConnectError::Timeout), "{nothing:?}");

    let stalled = answer_to(
        async |_, stream| stream.write_all(&[0, 0, 0]).await.unwrap(),
        false,
    )
    .await;
    assert!(matches!(stalled, ConnectError::Timeout), "{stalled:?}");
}

#[tokio::test]
async fn a_silent_peer_can_neither_block_others_nor_send_messages() {
    let (listener, _) = start_direct().await;
    let (dialer, _) = start_direct().await;
    let peer = raw_peer(ALPN).await;
    let address = listener.address().to_iroh();
    let connecting = tokio::spawn({
        let peer = peer.clone();
        async move { peer.connect(address, ALPN).await.unwrap() }
    });
    let incoming = tokio::spawn(listener.accept().await.unwrap().accept());
    let silent = connecting.await.unwrap();
    assert!(
        timeout(Duration::from_millis(200), silent.open_uni())
            .await
            .is_err()
    );

    connect_pair(&dialer, &listener).await;
    assert!(!incoming.is_finished());
    for endpoint in [listener, dialer] {
        endpoint.close().await;
    }
    assert!(incoming.await.unwrap().is_err());
    peer.close().await;
}

#[tokio::test]
async fn another_protocol_version_is_reported_as_such() {
    let (dialer, _) = start_direct().await;
    let peer = raw_peer(b"connect/999").await;
    let address = PeerAddress::from_iroh(raw_node(&peer), &peer.addr());
    let (result, _) = tokio::join!(dialer.connect(&address), async {
        peer.accept().await.unwrap().await.map(drop)
    });
    let error = result.unwrap_err();
    assert!(
        matches!(
            error,
            ConnectError::Closed(CloseReason::IncompatibleVersion)
        ),
        "{error:?}"
    );
    dialer.close().await;
    peer.close().await;
}

#[tokio::test]
async fn an_absent_device_is_reported_in_time() {
    let (dialer, _) = start(Config {
        connect_timeout: HANDSHAKE_LIMIT,
        ..config(Relays::None)
    })
    .await;
    let absent = DeviceKey::generate().node_id();
    let unused = std::net::UdpSocket::bind(loopback()).unwrap();
    let address = PeerAddress::new(absent, vec![], vec![unused.local_addr().unwrap()]);
    let started = Instant::now();
    let error = dialer.connect(&address).await.unwrap_err();
    assert!(matches!(error, ConnectError::Timeout), "{error:?}");
    assert!(started.elapsed() < HANDSHAKE_LIMIT * 2);

    let unknown = DeviceKey::generate().node_id();
    let nowhere = PeerAddress::new(unknown, vec![], vec![]);
    let error = dialer.connect(&nowhere).await.unwrap_err();
    assert!(matches!(error, ConnectError::Unreachable(_)), "{error:?}");
    dialer.close().await;
}

#[tokio::test]
async fn closing_is_seen_by_everyone_waiting() {
    let (a, _) = start_direct().await;
    let (b, _) = start_direct().await;
    let (at_a, at_b) = connect_pair(&a, &b).await;
    let mut changes = at_b.path_changes();
    changes.next().await.unwrap();

    at_a.close();
    assert_eq!(at_a.closed().await, CloseReason::Local);
    assert_eq!(
        timeout(SOON, at_b.closed()).await.unwrap(),
        CloseReason::ByPeer
    );
    assert!(changes.next().await.is_none());
    assert_eq!(at_b.recv_datagram().await, Err(CloseReason::ByPeer));
    assert_eq!(
        at_b.recv_message().await,
        Err(MessageError::Closed(CloseReason::ByPeer))
    );
    assert_eq!(
        at_b.send_message(b"late").await,
        Err(MessageError::Closed(CloseReason::ByPeer))
    );

    let ((), incoming) = tokio::join!(b.close(), b.accept());
    assert!(incoming.is_none());
    a.close().await;
}

#[tokio::test]
async fn a_false_relay_is_told_from_a_silent_one() {
    let (_, url, _relay) = run_relay_server().await.unwrap();
    // The certificate of this relay comes from no known authority, as that of a
    // filter which answers in the name of the relay.
    let key = DeviceKey::generate();
    let (profile, record) = signed(key.node_id());
    let endpoint = Endpoint::bind(
        key,
        &profile,
        &record,
        config(Relays::Urls(vec![url.clone()])),
    )
    .await
    .unwrap();
    timeout(SOON, async {
        while endpoint.relay_state() == RelayState::NoAnswer {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(endpoint.relay_state(), RelayState::NotGenuine);
    endpoint.close().await;

    let unused = std::net::TcpListener::bind(loopback()).unwrap();
    let nobody = format!("https://{}", unused.local_addr().unwrap());
    drop(unused);
    let silent = Relays::Urls(vec![nobody.parse().unwrap()]);
    let (endpoint, _) = start(config(silent)).await;
    assert!(!endpoint.wait_for_relay(Duration::from_millis(500)).await);
    assert_eq!(endpoint.relay_state(), RelayState::NoAnswer);
    endpoint.close().await;

    let (endpoint, _) = start(config(Relays::Urls(vec![url]))).await;
    assert!(endpoint.wait_for_relay(SOON).await);
    assert_eq!(endpoint.relay_state(), RelayState::Connected);
    endpoint.close().await;
    let (endpoint, _) = start_direct().await;
    assert_eq!(endpoint.relay_state(), RelayState::NotConfigured);
    endpoint.close().await;
}

#[tokio::test]
async fn relay_only_traffic_is_reported_as_relayed() {
    let (_, url, _relay) = run_relay_server().await.unwrap();
    let relay_only = || Config {
        paths: Paths::RelayOnly,
        ..config(Relays::Urls(vec![url.clone()]))
    };
    let (a, _) = start(relay_only()).await;
    let (b, _) = start(relay_only()).await;
    assert!(a.wait_for_relay(SOON).await && b.wait_for_relay(SOON).await);
    assert_eq!(b.address().relays(), std::slice::from_ref(&url));
    assert!(b.address().direct().is_empty());

    let (at_a, at_b) = connect_pair(&a, &b).await;
    at_a.send_message(b"through the relay").await.unwrap();
    assert_eq!(at_b.recv_message().await.unwrap(), b"through the relay");
    // Long enough for a direct path to appear if one were possible.
    tokio::time::sleep(Duration::from_secs(2)).await;
    for conn in [&at_a, &at_b] {
        let path = conn.path().unwrap();
        assert_eq!(path.kind, PathKind::Relay);
        assert_eq!(path.remote(), url.to_string());
    }
    a.close().await;
    b.close().await;
}

/// Somebody who writes an address of their own into what they hand out would learn the
/// IP address of everyone who follows it, if a hidden device dialled it.
#[tokio::test]
async fn a_hidden_device_dials_no_address_that_it_is_told() {
    let (_, url, _relay) = run_relay_server().await.unwrap();
    let trap = std::net::UdpSocket::bind(loopback()).unwrap();
    trap.set_nonblocking(true).unwrap();
    let bait = vec![trap.local_addr().unwrap()];
    let (open, _) = start(config(Relays::Urls(vec![url.clone()]))).await;
    let (hidden, _) = start(Config {
        paths: Paths::RelayOnly,
        local_discovery: true,
        ..config(Relays::Urls(vec![url.clone()]))
    })
    .await;
    assert!(open.wait_for_relay(SOON).await && hidden.wait_for_relay(SOON).await);
    assert!(hidden.inner.inner().bound_sockets().is_empty());

    let address = PeerAddress::new(open.node_id(), vec![url], bait.clone());
    let (dialed, accepted) = tokio::join!(hidden.connect(&address), accept(&open));
    let (at_hidden, at_open) = (dialed.unwrap(), accepted.unwrap());
    at_hidden.send_message(b"hidden").await.unwrap();
    assert_eq!(at_open.recv_message().await.unwrap(), b"hidden");
    // Long enough to try every address that is known.
    tokio::time::sleep(Duration::from_secs(2)).await;
    for conn in [&at_hidden, &at_open] {
        assert_eq!(conn.path().unwrap().kind, PathKind::Relay);
    }
    let known = open
        .inner
        .inner()
        .remote_info(key::endpoint_id(hidden.node_id()));
    let known = known.await.unwrap();
    assert!(known.addrs().all(|known| known.addr().is_relay()));
    let caught = trap.recv_from(&mut [0; 2048]);
    assert!(caught.is_err(), "a packet reached the trap: {caught:?}");

    // The same bait catches a device that is not hidden.
    let address = PeerAddress::new(DeviceKey::generate().node_id(), vec![], bait);
    let _ = timeout(Duration::from_secs(1), open.connect(&address)).await;
    assert!(trap.recv_from(&mut [0; 2048]).is_ok());
    open.close().await;
    hidden.close().await;
}

/// Who is asked where somebody is learns that the two know each other.
#[tokio::test]
async fn nobody_outside_is_asked_for_an_address() {
    let (_, url, _relay) = run_relay_server().await.unwrap();
    for relays in [Relays::None, Relays::Urls(vec![url])] {
        let (endpoint, _) = start(Config {
            local_discovery: true,
            ..config(relays.clone())
        })
        .await;
        assert!(endpoint.inner.inner().address_lookup().unwrap().is_empty());
        assert_eq!(endpoint.inner.relays(), relays.into_urls());
        endpoint.close().await;
    }
    // The parts of the transport that would do it are not even built: they need these.
    let built = include_str!("../../../Cargo.lock");
    for package in ["iroh-mainline-address-lookup", "k256"] {
        assert!(
            !built.contains(&format!("name = \"{package}\"")),
            "{package}"
        );
    }
}

#[tokio::test]
async fn a_relayed_connection_becomes_direct_without_reconnecting() {
    let (_, url, _relay) = run_relay_server().await.unwrap();
    let (a, _) = start(config(Relays::Urls(vec![url.clone()]))).await;
    let (b, _) = start(config(Relays::Urls(vec![url]))).await;
    assert!(a.wait_for_relay(SOON).await && b.wait_for_relay(SOON).await);

    // The dialer knows only the relay, so the connection has to start there. The
    // move to a direct path can be over before `connect` returns, so the relay
    // may already be gone from the first path reported.
    let address = b.address().without_direct();
    assert!(address.direct().is_empty() && !address.relays().is_empty());
    let (dialed, accepted) = tokio::join!(a.connect(&address), accept(&b));
    let (at_a, at_b) = (dialed.unwrap(), accepted.unwrap());

    let mut changes = at_a.path_changes();
    let direct = timeout(SOON, async {
        loop {
            let path = changes.next().await.unwrap();
            if path.kind == PathKind::Direct {
                break;
            }
        }
    });
    direct.await.expect("no direct path was found");

    at_a.send_message(b"same connection").await.unwrap();
    assert_eq!(at_b.recv_message().await.unwrap(), b"same connection");
    a.close().await;
    b.close().await;
}

#[tokio::test]
async fn contradictory_settings_are_refused() {
    let (profile, foreign) = signed(DeviceKey::generate().node_id());
    let result = Endpoint::bind(
        DeviceKey::generate(),
        &profile,
        &foreign,
        config(Relays::None),
    )
    .await;
    assert!(matches!(result, Err(BindError::WrongRecord)));

    let key = DeviceKey::generate();
    let record = record_for(key.node_id());
    let result = Endpoint::bind(key, &profile, &record, config(Relays::None)).await;
    assert!(matches!(result, Err(BindError::WrongRecord)));

    for relays in [Relays::None, Relays::Urls(vec![])] {
        let key = DeviceKey::generate();
        let (profile, record) = signed(key.node_id());
        let config = Config {
            paths: Paths::RelayOnly,
            ..config(relays)
        };
        let result = Endpoint::bind(key, &profile, &record, config).await;
        assert!(matches!(result, Err(BindError::NoRelays)));
    }
}

#[test]
fn device_key_survives_storage_and_stays_out_of_debug_output() {
    let key = DeviceKey::from_secret_bytes(&[0xAB; 32]);
    let copy = DeviceKey::from_secret_bytes(&key.secret_bytes());
    assert_eq!(copy.node_id(), key.node_id());

    let text = format!("{key:?} {key:#?}").to_lowercase();
    assert!(text.contains(&key.node_id().to_string()));
    assert!(!text.contains("abab") && !text.contains("171, 171"));
}

#[test]
fn address_text_round_trips_and_bad_text_is_refused() {
    let url: RelayUrl = "https://relay.example".parse().unwrap();
    let address = PeerAddress::new(
        DeviceKey::generate().node_id(),
        vec![url],
        vec![
            "192.0.2.7:4433".parse().unwrap(),
            "[2001:db8::1]:4433".parse().unwrap(),
        ],
    );
    let text = address.to_string();
    assert_eq!(text.parse(), Ok(address.clone()));
    assert!(!format!("{address:?}").contains("192.0.2.7"));
    assert!(address.clone().without_direct().direct().is_empty());

    let too_long = "A".repeat(MAX_ADDRESS_TEXT_LEN + 1);
    let trailing = format!("{text}AAAA");
    for bad in [
        "",
        "AAAA",
        "?",
        &text[..text.len() - 4],
        &trailing,
        &too_long,
    ] {
        assert_eq!(bad.parse::<PeerAddress>(), Err(InvalidAddress), "{bad}");
    }
}

/// Carries packets between an IPv4 and an IPv6 address until it is stopped.
async fn forward(front: UdpSocket, listener: SocketAddr, alive: Arc<AtomicBool>) {
    let rear = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let (mut there, mut back) = (vec![0; 2048], vec![0; 2048]);
    let mut dialer = None;
    loop {
        // An error only means that an earlier packet found its port closed.
        tokio::select! {
            Ok((len, from)) = front.recv_from(&mut there) => {
                dialer = Some(from);
                if alive.load(Ordering::Relaxed) {
                    let _ = rear.send_to(&there[..len], listener).await;
                }
            }
            Ok((len, _)) = rear.recv_from(&mut back) => {
                if let Some(dialer) = dialer && alive.load(Ordering::Relaxed) {
                    let _ = front.send_to(&back[..len], dialer).await;
                }
            }
        }
    }
}

/// How long a connection stays on a direct path that died without a word, as
/// when a phone leaves the Wi-Fi and the system does not say so.
#[tokio::test]
#[ignore = "a measurement that takes half a minute"]
async fn time_until_a_dead_direct_path_is_left() {
    let (_, url, _relay) = run_relay_server().await.unwrap();
    let relays = Relays::Urls(vec![url]);
    let (a, _) = start(config(relays.clone())).await;
    let (b, _) = start(Config {
        bind: vec![(Ipv6Addr::LOCALHOST, 0).into()],
        ..config(relays)
    })
    .await;
    assert!(a.wait_for_relay(SOON).await && b.wait_for_relay(SOON).await);
    let front = UdpSocket::bind(loopback()).await.unwrap();
    // The two have no common address family, so this is the only direct way.
    b.inner
        .inner()
        .add_external_addr(front.local_addr().unwrap())
        .await;
    let inside = b.inner.inner().bound_sockets()[0];
    let alive = Arc::new(AtomicBool::new(true));
    let forwarder = tokio::spawn(forward(front, inside, alive.clone()));
    let address = b.address().without_direct();
    let (dialed, accepted) = tokio::join!(a.connect(&address), accept(&b));
    let conns = [dialed.unwrap(), accepted.unwrap()];

    let reach = async |conn: &Connection, kind| {
        while conn.path().is_none_or(|path| path.kind != kind) {
            // Traffic as in a call.
            let _ = conn.send_datagram(&b"media"[..]);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let both = async |kind| {
        let started = Instant::now();
        let [a, b] = &conns;
        let until = async |conn| {
            reach(conn, kind).await;
            started.elapsed()
        };
        tokio::join!(until(a), until(b))
    };
    timeout(SOON, both(PathKind::Direct)).await.unwrap();
    alive.store(false, Ordering::Relaxed);
    let left = timeout(SOON * 4, both(PathKind::Relay)).await;
    println!("left the dead path after {left:?}");
    left.unwrap();
    forwarder.abort();
    a.close().await;
    b.close().await;
}
