//! What we offer a device, and what comes of it.
//!
//! The lists are our own, because russh's defaults include SHA-1 host keys and leave out good
//! algorithms that some devices need. russh names only the first kind of algorithm that doesn't
//! match, so the choice is worked out here too, to be able to name them all.

use std::fmt;

use russh::keys::{Algorithm, EcdsaCurve, HashAlg};
use russh::{Preferred, cipher, compression, kex, mac};

use super::LoginKey;

const KEY_EXCHANGE: &[kex::Name] = &[
    kex::MLKEM768X25519_SHA256,
    kex::CURVE25519,
    kex::CURVE25519_PRE_RFC_8731,
    kex::ECDH_SHA2_NISTP256,
    kex::ECDH_SHA2_NISTP384,
    kex::ECDH_SHA2_NISTP521,
    kex::DH_GEX_SHA256,
    kex::DH_G14_SHA256,
    kex::DH_G16_SHA512,
    kex::DH_G18_SHA512,
];

const OLD_KEY_EXCHANGE: &[kex::Name] = &[kex::DH_G14_SHA1, kex::DH_GEX_SHA1, kex::DH_G1_SHA1];

/// Not algorithms, but announced in the same list.
const EXTENSIONS: &[kex::Name] = &[
    kex::EXTENSION_SUPPORT_AS_CLIENT,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
];

const CIPHERS: &[cipher::Name] = &[
    cipher::CHACHA20_POLY1305,
    cipher::AES_256_GCM,
    cipher::AES_128_GCM,
    cipher::AES_256_CTR,
    cipher::AES_192_CTR,
    cipher::AES_128_CTR,
];

const OLD_CIPHERS: &[cipher::Name] = &[
    cipher::AES_256_CBC,
    cipher::AES_192_CBC,
    cipher::AES_128_CBC,
    cipher::TRIPLE_DES_CBC,
];

/// These check their own data, so they need no MAC.
const NO_MAC_NEEDED: &[cipher::Name] = &[
    cipher::CHACHA20_POLY1305,
    cipher::AES_256_GCM,
    cipher::AES_128_GCM,
];

const MACS: &[mac::Name] = &[
    mac::HMAC_SHA256_ETM,
    mac::HMAC_SHA512_ETM,
    mac::HMAC_SHA256,
    mac::HMAC_SHA512,
];

const OLD_MACS: &[mac::Name] = &[mac::HMAC_SHA1_ETM, mac::HMAC_SHA1];

const HOST_KEYS: &[Algorithm] = &[
    Algorithm::Ed25519,
    Algorithm::Ecdsa {
        curve: EcdsaCurve::NistP256,
    },
    Algorithm::Ecdsa {
        curve: EcdsaCurve::NistP384,
    },
    Algorithm::Ecdsa {
        curve: EcdsaCurve::NistP521,
    },
    Algorithm::Rsa {
        hash: Some(HashAlg::Sha512),
    },
    Algorithm::Rsa {
        hash: Some(HashAlg::Sha256),
    },
];

/// RSA without a hash signs with SHA-1.
const OLD_HOST_KEYS: &[Algorithm] = &[Algorithm::Rsa { hash: None }, Algorithm::Dsa];

/// How to log in, apart from where. A template can fill this in later.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SshSettings {
    /// Also offers algorithms that are too weak for normal use, after all the good ones.
    pub old_algorithms: bool,
    pub algorithms: AlgorithmLists,
    pub key: LoginKey,
}

/// Exact algorithms, best first, by their SSH names. An empty list stands for all of ours. Old
/// ones are still only offered when [`SshSettings::old_algorithms`] is on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AlgorithmLists {
    pub key_exchange: Vec<String>,
    pub host_keys: Vec<String>,
    pub ciphers: Vec<String>,
    pub macs: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlgorithmKind {
    KeyExchange,
    HostKey,
    Cipher,
    Mac,
}

impl fmt::Display for AlgorithmKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::KeyExchange => "Key exchange",
            Self::HostKey => "Host key",
            Self::Cipher => "Cipher",
            Self::Mac => "MAC",
        })
    }
}

