//! Legacy compatibility adapter preserved for parity tests.
//! the source throws or raises: the caller gets an error there too. After changing a

use crate::{
    aes_ige,
    crypto::{
        self, Direction, HEADER_LENGTH, KEY_LENGTH, MAX_FRAME_LENGTH, MIN_PADDING, SharedKey,
    },
};
use serde_json::json;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const BLOCK: usize = 16;

fn direction(x: i64) -> Result<Direction, String> {
    match x {
        0 => Ok(Direction::Initiator),
        8 => Ok(Direction::Responder),
        _ => Err("ValueError: x must be 0 or 8: protocol-reference.md §2.5".into()),
    }
}

pub(crate) fn checked_key(key: &[u8]) -> Result<SharedKey, String> {
    SharedKey::from_slice(key).map_err(|_| {
        format!(
            "ValueError: a shared key is exactly {KEY_LENGTH} bytes: protocol-reference.md §1.4"
        )
    })
}

pub(crate) fn pad_legacy(payload: &mut Vec<u8>) -> Result<(), getrandom::Error> {
    let extra = MIN_PADDING + (BLOCK - (payload.len() % BLOCK + MIN_PADDING) % BLOCK) % BLOCK;
    let start = payload.len();
    payload.resize(start + extra, 0);
    getrandom::fill(&mut payload[start..])
}

fn pad(payload: &mut Vec<u8>) -> Result<(), String> {
    pad_legacy(payload).map_err(|_| "RuntimeError: OS randomness unavailable".into())
}

fn ige(payload: &mut [u8], key: [u8; 32], iv: [u8; 32], encrypt: bool) {
    let key = Zeroizing::new(key);
    let iv = Zeroizing::new(iv);
    if encrypt {
        aes_ige::ige_encrypt(payload, &key, &iv);
    } else {
        aes_ige::ige_decrypt(payload, &key, &iv);
    }
}

fn encode(key: &[u8], body: &[u8], x: i64) -> Result<Vec<u8>, String> {
    let x = direction(x)?;
    let key = checked_key(key)?;
    if !body.len().is_multiple_of(4) {
        return Err("ValueError: serialized TL body length must be divisible by four".into());
    }
    let size = u32::try_from(body.len()).map_err(|_| "OverflowError: int too big to convert")?;
    let mut payload = Zeroizing::new(Vec::new());
    payload
        .try_reserve_exact(body.len().saturating_add(4 + MIN_PADDING + BLOCK - 1))
        .map_err(|_| "RuntimeError: could not allocate an encrypted frame")?;
    payload.extend_from_slice(&size.to_le_bytes());
    payload.extend_from_slice(body);
    pad(&mut payload)?;
    Ok(encrypt_padded(&key, &mut payload, x))
}

fn encrypt_padded(key: &SharedKey, payload: &mut [u8], direction: Direction) -> Vec<u8> {
    let message = crypto::compute_msg_key(key, payload, direction);
    let (aes_key, iv) = crypto::derive_keys(key, &message, direction);
    ige(payload, aes_key, iv, true);
    let mut frame = Vec::with_capacity(HEADER_LENGTH + payload.len());
    frame.extend_from_slice(&key.fingerprint().to_le_bytes());
    frame.extend_from_slice(&message);
    frame.extend_from_slice(payload);
    frame
}

pub(crate) fn encrypt_padded_native(
    key: &SharedKey,
    payload: &mut [u8],
    x: i64,
) -> Result<Vec<u8>, String> {
    Ok(encrypt_padded(key, payload, direction(x)?))
}

