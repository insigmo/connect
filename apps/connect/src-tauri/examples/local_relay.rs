//! A relay on this computer for tests of the whole app. It prints its address
//! and runs until its input ends.
//!
//! `local_relay [<port>]`: without a port it takes a free one. A fixed port is
//! needed for a phone, which reaches it through `adb reverse`.

use std::net::Ipv4Addr;

use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use tokio::task::spawn_blocking;

#[tokio::main]
async fn main() {
    let port = std::env::args().nth(1).map_or(0, |port| {
        port.parse().expect("the argument has to be a port")
    });
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new((Ipv4Addr::LOCALHOST, port)));
    let server = Server::spawn(config)
        .await
        .expect("a relay can listen on loopback");
    let address = server.http_addr().expect("the relay was configured");
    println!("http://{address}");
    let end = spawn_blocking(|| std::io::read_to_string(std::io::stdin()));
    // Whatever ended the input, nobody needs the relay any more.
    let _ = end.await;
    let _ = server.shutdown().await;
}
