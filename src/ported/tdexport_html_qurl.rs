//! Compatibility JSON signatures for the Telegram Desktop QUrl port (LGPL-3.0).

use crate::export::html_qurl::{ParsedUrl, parse_strict_legacy, to_encoded_with_port};
use serde_json::Value;

#[test]
fn a_single_dot_is_not_a_host() {
    let parsed = parse_strict("https://./".into()).expect("parse compatibility URL");
    assert_eq!(parsed["valid"], false);
}

/// Preserve partial fields even when StrictMode rejects the URL.
pub fn parse_strict(text: String) -> Result<Value, String> {
    serde_json::to_value(parse_strict_legacy(&text)).map_err(|err| err.to_string())
}

fn py_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::Object(o) => match o.keys().next().filter(|_| o.len() == 1).map(String::as_str) {
            Some("$tuple") => "tuple",
            Some("$set") => "set",
            Some("$bytes") => "bytes",
            Some("$int") => "int",
            Some("$num" | "$float") => "float",
            _ => "dict",
        },
    }
}

fn url_field<'a>(
    url: &'a serde_json::Map<String, Value>,
    name: &str,
) -> Result<Option<&'a str>, String> {
    match url.get(name) {
        Some(v) if !v.is_null() => v.as_str().map(Some).ok_or_else(|| {
            format!(
                "TypeError: can only concatenate str (not \"{}\") to str",
                py_type(v)
            )
        }),
        _ => Ok(None),
    }
}

/// Join URL components, preserving absent versus present-but-empty delimiters.
pub fn to_encoded(url: Value) -> Result<String, String> {
    let ty = py_type(&url);
    let map = url.as_object().filter(|_| ty == "dict").ok_or_else(|| format!(
        "TypeError: numera_grammers_secret_chat.tdexport.html_qurl.ParsedUrl() argument after ** must be a mapping, not {ty}"
    ))?;
    if let Some(k) = map.keys().find(|k| {
        ![
            "valid",
            "scheme",
            "user_name",
            "password",
            "host",
            "port",
            "path",
            "query",
            "fragment",
        ]
        .contains(&k.as_str())
    }) {
        return Err(format!(
            "TypeError: ParsedUrl.__init__() got an unexpected keyword argument '{k}'"
        ));
    }
    let mut url = ParsedUrl::default();
    if let Some(scheme) = map.get("scheme").filter(|v| !v.is_null()) {
        url.scheme = Some(
            scheme
                .as_str()
                .ok_or_else(|| {
                    format!(
                        "TypeError: unsupported operand type(s) for +: '{}' and 'str'",
                        py_type(scheme)
                    )
                })?
                .into(),
        );
    }
    let mut port = None;
    if let Some(host) = map.get("host").filter(|v| !v.is_null()) {
        url.user_name = url_field(map, "user_name")?.map(str::to_owned);
        if url.user_name.is_some() {
            url.password = url_field(map, "password")?.map(str::to_owned);
        }
        url.host = Some(
            host.as_str()
                .ok_or_else(|| {
                    format!(
                        "AttributeError: '{}' object has no attribute 'startswith'",
                        py_type(host)
                    )
                })?
                .into(),
        );
        port = map
            .get("port")
            .filter(|v| v.as_i64() != Some(-1) && v.as_f64() != Some(-1.0))
            .map(|v| match v {
                Value::String(s) => s.clone(),
                Value::Bool(b) => if *b { "True" } else { "False" }.into(),
                Value::Null => "None".into(),
                Value::Object(o) if o.len() == 1 && o.contains_key("$int") => {
                    o["$int"].as_str().unwrap_or("").into()
                }
                other => other.to_string(),
            });
    }
    if let Some(path) = map.get("path") {
        url.path = path
            .as_str()
            .ok_or_else(|| format!("TypeError: object of type '{}' has no len()", py_type(path)))?
            .into();
    }
    url.query = url_field(map, "query")?.map(str::to_owned);
    url.fragment = url_field(map, "fragment")?.map(str::to_owned);
    Ok(to_encoded_with_port(&url, port.as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strict_parser_keeps_partial_fields_on_invalid_authority() {
        let url = parse_strict("https://a.test:65536/x".into());
        assert_eq!(url.map(|v| v["valid"].clone()), Ok(json!(false)));
        let text = "https://a.test:4294967376/x";
        let parsed = parse_strict(text.into()).expect("parse compatibility URL");
        assert_eq!(parsed["port"], 80);
        assert!(!crate::export::html_qurl::parse_strict(text).valid);
    }

    #[test]
    fn encoder_keeps_empty_query_and_fragment_and_encodes_utf8() {
        let out = to_encoded(json!({"path": "/😄", "query": "", "fragment": ""}));
        assert_eq!(out, Ok("/%F0%9F%98%84?#".into()));
    }
}
