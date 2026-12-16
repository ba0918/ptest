//! 本体と php ワーカーの間でやり取りする値の、バイト列での表し方。
//!
//! 値は PHP の `serialize()` の形式のうち、null、真偽値、整数、文字列、配列だけを使う。文字列は
//! 任意のバイト列を運べ、php 側は組み込みの `serialize()` と `unserialize()` で読み書きできる。
//! 1つのメッセージは、内容の長さ(4バイト、ビッグエンディアン)の後に内容を続けた形で送る。

use std::io::{self, Read, Write};

/// やり取りする値。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Str(Vec<u8>),
    /// PHP の配列。書いた順。
    Array(Vec<(Key, Value)>),
}

/// 配列のキー。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Int(i64),
    Str(Vec<u8>),
}

/// 読めない内容だった。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError {
    /// 読めなかった位置(内容の先頭からのバイト数)。
    pub offset: usize,
}

impl Value {
    /// 文字列のキーを持つ配列を作る。
    pub fn map(entries: Vec<(&str, Value)>) -> Value {
        Value::Array(
            entries
                .into_iter()
                .map(|(k, v)| (Key::Str(k.as_bytes().to_vec()), v))
                .collect(),
        )
    }

    /// 0 から始まる整数のキーを持つ配列を作る。
    pub fn list(items: Vec<Value>) -> Value {
        Value::Array(
            items
                .into_iter()
                .zip(0..)
                .map(|(v, i)| (Key::Int(i), v))
                .collect(),
        )
    }

    pub fn str(text: impl AsRef<[u8]>) -> Value {
        Value::Str(text.as_ref().to_vec())
    }

    /// 配列の、文字列のキー `key` の値。
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Array(entries) => entries.iter().find_map(|(k, v)| match k {
                Key::Str(name) if name == key.as_bytes() => Some(v),
                Key::Str(_) | Key::Int(_) => None,
            }),
            Value::Null | Value::Bool(_) | Value::Int(_) | Value::Str(_) => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Str(bytes) => Some(bytes),
            Value::Null | Value::Bool(_) | Value::Int(_) | Value::Array(_) => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(value) => Some(*value),
            Value::Null | Value::Bool(_) | Value::Str(_) | Value::Array(_) => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(value) => Some(*value),
            Value::Null | Value::Int(_) | Value::Str(_) | Value::Array(_) => None,
        }
    }

    /// 配列の値。書いた順。
    pub fn items(&self) -> Option<impl Iterator<Item = &Value>> {
        match self {
            Value::Array(entries) => Some(entries.iter().map(|(_, v)| v)),
            Value::Null | Value::Bool(_) | Value::Int(_) | Value::Str(_) => None,
        }
    }

    /// `serialize()` の形式のバイト列にする。
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Value::Null => out.extend_from_slice(b"N;"),
            Value::Bool(value) => out.extend_from_slice(if *value { b"b:1;" } else { b"b:0;" }),
            Value::Int(value) => out.extend_from_slice(format!("i:{value};").as_bytes()),
            Value::Str(bytes) => write_str(bytes, out),
            Value::Array(entries) => {
                out.extend_from_slice(format!("a:{}:{{", entries.len()).as_bytes());
                for (key, value) in entries {
                    match key {
                        Key::Int(index) => out.extend_from_slice(format!("i:{index};").as_bytes()),
                        Key::Str(name) => write_str(name, out),
                    }
                    value.write(out);
                }
                out.push(b'}');
            }
        }
    }

    /// `serialize()` の形式のバイト列を読む。後ろに余りがあれば読めない内容とする。
    pub fn decode(bytes: &[u8]) -> Result<Value, DecodeError> {
        let mut reader = Reader { bytes, offset: 0 };
        let value = reader.value(0)?;
        if reader.offset == bytes.len() {
            Ok(value)
        } else {
            Err(reader.error())
        }
    }
}

fn write_str(bytes: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(format!("s:{}:\"", bytes.len()).as_bytes());
    out.extend_from_slice(bytes);
    out.extend_from_slice(b"\";");
}

