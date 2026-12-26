//! The whole gateway between a contact and imitations of Google and Apple.

mod imitation;

use std::{
    fs,
    net::{Ipv4Addr, SocketAddr},
    process::{Child, Command},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

use connect_gateway::{ApnsConfig, Clock, Config, FcmConfig, Limits, Rate, Server};
use connect_push::{
    MAX_REQUEST_LEN, Permission, PhoneAddress, PublicKey, REVOKE_PATH, Reply, RevocationKey,
    RevokeRequest, SecretKey, VALIDITY, WAKE_PATH, WakeKind, WakeRequest,
};
use imitation::{Apple, Google, KEY_ID, Planned, TEAM, TOPIC, Tls, answer, apns_error, fcm_error};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, timeout},
};

const ANDROID_TOKEN: &str = "synthetic-android:token_1";
const DAY: u64 = 24 * 60 * 60;

/// Both services, the files of a gateway and a clock.
struct World {
    folder: TempDir,
    google: Google,
    apple: Apple,
    /// The time of the gateway and of Google.
    now: Arc<AtomicU64>,
    apple_now: Arc<AtomicU64>,
    config: Config,
    gateway_key: PublicKey,
}

struct Running {
    address: SocketAddr,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl World {
    async fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        let start = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let now = Arc::new(AtomicU64::new(start));
        let apple_now = Arc::new(AtomicU64::new(start));
        let tls = Tls::new();
        fs::write(path("ca.pem"), &tls.pem).unwrap();
        let google = Google::start(&tls, now.clone(), &path("account.json")).await;
        let apple = Apple::start(&tls, apple_now.clone(), &path("apple.p8")).await;
        let key = SecretKey::generate().unwrap();
        fs::write(path("gateway.key"), key.to_secret_text().as_bytes()).unwrap();
        let clock = now.clone();
        let config = Config {
            listen: (Ipv4Addr::LOCALHOST, 0).into(),
            key_file: path("gateway.key"),
            old_key_files: Vec::new(),
            revocations_file: path("revoked"),
            client_address_header: None,
            ca_file: Some(path("ca.pem")),
            fcm: Some(FcmConfig {
                service_account_file: path("account.json"),
                url: google.service.url.clone(),
            }),
            apns: Some(ApnsConfig {
                key_file: path("apple.p8"),
                key_id: KEY_ID.into(),
                team_id: TEAM.into(),
                topic: TOPIC.into(),
                environment: connect_gateway::ApnsEnvironment::Production,
                url: Some(apple.service.url.clone()),
            }),
            limits: Limits::default(),
            clock: Clock::new(move || {
                SystemTime::UNIX_EPOCH + Duration::from_secs(clock.load(Ordering::Relaxed))
            }),
        };
        Self {
            folder,
            google,
            apple,
            now,
            apple_now,
            config,
            gateway_key: key.public(),
        }
    }

    async fn run(&self) -> Running {
        let server = Server::bind(&self.config).await.unwrap();
        let address = server.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(server.run(async {
            let _ = stopped.await;
        }));
        Running {
            address,
            stop,
            task,
        }
    }

    fn time(&self) -> u64 {
        self.now.load(Ordering::Relaxed)
    }

    fn pass(&self, seconds: u64) {
        self.now.fetch_add(seconds, Ordering::Relaxed);
        self.apple_now.fetch_add(seconds, Ordering::Relaxed);
    }

    fn permission(&self, address: PhoneAddress) -> Permission {
        self.permission_with(address, true, &RevocationKey::generate().unwrap())
    }

    fn permission_with(
        &self,
        address: PhoneAddress,
        calls: bool,
        revocation: &RevocationKey,
    ) -> Permission {
        Permission::seal(&self.gateway_key, address, calls, revocation, self.time()).unwrap()
    }

    /// How many pushes reached Google and Apple.
    fn pushes(&self) -> usize {
        self.google.service.pushes().len() + self.apple.service.pushes().len()
    }
}

impl Running {
    async fn wake(&self, permission: &Permission, kind: WakeKind) -> Reply {
        wake_from(self.address, permission, kind, None).await
    }

    async fn revoke(&self, key: &RevocationKey) -> Reply {
        let body = RevokeRequest { key: key.clone() }.encode();
        let request = post(REVOKE_PATH, &body, None);
        exchange(self.address, &request).await.reply().unwrap()
    }

