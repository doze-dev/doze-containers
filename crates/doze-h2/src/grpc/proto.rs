//! Protocol buffers by field: a message read as its fields in order, each with its number and its value as
//! the wire has it, and fields written back. Enough to change one field of a message and keep every other byte;
//! nothing is known of any schema here.

/// A field's value as the wire has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value<'a> {
    Varint(u64),
    Fixed64([u8; 8]),
    /// Length-delimited: bytes, a string, a nested message, or packed numbers.
    Bytes(&'a [u8]),
    Fixed32([u8; 4]),
}

/// One field of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field<'a> {
    pub number: u32,
    pub value: Value<'a>,
}

/// Bytes that are not a protocol buffer message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed(pub &'static str);

/// Reads a varint from the front of `input`: the value and what follows it.
fn varint(input: &[u8]) -> Result<(u64, &[u8]), Malformed> {
    let mut value: u64 = 0;
    for (i, byte) in input.iter().enumerate().take(10) {
        let bits = u64::from(byte & 0x7f);
        let shift = u32::try_from(i * 7).unwrap_or(63);
        if i == 9 && bits > 1 {
            return Err(Malformed("a varint longer than 64 bits"));
        }
        value |= bits << shift;
        if byte & 0x80 == 0 {
            return Ok((value, input.get(i + 1..).unwrap_or_default()));
        }
    }
    Err(Malformed("a varint that does not end"))
}

/// A message's fields, in the order they come.
///
/// # Errors
/// [`Malformed`]: a field that does not end within the message, a group (wire types 3 and 4, which proto3 has
/// not), or a field number 0.
// fuzz:parser fuzz_grpc
pub fn fields(mut input: &[u8]) -> Result<Vec<Field<'_>>, Malformed> {
    let mut out = Vec::new();
    while !input.is_empty() {
        let (key, rest) = varint(input)?;
        let number = u32::try_from(key >> 3).map_err(|_| Malformed("a field number above 2^32"))?;
        if number == 0 {
            return Err(Malformed("field number 0"));
        }
        let (value, rest) = match key & 7 {
            0 => {
                let (v, rest) = varint(rest)?;
                (Value::Varint(v), rest)
            }
            1 => {
                let (bytes, rest) = rest
                    .split_first_chunk::<8>()
                    .ok_or(Malformed("a cut fixed64"))?;
                (Value::Fixed64(*bytes), rest)
            }
            2 => {
                let (length, rest) = varint(rest)?;
                let length = usize::try_from(length).map_err(|_| Malformed("a length too long"))?;
                if length > rest.len() {
                    return Err(Malformed("a field longer than its message"));
                }
                let (bytes, rest) = rest.split_at(length);
                (Value::Bytes(bytes), rest)
            }
            5 => {
                let (bytes, rest) = rest
                    .split_first_chunk::<4>()
                    .ok_or(Malformed("a cut fixed32"))?;
                (Value::Fixed32(*bytes), rest)
            }
            _ => return Err(Malformed("a group, or an unknown wire type")),
        };
        out.push(Field { number, value });
        input = rest;
    }
    Ok(out)
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(u8::try_from(value & 0x7f).unwrap_or(0) | 0x80);
        value >>= 7;
    }
    out.push(u8::try_from(value).unwrap_or(0));
}

/// Appends one field.
pub fn put(out: &mut Vec<u8>, field: &Field<'_>) {
    let kind = match field.value {
        Value::Varint(_) => 0,
        Value::Fixed64(_) => 1,
        Value::Bytes(_) => 2,
        Value::Fixed32(_) => 5,
    };
    put_varint(out, (u64::from(field.number) << 3) | kind);
    match field.value {
        Value::Varint(v) => put_varint(out, v),
        Value::Fixed64(b) => out.extend_from_slice(&b),
        Value::Fixed32(b) => out.extend_from_slice(&b),
        Value::Bytes(b) => {
            put_varint(out, u64::try_from(b.len()).unwrap_or(u64::MAX));
            out.extend_from_slice(b);
        }
    }
}

/// Appends a length-delimited field.
pub fn put_bytes(out: &mut Vec<u8>, number: u32, bytes: &[u8]) {
    put(
        out,
        &Field {
            number,
            value: Value::Bytes(bytes),
        },
    );
}

/// The entries of a `map<string, string>` field (`number`) of a message's fields, in order. An entry that
/// is not a message of key 1 and value 2 is left out.
pub fn string_map<'a>(fields: &[Field<'a>], number: u32) -> Vec<(&'a [u8], &'a [u8])> {
    let mut out = Vec::new();
    for field in fields.iter().filter(|f| f.number == number) {
        let Value::Bytes(entry) = field.value else {
            continue;
        };
        let Ok(parts) = self::fields(entry) else {
            continue;
        };
        let (mut key, mut value): (&[u8], &[u8]) = (b"", b"");
        for part in parts {
            match (part.number, part.value) {
                (1, Value::Bytes(k)) => key = k,
                (2, Value::Bytes(v)) => value = v,
                _ => {}
            }
        }
        out.push((key, value));
    }
    out
}

/// Appends a `map<string, string>` entry as field `number`.
pub fn put_map_entry(out: &mut Vec<u8>, number: u32, key: &[u8], value: &[u8]) {
    let mut entry = Vec::with_capacity(key.len() + value.len() + 6);
    put_bytes(&mut entry, 1, key);
    put_bytes(&mut entry, 2, value);
    put_bytes(out, number, &entry);
}

/// The bytes of the first length-delimited field `number`.
pub fn first_bytes<'a>(fields: &[Field<'a>], number: u32) -> Option<&'a [u8]> {
    fields.iter().find_map(|f| match f.value {
        Value::Bytes(b) if f.number == number => Some(b),
        _ => None,
    })
}
