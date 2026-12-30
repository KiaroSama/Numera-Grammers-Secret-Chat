//! Exact integer port of Qt 5.15.19 qSmoothScaleImage (Imlib2-derived).
//! Copyright Qt Company / Daniel M. Duley; GPL-3.0 option.
use super::error::{ExportError, Result};
pub type Taps = Vec<(usize, Vec<i64>)>;
pub fn down_taps(source: usize, target: usize) -> Result<Taps> {
    if source == 0 || target == 0 || source > 10000 || target > 10000 {
        return Err(ExportError::Image);
    }
    let inc = (source as i64 * 65536) / target as i64;
    let cp = ((target as i64 * 16384) + source as i64 - 1) / source as i64;
    if cp == 0 {
        return Err(ExportError::Image);
    }
    let mut taps = Vec::with_capacity(target);
    let mut val = 0i64;
    for _ in 0..target {
        let ap = ((65536 - (val & 65535)) * cp) >> 16;
        let mut weights = vec![ap];
        let mut rest = 16384 - ap;
        while rest > cp {
            weights.push(cp);
            rest -= cp;
        }
        weights.push(rest);
        taps.push(((val >> 16) as usize, weights));
        val += inc;
    }
    Ok(taps)
}
pub fn up_taps(source: usize, target: usize) -> Result<Taps> {
    if source == 0 || target == 0 || source > 10000 || target > 10000 {
        return Err(ExportError::Image);
    }
    let inc = (source as i64 * 65536) / target as i64;
    let mut val = 32768 * source as i64 / target as i64 - 32768;
    let mut taps = Vec::with_capacity(target);
    for _ in 0..target {
        let pos = val >> 16;
        let a = if pos < 0 || pos >= source as i64 - 1 {
            0
        } else {
            (val >> 8) & 255
        };
        taps.push((pos.max(0) as usize, vec![256 - a, a]));
        val += inc;
    }
    Ok(taps)
}
fn axis_u8(
    pixels: &[u8],
    source: (usize, usize),
    channels: usize,
    out_channels: usize,
    taps: &Taps,
    horizontal: bool,
    shift: u32,
) -> Result<Vec<i64>> {
    let (sw, sh) = source;
    let expand_gray = channels == 1 && out_channels != 1;
    let src_stride = sw * channels;
    let dst_stride = if horizontal {
        taps.len() * out_channels
    } else {
        sw * out_channels
    };
    let out_len = if horizontal {
        sh * dst_stride
    } else {
        taps.len() * dst_stride
    };
    let mut result = Vec::new();
    result
        .try_reserve_exact(out_len)
        .map_err(|_| ExportError::Image)?;
    if horizontal {
        let last_x = sw - 1;
        for y in 0..sh {
            let row = &pixels[y * src_stride..(y + 1) * src_stride];
            for (start, weights) in taps {
                let start = *start;
                if expand_gray {
                    let mut sum = 0i64;
                    if start + weights.len() <= sw {
                        for (k, &weight) in weights.iter().enumerate() {
                            sum += i64::from(row[start + k]) * weight;
                        }
                    } else {
                        for (k, &weight) in weights.iter().enumerate() {
                            sum += i64::from(row[(start + k).min(last_x)]) * weight;
                        }
                    }
                    let val = sum >> shift;
                    for _ in 0..out_channels {
                        result.push(val);
                    }
                } else if start + weights.len() <= sw {
                    for c in 0..out_channels {
                        let mut sum = 0i64;
                        for (k, &weight) in weights.iter().enumerate() {
                            sum += i64::from(row[(start + k) * channels + c]) * weight;
                        }
                        result.push(sum >> shift);
                    }
                } else {
                    for c in 0..out_channels {
                        let mut sum = 0i64;
                        for (k, &weight) in weights.iter().enumerate() {
                            sum += i64::from(row[(start + k).min(last_x) * channels + c]) * weight;
                        }
                        result.push(sum >> shift);
                    }
                }
            }
        }
    } else {
        let mut row_acc = vec![0i64; dst_stride];
        let last_y = sh - 1;
        for (start, weights) in taps {
            let start = *start;
            row_acc.fill(0);
            for (k, &weight) in weights.iter().enumerate() {
                let src_y = (start + k).min(last_y);
                let row = &pixels[src_y * src_stride..(src_y + 1) * src_stride];
                if expand_gray {
                    for (x, &px) in row.iter().enumerate() {
                        let contrib = i64::from(px) * weight;
                        let base = x * out_channels;
                        for c in 0..out_channels {
                            row_acc[base + c] += contrib;
                        }
                    }
                } else {
                    for (acc, &px) in row_acc.iter_mut().zip(row.iter()) {
                        *acc += i64::from(px) * weight;
                    }
                }
            }
            result.extend(row_acc.iter().map(|&sum| sum >> shift));
        }
    }
    Ok(result)
}