/// 入れ子の上限。php 側が送る値はこれより浅い。
const MAX_DEPTH: usize = 64;

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl Reader<'_> {
    fn error(&self) -> DecodeError {
        DecodeError {
            offset: self.offset,
        }
    }

    fn expect(&mut self, expected: &[u8]) -> Result<(), DecodeError> {
        if self.bytes[self.offset..].starts_with(expected) {
            self.offset += expected.len();
            Ok(())
        } else {
            Err(self.error())
        }
    }

    /// `terminator` までの整数を読む。
    fn integer(&mut self, terminator: u8) -> Result<i64, DecodeError> {
        let rest = &self.bytes[self.offset..];
        let end = rest
            .iter()
            .position(|&b| b == terminator)
            .ok_or_else(|| self.error())?;
        let value = std::str::from_utf8(&rest[..end])
            .ok()
            .and_then(|text| text.parse().ok())
            .ok_or_else(|| self.error())?;
        self.offset += end + 1;
        Ok(value)
    }

    fn string(&mut self) -> Result<Vec<u8>, DecodeError> {
        let length = usize::try_from(self.integer(b':')?).map_err(|_| self.error())?;
        self.expect(b"\"")?;
        let end = self
            .offset
            .checked_add(length)
            .filter(|&end| end <= self.bytes.len())
            .ok_or_else(|| self.error())?;
        let bytes = self.bytes[self.offset..end].to_vec();
        self.offset = end;
        self.expect(b"\";")?;
        Ok(bytes)
    }

    fn value(&mut self, depth: usize) -> Result<Value, DecodeError> {
        let tag = self.bytes.get(self.offset..self.offset + 2);
        match tag {
            Some(b"N;") => {
                self.offset += 2;
                Ok(Value::Null)
            }
            Some(b"b:") => {
                self.offset += 2;
                match self.integer(b';')? {
                    0 => Ok(Value::Bool(false)),
                    1 => Ok(Value::Bool(true)),
                    _ => Err(self.error()),
                }
            }
            Some(b"i:") => {
                self.offset += 2;
                self.integer(b';').map(Value::Int)
            }
            Some(b"s:") => {
                self.offset += 2;
                self.string().map(Value::Str)
            }
            Some(b"a:") if depth < MAX_DEPTH => {
                self.offset += 2;
                let count = usize::try_from(self.integer(b':')?).map_err(|_| self.error())?;
                self.expect(b"{")?;
                let mut entries = Vec::new();
                for _ in 0..count {
                    let key = match self.value(depth + 1)? {
                        Value::Int(index) => Key::Int(index),
                        Value::Str(name) => Key::Str(name),
                        Value::Null | Value::Bool(_) | Value::Array(_) => {
                            return Err(self.error());
                        }
                    };
                    entries.push((key, self.value(depth + 1)?));
                }
                self.expect(b"}")?;
                Ok(Value::Array(entries))
            }
            _ => Err(self.error()),
        }
    }
}

/// メッセージを1つ書く。
pub fn write_message(out: &mut impl Write, value: &Value) -> io::Result<()> {
    let body = value.encode();
    let length = u32::try_from(body.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "message too large"))?;
    out.write_all(&length.to_be_bytes())?;
    out.write_all(&body)?;
    out.flush()
}

/// メッセージを1つ読む。相手が閉じていれば `Ok(None)`。
pub fn read_message(input: &mut impl Read) -> io::Result<Option<Value>> {
    let mut length = [0; 4];
    match input.read_exact(&mut length) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = u32::from_be_bytes(length);
    let invalid = |reason: &str| io::Error::new(io::ErrorKind::InvalidData, reason.to_owned());
    let body_length = usize::try_from(length & !(HITS_FOLLOW | LATE_FOLLOW))
        .map_err(|_| invalid("unsupported length"))?;
    if body_length > MAX_BODY {
        return Err(invalid("payload too long"));
    }
    let mut body = vec![0; body_length];
    input.read_exact(&mut body)?;
    let mut value =
        Value::decode(&body).map_err(|e| invalid(&format!("unreadable payload: {e:?}")))?;
    // 最上位のビットが立っていれば、内容の後に通過記録が、長さの付いたかたまりの並びで続き、長さ 0 で終わる。
    // 2番目のビットも立っていれば、その後に、後で決まった分岐の側が同じ形で続く
    if length & HITS_FOLLOW != 0 {
        let hits = read_pieces(input, MAX_HITS_PIECE, 4)
            .map_err(|e| with_reason(e, "invalid coverage block length"))?;
        let late = if length & LATE_FOLLOW != 0 {
            Some(
                read_pieces(input, MAX_LATE_PIECE, LATE_SIZE)
                    .map_err(|e| with_reason(e, "invalid deferred branch block length"))?,
            )
        } else {
            None
        };
        let Value::Array(entries) = &mut value else {
            return Err(invalid("payload with coverage is not an array"));
        };
        entries.push((Key::Str(b"hits".to_vec()), Value::Str(hits)));
        if let Some(late) = late {
            entries.push((Key::Str(b"late".to_vec()), Value::Str(late)));
        }
    } else if length & LATE_FOLLOW != 0 {
        return Err(invalid(
            "deferred branches follow a payload without coverage",
        ));
    }
    Ok(Some(value))
}

/// 長さの付いたかたまりの並びを、長さ 0 まで読んでつなげる。かたまりの長さは `max` 以下の `unit` の倍数。
/// 長さが正しくなければ、種類が `InvalidData` のエラー。
fn read_pieces(input: &mut impl Read, max: usize, unit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        let mut piece = [0; 4];
        input.read_exact(&mut piece)?;
        let piece = usize::try_from(u32::from_be_bytes(piece))
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, ""))?;
        if piece == 0 {
            return Ok(bytes);
        }
        if piece > max || piece % unit != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, ""));
        }
        let start = bytes.len();
        bytes.resize(start + piece, 0);
        input.read_exact(&mut bytes[start..])?;
    }
}

