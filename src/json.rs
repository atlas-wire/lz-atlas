#![forbid(unsafe_code)]
use core::fmt;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonError {
    UnexpectedEof,
    UnexpectedByte { pos: usize, byte: u8 },
    TrailingBytes { pos: usize },
    InvalidNumber { pos: usize },
    NonFiniteConstant { pos: usize },
    InvalidEscape { pos: usize },
    InvalidUnicodeEscape { pos: usize },
    UnescapedControlChar { pos: usize, byte: u8 },
    InvalidUtf8,
    MaxDepthExceeded,
    TypeMismatch(&'static str),
    DuplicateKey,
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEof => write!(f, "unexpected end of JSON input"),
            Self::UnexpectedByte { pos, byte } => {
                write!(f, "unexpected JSON byte 0x{:02x} at offset {}", byte, pos)
            }
            Self::TrailingBytes { pos } => write!(f, "trailing non-whitespace bytes at {}", pos),
            Self::InvalidNumber { pos } => write!(f, "invalid RFC 8259 number at {}", pos),
            Self::NonFiniteConstant { pos } => {
                write!(f, "forbidden non-finite constant (NaN/Infinity) at {}", pos)
            }
            Self::InvalidEscape { pos } => write!(f, "invalid string escape at {}", pos),
            Self::InvalidUnicodeEscape { pos } => write!(f, "invalid \\uXXXX escape at {}", pos),
            Self::UnescapedControlChar { pos, byte } => {
                write!(f, "unescaped control byte 0x{:02x} at {}", byte, pos)
            }
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 in JSON payload"),
            Self::MaxDepthExceeded => write!(f, "JSON nesting exceeded maximum depth (64)"),
            Self::TypeMismatch(msg) => write!(f, "JSON type mismatch: {}", msg),
            Self::DuplicateKey => write!(f, "duplicate JSON object key"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonVal {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(BTreeMap<String, JsonVal>),
}

impl JsonVal {
    #[inline]
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    #[inline]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    #[inline]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_text_or_num(&self) -> Option<&str> {
        match self {
            Self::Str(s) | Self::Num(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Num(s) => s.parse::<u64>().ok(),
            Self::Str(s) => s.parse().ok(),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Num(s) | Self::Str(s) => s.parse::<i64>().ok(),
            _ => None,
        }
    }

    pub fn as_arr(&self) -> Option<&[JsonVal]> {
        match self {
            Self::Arr(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_obj(&self) -> Option<&BTreeMap<String, JsonVal>> {
        match self {
            Self::Obj(m) => Some(m),
            _ => None,
        }
    }

    #[inline]
    pub fn get(&self, key: &str) -> Option<&JsonVal> {
        self.as_obj().and_then(|m| m.get(key))
    }

    #[inline]
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(|v| v.as_str())
    }
}

const MAX_DEPTH: usize = 64;

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a [u8]) -> Self {
        Self { src, pos: 0 }
    }

    #[inline]
    fn skip_ws(&mut self) {
        while self.pos < self.src.len() {
            match self.src[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonVal, JsonError> {
        if depth > MAX_DEPTH {
            return Err(JsonError::MaxDepthExceeded);
        }
        self.skip_ws();
        let b = self.peek().ok_or(JsonError::UnexpectedEof)?;
        match b {
            b'n' => self.parse_null(),
            b't' => self.parse_true(),
            b'f' => self.parse_false(),
            b'"' => self.parse_string().map(JsonVal::Str),
            b'[' => self.parse_array(depth + 1),
            b'{' => self.parse_object(depth + 1),
            b'-' | b'0'..=b'9' => {
                if b == b'-' && self.src.get(self.pos + 1) == Some(&b'I') {
                    return Err(JsonError::NonFiniteConstant { pos: self.pos });
                }
                self.parse_number()
            }
            b'N' | b'I' => Err(JsonError::NonFiniteConstant { pos: self.pos }),
            other => Err(JsonError::UnexpectedByte {
                pos: self.pos,
                byte: other,
            }),
        }
    }

    fn parse_null(&mut self) -> Result<JsonVal, JsonError> {
        if self.src.get(self.pos..self.pos + 4) == Some(b"null") {
            self.pos += 4;
            Ok(JsonVal::Null)
        } else {
            Err(JsonError::UnexpectedByte {
                pos: self.pos,
                byte: self.src[self.pos],
            })
        }
    }

    fn parse_true(&mut self) -> Result<JsonVal, JsonError> {
        if self.src.get(self.pos..self.pos + 4) == Some(b"true") {
            self.pos += 4;
            Ok(JsonVal::Bool(true))
        } else {
            Err(JsonError::UnexpectedByte {
                pos: self.pos,
                byte: self.src[self.pos],
            })
        }
    }

    fn parse_false(&mut self) -> Result<JsonVal, JsonError> {
        if self.src.get(self.pos..self.pos + 5) == Some(b"false") {
            self.pos += 5;
            Ok(JsonVal::Bool(false))
        } else {
            Err(JsonError::UnexpectedByte {
                pos: self.pos,
                byte: self.src[self.pos],
            })
        }
    }

    fn parse_number(&mut self) -> Result<JsonVal, JsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(JsonError::InvalidNumber { pos: start });
                }
            }
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(JsonError::InvalidNumber { pos: start }),
        }

        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(JsonError::InvalidNumber { pos: start });
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }

        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(JsonError::InvalidNumber { pos: start });
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }

        let raw =
            core::str::from_utf8(&self.src[start..self.pos]).map_err(|_| JsonError::InvalidUtf8)?;
        Ok(JsonVal::Num(String::from(raw)))
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonError> {
        let pos = self.pos;
        if self.pos + 4 > self.src.len() {
            return Err(JsonError::InvalidUnicodeEscape { pos });
        }
        let mut val = 0u16;
        for _ in 0..4 {
            let b = self.src[self.pos];
            self.pos += 1;
            let nib = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err(JsonError::InvalidUnicodeEscape { pos }),
            };
            val = (val << 4) | nib;
        }
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        self.pos += 1;
        let fast_start = self.pos;
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            if b == b'"' {
                let s = core::str::from_utf8(&self.src[fast_start..self.pos])
                    .map_err(|_| JsonError::InvalidUtf8)?;
                self.pos += 1;
                return Ok(String::from(s));
            }
            if b == b'\\' || b < 0x20 {
                break;
            }
            self.pos += 1;
        }

        let mut out = String::from(
            core::str::from_utf8(&self.src[fast_start..self.pos])
                .map_err(|_| JsonError::InvalidUtf8)?,
        );

        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b < 0x20 {
                return Err(JsonError::UnescapedControlChar {
                    pos: self.pos,
                    byte: b,
                });
            }
            if b == b'\\' {
                let esc_pos = self.pos;
                self.pos += 1;
                let esc = self.peek().ok_or(JsonError::UnexpectedEof)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let u1 = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&u1) {
                            if self.src.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err(JsonError::InvalidUnicodeEscape { pos: esc_pos });
                            }
                            self.pos += 2;
                            let u2 = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&u2) {
                                return Err(JsonError::InvalidUnicodeEscape { pos: esc_pos });
                            }
                            let codepoint =
                                0x10000 + (((u1 as u32 - 0xD800) << 10) | (u2 as u32 - 0xDC00));
                            let ch = char::from_u32(codepoint)
                                .ok_or(JsonError::InvalidUnicodeEscape { pos: esc_pos })?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&u1) {
                            return Err(JsonError::InvalidUnicodeEscape { pos: esc_pos });
                        } else {
                            let ch = char::from_u32(u1 as u32)
                                .ok_or(JsonError::InvalidUnicodeEscape { pos: esc_pos })?;
                            out.push(ch);
                        }
                    }
                    _ => return Err(JsonError::InvalidEscape { pos: esc_pos }),
                }
            } else {
                let ch_start = self.pos;
                self.pos += 1;
                while self.pos < self.src.len() && (self.src[self.pos] & 0b1100_0000) == 0b1000_0000
                {
                    self.pos += 1;
                }
                let piece = core::str::from_utf8(&self.src[ch_start..self.pos])
                    .map_err(|_| JsonError::InvalidUtf8)?;
                out.push_str(piece);
            }
        }
        Err(JsonError::UnexpectedEof)
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonVal, JsonError> {
        self.pos += 1;
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Arr(items));
        }
        loop {
            let v = self.parse_value(depth)?;
            items.push(v);
            self.skip_ws();
            match self.peek().ok_or(JsonError::UnexpectedEof)? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(items));
                }
                other => {
                    return Err(JsonError::UnexpectedByte {
                        pos: self.pos,
                        byte: other,
                    });
                }
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonVal, JsonError> {
        self.pos += 1;
        self.skip_ws();
        let mut map = BTreeMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Obj(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                let b = self.peek().ok_or(JsonError::UnexpectedEof)?;
                return Err(JsonError::UnexpectedByte {
                    pos: self.pos,
                    byte: b,
                });
            }
            let key = self.parse_string()?;
            self.skip_ws();
            match self.peek().ok_or(JsonError::UnexpectedEof)? {
                b':' => self.pos += 1,
                other => {
                    return Err(JsonError::UnexpectedByte {
                        pos: self.pos,
                        byte: other,
                    });
                }
            }
            let val = self.parse_value(depth)?;
            if map.insert(key, val).is_some() {
                return Err(JsonError::DuplicateKey);
            }
            self.skip_ws();
            match self.peek().ok_or(JsonError::UnexpectedEof)? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(map));
                }
                other => {
                    return Err(JsonError::UnexpectedByte {
                        pos: self.pos,
                        byte: other,
                    });
                }
            }
        }
    }
}

