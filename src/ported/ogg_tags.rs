//! Classify voice notes from the first Ogg comment packet.

use serde_json::{Value, json};

pub fn looks_like_voice(header: Vec<u8>) -> Result<Value, String> {
    Ok(json!(crate::ogg::looks_like_voice(
        &header[..header.len().min(64 * 1024)]
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ogg_page(serial: u32, header_type: u8, payload: &[u8]) -> Vec<u8> {
        let mut page = Vec::with_capacity(27 + 1 + payload.len());
        page.extend_from_slice(b"OggS\0");
        page.push(header_type);
        page.extend_from_slice(&0u64.to_le_bytes());
        page.extend_from_slice(&serial.to_le_bytes());
        page.extend_from_slice(&0u32.to_le_bytes());
        page.extend_from_slice(&0u32.to_le_bytes());
        page.push(1);
        page.push(payload.len() as u8);
        page.extend_from_slice(payload);
        page
    }

    fn opus_with_tag(tag: &[u8]) -> Vec<u8> {
        let mut ident = b"OpusHead\x01\x01\x38\x01\x80\xbb\x00\x00\x00\x00\x00".to_vec();
        let mut comment = b"OpusTags".to_vec();
        comment.extend_from_slice(&0u32.to_le_bytes()); // vendor len
        comment.extend_from_slice(&1u32.to_le_bytes()); // user comment count
        comment.extend_from_slice(&(tag.len() as u32).to_le_bytes());
        comment.extend_from_slice(tag);
        let mut stream = ogg_page(7, 0x02, &ident);
        ident.clear();
        stream.extend(ogg_page(7, 0x00, &comment));
        stream
    }

    #[test]
    fn tag_names_have_to_be_complete() {
        assert_eq!(
            looks_like_voice(opus_with_tag(b"encoder=TITLE")),
            Ok(json!(true))
        );
        assert_eq!(
            looks_like_voice(opus_with_tag(b"artist=")),
            Ok(json!(false))
        );
        assert_eq!(looks_like_voice(b"OggS\0\x02".to_vec()), Ok(Value::Null));
    }

    #[test]
    fn truncated_page_does_not_prove_voice() {
        assert_eq!(looks_like_voice(b"OggS\0\x02".to_vec()), Ok(Value::Null));
    }
}