    async fn stop(self) {
        self.stop.send(()).unwrap();
        self.task.await.unwrap();
    }
}

fn android() -> PhoneAddress {
    PhoneAddress::Android {
        token: ANDROID_TOKEN.into(),
    }
}

fn iphone() -> PhoneAddress {
    PhoneAddress::Apple {
        messages: vec![0xaa; 32],
        calls: vec![0xcc; 32],
    }
}

fn later(seconds: u64) -> Reply {
    Reply::TryLater {
        after: Duration::from_secs(seconds),
    }
}

struct Received {
    status: u16,
    head: String,
}

impl Received {
    fn reply(&self) -> Option<Reply> {
        let retry_after = self
            .head
            .lines()
            .find_map(|line| line.strip_prefix("retry-after: "));
        Reply::from_http(self.status, retry_after)
    }
}

fn post(path: &str, body: &[u8], from: Option<&str>) -> Vec<u8> {
    let length = body.len();
    let from = from.map_or(String::new(), |from| format!("x-forwarded-for: {from}\r\n"));
    let head = format!("POST {path} HTTP/1.1\r\nhost: x\r\n{from}content-length: {length}\r\n\r\n");
    [head.as_bytes(), body].concat()
}

/// One request on a connection of its own.
async fn exchange(address: SocketAddr, request: &[u8]) -> Received {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut answer = Vec::new();
    let mut part = [0; 1024];
    // The other side may reset the connection after an answer to a request that
    // it did not read to the end.
    while let Ok(length @ 1..) = stream.read(&mut part).await {
        answer.extend_from_slice(&part[..length]);
    }
    let head = String::from_utf8(answer).unwrap();
    let status = head.split(' ').nth(1).expect("no answer").parse().unwrap();
    Received { status, head }
}

async fn wake_from(
    address: SocketAddr,
    permission: &Permission,
    kind: WakeKind,
    from: Option<&str>,
) -> Reply {
    let permission = permission.clone();
    let body = WakeRequest { kind, permission }.encode();
    let request = post(WAKE_PATH, &body, from);
    exchange(address, &request).await.reply().unwrap()
}