pub fn loads_strict_bytes(bytes: &[u8]) -> Result<JsonVal, JsonError> {
    let _ = core::str::from_utf8(bytes).map_err(|_| JsonError::InvalidUtf8)?;
    let mut p = Parser::new(bytes);
    let val = p.parse_value(0)?;
    p.skip_ws();
    if p.pos != bytes.len() {
        return Err(JsonError::TrailingBytes { pos: p.pos });
    }
    Ok(val)
}

#[inline]
pub fn loads_strict(text: &str) -> Result<JsonVal, JsonError> {
    loads_strict_bytes(text.as_bytes())
}

pub fn write_escaped_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn write_json_val(out: &mut String, val: &JsonVal) {
    match val {
        JsonVal::Null => out.push_str("null"),
        JsonVal::Bool(true) => out.push_str("true"),
        JsonVal::Bool(false) => out.push_str("false"),
        JsonVal::Num(n) => out.push_str(n),
        JsonVal::Str(s) => write_escaped_json_str(out, s),
        JsonVal::Arr(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json_val(out, item);
            }
            out.push(']');
        }
        JsonVal::Obj(map) => {
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_escaped_json_str(out, k);
                out.push(':');
                write_json_val(out, v);
            }
            out.push('}');
        }
    }
}

pub fn dumps_strict(val: &JsonVal) -> String {
    let mut out = String::with_capacity(128);
    write_json_val(&mut out, val);
    out
}

