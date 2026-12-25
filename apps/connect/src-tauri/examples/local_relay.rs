//! A relay on this computer for tests of the whole app. It prints its address
//! and runs until its input ends.

use std::net::Ipv4Addr;

use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use tokio::task::spawn_blocking;

#[tokio::main]
async fn main() {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new((Ipv4Addr::LOCALHOST, 0)));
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
