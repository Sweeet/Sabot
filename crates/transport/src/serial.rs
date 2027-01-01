//! A serial port, usually a console cable.

use std::collections::VecDeque;
use std::future::{pending, poll_fn};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep, sleep_until, timeout_at};
use tokio_serial::{ClearBuffer, SerialPort as _, SerialPortType, SerialStream};

pub use tokio_serial::{DataBits, FlowControl, Parity, StopBits};

use crate::{CloseReason, Event, Input, Link, MAX_OUTPUT, Sent, Transport, WindowSize, runtime};

const BREAK: Duration = Duration::from_millis(250);
/// USB adapters hold bytes for a moment before they go out on the wire.
const ADAPTER_DELAY: Duration = Duration::from_millis(20);
/// How long closing waits for typed text that is still going out.
const LAST_BYTES: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SerialSettings {
    pub baud_rate: u32,
    pub data_bits: DataBits,
    pub parity: Parity,
    pub stop_bits: StopBits,
    pub flow_control: FlowControl,
}

impl Default for SerialSettings {
    /// What most console ports use: 9600 8N1 with no flow control.
    fn default() -> Self {
        Self {
            baud_rate: 9600,
            data_bits: DataBits::Eight,
            parity: Parity::None,
            stop_bits: StopBits::One,
            flow_control: FlowControl::None,
        }
    }
}

impl SerialSettings {
    fn time_on_the_wire(&self, bytes: usize) -> Duration {
        let data = u8::from(self.data_bits);
        let parity = u8::from(self.parity != Parity::None);
        let stop = u8::from(self.stop_bits);
        let bits = f64::from(1 + data + parity + stop) * bytes as f64;
        Duration::from_secs_f64(bits / f64::from(self.baud_rate.max(1)))
    }
}

/// A session on a serial port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Serial {
    /// Such as `COM3` or `/dev/ttyUSB0`. If it is empty, the session ends with a list of ports.
    pub port: String,
    pub settings: SerialSettings,
}

impl Transport for Serial {
    fn start(self: Box<Self>, link: Link) {
        match runtime::handle() {
            Ok(runtime) => {
                runtime.spawn(connect(*self, link));
            }
            Err(error) => {
                // The queue is still empty, so there is room.
                let failed = CloseReason::Failed(error.to_string());
                let _ = link.events.try_send(Event::Closed(failed));
            }
        }
    }
}

/// A port on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SerialPort {
    /// What [`Serial::port`] takes, such as `COM3`.
    pub name: String,
    /// For people, such as `USB Serial Port (COM3)`. It always contains the name.
    pub label: String,
}

/// The ports on this computer. It asks the system each time and can take a moment, so don't call
/// it on the UI thread.
pub fn serial_ports() -> io::Result<Vec<SerialPort>> {
    let mut ports: Vec<_> = tokio_serial::available_ports()?
        .into_iter()
        // macOS lists each port twice. Opening the `tty` one can wait for a modem to answer.
        .filter(|port| !port.port_name.starts_with("/dev/tty.") && !port.port_name.is_empty())
        .map(|port| {
            let product = match port.port_type {
                SerialPortType::UsbPort(usb) => usb.product,
                _ => None,
            };
            SerialPort {
                label: label(&port.port_name, product),
                name: port.port_name,
            }
        })
        .collect();
    // COM10 comes after COM9.
    ports.sort_by(|a, b| (a.name.len(), &a.name).cmp(&(b.name.len(), &b.name)));
    Ok(ports)
}

fn label(name: &str, product: Option<String>) -> String {
    match product {
        // Windows already puts the port in the product's name.
        Some(product) if product.contains(name) => product,
        Some(product) if !product.is_empty() => format!("{product} ({name})"),
        _ => name.to_owned(),
    }
}

