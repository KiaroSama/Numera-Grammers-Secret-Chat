//! Compact v2 base64 serde helpers for `Ledger` records with unambiguous v1 hex compatibility.
//!
//! v1 `SecretRecord` values are lowercase hex strings; v2 values use a `"b64:"` prefix
//! (which cannot appear in hex) followed by standard base64.

use super::ledger::ReceiptKind;
use crate::storage::SecretRecord;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serializer, de};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const V2_PREFIX: &str = "b64:";

pub(super) fn identity(kind: ReceiptKind, envelope: &[u8], request: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"kiaro-ingress-receipt-v1\0");
    hash.update([match kind {
        ReceiptKind::Live => 0,
        ReceiptKind::Difference => 1,
        ReceiptKind::ChannelDifference => 2,
    }]);
    hash.update((request.len() as u64).to_le_bytes());
    hash.update(request);
    hash.update(envelope);
    hex::encode(hash.finalize())
}

fn encode_v2(bytes: &[u8]) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(
        V2_PREFIX.len() + bytes.len().div_ceil(3) * 4,
    ));
    out.push_str(V2_PREFIX);
    STANDARD.encode_string(bytes, &mut out);
    out
}

fn decode_compat<E: de::Error>(text: String) -> Result<SecretRecord, E> {
    let text = Zeroizing::new(text);
    let raw = if let Some(b64) = text.strip_prefix(V2_PREFIX) {
        Zeroizing::new(
            STANDARD
                .decode(b64.as_bytes())
                .map_err(|_| de::Error::custom("invalid base64 ingress record"))?,
        )
    } else {
        Zeroizing::new(
            hex::decode(text.as_bytes())
                .map_err(|_| de::Error::custom("invalid hex ingress record"))?,
        )
    };
    Ok(SecretRecord::new(raw.to_vec()))
}

pub(super) mod record {
    use super::*;

    pub(crate) fn serialize<S: Serializer>(
        value: &SecretRecord,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let encoded = encode_v2(value.as_bytes());
        serializer.serialize_str(&encoded)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<SecretRecord, D::Error> {
        String::deserialize(deserializer).and_then(decode_compat)
    }
}

pub(super) mod opt_record {
    use super::*;

    pub(crate) fn serialize<S: Serializer>(
        value: &Option<SecretRecord>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(inner) => record::serialize(inner, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<SecretRecord>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(decode_compat)
            .transpose()
    }
}
