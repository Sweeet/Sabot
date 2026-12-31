//! Connecting to a device over TCP.

use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::sync::mpsc;

use crate::{CloseReason, Event};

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
        Err(error) => {
            log(events, format!("Looking up {host} failed: {error}")).await;
            vec![]
        }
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
            Ok(Err(error)) => error,
            Err(_) => ErrorKind::TimedOut.into(),
        };
        log(events, format!("{address} {}", describe(&failure))).await;
        failures.push(failure.kind());
    }
    Err(explain(host, port, &failures))
}

/// Several addresses can fail in different ways. The log has each of them.
fn explain(host: &str, port: u16, failures: &[ErrorKind]) -> String {
    let network = "Check the address, and your network or VPN.";
    let Some(first) = failures.first() else {
        return format!("Could not find {host}\nCheck the name, and your network or VPN.");
    };
    if failures.iter().any(|failure| failure != first) {
        return format!("Could not connect to {host}\n{network}");
    }
    match first {
        ErrorKind::ConnectionRefused => format!(
            "{host} refused the connection\nCheck that port {port} is right and turned on there."
        ),
        ErrorKind::TimedOut => format!("{host} did not answer\n{network}"),
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => {
            format!("{host} can't be reached from this network\n{network}")
        }
        _ => format!("Could not connect to {host}\n{network}"),
    }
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

pub(crate) fn connection_lost() -> CloseReason {
    let why = "The connection was lost\nCheck your network or VPN, then reconnect.";
    CloseReason::Failed(why.into())
}

/// This fails only when the session has closed, and then nobody reads the log.
pub(crate) async fn log(events: &mpsc::Sender<Event>, line: String) {
    let _ = events.send(Event::Log(line)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_that_fail_differently_share_one_message() {
        let (refused, silent) = (ErrorKind::ConnectionRefused, ErrorKind::TimedOut);
        let heading = |failures: &[ErrorKind]| {
            let why = explain("device.example", 22, failures);
            why.split_once('\n').unwrap().0.to_owned()
        };
        assert_eq!(heading(&[]), "Could not find device.example");
        assert_eq!(heading(&[silent, silent]), "device.example did not answer");
        assert_eq!(
            heading(&[silent, refused]),
            "Could not connect to device.example"
        );
    }
}
