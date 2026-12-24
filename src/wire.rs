//! Bounded validation before grammers deserialization. In particular, grammers'
//! general-purpose String decoder replaces invalid UTF-8; secret chats refuse it.
use crate::{
    crypto::MAX_FRAME_LENGTH,
    error::{Error, Result},
};
use std::sync::OnceLock;
pub const MAX_NESTING: usize = 64;
const MAX_FLAG_SLOTS: usize = 4;

/// Non-secret failure context emitted when a frame fails TL validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireDiagnostic {
    pub family: String,
    pub constructor_id: Option<u32>,
}

impl WireDiagnostic {
    fn at(family: &str, constructor_id: Option<u32>) -> Self {
        Self {
            family: family.to_owned(),
            constructor_id,
        }
    }
}

enum FieldKind {
    Int,
    Flags(u8),
    LongOrDouble,
    Bytes,
    Str,
    True,
    Bool,
    Vector(Box<FieldKind>),
    Object(&'static str),
}

impl FieldKind {
    fn family(&self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Flags(_) => "#",
            Self::LongOrDouble => "long",
            Self::Bytes => "bytes",
            Self::Str => "string",
            Self::True => "true",
            Self::Bool => "Bool",
            Self::Vector(_) => "Vector",
            Self::Object(name) => name,
        }
    }

    fn parse(ty: &'static str) -> Self {
        match ty {
            "int" => Self::Int,
            "long" | "double" => Self::LongOrDouble,
            "bytes" => Self::Bytes,
            "string" => Self::Str,
            "true" => Self::True,
            "Bool" => Self::Bool,
            _ => {
                if let Some(inner) = ty.strip_prefix("Vector<").and_then(|s| s.strip_suffix('>')) {
                    Self::Vector(Box::new(Self::parse(inner)))
                } else {
                    Self::Object(ty)
                }
            }
        }
    }
}

struct FieldSpec {
    kind: FieldKind,
    cond: Option<(u8, u32)>,
}

struct Definition {
    id: u32,
    family: &'static str,
    fields: Vec<FieldSpec>,
}

// Sorted by constructor ID for allocation-free binary search over static TL slices.
fn definitions() -> &'static [Definition] {
    static DEFINITIONS: OnceLock<Vec<Definition>> = OnceLock::new();
    DEFINITIONS.get_or_init(|| {
        let mut defs: Vec<Definition> = include_str!("../schema/end-to-end.tl")
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                if line.starts_with("//") || !line.ends_with(';') {
                    return None;
                }
                let (body, family) = line.trim_end_matches(';').split_once(" = ")?;
                let mut words = body.split_whitespace();
                let (_, id) = words.next()?.split_once('#')?;
                let id = u32::from_str_radix(id, 16).ok()?;
                let mut flag_names: [&'static str; MAX_FLAG_SLOTS] = [""; MAX_FLAG_SLOTS];
                let mut flag_count = 0usize;
                let mut fields = Vec::new();
                for word in words {
                    let (name, ty) = word.split_once(':')?;
                    if ty == "#" {
                        if flag_count >= MAX_FLAG_SLOTS {
                            return None;
                        }
                        let slot = flag_count as u8;
                        flag_names[flag_count] = name;
                        flag_count += 1;
                        fields.push(FieldSpec {
                            kind: FieldKind::Flags(slot),
                            cond: None,
                        });
                    } else if let Some((condition, inner)) = ty.split_once('?') {
                        let (flag, bit) = condition.split_once('.')?;
                        let slot = flag_names[..flag_count].iter().position(|n| *n == flag)? as u8;
                        let bit = bit.parse::<u32>().ok()?;
                        let mask = 1u32.checked_shl(bit)?;
                        fields.push(FieldSpec {
                            kind: FieldKind::parse(inner),
                            cond: Some((slot, mask)),
                        });
                    } else {
                        fields.push(FieldSpec {
                            kind: FieldKind::parse(ty),
                            cond: None,
                        });
                    }
                }
                Some(Definition { id, family, fields })
            })
            .collect();
        defs.sort_unstable_by_key(|def| def.id);
        defs
    })
}

