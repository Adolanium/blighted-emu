// SPDX-License-Identifier: AGPL-3.0-or-later
//! Authenticator codes: RFC 6238 TOTP on RFC 4226 HOTP with HMAC-SHA1, 30-second steps and 6
//! digits; a code of one step before or after the server's step passes too. Recovery codes:
//! [`RECOVERY_CODE_COUNT`] random codes, shown once; the server stores only their keyed hashes
//! and each works once.

use data_encoding::BASE32_NOPAD;
use openssl::error::ErrorStack;
use openssl::hash::MessageDigest;
use openssl::pkey::PKey;
use openssl::sign::Signer;

use crate::keys::RandomError;

/// Seconds of one time step (RFC 6238 default).
pub const TOTP_STEP_SECONDS: i64 = 30;
/// Digits of a code.
pub const TOTP_DIGITS: u32 = 6;
/// Steps of clock drift allowed before and after the server's step.
pub const TOTP_DRIFT_STEPS: i64 = 1;
/// Bytes of a secret: 160 bits, the HMAC-SHA1 output size that RFC 4226 recommends.
pub const TOTP_SECRET_BYTES: usize = 20;
/// Recovery codes made at each confirm.
pub const RECOVERY_CODE_COUNT: usize = 10;
/// Random bytes of a recovery code: 80 bits, 16 base32 characters.
const RECOVERY_CODE_BYTES: usize = 10;
/// Characters of a recovery code without its dashes.
const RECOVERY_CODE_CHARS: usize = 16;
/// Characters between the dashes of a shown recovery code.
const RECOVERY_GROUP_CHARS: usize = 4;
/// The dash between the groups of a recovery code.
const RECOVERY_GROUP_SEPARATOR: char = '-';
/// The low four bits of the last HMAC byte give the offset of the dynamic truncation
/// (RFC 4226 section 5.3).
const DYNAMIC_OFFSET_MASK: u8 = 0x0f;
/// The truncated value without its sign bit (RFC 4226 section 5.3).
const TRUNCATED_VALUE_MASK: u32 = 0x7fff_ffff;
/// Base of the code digits.
const DECIMAL_BASE: u32 = 10;
/// The base32 symbols of a recovery code (RFC 4648 alphabet).
const BASE32_SYMBOLS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
/// The scheme and type of an authenticator link (Key Uri Format).
const OTPAUTH_BASE: &str = "otpauth://totp/";

/// The RFC 4226 HOTP value of `counter` with `digits` digits.
///
/// # Errors
///
/// Returns the OpenSSL error when HMAC-SHA1 fails.
pub fn hotp(secret: &[u8], counter: u64, digits: u32) -> Result<u32, ErrorStack> {
    let key = PKey::hmac(secret)?;
    let mut signer = Signer::new(MessageDigest::sha1(), &key)?;
    signer.update(&counter.to_be_bytes())?;
    let mac = signer.sign_to_vec()?;
    let offset = usize::from(mac[mac.len() - 1] & DYNAMIC_OFFSET_MASK);
    let truncated = u32::from_be_bytes([
        mac[offset],
        mac[offset + 1],
        mac[offset + 2],
        mac[offset + 3],
    ]) & TRUNCATED_VALUE_MASK;
    Ok(truncated % DECIMAL_BASE.pow(digits))
}

/// The time step of Unix time `unix_seconds`.
pub fn totp_step(unix_seconds: i64) -> i64 {
    unix_seconds.div_euclid(TOTP_STEP_SECONDS)
}