impl AlgorithmKind {
    pub(super) fn plural(self) -> &'static str {
        match self {
            Self::KeyExchange => "key exchange methods",
            Self::HostKey => "host key types",
            Self::Cipher => "ciphers",
            Self::Mac => "MACs",
        }
    }
}

/// An old algorithm that a device can't do without.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OldAlgorithm {
    pub kind: AlgorithmKind,
    /// Its SSH name, for example `diffie-hellman-group1-sha1`.
    pub name: String,
}

/// The algorithms one side offers, best first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Offer {
    pub key_exchange: Vec<String>,
    pub host_keys: Vec<String>,
    /// To the device, and from it. They can differ.
    pub ciphers: [Vec<String>; 2],
    pub macs: [Vec<String>; 2],
}

/// What a connection uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Chosen {
    pub key_exchange: String,
    pub host_key: String,
    /// To the device, and from it.
    pub ciphers: [String; 2],
    /// `None` where the cipher needs none.
    pub macs: [Option<String>; 2],
}

/// A kind of algorithm where nothing matches, with everything the device offers of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Missing {
    pub kind: AlgorithmKind,
    pub theirs: Vec<String>,
}

/// What it takes to connect to a device after all.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Remedy {
    /// The algorithms already match.
    NotNeeded,
    AllowOld(Vec<OldAlgorithm>),
    /// Only the connection's own lists are in the way.
    ChangeLists(Vec<Missing>),
    None(Vec<Missing>),
}

/// The first name in the settings that we don't know.
pub(super) fn unknown_name(lists: &AlgorithmLists) -> Option<&str> {
    let everything = SshSettings {
        old_algorithms: true,
        ..SshSettings::default()
    };
    let known = Offer::from(&offered(&everything, true, std::iter::empty()));
    [
        (&lists.key_exchange, &known.key_exchange),
        (&lists.host_keys, &known.host_keys),
        (&lists.ciphers, &known.ciphers[0]),
        (&lists.macs, &known.macs[0]),
    ]
    .into_iter()
    .find_map(|(names, known)| names.iter().find(|name| !known.contains(name)))
    .map(String::as_str)
}

/// `saved` are the types of key we already have for the device. They are asked for first, so that
/// a device with several keys doesn't look changed.
pub(super) fn offered(
    settings: &SshSettings,
    group_exchange: bool,
    saved: impl Iterator<Item = Algorithm>,
) -> Preferred {
    let lists = &settings.algorithms;
    let old = settings.old_algorithms;

    let mut key_exchange = pick(KEY_EXCHANGE, OLD_KEY_EXCHANGE, old, &lists.key_exchange);
    key_exchange.retain(|name| group_exchange || !is_group_exchange(name.as_ref()));
    key_exchange.extend(EXTENSIONS);

    let saved: Vec<_> = saved.collect();
    let is_saved = |offered: &Algorithm| {
        saved.iter().any(|saved| match (saved, offered) {
            // One RSA key can sign in several ways.
            (Algorithm::Rsa { .. }, Algorithm::Rsa { .. }) => true,
            _ => saved == offered,
        })
    };
    let mut host_keys = pick(HOST_KEYS, OLD_HOST_KEYS, old, &lists.host_keys);
    host_keys.sort_by_key(|algorithm| !is_saved(algorithm));

    Preferred {
        kex: key_exchange.into(),
        key: host_keys.into(),
        host_key_certificates: (&[]).into(),
        cipher: pick(CIPHERS, OLD_CIPHERS, old, &lists.ciphers).into(),
        mac: pick(MACS, OLD_MACS, old, &lists.macs).into(),
        compression: (&[compression::NONE]).into(),
    }
}

/// The names in `wanted`, or all of them, without the old ones unless they are allowed.
fn pick<T: Clone + AlgorithmName>(
    good: &[T],
    old: &[T],
    allow_old: bool,
    wanted: &[String],
) -> Vec<T> {
    let old = if allow_old { old } else { &[] };
    let allowed = || good.iter().chain(old);
    if wanted.is_empty() {
        return allowed().cloned().collect();
    }
    let find = |name: &String| allowed().find(|algorithm| algorithm.name() == *name);
    wanted.iter().filter_map(find).cloned().collect()
}

