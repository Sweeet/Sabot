//! What the device says before the connection is encrypted, read from a copy of its bytes.
//!
//! russh keeps most of this to itself, and it is what explains a login that fails. This only
//! listens: russh does its own reading and makes every decision.

use super::algorithms::{Chosen, Missing, Offer, choose, is_group_exchange};
use super::printable;

/// Far more than any device needs. After that it isn't SSH, and we stop listening.
const MAX_UNREAD: usize = 256 * 1024;
/// Lines before the version, such as "Too many users".
const MAX_GREETING: usize = 10;

const KEY_EXCHANGE_INIT: u8 = 20;
const NEW_KEYS: u8 = 21;
/// The device's key, or the group in a group exchange, which numbers its messages differently.
const REPLY: u8 = 31;
const GROUP_EXCHANGE_REPLY: u8 = 33;

#[derive(Debug)]
pub(super) struct Overheard {
    ours: Offer,
    unread: Vec<u8>,
    finished: bool,
    described: bool,
    pub greeting: Vec<String>,
    pub version: Option<String>,
    pub theirs: Option<Offer>,
    /// What follows from both offers. `None` until the device's has arrived.
    pub outcome: Option<Result<Chosen, Vec<Missing>>>,
    /// The size of the group the device sent for a group exchange.
    pub group_bits: Option<usize>,
    /// The type of the device's key, and its size if it is RSA.
    pub key: Option<(String, Option<usize>)>,
}

impl Overheard {
    pub(super) fn new(ours: Offer) -> Self {
        Self {
            ours,
            unread: vec![],
            finished: false,
            described: false,
            greeting: vec![],
            version: None,
            theirs: None,
            outcome: None,
            group_bits: None,
            key: None,
        }
    }

    /// Takes the next bytes from the device.
    pub(super) fn hear(&mut self, bytes: &[u8]) {
        if self.finished || bytes.is_empty() {
            return;
        }
        self.unread.extend_from_slice(bytes);
        while !self.finished && self.read_next().is_some() {}
        if self.finished || self.unread.len() > MAX_UNREAD {
            self.finished = true;
            self.unread = vec![];
        }
    }

    /// `None` until more has arrived.
    fn read_next(&mut self) -> Option<()> {
        if self.version.is_none() {
            let end = self.unread.iter().position(|&byte| byte == b'\n')?;
            let line: Vec<u8> = self.unread.drain(..=end).collect();
            let line = printable(&String::from_utf8_lossy(&line)).trim().to_owned();
            if line.starts_with("SSH-") {
                self.version = Some(line);
            } else if !line.is_empty() && self.greeting.len() < MAX_GREETING {
                self.greeting.push(line);
            }
            return Some(());
        }
        // The length, the length of the padding, the message, and the padding.
        let length = u32::from_be_bytes(*self.unread.first_chunk()?) as usize;
        if !(2..=MAX_UNREAD).contains(&length) {
            self.finished = true;
            return None;
        }
        if self.unread.len() < 4 + length {
            return None;
        }
        let packet: Vec<u8> = self.unread.drain(..4 + length).skip(4).collect();
        let message = (length - 1)
            .checked_sub(packet[0].into())
            .and_then(|length| packet[1..][..length].split_first());
        if let Some((&kind, body)) = message {
            self.read_message(kind, body);
        }
        Some(())
    }

    fn read_message(&mut self, kind: u8, mut body: &[u8]) {
        let uses_group_exchange = self.uses_group_exchange();
        match kind {
            KEY_EXCHANGE_INIT if self.theirs.is_none() => {
                if let Some(theirs) = read_offer(body) {
                    self.outcome = Some(choose(&self.ours, &theirs));
                    self.theirs = Some(theirs);
                }
            }
            REPLY if uses_group_exchange => {
                self.group_bits = read_string(&mut body).map(bits);
            }
            REPLY | GROUP_EXCHANGE_REPLY => {
                self.key = read_string(&mut body).and_then(read_key);
            }
            // Everything after this is encrypted.
            NEW_KEYS => self.finished = true,
            _ => {}
        }
    }

    pub(super) fn uses_group_exchange(&self) -> bool {
        matches!(&self.outcome, Some(Ok(chosen)) if is_group_exchange(&chosen.key_exchange))
    }

    /// For the connection log, so only the first call returns anything.
    pub(super) fn describe(&mut self) -> Vec<String> {
        if std::mem::replace(&mut self.described, true) {
            return vec![];
        }
        let mut lines: Vec<String> = self
            .greeting
            .iter()
            .map(|line| format!("The device says: {line}"))
            .collect();
        if let Some(version) = &self.version {
            lines.push(format!("The device's version is {version}"));
        }
        if let Some(theirs) = &self.theirs {
            lines.extend(describe_offer("We offer", &self.ours));
            lines.extend(describe_offer("The device offers", theirs));
        }
        if let Some(Ok(chosen)) = &self.outcome {
            lines.push(format!("Using {chosen}"));
        }
        if let Some(bits) = self.group_bits {
            lines.push(format!("The device's group has {bits} bits"));
        }
        lines
    }
}

