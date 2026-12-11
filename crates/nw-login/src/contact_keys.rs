// SPDX-License-Identifier: AGPL-3.0-or-later
//! The contact key of one machine: it seals the stored emails, addresses and authenticator
//! secrets (AES-256-GCM) and makes their look-up keys (HMAC-SHA256), so the global database
//! never holds them as plain text and a ban or a staff search still finds them.
//!
//! The key file holds 32 random bytes as hex. Each machine makes its own file once
//! ([`write_new_key_file`], `edge-http make-contact-key`); `edge-http` and the admin site of
//! that machine read the same file. Two keys come from it: the sealing key and the look-up key
//! are HMAC-SHA256 of the file key with two fixed labels. The key is never logged or printed.

use std::fmt;
use std::io::Write;
use std::net::{IpAddr, Ipv6Addr};
use std::path::{Path, PathBuf};

use hmac::{Hmac, KeyInit, Mac};
use nw_db::{BanKey, BanKind, Sealed};
use openssl::symm::{Cipher, decrypt_aead, encrypt_aead};
use sha2::Sha256;

use crate::discord::is_discord_id;

/// Bytes of the file key and of each key made from it.
pub const CONTACT_KEY_BYTES: usize = 32;
/// The first byte of a sealed value: the layout below.
const SEAL_VERSION: u8 = 1;
/// Bytes of the AES-GCM nonce, random for each value.
const NONCE_BYTES: usize = 12;
/// Bytes of the AES-GCM tag.
const TAG_BYTES: usize = 16;
/// Bytes of a sealed value apart from the sealed text: version, nonce and tag.
const SEAL_OVERHEAD: usize = 1 + NONCE_BYTES + TAG_BYTES;
/// The label of the sealing key.
const SEAL_LABEL: &[u8] = b"blighted contact seal v1";
/// The label of the look-up key.
const LOOKUP_LABEL: &[u8] = b"blighted contact lookup v1";
/// The file mode of a new key file: read and write for its owner only.
#[cfg(unix)]
const KEY_FILE_MODE: u32 = 0o600;
/// The mode bits of group and others; a key file with one of them is refused.
#[cfg(unix)]
const OTHERS_MODE_BITS: u32 = 0o077;
/// The permission bits of a file mode.
#[cfg(unix)]
const PERMISSION_BITS: u32 = 0o777;
/// IPv6 segments that name one network block (/64); one home or server usually has a whole
/// block.
const IPV6_NETWORK_SEGMENTS: usize = 4;
/// Prefix length written after an IPv6 block.
const IPV6_BLOCK_SUFFIX: &str = "/64";
/// Every email has it.
const EMAIL_AT: char = '@';

/// What a sealed value or a look-up key is of. The label is part of each seal and key, so a
/// value of one kind never opens or matches as another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactField {
    /// A Discord email.
    Email,
    /// A client address.
    Address,
    /// A Discord user id (a login ban's sealed value).
    DiscordUser,
    /// An authenticator secret.
    TotpSecret,
    /// An authenticator recovery code.
    RecoveryCode,
}

impl ContactField {
    /// The field of the sealed value of a login ban of `kind`.
    pub const fn of_ban(kind: BanKind) -> Self {
        match kind {
            BanKind::Address => Self::Address,
            BanKind::Email => Self::Email,
            BanKind::Discord => Self::DiscordUser,
        }
    }

    const fn label(self) -> &'static [u8] {
        match self {
            Self::Email => b"email",
            Self::Address => b"address",
            Self::DiscordUser => b"discord user",
            Self::TotpSecret => b"totp secret",
            Self::RecoveryCode => b"recovery code",
        }
    }
}

