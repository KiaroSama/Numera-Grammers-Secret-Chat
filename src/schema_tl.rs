//! Single cached parser for the frozen `schema/end-to-end.tl` specification.
use std::sync::LazyLock;

pub(crate) const RAW_SCHEMA: &str = include_str!("../schema/end-to-end.tl");

#[derive(Debug, Clone)]
pub(crate) struct TlField {
    pub name: &'static str,
    pub raw_type: &'static str,
    pub flag: Option<(&'static str, u32)>,
}

#[derive(Debug, Clone)]
pub(crate) struct TlConstructor {
    pub id: u32,
    pub name: &'static str,
    pub family: &'static str,
    pub fields: Vec<TlField>,
}

fn parse_schema() -> Vec<TlConstructor> {
    let mut rows = Vec::new();
    for line in RAW_SCHEMA
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("//") && line.ends_with(';'))
    {
        let Some((body, family)) = line.strip_suffix(';').and_then(|l| l.split_once(" = ")) else {
            continue;
        };
        let mut words = body.split_whitespace();
        let Some((name, hex_id)) = words.next().and_then(|d| d.split_once('#')) else {
            continue;
        };
        let Ok(id) = u32::from_str_radix(hex_id, 16) else {
            continue;
        };
        let mut fields = Vec::new();
        for word in words {
            let Some((field_name, full_ty)) = word.split_once(':') else {
                continue;
            };
            let (raw_type, flag) = if let Some((cond, inner)) = full_ty.split_once('?') {
                let Some((flag_name, bit_str)) = cond.split_once('.') else {
                    continue;
                };
                let Ok(bit) = bit_str.parse::<u32>() else {
                    continue;
                };
                let Some(mask) = 1u32.checked_shl(bit) else {
                    continue;
                };
                (inner, Some((flag_name, mask)))
            } else {
                (full_ty, None)
            };
            fields.push(TlField {
                name: field_name,
                raw_type,
                flag,
            });
        }
        rows.push(TlConstructor {
            id,
            name,
            family: family.trim(),
            fields,
        });
    }
    rows
}

/// Return all constructors parsed from `schema/end-to-end.tl`.
pub(crate) fn schema() -> &'static [TlConstructor] {
    static SCHEMA: LazyLock<Vec<TlConstructor>> = LazyLock::new(parse_schema);
    &SCHEMA
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn parses_end_to_end_tl_without_duplicate_constructor_ids() {
        let ctors = schema();
        assert!(!ctors.is_empty());
        let mut ids = BTreeSet::new();
        for ctor in ctors {
            assert!(!ctor.name.is_empty() && !ctor.family.is_empty());
            assert!(
                ids.insert(ctor.id),
                "duplicate constructor id {:08x} for {}",
                ctor.id,
                ctor.name
            );
        }
    }
}
