//! Measures the connection between two devices.
//!
//! Run `connect-probe listen` on one device and give the ticket it prints to
//! `connect-probe connect <ticket>` on the other. Keys are made up for each run
//! and nothing is stored.

mod measure;
mod report;

use std::{net::SocketAddr, process::ExitCode, time::Duration};

use clap::{Args, Parser, Subcommand};
use connect_core::identity::{DeviceRecord, ProfileKey};
use connect_net::{Config, Connection, DeviceKey, Endpoint, Paths, PeerAddress, RelayUrl, Relays};
use tokio::time::Instant;

use measure::{MAX_BITRATE, MAX_SECONDS, Plan};
use report::Summary;

/// How long to wait for a relay before going on without it.
const RELAY_PATIENCE: Duration = Duration::from_secs(10);

type Error = Box<dyn std::error::Error + Send + Sync>;

/// Measures the connection between two devices.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Wait for the other device and print a ticket for it.
    Listen {
        #[command(flatten)]
        network: Network,
        /// Stop after one measurement.
        #[arg(long)]
        once: bool,
    },
    /// Connect to the device that printed the ticket and measure.
    Connect {
        /// Printed by "listen" on the other device.
        ticket: PeerAddress,
        #[command(flatten)]
        network: Network,
        /// Length of the measurement.
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_SECONDS)))]
        seconds: u32,
        /// Traffic in each direction, in kbit/s.
        #[arg(long, default_value_t = 4000, value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_BITRATE)))]
        bitrate: u32,
        /// Print the results as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args)]
struct Network {
    /// Use this relay server; may be repeated. "connect" takes the relays from
    /// the ticket if none are given.
    #[arg(long, value_name = "URL", conflicts_with = "public_relays")]
    relay: Vec<RelayUrl>,
    /// Use the public iroh relays. For development only.
    #[arg(long)]
    public_relays: bool,
    /// Never use a direct path.
    #[arg(long)]
    relay_only: bool,
    /// Listen on this local address instead of on every interface; at most one
    /// IPv4 and one IPv6 address.
    #[arg(long, value_name = "IP:PORT")]
    bind: Vec<SocketAddr>,
    /// Include IP addresses in the output.
    #[arg(long)]
    show_addresses: bool,
}

impl Network {
    fn config(self, ticket_relays: &[RelayUrl]) -> Config {
        let urls = if self.relay.is_empty() {
            ticket_relays.to_vec()
        } else {
            self.relay
        };
        let relays = if self.public_relays {
            Relays::PublicForDevelopment
        } else if urls.is_empty() {
            Relays::None
        } else {
            Relays::Urls(urls)
        };
        let paths = if self.relay_only {
            Paths::RelayOnly
        } else {
            Paths::DirectOrRelay
        };
        Config {
            paths,
            bind: self.bind,
            ..Config::new(relays)
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Listen { network, once } => listen(network, once).await,
        Command::Connect {
            ticket,
            network,
            seconds,
            bitrate,
            json,
        } => connect(&ticket, network, Plan { seconds, bitrate }, json).await,
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Starts an endpoint with fresh keys and waits for its relay, if it has any.
async fn start(config: Config) -> Result<Endpoint, Error> {
    let uses_relays = config.relays != Relays::None;
    let key = DeviceKey::generate();
    let record = DeviceRecord::issue(&ProfileKey::generate()?, key.node_id(), 1, 0);
    let endpoint = Endpoint::bind(key, &record, config).await?;
    if uses_relays && !endpoint.wait_for_relay(RELAY_PATIENCE).await {
        eprintln!("warning: no relay answered, trying without");
    }
    Ok(endpoint)
}

async fn listen(network: Network, once: bool) -> Result<(), Error> {
    let show_addresses = network.show_addresses;
    let endpoint = start(network.config(&[])).await?;
    let result = tokio::select! {
        result = serve(&endpoint, once, show_addresses) => result,
        result = tokio::signal::ctrl_c() => result.map_err(Into::into),
    };
    endpoint.close().await;
    result
}

async fn serve(endpoint: &Endpoint, once: bool, show_addresses: bool) -> Result<(), Error> {
    let mut ticket = endpoint.address();
    if ticket.relays().is_empty() {
        if ticket.direct().is_empty() {
            return Err("this device has no address that others could connect to".into());
        }
        eprintln!("The ticket contains this device's IP addresses. Give it only to the other");
        eprintln!("device. With a relay, the ticket does not need them.");
    } else if !show_addresses {
        ticket = ticket.without_direct();
    }
    if show_addresses {
        for address in ticket.direct() {
            eprintln!("address: {address}");
        }
    }
    eprintln!("Ticket for \"connect-probe connect\":");
    println!("{ticket}");

    while let Some(incoming) = endpoint.accept().await {
        match incoming.accept().await {
            Ok(conn) => {
                serve_one(&conn, show_addresses).await;
                if once {
                    break;
                }
            }
            Err(error) => eprintln!("refused a connection: {error}"),
        }
    }
    Ok(())
}

async fn serve_one(conn: &Connection, show_addresses: bool) {
    eprintln!("connected, measuring");
    match measure::serve(conn).await {
        Ok((received, paths)) => {
            for path in report::path_lines(&paths, show_addresses) {
                eprintln!("{path}");
            }
            eprintln!("done: {:.2}% loss on the way here", received.loss_percent);
        }
        Err(error) => eprintln!("measurement failed: {error}"),
    }
    conn.close();
}

async fn connect(
    ticket: &PeerAddress,
    network: Network,
    plan: Plan,
    json: bool,
) -> Result<(), Error> {
    let show_addresses = network.show_addresses;
    let endpoint = start(network.config(ticket.relays())).await?;
    let result = measure_to(&endpoint, ticket, plan, show_addresses).await;
    endpoint.close().await;
    let summary = result?;
    if json {
        println!("{}", serde_json::to_string_pretty(&summary)?);
    } else {
        print!("{summary}");
    }
    Ok(())
}

async fn measure_to(
    endpoint: &Endpoint,
    ticket: &PeerAddress,
    plan: Plan,
    show_addresses: bool,
) -> Result<Summary, Error> {
    let since = Instant::now();
    let conn = endpoint.connect(ticket).await?;
    let connected_after = since.elapsed();
    eprintln!("connected, measuring for {} s", plan.seconds);
    let outcome = measure::dial(&conn, plan, since).await?;
    conn.close();
    Ok(Summary::new(plan, connected_after, outcome, show_addresses))
}
