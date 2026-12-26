//! Command line of the push gateway.

use std::{
    error::Error,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{Parser, Subcommand};
use connect_gateway::{Config, Server};
use connect_push::SecretKey;
use tracing_subscriber::{Layer, filter::Targets, layer::SubscriberExt, util::SubscriberInitExt};
use zeroize::Zeroizing;

/// Wakes phones with Connect through FCM and APNs.
#[derive(Parser)]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Runs the gateway until it gets SIGTERM or Ctrl+C.
    Run {
        /// TOML file with the settings. Variables that start with
        /// `CONNECT_GATEWAY_` win over it.
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Makes a new secret key and prints the public one for the app.
    NewKey {
        /// File for the secret key. Must not exist yet.
        file: PathBuf,
    },
    /// Prints the public key for the app.
    PublicKey {
        /// File with the secret key.
        file: PathBuf,
    },
}

fn main() -> ExitCode {
    match execute(Arguments::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn execute(command: Command) -> Result<(), Box<dyn Error>> {
    match command {
        Command::Run { config } => run(config.as_deref()),
        Command::NewKey { file } => {
            let key = SecretKey::generate()?;
            write_secret(&file, &key.to_secret_text())?;
            println!("{}", key.public());
            Ok(())
        }
        Command::PublicKey { file } => {
            let text = Zeroizing::new(fs::read_to_string(file)?);
            let key: SecretKey = text.trim().parse()?;
            println!("{}", key.public());
            Ok(())
        }
    }
}

fn write_secret(path: &Path, text: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    writeln!(file, "{text}")?;
    file.sync_all()
}

#[tokio::main]
async fn run(config: Option<&Path>) -> Result<(), Box<dyn Error>> {
    // Only our own messages: the libraries below log addresses and headers.
    let own = Targets::new().with_target("connect_gateway", tracing::Level::INFO);
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(io::stderr)
                .with_ansi(false)
                .with_filter(own),
        )
        .init();

    let config = Config::load(config, std::env::vars_os())?;
    let server = Server::bind(&config).await?;
    let on = |on| if on { "on" } else { "off" };
    tracing::info!(
        "listening on {}, Android {}, iPhone {}",
        server.local_addr()?,
        on(config.fcm.is_some()),
        on(config.apns.is_some()),
    );
    let stop = stop_signal()?;
    server.run(stop).await;
    tracing::info!("stopped");
    Ok(())
}

#[cfg(unix)]
fn stop_signal() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}

#[cfg(windows)]
fn stop_signal() -> io::Result<impl Future<Output = ()>> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        interrupt.recv().await;
    })
}