async fn connect(serial: Serial, link: Link) {
    let Link {
        events,
        input,
        mut size,
    } = link;
    let opening = tokio::task::spawn_blocking({
        let serial = serial.clone();
        move || open(&serial)
    });
    let opened = tokio::select! {
        opened = opening => opened.unwrap_or_else(|error| Err(error.to_string())),
        // The port closes again by itself if it still opens.
        () = close_wanted(&mut size) => {
            let _ = events.send(Event::Closed(CloseReason::Requested)).await;
            return;
        }
    };
    let reason = match opened {
        Ok(mut port) => {
            let _ = events.send(Event::Opened).await;
            match run(&mut port, &serial.settings, &events, input, size).await {
                Ok(()) => CloseReason::Requested,
                Err(lost) => CloseReason::Lost(lost.describe(&serial.port)),
            }
        }
        Err(message) if serial.port.is_empty() => CloseReason::Failed(message),
        // An adapter that is plugged in again has its port back.
        Err(message) => CloseReason::Lost(message),
    };
    // This fails when the session closed first and nobody is listening.
    let _ = events.send(Event::Closed(reason)).await;
}

/// Returns when the session wants the connection closed. A serial port has no window size.
async fn close_wanted(size: &mut watch::Receiver<WindowSize>) {
    while size.changed().await.is_ok() {}
}

