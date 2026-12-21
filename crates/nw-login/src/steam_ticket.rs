// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Steam id of a client's Steam auth ticket (`ISteamUser::GetAuthTicketForWebApi`, sent on
//! `/steam` and as `SteamAuthTicket` of the queue request).
//!
//! Only the app ownership ticket inside it is signed: by Valve's "system" key, RSA 1024 with
//! SHA-1 and PKCS#1 v1.5 padding (layout as the public parser `node-steam-appticket`,
//! `parseAppTicket.ts`). The id is taken from that signed part, never from the unsigned GC token
//! before it. A valid ticket proves that Valve gave that Steam id a ticket for New World that has
//! not run out; it does not prove that its sender is that player now (a copied ticket works until
//! it runs out).

use openssl::error::ErrorStack;
use openssl::hash::MessageDigest;
use openssl::pkey::{PKey, Public};
use openssl::sign::Verifier;

/// The Steam app id of New World.
pub const NEW_WORLD_APP_ID: u32 = 1_063_730;
/// The prefix the client may put before the hex text (client `FUN_145a882d0`).
const TICKET_TEXT_PREFIX: &str = "steam|";
/// The client's ticket buffer: 2,560 bytes (manager `+0x38c`, cleared as `0xa00` bytes).
const MAX_TICKET_BYTES: usize = 2_560;
/// Valve's public "system" key, which signs app ownership tickets (`system.pem` of
/// `node-steam-crypto`).
const VALVE_SYSTEM_KEY_PEM: &[u8] = b"-----BEGIN PUBLIC KEY-----
MIGdMA0GCSqGSIb3DQEBAQUAA4GLADCBhwKBgQDf7BrWLBBmLBc1OhSwfFkRf53T
2Ct64+AVzRkeRuh7h3SiGEYxqQMUeYKO6UWiSRKpI2hzic9pobFhRr3Bvr/WARvY
gdTckPv+T1JzZsuVcNfFjrocejN1oWI0Rrtgt4Bo+hOneoo3S57G9F1fOpn5nsQ6
6WOiu4gZKODnFMBCiQIBEQ==
-----END PUBLIC KEY-----
";
/// The length word of the GC token section that starts a full ticket.
const GC_TOKEN_SECTION_LEN: u32 = 20;
/// The GC token section after its length word: GC token, Steam id, time.
const GC_TOKEN_SECTION_BODY: usize = 20;
/// The length word of the session header that follows the GC token section.
const SESSION_HEADER_LEN: u32 = 24;
/// The RSA signature after the ownership ticket.
const SIGNATURE_LEN: usize = 128;
/// The ownership ticket up to its expiry: length, version, Steam id, app id, external and
/// internal address, flags, generated and expiry time.
const OWNERSHIP_HEAD_LEN: usize = 40;
/// Offset in the ownership ticket of the Steam id.
const OWNERSHIP_STEAM_ID_AT: usize = 8;
/// Offset in the ownership ticket of the app id.
const OWNERSHIP_APP_ID_AT: usize = 16;
/// Offset in the ownership ticket of the expiry time, Unix seconds.
const OWNERSHIP_EXPIRES_AT: usize = 36;

/// Why a ticket gives no Steam id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TicketRefusal {
    /// The ticket is empty (a client copy made with the old empty-ticket patch sends none).
    #[error("no ticket")]
    Empty,
    /// The text is no hex, or longer than a client ticket.
    #[error("the ticket text is not hex of a client ticket")]
    NotHex,
    /// The bytes do not have the ticket layout.
    #[error("the ticket does not have the ticket layout")]
    Malformed,
    /// The ownership ticket has no signature.
    #[error("the ownership ticket is not signed")]
    Unsigned,
    /// The signature is not Valve's.
    #[error("the ownership ticket signature is not Valve's")]
    BadSignature,
    /// The ticket is for another app.
    #[error("the ticket is for app {app_id}")]
    OtherApp {
        /// The app id of the ticket.
        app_id: u32,
    },
    /// The ticket ran out.
    #[error("the ticket ran out at {expires_unix}")]
    Expired {
        /// Its expiry, Unix seconds.
        expires_unix: i64,
    },
}

/// The key that checks ownership ticket signatures.
#[derive(Clone)]
pub struct TicketKey(PKey<Public>);

impl std::fmt::Debug for TicketKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("TicketKey")
    }
}

impl TicketKey {
    /// Valve's "system" key.
    pub fn valve() -> Self {
        Self::from_pem(VALVE_SYSTEM_KEY_PEM).expect("the built-in Valve key parses")
    }

