//! Contact requests over a local relay, without internet.
//!
//! No test expects something to happen within less than [`SOON`], and none
//! concludes from the lack of an event in a short time that it cannot happen,
//! unless something else in the test proves it.

use std::{
    net::{Ipv4Addr, SocketAddr, TcpListener},
    time::Duration,
};

use connect_core::{
    DecodeError,
    contact_request::{Admission, ContactRequests, RequestState},
    identity::{DeviceRecord, InviteAddressProof, ProfileId, ProfileKey},
    invite::{Invite, InviteBook, InviteSecret, ONE_TIME_LIFETIME_SECS},
};
use iroh::{
    EndpointAddr, EndpointId, RelayMode, TransportAddr,
    endpoint::{QuicTransportConfig, presets},
    test_utils::run_relay_server,
    tls::CaTlsConfig,
};
use tokio::time::timeout;

use crate::{
    ALPN, Answer, BindError, CloseReason, Config, ConnectError, ContactError, DeviceKey, Endpoint,
    FILE_PIECE, FileHeader, INVITE_ALPN, IncomingRequest, Introduction, InviteEndpoint, InviteKey,
    MAX_INTRODUCTION_RELAYS, MessageError, PeerAddress, ReceivedRequest, RelayUrl, Relays,
    Stranger,
    connection::{read_part, write_frame, write_part},
    key,
    tests::classical_only,
};

const SOON: Duration = Duration::from_secs(20);
const NOW: u64 = 1_800_000_000;
const LATER: u64 = NOW + 100 * ONE_TIME_LIFETIME_SECS;

/// The relay of a test has a certificate that nobody else trusts.
fn test_relay() -> CaTlsConfig {
    CaTlsConfig::insecure_skip_verify()
}

fn loopback() -> SocketAddr {
    (Ipv4Addr::LOCALHOST, 0).into()
}

async fn read(incoming: IncomingRequest) -> Result<ReceivedRequest, ContactError> {
    match incoming.meet().await? {
        Stranger::Request(request) => Ok(request),
        Stranger::Member(_) => panic!("nobody here is in a group"),
        Stranger::File(_) => panic!("nobody here asks for a file"),
    }
}

/// Recognises one expected outcome.
type Check<T> = fn(&T) -> bool;

/// One installation of the app: a profile, a device and an invite address.
struct Person {
    name: &'static str,
    profile: ProfileKey,
    device: DeviceKey,
    invite_key: InviteKey,
    relays: Vec<RelayUrl>,
    endpoint: InviteEndpoint,
    requests: ContactRequests,
}

async fn open(
    profile: &ProfileKey,
    key: &InviteKey,
    relays: &[RelayUrl],
    limit: Duration,
) -> InviteEndpoint {
    let proof = InviteAddressProof::issue(profile, key.address());
    let key = InviteKey::from_secret_bytes(&key.secret_bytes());
    let relays = Relays::Urls(relays.to_vec());
    let endpoint = InviteEndpoint::bind_with(key, &proof, relays, limit, Some(test_relay()))
        .await
        .unwrap();
    assert!(endpoint.wait_for_relay(SOON).await);
    endpoint
}

impl Person {
    async fn new(name: &'static str, relays: &[RelayUrl]) -> Self {
        Self::with_limit(name, relays, SOON).await
    }

    async fn with_limit(name: &'static str, relays: &[RelayUrl], limit: Duration) -> Self {
        let profile = ProfileKey::generate().unwrap();
        let invite_key = InviteKey::generate();
        Self {
            name,
            endpoint: open(&profile, &invite_key, relays, limit).await,
            requests: ContactRequests::new(InviteBook::new(profile.public())),
            profile,
            device: DeviceKey::generate(),
            invite_key,
            relays: relays.to_vec(),
        }
    }

    /// Everything that is not stored is gone afterwards.
    async fn restart(&mut self) {
        self.endpoint.close().await;
        self.requests = ContactRequests::from_bytes(&self.requests.to_bytes()).unwrap();
        self.endpoint = open(&self.profile, &self.invite_key, &self.relays, SOON).await;
    }

    fn id(&self) -> ProfileId {
        self.profile.public()
    }

    fn record(&self) -> DeviceRecord {
        DeviceRecord::issue(&self.profile, self.device.node_id(), 1, 0)
    }

    fn introduction(&self) -> Introduction {
        Introduction::new(self.record(), self.relays.clone())
    }

    fn proof(&self) -> InviteAddressProof {
        InviteAddressProof::issue(&self.profile, self.endpoint.address())
    }