fn decode(key: &SharedKey, frame: &[u8], x: Direction) -> Result<Vec<u8>, &'static str> {
    if frame.len() > MAX_FRAME_LENGTH {
        return Err("the encrypted frame exceeds the local size limit");
    }
    if frame.len() < HEADER_LENGTH + BLOCK {
        return Err("the frame is too short to hold a message");
    }
    if !bool::from(frame[..8].ct_eq(&key.fingerprint().to_le_bytes())) {
        return Err("the key fingerprint does not name a key this chat holds");
    }
    if !(frame.len() - HEADER_LENGTH).is_multiple_of(BLOCK) {
        return Err("the ciphertext is not a whole number of cipher blocks");
    }
    let message: &[u8; 16] = frame[8..HEADER_LENGTH]
        .try_into()
        .map_err(|_| "the frame is too short to hold a message")?;
    let (aes_key, iv) = crypto::derive_keys(key, message, x);
    let mut payload = Zeroizing::new(frame[HEADER_LENGTH..].to_vec());
    ige(&mut payload, aes_key, iv, false);
    if !bool::from(message.ct_eq(&crypto::compute_msg_key(key, &payload, x))) {
        return Err("the recomputed message key does not match the one received");
    }
    let mut size = [0; 4];
    size.copy_from_slice(&payload[..4]);
    let size = u32::from_le_bytes(size) as usize;
    if !size.is_multiple_of(4) {
        return Err("the declared body length is not divisible by four");
    }
    let rest = &payload[4..];
    if size > rest.len() {
        return Err("the declared body length runs past the decrypted buffer");
    }
    if rest.len() - size < MIN_PADDING {
        return Err("the padding is shorter than the 12 bytes required");
    }
    // TDLib can send more than 1024 padding bytes; the frame-size limit still applies.
    Ok(rest[..size].to_vec())
}

pub(crate) fn key_fingerprint_native(shared_key: &[u8]) -> Result<i64, String> {
    Ok(checked_key(shared_key)?.fingerprint())
}

pub(crate) fn compute_msg_key_native(
    shared_key: &[u8],
    payload: &[u8],
    x: i64,
) -> Result<[u8; 16], String> {
    Ok(crypto::compute_msg_key(
        &checked_key(shared_key)?,
        payload,
        direction(x)?,
    ))
}

pub(crate) fn derive_keys_native(
    shared_key: &[u8],
    msg_key: &[u8],
    x: i64,
) -> Result<([u8; 32], [u8; 32]), String> {
    let shared_key = checked_key(shared_key)?;
    let msg_key = msg_key
        .try_into()
        .map_err(|_| "ValueError: a message key is exactly 16 bytes")?;
    Ok(crypto::derive_keys(&shared_key, msg_key, direction(x)?))
}

pub(crate) fn decrypt_frame_native(
    shared_key: &[u8],
    frame: &[u8],
    x: i64,
) -> Result<Vec<u8>, String> {
    let key = checked_key(shared_key)?;
    decode(&key, frame, direction(x)?).map_err(String::from)
}

/// Port of `key_fingerprint` (`rust/adapters/crypto_adapter.py:11`).
pub fn key_fingerprint(shared_key: Vec<u8>) -> Result<i64, String> {
    let shared_key = Zeroizing::new(shared_key);
    key_fingerprint_native(&shared_key)
}

/// Port of `compute_msg_key` (`rust/adapters/crypto_adapter.py:15`).
pub fn compute_msg_key(shared_key: Vec<u8>, payload: Vec<u8>, x: i64) -> Result<Vec<u8>, String> {
    let shared_key = Zeroizing::new(shared_key);
    let payload = Zeroizing::new(payload);
    compute_msg_key_native(&shared_key, &payload, x).map(|key| key.to_vec())
}

/// Port of `derive_keys` (`rust/adapters/crypto_adapter.py:19`).
pub fn derive_keys(
    shared_key: Vec<u8>,
    msg_key: Vec<u8>,
    x: i64,
) -> Result<serde_json::Value, String> {
    let shared_key = Zeroizing::new(shared_key);
    let (key, iv) = derive_keys_native(&shared_key, &msg_key, x)?;
    Ok(json!({"$tuple": [{"$bytes": key}, {"$bytes": iv}]}))
}

/// Port of `pad_payload` (`rust/adapters/crypto_adapter.py:23`).
pub fn pad_payload(payload: Vec<u8>) -> Result<serde_json::Value, String> {
    let mut output = payload.clone();
    pad(&mut output)?;
    Ok(json!({"length": output.len(), "prefix_preserved": output.starts_with(&payload)}))
}

/// Port of `encrypt_frame` (`rust/adapters/crypto_adapter.py:28`).
pub fn encrypt_frame(
    shared_key: Vec<u8>,
    body: Vec<u8>,
    x: i64,
) -> Result<serde_json::Value, String> {
    let shared_key = Zeroizing::new(shared_key);
    let body = Zeroizing::new(body);
    let frame = encode(&shared_key, &body, x)?;
    let decoded = decrypt_frame_native(&shared_key, &frame, x)?;
    Ok(json!({"length": frame.len(), "body_preserved": decoded == *body}))
}