/// A key file cannot be made or read, or a value cannot be sealed or opened.
#[derive(Debug, thiserror::Error)]
pub enum ContactKeyError {
    /// The key file cannot be read.
    #[error("contact key file {path} cannot be read")]
    Read {
        /// The file.
        path: PathBuf,
        /// Why.
        #[source]
        source: std::io::Error,
    },
    /// Group or others may read the key file.
    #[error("contact key file {path} has mode {mode:o}; it must be 600 (chmod 600 {path})")]
    OpenToOthers {
        /// The file.
        path: PathBuf,
        /// Its mode bits.
        mode: u32,
    },
    /// The key file is not hex.
    #[error("the contact key file is not hex")]
    NotHex,
    /// The key file has the wrong length.
    #[error("the contact key file has {length} bytes; it must have {CONTACT_KEY_BYTES}")]
    WrongLength {
        /// Decoded length.
        length: usize,
    },
    /// Every byte of the key is the same (a placeholder such as all zeros).
    #[error("the contact key file holds a placeholder; make a new one")]
    Placeholder,
    /// A new key file would replace a file that is there.
    #[error("{0} is there already; a contact key file is never replaced")]
    Exists(PathBuf),
    /// The new key file cannot be written.
    #[error("contact key file {path} cannot be written")]
    Write {
        /// The file.
        path: PathBuf,
        /// Why.
        #[source]
        source: std::io::Error,
    },
    /// The random source failed.
    #[error("random source failed")]
    Random,
    /// AES-GCM failed.
    #[error("sealing failed")]
    Seal(#[source] openssl::error::ErrorStack),
    /// A sealed value is damaged, of another kind, or sealed with another key.
    #[error("a sealed value does not open with this contact key")]
    Open,
    /// A value typed for a login ban is no address, email or Discord user id.
    #[error("the value is no valid {}", .0.as_str())]
    BanValue(BanKind),
}

impl From<ContactKeyError> for nw_db::DbError {
    fn from(error: ContactKeyError) -> Self {
        Self::Seal(Box::new(error))
    }
}

/// The two keys of one machine's contact key file.
#[derive(Clone)]
pub struct ContactKeys {
    seal: [u8; CONTACT_KEY_BYTES],
    lookup: Hmac<Sha256>,
}

impl fmt::Debug for ContactKeys {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ContactKeys(..)")
    }
}

/// HMAC-SHA256 of `data` with `key`.
fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; CONTACT_KEY_BYTES] {
    // HMAC takes keys of every length, so this never fails.
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key)
        .expect("HMAC-SHA256 takes keys of every length");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

/// The address a ban and a rate limit count: the IPv4 address, or the /64 block of an IPv6
/// address, so a client cannot get around them by changing the low bits of its IPv6 address.
pub fn network_address(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let mut segments = v6.segments();
                segments
                    .iter_mut()
                    .skip(IPV6_NETWORK_SEGMENTS)
                    .for_each(|segment| *segment = 0);
                format!("{}{IPV6_BLOCK_SUFFIX}", Ipv6Addr::from(segments))
            }
        },
    }
}

/// The normal form of an email: without outer spaces, in lower case.
pub fn normal_email(email: &str) -> String {
    email.trim().to_lowercase()
}

/// The ban key of a Discord user: its id bytes, as `login_ban` stores them.
pub fn discord_ban_key(user_id: &str) -> BanKey {
    BanKey {
        kind: BanKind::Discord,
        key: user_id.trim().as_bytes().to_vec(),
    }
}

impl ContactKeys {
    /// The keys of a hex file key. Refuses a key of the wrong length and a placeholder.
    pub fn from_hex(text: &str) -> Result<Self, ContactKeyError> {
        let bytes = hex::decode(text.trim()).map_err(|_| ContactKeyError::NotHex)?;
        let key: [u8; CONTACT_KEY_BYTES] =
            bytes
                .as_slice()
                .try_into()
                .map_err(|_| ContactKeyError::WrongLength {
                    length: bytes.len(),
                })?;
        if key.windows(2).all(|pair| pair[0] == pair[1]) {
            return Err(ContactKeyError::Placeholder);
        }
        let lookup = <Hmac<Sha256> as KeyInit>::new_from_slice(&hmac_sha256(&key, LOOKUP_LABEL))
            .expect("HMAC-SHA256 takes keys of every length");
        Ok(Self {
            seal: hmac_sha256(&key, SEAL_LABEL),
            lookup,
        })
    }