    fn invite(&mut self, one_time: bool) -> Invite {
        let (address, hint) = (self.endpoint.address(), self.endpoint.relay_hint());
        assert!(hint.is_some());
        let invite = if one_time {
            Invite::one_time(&self.profile, address, hint, NOW)
        } else {
            Invite::permanent(&self.profile, address, hint, None)
        };
        // As the other person gets it.
        let invite = Invite::parse(&invite.unwrap().to_link()).unwrap();
        self.requests.invites_mut().register(&invite).unwrap();
        invite
    }

    /// Does what the app does with the next stranger.
    async fn serve(&mut self, now: u64) -> Result<Option<Introduction>, ContactError> {
        let request = read(self.endpoint.receive().await.unwrap()).await?;
        let admission =
            self.requests
                .receive(request.profile(), request.name(), request.secret(), now);
        match admission {
            Ok(Admission::Waiting) => request.wait().await,
            Ok(Admission::Approved) => {
                return request.approve(&self.introduction()).await.map(Some);
            }
            Err(_) => request.refuse(),
        }
        Ok(None)
    }

    async fn ask(&self, invite: &Invite) -> Result<Answer, ContactError> {
        let introduction = self.introduction();
        self.endpoint
            .request(invite, self.name, &introduction)
            .await
    }

    async fn close(self) {
        self.endpoint.close().await;
    }
}

/// One attempt by `joiner`, handled by `inviter`.
async fn attempt(joiner: &Person, invite: &Invite, inviter: &mut Person, now: u64) -> Answer {
    let (answer, served) = tokio::join!(joiner.ask(invite), inviter.serve(now));
    served.unwrap();
    answer.unwrap()
}

/// A peer that follows no rules. Unlike ours it has IP addresses and is willing
/// to make direct connections.
///
/// It sends every packet by itself, as macOS does, so that a test which floods a
/// queue of iroh fails on every system.
async fn raw_peer(relay: &RelayUrl, alpn: &[u8]) -> iroh::Endpoint {
    let config = QuicTransportConfig::builder()
        .enable_segmentation_offload(false)
        .build();
    let builder = iroh::Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::custom([relay.clone()]))
        .clear_ip_transports()
        .bind_addr(loopback())
        .unwrap()
        .transport_config(config)
        .ca_tls_config(test_relay())
        .alpns(vec![alpn.to_vec()]);
    let peer = builder.bind().await.unwrap();
    timeout(SOON, peer.online()).await.unwrap();
    peer
}

fn at_relay(id: EndpointId, relay: &RelayUrl) -> EndpointAddr {
    EndpointAddr::new(id).with_relay_url(relay.clone())
}

fn address_of(endpoint: &InviteEndpoint, relay: &RelayUrl) -> EndpointAddr {
    at_relay(key::invite_endpoint_id(endpoint.address()), relay)
}

/// Whether `peer` has learned any IP address of `id`.
async fn knows_ip_of(peer: &iroh::Endpoint, id: EndpointId) -> bool {
    let info = peer.remote_info(id).await.expect("a recently used peer");
    let mut addrs = info.addrs().map(iroh::endpoint::TransportAddrInfo::addr);
    addrs.any(|addr| matches!(addr, TransportAddr::Ip(_)))
}

/// Our endpoint has no IP address to give away, however long a peer waits.
fn assert_no_ip(endpoint: &InviteEndpoint) {
    assert!(endpoint.inner.inner().bound_sockets().is_empty());
    assert_eq!(endpoint.inner.addr().ip_addrs().count(), 0);
}

fn contains(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|window| window == part)
}

/// A request in the wire format.
fn request_bytes(secret: &InviteSecret, proof: &[u8], name: &str) -> Vec<u8> {
    postcard::to_stdvec(&(secret, proof, name)).unwrap()
}

/// All that a stranger sees after sending `request`: the reply, if any, and how
/// the connection ended.
async fn reaction_to(peer: &iroh::Endpoint, to: EndpointAddr, request: &[u8]) -> (Vec<u8>, String) {
    let conn = peer.connect(to, INVITE_ALPN).await.unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_part(&mut send, request).await.unwrap();
    let reply = read_part(&mut recv, 10_000).await;
    if reply.is_ok() {
        conn.close(0u32.into(), b"");
    }
    let end = format!("{:?}", conn.closed().await);
    (reply.unwrap_or_default(), end)
}

