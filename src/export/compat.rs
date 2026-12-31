use serde_json::Value;

use crate::errors::SecretChatError;

pub fn escape_html_text(text: &str) -> Result<String, SecretChatError> {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    Ok(out)
}

pub fn safe_http_href(url: &str) -> Result<Option<String>, SecretChatError> {
    crate::ported::tdexport_html_safe::safe_http_href(url.to_owned()).map_err(|err| {
        SecretChatError::ParameterRejected {
            chat_id: None,
            reason: err,
        }
    })
}

pub fn parse_strict_qurl(text: &str) -> Result<String, SecretChatError> {
    let parsed =
        crate::ported::tdexport_html_qurl::parse_strict(text.to_owned()).map_err(|err| {
            SecretChatError::ParameterRejected {
                chat_id: None,
                reason: err,
            }
        })?;
    crate::ported::tdexport_html_qurl::to_encoded(parsed).map_err(|err| {
        SecretChatError::ParameterRejected {
            chat_id: None,
            reason: err,
        }
    })
}

pub fn mime_first_glob(mime: &str) -> Result<String, SecretChatError> {
    crate::ported::tdexport_mime_globs::mime_first_glob(mime.to_owned()).map_err(|err| {
        SecretChatError::ParameterRejected {
            chat_id: None,
            reason: err,
        }
    })
}

pub fn format_amount_and_currency(
    amount: i64,
    currency: &str,
    force_strip_dot_zero: bool,
) -> Result<String, SecretChatError> {
    crate::ported::tdexport_model_format::fill_amount_and_currency(
        amount,
        currency.to_owned(),
        force_strip_dot_zero,
    )
    .map_err(|err| SecretChatError::ParameterRejected {
        chat_id: None,
        reason: err,
    })
}

pub fn serialize_json_string(value: &str) -> Result<String, SecretChatError> {
    let bytes = crate::ported::tdexport_json_serialize::serialize_string(value.to_owned())
        .map_err(|err| SecretChatError::ParameterRejected {
            chat_id: None,
            reason: err,
        })?;
    String::from_utf8(bytes).map_err(|_| SecretChatError::ParameterRejected {
        chat_id: None,
        reason: "serialized JSON string is not valid UTF-8".into(),
    })
}

pub fn convert_icc_to_srgb(
    pixels: &[u8],
    shape: &[i64],
    icc_profile: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), SecretChatError> {
    let channels = match shape {
        [_, _, c] if matches!(*c, 1 | 3) => *c as usize,
        [_, _] => 1usize,
        _ => {
            return Err(SecretChatError::ParameterRejected {
                chat_id: None,
                reason: "invalid image shape for ICC conversion".into(),
            });
        }
    };
    let (out_pixels, out_profile) = super::qt_icc::convert_to_srgb(pixels, channels, icc_profile);
    Ok((out_pixels.into_owned(), out_profile.into_owned()))
}

pub fn jpeg_source_metadata(data: &[u8]) -> Result<Value, SecretChatError> {
    let ((x, y), icc) = super::qt_jpeg::source_metadata(data);
    Ok(serde_json::json!({"$tuple": [{"$tuple": [x, y]}, {"$bytes": icc}]}))
}
