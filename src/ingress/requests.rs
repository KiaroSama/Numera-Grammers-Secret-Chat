//! Inspect every wrapper in the pinned TL schema before acknowledging qts.
use crate::error::{Error, Result};
use grammers_tl_types::{self as tl, Deserializable, Identifiable};
pub(super) enum Request {
    Difference(tl::functions::updates::GetDifference),
    Channel(tl::functions::updates::GetChannelDifference),
    Queue(i32),
    State,
    Ping(i64),
    Other,
}
struct TailPos;
impl Deserializable for TailPos {
    fn deserialize(_cursor: &mut tl::deserialize::Cursor<'_>) -> tl::deserialize::Result<Self> {
        Err(tl::deserialize::Error::UnexpectedEof)
    }
}
pub(super) fn decode<T: Deserializable>(bytes: &[u8]) -> Result<T> {
    let mut cursor = tl::deserialize::Cursor::from_slice(bytes);
    let value = T::deserialize(&mut cursor).map_err(|_| Error::IngressUnavailable)?;
    if cursor.pos() != bytes.len() {
        return Err(Error::IngressUnavailable);
    }
    Ok(value)
}
fn flags(args: &[u8], known: u32) -> Result<()> {
    let flags = u32::from_le_bytes(
        args.get(..4)
            .ok_or(Error::IngressUnavailable)?
            .try_into()
            .map_err(|_| Error::IngressUnavailable)?,
    );
    if flags & !known != 0 {
        Err(Error::IngressUnavailable)
    } else {
        Ok(())
    }
}
fn skip_tl_bytes(args: &[u8], pos: &mut usize) -> Result<()> {
    let first = *args.get(*pos).ok_or(Error::IngressUnavailable)?;
    let (len, hdr) = if first < 254 {
        (usize::from(first), 1usize)
    } else if first == 254 {
        let b1 = *args.get(*pos + 1).ok_or(Error::IngressUnavailable)?;
        let b2 = *args.get(*pos + 2).ok_or(Error::IngressUnavailable)?;
        let b3 = *args.get(*pos + 3).ok_or(Error::IngressUnavailable)?;
        let len = usize::from(b1) | (usize::from(b2) << 8) | (usize::from(b3) << 16);
        if len < 254 {
            return Err(Error::IngressUnavailable);
        }
        (len, 4usize)
    } else {
        return Err(Error::IngressUnavailable);
    };
    let total = hdr.checked_add(len).ok_or(Error::IngressUnavailable)?;
    let padded = (total + 3) & !3;
    *pos = pos.checked_add(padded).ok_or(Error::IngressUnavailable)?;
    if *pos > args.len() {
        return Err(Error::IngressUnavailable);
    }
    Ok(())
}
fn skip_tl_u32_vec(args: &[u8], pos: &mut usize, elem_size: usize) -> Result<()> {
    let magic = u32::from_le_bytes(
        args.get(*pos..*pos + 4)
            .ok_or(Error::IngressUnavailable)?
            .try_into()
            .map_err(|_| Error::IngressUnavailable)?,
    );
    if magic != 0x1cb5c415 {
        return Err(Error::IngressUnavailable);
    }
    let count = u32::from_le_bytes(
        args.get(*pos + 4..*pos + 8)
            .ok_or(Error::IngressUnavailable)?
            .try_into()
            .map_err(|_| Error::IngressUnavailable)?,
    ) as usize;
    let bytes = count
        .checked_mul(elem_size)
        .ok_or(Error::IngressUnavailable)?;
    *pos = pos
        .checked_add(8)
        .and_then(|p| p.checked_add(bytes))
        .ok_or(Error::IngressUnavailable)?;
    if *pos > args.len() {
        return Err(Error::IngressUnavailable);
    }
    Ok(())
}
fn skip_init_connection(args: &[u8]) -> Result<&[u8]> {
    flags(args, 3)?;
    let flag_bits = u32::from_le_bytes(
        args.get(..4)
            .ok_or(Error::IngressUnavailable)?
            .try_into()
            .map_err(|_| Error::IngressUnavailable)?,
    );
    let mut pos = 8usize; // flags + api_id
    for _ in 0..5 {
        // device_model, system_version, app_version, system_lang_code, lang_pack
        skip_tl_bytes(args, &mut pos)?;
    }
    skip_tl_bytes(args, &mut pos)?; // lang_code
    if flag_bits & 1 != 0 {
        // InputClientProxy: constructor(4) + address(string) + port(4)
        let magic = u32::from_le_bytes(
            args.get(pos..pos + 4)
                .ok_or(Error::IngressUnavailable)?
                .try_into()
                .map_err(|_| Error::IngressUnavailable)?,
        );
        if magic != 0x75588b3f {
            return Err(Error::IngressUnavailable);
        }
        pos += 4;
        skip_tl_bytes(args, &mut pos)?;
        pos = pos.checked_add(4).ok_or(Error::IngressUnavailable)?;
    }
    if flag_bits & 2 != 0 {
        // JSONValue params: fall back to full deserialize for nested JSONValue.
        return Err(Error::IngressUnavailable);
    }
    args.get(pos..).ok_or(Error::IngressUnavailable)
}
pub(super) fn inspect(body: &[u8]) -> Result<Request> {
    inspect_depth(body, 8)
}