#[tokio::test]
async fn a_decision_made_later_reaches_the_person_who_asks_again() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let relays = [relay];
    let (mut inviter, mut joiner) = tokio::join!(
        Person::new("Inviter", &relays),
        Person::new("Joiner", &relays)
    );
    let invite = inviter.invite(true);
    assert_eq!(
        attempt(&joiner, &invite, &mut inviter, NOW).await,
        Answer::Waiting
    );
    assert_eq!(inviter.requests.requests()[0].name(), "Joiner");

    // Both apps restart, and the invite itself expires.
    tokio::join!(inviter.restart(), joiner.restart());
    assert_eq!(
        attempt(&joiner, &invite, &mut inviter, LATER).await,
        Answer::Waiting
    );

    assert!(inviter.requests.approve(joiner.id()));
    inviter.restart().await;
    // Asking twice is what happens when the first answer gets lost.
    for _ in 0..2 {
        let (answer, served) = tokio::join!(joiner.ask(&invite), inviter.serve(LATER));
        assert_eq!(answer.unwrap(), Answer::Approved(inviter.introduction()));
        assert_eq!(served.unwrap(), Some(joiner.introduction()));
    }

    // What they learned is enough for an ordinary connection.
    let to_inviter = inviter.introduction().address();
    let mut ordinary = Vec::new();
    for person in [&inviter, &joiner] {
        let key = DeviceKey::from_secret_bytes(&person.device.secret_bytes());
        let config = Config {
            bind: vec![loopback()],
            connect_timeout: SOON,
            ..Config::new(Relays::Urls(relays.to_vec()))
        };
        let endpoint = Endpoint::bind_with(
            key,
            &person.profile,
            &person.record(),
            config,
            Some(test_relay()),
        )
        .await
        .unwrap();
        assert!(endpoint.wait_for_relay(SOON).await);
        ordinary.push(endpoint);
    }
    let (at_joiner, at_inviter) = tokio::join!(ordinary[1].connect(&to_inviter), async {
        ordinary[0].accept().await.unwrap().accept().await
    });
    assert_eq!(at_joiner.unwrap().record(), &inviter.record());
    assert_eq!(at_inviter.unwrap().record(), &joiner.record());
    tokio::join!(
        ordinary[0].close(),
        ordinary[1].close(),
        inviter.close(),
        joiner.close()
    );
}

#[tokio::test]
async fn a_declined_person_is_refused_until_invited_again() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let relays = [relay];
    let (mut inviter, joiner) = tokio::join!(
        Person::new("Inviter", &relays),
        Person::new("Joiner", &relays)
    );
    let public = inviter.invite(false);
    let _ = attempt(&joiner, &public, &mut inviter, NOW).await;
    assert!(inviter.requests.decline(joiner.id()));
    for _ in 0..2 {
        assert_eq!(
            attempt(&joiner, &public, &mut inviter, NOW).await,
            Answer::Refused
        );
    }
    let personal = inviter.invite(true);
    assert_eq!(
        attempt(&joiner, &personal, &mut inviter, NOW).await,
        Answer::Waiting
    );
    tokio::join!(inviter.close(), joiner.close());
}

#[tokio::test]
async fn a_one_time_invite_admits_only_the_first_person() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let relays = [relay];
    let (mut inviter, first, second) = tokio::join!(
        Person::new("Inviter", &relays),
        Person::new("First", &relays),
        Person::new("Second", &relays)
    );
    let invite = inviter.invite(true);
    assert_eq!(
        attempt(&first, &invite, &mut inviter, NOW).await,
        Answer::Waiting
    );
    assert_eq!(
        attempt(&second, &invite, &mut inviter, NOW).await,
        Answer::Refused
    );
    assert_eq!(
        attempt(&first, &invite, &mut inviter, NOW).await,
        Answer::Waiting
    );
    assert_eq!(inviter.requests.requests().len(), 1);
    tokio::join!(inviter.close(), first.close(), second.close());
}

