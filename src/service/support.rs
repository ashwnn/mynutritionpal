//! Hashing, signing and parsing helpers.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::NaiveDate;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn mac(secret: &[u8], message: &str) -> Vec<u8> {
    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(message.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

pub(crate) fn sign_confirmation(
    secret: &[u8],
    operation: &str,
    target: &str,
    expires: i64,
) -> String {
    let sig = mac(secret, &format!("{operation}\n{target}\n{expires}"));
    format!("{expires}.{}", URL_SAFE_NO_PAD.encode(sig))
}

pub(crate) fn verify_confirmation(
    secret: &[u8],
    operation: &str,
    target: &str,
    token: &str,
) -> bool {
    let Some((expires, sig)) = token.split_once('.') else {
        return false;
    };
    let Ok(expires) = expires.parse::<i64>() else {
        return false;
    };
    if expires < chrono::Utc::now().timestamp() {
        return false;
    }
    let Ok(sig) = URL_SAFE_NO_PAD.decode(sig) else {
        return false;
    };
    let expected = mac(secret, &format!("{operation}\n{target}\n{expires}"));
    subtle::ConstantTimeEq::ct_eq(expected.as_slice(), sig.as_slice()).into()
}

/// Parses `YYYY-MM-DD`, `today` or `yesterday`.
pub(crate) fn parse_date(raw: &str, today: NaiveDate) -> Result<NaiveDate> {
    match raw.trim().to_lowercase().as_str() {
        "today" => Ok(today),
        "yesterday" => Ok(today.pred_opt().unwrap_or(today)),
        "tomorrow" => Ok(today.succ_opt().unwrap_or(today)),
        other => NaiveDate::parse_from_str(other, "%Y-%m-%d")
            .map_err(|_| Error::validation(format!("invalid date `{raw}`; use YYYY-MM-DD"))),
    }
}

pub(crate) fn optional_date(raw: Option<&str>, today: NaiveDate) -> Result<NaiveDate> {
    raw.map_or(Ok(today), |d| parse_date(d, today))
}

pub(crate) fn clean(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

pub(crate) fn require_text(field: &str, raw: &str, max: usize) -> Result<String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(Error::validation(format!("{field} is required")));
    }
    if value.chars().count() > max {
        return Err(Error::validation(format!(
            "{field} must be at most {max} characters"
        )));
    }
    Ok(value.to_owned())
}

pub(crate) fn positive(field: &str, v: f64) -> Result<f64> {
    if v.is_finite() && v > 0.0 {
        Ok(v)
    } else {
        Err(Error::validation(format!(
            "{field} must be a positive number"
        )))
    }
}

/// Rounds for display without affecting stored precision.
pub(crate) fn round(v: f64, places: i32) -> f64 {
    let f = 10f64.powi(places);
    (v * f).round() / f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_round_trip() {
        let token = sign_confirmation(b"k", "delete", "x", chrono::Utc::now().timestamp() + 60);
        assert!(verify_confirmation(b"k", "delete", "x", &token));
        assert!(!verify_confirmation(b"k", "delete", "y", &token));
        let expired = sign_confirmation(b"k", "delete", "x", 1);
        assert!(!verify_confirmation(b"k", "delete", "x", &expired));
    }
}
