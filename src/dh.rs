//! Validated 2048-bit Diffie-Hellman exchange; parameters use grammers' safe-prime check.
use crate::{
    crypto::{SharedKey, random_bytes},
    error::{DhFailure, Error, Result},
};
use crypto_bigint::{
    BoxedUint, Odd, U2048,
    modular::{BoxedMontyForm, BoxedMontyParams},
};
use num_bigint::{BigInt, BigUint};
use num_traits::{One, ToPrimitive};
use zeroize::Zeroizing;

#[derive(Clone)]
pub struct DhConfig {
    g: u32,
    prime: BigUint,
    monty: BoxedMontyParams,
}
type GoodParameters = std::sync::Mutex<Vec<(u32, Vec<u8>, BoxedMontyParams)>>;
impl DhConfig {
    pub fn new(g: u32, bytes: &[u8]) -> Result<Self> {
        if bytes.len() != 256 {
            return Err(Error::DhFailure(DhFailure::Length));
        }
        Self::from_parameters(&BigInt::from(g), &value_from_bytes(bytes))
    }
    /// Validate externally supplied integer parameters before converting them to
    /// Telegram's narrow generator representation or doing primality work.
    pub fn from_parameters(generator: &BigInt, prime: &BigUint) -> Result<Self> {
        if prime.bits() != 2048 || *prime <= BigUint::one() << 2047 {
            return Err(Error::DhFailure(DhFailure::Length));
        }
        let g = generator
            .to_u32()
            .filter(|g| (2..=7).contains(g))
            .ok_or(Error::DhFailure(DhFailure::GeneratorRange))?;
        if !generator_is_quadratic_residue(g, prime) {
            return Err(Error::DhFailure(DhFailure::Residue));
        }
        static GOOD: std::sync::OnceLock<GoodParameters> = std::sync::OnceLock::new();
        let cache = GOOD.get_or_init(|| std::sync::Mutex::new(Vec::new()));
        let bytes = prime.to_bytes_be();
        let modulus = BoxedUint::from_be_slice(&bytes, 2048)
            .map_err(|_| Error::DhFailure(DhFailure::Length))?;
        let modulus =
            Option::from(Odd::new(modulus)).ok_or(Error::DhFailure(DhFailure::UnsafePrime))?;
        let cached = cache
            .lock()
            .map_err(|_| Error::DhParameters)?
            .iter()
            .find(|(known_g, known, _)| *known_g == g && *known == bytes)
            .map(|(_, _, monty)| monty.clone());
        let monty = if let Some(monty) = cached {
            monty
        } else {
            if !grammers_crypto::check_dh_prime(prime, g as i32).map_err(|_| Error::Randomness)? {
                return Err(Error::DhFailure(DhFailure::UnsafePrime));
            }
            let monty = BoxedMontyParams::new(modulus);
            let mut good = cache.lock().map_err(|_| Error::DhParameters)?;
            if !good
                .iter()
                .any(|(known_g, known, _)| *known_g == g && *known == bytes)
            {
                if good.len() >= 8 {
                    good.remove(0);
                }
                good.push((g, bytes, monty.clone()));
            }
            monty
        };
        Ok(Self {
            g,
            prime: prime.clone(),
            monty,
        })
    }
    pub fn prime_bytes(&self) -> Vec<u8> {
        self.prime.to_bytes_be()
    }
    pub fn generator(&self) -> u32 {
        self.g
    }
    pub fn check_peer(&self, bytes: &[u8]) -> Result<BigUint> {
        if bytes.len() > 256 {
            return Err(Error::PeerValue);
        }
        self.check_peer_integer(&BigInt::from_bytes_be(num_bigint::Sign::Plus, bytes))
    }
    /// Accept signed integers from application decoders, rejecting negative values.
    pub fn check_peer_integer(&self, value: &BigInt) -> Result<BigUint> {
        let value = value.to_biguint().ok_or(Error::PeerValue)?;
        let floor = BigUint::one() << 1984;
        if value < floor || value > &self.prime - &floor {
            return Err(Error::PeerValue);
        }
        Ok(value)
    }
    pub fn public_value(&self, secret: &SecretExponent) -> Vec<u8> {
        let base = BoxedUint::from(&U2048::from(self.g));
        let output = modexp_2048(base, secret.expose(), &self.monty);
        let start = output.iter().position(|&byte| byte != 0).unwrap_or(255);
        output[start..].to_vec()
    }
    pub fn shared_key(&self, peer: &[u8], secret: &SecretExponent) -> Result<SharedKey> {
        let peer = self.check_peer(peer)?;
        let base =
            BoxedUint::from_be_slice(&peer.to_bytes_be(), 2048).map_err(|_| Error::PeerValue)?;
        let output = modexp_2048(base, secret.expose(), &self.monty);
        SharedKey::from_slice(&output[..])
    }
}

