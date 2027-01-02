//! Two real endpoints with a bad network between them.
//!
//! The network is a UDP forwarder on this computer that uses the same model of a
//! link as the simulation in `connect-media`. The dialer has only an IPv4 address
//! and the listener only an IPv6 one, so iroh cannot find a way around the
//! forwarder.

#![allow(
    dead_code,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::missing_panics_doc,
    clippy::must_use_candidate,
    reason = "test code; not every test uses everything"
)]

#[path = "../../../media/tests/sim/link.rs"]
mod link;

use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use connect_call::{
    Call,
    media::{self, Stats},
    synthetic::{self, Recording},
};
use connect_core::identity::{DeviceRecord, ProfileKey};
use connect_net::{Config, Connection, DeviceKey, Endpoint, PeerAddress, Relays};
use iroh_relay::server::{RelayConfig, Server, ServerConfig};

#[allow(unused_imports, reason = "not every test uses everything")]
pub use link::{Link, Loss, MS, SECOND, Shape, Time};

/// Added to every packet by UDP and IP.
const OVERHEAD: usize = 28;
/// The forwarder must not lose anything itself while its thread waits.
const SOCKET_BUFFER: usize = 4 * 1024 * 1024;

/// A network path between two addresses.
pub struct Path {
    /// Where the dialer finds the listener.
    pub entrance: SocketAddr,
    links: Arc<Mutex<[Link; 2]>>,
    /// Larger packets vanish.
    largest: Arc<AtomicUsize>,
    started: Instant,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

fn socket(address: SocketAddr) -> UdpSocket {
    let kind = socket2::Type::DGRAM;
    let socket = socket2::Socket::new(socket2::Domain::for_address(address), kind, None).unwrap();
    socket.set_recv_buffer_size(SOCKET_BUFFER).unwrap();
    socket.bind(&address.into()).unwrap();
    let socket: UdpSocket = socket.into();
    socket.set_nonblocking(true).unwrap();
    socket
}

impl Path {
    /// `there` applies from the dialer to the listener, `back` the other way.
    pub fn new(listener: SocketAddr, there: Shape, back: Shape, seed: u64) -> Self {
        let front = socket((Ipv4Addr::LOCALHOST, 0).into());
        let rear = socket(match listener {
            SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
            SocketAddr::V6(_) => (Ipv6Addr::LOCALHOST, 0).into(),
        });
        let links = Arc::new(Mutex::new([
            Link::new(there, seed + 1, OVERHEAD),
            Link::new(back, seed + 2, OVERHEAD),
        ]));
        let stop = Arc::new(AtomicBool::new(false));
        let largest = Arc::new(AtomicUsize::new(usize::MAX));
        let started = Instant::now();
        let entrance = front.local_addr().unwrap();
        let thread = thread::spawn({
            let (links, stop, largest) = (links.clone(), stop.clone(), largest.clone());
            move || {
                let mut dialer = None;
                let mut buffer = vec![0; 65_536];
                while !stop.load(Ordering::Relaxed) {
                    let now = started.elapsed().as_micros() as Time;
                    let fits = |len| len <= largest.load(Ordering::Relaxed);
                    let mut links = links.lock().unwrap();
                    // Errors here mean that nothing waits, or that an earlier
                    // packet found its port closed.
                    while let Ok((len, from)) = front.recv_from(&mut buffer) {
                        dialer = Some(from);
                        if fits(len) {
                            links[0].send(now, 0, buffer[..len].to_vec());
                        }
                    }
                    while let Ok((len, _)) = rear.recv_from(&mut buffer) {
                        if fits(len) {
                            links[1].send(now, 0, buffer[..len].to_vec());
                        }
                    }
                    while let Some((_, packet)) = links[0].receive(now) {
                        let _ = rear.send_to(&packet, listener);
                    }
                    while let Some((_, packet)) = links[1].receive(now) {
                        if let Some(dialer) = dialer {
                            let _ = front.send_to(&packet, dialer);
                        }
                    }
                    drop(links);
                    thread::sleep(Duration::from_micros(500));
                }
            }
        });
        Self {
            entrance,
            links,
            largest,
            started,
            stop,
            thread: Some(thread),
        }
    }

    pub fn now(&self) -> Time {
        self.started.elapsed().as_micros() as Time
    }

    /// Changes both directions of the path. What waits in it stays there.
    pub fn reshape(&self, shape: Shape) {
        let now = self.now();
        for link in self.links.lock().unwrap().iter_mut() {
            link.reshape(now, shape, true);
        }
    }

    /// Lets only UDP payloads up to this size through.
    pub fn limit_packets(&self, largest: usize) {
        self.largest.store(largest, Ordering::Relaxed);
    }

