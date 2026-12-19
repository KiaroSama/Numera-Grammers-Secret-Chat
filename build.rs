#![forbid(unsafe_code)]

use grammers_tl_gen::{Config, Outputs, generate_rust_code};
use grammers_tl_parser::parse_tl_file;
use std::io::Write;
use std::{
    collections::HashMap,
    env, fs, io,
    path::{Path, PathBuf},
};

const ICON_PATH: &str = "assets/logo.ico";
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const LANGUAGE_NEUTRAL: u16 = 0;

struct IconImage {
    width: u8,
    height: u8,
    colors: u8,
    planes: u16,
    bits: u16,
    bytes: Vec<u8>,
}

fn invalid_icon(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn read_u16_le(bytes: &[u8], at: usize) -> io::Result<u16> {
    bytes
        .get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| invalid_icon("Truncated icon directory"))
}

fn read_u32_le(bytes: &[u8], at: usize) -> io::Result<u32> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| invalid_icon("Truncated icon directory"))
}

fn parse_ico(ico: &[u8]) -> io::Result<Vec<IconImage>> {
    if read_u16_le(ico, 0)? != 0 || read_u16_le(ico, 2)? != 1 {
        return Err(invalid_icon("Logo icon is not a valid ICO directory"));
    }
    let count = usize::from(read_u16_le(ico, 4)?);
    if count == 0 || count > 32 {
        return Err(invalid_icon("Logo icon image count is outside bounds"));
    }
    (0..count)
        .map(|index| {
            let entry = 6 + index * 16;
            let size = read_u32_le(ico, entry + 8)? as usize;
            let offset = read_u32_le(ico, entry + 12)? as usize;
            let end = offset
                .checked_add(size)
                .ok_or_else(|| invalid_icon("Icon image offset overflow"))?;
            let bytes = ico
                .get(offset..end)
                .ok_or_else(|| invalid_icon("Logo icon image escapes file"))?
                .to_vec();
            Ok(IconImage {
                width: ico[entry],
                height: ico[entry + 1],
                colors: ico[entry + 2],
                planes: read_u16_le(ico, entry + 4)?,
                bits: read_u16_le(ico, entry + 6)?,
                bytes,
            })
        })
        .collect()
}

