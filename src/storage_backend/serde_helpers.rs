use super::{PersistedChatRecord, STORE_FORMAT_VERSION};
use serde::{Deserialize, Deserializer, Serializer, de};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use zeroize::Zeroizing;

pub(super) fn format_version<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let version = u32::deserialize(d)?;
    if version == STORE_FORMAT_VERSION {
        Ok(version)
    } else {
        Err(de::Error::custom("unsupported store format version"))
    }
}

pub(super) fn unique_chats<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<i32, PersistedChatRecord>, D::Error> {
    struct Chats;
    impl<'de> de::Visitor<'de> for Chats {
        type Value = BTreeMap<i32, PersistedChatRecord>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("unique chat identities")
        }
        fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut chats = BTreeMap::new();
            while let Some((id, record)) = map.next_entry()? {
                if chats.insert(id, record).is_some() {
                    return Err(de::Error::custom("duplicate chat identity"));
                }
            }
            Ok(chats)
        }
    }
    d.deserialize_map(Chats)
}

pub(super) fn unique_suspended<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeSet<i32>, D::Error> {
    let mut suspended = BTreeSet::new();
    for id in Vec::<i32>::deserialize(d)? {
        if !suspended.insert(id) {
            return Err(de::Error::custom("duplicate transient identity"));
        }
    }
    Ok(suspended)
}

fn decode_key<E: de::Error>(text: String) -> Result<[u8; 256], E> {
    let text = Zeroizing::new(text);
    let mut key = Zeroizing::new([0; 256]);
    hex::decode_to_slice(text.as_bytes(), &mut *key)
        .map_err(|_| E::custom("invalid shared key encoding"))?;
    Ok(*key)
}

pub(super) mod key_bytes {
    use super::*;
    pub fn serialize<S: Serializer>(key: &[u8; 256], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&Zeroizing::new(hex::encode(key)))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 256], D::Error> {
        decode_key(String::deserialize(d)?)
    }
}

pub(super) mod optional_key {
    use super::*;
    pub fn serialize<S: Serializer>(
        key: &Option<[u8; 256]>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match key {
            Some(key) => serializer.serialize_some(Zeroizing::new(hex::encode(key)).as_str()),
            None => serializer.serialize_none(),
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<[u8; 256]>, D::Error> {
        Option::<String>::deserialize(d)?
            .map(decode_key)
            .transpose()
    }
}

pub(crate) mod bytes_b64_compat {
    use base64::Engine as _;
    use serde::{Deserializer, Serializer, de};
    use zeroize::Zeroizing;

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        let encoded = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(bytes));
        serializer.serialize_str(&encoded)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a base64 string or byte array")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                base64::engine::general_purpose::STANDARD
                    .decode(v)
                    .map_err(|_| E::custom("invalid base64 byte payload"))
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(byte) = seq.next_element::<u8>()? {
                    out.push(byte);
                }
                Ok(out)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

pub(crate) mod deque_bytes_b64_compat {
    use std::collections::VecDeque;

    use base64::Engine as _;
    use serde::{Deserializer, Serializer, de, ser::SerializeSeq};
    use zeroize::Zeroizing;

    pub fn serialize<S: Serializer>(
        items: &VecDeque<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(items.len()))?;
        for item in items {
            let encoded = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(item));
            seq.serialize_element(encoded.as_str())?;
        }
        seq.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<VecDeque<Vec<u8>>, D::Error> {
        struct Entry(Vec<u8>);
        impl<'de> de::Deserialize<'de> for Entry {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                super::bytes_b64_compat::deserialize(d).map(Self)
            }
        }
        let entries = <Vec<Entry> as de::Deserialize>::deserialize(deserializer)?;
        Ok(entries.into_iter().map(|e| e.0).collect())
    }
}