#[tokio::test]
async fn every_refusal_looks_the_same_from_outside() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let relays = [relay.clone()];
    let mut inviter = Person::new("Inviter", &relays).await;
    let good = inviter.invite(false);
    let revoked = inviter.invite(false);
    inviter.requests.invites_mut().revoke(revoked.secret());
    let used = inviter.invite(true);
    let someone = ProfileKey::generate().unwrap().public();
    let _ = inviter
        .requests
        .receive(someone, "Someone", used.secret(), NOW);
    let expired = inviter.invite(true);

    let peer = raw_peer(&relay, INVITE_ALPN).await;
    let stranger = ProfileKey::generate().unwrap();
    let as_address = |id: EndpointId| {
        let bytes = *id.as_bytes();
        connect_core::identity::InviteAddress::from_bytes(bytes).unwrap()
    };
    let proof = InviteAddressProof::issue(&stranger, as_address(peer.id())).encode();
    let record = DeviceRecord::issue(&stranger, key::node_id(peer.id()).unwrap(), 1, 0).encode();
    let stolen = InviteAddressProof::issue(&stranger, InviteKey::generate().address()).encode();
    let mut forged = proof.clone();
    *forged.last_mut().unwrap() ^= 1;
    let to = address_of(&inviter.endpoint, &relay);

    // Not refused, so the messages built here are proper ones. Declined next.
    let proper = request_bytes(good.secret(), &proof, "Stranger");
    let (seen, served) = tokio::join!(reaction_to(&peer, to.clone(), &proper), inviter.serve(NOW));
    served.unwrap();
    assert_eq!(seen.0, [0], "waiting");
    assert!(inviter.requests.decline(stranger.public()));
    let state = inviter.requests.requests().last().unwrap().state();
    assert_eq!(state, RequestState::Declined);

    let wrong = InviteSecret::from_bytes([7; 16]);
    let refused_by_app = [
        (proper.clone(), "declined"),
        (request_bytes(&wrong, &proof, "Stranger"), "wrong secret"),
        (request_bytes(revoked.secret(), &proof, "S"), "revoked"),
        (request_bytes(used.secret(), &proof, "S"), "used"),
        (request_bytes(expired.secret(), &proof, "S"), "expired"),
    ];
    for (request, what) in refused_by_app {
        let (seen, served) = tokio::join!(
            reaction_to(&peer, to.clone(), &request),
            inviter.serve(LATER)
        );
        assert!(served.unwrap().is_none());
        check_refusal(&seen, what);
    }

    let secret = good.secret();
    let refused_here: [(_, Check<ContactError>); 7] = [
        (request_bytes(secret, &record, "S"), |e| {
            matches!(e, ContactError::BadProof(_))
        }),
        (request_bytes(secret, &stolen, "S"), |e| {
            matches!(e, ContactError::WrongAddress)
        }),
        (request_bytes(secret, &forged, "S"), |e| {
            matches!(e, ContactError::BadProof(DecodeError::BadSignature))
        }),
        (request_bytes(secret, &proof, "a\nb"), |e| {
            matches!(e, ContactError::InvalidName)
        }),
        (vec![1; 100], |e| matches!(e, ContactError::Malformed)),
        ([&proper[..], &[0]].concat(), |e| {
            matches!(e, ContactError::Malformed)
        }),
        (vec![0; 513], |e| {
            matches!(
                e,
                ContactError::Connection(ConnectError::BadMessage(MessageError::TooLarge {
                    max: 512
                }))
            )
        }),
    ];
    for (index, (request, is_expected)) in refused_here.into_iter().enumerate() {
        let (seen, served) =
            tokio::join!(reaction_to(&peer, to.clone(), &request), inviter.serve(NOW));
        let error = served.unwrap_err();
        assert!(is_expected(&error), "{index}: {error:?}");
        check_refusal(&seen, &format!("bad request {index}"));
    }
    assert!(!knows_ip_of(&peer, to.id).await);
    peer.close().await;
    inviter.close().await;
}

fn check_refusal((reply, end): &(Vec<u8>, String), what: &str) {
    assert!(reply.is_empty(), "{what}");
    assert_eq!(
        end, "ApplicationClosed(ApplicationClose { error_code: 1, reason: b\"\" })",
        "{what}"
    );
}

#[tokio::test]
async fn an_invite_address_proof_does_not_open_an_ordinary_connection() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let person = Person::new("Person", std::slice::from_ref(&relay)).await;
    let config = Config {
        bind: vec![loopback()],
        connect_timeout: SOON,
        ..Config::new(Relays::None)
    };
    let key = DeviceKey::from_secret_bytes(&person.device.secret_bytes());
    let endpoint = Endpoint::bind(key, &person.profile, &person.record(), config)
        .await
        .unwrap();
    let peer = raw_peer(&relay, ALPN).await;
    let to = endpoint.address().to_iroh();
    let hostile = async {
        let conn = peer.connect(to, ALPN).await.unwrap();
        let (mut send, _recv) = conn.open_bi().await.unwrap();
        write_frame(&mut send, &person.proof().encode())
            .await
            .unwrap();
        conn.closed().await
    };
    let (result, _) = tokio::join!(
        async { endpoint.accept().await.unwrap().accept().await },
        hostile
    );
    let error = result.unwrap_err();
    assert!(matches!(error, ConnectError::BadRecord(_)), "{error:?}");
    endpoint.close().await;
    peer.close().await;
    person.close().await;
}

