//! Versioned authenticated framing shared by opt-in encrypted files.
use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use zeroize::Zeroizing;

use crate::error::{Error, Result};

const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
pub(crate) const OVERHEAD: usize = 16 + NONCE_LEN + TAG_LEN;

pub(crate) fn key_material(key: [u8; 32]) -> Result<Zeroizing<[u8; 32]>> {
    let key = Zeroizing::new(key);
    if crate::storage_file::is_zero_key(&key) {
        return Err(Error::Authorization);
    }
    Ok(key)
}

pub(crate) fn seal(
    plaintext: &[u8],
    key: &[u8; 32],
    magic: &[u8; 16],
    binding: &[u8],
    limit: usize,
) -> Result<Vec<u8>> {
    if limit < OVERHEAD || plaintext.len() > limit - OVERHEAD {
        return Err(Error::Capacity);
    }
    let nonce = crate::crypto::random_bytes::<NONCE_LEN>()?;
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| Error::Authorization)?;
    let ciphertext = cipher
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: plaintext,
                aad: &[magic.as_slice(), binding].concat(),
            },
        )
        .map_err(|_| Error::Storage)?;
    let mut raw = Vec::with_capacity(magic.len() + nonce.len() + ciphertext.len());
    raw.extend_from_slice(magic);
    raw.extend_from_slice(&nonce);
    raw.extend_from_slice(&ciphertext);
    Ok(raw)
}

pub(crate) fn unseal(
    raw: &[u8],
    key: &[u8; 32],
    magic: &[u8; 16],
    binding: &[u8],
) -> Result<Zeroizing<Vec<u8>>> {
    if raw.len() < OVERHEAD || !raw.starts_with(magic) {
        return Err(Error::InvalidState);
    }
    let header_len = magic.len() + NONCE_LEN;
    let nonce: [u8; NONCE_LEN] = raw[magic.len()..header_len]
        .try_into()
        .map_err(|_| Error::InvalidState)?;
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| Error::Authorization)?;
    cipher
        .decrypt(
            &Nonce::from(nonce),
            Payload {
                msg: &raw[header_len..],
                aad: &[magic.as_slice(), binding].concat(),
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| Error::Authorization)
}