#[tokio::test]
async fn an_android_phone_is_woken_without_any_content() {
    let world = World::new().await;
    let gateway = world.run().await;
    let permission = world.permission(android());
    assert_eq!(gateway.wake(&permission, WakeKind::Call).await, Reply::Done);
    assert_eq!(
        gateway.wake(&permission, WakeKind::Message).await,
        Reply::Done
    );

    let message = |kind: &str, ttl: &str| {
        json!({ "message": {
            "token": ANDROID_TOKEN,
            "data": { "kind": kind },
            "android": { "priority": "high", "ttl": ttl, "collapse_key": kind },
        }})
    };
    let bodies: Vec<_> = world.google.service.pushes();
    let bodies: Vec<Value> = bodies.iter().map(imitation::Seen::json).collect();
    assert_eq!(
        bodies,
        [message("call", "30s"), message("message", "86400s")]
    );
    // One access token and one connection are enough for both.
    assert_eq!(world.google.service.token_requests(), 1);
    assert_eq!(world.google.service.connections.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn an_iphone_is_woken_without_any_content() {
    let world = World::new().await;
    let gateway = world.run().await;
    let permission = world.permission(iphone());
    assert_eq!(gateway.wake(&permission, WakeKind::Call).await, Reply::Done);
    assert_eq!(
        gateway.wake(&permission, WakeKind::Message).await,
        Reply::Done
    );

    let pushes = world.apple.service.pushes();
    let [call, message] = &pushes[..] else {
        panic!("{} pushes", pushes.len())
    };
    assert_eq!(call.path, format!("/3/device/{}", "cc".repeat(32)));
    assert_eq!(call.header("apns-push-type"), "voip");
    assert_eq!(call.header("apns-topic"), "example.connect.voip");
    assert_eq!(call.header("apns-priority"), "10");
    let expires = (world.time() + 30).to_string();
    assert_eq!(call.header("apns-expiration"), expires);
    assert_eq!(call.json(), json!({ "aps": {}, "kind": "call" }));

    assert_eq!(message.path, format!("/3/device/{}", "aa".repeat(32)));
    assert_eq!(message.header("apns-push-type"), "alert");
    assert_eq!(message.header("apns-topic"), "example.connect");
    assert_eq!(message.header("apns-collapse-id"), "message");
    let expires = (world.time() + DAY).to_string();
    assert_eq!(message.header("apns-expiration"), expires);
    let aps = json!({
        "alert": { "loc-key": "PUSH_MESSAGE" },
        "sound": "default",
        "mutable-content": 1,
        "content-available": 1,
    });
    assert_eq!(message.json(), json!({ "aps": aps, "kind": "message" }));
    // Apple wants the same token and connection for as long as possible.
    assert_eq!(
        call.header("authorization"),
        message.header("authorization")
    );
    assert_eq!(world.apple.service.connections.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn an_access_token_that_google_took_back_is_replaced() {
    let world = World::new().await;
    let gateway = world.run().await;
    let permission = world.permission(android());
    assert_eq!(gateway.wake(&permission, WakeKind::Call).await, Reply::Done);
    world.google.oldest_token.store(2, Ordering::Relaxed);
    assert_eq!(gateway.wake(&permission, WakeKind::Call).await, Reply::Done);
    assert_eq!(world.google.service.token_requests(), 2);
    assert_eq!(world.google.service.pushes().len(), 3);

    // If the new one does not help either, the gateway does not go on forever.
    world.google.oldest_token.store(99, Ordering::Relaxed);
    let reply = gateway.wake(&permission, WakeKind::Call).await;
    assert_eq!(reply, later(300));
    assert_eq!(world.google.service.pushes().len(), 5);
}

#[tokio::test]
async fn the_token_for_apple_changes_neither_too_late_nor_too_often() {
    let world = World::new().await;
    let gateway = world.run().await;
    let permission = world.permission(iphone());
    let wake = || gateway.wake(&permission, WakeKind::Call);
    let used = || {
        let pushes = world.apple.service.pushes();
        let mut tokens: Vec<_> = pushes
            .iter()
            .map(|push| push.header("authorization").to_owned())
            .collect();
        tokens.dedup();
        tokens.len()
    };

    assert_eq!(wake().await, Reply::Done);
    world.pass(30 * 60);
    assert_eq!(wake().await, Reply::Done);
    assert_eq!(used(), 1);
    world.pass(15 * 60);
    assert_eq!(wake().await, Reply::Done);
    assert_eq!(used(), 2);

    // The clock of Apple is ahead, so the token is too old there first. By then
    // it may be replaced.
    world.pass(25 * 60);
    world.apple_now.fetch_add(40 * 60, Ordering::Relaxed);
    assert_eq!(wake().await, Reply::Done);
    assert_eq!(used(), 3);
    // Now it may not, and a new one would not help.
    world.apple_now.fetch_add(40 * 60, Ordering::Relaxed);
    let before = world.apple.service.pushes().len();
    assert_eq!(wake().await, later(300));
    assert_eq!(world.apple.service.pushes().len(), before + 1);
}

#[tokio::test]
async fn a_phone_without_the_app_is_refused() {
    let mut world = World::new().await;
    world.config.limits.failures.burst = 6;
    let gateway = world.run().await;
    let google = &world.google.service;
    google.plan(fcm_error(404, "UNREGISTERED"));
    google.plan(fcm_error(403, "SENDER_ID_MISMATCH"));
    google.plan(fcm_error(400, "INVALID_ARGUMENT"));
    let apple = &world.apple.service;
    let mut gone = apns_error(410, "Unregistered");
    gone.body["timestamp"] = json!(1);
    apple.plan(gone);
    apple.plan(apns_error(400, "BadDeviceToken"));
    apple.plan(apns_error(410, "ExpiredToken"));
    for address in [android(), iphone()] {
        for _ in 0..3 {
            let permission = world.permission(address.clone());
            let reply = gateway.wake(&permission, WakeKind::Message).await;
            assert_eq!(reply, Reply::Refused);
        }
    }
    // Whoever sends many of them has to wait, even with a good permission.
    let permission = world.permission(android());
    let reply = gateway.wake(&permission, WakeKind::Message).await;
    assert!(matches!(reply, Reply::TryLater { .. }), "{reply:?}");
    assert_eq!(world.pushes(), 6);
}

#[tokio::test]
async fn the_wait_that_a_service_asks_for_is_passed_on() {
    let world = World::new().await;
    let gateway = world.run().await;
    let with_wait = |planned| Planned {
        retry_after: Some("77"),
        ..planned
    };
    let cases = [
        (android(), fcm_error(429, "QUOTA_EXCEEDED"), 60),
        (android(), fcm_error(503, "UNAVAILABLE"), 10),
        (android(), with_wait(fcm_error(503, "UNAVAILABLE")), 77),
        (android(), fcm_error(500, "INTERNAL"), 10),
        // Neither the project nor the phone exists, but this is not known here.
        (android(), answer(404, Value::Null), 300),
        (iphone(), apns_error(429, "TooManyRequests"), 60),
        (
            iphone(),
            apns_error(429, "TooManyProviderTokenUpdates"),
            300,
        ),
        (iphone(), apns_error(503, "ServiceUnavailable"), 900),
        (iphone(), apns_error(500, "InternalServerError"), 900),
        (iphone(), apns_error(403, "InvalidProviderToken"), 300),
        (iphone(), apns_error(400, "TopicDisallowed"), 300),
    ];
    let count = cases.len();
    for (address, planned, wait) in cases {
        let service = match address {
            PhoneAddress::Android { .. } => &world.google.service,
            _ => &world.apple.service,
        };
        service.plan(planned.clone());
        let permission = world.permission(address);
        let reply = gateway.wake(&permission, WakeKind::Message).await;
        assert_eq!(reply, later(wait), "{planned:?}");
    }
    // None of them was tried twice.
    assert_eq!(world.pushes(), count);
}

#[tokio::test]
async fn a_broken_connection_is_tried_once_more() {
    let world = World::new().await;
    let gateway = world.run().await;
    for (address, service) in [
        (android(), &world.google.service),
        (iphone(), &world.apple.service),
    ] {
        let permission = world.permission(address);
        service.broken.store(1, Ordering::Relaxed);
        assert_eq!(gateway.wake(&permission, WakeKind::Call).await, Reply::Done);
        assert_eq!(service.pushes().len(), 2);
        service.broken.store(2, Ordering::Relaxed);
        let reply = gateway.wake(&permission, WakeKind::Call).await;
        assert_eq!(reply, later(10));
        assert_eq!(service.pushes().len(), 4);
    }
}

#[tokio::test]
async fn services_that_cannot_be_reached_do_not_stop_the_gateway() {
    let mut world = World::new().await;
    // Nobody listens there: the port was free a moment ago.
    let free = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let nowhere = format!("https://{}", free.local_addr().unwrap());
    drop(free);
    world.config.fcm.as_mut().unwrap().url = nowhere.clone();
    world.config.apns.as_mut().unwrap().url = Some(nowhere);
    let gateway = world.run().await;
    for address in [android(), iphone()] {
        let permission = world.permission(address);
        let reply = gateway.wake(&permission, WakeKind::Call).await;
        assert_eq!(reply, later(10));
    }
    let health = exchange(gateway.address, b"GET /health HTTP/1.1\r\nhost: x\r\n\r\n").await;
    assert_eq!(health.status, 200);
}

#[tokio::test]
async fn a_blocked_account_is_not_tried_for_every_push() {
    let world = World::new().await;
    *world.google.account_blocked.lock().unwrap() = true;
    let gateway = world.run().await;
    let permission = world.permission(android());
    for _ in 0..3 {
        let reply = gateway.wake(&permission, WakeKind::Call).await;
        assert!(matches!(reply, Reply::TryLater { .. }), "{reply:?}");
    }
    assert_eq!(world.google.service.token_requests(), 1);
    assert_eq!(world.google.service.pushes().len(), 0);
}

#[tokio::test]
async fn a_certificate_of_a_stranger_is_not_accepted() {
    let world = World::new().await;
    fs::write(world.folder.path().join("ca.pem"), Tls::new().pem).unwrap();
    let gateway = world.run().await;
    for address in [android(), iphone()] {
        let permission = world.permission(address);
        let reply = gateway.wake(&permission, WakeKind::Call).await;
        assert_eq!(reply, later(10));
    }
    assert_eq!(world.pushes() + world.google.service.token_requests(), 0);
}

#[tokio::test]
async fn permissions_that_are_not_good_reach_nobody() {
    let world = World::new().await;
    let gateway = world.run().await;
    let revocation = RevocationKey::generate().unwrap();
    let seal = |key: &PublicKey, calls, now| {
        Permission::seal(key, android(), calls, &revocation, now).unwrap()
    };
    let now = world.time();
    let stranger = SecretKey::generate().unwrap().public();
    let ours = &world.gateway_key;
    for (name, permission) in [
        ("other gateway", seal(&stranger, true, now)),
        ("only messages", seal(ours, false, now)),
        ("run out", seal(ours, true, now - VALIDITY)),
        ("longer than allowed", seal(ours, true, now + 2 * DAY)),
    ] {
        let reply = gateway.wake(&permission, WakeKind::Call).await;
        assert_eq!(reply, Reply::Refused, "{name}");
    }
    assert_eq!(world.pushes(), 0);
    // The nearest ones that are good.
    for (permission, kind) in [
        (seal(ours, false, now), WakeKind::Message),
        (seal(ours, true, now - VALIDITY + 1), WakeKind::Call),
        (seal(ours, true, now + DAY), WakeKind::Call),
    ] {
        assert_eq!(gateway.wake(&permission, kind).await, Reply::Done);
    }
}

#[tokio::test]
async fn permissions_for_an_old_key_work_until_it_is_removed() {
    let mut world = World::new().await;
    let old = world.permission(android());
    let new_key = SecretKey::generate().unwrap();
    let new_file = world.folder.path().join("new.key");
    fs::write(&new_file, new_key.to_secret_text().as_bytes()).unwrap();
    let old_file = std::mem::replace(&mut world.config.key_file, new_file);
    world.config.old_key_files.push(old_file);
    world.gateway_key = new_key.public();
    let new = world.permission(android());

    let gateway = world.run().await;
    for permission in [&old, &new] {
        assert_eq!(gateway.wake(permission, WakeKind::Call).await, Reply::Done);
    }
    gateway.stop().await;
    world.config.old_key_files.clear();
    let gateway = world.run().await;
    assert_eq!(gateway.wake(&old, WakeKind::Call).await, Reply::Refused);
    assert_eq!(gateway.wake(&new, WakeKind::Call).await, Reply::Done);
}

#[tokio::test]
async fn one_contact_is_blocked_at_once_and_for_good() {
    let world = World::new().await;
    let gateway = world.run().await;
    let blocked = RevocationKey::generate().unwrap();
    // An earlier permission of the same contact and a newer one.
    let earlier = world.permission_with(android(), true, &blocked);
    world.pass(DAY);
    let newer = world.permission_with(android(), false, &blocked);
    let other = world.permission(android());
    assert_eq!(gateway.wake(&earlier, WakeKind::Call).await, Reply::Done);

    assert_eq!(gateway.revoke(&blocked).await, Reply::Done);
    assert_eq!(gateway.revoke(&blocked).await, Reply::Done);
    let still_blocked = async |gateway: &Running| {
        for permission in [&earlier, &newer] {
            let reply = gateway.wake(permission, WakeKind::Message).await;
            assert_eq!(reply, Reply::Refused);
        }
        assert_eq!(gateway.wake(&other, WakeKind::Message).await, Reply::Done);
    };
    still_blocked(&gateway).await;
    gateway.stop().await;
    let gateway = world.run().await;
    still_blocked(&gateway).await;

    // The file tells nothing about the phone or the key.
    let file = fs::read_to_string(&world.config.revocations_file).unwrap();
    assert_eq!(file.lines().count(), 1);
    assert!(!file.contains(ANDROID_TOKEN));
}

#[tokio::test]
async fn pushes_are_limited_for_a_contact_and_for_a_phone() {
    let mut world = World::new().await;
    let slow = |burst| Rate {
        burst,
        every: Duration::from_secs(1000),
    };
    world.config.limits.contact_calls = slow(2);
    world.config.limits.phone_calls = slow(3);
    let gateway = world.run().await;
    let [first, second, third] = [(); 3].map(|()| world.permission(android()));
    for (permission, passes) in [
        (&first, true),
        (&first, true),
        (&first, false),
        (&second, true),
        // The contact did nothing yet, but the phone had enough.
        (&third, false),
    ] {
        let reply = gateway.wake(permission, WakeKind::Call).await;
        assert_eq!(reply == Reply::Done, passes, "{reply:?}");
    }
    // Calls do not use up the messages, nor one phone another.
    assert_eq!(gateway.wake(&first, WakeKind::Message).await, Reply::Done);
    let other = world.permission(iphone());
    assert_eq!(gateway.wake(&other, WakeKind::Call).await, Reply::Done);
}

#[tokio::test]
async fn requests_are_limited_for_an_address() {
    let mut world = World::new().await;
    world.config.limits.requests = Rate {
        burst: 2,
        every: Duration::from_secs(1000),
    };
    world.config.client_address_header = Some("X-Forwarded-For".into());
    let gateway = world.run().await;
    let permission = world.permission(android());
    let from = |from| wake_from(gateway.address, &permission, WakeKind::Message, Some(from));
    assert_eq!(from("192.0.2.1").await, Reply::Done);
    // Only what the proxy added counts, not what the client wrote before.
    assert_eq!(from("203.0.113.5, 192.0.2.1").await, Reply::Done);
    let reply = from("203.0.113.6, 192.0.2.1").await;
    assert!(matches!(reply, Reply::TryLater { .. }), "{reply:?}");
    assert_eq!(from("192.0.2.2").await, Reply::Done);
    // Health checks are not counted.
    for _ in 0..3 {
        let request = b"GET /health HTTP/1.1\r\nhost: x\r\n\r\n";
        assert_eq!(exchange(gateway.address, request).await.status, 200);
    }
}

#[tokio::test]
async fn requests_of_a_wrong_form_are_turned_away() {
    let world = World::new().await;
    let gateway = world.run().await;
    // Not much longer than allowed. Otherwise the system may reset the connection
    // before the answer is read.
    let long = vec![0; MAX_REQUEST_LEN + 1];
    for (request, status) in [
        (post("/v1/other", b"", None), 404),
        (post("/health", b"", None), 405),
        (b"GET /v1/wake HTTP/1.1\r\nhost: x\r\n\r\n".to_vec(), 405),
        (post(WAKE_PATH, b"", None), 400),
        (post(WAKE_PATH, &long[..1000], None), 400),
        (post(REVOKE_PATH, &long[..33], None), 400),
        (post(WAKE_PATH, &long, None), 413),
        (post(REVOKE_PATH, &long, None), 413),
    ] {
        let received = exchange(gateway.address, &request).await;
        assert_eq!(received.status, status, "{}", received.head);
        assert_eq!(received.reply(), None);
    }
}

/// Takes as long as the gateway waits, about ten seconds.
#[tokio::test]
async fn a_client_that_says_nothing_is_cut_off() {
    let world = World::new().await;
    let gateway = world.run().await;
    let silent = async |start: &'static [u8]| {
        let mut stream = TcpStream::connect(gateway.address).await.unwrap();
        stream.write_all(start).await.unwrap();
        let started = Instant::now();
        let mut answer = Vec::new();
        let _ = timeout(Duration::from_secs(20), stream.read_to_end(&mut answer))
            .await
            .expect("the connection stays open");
        // Not refused for another reason.
        assert!(started.elapsed() > Duration::from_secs(5));
    };
    tokio::join!(
        silent(b"POST /v1/wake HT"),
        silent(b"POST /v1/wake HTTP/1.1\r\nhost: x\r\ncontent-length: 9\r\n\r\n1")
    );
}

#[tokio::test]
async fn a_running_push_is_finished_before_the_gateway_stops() {
    let world = World::new().await;
    let gateway = world.run().await;
    let address = gateway.address;
    let mut slow = answer(200, json!({}));
    slow.delay = Duration::from_secs(1);
    world.google.service.plan(slow);
    let permission = world.permission(android());
    let push =
        tokio::spawn(async move { wake_from(address, &permission, WakeKind::Call, None).await });
    while world.google.service.pushes().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    gateway.stop().await;
    assert_eq!(push.await.unwrap(), Reply::Done);
    assert!(TcpStream::connect(address).await.is_err());
}

/// The program itself, with settings from the environment. Its log must be useful
/// and still not contain what identifies someone.
#[tokio::test(flavor = "multi_thread")]
async fn the_program_runs_and_keeps_secrets_out_of_its_log() {
    let world = World::new().await;
    let program = env!("CARGO_BIN_EXE_connect-gateway");
    let key_file = world.folder.path().join("made.key");
    let make_key = || {
        Command::new(program)
            .arg("new-key")
            .arg(&key_file)
            .output()
            .unwrap()
    };
    let made = make_key();
    assert!(made.status.success());
    let public: PublicKey = String::from_utf8(made.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // It never replaces a key.
    assert!(!make_key().status.success());

    let port = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let fcm = world.config.fcm.as_ref().unwrap();
    let apns = world.config.apns.as_ref().unwrap();
    let log_file = world.folder.path().join("log");
    let child = Command::new(program)
        .arg("run")
        .env("CONNECT_GATEWAY_LISTEN", format!("127.0.0.1:{port}"))
        .env("CONNECT_GATEWAY_KEY_FILE", &key_file)
        .env(
            "CONNECT_GATEWAY_REVOCATIONS_FILE",
            &world.config.revocations_file,
        )
        .env("CONNECT_GATEWAY_CLIENT_ADDRESS_HEADER", "x-forwarded-for")
        .env(
            "CONNECT_GATEWAY_CA_FILE",
            world.config.ca_file.as_ref().unwrap(),
        )
        .env(
            "CONNECT_GATEWAY_FCM_SERVICE_ACCOUNT_FILE",
            &fcm.service_account_file,
        )
        .env("CONNECT_GATEWAY_FCM_URL", &fcm.url)
        .env("CONNECT_GATEWAY_APNS_KEY_FILE", &apns.key_file)
        .env("CONNECT_GATEWAY_APNS_KEY_ID", &apns.key_id)
        .env("CONNECT_GATEWAY_APNS_TEAM_ID", &apns.team_id)
        .env("CONNECT_GATEWAY_APNS_TOPIC", &apns.topic)
        .env("CONNECT_GATEWAY_APNS_URL", apns.url.as_ref().unwrap())
        .env("RUST_LOG", "trace")
        .stderr(fs::File::create(&log_file).unwrap())
        .spawn()
        .unwrap();
    let mut program = Program(child, log_file.clone());
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let deadline = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(address).await.is_err() {
        assert!(Instant::now() < deadline, "the program does not listen");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let seal = |address| {
        let revocation = RevocationKey::generate().unwrap();
        Permission::seal(&public, address, true, &revocation, world.time()).unwrap()
    };
    let wake = async |address_of_phone| {
        let permission = seal(address_of_phone);
        wake_from(address, &permission, WakeKind::Call, Some("192.0.2.77")).await
    };
    let (google, apple) = (&world.google.service, &world.apple.service);
    assert_eq!(wake(android()).await, Reply::Done);
    assert_eq!(wake(iphone()).await, Reply::Done);
    google.plan(fcm_error(400, "INVALID_ARGUMENT"));
    apple.plan(apns_error(400, "BadDeviceToken"));
    assert_eq!(wake(android()).await, Reply::Refused);
    assert_eq!(wake(iphone()).await, Reply::Refused);
    google.broken.store(2, Ordering::Relaxed);
    apple.broken.store(2, Ordering::Relaxed);
    assert_eq!(wake(android()).await, later(10));
    assert_eq!(wake(iphone()).await, later(10));

    let stopped_well = stop(&mut program.0);
    let status = program.0.wait().unwrap();
    let log = fs::read_to_string(&log_file).unwrap();
    assert!(!stopped_well || status.success(), "{log}");
    assert!(!stopped_well || log.contains("stopped"), "{log}");
    for expected in [
        "Android on, iPhone on",
        "FCM refused a token as invalid",
        "BadDeviceToken",
        "FCM cannot be reached",
        "APNs cannot be reached",
    ] {
        assert!(log.contains(expected), "no {expected:?} in {log}");
    }
    let device = "cc".repeat(32);
    for secret in [ANDROID_TOKEN, &device, "192.0.2.77", "access-", "earer"] {
        assert!(!log.contains(secret), "{secret:?} is in {log}");
    }
}

/// Returns whether the program was asked to stop, not killed.
#[cfg(unix)]
fn stop(child: &mut Child) -> bool {
    let id = child.id().to_string();
    Command::new("kill").arg(id).status().unwrap().success()
}

/// Windows has no such signal for another process.
#[cfg(not(unix))]
fn stop(child: &mut Child) -> bool {
    child.kill().unwrap();
    false
}

/// Ends the program also when a check fails, and shows what it said.
struct Program(Child, std::path::PathBuf);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        println!("{}", fs::read_to_string(&self.1).unwrap_or_default());
    }
}
