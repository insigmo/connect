//! The other side of a trial call of a phone, see
//! `apps/connect/e2e/phone-call.mjs`.
//!
//! `phone_peer <ticket> [--seconds 30] [--echo] [--relay] [--record <file>]
//!  [--rates 0:20,15:1.5] [--round-trip 0] [--loss 0]`
//!
//! It connects to the phone, takes its sound and pictures, and with `--echo` sends
//! them back as they are, so that the phone sees and hears itself. `--record`
//! writes the pictures to a file that video players understand. The other options
//! put a bad network in between: `--rates` are seconds and Mbit/s from then on.
//!
//! Every second it prints one line of JSON.

#[path = "../tests/support/mod.rs"]
mod support;

use std::{
    env,
    fs::File,
    io::Write,
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use connect_call::{
    Call,
    media::{self, AudioPlayout, Event, PushError},
};
use connect_core::identity::{DeviceRecord, ProfileKey};
use connect_net::{Config, Connection, DeviceKey, Endpoint, Paths, PeerAddress, Relays};
use support::{Loss, Path, Shape};

type Error = Box<dyn std::error::Error + Send + Sync>;

/// The same as in `calls/trial.rs`.
const CALL: u16 = 1;
const SOUND_FRAME: Duration = Duration::from_millis(20);
/// Between two requests for a keyframe.
const REQUEST_PAUSE: Duration = Duration::from_millis(500);

struct Options {
    ticket: PeerAddress,
    seconds: u64,
    echo: bool,
    relay: bool,
    record: Option<String>,
    rates: Vec<(u64, f64)>,
    round_trip: i64,
    loss: f64,
}

impl Options {
    fn read() -> Result<Self, Error> {
        let mut arguments = env::args().skip(1);
        let ticket = arguments.next().ok_or("the ticket is missing")?;
        let mut options = Self {
            ticket: ticket.parse()?,
            seconds: 30,
            echo: false,
            relay: false,
            record: None,
            rates: Vec::new(),
            round_trip: 0,
            loss: 0.0,
        };
        while let Some(name) = arguments.next() {
            let mut value = || arguments.next().ok_or(format!("{name} needs a value"));
            match name.as_str() {
                "--echo" => options.echo = true,
                "--relay" => options.relay = true,
                "--seconds" => options.seconds = value()?.parse()?,
                "--record" => options.record = Some(value()?),
                "--round-trip" => options.round_trip = value()?.parse()?,
                "--loss" => options.loss = value()?.parse()?,
                "--rates" => {
                    for rate in value()?.split(',') {
                        let (at, mbits) = rate.split_once(':').ok_or("not a rate")?;
                        options.rates.push((at.parse()?, mbits.parse()?));
                    }
                }
                _ => return Err(format!("unknown option {name}").into()),
            }
        }
        Ok(options)
    }

    fn shape(&self, mbits: f64) -> Shape {
        let loss = match self.loss {
            0.0 => Loss::None,
            percent => Loss::Random(percent / 100.0),
        };
        Shape::new(mbits, self.round_trip).jitter(0).loss(loss)
    }
}

/// What arrived since the last line.
#[derive(Default)]
struct Arrived {
    pictures: u32,
    bytes: usize,
    keyframes: u32,
    largest_keyframe: usize,
    sounds: u32,
    concealed: u32,
}

struct Peer {
    call: Call,
    conn: Connection,
    echo: bool,
    arrived: Mutex<Arrived>,
}

impl Peer {
    async fn ask_for_keyframe(&self, last: &mut Option<Instant>) {
        if last.is_none_or(|at| at.elapsed() > REQUEST_PAUSE) {
            *last = Some(Instant::now());
            // A failure means that the call is over.
            let _ = self.conn.send_message(b"keyframe").await;
        }
    }

    async fn pictures(&self, mut record: Option<File>) {
        let mut asked = None;
        while let Some(frame) = self.call.next_video().await {
            {
                let mut arrived = self.arrived.lock().expect("no panic");
                arrived.pictures += 1;
                arrived.bytes += frame.data.len();
                if frame.keyframe {
                    arrived.keyframes += 1;
                    arrived.largest_keyframe = arrived.largest_keyframe.max(frame.data.len());
                }
            }
            if let Some(file) = &mut record
                && let Err(error) = file.write_all(&frame.data)
            {
                eprintln!("the recording failed: {error}");
                record = None;
            }
            if !self.echo {
                continue;
            }
            let sent = self
                .call
                .send_video(Instant::now(), frame.keyframe, &frame.data);
            if sent == Err(PushError::KeyframeNeeded) {
                self.ask_for_keyframe(&mut asked).await;
            }
        }
    }

    async fn events(&self) {
        let mut asked = None;
        while let Some(event) = self.call.next_event().await {
            if event == Event::KeyframeNeeded && self.echo {
                self.ask_for_keyframe(&mut asked).await;
            }
        }
    }

    /// Plays and sends at the pace of a sound card. Blocks the thread.
    fn sound(&self, start: Instant) {
        let mut next = start;
        while self.call.end_reason().is_none() {
            thread::sleep(next.saturating_duration_since(Instant::now()));
            next += SOUND_FRAME;
            let mut data = Vec::new();
            {
                let playout = self.call.play_audio();
                let mut arrived = self.arrived.lock().expect("no panic");
                match playout {
                    AudioPlayout::Frame { data: heard, .. } => {
                        arrived.sounds += 1;
                        data = heard;
                    }
                    AudioPlayout::Conceal => arrived.concealed += 1,
                    AudioPlayout::Idle => {}
                }
            }
            if !self.echo {
                data.clear();
            }
            let _ = self.call.send_audio(Instant::now(), &data);
        }
    }

    fn line(&self, second: u64, mbits: Option<f64>) {
        let arrived = std::mem::take(&mut *self.arrived.lock().expect("no panic"));
        let stats = self.call.stats();
        let round_trip = stats.rtt.map_or(-1.0, |rtt| rtt.as_secs_f64() * 1000.0);
        println!(
            "{{\"second\":{second},\"link_mbit\":{},\"pictures\":{},\"video_kbit\":{},\
             \"keyframes\":{},\"largest_keyframe\":{},\"sounds\":{},\"concealed\":{},\
             \"rtt_ms\":{round_trip:.1},\"sound_buffer_ms\":{},\"freezes\":{},\"path\":\"{:?}\"}}",
            mbits.map_or("null".into(), |mbits| mbits.to_string()),
            arrived.pictures,
            arrived.bytes * 8 / 1000,
            arrived.keyframes,
            arrived.largest_keyframe,
            arrived.sounds,
            arrived.concealed,
            stats.audio_buffer.as_millis(),
            stats.video_freezes,
            stats.path,
        );
    }
}

/// Whether an address is in the same local network as this computer. A phone also
/// has addresses of its VPN and of the mobile network.
fn is_near(address: &SocketAddr) -> bool {
    let IpAddr::V4(there) = address.ip() else {
        return false;
    };
    // This sends nothing, but chooses the address of ours that would be used.
    let ours = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|socket| {
        socket.connect(address)?;
        socket.local_addr()
    });
    let Ok(IpAddr::V4(here)) = ours.map(|ours| ours.ip()) else {
        return false;
    };
    there.is_private() && there.octets()[..2] == here.octets()[..2]
}