/// Blocks, because Windows can take seconds to open a port, for example over Bluetooth.
fn open(serial: &Serial) -> Result<SerialStream, String> {
    if serial.port.is_empty() {
        return Err(format!("No serial port was chosen. {}", list_ports()));
    }
    let settings = &serial.settings;
    // tokio-serial adds this prefix itself.
    let path = serial.port.trim_start_matches(r"\\.\");
    let builder = tokio_serial::new(path, settings.baud_rate)
        .data_bits(settings.data_bits)
        .parity(settings.parity)
        .stop_bits(settings.stop_bits)
        .flow_control(settings.flow_control);
    let mut port = SerialStream::open(&builder)
        .map_err(|error| format!("Could not open {}: {error}. {}", serial.port, hint(serial)))?;
    // Some devices stay silent until these say that a terminal is there. Virtual ports don't have
    // them. With hardware flow control, the driver uses RTS itself.
    let _ = port.write_data_terminal_ready(true);
    if settings.flow_control != FlowControl::Hardware {
        let _ = port.write_request_to_send(true);
    }
    Ok(port)
}

fn hint(serial: &Serial) -> String {
    let ports = serial_ports().unwrap_or_default();
    let exists = ports
        .iter()
        .any(|port| port.name.eq_ignore_ascii_case(&serial.port));
    if exists {
        "Another program may be using it, or you may not have permission to use it.".into()
    } else {
        list_ports()
    }
}

fn list_ports() -> String {
    match serial_ports() {
        Ok(ports) if ports.is_empty() => "This computer has no serial ports.".into(),
        Ok(ports) => {
            let labels: Vec<_> = ports.into_iter().map(|port| port.label).collect();
            format!("Ports on this computer: {}.", labels.join(", "))
        }
        Err(error) => format!("The ports on this computer could not be listed: {error}."),
    }
}

/// What a session needs from a port, so that tests can check breaks without one.
trait Port: AsyncRead + AsyncWrite + Unpin + Send {
    fn set_break(&mut self, on: bool) -> io::Result<()>;
    /// After a failed read: whether the port still works, so that reading can go on.
    fn recovers(&mut self) -> bool;
    /// Throws away what hasn't been sent, so that closing can't hang on a device that has
    /// stopped us with flow control.
    fn discard(&mut self);
}

impl Port for SerialStream {
    fn set_break(&mut self, on: bool) -> io::Result<()> {
        let result = if on {
            tokio_serial::SerialPort::set_break(self)
        } else {
            self.clear_break()
        };
        result.map_err(Into::into)
    }

    fn recovers(&mut self) -> bool {
        // Windows can fail one read because of noise on the line. This call clears that error,
        // and it fails if the port has gone.
        cfg!(windows) && self.bytes_to_read().is_ok()
    }

    fn discard(&mut self) {
        let _ = self.clear(ClearBuffer::All);
    }
}

#[derive(Debug)]
enum Lost {
    /// The port has gone. Some systems give no error.
    Port(Option<io::Error>),
    Break(io::Error),
}

impl Lost {
    fn describe(&self, port: &str) -> String {
        match self {
            Lost::Port(None) => format!("{port} was disconnected. Is the cable still plugged in?"),
            Lost::Port(Some(error)) => {
                format!("{port} was disconnected. Is the cable still plugged in? ({error})")
            }
            Lost::Break(error) => format!("{port} could not send a break: {error}"),
        }
    }
}

enum Moved {
    Read(io::Result<usize>),
    Wrote(io::Result<usize>),
}

/// Runs until the session wants to close, or the port is lost.
async fn run(
    port: &mut impl Port,
    settings: &SerialSettings,
    events: &mpsc::Sender<Event>,
    mut input: mpsc::UnboundedReceiver<Input>,
    mut size: watch::Receiver<WindowSize>,
) -> Result<(), Lost> {
    let mut buffer = vec![0; MAX_OUTPUT];
    let mut failed_reads = 0;
    // Room for the next output. Without it we don't read, so the device has to wait.
    let mut room = None;
    let mut writing: Vec<u8> = Vec::new();
    // When everything written so far has left the port, if the device doesn't hold it up.
    let mut sent_at = Instant::now();
    // The next change of the break signal, and whether it turns it on.
    let mut break_change: Option<(Instant, bool)> = None;
    // What to report, and when.
    let mut reports: VecDeque<(Instant, Sent)> = VecDeque::new();

    loop {
        tokio::select! {
            biased;
            () = close_wanted(&mut size) => break,
            () = sleep_until(break_change.map_or(sent_at, |(at, _)| at)),
                if break_change.is_some() =>
            {
                let on = break_change.is_some_and(|(_, on)| on);
                port.set_break(on).map_err(Lost::Break)?;
                break_change = on.then(|| (Instant::now() + BREAK, false));
                // So that a second break doesn't run into this one.
                sent_at = Instant::now();
            }
            () = sleep_until(reports.front().map_or(sent_at, |(at, _)| *at)),
                if !reports.is_empty() =>
            {
                if let Some((_, sent)) = reports.pop_front() {
                    sent.report();
                }
            }
            next = input.recv(), if writing.is_empty() && break_change.is_none() => match next {
                Some(Input::Bytes(bytes)) => writing = bytes,
                // Ports accept bytes long before they are sent, and a break would overtake them.
                Some(Input::Break) => break_change = Some((sent_at + ADAPTER_DELAY, true)),
                // A cable has nothing in between that could drop it.
                Some(Input::KeepAlive) => {}
                // A pause in a paste has to start when the device has the line, not when the
                // port's buffer does.
                Some(Input::Report(sent)) => reports.push_back((sent_at, sent)),
                None => break,
            },
            permit = events.reserve(), if room.is_none() => match permit {
                Ok(permit) => room = Some(permit),
                Err(_) => break,
            },
            moved = transfer(port, room.is_some().then_some(&mut buffer), &writing) => match moved {
                Moved::Wrote(Ok(count)) if count > 0 => {
                    writing.drain(..count);
                    sent_at = sent_at.max(Instant::now()) + settings.time_on_the_wire(count);
                }
                Moved::Wrote(result) => return Err(Lost::Port(result.err())),
                Moved::Read(Ok(count)) if count > 0 => {
                    failed_reads = 0;
                    if let Some(permit) = room.take() {
                        permit.send(Event::Output(buffer[..count].to_vec()));
                    }
                }
                Moved::Read(result) => {
                    failed_reads += 1;
                    if failed_reads > 100 || !port.recovers() {
                        return Err(Lost::Port(result.err()));
                    }
                    sleep(Duration::from_millis(10)).await;
                }
            },
        }
    }

    if break_change.is_some_and(|(_, on)| !on) {
        let _ = port.set_break(false);
    }
    // Typed text that is still on its way, such as `exit`.
    let deadline = Instant::now() + LAST_BYTES;
    while !writing.is_empty() {
        match timeout_at(deadline, transfer(port, None, &writing)).await {
            Ok(Moved::Wrote(Ok(count))) if count > 0 => {
                writing.drain(..count);
                sent_at = sent_at.max(Instant::now()) + settings.time_on_the_wire(count);
            }
            _ => break,
        }
    }
    sleep_until(deadline.min(sent_at + ADAPTER_DELAY)).await;
    port.discard();
    Ok(())
}

/// Writes or reads, whichever can go first. Nothing is lost if it is dropped before it finishes.
async fn transfer(port: &mut impl Port, mut buffer: Option<&mut Vec<u8>>, writing: &[u8]) -> Moved {
    if buffer.is_none() && writing.is_empty() {
        return pending().await;
    }
    poll_fn(|context: &mut Context<'_>| {
        // Writing comes first, so typing never waits behind output.
        if !writing.is_empty()
            && let Poll::Ready(result) = Pin::new(&mut *port).poll_write(context, writing)
        {
            return Poll::Ready(Moved::Wrote(result));
        }
        if let Some(buffer) = buffer.as_deref_mut() {
            let mut buffer = ReadBuf::new(buffer);
            if let Poll::Ready(result) = Pin::new(&mut *port).poll_read(context, &mut buffer) {
                let count = buffer.filled().len();
                return Poll::Ready(Moved::Read(result.map(|()| count)));
            }
        }
        Poll::Pending
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream, duplex};

    use super::*;

    #[derive(Clone, Debug, PartialEq)]
    enum Action {
        Wrote(Vec<u8>),
        Break(bool),
        Discarded,
    }

    type Actions = Arc<Mutex<Vec<(Instant, Action)>>>;

    /// Takes bytes at once, like a real port's buffer, and notes when everything happened.
    struct FakePort {
        line: DuplexStream,
        actions: Actions,
        breaks_work: bool,
    }

    impl FakePort {
        fn note(&self, action: Action) {
            self.actions.lock().unwrap().push((Instant::now(), action));
        }
    }

    impl AsyncRead for FakePort {
        fn poll_read(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
            buffer: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.line).poll_read(context, buffer)
        }
    }

    impl AsyncWrite for FakePort {
        fn poll_write(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            let result = Pin::new(&mut self.line).poll_write(context, bytes);
            if let Poll::Ready(Ok(count)) = result {
                self.note(Action::Wrote(bytes[..count].to_vec()));
            }
            result
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    impl Port for FakePort {
        fn set_break(&mut self, on: bool) -> io::Result<()> {
            if !self.breaks_work {
                return Err(io::Error::other("not supported"));
            }
            self.note(Action::Break(on));
            Ok(())
        }
        fn recovers(&mut self) -> bool {
            false
        }
        fn discard(&mut self) {
            self.note(Action::Discarded);
        }
    }

    struct Running {
        device: DuplexStream,
        actions: Actions,
        input: mpsc::UnboundedSender<Input>,
        events: mpsc::Receiver<Event>,
        size: watch::Sender<WindowSize>,
        ended: tokio::task::JoinHandle<Result<(), Lost>>,
    }

    /// `buffer` is how much the port takes before writing has to wait.
    fn start(buffer: usize, breaks_work: bool) -> Running {
        let (line, device) = duplex(buffer);
        let actions = Actions::default();
        let mut port = FakePort {
            line,
            actions: actions.clone(),
            breaks_work,
        };
        let (input, link_input) = mpsc::unbounded_channel();
        let (link_events, events) = mpsc::channel(4);
        let (size, link_size) = watch::channel(WindowSize {
            columns: 80,
            rows: 24,
        });
        let ended = tokio::spawn(async move {
            let settings = SerialSettings::default();
            run(&mut port, &settings, &link_events, link_input, link_size).await
        });
        Running {
            device,
            actions,
            input,
            events,
            size,
            ended,
        }
    }

    fn bytes(text: &str) -> Input {
        Input::Bytes(text.into())
    }

    // Paused time skips ahead whenever everything waits, so the times are exact.
    #[tokio::test(start_paused = true)]
    async fn a_break_waits_for_earlier_bytes_and_holds_back_later_ones() {
        let mut running = start(4096, true);
        let started = Instant::now();
        // 96 bytes take 100 ms at 9600 8N1.
        let before = "x".repeat(96);
        running.input.send(bytes(&before)).unwrap();
        running.input.send(Input::Break).unwrap();
        running.input.send(bytes("after")).unwrap();

        // Output still arrives while the break is on.
        sleep(Duration::from_millis(200)).await;
        running.device.write_all(b"rommon 1 >").await.unwrap();
        let Some(Event::Output(output)) = running.events.recv().await else {
            panic!("expected output");
        };
        assert_eq!(output, b"rommon 1 >");
        assert_eq!(started.elapsed(), Duration::from_millis(200));

        sleep(Duration::from_secs(1)).await;
        let actions = running.actions.lock().unwrap().clone();
        let kinds: Vec<_> = actions.iter().map(|(_, action)| action.clone()).collect();
        assert_eq!(
            kinds,
            [
                Action::Wrote(before.into()),
                Action::Break(true),
                Action::Break(false),
                Action::Wrote(b"after".into()),
            ]
        );
        let on = actions[1].0 - started;
        assert!(
            (120..=122).contains(&on.as_millis()),
            "break began after {on:?}"
        );
        let length = actions[2].0 - actions[1].0;
        assert!((250..=252).contains(&length.as_millis()), "{length:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn bytes_are_reported_once_they_are_on_the_wire() {
        let running = start(4096, true);
        let started = Instant::now();
        let sent = Sent::default();
        // 960 bytes take a second at 9600 8N1.
        running.input.send(bytes(&"x".repeat(960))).unwrap();
        running.input.send(Input::Report(sent.clone())).unwrap();
        // Typing doesn't wait for it.
        running.input.send(bytes("\x03")).unwrap();
        sent.reported().await;
        let elapsed = started.elapsed().as_millis();
        assert!((1000..=1002).contains(&elapsed), "{elapsed} ms");
        let actions = running.actions.lock().unwrap().clone();
        assert_eq!(actions.last().unwrap().0, started);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_break_is_reported() {
        let running = start(4096, false);
        running.input.send(Input::Break).unwrap();
        let lost = running.ended.await.unwrap().unwrap_err();
        assert_eq!(
            lost.describe("COM3"),
            "COM3 could not send a break: not supported"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn unplugging_is_reported() {
        let running = start(4096, true);
        drop(running.device);
        let lost = running.ended.await.unwrap().unwrap_err();
        assert_eq!(
            lost.describe("COM3"),
            "COM3 was disconnected. Is the cable still plugged in?"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn closing_works_while_the_device_holds_us_up() {
        let started = Instant::now();
        // The device takes 4 bytes and no more.
        let Running {
            device,
            actions,
            input,
            events: _events,
            size,
            ended,
        } = start(4, true);
        input.send(bytes("a long paste")).unwrap();
        sleep(Duration::from_millis(50)).await;
        drop(size);
        ended.await.unwrap().unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(actions.lock().unwrap().last().unwrap().1, Action::Discarded);
        drop(device);
    }

    #[tokio::test(start_paused = true)]
    async fn closing_ends_a_break_and_sends_the_last_text() {
        let mut running = start(4096, true);
        running.input.send(bytes("exit\r")).unwrap();
        running.input.send(Input::Break).unwrap();
        sleep(Duration::from_millis(100)).await;
        drop(running.size);
        running.ended.await.unwrap().unwrap();
        let actions = running.actions.lock().unwrap().clone();
        assert!(actions.iter().any(|(_, a)| *a == Action::Break(false)));
        let mut sent = [0; 5];
        running.device.read_exact(&mut sent).await.unwrap();
        assert_eq!(&sent, b"exit\r");
    }

    /// Typing must go out while the terminal is too busy to take more output.
    #[tokio::test(start_paused = true)]
    async fn typing_works_while_output_waits() {
        let mut running = start(64, true);
        // Fills the queue of 4 events and the line.
        let flood = tokio::spawn(async move {
            let (mut reader, mut writer) = tokio::io::split(running.device);
            let writing = async { while writer.write_all(b"flood").await.is_ok() {} };
            let mut key = [0];
            tokio::select! {
                () = writing => panic!("the port was lost"),
                read = reader.read_exact(&mut key) => read.unwrap(),
            };
            key[0]
        });
        sleep(Duration::from_millis(50)).await;
        assert_eq!(running.events.len(), 4);
        running.input.send(bytes("\x03")).unwrap();
        assert_eq!(flood.await.unwrap(), 3);
        running.events.close();
    }

    #[test]
    fn labels_name_the_port_once() {
        let label = |name, product: Option<&str>| label(name, product.map(Into::into));
        let windows = label("COM3", Some("USB Serial Port (COM3)"));
        assert_eq!(windows, "USB Serial Port (COM3)");
        let linux = label("/dev/ttyUSB0", Some("FT232R USB UART"));
        assert_eq!(linux, "FT232R USB UART (/dev/ttyUSB0)");
        assert_eq!(label("COM1", None), "COM1");
    }
}