#[inline]
fn lookup(id: u32) -> Option<&'static Definition> {
    let defs = definitions();
    defs.binary_search_by_key(&id, |def| def.id)
        .ok()
        .map(|idx| &defs[idx])
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    objects: usize,
}
impl Reader<'_> {
    #[inline]
    fn take(&mut self, n: usize, family: &str) -> std::result::Result<&[u8], WireDiagnostic> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| WireDiagnostic::at(family, None))?;
        let value = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| WireDiagnostic::at(family, None))?;
        self.pos = end;
        Ok(value)
    }
    #[inline]
    fn number(&mut self, family: &str) -> std::result::Result<u32, WireDiagnostic> {
        Ok(u32::from_le_bytes(
            self.take(4, family)?
                .try_into()
                .map_err(|_| WireDiagnostic::at(family, None))?,
        ))
    }
    fn bytes(&mut self, string: bool, family: &str) -> std::result::Result<(), WireDiagnostic> {
        let first = self.take(1, family)?[0];
        let (len, header) = match first {
            255 => return Err(WireDiagnostic::at(family, None)),
            254 => {
                let bytes = self.take(3, family)?;
                (
                    usize::from(bytes[0])
                        | (usize::from(bytes[1]) << 8)
                        | (usize::from(bytes[2]) << 16),
                    4,
                )
            }
            n => (usize::from(n), 1),
        };
        if header == 4 && len < 254 {
            return Err(WireDiagnostic::at(family, None));
        }
        let data = self.take(len, family)?;
        if string {
            std::str::from_utf8(data).map_err(|_| WireDiagnostic::at(family, None))?;
        }
        self.take((4 - (header + len) % 4) % 4, family)?;
        Ok(())
    }
    fn field(&mut self, kind: &FieldKind, depth: usize) -> std::result::Result<(), WireDiagnostic> {
        if depth > MAX_NESTING {
            return Err(WireDiagnostic::at(kind.family(), None));
        }
        match kind {
            FieldKind::Int | FieldKind::Flags(_) => {
                self.take(4, kind.family())?;
            }
            FieldKind::LongOrDouble => {
                self.take(8, kind.family())?;
            }
            FieldKind::Bytes => self.bytes(false, "bytes")?,
            FieldKind::Str => self.bytes(true, "string")?,
            FieldKind::True => {}
            FieldKind::Bool => {
                let id = self.number("Bool")?;
                if !matches!(id, 0x997275b5 | 0xbc799737) {
                    return Err(WireDiagnostic::at("Bool", Some(id)));
                }
            }
            FieldKind::Vector(inner) => {
                let vec_id = self.number("Vector")?;
                if vec_id != 0x1cb5c415 {
                    return Err(WireDiagnostic::at("Vector", Some(vec_id)));
                }
                let len = self.number("Vector")? as usize;
                if len > (self.bytes.len() - self.pos) / 4 {
                    return Err(WireDiagnostic::at("Vector", None));
                }
                for _ in 0..len {
                    self.field(inner, depth + 1)?;
                }
            }
            FieldKind::Object(family) => {
                self.object(family, depth + 1)?;
            }
        }
        Ok(())
    }
    fn object(&mut self, family: &str, depth: usize) -> std::result::Result<(), WireDiagnostic> {
        self.objects += 1;
        if depth > MAX_NESTING || self.objects > 65536 {
            return Err(WireDiagnostic::at(family, None));
        }
        let id = self.number(family)?;
        let definition = lookup(id).ok_or_else(|| WireDiagnostic::at(family, Some(id)))?;
        if definition.family != family {
            return Err(WireDiagnostic::at(family, Some(id)));
        }
        let mut flags = [0u32; MAX_FLAG_SLOTS];
        for spec in &definition.fields {
            if let FieldKind::Flags(slot) = spec.kind {
                flags[usize::from(slot)] = self.number(family)?;
                continue;
            }
            if let Some((slot, mask)) = spec.cond
                && flags[usize::from(slot)] & mask == 0
            {
                continue;
            }
            self.field(&spec.kind, depth + 1)?;
        }
        Ok(())
    }
}
pub fn validate(bytes: &[u8], family: &str) -> Result<()> {
    validate_at_depth(bytes, family, 0)
}
/// Validate a TL frame and return non-secret family/constructor context on failure.
pub fn validate_with_diagnostic(
    bytes: &[u8],
    family: &str,
) -> std::result::Result<(), WireDiagnostic> {
    if bytes.len() > MAX_FRAME_LENGTH {
        return Err(WireDiagnostic::at(family, None));
    }
    let mut reader = Reader {
        bytes,
        pos: 0,
        objects: 0,
    };
    reader.object(family, 0)?;
    if reader.pos != bytes.len() {
        return Err(WireDiagnostic::at(family, None));
    }
    Ok(())
}
/// Validate an embedded TL root against the caller's remaining nesting budget.
pub fn validate_at_depth(bytes: &[u8], family: &str, depth: usize) -> Result<()> {
    if bytes.len() > MAX_FRAME_LENGTH || depth >= MAX_NESTING {
        return Err(Error::WrapperRejected);
    }
    let mut reader = Reader {
        bytes,
        pos: 0,
        objects: 0,
    };
    reader
        .object(family, depth)
        .map_err(|_| Error::WrapperRejected)?;
    if reader.pos != bytes.len() {
        return Err(Error::WrapperRejected);
    }
    Ok(())
}
pub fn constructor_count() -> usize {
    definitions().len()
}