fn axis_i64(
    pixels: &[i64],
    source: (usize, usize),
    channels: usize,
    taps: &Taps,
    horizontal: bool,
    shift: u32,
) -> Result<Vec<u8>> {
    let (sw, sh) = source;
    let row_len = sw * channels;
    let out_len = if horizontal {
        taps.len() * sh * channels
    } else {
        sw * taps.len() * channels
    };
    let mut result = Vec::new();
    result
        .try_reserve_exact(out_len)
        .map_err(|_| ExportError::Image)?;
    if horizontal {
        let last_x = sw - 1;
        for y in 0..sh {
            let row = &pixels[y * row_len..(y + 1) * row_len];
            for (start, weights) in taps {
                let start = *start;
                if start + weights.len() <= sw {
                    for c in 0..channels {
                        let mut sum = 0i64;
                        for (k, &weight) in weights.iter().enumerate() {
                            sum += row[(start + k) * channels + c] * weight;
                        }
                        result.push((sum >> shift) as u8);
                    }
                } else {
                    for c in 0..channels {
                        let mut sum = 0i64;
                        for (k, &weight) in weights.iter().enumerate() {
                            sum += row[(start + k).min(last_x) * channels + c] * weight;
                        }
                        result.push((sum >> shift) as u8);
                    }
                }
            }
        }
    } else {
        let mut row_acc = vec![0i64; row_len];
        let last_y = sh - 1;
        for (start, weights) in taps {
            let start = *start;
            row_acc.fill(0);
            for (k, &weight) in weights.iter().enumerate() {
                let src_y = (start + k).min(last_y);
                let row = &pixels[src_y * row_len..(src_y + 1) * row_len];
                for (acc, &px) in row_acc.iter_mut().zip(row.iter()) {
                    *acc += px * weight;
                }
            }
            result.extend(row_acc.iter().map(|&sum| (sum >> shift) as u8));
        }
    }
    Ok(result)
}

pub fn smooth_scale(
    pixels: &[u8],
    source_width: usize,
    source_height: usize,
    channels: usize,
    width: usize,
    height: usize,
) -> Result<Vec<u8>> {
    scale(
        pixels,
        (source_width, source_height),
        channels,
        (width, height),
        channels,
    )
}

pub(super) fn smooth_scale_rgb(
    pixels: &[u8],
    source: (usize, usize),
    channels: usize,
    target: (usize, usize),
) -> Result<Vec<u8>> {
    scale(pixels, source, channels, target, 3)
}

fn scale(
    pixels: &[u8],
    source: (usize, usize),
    channels: usize,
    target: (usize, usize),
    out_channels: usize,
) -> Result<Vec<u8>> {
    let (sw, sh) = source;
    let (w, h) = target;
    if !matches!(channels, 1..=4)
        || (channels != out_channels && channels != 1)
        || [sw, sh, w, h]
            .into_iter()
            .any(|n| !(1..=10000).contains(&n))
        || sw * sh * channels != pixels.len()
    {
        return Err(ExportError::Image);
    }
    let (x_up, y_up) = (w >= sw, h >= sh);
    let (horizontal, first_shift, second_shift) = match (x_up, y_up) {
        (false, false) => (true, 4, 24),
        (true, false) => (false, 0, 22),
        (false, true) => (true, 0, 22),
        (true, true) => (false, 8, 8),
    };
    let interpolate = |source, target, up| {
        if up {
            up_taps(source, target)
        } else {
            down_taps(source, target)
        }
    };
    let (inter_w, inter_h) = if horizontal { (w, sh) } else { (sw, h) };
    // Widen only one intermediate. Sample input bytes and write final bytes directly.
    let working = (inter_w as u64 * inter_h as u64 * 8 + w as u64 * h as u64) * out_channels as u64
        + pixels.len() as u64
        + ((sw + sh + w + h) * 128) as u64;
    if working > 400 * 1024 * 1024 {
        return Err(ExportError::Image);
    }
    let xt = interpolate(sw, w, x_up)?;
    let yt = interpolate(sh, h, y_up)?;
    let (first, second) = if horizontal { (&xt, &yt) } else { (&yt, &xt) };
    let intermediate = axis_u8(
        pixels,
        source,
        channels,
        out_channels,
        first,
        horizontal,
        first_shift,
    )?;
    axis_i64(
        &intermediate,
        (inter_w, inter_h),
        out_channels,
        second,
        !horizontal,
        second_shift,
    )
}
