//! What we offer a device. Our own lists, because russh's defaults include SHA-1 host keys and
//! leave out good algorithms that some devices need.

use std::borrow::Cow;

use russh::keys::{Algorithm, EcdsaCurve, HashAlg};
use russh::{AlgorithmKind, Preferred, cipher, compression, kex, mac};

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
    // Not algorithms, but announced in the same list.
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

const MACS: &[mac::Name] = &[
    mac::HMAC_SHA256_ETM,
    mac::HMAC_SHA512_ETM,
    mac::HMAC_SHA256,
    mac::HMAC_SHA512,
];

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

/// `saved` are the types of key we already have for the device. They are asked for first.
pub(super) fn offered(saved: impl Iterator<Item = Algorithm>) -> Preferred {
    let saved: Vec<_> = saved.collect();
    let is_saved = |offered: &Algorithm| {
        saved.iter().any(|saved| match (saved, offered) {
            // One RSA key can sign in several ways.
            (Algorithm::Rsa { .. }, Algorithm::Rsa { .. }) => true,
            _ => saved == offered,
        })
    };
    let mut host_keys = HOST_KEYS.to_vec();
    host_keys.sort_by_key(|algorithm| !is_saved(algorithm));
    Preferred {
        kex: Cow::Borrowed(KEY_EXCHANGE),
        key: host_keys.into(),
        host_key_certificates: Cow::Borrowed(&[]),
        cipher: Cow::Borrowed(CIPHERS),
        mac: Cow::Borrowed(MACS),
        compression: Cow::Borrowed(&[compression::NONE]),
    }
}

pub(super) fn name(kind: &AlgorithmKind) -> &'static str {
    match kind {
        AlgorithmKind::Kex => "key exchange methods",
        AlgorithmKind::Key => "host key types",
        AlgorithmKind::Cipher => "ciphers",
        AlgorithmKind::Compression => "compression methods",
        AlgorithmKind::Mac => "MACs",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_old_is_offered() {
        let offered = offered(std::iter::empty());
        let names = (offered.kex.iter().map(|name| name.as_ref().to_owned()))
            .chain(offered.cipher.iter().map(|name| name.as_ref().to_owned()))
            .chain(offered.mac.iter().map(|name| name.as_ref().to_owned()))
            .chain(offered.key.iter().map(|name| name.to_string()));
        for name in names {
            let old = ["sha1", "cbc", "md5", "ssh-dss", "group1-"];
            assert!(!old.iter().any(|old| name.contains(old)), "{name}");
            assert_ne!(name, "ssh-rsa");
        }
    }

    #[test]
    fn saved_types_come_first() {
        let rsa = Algorithm::Rsa { hash: None };
        let key = offered([rsa].into_iter()).key;
        assert!(key[..2].iter().all(|key| key.clone().is_rsa()));
        assert_eq!(key[2], Algorithm::Ed25519);
        assert_eq!(key.len(), HOST_KEYS.len());
    }
}