#[tokio::test]
async fn a_hostile_stranger_learns_neither_ip_nor_device() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let mut inviter = Person::new("Inviter", std::slice::from_ref(&relay)).await;
    let invite = inviter.invite(false);
    let device = *inviter.device.node_id().as_bytes();
    let link = Invite::parse(&invite.to_link()).unwrap();
    assert_ne!(link.address().as_bytes(), &device);
    assert!(!contains(
        format!("{link:?}").as_bytes(),
        inviter.device.node_id().to_string().as_bytes()
    ));

    let peer = raw_peer(&relay, INVITE_ALPN).await;
    let stranger = ProfileKey::generate().unwrap();
    let address = connect_core::identity::InviteAddress::from_bytes(*peer.id().as_bytes()).unwrap();
    let proof = InviteAddressProof::issue(&stranger, address).encode();
    let request = request_bytes(invite.secret(), &proof, "Stranger");
    let to = address_of(&inviter.endpoint, &relay);
    let id = to.id;

    // The peer keeps the connection after the answer, to look for a direct path.
    let hostile = async {
        let conn = peer.connect(to, INVITE_ALPN).await.unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        write_part(&mut send, &request).await.unwrap();
        let reply = read_part(&mut recv, 10_000).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!knows_ip_of(&peer, id).await);
        for path in &conn.paths() {
            assert!(matches!(path.remote_addr(), TransportAddr::Relay(_)));
        }
        conn.close(0u32.into(), b"");
        reply
    };
    let (reply, served) = tokio::join!(hostile, inviter.serve(NOW));
    served.unwrap();
    assert_eq!(reply, [0], "one byte that says waiting");
    // One second proves little by itself. This holds at any time.
    assert_no_ip(&inviter.endpoint);

    // The same peer does find the address of an ordinary endpoint, so the check
    // above can fail.
    let config = Config {
        bind: vec![loopback()],
        connect_timeout: SOON,
        ..Config::new(Relays::Urls(vec![relay.clone()]))
    };
    let ordinary = Endpoint::bind_with(
        DeviceKey::from_secret_bytes(&inviter.device.secret_bytes()),
        &inviter.profile,
        &inviter.record(),
        config,
        Some(test_relay()),
    )
    .await
    .unwrap();
    assert!(ordinary.wait_for_relay(SOON).await);
    let id = key::endpoint_id(ordinary.node_id());
    let accepting = tokio::spawn({
        let ordinary = ordinary.clone();
        async move { ordinary.accept().await.unwrap().accept().await }
    });
    let conn = peer.connect(at_relay(id, &relay), ALPN).await.unwrap();
    timeout(SOON, async {
        while !knows_ip_of(&peer, id).await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("an ordinary endpoint reveals its address");
    drop(conn);
    ordinary.close().await;
    accepting.abort();
    peer.close().await;
    inviter.close().await;
}

#[tokio::test]
async fn a_hostile_inviter_learns_neither_ip_nor_device() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let joiner = Person::new("Joiner", std::slice::from_ref(&relay)).await;
    let peer = raw_peer(&relay, INVITE_ALPN).await;
    let hostile = ProfileKey::generate().unwrap();
    let address = connect_core::identity::InviteAddress::from_bytes(*peer.id().as_bytes()).unwrap();
    let invite = Invite::permanent(&hostile, address, Some(relay.to_string()), None).unwrap();
    let own_id = key::invite_endpoint_id(joiner.endpoint.address());

    // Neither saying "waiting" nor approving with a record that is not its own
    // brings the hostile inviter more than the request.
    let stolen = DeviceRecord::issue(
        &ProfileKey::generate().unwrap(),
        DeviceKey::generate().node_id(),
        1,
        0,
    );
    let not_a_record = InviteAddressProof::issue(&hostile, address).encode();
    let approval = |record: Vec<u8>| {
        let relays: Vec<String> = vec![];
        [vec![1], postcard::to_stdvec(&(record, relays)).unwrap()].concat()
    };
    let too_many = {
        let node = DeviceKey::generate().node_id();
        let record = DeviceRecord::issue(&hostile, node, 1, 0).encode();
        let relays = vec![relay.to_string(); MAX_INTRODUCTION_RELAYS + 1];
        [vec![1], postcard::to_stdvec(&(record, relays)).unwrap()].concat()
    };
    let replies: [(_, Check<Result<Answer, ContactError>>); 5] = [
        (vec![0], |r| matches!(r, Ok(Answer::Waiting))),
        (approval(stolen.encode()), |r| {
            matches!(r, Err(ContactError::WrongProfile))
        }),
        (approval(not_a_record), |r| {
            matches!(r, Err(ContactError::Connection(ConnectError::BadRecord(_))))
        }),
        (too_many, |r| matches!(r, Err(ContactError::Malformed))),
        (vec![9, 9], |r| matches!(r, Err(ContactError::Malformed))),
    ];
    for (reply, is_expected) in replies {
        let serve = async {
            let conn = peer.accept().await.unwrap().await.unwrap();
            assert_eq!(conn.remote_id(), own_id);
            let (mut send, mut recv) = conn.accept_bi().await.unwrap();
            let request = read_part(&mut recv, 10_000).await.unwrap();
            write_part(&mut send, &reply).await.unwrap();
            let rest = read_part(&mut recv, 10_000).await;
            assert!(rest.is_err(), "{rest:?}");
            assert!(!knows_ip_of(&peer, own_id).await);
            request
        };
        let (result, request) = tokio::join!(joiner.ask(&invite), serve);
        assert!(is_expected(&result), "{result:?}");
        // The profile is there, so the search works.
        assert!(contains(&request, joiner.id().as_bytes()));
        assert!(!contains(&request, joiner.device.node_id().as_bytes()));
    }
    assert_no_ip(&joiner.endpoint);
    peer.close().await;
    joiner.close().await;
}