/// Emits one Win32 RESOURCEHEADER with ordinal type/name and DWORD-aligned payload.
fn push_resource(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&[0xff, 0xff]);
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&[0xff, 0xff]);
    out.extend_from_slice(&name.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&LANGUAGE_NEUTRAL.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn compile_icon_res(ico: &[u8]) -> io::Result<Vec<u8>> {
    let images = parse_ico(ico)?;
    let mut out = Vec::new();
    // Leading null entry identifies a 32-bit Win32 .res file.
    push_resource(&mut out, 0, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&(images.len() as u16).to_le_bytes());
    for (index, image) in images.iter().enumerate() {
        let id = index as u16 + 1;
        push_resource(&mut out, RT_ICON, id, 0x1010, &image.bytes);
        group.extend_from_slice(&[image.width, image.height, image.colors, 0]);
        group.extend_from_slice(&image.planes.to_le_bytes());
        group.extend_from_slice(&image.bits.to_le_bytes());
        group.extend_from_slice(&(image.bytes.len() as u32).to_le_bytes());
        group.extend_from_slice(&id.to_le_bytes());
    }
    push_resource(&mut out, RT_GROUP_ICON, 1, 0x1030, &group);
    Ok(out)
}

fn embed_windows_icon(directory: &Path) -> io::Result<()> {
    println!("cargo:rerun-if-changed={ICON_PATH}");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" || target_env != "msvc" {
        return Ok(());
    }
    let resource = compile_icon_res(&fs::read(ICON_PATH)?)?;
    let path = directory.join("numera-logo.res");
    fs::write(&path, resource)?;
    println!("cargo:rustc-link-arg-bins={}", path.display());
    Ok(())
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=rust-toolchain.toml");
    let toolchain = fs::read_to_string("rust-toolchain.toml")
        .map_err(|_| io::Error::other("The pinned Rust toolchain file could not be read"))?;
    let channel = toolchain
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            if key.trim() != "channel" {
                return None;
            }
            value.trim().strip_prefix('"')?.strip_suffix('"')
        })
        .filter(|value| {
            value.split('.').count() == 3
                && value
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        })
        .ok_or_else(|| io::Error::other("Invalid pinned Rust toolchain channel"))?;
    println!("cargo:rustc-env=NUMERA_PINNED_RUST={channel}");
    println!(
        "cargo:rustc-env=NUMERA_COMPILE_TARGET={}",
        env::var("TARGET").map_err(io::Error::other)?
    );
    println!("cargo:rerun-if-changed=schema/end-to-end.tl");
    let source = fs::read_to_string("schema/end-to-end.tl")?;
    // Historical constructors share names. Retain their IDs and result families,
    // and suffix only the older Rust names before passing them to the generator.
    let mut counts = HashMap::new();
    for line in source.lines().filter(|l| !l.trim_start().starts_with("//")) {
        if let Some((name, _)) = line.split_once('#') {
            *counts.entry(name.to_owned()).or_insert(0usize) += 1;
        }
    }
    let mut normalized = String::new();
    for line in source.lines() {
        if !line.trim_start().starts_with("//")
            && let Some((name, rest)) = line.split_once('#')
            && let Some(count) = counts.get_mut(name)
        {
            *count -= 1;
            if *count > 0 {
                let id = rest
                    .split_whitespace()
                    .next()
                    .ok_or_else(|| io::Error::other("Invalid schema ID"))?;
                normalized.push_str(&format!("{name}_legacy{id}#{rest}\n"));
                continue;
            }
        }
        normalized.push_str(line);
        normalized.push('\n');
    }
    let definitions = parse_tl_file(&normalized)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| io::Error::other("The secret schema could not be parsed"))?;
    let directory =
        PathBuf::from(env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("Missing OUT_DIR"))?);
    let mut outputs = Outputs {
        common: fs::File::create(directory.join("secret_common.rs"))?,
        types: fs::File::create(directory.join("secret_types.rs"))?,
        functions: fs::File::create(directory.join("secret_functions.rs"))?,
        enums: fs::File::create(directory.join("secret_enums.rs"))?,
    };
    for output in [
        &mut outputs.common,
        &mut outputs.types,
        &mut outputs.functions,
        &mut outputs.enums,
    ] {
        writeln!(
            output,
            "// Generated from schema/end-to-end.tl; do not edit."
        )?;
    }
    // Generated Debug is disabled because media constructors contain file keys.
    // Secret Chat negotiation stops at 144; the bundled schema also includes
    // end-to-end data families which do not change this manager's capability.
    generate_rust_code(
        &mut outputs,
        &definitions,
        144,
        &Config {
            gen_name_for_id: true,
            impl_debug: false,
            ..Default::default()
        },
    )?;
    outputs.flush()?;
    if env::var_os("CARGO_FEATURE_TOOLS").is_some() {
        bundle_sdk(&directory)?;
        embed_windows_icon(&directory)?;
    }
    Ok(())
}

// Developer tool artifacts must retain their complete inputs after the build
// checkout disappears. Paths are source-relative and files are compile-time bytes.
fn bundle_sdk(output: &Path) -> io::Result<()> {
    let root = Path::new("vendor/grammers");
    let mut files = Vec::new();
    for name in ["grammers-session", "grammers-mtsender", "grammers-client"] {
        sdk_files(&root.join(name), &mut files)?;
    }
    for name in ["README.md", "upstream-hashes.json", "local-patches.json"] {
        files.push(root.join(name));
    }
    files.sort();
    let mut generated = String::from(
        "// Generated bundled SDK input table; do not edit.\nconst SDK_FILES: &[(&str, &[u8])] = &[\n",
    );
    for file in files {
        println!("cargo:rerun-if-changed={}", file.display());
        let relative = file.strip_prefix(root).map_err(io::Error::other)?;
        let relative = relative
            .to_str()
            .ok_or_else(|| io::Error::other("SDK path is not UTF-8"))?
            .replace('\\', "/");
        generated.push_str(&format!("({relative:?}, include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/vendor/grammers/\", {relative:?}))),\n"));
    }
    generated.push_str("];\n");
    fs::write(output.join("bundled_sdk.rs"), generated)
}
fn sdk_files(directory: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    if fs::symlink_metadata(directory)?.file_type().is_symlink() {
        return Err(io::Error::other("SDK input cannot be a symbolic link"));
    }
    println!("cargo:rerun-if-changed={}", directory.display());
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" || name == ".ai" || name == "target" {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return Err(io::Error::other("SDK input cannot be a symbolic link"));
        }
        if kind.is_dir() {
            sdk_files(&entry.path(), files)?;
        } else if matches!(
            entry.path().extension().and_then(|part| part.to_str()),
            Some("rs" | "toml" | "md" | "tl")
        ) || matches!(name.to_str(), Some("LICENSE-MIT" | "LICENSE-APACHE"))
        {
            files.push(entry.path());
        }
    }
    Ok(())
}