/// 長さが正しくないことのエラー `error` に、説明 `reason` を付ける(読み込みのエラーはそのまま)。
fn with_reason(error: io::Error, reason: &str) -> io::Error {
    if error.kind() == io::ErrorKind::InvalidData {
        io::Error::new(io::ErrorKind::InvalidData, reason.to_owned())
    } else {
        error
    }
}

/// 本体に送る内容の長さの、通過記録が後ろに続くことを示すビット。
const HITS_FOLLOW: u32 = 0x8000_0000;

/// 本体に送る内容の長さの、通過記録の後ろに、後で決まった分岐の側が続くことを示すビット。
const LATE_FOLLOW: u32 = 0x4000_0000;

/// 通過記録のかたまりの長さの上限(ワーカーは 64 KiB ずつ送る)。
const MAX_HITS_PIECE: usize = 65536;

/// 後で決まった分岐の側1つの大きさ: テストの番号(8バイト)とキー(4バイト)。リトルエンディアン。
pub const LATE_SIZE: usize = 12;

/// 後で決まった分岐の側のかたまりの長さの上限(拡張は 4 KiB までずつ渡す)。
const MAX_LATE_PIECE: usize = 4096;

/// 内容の長さの上限。これより長いものは、やり取りが崩れたものとして扱う(読み込みを待ち続けないように)。
const MAX_BODY: usize = 256 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piece_of_hits_that_is_too_long_or_not_of_whole_keys_is_invalid() {
        let body = b"a:1:{s:4:\"type\";s:6:\"result\";}";
        for piece in [65540u32, 6] {
            let mut frame = (body.len() as u32 | HITS_FOLLOW).to_be_bytes().to_vec();
            frame.extend_from_slice(body);
            frame.extend_from_slice(&piece.to_be_bytes());

            let error = read_message(&mut frame.as_slice()).unwrap_err();

            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{piece}");
        }
    }

    #[test]
    fn hits_written_after_the_content_are_read_into_it() {
        let body = b"a:1:{s:4:\"type\";s:6:\"result\";}";
        let mut frame = (body.len() as u32 | HITS_FOLLOW).to_be_bytes().to_vec();
        frame.extend_from_slice(body);
        frame.extend_from_slice(&4u32.to_be_bytes());
        frame.extend_from_slice(b"abcd");
        frame.extend_from_slice(&8u32.to_be_bytes());
        frame.extend_from_slice(b"efghijkl");
        frame.extend_from_slice(&0u32.to_be_bytes());
        frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
        frame.extend_from_slice(body);
        let mut input = frame.as_slice();

        let first = read_message(&mut input).unwrap().unwrap();
        let second = read_message(&mut input).unwrap().unwrap();

        assert_eq!(first.get("type"), Some(&Value::str("result")));
        assert_eq!(first.get("hits"), Some(&Value::str("abcdefghijkl")));
        assert_eq!(second.get("hits"), None);
        assert!(input.is_empty());
    }

    #[test]
    fn decodes_what_php_serialize_writes() {
        let bytes = b"a:4:{s:4:\"type\";s:4:\"test\";i:0;b:1;s:1:\"n\";N;s:3:\"neg\";i:-12;}";

        let value = Value::decode(bytes).unwrap();

        assert_eq!(value.get("type"), Some(&Value::str("test")));
        assert_eq!(value.get("n"), Some(&Value::Null));
        assert_eq!(value.get("neg").and_then(Value::as_int), Some(-12));
        let Value::Array(entries) = &value else {
            panic!("{value:?}");
        };
        assert_eq!(entries[1], (Key::Int(0), Value::Bool(true)));
    }

    #[test]
    fn strings_carry_any_bytes_including_quotes_and_invalid_utf8() {
        let value = Value::list(vec![Value::str(b"a\";b\xE9\0}"), Value::str("")]);

        let decoded = Value::decode(&value.encode()).unwrap();

        assert_eq!(decoded, value);
    }

    #[test]
    fn nested_arrays_round_trip() {
        let value = Value::map(vec![
            ("list", Value::list(vec![Value::Int(1), Value::Null])),
            ("inner", Value::map(vec![("x", Value::Bool(false))])),
        ]);

        assert_eq!(Value::decode(&value.encode()).unwrap(), value);
    }

    #[test]
    fn truncated_or_trailing_input_is_an_error() {
        assert!(Value::decode(b"s:5:\"abc\";").is_err());
        assert!(Value::decode(b"i:1;i:2;").is_err());
        assert!(Value::decode(b"a:1:{i:0;").is_err());
        assert!(Value::decode(b"d:0.5;").is_err());
    }

    #[test]
    fn messages_are_framed_by_their_length() {
        let mut buffer = Vec::new();
        write_message(&mut buffer, &Value::Int(7)).unwrap();
        write_message(&mut buffer, &Value::str("x")).unwrap();
        let mut input = buffer.as_slice();

        assert_eq!(read_message(&mut input).unwrap(), Some(Value::Int(7)));
        assert_eq!(read_message(&mut input).unwrap(), Some(Value::str("x")));
        assert_eq!(read_message(&mut input).unwrap(), None);
    }
}