    /// The keys of the key file at `path`. On Unix a file that group or others may read is
    /// refused.
    pub fn load(path: &Path) -> Result<Self, ContactKeyError> {
        let read_error = |source| ContactKeyError::Read {
            path: path.to_owned(),
            source,
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path)
                .map_err(read_error)?
                .permissions()
                .mode();
            if mode & OTHERS_MODE_BITS != 0 {
                return Err(ContactKeyError::OpenToOthers {
                    path: path.to_owned(),
                    mode: mode & PERMISSION_BITS,
                });
            }
        }
        Self::from_hex(&std::fs::read_to_string(path).map_err(read_error)?)
    }

    /// Seals `text` as a value of `field`: version, random nonce, AES-256-GCM text and tag.
    pub fn seal(&self, field: ContactField, text: &str) -> Result<Vec<u8>, ContactKeyError> {
        let mut nonce = [0_u8; NONCE_BYTES];
        getrandom::fill(&mut nonce).map_err(|_| ContactKeyError::Random)?;
        let mut tag = [0_u8; TAG_BYTES];
        let sealed = encrypt_aead(
            Cipher::aes_256_gcm(),
            &self.seal,
            Some(&nonce),
            field.label(),
            text.as_bytes(),
            &mut tag,
        )
        .map_err(ContactKeyError::Seal)?;
        let mut value = Vec::with_capacity(SEAL_OVERHEAD + sealed.len());
        value.push(SEAL_VERSION);
        value.extend_from_slice(&nonce);
        value.extend_from_slice(&sealed);
        value.extend_from_slice(&tag);
        Ok(value)
    }

    /// Opens a value of `field` that [`Self::seal`] made with this key.
    pub fn open(&self, field: ContactField, value: &[u8]) -> Result<String, ContactKeyError> {
        let Some((&SEAL_VERSION, rest)) = value.split_first() else {
            return Err(ContactKeyError::Open);
        };
        if rest.len() < NONCE_BYTES + TAG_BYTES {
            return Err(ContactKeyError::Open);
        }
        let (nonce, rest) = rest.split_at(NONCE_BYTES);
        let (sealed, tag) = rest.split_at(rest.len() - TAG_BYTES);
        let plain = decrypt_aead(
            Cipher::aes_256_gcm(),
            &self.seal,
            Some(nonce),
            field.label(),
            sealed,
            tag,
        )
        .map_err(|_| ContactKeyError::Open)?;
        String::from_utf8(plain).map_err(|_| ContactKeyError::Open)
    }

    /// The look-up key of the normal form `text` of a value of `field`.
    pub fn lookup(&self, field: ContactField, text: &str) -> Vec<u8> {
        let mut mac = self.lookup.clone();
        mac.update(field.label());
        mac.update(&[0]);
        mac.update(text.as_bytes());
        mac.finalize().into_bytes().to_vec()
    }

    /// The sealed email and its look-up key (of the normal form).
    pub fn email(&self, email: &str) -> Result<Sealed, ContactKeyError> {
        Ok(Sealed {
            sealed: self.seal(ContactField::Email, email.trim())?,
            key: self.lookup(ContactField::Email, &normal_email(email)),
        })
    }

    /// The sealed full address and the look-up key of its network ([`network_address`]).
    pub fn address(&self, ip: IpAddr) -> Result<Sealed, ContactKeyError> {
        Ok(Sealed {
            sealed: self.seal(ContactField::Address, &ip.to_string())?,
            key: self.lookup(ContactField::Address, &network_address(ip)),
        })
    }

    /// The ban key of the network of `ip`.
    pub fn address_ban_key(&self, ip: IpAddr) -> BanKey {
        BanKey {
            kind: BanKind::Address,
            key: self.lookup(ContactField::Address, &network_address(ip)),
        }
    }

    /// The ban key of an email.
    pub fn email_ban_key(&self, email: &str) -> BanKey {
        BanKey {
            kind: BanKind::Email,
            key: self.lookup(ContactField::Email, &normal_email(email)),
        }
    }

    /// The ban key and the sealed value of a login ban of `kind` on `text`: an address (its
    /// network is banned and sealed), an email (its normal form) or a Discord user id.
    ///
    /// # Errors
    ///
    /// Returns [`ContactKeyError::BanValue`] for a value that is not of `kind`, and
    /// [`ContactKeyError::Seal`] when sealing fails.
    pub fn login_ban(
        &self,
        kind: BanKind,
        text: &str,
    ) -> Result<(BanKey, Vec<u8>), ContactKeyError> {
        let text = text.trim();
        let field = ContactField::of_ban(kind);
        match kind {
            BanKind::Address => {
                let ip: IpAddr = text.parse().map_err(|_| ContactKeyError::BanValue(kind))?;
                Ok((
                    self.address_ban_key(ip),
                    self.seal(field, &network_address(ip))?,
                ))
            }
            BanKind::Email => {
                if !text.contains(EMAIL_AT) {
                    return Err(ContactKeyError::BanValue(kind));
                }
                Ok((
                    self.email_ban_key(text),
                    self.seal(field, &normal_email(text))?,
                ))
            }
            BanKind::Discord => {
                if !is_discord_id(text) {
                    return Err(ContactKeyError::BanValue(kind));
                }
                Ok((discord_ban_key(text), self.seal(field, text)?))
            }
        }
    }

    /// The rate-limit name of the network of `ip`: its look-up key as hex, so the counters in
    /// Valkey never hold an address.
    pub fn limit_address(&self, ip: IpAddr) -> String {
        hex::encode(self.lookup(ContactField::Address, &network_address(ip)))
    }
}