    /// Mean rate that came out of one direction since `from`, in Mbit/s.
    pub fn delivered(&self, direction: usize, from: Time) -> f64 {
        let to = self.now();
        self.links.lock().unwrap()[direction].throughput(0, from, to) / 1e6
    }
}

impl Drop for Path {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub async fn endpoint(bind: SocketAddr, relays: Relays) -> Endpoint {
    let key = DeviceKey::generate();
    let profile = ProfileKey::generate().unwrap();
    let record = DeviceRecord::issue(&profile, key.node_id(), 1, 0);
    let config = Config {
        bind: vec![bind],
        ..Config::new(relays)
    };
    Endpoint::bind(key, &profile, &record, config)
        .await
        .unwrap()
}

/// A relay without encryption of its own, for which no certificate is needed.
pub async fn relay() -> (Server, Relays) {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new((Ipv4Addr::LOCALHOST, 0)));
    let server = Server::spawn(config).await.unwrap();
    let url = format!("http://{}", server.http_addr().unwrap());
    let relays = Relays::Urls(vec![url.parse().unwrap()]);
    (server, relays)
}

/// Two connected devices, `a` being the dialer.
pub struct Pair {
    pub a: Connection,
    pub b: Connection,
    pub paths: Vec<Path>,
    pub endpoints: [Endpoint; 2],
}

pub fn clean() -> Shape {
    Shape::new(100.0, 10).jitter(0)
}

pub async fn join(dialer: &Endpoint, listener: &Endpoint, to: &PeerAddress) -> [Connection; 2] {
    let (a, b) = tokio::join!(dialer.connect(to), async {
        listener.accept().await.unwrap().accept().await
    });
    [a.unwrap(), b.unwrap()]
}

impl Pair {
    /// Connects over a good network, which then gets the given `shapes`, one for
    /// each path.
    pub async fn new(seed: u64, shapes: &[Shape]) -> Self {
        let dialer = endpoint((Ipv4Addr::LOCALHOST, 0).into(), Relays::None).await;
        let listener = endpoint((Ipv6Addr::LOCALHOST, 0).into(), Relays::None).await;
        let inside = listener.address().direct()[0];
        let paths: Vec<Path> = (0..shapes.len() as u64)
            .map(|n| Path::new(inside, clean(), clean(), seed * 100 + n * 10))
            .collect();
        let entrances = paths.iter().map(|path| path.entrance).collect();
        let address = PeerAddress::new(listener.node_id(), vec![], entrances);
        let [a, b] = join(&dialer, &listener, &address).await;
        for (path, shape) in paths.iter().zip(shapes) {
            path.reshape(*shape);
        }
        Self {
            a,
            b,
            paths,
            endpoints: [dialer, listener],
        }
    }

    /// Connects over a path that was like this from the beginning.
    pub async fn over(seed: u64, shape: Shape) -> Self {
        let dialer = endpoint((Ipv4Addr::LOCALHOST, 0).into(), Relays::None).await;
        let listener = endpoint((Ipv6Addr::LOCALHOST, 0).into(), Relays::None).await;
        let path = Path::new(listener.address().direct()[0], shape, shape, seed * 100);
        let address = PeerAddress::new(listener.node_id(), vec![], vec![path.entrance]);
        let [a, b] = join(&dialer, &listener, &address).await;
        Self {
            a,
            b,
            paths: vec![path],
            endpoints: [dialer, listener],
        }
    }

    /// Connects on this computer, with nothing in between.
    pub async fn direct() -> Self {
        let dialer = endpoint((Ipv4Addr::LOCALHOST, 0).into(), Relays::None).await;
        let listener = endpoint((Ipv4Addr::LOCALHOST, 0).into(), Relays::None).await;
        let [a, b] = join(&dialer, &listener, &listener.address()).await;
        Self {
            a,
            b,
            paths: Vec::new(),
            endpoints: [dialer, listener],
        }
    }

    pub async fn close(self) {
        self.a.close();
        for endpoint in &self.endpoints {
            endpoint.close().await;
        }
    }
}

/// What both sides of a call recorded.
pub struct Talk {
    pub at_a: Recording,
    pub at_b: Recording,
    pub stats_a: Stats,
    pub stats_b: Stats,
}

/// A call with sound in both directions and video from `a`, and from `b` if
/// `both`. Both devices start their clocks at the same moment.
pub async fn talk(a: &Connection, b: &Connection, both: bool, duration: Duration) -> Talk {
    let config = media::Config::new(1);
    let at_a = Call::start(a.clone(), config).unwrap();
    let at_b = Call::start(b.clone(), config).unwrap();
    at_b.set_video_enabled(both);
    let start = Instant::now() + Duration::from_millis(20);
    let device = move |call: Call| {
        tokio::task::spawn_blocking(move || {
            let recording = synthetic::run(&call, start, duration);
            (call, recording)
        })
    };
    let (at_a, at_b) = tokio::join!(device(at_a), device(at_b));
    let ((call_a, at_a), (call_b, at_b)) = (at_a.unwrap(), at_b.unwrap());
    let (stats_a, stats_b) = tokio::join!(call_a.hang_up(), call_b.hang_up());
    Talk {
        at_a,
        at_b,
        stats_a,
        stats_b,
    }
}