/// True when `text` has the form of a code: [`TOTP_DIGITS`] ASCII digits.
pub fn is_totp_code(text: &str) -> bool {
    text.len() == TOTP_DIGITS as usize && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// The step whose code is `code` at Unix time `unix_seconds`: the server's step or one of the
/// [`TOTP_DRIFT_STEPS`] around it. `None` for a wrong code or a text that is no code.
///
/// # Errors
///
/// Returns the OpenSSL error when HMAC-SHA1 fails.
pub fn matching_step(
    secret: &[u8],
    code: &str,
    unix_seconds: i64,
) -> Result<Option<i64>, ErrorStack> {
    let code = code.trim();
    if !is_totp_code(code) {
        return Ok(None);
    }
    let now = totp_step(unix_seconds);
    let mut found = None;
    for step in (now - TOTP_DRIFT_STEPS)..=(now + TOTP_DRIFT_STEPS) {
        let Ok(counter) = u64::try_from(step) else {
            continue;
        };
        let expected = format!(
            "{:0width$}",
            hotp(secret, counter, TOTP_DIGITS)?,
            width = TOTP_DIGITS as usize
        );
        // Every step is checked, so the time does not show which step matched.
        if openssl::memcmp::eq(expected.as_bytes(), code.as_bytes()) && found.is_none() {
            found = Some(step);
        }
    }
    Ok(found)
}

/// A new random secret.
///
/// # Errors
///
/// Returns [`RandomError`] when the random source fails.
pub fn new_secret() -> Result<[u8; TOTP_SECRET_BYTES], RandomError> {
    let mut secret = [0_u8; TOTP_SECRET_BYTES];
    getrandom::fill(&mut secret).map_err(|_| RandomError)?;
    Ok(secret)
}

/// The secret as authenticator apps take it by hand: base32 without padding.
pub fn secret_text(secret: &[u8]) -> String {
    BASE32_NOPAD.encode(secret)
}

/// The authenticator link (Key Uri Format) of `secret` for `account` on `issuer`.
pub fn otpauth_uri(issuer: &str, account: &str, secret: &[u8]) -> String {
    let mut uri = reqwest::Url::parse(OTPAUTH_BASE).expect("the authenticator link base parses");
    uri.path_segments_mut()
        .expect("the authenticator link base has a path")
        .pop_if_empty()
        .push(&format!("{issuer}:{account}"));
    uri.query_pairs_mut()
        .append_pair("secret", &secret_text(secret))
        .append_pair("issuer", issuer)
        .append_pair("algorithm", "SHA1")
        .append_pair("digits", &TOTP_DIGITS.to_string())
        .append_pair("period", &TOTP_STEP_SECONDS.to_string());
    uri.into()
}

/// [`RECOVERY_CODE_COUNT`] new recovery codes, each as `XXXX-XXXX-XXXX-XXXX`.
///
/// # Errors
///
/// Returns [`RandomError`] when the random source fails.
pub fn new_recovery_codes() -> Result<Vec<String>, RandomError> {
    (0..RECOVERY_CODE_COUNT)
        .map(|_| {
            let mut bytes = [0_u8; RECOVERY_CODE_BYTES];
            getrandom::fill(&mut bytes).map_err(|_| RandomError)?;
            let text = BASE32_NOPAD.encode(&bytes);
            Ok(text
                .as_bytes()
                .chunks(RECOVERY_GROUP_CHARS)
                .map(|group| String::from_utf8_lossy(group).into_owned())
                .collect::<Vec<_>>()
                .join(&RECOVERY_GROUP_SEPARATOR.to_string()))
        })
        .collect()
}

/// The normal form of a typed recovery code: without dashes and spaces, in upper case. `None`
/// when it is no recovery code.
pub fn normal_recovery_code(text: &str) -> Option<String> {
    let code: String = text
        .chars()
        .filter(|c| *c != RECOVERY_GROUP_SEPARATOR && !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (code.len() == RECOVERY_CODE_CHARS && code.chars().all(|c| BASE32_SYMBOLS.contains(c)))
        .then_some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The SHA1 secret of RFC 4226 appendix D and RFC 6238 appendix B.
    const RFC_SECRET: &[u8] = b"12345678901234567890";
    /// RFC 4226 appendix D: the 6-digit HOTP values of counters 0 to 9.
    const RFC_4226_VALUES: [u32; 10] = [
        755_224, 287_082, 359_152, 969_429, 338_314, 254_676, 287_922, 162_583, 399_871, 520_489,
    ];
    /// RFC 6238 appendix B, SHA1 rows: Unix time and the 8-digit TOTP value.
    const RFC_6238_SHA1: [(i64, u32); 6] = [
        (59, 94_287_082),
        (1_111_111_109, 7_081_804),
        (1_111_111_111, 14_050_471),
        (1_234_567_890, 89_005_924),
        (2_000_000_000, 69_279_037),
        (20_000_000_000, 65_353_130),
    ];
    /// Digits of the RFC 6238 test values.
    const RFC_6238_DIGITS: u32 = 8;

    fn code_at(unix_seconds: i64) -> String {
        let counter = u64::try_from(totp_step(unix_seconds)).expect("step");
        format!(
            "{:0width$}",
            hotp(RFC_SECRET, counter, TOTP_DIGITS).expect("hotp"),
            width = TOTP_DIGITS as usize
        )
    }

    #[test]
    fn hotp_gives_the_rfc_4226_values() {
        for (counter, value) in (0_u64..).zip(RFC_4226_VALUES) {
            assert_eq!(hotp(RFC_SECRET, counter, TOTP_DIGITS).expect("hotp"), value);
        }
    }

    #[test]
    fn totp_gives_the_rfc_6238_sha1_values() {
        for (time, value) in RFC_6238_SHA1 {
            let counter = u64::try_from(totp_step(time)).expect("step");
            assert_eq!(
                hotp(RFC_SECRET, counter, RFC_6238_DIGITS).expect("totp"),
                value,
                "time {time}"
            );
            assert_eq!(
                hotp(RFC_SECRET, counter, TOTP_DIGITS).expect("totp"),
                value % DECIMAL_BASE.pow(TOTP_DIGITS),
                "the 6-digit code is the last 6 digits"
            );
        }
    }

    #[test]
    fn a_code_passes_one_step_either_way_and_no_further() {
        let now = 1_111_111_111;
        let step = totp_step(now);
        let at = |time| matching_step(RFC_SECRET, &code_at(time), now).expect("check");
        assert_eq!(at(now), Some(step));
        assert_eq!(at(now - TOTP_STEP_SECONDS), Some(step - 1));
        assert_eq!(at(now + TOTP_STEP_SECONDS), Some(step + 1));
        assert_eq!(at(now - 2 * TOTP_STEP_SECONDS), None);
        assert_eq!(at(now + 2 * TOTP_STEP_SECONDS), None);
        assert_eq!(
            matching_step(RFC_SECRET, &format!(" {} ", code_at(now)), now).expect("spaces"),
            Some(step)
        );
        for text in ["12345", "1234567", "12a456", ""] {
            assert_eq!(matching_step(RFC_SECRET, text, now).expect("check"), None);
        }
    }

    #[test]
    fn a_link_holds_the_secret_and_the_rfc_settings() {
        let uri = otpauth_uri("Test Server", "Ada Lovelace", RFC_SECRET);
        assert_eq!(
            uri,
            "otpauth://totp/Test%20Server:Ada%20Lovelace?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ\
             &issuer=Test+Server&algorithm=SHA1&digits=6&period=30"
        );
        assert_eq!(secret_text(RFC_SECRET), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        let secret = new_secret().expect("secret");
        assert_ne!(secret, new_secret().expect("another"));
    }

    #[test]
    fn recovery_codes_are_random_and_typed_codes_are_made_normal() {
        let codes = new_recovery_codes().expect("codes");
        assert_eq!(codes.len(), RECOVERY_CODE_COUNT);
        let unique: std::collections::HashSet<&String> = codes.iter().collect();
        assert_eq!(unique.len(), RECOVERY_CODE_COUNT);
        for code in &codes {
            let dashes = RECOVERY_CODE_CHARS / RECOVERY_GROUP_CHARS - 1;
            assert_eq!(code.len(), RECOVERY_CODE_CHARS + dashes);
            let normal = normal_recovery_code(code).expect("normal");
            assert_eq!(normal, code.replace(RECOVERY_GROUP_SEPARATOR, ""));
            assert_eq!(
                normal_recovery_code(&format!(" {} ", code.to_lowercase())),
                Some(normal)
            );
        }
        assert_eq!(normal_recovery_code("123456"), None);
        assert_eq!(
            normal_recovery_code("ABCD-EFGH-IJKL-MNO1"),
            None,
            "1 is no symbol"
        );
    }
}