fn inspect_depth(body: &[u8], remaining: usize) -> Result<Request> {
    if body.len() > 4 * 1024 * 1024 {
        return Err(Error::Capacity);
    }
    let mut slice: &[u8] = body;
    let mut left = remaining;
    while left > 0 {
        left -= 1;
        let id = u32::from_le_bytes(
            slice
                .get(..4)
                .ok_or(Error::IngressUnavailable)?
                .try_into()
                .map_err(|_| Error::IngressUnavailable)?,
        );
        let args = &slice[4..];
        let mut owned: Option<Vec<u8>> = None;
        let next: &[u8] = match id {
            id if id == tl::functions::InvokeWithoutUpdates::<TailPos>::CONSTRUCTOR_ID => args,
            id if id == tl::functions::InvokeWithLayer::<TailPos>::CONSTRUCTOR_ID => {
                args.get(4..).ok_or(Error::IngressUnavailable)?
            }
            id if id == tl::functions::InvokeAfterMsg::<TailPos>::CONSTRUCTOR_ID => {
                args.get(8..).ok_or(Error::IngressUnavailable)?
            }
            id if id == tl::functions::InvokeAfterMsgs::<TailPos>::CONSTRUCTOR_ID => {
                let mut pos = 0;
                skip_tl_u32_vec(args, &mut pos, 8)?;
                args.get(pos..).ok_or(Error::IngressUnavailable)?
            }
            id if id == tl::functions::InvokeWithTakeout::<TailPos>::CONSTRUCTOR_ID => {
                args.get(8..).ok_or(Error::IngressUnavailable)?
            }
            id if id == tl::functions::InitConnection::<TailPos>::CONSTRUCTOR_ID => {
                match skip_init_connection(args) {
                    Ok(rest) => rest,
                    Err(_) => {
                        let mut v = Vec::new();
                        struct OwnedTail(Vec<u8>);
                        impl Deserializable for OwnedTail {
                            fn deserialize(
                                cursor: &mut tl::deserialize::Cursor<'_>,
                            ) -> tl::deserialize::Result<Self> {
                                let mut b = Vec::new();
                                cursor.read_to_end(&mut b)?;
                                Ok(Self(b))
                            }
                        }
                        flags(args, 3)?;
                        v.extend(
                            decode::<tl::functions::InitConnection<OwnedTail>>(args)?
                                .query
                                .0,
                        );
                        owned = Some(v);
                        &[]
                    }
                }
            }
            id if id == tl::functions::InvokeWithMessagesRange::<TailPos>::CONSTRUCTOR_ID => {
                // MessageRange: constructor_id(4) + min_id(4) + max_id(4)
                let ctor = args.get(..4).ok_or(Error::IngressUnavailable)?;
                if ctor != tl::types::MessageRange::CONSTRUCTOR_ID.to_le_bytes() {
                    return Err(Error::IngressUnavailable);
                }
                args.get(12..).ok_or(Error::IngressUnavailable)?
            }
            id if id == tl::functions::InvokeWithBusinessConnection::<TailPos>::CONSTRUCTOR_ID => {
                let mut pos = 0;
                skip_tl_bytes(args, &mut pos)?;
                args.get(pos..).ok_or(Error::IngressUnavailable)?
            }
            id if id == tl::functions::InvokeWithGooglePlayIntegrity::<TailPos>::CONSTRUCTOR_ID => {
                let mut pos = 0;
                skip_tl_bytes(args, &mut pos)?;
                skip_tl_bytes(args, &mut pos)?;
                args.get(pos..).ok_or(Error::IngressUnavailable)?
            }
            id if id == tl::functions::InvokeWithApnsSecret::<TailPos>::CONSTRUCTOR_ID => {
                let mut pos = 0;
                skip_tl_bytes(args, &mut pos)?;
                skip_tl_bytes(args, &mut pos)?;
                args.get(pos..).ok_or(Error::IngressUnavailable)?
            }
            id if id == tl::functions::InvokeWithReCaptcha::<TailPos>::CONSTRUCTOR_ID => {
                let mut pos = 0;
                skip_tl_bytes(args, &mut pos)?;
                args.get(pos..).ok_or(Error::IngressUnavailable)?
            }
            id if id == tl::functions::updates::GetDifference::CONSTRUCTOR_ID => {
                flags(args, 7)?;
                return Ok(Request::Difference(decode(args)?));
            }
            id if id == tl::functions::updates::GetChannelDifference::CONSTRUCTOR_ID => {
                flags(args, 1)?;
                return Ok(Request::Channel(decode(args)?));
            }
            id if id == tl::functions::messages::ReceivedQueue::CONSTRUCTOR_ID => {
                return Ok(Request::Queue(
                    decode::<tl::functions::messages::ReceivedQueue>(args)?.max_qts,
                ));
            }
            id if id == tl::functions::updates::GetState::CONSTRUCTOR_ID => {
                return Ok(Request::State);
            }
            id if id == tl::functions::Ping::CONSTRUCTOR_ID => {
                return Ok(Request::Ping(decode::<tl::functions::Ping>(args)?.ping_id));
            }
            _ => {
                let name = tl::name_for_id(id);
                // A raw packed/container message could contain an inspected RPC
                // inside a second MTProto envelope. Future generic wrappers must
                // receive an explicit parser before this pinned hook accepts them.
                if name == "(unknown)"
                    || name.starts_with("invoke")
                    || matches!(
                        name,
                        "gzip_packed" | "msg_container" | "msg_copy" | "rpc_result"
                    )
                {
                    return Err(Error::IngressUnavailable);
                }
                return Ok(Request::Other);
            }
        };
        if let Some(owned_buf) = owned {
            return inspect_depth(&owned_buf, left);
        }
        slice = next;
    }
    Err(Error::IngressUnavailable)
}

#[cfg(test)]
#[path = "requests_tests.rs"]
mod tests;