trait AlgorithmName {
    fn name(&self) -> String;
}

macro_rules! named {
    ($($type:ty),*) => {$(
        impl AlgorithmName for $type {
            fn name(&self) -> String {
                self.as_ref().to_owned()
            }
        }
    )*};
}
named!(kex::Name, cipher::Name, mac::Name);

impl AlgorithmName for Algorithm {
    fn name(&self) -> String {
        self.to_string()
    }
}

impl From<&Preferred> for Offer {
    fn from(preferred: &Preferred) -> Self {
        fn names<T: AlgorithmName>(algorithms: &[T]) -> Vec<String> {
            algorithms.iter().map(T::name).collect()
        }
        let key_exchange = preferred
            .kex
            .iter()
            .filter(|name| !EXTENSIONS.contains(name));
        let (ciphers, macs) = (names(&preferred.cipher), names(&preferred.mac));
        Self {
            key_exchange: key_exchange.map(AlgorithmName::name).collect(),
            host_keys: names(&preferred.key),
            ciphers: [ciphers.clone(), ciphers],
            macs: [macs.clone(), macs],
        }
    }
}

pub(super) fn is_group_exchange(key_exchange: &str) -> bool {
    key_exchange.starts_with("diffie-hellman-group-exchange-")
}

/// Chooses as SSH does: our first algorithm that the device has too.
pub(super) fn choose(ours: &Offer, theirs: &Offer) -> Result<Chosen, Vec<Missing>> {
    let mut missing: Vec<Missing> = vec![];
    let mut first = |kind, ours: &[String], theirs: &[String]| {
        let found = ours.iter().find(|name| theirs.contains(name)).cloned();
        if found.is_none() {
            let theirs = theirs.to_vec();
            let one = Missing { kind, theirs };
            // Usually both directions lack the same.
            if !missing.contains(&one) {
                missing.push(one);
            }
        }
        found
    };
    let key_exchange = first(
        AlgorithmKind::KeyExchange,
        &ours.key_exchange,
        &theirs.key_exchange,
    );
    let host_key = first(AlgorithmKind::HostKey, &ours.host_keys, &theirs.host_keys);
    let ciphers = [0, 1].map(|way| {
        first(
            AlgorithmKind::Cipher,
            &ours.ciphers[way],
            &theirs.ciphers[way],
        )
    });
    let macs = [0, 1].map(|way| {
        let needed = ciphers[way]
            .as_ref()
            .is_none_or(|cipher| !NO_MAC_NEEDED.iter().any(|name| name.as_ref() == cipher));
        needed.then(|| first(AlgorithmKind::Mac, &ours.macs[way], &theirs.macs[way]))
    });
    match (key_exchange, host_key, ciphers) {
        (Some(key_exchange), Some(host_key), [Some(to), Some(from)]) if missing.is_empty() => {
            Ok(Chosen {
                key_exchange,
                host_key,
                ciphers: [to, from],
                macs: macs.map(Option::flatten),
            })
        }
        _ => Err(missing),
    }
}

/// What would let the settings connect to a device that offers `theirs`.
pub(super) fn remedy(settings: &SshSettings, group_exchange: bool, theirs: &Offer) -> Remedy {
    let choose_with = |settings: &SshSettings| {
        let ours = offered(settings, group_exchange, std::iter::empty());
        choose(&Offer::from(&ours), theirs)
    };
    if choose_with(settings).is_ok() {
        return Remedy::NotNeeded;
    }
    let with_old = SshSettings {
        old_algorithms: true,
        ..settings.clone()
    };
    let missing = match choose_with(&with_old) {
        Ok(chosen) => return Remedy::AllowOld(chosen.old()),
        Err(missing) => missing,
    };
    let without_lists = SshSettings {
        algorithms: AlgorithmLists::default(),
        ..with_old
    };
    match choose_with(&without_lists) {
        Ok(_) => Remedy::ChangeLists(missing),
        Err(missing) => Remedy::None(missing),
    }
}