pub(crate) fn modexp_2048(
    base: BoxedUint,
    exponent: &[u8; 256],
    params: &BoxedMontyParams,
) -> Zeroizing<[u8; 256]> {
    let exponent = Zeroizing::new(BoxedUint::from_be_slice_truncated(exponent, 2048));
    let base = BoxedMontyForm::new(base, params);
    // Use all 2048 exponent bits, regardless of the exponent's value.
    let powered = Zeroizing::new(base.pow(&exponent));
    let result = Zeroizing::new(powered.retrieve());
    let bytes = Zeroizing::new(result.to_be_bytes());
    let mut output = Zeroizing::new([0u8; 256]);
    output.copy_from_slice(&bytes);
    output
}

/// A private exponent stored in a fixed-width buffer that is zeroized on drop.
pub struct SecretExponent(Zeroizing<[u8; 256]>);
impl SecretExponent {
    pub fn generate() -> Result<Self> {
        let mut bytes = random_bytes::<256>()?;
        bytes[0] |= 0x80;
        Ok(Self(Zeroizing::new(bytes)))
    }
    pub fn from_bytes(bytes: [u8; 256]) -> Self {
        Self(Zeroizing::new(bytes))
    }
    pub fn expose(&self) -> &[u8; 256] {
        &self.0
    }
}
pub fn verify_fingerprint(key: &SharedKey, claimed: i64) -> Result<()> {
    use subtle::ConstantTimeEq;
    if bool::from(
        key.fingerprint()
            .to_le_bytes()
            .ct_eq(&claimed.to_le_bytes()),
    ) {
        Ok(())
    } else {
        Err(Error::Fingerprint)
    }
}
impl Clone for SecretExponent {
    fn clone(&self) -> Self {
        Self(Zeroizing::new(*self.0))
    }
}
impl serde::Serialize for SecretExponent {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        let value = Zeroizing::new(hex::encode(*self.0));
        serializer.serialize_str(&value)
    }
}
impl<'de> serde::Deserialize<'de> for SecretExponent {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let value = Zeroizing::new(<String as serde::Deserialize>::deserialize(deserializer)?);
        let mut bytes = Zeroizing::new([0u8; 256]);
        hex::decode_to_slice(&*value, &mut bytes[..])
            .map_err(|_| serde::de::Error::custom("Invalid private exponent"))?;
        Ok(Self(bytes))
    }
}

/// Decode Telegram's unsigned big-endian public integer encoding.
pub fn value_from_bytes(bytes: &[u8]) -> BigUint {
    BigUint::from_bytes_be(bytes)
}
pub fn is_probable_prime(value: &BigUint) -> Result<bool> {
    glass_pumpkin::prime::check(value).map_err(|_| Error::Randomness)
}
pub fn is_safe_prime(value: &BigUint) -> Result<bool> {
    glass_pumpkin::safe_prime::check(value).map_err(|_| Error::Randomness)
}
pub fn generator_is_quadratic_residue(g: u32, prime: &BigUint) -> bool {
    let residue = |modulus: u32| (prime % modulus).to_u32().unwrap_or(u32::MAX);
    match g {
        2 => residue(8) == 7,
        3 => residue(3) == 2,
        4 => true,
        5 => matches!(residue(5), 1 | 4),
        6 => matches!(residue(24), 19 | 23),
        7 => matches!(residue(7), 3 | 5 | 6),
        _ => false,
    }
}

/// Native 2048-bit DH modular exponentiation keeping secret bytes out of BigInt.
pub(crate) fn fixed_power(
    base: &[u8],
    secret: &[u8],
    modulus: &[u8],
) -> std::result::Result<Zeroizing<[u8; 256]>, String> {
    if modulus.len() != 256 || modulus[0] & 128 == 0 || base.len() > 256 {
        return Err("ValueError: DH parameters must fit the 2048-bit group".into());
    }
    if secret.is_empty()
        || secret.len() > 256
        || secret.iter().fold(0u8, |bits, &byte| bits | byte) == 0
    {
        return Err("ValueError: invalid DH secret".into());
    }
    let mut padded_base = [0u8; 256];
    padded_base[256 - base.len()..].copy_from_slice(base);
    if padded_base.as_slice() >= modulus {
        return Err("ValueError: DH base is outside the group".into());
    }
    let decode = |bytes: &[u8]| {
        crypto_bigint::BoxedUint::from_be_slice(bytes, 2048)
            .map_err(|_| "ValueError: invalid 2048-bit DH parameter".to_owned())
    };
    let odd = Option::<crypto_bigint::Odd<crypto_bigint::BoxedUint>>::from(
        crypto_bigint::Odd::new(decode(modulus)?),
    )
    .ok_or("ValueError: 2048-bit modulus must be odd")?;
    let params = crypto_bigint::modular::BoxedMontyParams::new(odd);
    let mut exponent = Zeroizing::new([0u8; 256]);
    exponent[256 - secret.len()..].copy_from_slice(secret);
    Ok(modexp_2048(decode(&padded_base)?, &exponent, &params))
}
