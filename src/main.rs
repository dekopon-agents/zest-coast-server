mod bots;
mod names;
mod protocol;
mod room;
mod server;
mod stats;
mod voice;

use std::env;
use std::process::ExitCode;

use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};

const USAGE: &str = "usage: zest-coast-server
       zest-coast-server bots [--url ws://127.0.0.1:8080/play] [--rooms 8] [--riders 8] [--seconds 60] [--items 2]

The server reads LISTEN (0.0.0.0:8080), METRICS_LISTEN (0.0.0.0:9090) and ORIGINS (https://dekopon-agents.github.io),
a comma-separated list. An origin of http://localhost allows any port.

VOICE=on opens /voice. It hands out STUN_URLS and TURN_URLS, comma-separated lists, and passwords for the relay made with
TURN_SECRET, which is coturn's static-auth-secret.";

fn setting(name: &str, otherwise: &str) -> String {
    env::var(name).unwrap_or_else(|_| otherwise.into())
}

/// Off unless asked for.
fn voice() -> Result<Option<voice::Ice>, String> {
    match setting("VOICE", "off").as_str() {
        "off" => Ok(None),
        "on" => voice::Ice::new(
            &setting("STUN_URLS", ""),
            &setting("TURN_URLS", ""),
            &setting("TURN_SECRET", ""),
        )
        .map(Some),
        other => Err(format!("VOICE is on or off, not {other}")),
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let done = match args.split_first() {
        None => serve().await,
        Some((command, rest)) if command == "bots" => bots::run(rest).await,
        Some(_) => Err(USAGE.into()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

type Failure = Box<dyn std::error::Error + Send + Sync>;

async fn serve() -> Result<(), Failure> {
    let voice = voice()?;
    let public = TcpListener::bind(setting("LISTEN", "0.0.0.0:8080")).await?;
    let metrics = TcpListener::bind(setting("METRICS_LISTEN", "0.0.0.0:9090")).await?;
    let origins = setting("ORIGINS", "https://dekopon-agents.github.io");
    let (mut stop, mut interrupt) = (
        signal(SignalKind::terminate())?,
        signal(SignalKind::interrupt())?,
    );
    eprintln!(
        "zest-coast-server {} on {}, metrics on {}, voice {}, for {origins}",
        env!("CARGO_PKG_VERSION"),
        public.local_addr()?,
        metrics.local_addr()?,
        if voice.is_some() { "on" } else { "off" }
    );
    let stopped = async move {
        tokio::select! { _ = stop.recv() => {}, _ = interrupt.recv() => {} }
    };
    Ok(server::serve(server::App::new(&origins, voice), public, metrics, stopped).await?)
}
