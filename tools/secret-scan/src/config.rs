//! Audited exceptions for the built-in generic-api-key rule.
//!
//! Current fixtures use deterministic test keys or synthetic ciphertext. The
//! grammers exceptions pin verified upstream source checksums. Historical
//! exceptions also pin the commit, so the scanner never needs a copy of the
//! retired throwaway chat key.

const OTHER_FRAME: &str = "c04b048704bb081f302bbba287d470c3b8305ac7899ee2e1b483bab5df5e53b03ba723700083ac8ffc789ec33bbfd5e405ddef50ec31afbd3ca82a20bbcde57c8e3a70d8325ee4dce8c8090529a892c9a7db513d95c8b27011b5b8954bdf5a8c2d32cd4dec932d98";
const CLIENT_SOURCE_SHA256: &str =
    "d025abd234d75cae8d3acd0c4b1f782e794999b4eaa59dc1fc97d2f022431d83";
const API_TL_SHA256: &str = "0dc1c3ee1976ecf352d8af005eca949d89afa10aff4b067a8f8304e2f37f7ffb";
const API_TL_LAYER237_SHA256: &str =
    "8e3dfe7dd5fe9e334329a38c7706011128c41a8cd094df79366ddd2c7672372c";

pub const CURRENT_EXEMPTION_COUNT: usize = 6;
pub const HISTORICAL_EXEMPTION_COUNT: usize = 3;
pub const EXEMPTION_COUNT: usize = CURRENT_EXEMPTION_COUNT + HISTORICAL_EXEMPTION_COUNT;

fn arithmetic_bytes(step: usize, start: usize) -> String {
    (0..256)
        .map(|index| format!("{:02x}", (index * step + start) % 256))
        .collect()
}

pub fn configuration() -> String {
    let mut config =
        "[extend]\nuseDefault = true\n\n[[rules]]\nid = \"generic-api-key\"\n".to_owned();
    let exemptions = [
        (
            r"^tests/fixtures/receive-oracle\.json$",
            "key",
            arithmetic_bytes(11, 5),
            "Public deterministic MTProto frame test key",
        ),
        (
            r"^tests/fixtures/receive-oracle\.json$",
            "other_key",
            OTHER_FRAME.to_owned(),
            "Public synthetic mismatched-key ciphertext frame",
        ),
        (
            r"^tests/fixtures/kdf-telethon-reference\.json$",
            "key",
            arithmetic_bytes(7, 13),
            "Public deterministic independent KDF test key",
        ),
        (
            r"^vendor/grammers/(upstream-hashes|local-patches)\.json$",
            r"grammers-client/src/client/auth\.rs",
            CLIENT_SOURCE_SHA256.to_owned(),
            "Verified official client source SHA-256 checksum",
        ),
        (
            r"^vendor/grammers/(upstream-hashes|local-patches)\.json$",
            r"grammers-tl-types/tl/api\.tl",
            API_TL_SHA256.to_owned(),
            "Verified official TL schema SHA-256 checksum (Layer 224/234)",
        ),
        (
            r"^vendor/grammers/(upstream-hashes|local-patches)\.json$",
            r"grammers-tl-types/tl/api\.tl",
            API_TL_LAYER237_SHA256.to_owned(),
            "Verified official TL schema SHA-256 checksum (Layer 237)",
        ),
    ];
    debug_assert_eq!(exemptions.len(), CURRENT_EXEMPTION_COUNT);
    for (path, field, value, description) in exemptions {
        config.push_str(&format!(
            r#"
[[rules.allowlists]]
description = "{description}"
condition = "AND"
regexTarget = "line"
paths = ['''{path}''']
regexes = ['''^\s*"{field}"\s*:\s*"{value}",?\s*$''']
"#
        ));
    }
    let historical = [
        (
            "675c57e597af95b5d12acae9fbd964275e53ec68",
            r"^telethon_secret_chat/ingress_provenance\.py$",
            r#"^\s*"telethon/client/auth\.py": "[0-9a-f]{64}",\s*$"#,
            "Historical patched Telethon source checksum",
        ),
        (
            "b1838488979293f33c93f56470c61ae63aa4056a",
            r"^tests/fixtures/tdexport-source\.json$",
            r#"^\s*"secret_saved\.py": "[0-9a-f]{64}",?\s*$"#,
            "Historical vendored exporter source checksum",
        ),
        (
            "723585f8d65b0c7c62c0177f4f683f3f1da36bf9",
            r"^tests/vectors/fixtures/official-client-2026-09-29\.json$",
            r#"^\s*"key": "[0-9a-f]{512}",\s*$"#,
            "Original offline vector from a throwaway chat",
        ),
    ];
    debug_assert_eq!(historical.len(), HISTORICAL_EXEMPTION_COUNT);
    for (commit, path, line, description) in historical {
        config.push_str(&format!(
            r#"
[[rules.allowlists]]
description = "{description}"
condition = "AND"
regexTarget = "line"
commits = ["{commit}"]
paths = ['''{path}''']
regexes = ['''{line}''']
"#
        ));
    }
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_bytes_produces_expected_512_hex_chars() {
        let out = arithmetic_bytes(11, 5);
        assert_eq!(out.len(), 512);
        assert!(
            out.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        assert!(out.starts_with("05101b"));
        assert!(out.ends_with("e4effa"));
    }

    #[test]
    fn configuration_has_balanced_allowlists_and_expected_counts() {
        let cfg = configuration();
        assert!(cfg.starts_with("[extend]\nuseDefault = true\n"));
        assert!(cfg.contains("[[rules]]\nid = \"generic-api-key\""));
        let blocks: Vec<&str> = cfg.split("[[rules.allowlists]]").skip(1).collect();
        assert_eq!(blocks.len(), EXEMPTION_COUNT);
        assert_eq!(
            blocks.iter().filter(|b| b.contains("commits = [")).count(),
            HISTORICAL_EXEMPTION_COUNT
        );
        for block in &blocks {
            assert_eq!(
                block.matches("'''").count() % 2,
                0,
                "unbalanced literal string: {block}"
            );
            assert!(block.contains("condition = \"AND\""));
            assert!(block.contains("regexTarget = \"line\""));
            assert!(block.contains("description = \""));
            assert!(block.contains("paths = ['''"));
            assert!(block.contains("regexes = ['''"));
        }
        for needle in [
            "receive-oracle\\.json",
            "kdf-telethon-reference\\.json",
            "upstream-hashes|local-patches",
            "ingress_provenance\\.py",
            "tdexport-source\\.json",
            "official-client-2026-09-29\\.json",
        ] {
            assert!(cfg.contains(needle), "missing exemption needle: {needle}");
        }
    }
}
