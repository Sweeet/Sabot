//! `app serial PORT [settings...]`

use engine::{DataBits, FlowControl, Parity, Serial, SerialSettings, StopBits};

/// Reads the words after `serial`. After the port they can come in any order, and any left out
/// keep their default.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Serial, String> {
    let mut args = args.into_iter();
    // Without a port, the window lists the ones there are.
    let port = args.next().unwrap_or_default();
    let mut settings = SerialSettings::default();
    for arg in args {
        if let Some((data_bits, parity, stop_bits)) = frame(&arg) {
            settings.data_bits = data_bits;
            settings.parity = parity;
            settings.stop_bits = stop_bits;
        } else if let Some(flow_control) = flow_control(&arg) {
            settings.flow_control = flow_control;
        } else if let Some(baud_rate) = arg.parse().ok().filter(|baud| *baud >= 50) {
            settings.baud_rate = baud_rate;
        } else {
            return Err(format!("{arg:?} is not a serial setting"));
        }
    }
    Ok(Serial { port, settings })
}

/// Data bits, parity and stop bits, such as `8N1`.
fn frame(text: &str) -> Option<(DataBits, Parity, StopBits)> {
    let &[data_bits, parity, stop_bits] = text.as_bytes() else {
        return None;
    };
    Some((
        match data_bits {
            b'5' => DataBits::Five,
            b'6' => DataBits::Six,
            b'7' => DataBits::Seven,
            b'8' => DataBits::Eight,
            _ => return None,
        },
        match parity.to_ascii_uppercase() {
            b'N' => Parity::None,
            b'E' => Parity::Even,
            b'O' => Parity::Odd,
            _ => return None,
        },
        match stop_bits {
            b'1' => StopBits::One,
            b'2' => StopBits::Two,
            _ => return None,
        },
    ))
}

fn flow_control(text: &str) -> Option<FlowControl> {
    match text {
        "none" => Some(FlowControl::None),
        "hardware" => Some(FlowControl::Hardware),
        "software" => Some(FlowControl::Software),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_text(text: &str) -> Result<Serial, String> {
        parse(text.split_whitespace().map(Into::into))
    }

    #[test]
    fn settings_come_in_any_order() {
        let serial = parse_text("COM3").unwrap();
        assert_eq!(serial.port, "COM3");
        assert_eq!(serial.settings, SerialSettings::default());

        let expected = SerialSettings {
            baud_rate: 115_200,
            data_bits: DataBits::Seven,
            parity: Parity::Even,
            stop_bits: StopBits::Two,
            flow_control: FlowControl::Hardware,
        };
        for text in ["COM3 115200 7e2 hardware", "COM3 hardware 7E2 115200"] {
            assert_eq!(parse_text(text).unwrap().settings, expected);
        }
        assert_eq!(parse_text("COM3 300").unwrap().settings.baud_rate, 300);
    }

    #[test]
    fn mistakes_are_refused() {
        for text in ["COM3 fast", "COM3 0", "COM3 9N1", "COM3 8N3", "COM3 -9600"] {
            assert!(parse_text(text).is_err(), "{text}");
        }
    }
}