/// Connects, and returns the bad network if there has to be one.
async fn connect(options: &Options) -> Result<(Endpoint, Connection, Option<Path>), Error> {
    let key = DeviceKey::generate();
    let profile = ProfileKey::generate()?;
    let record = DeviceRecord::issue(&profile, key.node_id(), 1, 0);
    let ticket = &options.ticket;
    let mut config = Config::new(if options.relay {
        Relays::Urls(ticket.relays().to_vec())
    } else {
        Relays::None
    });
    let mut address = ticket.clone();
    let mut path = None;
    if options.relay {
        config.paths = Paths::RelayOnly;
    } else if let Some((_, mbits)) = options.rates.first() {
        let phone = ticket
            .direct()
            .iter()
            .find(|address| is_near(address))
            .ok_or("the phone is not in the network of this computer")?;
        let good = options.shape(*mbits);
        let bad = Path::new(*phone, good, good, 1);
        address = PeerAddress::new(ticket.node(), vec![], vec![bad.entrance]);
        // So that it finds no way around the bad network.
        config.bind = vec![(Ipv4Addr::LOCALHOST, 0).into()];
        path = Some(bad);
    }
    let endpoint = Endpoint::bind(key, &profile, &record, config).await?;
    let conn = endpoint.connect(&address).await?;
    Ok((endpoint, conn, path))
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    let options = Options::read()?;
    let record = options.record.as_ref().map(File::create).transpose()?;
    let (endpoint, conn, path) = connect(&options).await?;
    let call = Call::start(conn.clone(), media::Config::new(CALL))?;
    call.set_video_enabled(options.echo);
    let peer = Arc::new(Peer {
        call,
        conn: conn.clone(),
        echo: options.echo,
        arrived: Mutex::default(),
    });
    let start = Instant::now();
    tokio::spawn({
        let peer = peer.clone();
        async move { peer.pictures(record).await }
    });
    tokio::spawn({
        let peer = peer.clone();
        async move { peer.events().await }
    });
    tokio::task::spawn_blocking({
        let peer = peer.clone();
        move || peer.sound(start)
    });

    let mut clock = tokio::time::interval(Duration::from_secs(1));
    clock.tick().await;
    let mut mbits = options.rates.first().map(|(_, mbits)| *mbits);
    for second in 1..=options.seconds {
        tokio::select! {
            _ = clock.tick() => {}
            reason = peer.call.ended() => {
                println!("{{\"ended\":\"{reason:?}\"}}");
                break;
            }
        }
        peer.line(second, mbits);
        let now = options.rates.iter().find(|(at, _)| *at == second);
        if let (Some((_, new)), Some(path)) = (now, &path) {
            mbits = Some(*new);
            path.reshape(options.shape(*new));
        }
    }
    peer.call.hang_up().await;
    conn.close();
    endpoint.close().await;
    Ok(())
}
