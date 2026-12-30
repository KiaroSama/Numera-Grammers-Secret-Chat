//! Diffie–Hellman parameter validation and the lossless migration boundary.

use num_bigint::{BigInt, BigUint};
use serde_json::{Value, json};
pub const DH_BITS: usize = 2048;
const SMALL_PRIMES: [u8; 15] = [2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47];

fn integer(raw: &[u8]) -> BigInt {
    BigInt::from_signed_bytes_be(raw)
}

fn random_below(bound: &BigUint) -> Result<BigUint, String> {
    let mut raw = bound.to_bytes_be();
    let first = raw.first().ok_or("RuntimeError: empty random range")?;
    let mask = u8::MAX >> first.leading_zeros();
    loop {
        getrandom::fill(&mut raw).map_err(|_| "RuntimeError: OS randomness unavailable")?;
        raw[0] &= mask;
        let value = BigUint::from_bytes_be(&raw);
        if &value < bound {
            return Ok(value);
        }
    }
}

fn probable(n: &BigInt, rounds: i64) -> Result<bool, String> {
    if rounds <= 0 {
        return Err("ValueError: rounds must be positive".into());
    }
    if n < &BigInt::from(2u8) {
        return Ok(false);
    }
    // This value is positive after the range check, and is public protocol data.
    let n = n.magnitude();
    for small in SMALL_PRIMES {
        if n % small == BigUint::default() {
            return Ok(*n == BigUint::from(small));
        }
    }
    let one = BigUint::from(1u8);
    let last = n - 1u8;
    let count = last.trailing_zeros().unwrap_or_default();
    let exponent = &last >> count;
    let bound = n - 3u8;
    'witness: for _ in 0..rounds {
        let a = random_below(&bound)? + 2u8;
        let mut value = a.modpow(&exponent, n);
        if value == one || value == last {
            continue;
        }
        for _ in 1..count {
            value = (&value * &value) % n;
            if value == last {
                continue 'witness;
            }
        }
        return Ok(false);
    }
    Ok(true)
}

fn residue(g: &BigInt, p: &BigInt) -> bool {
    // Only the legacy oracle accepts a signed modulus; 840 is a multiple of every subgroup modulus.
    let Ok(g) = u32::try_from(g) else {
        return false;
    };
    if p.sign() == num_bigint::Sign::Minus {
        let rem = p.magnitude() % 840u32;
        let positive = if rem == BigUint::default() {
            rem
        } else {
            BigUint::from(840u32) - rem
        };
        crate::dh::generator_is_quadratic_residue(g, &positive)
    } else {
        crate::dh::generator_is_quadratic_residue(g, p.magnitude())
    }
}

fn validation(reason: Option<&str>, chat: Option<Vec<u8>>) -> Value {
    let Some(reason) = reason else {
        return json!({"ok": true, "value": null});
    };
    let message = format!("refused the key exchange: {reason}");
    let message = match chat {
        Some(id) => format!("[chat {}] {message}", integer(&id)),
        None => message,
    };
    json!({"ok": false, "error_type": "numera_grammers_secret_chat.errors.ParameterRejected", "reason": reason, "message": message})
}

pub fn is_probable_prime(n: Vec<u8>, rounds: Option<i64>) -> Result<bool, String> {
    probable(&integer(&n), rounds.unwrap_or(30))
}

pub fn is_safe_prime(p: Vec<u8>) -> Result<bool, String> {
    let p = integer(&p);
    if p <= BigInt::from(7u8) {
        // The generic adapter also accepts small safe primes outside the DH range.
        return Ok(matches!(u8::try_from(&p), Ok(5 | 7)));
    }
    crate::dh::is_safe_prime(p.magnitude())
        .map_err(|_| "RuntimeError: OS randomness unavailable".into())
}

pub fn generator_is_quadratic_residue(g: Vec<u8>, p: Vec<u8>) -> Result<bool, String> {
    Ok(residue(&integer(&g), &integer(&p)))
}

pub fn check_config(g: Vec<u8>, p: Vec<u8>, chat_id: Option<Vec<u8>>) -> Result<Value, String> {
    let (g, p) = (integer(&g), integer(&p));
    const INVALID_LENGTH: &str =
        "the prime is not 2048 bits: the protocol requires 2^2047 < p < 2^2048";
    let reason = if p <= BigInt::ZERO {
        Some(INVALID_LENGTH)
    } else {
        use crate::error::{DhFailure, Error};
        match crate::dh::DhConfig::from_parameters(&g, p.magnitude()) {
            Ok(_) => None,
            Err(Error::DhFailure(DhFailure::Length)) => Some(INVALID_LENGTH),
            Err(Error::DhFailure(DhFailure::GeneratorRange))
                if g <= BigInt::from(1u8) || g >= &p - 1u8 =>
            {
                Some("the generator is outside 1 < g < p-1")
            }
            Err(Error::DhFailure(DhFailure::GeneratorRange | DhFailure::Residue)) => Some(
                "the generator does not generate the subgroup of order (p-1)/2 for this prime, or is not one of the six the protocol defines",
            ),
            Err(Error::DhFailure(DhFailure::UnsafePrime)) => {
                Some("the prime is not a safe prime: p and (p-1)/2 must both be prime")
            }
            Err(Error::Randomness) => return Err("RuntimeError: OS randomness unavailable".into()),
            Err(_) => return Err("RuntimeError: prime cache unavailable".into()),
        }
    };
    Ok(validation(reason, chat_id))
}