#[tokio::test]
async fn an_invite_cannot_send_people_to_a_foreign_relay() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let joiner = Person::new("Joiner", std::slice::from_ref(&relay)).await;
    let trap = TcpListener::bind(loopback()).unwrap();
    trap.set_nonblocking(true).unwrap();
    let trap_url = format!("https://{}", trap.local_addr().unwrap());
    let hostile = ProfileKey::generate().unwrap();
    let address = InviteKey::generate().address();
    for hint in [trap_url.as_str(), "not a url"] {
        let invite = Invite::permanent(&hostile, address, Some(hint.into()), None).unwrap();
        let error = joiner.ask(&invite).await.unwrap_err();
        assert!(matches!(error, ContactError::UnknownRelay), "{error:?}");
    }
    let nobody = trap.accept().map(drop).unwrap_err();
    assert_eq!(nobody.kind(), std::io::ErrorKind::WouldBlock);

    // iroh itself does connect to a relay it was not configured with. That is why
    // the check is needed.
    let peer = raw_peer(&relay, INVITE_ALPN).await;
    let to = at_relay(key::invite_endpoint_id(address), &trap_url.parse().unwrap());
    let connecting = tokio::spawn({
        let peer = peer.clone();
        async move { peer.connect(to, INVITE_ALPN).await.map(drop) }
    });
    timeout(SOON, async {
        while trap.accept().is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the foreign relay sees the caller");
    connecting.abort();
    peer.close().await;
    joiner.close().await;
}

#[tokio::test]
async fn an_inviter_who_moved_to_another_known_relay_is_found() {
    let (_, old, _old_server) = run_relay_server().await.unwrap();
    let (_, new, _new_server) = run_relay_server().await.unwrap();
    let both = [old.clone(), new.clone()];
    let (mut inviter, joiner) = tokio::join!(
        Person::new("Inviter", std::slice::from_ref(&new)),
        Person::new("Joiner", &both)
    );
    for hint in [Some(old.to_string()), None] {
        let address = inviter.endpoint.address();
        let invite = Invite::permanent(&inviter.profile, address, hint, None).unwrap();
        inviter.requests.invites_mut().register(&invite).unwrap();
        assert_eq!(
            attempt(&joiner, &invite, &mut inviter, NOW).await,
            Answer::Waiting
        );
    }
    tokio::join!(inviter.close(), joiner.close());
}

#[tokio::test]
async fn silent_strangers_are_dropped_and_do_not_block_others() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let relays = [relay.clone()];
    let joiner = Person::new("Joiner", &relays).await;
    let peer = raw_peer(&relay, INVITE_ALPN).await;
    let mut inviter = Person::new("Inviter", &relays).await;
    let invite = inviter.invite(true);
    let to = address_of(&inviter.endpoint, &relay);
    let silent = tokio::spawn({
        let peer = peer.clone();
        async move { peer.connect(to, INVITE_ALPN).await }
    });
    let reading = tokio::spawn(read(inviter.endpoint.receive().await.unwrap()));
    let silent = silent.await.unwrap().unwrap();
    assert_eq!(
        attempt(&joiner, &invite, &mut inviter, NOW).await,
        Answer::Waiting
    );
    drop(silent);
    assert!(timeout(SOON, reading).await.unwrap().unwrap().is_err());
    inviter.close().await;

    let hasty = Person::with_limit("Hasty", &relays, Duration::from_secs(1)).await;
    let to = address_of(&hasty.endpoint, &relay);
    let (read, _conn) = tokio::join!(
        async { read(hasty.endpoint.receive().await.unwrap()).await },
        // It may be too late already on a slow machine, which is the same to us.
        peer.connect(to, INVITE_ALPN)
    );
    let error = read.unwrap_err();
    assert!(
        matches!(error, ContactError::Connection(ConnectError::Timeout)),
        "{error:?}"
    );
    hasty.close().await;
    peer.close().await;
    joiner.close().await;
}

