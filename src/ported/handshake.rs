//! Legacy compatibility adapter preserved for parity tests.
//! the source throws or raises: the caller gets an error there too. After changing a

use crypto_bigint::{BoxedUint, Odd, modular::BoxedMontyParams};
use num_bigint::{BigInt, Sign};
use serde_json::json;
use sha1::{Digest, Sha1};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const SECRET_BITS: usize = 2048;

fn integer(raw: &[u8]) -> BigInt {
    BigInt::from_signed_bytes_be(raw)
}

fn pow(base: BigInt, exp: BigInt, modulus: BigInt) -> Result<BigInt, String> {
    let m = BigInt::from(modulus.magnitude().clone());
    if m == BigInt::ZERO {
        return Err("ValueError: pow() 3rd argument cannot be 0".into());
    }
    if m == BigInt::from(1u8) {
        return Ok(BigInt::ZERO);
    }
    let reduced = ((base % &m) + &m) % &m;
    let reduced = if exp.sign() == Sign::Minus {
        reduced
            .modinv(&m)
            .ok_or("ValueError: base is not invertible for the given modulus")?
    } else {
        reduced
    };
    let mut result = if m.bits() == SECRET_BITS as u64
        && exp.bits() <= SECRET_BITS as u64
        && exp.sign() != Sign::Minus
    {
        let decode = |n: &BigInt| {
            BoxedUint::from_be_slice(&n.magnitude().to_bytes_be(), SECRET_BITS as u32)
                .map_err(|_| "ValueError: invalid 2048-bit parameter")
        };
        let odd = Option::<Odd<BoxedUint>>::from(Odd::new(decode(&m)?))
            .ok_or("ValueError: 2048-bit modulus must be odd")?;
        let mut exponent = Zeroizing::new([0; 256]);
        let encoded = Zeroizing::new(exp.magnitude().to_bytes_be());
        exponent[256 - encoded.len()..].copy_from_slice(&encoded);
        let result =
            crate::dh::modexp_2048(decode(&reduced)?, &exponent, &BoxedMontyParams::new(odd));
        BigInt::from_bytes_be(Sign::Plus, &result[..])
    } else {
        reduced.modpow(&BigInt::from(exp.magnitude().clone()), &m)
    };
    if modulus.sign() == Sign::Minus && result != BigInt::ZERO {
        result -= m;
    }
    Ok(result)
}

fn refusal(reason: &str, chat_id: Option<i64>) -> serde_json::Value {
    let chat = chat_id.map_or_else(String::new, |id| format!("[chat {id}] "));
    json!({"error_type":"ParameterRejected","reason":reason,"message":format!("{chat}refused the key exchange: {reason}")})
}

/// Port of `generate_secret` (`rust/adapters/handshake_adapter.py:19`).
pub fn generate_secret() -> Result<serde_json::Value, String> {
    let secret = crate::dh::SecretExponent::generate()
        .map_err(|_| "RuntimeError: OS randomness unavailable")?;
    let bits = SECRET_BITS - secret.expose()[0].leading_zeros() as usize;
    Ok(json!({"bits": bits, "positive": true}))
}

/// Port of `public_value` (`rust/adapters/handshake_adapter.py:24`).
pub fn public_value(g: Vec<u8>, secret: Vec<u8>, p: Vec<u8>) -> Result<String, String> {
    Ok(pow(integer(&g), integer(&secret), integer(&p))?.to_string())
}

/// Port of `shared_key` (`rust/adapters/handshake_adapter.py:28`).
///
/// `chat_id` defaults to `None` in the source.
pub fn shared_key(
    peer_value: Vec<u8>,
    secret: Vec<u8>,
    p: Vec<u8>,
    chat_id: Option<i64>,
) -> Result<serde_json::Value, String> {
    let (peer, p) = (integer(&peer_value), integer(&p));
    if let Some(reason) = super::dh::peer_refusal(&peer, &p) {
        return Ok(refusal(reason, chat_id));
    }
    let result = pow(peer, integer(&secret), p)?;
    let (_, bytes) = result.to_bytes_be();
    let mut key = [0; SECRET_BITS / 8];
    let start = key
        .len()
        .checked_sub(bytes.len())
        .ok_or("OverflowError: int too big to convert")?;
    key[start..].copy_from_slice(&bytes);
    Ok(json!({"key":{"$bytes":key.as_slice()}}))
}

/// Port of `verify_fingerprint` (`rust/adapters/handshake_adapter.py:35`).
pub fn verify_fingerprint(
    chat_id: i64,
    key: Vec<u8>,
    claimed: i64,
) -> Result<serde_json::Value, String> {
    let key = Zeroizing::new(key);
    let actual = if let Ok(key) = <&[u8; 256]>::try_from(key.as_slice()) {
        crate::crypto::key_fingerprint(key).to_le_bytes()
    } else {
        // The frozen oracle also hashes keys that are not 256 bytes long.
        let mut value = [0; 8];
        value.copy_from_slice(&Sha1::digest(&key[..])[12..20]);
        value
    };
    if bool::from(actual.ct_eq(&claimed.to_le_bytes())) {
        return Ok(json!({"ok":null}));
    }
    Ok(refusal(
        "the key fingerprint the peer published does not match the key this side derived: the exchange did not produce a shared key and the chat must be discarded",
        Some(chat_id),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_public_arithmetic_and_refuses_invalid_peer() -> Result<(), String> {
        assert_eq!(public_value(vec![2], vec![9], vec![23])?, "6");
        let modulus = (BigInt::from(1u8) << 2047usize) + 1u8;
        assert_eq!(
            public_value(vec![2], vec![0], modulus.to_signed_bytes_be())?,
            "1"
        );
        assert_eq!(public_value(vec![2], vec![255], vec![23])?, "12");
        assert_eq!(
            shared_key(vec![1], vec![2], vec![23], None)?["error_type"],
            "ParameterRejected"
        );
        assert_eq!(generate_secret()?["bits"], 2048);
        assert_eq!(
            verify_fingerprint(19, Vec::new(), 0)?["error_type"],
            "ParameterRejected"
        );
        Ok(())
    }
}