fn describe_offer(who: &str, offer: &Offer) -> Vec<String> {
    let mut lines = vec![
        format!("{who} key exchange: {}", offer.key_exchange.join(", ")),
        format!("{who} host keys: {}", offer.host_keys.join(", ")),
    ];
    for (what, [to, from]) in [("ciphers", &offer.ciphers), ("MACs", &offer.macs)] {
        if to == from {
            lines.push(format!("{who} {what}: {}", to.join(", ")));
        } else {
            lines.push(format!("{who} {what} to the device: {}", to.join(", ")));
            lines.push(format!("{who} {what} from the device: {}", from.join(", ")));
        }
    }
    lines
}

fn read_offer(body: &[u8]) -> Option<Offer> {
    // It starts with 16 random bytes.
    let mut body = body.get(16..)?;
    let mut names = || {
        let names = printable(&String::from_utf8_lossy(read_string(&mut body)?));
        let names = names.split(',').filter(|name| !name.is_empty());
        Some(names.map(str::to_owned).collect::<Vec<_>>())
    };
    Some(Offer {
        key_exchange: names()?,
        host_keys: names()?,
        ciphers: [names()?, names()?],
        macs: [names()?, names()?],
    })
}

fn read_key(mut key: &[u8]) -> Option<(String, Option<usize>)> {
    let kind = printable(&String::from_utf8_lossy(read_string(&mut key)?));
    let size = if kind == "ssh-rsa" {
        let _exponent = read_string(&mut key)?;
        read_string(&mut key).map(bits)
    } else {
        None
    };
    Some((kind, size))
}

/// Text, bytes and numbers all come with their length in front.
fn read_string<'a>(body: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (length, rest) = body.split_first_chunk()?;
    let (text, rest) = rest.split_at_checked(u32::from_be_bytes(*length) as usize)?;
    *body = rest;
    Some(text)
}

/// The size of a number.
fn bits(number: &[u8]) -> usize {
    let zeros = number.iter().take_while(|&&byte| byte == 0).count();
    let number = &number[zeros..];
    number
        .first()
        .map_or(0, |first| number.len() * 8 - first.leading_zeros() as usize)
}

#[cfg(test)]
mod tests {
    use super::super::algorithms::{SshSettings, offered};
    use super::*;

    fn string(text: &[u8]) -> Vec<u8> {
        [&(text.len() as u32).to_be_bytes(), text].concat()
    }

    fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
        let padding = 7;
        let length = (2 + body.len() + padding) as u32;
        let start = [&length.to_be_bytes()[..], &[padding as u8, kind]].concat();
        [&start, body, &vec![0; padding]].concat()
    }

    fn init(lists: [&str; 6]) -> Vec<u8> {
        let mut body = vec![9; 16];
        for list in lists.into_iter().chain(["none", "none", "", ""]) {
            body.extend(string(list.as_bytes()));
        }
        body.extend([0; 5]);
        packet(KEY_EXCHANGE_INIT, &body)
    }

    fn overheard() -> Overheard {
        let settings = SshSettings {
            old_algorithms: true,
            ..SshSettings::default()
        };
        Overheard::new(Offer::from(&offered(&settings, true, std::iter::empty())))
    }

    #[test]
    fn hears_an_old_device_in_pieces_of_any_size() {
        let lists = [
            "diffie-hellman-group-exchange-sha1",
            "ssh-rsa",
            "3des-cbc,des-cbc",
            "aes128-cbc",
            "hmac-sha1",
            "hmac-sha1",
        ];
        let group = [string(&[0, 0x80, 0, 0]), string(&[2])].concat();
        let key = [string(b"ssh-rsa"), string(&[3]), string(&[0x7f; 96])].concat();
        let said = [
            b"Lab\x1b device\r\n\r\nSSH-1.99-Old-1.25\r\n".to_vec(),
            init(lists),
            packet(REPLY, &group),
            packet(GROUP_EXCHANGE_REPLY, &string(&key)),
            packet(NEW_KEYS, &[]),
            vec![0xff; 100],
        ]
        .concat();
        for size in [1, 5, 1000] {
            let mut heard = overheard();
            for piece in said.chunks(size) {
                heard.hear(piece);
            }
            assert_eq!(heard.greeting, ["Lab device"]);
            assert_eq!(heard.version.as_deref(), Some("SSH-1.99-Old-1.25"));
            let Some(Ok(chosen)) = &heard.outcome else {
                panic!("{:?}", heard.outcome);
            };
            assert_eq!(chosen.ciphers, ["3des-cbc", "aes128-cbc"]);
            assert_eq!(heard.group_bits, Some(24));
            assert_eq!(heard.key, Some(("ssh-rsa".into(), Some(767))));
            assert!(heard.finished && heard.unread.is_empty());
        }
    }

    #[test]
    fn nonsense_is_ignored() {
        let version = b"SSH-2.0-x\r\n".as_slice();
        for nonsense in [
            &[0xff; 40][..],
            &[0; 40],
            // The padding is longer than the packet.
            &[0, 0, 0, 2, 200, 20],
            // A list that claims to be longer than the message.
            &packet(KEY_EXCHANGE_INIT, &[0xff; 30]),
            &packet(REPLY, &[0xff; 3]),
        ] {
            let mut heard = overheard();
            heard.hear(&[version, nonsense].concat());
            assert_eq!(heard.theirs, None);
            assert_eq!(heard.key, None);
        }
        let mut heard = overheard();
        heard.hear(&vec![b'x'; MAX_UNREAD + 1]);
        assert!(heard.finished && heard.unread.is_empty());
    }
}