pub fn check_peer_value(
    value: Vec<u8>,
    p: Vec<u8>,
    chat_id: Option<Vec<u8>>,
) -> Result<Value, String> {
    let (value, p) = (integer(&value), integer(&p));
    Ok(validation(peer_refusal(&value, &p), chat_id))
}

pub(crate) fn peer_refusal(value: &BigInt, prime: &BigInt) -> Option<&'static str> {
    let floor = BigInt::from(1u8) << (DH_BITS - 64);
    if value <= &BigInt::from(1u8) || *value >= prime - 1u8 {
        Some("the peer's public value is outside 1 < value < p-1")
    } else if *value < floor || *value > prime - &floor {
        Some(
            "the peer's public value is outside 2^1984 <= value <= p - 2^1984, the range small-subgroup and edge values fall into",
        )
    } else {
        None
    }
}

pub fn value_from_bytes(raw: Vec<u8>) -> Result<String, String> {
    Ok(crate::dh::value_from_bytes(&raw).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_prime_from_composite_and_checks_both_safe_prime_factors() {
        assert_eq!(is_probable_prime(vec![97], None), Ok(true));
        assert_eq!(is_probable_prime(vec![91], None), Ok(false));
        assert_eq!(is_safe_prime(vec![5]), Ok(true));
        assert_eq!(is_safe_prime(vec![7]), Ok(true));
        assert_eq!(is_safe_prime(vec![11]), Ok(true));
        assert_eq!(is_safe_prime(vec![13]), Ok(false));
    }

    #[test]
    fn rejects_parameters_without_echoing_them() {
        assert_eq!(generator_is_quadratic_residue(vec![2], vec![15]), Ok(true));
        let response = check_config(vec![2], vec![23], Some(vec![7]));
        assert!(
            matches!(&response, Ok(v) if v["error_type"] == "numera_grammers_secret_chat.errors.ParameterRejected" && v["message"].as_str().is_some_and(|s| s.starts_with("[chat 7]") && !s.contains("23")))
        );
        assert!(matches!(check_peer_value(vec![1], vec![23], None), Ok(v) if v["ok"] == false));
        assert_eq!(value_from_bytes(vec![0, 1, 0]), Ok(String::from("256")));
    }

    #[test]
    fn ported_dh_invalid_primes_do_not_evict_valid_prime_cache() -> Result<(), String> {
        let composite = (BigUint::from(1u8) << 2048usize) - 1u32;
        let valid = num_bigint::BigInt::parse_bytes(RFC_3526_GROUP_14.as_bytes(), 16)
            .ok_or("Invalid RFC 3526 group 14 test fixture")?;
        let validate = |g, p: &BigUint| {
            check_config(vec![g], BigInt::from(p.clone()).to_signed_bytes_be(), None)
        };
        assert_eq!(validate(2, valid.magnitude())?["ok"], true);
        for offset in 0..8u32 {
            let candidate = &composite - offset * 6;
            assert_eq!(validate(4, &candidate)?["ok"], false);
        }
        assert_eq!(validate(2, valid.magnitude())?["ok"], true);
        Ok(())
    }

    const RFC_3526_GROUP_14: &str = concat!(
        "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74",
        "020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F1437",
        "4FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED",
        "EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF05",
        "98DA48361C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB",
        "9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3B",
        "E39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF695581718",
        "3995497CEA956AE515D2261898FA051015728E5A8AACAA68FFFFFFFFFFFFFFFF",
    );

    #[test]
    fn accepts_rfc_3526_group_14() -> Result<(), String> {
        let p = num_bigint::BigInt::parse_bytes(RFC_3526_GROUP_14.as_bytes(), 16)
            .ok_or("Invalid RFC 3526 group 14 test fixture")?;
        assert_eq!(
            check_config(vec![2], p.to_signed_bytes_be(), None)?["ok"],
            true
        );
        let floor = num_bigint::BigInt::from(1u8) << 1984usize;
        let ceiling = &p - &floor;
        for value in [&floor, &ceiling] {
            assert_eq!(
                check_peer_value(value.to_signed_bytes_be(), p.to_signed_bytes_be(), None)?["ok"],
                true
            );
        }
        Ok(())
    }
}
