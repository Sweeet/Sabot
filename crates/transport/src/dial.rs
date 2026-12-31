//! Connecting to a device over TCP.

use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::sync::mpsc;

use crate::Event;

/// How long to wait for one address. Some systems would otherwise wait for over two minutes.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Connects to the first address that answers, and logs each try.
pub(crate) async fn connect(
    host: &str,
    port: u16,
    events: &mpsc::Sender<Event>,
) -> Result<TcpStream, String> {
    let addresses: Vec<SocketAddr> = match tokio::net::lookup_host((host, port)).await {
        Ok(addresses) => addresses.collect(),
        Err(error) => return Err(format!("Could not find {host}: {error}")),
    };
    let mut failures = Vec::new();
    for (index, address) in addresses.iter().enumerate() {
        if addresses[..index].contains(address) {
            continue;
        }
        log(events, format!("Connecting to {address}")).await;
        let failure = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await
        {
            Ok(Ok(stream)) => {
                // Without this, small packets such as keys can wait for earlier ones.
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Ok(Err(error)) => describe(&error),
            Err(_) => describe(&ErrorKind::TimedOut.into()),
        };
        let failure = format!("{address} {failure}");
        log(events, failure.clone()).await;
        failures.push(failure);
    }
    if failures.is_empty() {
        return Err(format!("Could not find an address for {host}"));
    }
    Err(format!("Could not connect: {}", failures.join(", ")))
}

fn describe(error: &io::Error) -> String {
    match error.kind() {
        ErrorKind::ConnectionRefused => "refused the connection".into(),
        ErrorKind::TimedOut => "did not answer".into(),
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => {
            "can't be reached from this network".into()
        }
        _ => format!("failed: {error}"),
    }
}

/// This fails only when the session has closed, and then nobody reads the log.
pub(crate) async fn log(events: &mpsc::Sender<Event>, line: String) {
    let _ = events.send(Event::Log(line)).await;
}