#[inline]
pub fn json_obj(entries: impl IntoIterator<Item = (&'static str, JsonVal)>) -> JsonVal {
    let mut map = BTreeMap::new();
    for (k, v) in entries {
        map.insert(String::from(k), v);
    }
    JsonVal::Obj(map)
}

#[inline]
pub fn json_str(s: impl Into<String>) -> JsonVal {
    JsonVal::Str(s.into())
}

#[inline]
pub fn json_u64(v: u64) -> JsonVal {
    JsonVal::Num(v.to_string())
}

#[inline]
pub fn json_i64(v: i64) -> JsonVal {
    JsonVal::Num(v.to_string())
}

impl core::error::Error for JsonError {}
pub use {
    JsonVal as J, dumps_strict as dump, json_obj as obj, json_str as string, json_u64 as num,
};
pub fn parse(s: &str) -> crate::Result<J> {
    loads_strict(s).map_err(|e| e.to_string())
}
impl JsonVal {
    pub fn field(&self, k: &str) -> crate::Result<&Self> {
        self.get(k).ok_or_else(|| format!("missing {k}"))
    }
    pub fn text(&self, k: &str) -> crate::Result<&str> {
        self.get_str(k).ok_or_else(|| format!("invalid {k}"))
    }
    pub fn number(&self, k: &str) -> crate::Result<u64> {
        self.field(k)?
            .as_u64()
            .ok_or_else(|| format!("invalid {k}"))
    }
    pub fn array(&self) -> crate::Result<&[Self]> {
        self.as_arr().ok_or_else(|| "expected array".into())
    }
}