impl Chosen {
    fn old(&self) -> Vec<OldAlgorithm> {
        fn is_old<T: AlgorithmName>(old: &[T], name: &str) -> bool {
            old.iter().any(|old| old.name() == name)
        }
        let mut found: Vec<OldAlgorithm> = vec![];
        let mut add = |kind, name: &String, old: bool| {
            let name = name.clone();
            let one = OldAlgorithm { kind, name };
            if old && !found.contains(&one) {
                found.push(one);
            }
        };
        let name = &self.key_exchange;
        add(
            AlgorithmKind::KeyExchange,
            name,
            is_old(OLD_KEY_EXCHANGE, name),
        );
        let name = &self.host_key;
        add(AlgorithmKind::HostKey, name, is_old(OLD_HOST_KEYS, name));
        for name in &self.ciphers {
            add(AlgorithmKind::Cipher, name, is_old(OLD_CIPHERS, name));
        }
        for name in self.macs.iter().flatten() {
            add(AlgorithmKind::Mac, name, is_old(OLD_MACS, name));
        }
        found
    }
}

impl fmt::Display for Chosen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}, {}", self.key_exchange, self.host_key)?;
        let same = self.ciphers[0] == self.ciphers[1] && self.macs[0] == self.macs[1];
        for (way, direction) in ["to the device", "from the device"].into_iter().enumerate() {
            write!(f, ", {}", self.ciphers[way])?;
            if let Some(mac) = &self.macs[way] {
                write!(f, " with {mac}")?;
            }
            if same {
                break;
            }
            write!(f, " {direction}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(settings: &SshSettings) -> Offer {
        Offer::from(&offered(settings, true, std::iter::empty()))
    }

    fn allowed() -> SshSettings {
        SshSettings {
            old_algorithms: true,
            ..SshSettings::default()
        }
    }

    fn list(names: &str) -> Vec<String> {
        names.split_whitespace().map(Into::into).collect()
    }

    fn device(key_exchange: &str, host_keys: &str, ciphers: &str, macs: &str) -> Offer {
        Offer {
            key_exchange: list(key_exchange),
            host_keys: list(host_keys),
            ciphers: [list(ciphers), list(ciphers)],
            macs: [list(macs), list(macs)],
        }
    }

    fn all(offer: Offer) -> Vec<String> {
        let [ciphers, _] = offer.ciphers;
        let [macs, _] = offer.macs;
        [offer.key_exchange, offer.host_keys, ciphers, macs].concat()
    }

    fn is_old(name: &str) -> bool {
        name == "ssh-rsa"
            || ["sha1", "cbc", "md5", "ssh-dss", "group1-"]
                .iter()
                .any(|old| name.contains(old))
    }

    #[test]
    fn nothing_old_is_offered_unless_it_is_allowed() {
        let good = all(offer(&SshSettings::default()));
        for name in &good {
            assert!(!is_old(name), "{name}");
        }
        let everything = all(offer(&allowed()));
        let old: Vec<_> = everything.iter().filter(|name| is_old(name)).collect();
        assert_eq!(old.len(), 3 + 2 + 4 + 2);
        assert_eq!(everything.len(), good.len() + old.len());
    }

    #[test]
    fn old_ones_come_last() {
        let offer = offer(&allowed());
        let [ciphers, _] = offer.ciphers;
        let [macs, _] = offer.macs;
        for names in [offer.key_exchange, offer.host_keys, ciphers, macs] {
            assert!(names.is_sorted_by_key(|name| is_old(name)), "{names:?}");
        }
    }

    #[test]
    fn saved_types_come_first() {
        let rsa = || [Algorithm::Rsa { hash: None }].into_iter();
        let key = offered(&SshSettings::default(), true, rsa()).key;
        assert!(key[..2].iter().all(|key| key.clone().is_rsa()));
        assert_eq!(key[2], Algorithm::Ed25519);
        assert_eq!(key.len(), HOST_KEYS.len());
        let key = offered(&allowed(), true, rsa()).key;
        assert_eq!(key[2], Algorithm::Rsa { hash: None });
        assert_eq!(key[3], Algorithm::Ed25519);
    }

    #[test]
    fn exact_lists_keep_their_order_and_need_old_ones_allowed() {
        let mut settings = SshSettings {
            algorithms: AlgorithmLists {
                ciphers: list("3des-cbc aes128-ctr aes256-ctr"),
                ..AlgorithmLists::default()
            },
            ..SshSettings::default()
        };
        assert_eq!(offer(&settings).ciphers[0], list("aes128-ctr aes256-ctr"));
        settings.old_algorithms = true;
        assert_eq!(offer(&settings).ciphers[0], settings.algorithms.ciphers);
        assert_eq!(offer(&settings).macs, offer(&allowed()).macs);
        assert_eq!(unknown_name(&settings.algorithms), None);
        settings.algorithms.macs = list("hmac-sha1 hmac-md5");
        assert_eq!(unknown_name(&settings.algorithms), Some("hmac-md5"));
    }

    #[test]
    fn names_everything_old_that_a_device_needs() {
        let theirs = device(
            "diffie-hellman-group1-sha1",
            "ssh-rsa",
            "3des-cbc des-cbc",
            "hmac-md5 hmac-sha1",
        );
        let Remedy::AllowOld(old) = remedy(&SshSettings::default(), true, &theirs) else {
            panic!("not offered");
        };
        let names: Vec<_> = old.iter().map(|old| &*old.name).collect();
        let expected = "diffie-hellman-group1-sha1 ssh-rsa 3des-cbc hmac-sha1";
        assert_eq!(names, list(expected));
        assert_eq!(remedy(&allowed(), true, &theirs), Remedy::NotNeeded);

        // Good ones that the device also has aren't mentioned.
        let theirs = device(
            "curve25519-sha256",
            "ssh-rsa",
            "aes128-ctr",
            "hmac-sha2-256",
        );
        let Remedy::AllowOld(old) = remedy(&SshSettings::default(), true, &theirs) else {
            panic!("not offered");
        };
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].name, "ssh-rsa");
    }

    #[test]
    fn a_device_we_lack_something_for_gets_no_offer() {
        let theirs = device(
            "diffie-hellman-group1-sha1",
            "ssh-rsa",
            "blowfish-cbc",
            "hmac-md5 hmac-sha1-96",
        );
        let Remedy::None(missing) = remedy(&SshSettings::default(), true, &theirs) else {
            panic!("offered");
        };
        // Allowing old ones would solve the rest, so only what is truly missing is named.
        assert_eq!(
            missing,
            [
                Missing {
                    kind: AlgorithmKind::Cipher,
                    theirs: list("blowfish-cbc")
                },
                Missing {
                    kind: AlgorithmKind::Mac,
                    theirs: list("hmac-md5 hmac-sha1-96")
                }
            ]
        );
    }

    #[test]
    fn our_own_lists_can_be_what_is_in_the_way() {
        let settings = SshSettings {
            algorithms: AlgorithmLists {
                ciphers: list("aes256-ctr"),
                ..AlgorithmLists::default()
            },
            ..SshSettings::default()
        };
        let theirs = device(
            "curve25519-sha256",
            "ssh-ed25519",
            "aes128-ctr",
            "hmac-sha1",
        );
        let remedy = remedy(&settings, true, &theirs);
        assert!(matches!(&remedy, Remedy::ChangeLists(missing) if missing.len() == 1));
    }

    #[test]
    fn some_ciphers_need_no_mac() {
        let theirs = device(
            "curve25519-sha256",
            "ssh-ed25519",
            "aes256-gcm@openssh.com",
            "hmac-md5",
        );
        let chosen = choose(&offer(&SshSettings::default()), &theirs).unwrap();
        assert_eq!(chosen.macs, [None, None]);
        assert_eq!(
            chosen.to_string(),
            "curve25519-sha256, ssh-ed25519, aes256-gcm@openssh.com"
        );
    }

    #[test]
    fn each_direction_is_chosen_by_itself() {
        let mut theirs = device(
            "curve25519-sha256",
            "ssh-ed25519",
            "aes128-ctr",
            "hmac-sha1",
        );
        theirs.ciphers[1] = list("3des-cbc");
        let chosen = choose(&offer(&allowed()), &theirs).unwrap();
        assert_eq!(
            chosen.to_string(),
            "curve25519-sha256, ssh-ed25519, aes128-ctr with hmac-sha1 to the device, 3des-cbc \
             with hmac-sha1 from the device"
        );
    }
}