    /// A public key in PEM form.
    ///
    /// # Errors
    ///
    /// Returns the OpenSSL error of a PEM text that holds no public key.
    pub fn from_pem(pem: &[u8]) -> Result<Self, ErrorStack> {
        PKey::public_key_from_pem(pem).map(Self)
    }

    /// The Steam id of the ticket `text` (hex, with or without `steam|`) at Unix second
    /// `now_unix`: from the signed ownership ticket of app [`NEW_WORLD_APP_ID`] that has not run
    /// out.
    ///
    /// # Errors
    ///
    /// Returns the [`TicketRefusal`] of a ticket that gives no Steam id.
    pub fn steam_id(&self, text: &str, now_unix: i64) -> Result<u64, TicketRefusal> {
        let hex_text = text.strip_prefix(TICKET_TEXT_PREFIX).unwrap_or(text);
        if hex_text.is_empty() {
            return Err(TicketRefusal::Empty);
        }
        if hex_text.len() > MAX_TICKET_BYTES * 2 {
            return Err(TicketRefusal::NotHex);
        }
        let bytes = hex::decode(hex_text).map_err(|_| TicketRefusal::NotHex)?;
        let (owned, signature) = ownership_ticket(&bytes)?;
        let mut verifier = Verifier::new(MessageDigest::sha1(), &self.0)
            .map_err(|_| TicketRefusal::BadSignature)?;
        let valid = verifier
            .update(owned)
            .and_then(|()| verifier.verify(signature))
            .unwrap_or(false);
        if !valid {
            return Err(TicketRefusal::BadSignature);
        }
        let app_id = u32_at(owned, OWNERSHIP_APP_ID_AT)?;
        if app_id != NEW_WORLD_APP_ID {
            return Err(TicketRefusal::OtherApp { app_id });
        }
        let expires_unix = i64::from(u32_at(owned, OWNERSHIP_EXPIRES_AT)?);
        if expires_unix <= now_unix {
            return Err(TicketRefusal::Expired { expires_unix });
        }
        let steam_id = owned
            .get(OWNERSHIP_STEAM_ID_AT..OWNERSHIP_STEAM_ID_AT + 8)
            .ok_or(TicketRefusal::Malformed)?;
        Ok(u64::from_le_bytes(
            steam_id.try_into().map_err(|_| TicketRefusal::Malformed)?,
        ))
    }
}