#[tokio::test]
async fn the_number_of_strangers_at_once_is_limited() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let inviter = Person::new("Inviter", std::slice::from_ref(&relay)).await;
    let to = address_of(&inviter.endpoint, &relay);
    // Real strangers have a device each. One device must not stand for more than
    // a few: iroh queues only 16 packets from one device to another before they
    // are connected and drops the rest, and all dials repeat theirs in step.
    let mut starting = tokio::task::JoinSet::new();
    for _ in 0..5 {
        let relay = relay.clone();
        starting.spawn(async move { raw_peer(&relay, INVITE_ALPN).await });
    }
    let peers = starting.join_all().await;
    let mut dialing = tokio::task::JoinSet::new();
    for number in 0..33 {
        let (peer, to) = (peers[number % peers.len()].clone(), to.clone());
        dialing.spawn(async move { peer.connect(to, INVITE_ALPN).await.map(drop) });
    }
    let mut held = Vec::new();
    while held.len() < 32 {
        held.push(
            timeout(SOON, inviter.endpoint.receive())
                .await
                .unwrap()
                .unwrap(),
        );
    }
    let next = timeout(Duration::from_millis(200), inviter.endpoint.receive());
    assert!(next.await.is_err());
    held.pop();
    assert!(timeout(SOON, inviter.endpoint.receive()).await.is_ok());
    drop(held);
    dialing.shutdown().await;
    let mut closing = tokio::task::JoinSet::new();
    for peer in peers {
        closing.spawn(async move { peer.close().await });
    }
    closing.join_all().await;
    inviter.close().await;
}

#[tokio::test]
async fn contradictory_settings_and_requests_are_refused_before_connecting() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let mut person = Person::new("Person", std::slice::from_ref(&relay)).await;

    let bind = |proof: InviteAddressProof, relays| async move {
        let key = InviteKey::from_secret_bytes(&[5; 32]);
        InviteEndpoint::bind(key, &proof, relays, SOON).await
    };
    let own = InviteKey::from_secret_bytes(&[5; 32]).address();
    let own = InviteAddressProof::issue(&person.profile, own);
    let relays = Relays::Urls(vec![relay]);
    let result = bind(person.proof(), relays).await;
    assert!(matches!(result, Err(BindError::WrongProof)));
    for relays in [Relays::None, Relays::Urls(vec![])] {
        let result = bind(own.clone(), relays).await;
        assert!(matches!(result, Err(BindError::NoRelays)));
    }

    let invite = person.invite(false);
    let error = person.ask(&invite).await.unwrap_err();
    assert!(matches!(error, ContactError::OwnInvite), "{error:?}");

    let other = ProfileKey::generate().unwrap();
    let address = InviteKey::generate().address();
    let invite = Invite::permanent(&other, address, None, None).unwrap();
    let foreign = DeviceRecord::issue(&other, person.device.node_id(), 1, 0);
    let foreign = Introduction::new(foreign, vec![]);
    let request = person.endpoint.request(&invite, "Person", &foreign);
    let error = request.await.unwrap_err();
    assert!(matches!(error, ContactError::WrongProfile), "{error:?}");
    let own = person.introduction();
    let error = person.endpoint.request(&invite, " ", &own).await;
    assert!(matches!(error, Err(ContactError::InvalidName)));
    person.close().await;
}