/// Writes a new key file with 32 random bytes as hex and mode 600. Never replaces a file.
pub fn write_new_key_file(path: &Path) -> Result<(), ContactKeyError> {
    let mut key = [0_u8; CONTACT_KEY_BYTES];
    getrandom::fill(&mut key).map_err(|_| ContactKeyError::Random)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(KEY_FILE_MODE);
    }
    let write_error = |source| ContactKeyError::Write {
        path: path.to_owned(),
        source,
    };
    let mut file = options.open(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            ContactKeyError::Exists(path.to_owned())
        } else {
            write_error(error)
        }
    })?;
    writeln!(file, "{}", hex::encode(key)).map_err(write_error)?;
    file.sync_all().map_err(write_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_contact_keys as test_keys;

    const OTHER_KEY_HEX: &str = "1f1e1d1c1b1a191817161514131211100f0e0d0c0b0a09080706050403020100";
    const EMAIL: &str = "Nelly@Example.org";

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("address")
    }

    #[test]
    fn a_sealed_value_opens_only_with_its_key_and_its_field() {
        let keys = test_keys();
        let sealed = keys.seal(ContactField::Email, EMAIL).expect("seal");
        assert!(
            !sealed
                .windows(EMAIL.len())
                .any(|part| part == EMAIL.as_bytes())
        );
        assert_eq!(sealed.len(), SEAL_OVERHEAD + EMAIL.len());
        assert_eq!(
            keys.open(ContactField::Email, &sealed).expect("open"),
            EMAIL
        );
        assert_ne!(
            keys.seal(ContactField::Email, EMAIL).expect("seal"),
            sealed,
            "each seal has its own nonce"
        );
        assert!(keys.open(ContactField::Address, &sealed).is_err());
        let other = ContactKeys::from_hex(OTHER_KEY_HEX).expect("other");
        assert!(other.open(ContactField::Email, &sealed).is_err());
        let mut damaged = sealed.clone();
        let last = damaged.len() - 1;
        damaged[last] ^= 1;
        assert!(keys.open(ContactField::Email, &damaged).is_err());
        assert!(keys.open(ContactField::Email, &[SEAL_VERSION]).is_err());
        assert!(keys.open(ContactField::Email, &[]).is_err());
    }

    #[test]
    fn look_up_keys_follow_the_normal_form_and_the_key() {
        let keys = test_keys();
        let email = keys.email(" Nelly@Example.ORG ").expect("email");
        assert_eq!(email.key, keys.email_ban_key("nelly@example.org").key);
        assert_eq!(
            keys.open(ContactField::Email, &email.sealed).expect("open"),
            "Nelly@Example.ORG"
        );
        let other = ContactKeys::from_hex(OTHER_KEY_HEX).expect("other");
        assert_ne!(email.key, other.email_ban_key("nelly@example.org").key);
        assert_ne!(
            keys.lookup(ContactField::Email, "x"),
            keys.lookup(ContactField::Address, "x"),
            "the field is part of the key"
        );
        let address = keys.address(ip("2001:db8:1:2:aaaa::1")).expect("address");
        assert_eq!(address.key, keys.address_ban_key(ip("2001:db8:1:2::9")).key);
        assert_eq!(
            keys.open(ContactField::Address, &address.sealed)
                .expect("open"),
            "2001:db8:1:2:aaaa::1",
            "staff see the full address"
        );
        assert_eq!(
            keys.limit_address(ip("192.0.2.7")),
            hex::encode(keys.address_ban_key(ip("::ffff:192.0.2.7")).key)
        );
        assert_eq!(discord_ban_key(" 123 ").key, b"123");
    }

    #[test]
    fn a_typed_login_ban_keys_and_seals_the_normal_value() {
        let keys = test_keys();
        let (key, sealed) = keys
            .login_ban(BanKind::Address, " 2001:db8:1:2:aaaa::1 ")
            .expect("address");
        assert_eq!(key, keys.address_ban_key(ip("2001:db8:1:2::7")));
        assert_eq!(
            keys.open(ContactField::of_ban(BanKind::Address), &sealed)
                .expect("open"),
            "2001:db8:1:2::/64",
            "the network is banned"
        );
        let (key, sealed) = keys.login_ban(BanKind::Email, EMAIL).expect("email");
        assert_eq!(key, keys.email_ban_key("nelly@example.org"));
        assert_eq!(
            keys.open(ContactField::Email, &sealed).expect("open"),
            "nelly@example.org"
        );
        let discord_id = "123456789012345678";
        let (key, sealed) = keys
            .login_ban(BanKind::Discord, discord_id)
            .expect("discord");
        assert_eq!(key, discord_ban_key(discord_id));
        assert_eq!(
            keys.open(ContactField::DiscordUser, &sealed).expect("open"),
            discord_id
        );
        for (kind, text) in [
            (BanKind::Address, "192.0.2"),
            (BanKind::Email, "nelly"),
            (BanKind::Discord, "nelly"),
        ] {
            assert!(
                matches!(keys.login_ban(kind, text), Err(ContactKeyError::BanValue(found)) if found == kind),
                "{text}"
            );
        }
    }

    #[test]
    fn ipv6_addresses_count_per_network_block() {
        assert_eq!(network_address(ip("192.0.2.7")), "192.0.2.7");
        assert_eq!(network_address(ip("::ffff:192.0.2.7")), "192.0.2.7");
        assert_eq!(
            network_address(ip("2001:db8:1:2:aaaa::1")),
            "2001:db8:1:2::/64"
        );
        assert_eq!(
            network_address(ip("2001:db8:1:2:aaaa::1")),
            network_address(ip("2001:db8:1:2:bbbb::2"))
        );
        assert_ne!(
            network_address(ip("2001:db8:1:2::1")),
            network_address(ip("2001:db8:1:3::1"))
        );
    }

    #[test]
    fn bad_file_keys_are_refused() {
        assert!(matches!(
            ContactKeys::from_hex("zz"),
            Err(ContactKeyError::NotHex)
        ));
        assert!(matches!(
            ContactKeys::from_hex("0011"),
            Err(ContactKeyError::WrongLength { length: 2 })
        ));
        assert!(matches!(
            ContactKeys::from_hex(&"00".repeat(CONTACT_KEY_BYTES)),
            Err(ContactKeyError::Placeholder)
        ));
        assert_eq!(format!("{:?}", test_keys()), "ContactKeys(..)");
    }

    #[test]
    fn a_new_key_file_is_private_loads_and_is_never_replaced() {
        let folder = tempfile::tempdir().expect("folder");
        let path = folder.path().join("contact.key");
        write_new_key_file(&path).expect("write");
        let first = std::fs::read_to_string(&path).expect("read");
        let keys = ContactKeys::load(&path).expect("load");
        let sealed = keys.seal(ContactField::Address, "192.0.2.7").expect("seal");
        assert!(matches!(
            write_new_key_file(&path),
            Err(ContactKeyError::Exists(_))
        ));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), first);
        assert_eq!(
            ContactKeys::load(&path)
                .expect("again")
                .open(ContactField::Address, &sealed)
                .expect("open"),
            "192.0.2.7"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
            assert_eq!(mode & PERMISSION_BITS, KEY_FILE_MODE);
            const READABLE_BY_OTHERS: u32 = 0o644;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(READABLE_BY_OTHERS))
                .expect("chmod");
            assert!(matches!(
                ContactKeys::load(&path),
                Err(ContactKeyError::OpenToOthers { .. })
            ));
        }
        assert!(matches!(
            ContactKeys::load(&folder.path().join("missing.key")),
            Err(ContactKeyError::Read { .. })
        ));
    }
}