/// The little-endian `u32` at `at` of `bytes`.
fn u32_at(bytes: &[u8], at: usize) -> Result<u32, TicketRefusal> {
    bytes
        .get(at..at + 4)
        .and_then(|word| word.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or(TicketRefusal::Malformed)
}

/// The ownership ticket of a ticket (its signed bytes, from its length word) and its signature.
/// A full ticket starts with the GC token section and the session header; their lengths must
/// match and the rest must be the ownership section.
fn ownership_ticket(bytes: &[u8]) -> Result<(&[u8], &[u8]), TicketRefusal> {
    let mut start = 0;
    if u32_at(bytes, 0)? == GC_TOKEN_SECTION_LEN {
        let session_at = 4 + GC_TOKEN_SECTION_BODY;
        if u32_at(bytes, session_at)? != SESSION_HEADER_LEN {
            return Err(TicketRefusal::Malformed);
        }
        let section_at = session_at + 4 + SESSION_HEADER_LEN as usize;
        let section_len = u32_at(bytes, section_at)? as usize;
        start = section_at + 4;
        if start + section_len != bytes.len() {
            return Err(TicketRefusal::Malformed);
        }
    }
    let owned_len = u32_at(bytes, start)? as usize;
    if owned_len < OWNERSHIP_HEAD_LEN {
        return Err(TicketRefusal::Malformed);
    }
    let owned_end = start
        .checked_add(owned_len)
        .ok_or(TicketRefusal::Malformed)?;
    match bytes.len().checked_sub(owned_end) {
        Some(SIGNATURE_LEN) => Ok((&bytes[start..owned_end], &bytes[owned_end..])),
        Some(0) => Err(TicketRefusal::Unsigned),
        _ => Err(TicketRefusal::Malformed),
    }
}

#[cfg(any(test, feature = "test-util"))]
pub mod test_tickets {
    //! Made-up tickets signed with a key made at run time (never Valve's).

    use openssl::hash::MessageDigest;
    use openssl::pkey::{PKey, Private};
    use openssl::rsa::Rsa;
    use openssl::sign::Signer;

    use super::{
        GC_TOKEN_SECTION_LEN, NEW_WORLD_APP_ID, SESSION_HEADER_LEN, TICKET_TEXT_PREFIX, TicketKey,
    };

    /// The key size of Valve's ticket key.
    const KEY_BITS: u32 = 1024;
    /// A made-up Steam id (universe 0, which no real account has).
    pub const MADE_UP_STEAM_ID: u64 = 0x0010_0001_0000_0001;
    /// Another made-up Steam id.
    pub const OTHER_MADE_UP_STEAM_ID: u64 = 0x0010_0001_0000_0002;
    /// A made-up expiry, Unix seconds.
    pub const EXPIRES_UNIX: u32 = 2_000_000_000;
    /// A time before [`EXPIRES_UNIX`].
    pub const BEFORE_EXPIRY_UNIX: i64 = 1_900_000_000;

    /// A signing key and the [`TicketKey`] that checks it.
    pub struct TestSigner {
        /// The private key.
        pub private: PKey<Private>,
        /// The checking key.
        pub key: TicketKey,
    }

    impl TestSigner {
        /// A new 1024-bit RSA key.
        pub fn new() -> Self {
            let private = PKey::from_rsa(Rsa::generate(KEY_BITS).expect("rsa")).expect("key");
            let pem = private.public_key_to_pem().expect("pem");
            Self {
                private,
                key: TicketKey::from_pem(&pem).expect("public key"),
            }
        }

        /// The hex text of a full ticket (GC token, session header, signed ownership ticket) of
        /// `steam_id` for `app_id` that runs out at `expires_unix`. `gc_steam_id` is the
        /// unsigned Steam id of the GC token.
        pub fn ticket(
            &self,
            steam_id: u64,
            gc_steam_id: u64,
            app_id: u32,
            expires_unix: u32,
        ) -> String {
            let mut owned = Vec::new();
            let fields: [&[u8]; 9] = [
                &1_u32.to_le_bytes(),
                &steam_id.to_le_bytes(),
                &app_id.to_le_bytes(),
                &0_u32.to_le_bytes(),
                &0_u32.to_le_bytes(),
                &0_u32.to_le_bytes(),
                &(expires_unix - 1).to_le_bytes(),
                &expires_unix.to_le_bytes(),
                // no licenses, no DLC, reserved
                &[0; 6],
            ];
            for field in fields {
                owned.extend_from_slice(field);
            }
            let owned_len = u32::try_from(owned.len() + 4).expect("short");
            let mut signed = owned_len.to_le_bytes().to_vec();
            signed.extend(owned);
            let mut signer = Signer::new(MessageDigest::sha1(), &self.private).expect("signer");
            signer.update(&signed).expect("update");
            let signature = signer.sign_to_vec().expect("sign");
            let mut ticket = GC_TOKEN_SECTION_LEN.to_le_bytes().to_vec();
            ticket.extend(7_u64.to_le_bytes());
            ticket.extend(gc_steam_id.to_le_bytes());
            ticket.extend((expires_unix - 1).to_le_bytes());
            ticket.extend(SESSION_HEADER_LEN.to_le_bytes());
            ticket.extend([0; SESSION_HEADER_LEN as usize]);
            let section = u32::try_from(signed.len() + signature.len()).expect("short");
            ticket.extend(section.to_le_bytes());
            ticket.extend(signed);
            ticket.extend(signature);
            hex::encode(ticket)
        }

        /// A good New World ticket of `steam_id`, with the client's `steam|` prefix.
        pub fn good_ticket(&self, steam_id: u64) -> String {
            format!(
                "{TICKET_TEXT_PREFIX}{}",
                self.ticket(steam_id, steam_id, NEW_WORLD_APP_ID, EXPIRES_UNIX)
            )
        }
    }

    impl Default for TestSigner {
        fn default() -> Self {
            Self::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_tickets::{
        BEFORE_EXPIRY_UNIX, EXPIRES_UNIX, MADE_UP_STEAM_ID, OTHER_MADE_UP_STEAM_ID, TestSigner,
    };
    use super::*;

    /// Another Steam app.
    const OTHER_APP_ID: u32 = 480;

    #[test]
    fn a_signed_ticket_gives_the_signed_steam_id_with_or_without_the_prefix() {
        let signer = TestSigner::new();
        let ticket = signer.ticket(
            MADE_UP_STEAM_ID,
            MADE_UP_STEAM_ID,
            NEW_WORLD_APP_ID,
            EXPIRES_UNIX,
        );
        assert_eq!(
            signer.key.steam_id(&ticket, BEFORE_EXPIRY_UNIX),
            Ok(MADE_UP_STEAM_ID)
        );
        assert_eq!(
            signer
                .key
                .steam_id(&signer.good_ticket(MADE_UP_STEAM_ID), BEFORE_EXPIRY_UNIX),
            Ok(MADE_UP_STEAM_ID)
        );
    }

    #[test]
    fn the_id_comes_from_the_signed_part_not_from_the_gc_token() {
        let signer = TestSigner::new();
        let ticket = signer.ticket(
            MADE_UP_STEAM_ID,
            OTHER_MADE_UP_STEAM_ID,
            NEW_WORLD_APP_ID,
            EXPIRES_UNIX,
        );
        assert_eq!(
            signer.key.steam_id(&ticket, BEFORE_EXPIRY_UNIX),
            Ok(MADE_UP_STEAM_ID)
        );
    }

    #[test]
    fn a_ticket_of_another_key_a_changed_id_another_app_or_a_past_expiry_gives_no_id() {
        let signer = TestSigner::new();
        let other = TestSigner::new();
        let good = signer.good_ticket(MADE_UP_STEAM_ID);
        assert_eq!(
            other.key.steam_id(&good, BEFORE_EXPIRY_UNIX),
            Err(TicketRefusal::BadSignature)
        );
        assert_eq!(
            TicketKey::valve().steam_id(&good, BEFORE_EXPIRY_UNIX),
            Err(TicketRefusal::BadSignature),
            "a made-up ticket never passes Valve's key"
        );
        // The signed Steam id starts at byte 64 of the full ticket: hex 128.
        let mut changed = good.clone();
        let at = TICKET_TEXT_PREFIX.len() + 128;
        changed.replace_range(at..at + 2, "02");
        assert_eq!(
            signer.key.steam_id(&changed, BEFORE_EXPIRY_UNIX),
            Err(TicketRefusal::BadSignature)
        );
        let other_app = signer.ticket(
            MADE_UP_STEAM_ID,
            MADE_UP_STEAM_ID,
            OTHER_APP_ID,
            EXPIRES_UNIX,
        );
        assert_eq!(
            signer.key.steam_id(&other_app, BEFORE_EXPIRY_UNIX),
            Err(TicketRefusal::OtherApp {
                app_id: OTHER_APP_ID
            })
        );
        assert_eq!(
            signer.key.steam_id(&good, i64::from(EXPIRES_UNIX)),
            Err(TicketRefusal::Expired {
                expires_unix: i64::from(EXPIRES_UNIX)
            })
        );
    }

    #[test]
    fn an_empty_unsigned_cut_or_non_hex_ticket_gives_no_id() {
        let signer = TestSigner::new();
        assert_eq!(
            signer.key.steam_id("", BEFORE_EXPIRY_UNIX),
            Err(TicketRefusal::Empty)
        );
        assert_eq!(
            signer.key.steam_id(TICKET_TEXT_PREFIX, BEFORE_EXPIRY_UNIX),
            Err(TicketRefusal::Empty),
            "an old patched copy sends `steam|` and no bytes"
        );
        assert_eq!(
            signer.key.steam_id("zz", BEFORE_EXPIRY_UNIX),
            Err(TicketRefusal::NotHex)
        );
        let good = signer.ticket(
            MADE_UP_STEAM_ID,
            MADE_UP_STEAM_ID,
            NEW_WORLD_APP_ID,
            EXPIRES_UNIX,
        );
        let cut = &good[..good.len() - 2];
        assert_eq!(
            signer.key.steam_id(cut, BEFORE_EXPIRY_UNIX),
            Err(TicketRefusal::Malformed)
        );
        // The ownership ticket alone, without its signature.
        let owned_at = (4 + 20 + 4 + 24 + 4) * 2;
        let unsigned = &good[owned_at..good.len() - SIGNATURE_LEN * 2];
        assert_eq!(
            signer.key.steam_id(unsigned, BEFORE_EXPIRY_UNIX),
            Err(TicketRefusal::Unsigned)
        );
        let long = "00".repeat(MAX_TICKET_BYTES + 1);
        assert_eq!(
            signer.key.steam_id(&long, BEFORE_EXPIRY_UNIX),
            Err(TicketRefusal::NotHex)
        );
    }
}