/// Port of `decrypt_frame` (`rust/adapters/crypto_adapter.py:34`).
///
/// `chat_id` defaults to `None` in the source.
pub fn decrypt_frame(
    shared_key: Vec<u8>,
    frame: Vec<u8>,
    x: i64,
    chat_id: Option<i64>,
) -> Result<serde_json::Value, String> {
    let shared_key = Zeroizing::new(shared_key);
    let x = direction(x)?;
    let key = checked_key(&shared_key)?;
    Ok(match decode(&key, &frame, x) {
        Ok(body) => json!({"body": {"$bytes": body}}),
        Err(reason) => {
            let prefix = chat_id.map_or_else(String::new, |id| format!("[chat {id}] "));
            json!({"error_type": "MessageRejected", "reason": reason, "message": format!("{prefix}rejected a received message: {reason}"), "fatal": false})
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // reference MTProto 2.0 KDF implementation for the public inputs below.
    const EXPECTED_KEY: [u8; 32] = [
        112, 78, 208, 156, 139, 65, 102, 138, 232, 249, 157, 36, 71, 56, 247, 29, 189, 220, 68, 70,
        155, 107, 189, 74, 168, 87, 61, 208, 66, 189, 5, 158,
    ];

    #[test]
    fn preserves_padding_and_rejects_short_frame() -> Result<(), String> {
        let padded = pad_payload(vec![1, 2, 3])?;
        assert_eq!(padded["length"], 16);
        assert_eq!(padded["prefix_preserved"], true);
        let rejected = decrypt_frame(vec![0; 256], vec![0; 39], 0, Some(2))?;
        assert_eq!(rejected["error_type"], "MessageRejected");
        assert_eq!(
            rejected["reason"],
            "the frame is too short to hold a message"
        );
        let shared_key = vec![0; KEY_LENGTH];
        let mut misaligned = vec![0; HEADER_LENGTH + BLOCK + 1];
        let mismatch = decrypt_frame(shared_key.clone(), misaligned.clone(), 0, None)?;
        assert_eq!(
            mismatch["reason"],
            "the key fingerprint does not name a key this chat holds"
        );
        misaligned[..8].copy_from_slice(&key_fingerprint_native(&shared_key)?.to_le_bytes());
        let bad_length = decrypt_frame(shared_key, misaligned, 0, None)?;
        assert_eq!(
            bad_length["reason"],
            "the ciphertext is not a whole number of cipher blocks"
        );
        Ok(())
    }

    #[test]
    fn decrypts_official_client_capture() -> Result<(), String> {
        fn unhex(text: Option<&str>) -> Result<Vec<u8>, String> {
            let input = text.ok_or("Missing fixture field")?;
            (0..input.len())
                .step_by(2)
                .map(|i| {
                    input
                        .get(i..i + 2)
                        .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                        .ok_or_else(|| "Malformed fixture hex".into())
                })
                .collect()
        }
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/vectors/fixtures/official-client-2026-09-29.json"
        ))
        .map_err(|_| "Invalid official fixture")?;
        let key = unhex(fixture["key"].as_str())?;
        let x = if fixture["is_outbound"] == true { 8 } else { 0 };
        let frames = fixture["frames"]
            .as_array()
            .filter(|frames| !frames.is_empty())
            .ok_or("Missing official frames")?;
        for entry in frames {
            let frame = unhex(entry["frame"].as_str())?;
            let payload = decrypt_frame_native(&key, &frame, x)?;
            let text = entry["expected"]["text"]
                .as_str()
                .filter(|text| !text.is_empty());
            assert!(
                text.is_none_or(|text| payload
                    .windows(text.len())
                    .any(|bytes| bytes == text.as_bytes())),
                "Official frame body differs"
            );
        }
        Ok(())
    }

    #[test]
    fn public_kdf_vector_agrees_with_mtproto_reference() -> Result<(), String> {
        let key = (0..=255u8).collect();
        let message_key = (0..16u8).collect();
        let keys = derive_keys(key, message_key, 0)?;
        let first = keys["$tuple"][0]["$bytes"]
            .as_array()
            .ok_or("missing AES key")?;
        let bytes: Option<Vec<u8>> = first
            .iter()
            .map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok()))
            .collect();
        assert_eq!(bytes.as_deref(), Some(&EXPECTED_KEY[..]));
        Ok(())
    }
}
