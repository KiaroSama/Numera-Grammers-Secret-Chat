//! Legacy compatibility adapter preserved for parity tests.
//! Errors mirror the legacy contract whenever an invalid input is passed.

use serde_json::{Value, json};

fn outcome(pixels: &[u8], profile: &[u8]) -> Value {
    json!({"$tuple":[{"$bytes":pixels},{"$bytes":profile}]})
}

pub fn convert_to_srgb(
    pixels: Vec<u8>,
    shape: Vec<i64>,
    profile: Vec<u8>,
) -> Result<Value, String> {
    let (pixels, profile) = convert_to_srgb_bytes(pixels, shape, profile)?;
    Ok(outcome(&pixels, &profile))
}

// Preserve the public parity wrapper while delegating ICC math to `crate::export::qt_icc`.
pub(crate) fn convert_to_srgb_bytes(
    pixels: Vec<u8>,
    shape: Vec<i64>,
    profile: Vec<u8>,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let dims = shape
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let known = shape
        .iter()
        .filter(|&&d| d >= 0)
        .try_fold(1usize, |a, &d| a.checked_mul(d as usize));
    let unknown = shape.iter().filter(|&&d| d < 0).count();
    if unknown > 1 {
        return Err("ValueError: can only specify one unknown dimension".into());
    }
    let fits = if unknown == 1 {
        known.is_some_and(|k| k != 0 && pixels.len().is_multiple_of(k))
    } else {
        known == Some(pixels.len())
    };
    if !fits {
        return Err(format!(
            "ValueError: cannot reshape array of size {} into shape ({dims})",
            pixels.len()
        ));
    }
    let channels = if shape.len() == 2 {
        1usize
    } else if shape.len() == 3 && shape[2] == 3 {
        3usize
    } else {
        return Err("ValueError: ICC conversion requires a uint8 RGB or grayscale array".into());
    };
    let (out_pixels, out_profile) =
        crate::export::qt_icc::convert_to_srgb(&pixels, channels, &profile);
    Ok((out_pixels.into_owned(), out_profile.into_owned()))
}

#[test]
fn invalid_profile_preserves_original_pixels_and_profile() {
    assert_eq!(
        convert_to_srgb(vec![255], vec![1, 1], vec![0]),
        Ok(serde_json::json!({"$tuple":[{"$bytes":[255]},{"$bytes":[0]}]}))
    );
}