#[test]
fn an_introduction_names_a_few_relays_and_no_ip_address() {
    let person = ProfileKey::generate().unwrap();
    let node = DeviceKey::generate().node_id();
    let record = DeviceRecord::issue(&person, node, 1, 0);
    let url = |host: &str| format!("https://{host}").parse::<RelayUrl>().unwrap();
    let mut relays = vec![url(&format!("relay.example/{}", "a".repeat(300)))];
    relays.extend((0..6).map(|n| url(&format!("relay{n}.example"))));
    let introduction = Introduction::new(record, relays.clone());
    let address: PeerAddress = introduction.address();
    assert_eq!(address.node(), node);
    assert_eq!(address.relays(), &relays[1..=MAX_INTRODUCTION_RELAYS]);
    assert!(address.direct().is_empty());
}

#[tokio::test]
async fn a_stranger_without_post_quantum_keys_is_not_heard() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let relays = [relay.clone()];
    let inviter = Person::new("Anna", &relays).await;
    let builder = iroh::Endpoint::builder(presets::Minimal)
        .crypto_provider(classical_only())
        .relay_mode(RelayMode::custom([relay.clone()]))
        .ca_tls_config(test_relay())
        .clear_ip_transports();
    let peer = builder.bind().await.unwrap();
    timeout(SOON, peer.online()).await.unwrap();

    let dial = async {
        let address = address_of(&inviter.endpoint, &relay);
        // The refusal can come before or after the dialer is done.
        if let Ok(conn) = peer.connect(address, INVITE_ALPN).await {
            timeout(SOON, conn.closed()).await.unwrap();
        }
    };
    let met = async { inviter.endpoint.receive().await.unwrap().meet().await };
    let (answer, ()) = tokio::join!(met, dial);
    let refused = matches!(
        answer,
        Err(ContactError::Connection(ConnectError::NotPostQuantum))
    );
    assert!(refused, "{:?}", answer.map(drop));
}

/// A file goes to whoever shows the code, without a request and without a contact.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_goes_to_whoever_shows_its_code() {
    let (_, relay, _server) = run_relay_server().await.unwrap();
    let (giver, taker) = tokio::join!(
        Person::new("Ира", std::slice::from_ref(&relay)),
        Person::new("Олег", std::slice::from_ref(&relay))
    );
    let (address, hint) = (giver.endpoint.address(), giver.endpoint.relay_hint());
    let code = Invite::one_time(&giver.profile, address, hint, NOW).unwrap();
    let code = Invite::parse(&code.to_text()).unwrap();
    // Several pieces, and not all of the same length.
    let content: Vec<u8> = (0..3 * FILE_PIECE + 1_000)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    let header = FileHeader {
        name: "photo.jpg".into(),
        size: content.len() as u64,
        hash: *blake3::hash(&content).as_bytes(),
    };

    let secret = code.secret().clone();
    let (sent, announced) = (content.clone(), header.clone());
    let endpoint = giver.endpoint.clone();
    let serving = tokio::spawn(async move {
        // The first one is refused, the second gets the file.
        for refuses in [true, false] {
            let incoming = endpoint.receive().await.unwrap();
            let Stranger::File(mut ask) = incoming.meet().await.unwrap() else {
                panic!("a file was asked for");
            };
            assert_eq!(*ask.secret(), secret);
            if refuses {
                ask.refuse();
                continue;
            }
            ask.begin(&announced).await.unwrap();
            for piece in sent.chunks(FILE_PIECE) {
                ask.piece(piece).await.unwrap();
            }
            ask.finish().await.unwrap();
        }
    });

    let refused = taker.endpoint.fetch_file(&code).await.unwrap_err();
    assert!(
        matches!(
            refused,
            ContactError::Connection(ConnectError::Closed(CloseReason::Refused))
        ),
        "{refused:?}"
    );
    let mut download = taker.endpoint.fetch_file(&code).await.unwrap();
    assert_eq!(*download.header(), header);
    let mut arrived = Vec::new();
    while let Some(piece) = download.piece().await.unwrap() {
        arrived.extend(piece);
    }
    assert_eq!(arrived, content);
    download.received().await;
    timeout(SOON, serving).await.unwrap().unwrap();
    // One's own code leads nowhere.
    let own = giver.endpoint.fetch_file(&code).await.unwrap_err();
    assert!(matches!(own, ContactError::OwnInvite), "{own:?}");
}
