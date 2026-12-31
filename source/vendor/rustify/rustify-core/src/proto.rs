//! Minimal protobuf wire helpers for spclient requests/responses.

use crate::error::SpotifyError;

pub(crate) fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut b = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            b |= 0x80;
        }
        out.push(b);
        if value == 0 {
            break;
        }
    }
}

pub(crate) fn field_varint(out: &mut Vec<u8>, field: u32, value: u64) {
    write_varint(out, ((field as u64) << 3) | 0);
    write_varint(out, value);
}

pub(crate) fn field_bytes(out: &mut Vec<u8>, field: u32, bytes: &[u8]) {
    write_varint(out, ((field as u64) << 3) | 2);
    write_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

pub(crate) fn field_string(out: &mut Vec<u8>, field: u32, value: &str) {
    field_bytes(out, field, value.as_bytes());
}

#[derive(Clone, Copy)]
pub(crate) struct Field<'a> {
    pub num: u32,
    pub wire: u8,
    pub varint: u64,
    pub bytes: &'a [u8],
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Result<u64, SpotifyError> {
    let mut value = 0u64;
    let mut shift = 0u32;
    loop {
        let b = *buf
            .get(*pos)
            .ok_or_else(|| SpotifyError::Io(std::io::Error::other("protobuf: eof")))?;
        *pos += 1;
        value |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
        if shift > 63 {
            return Err(SpotifyError::Io(std::io::Error::other("protobuf: varint")));
        }
    }
}

pub(crate) fn parse_fields(buf: &[u8]) -> Result<Vec<Field<'_>>, SpotifyError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < buf.len() {
        let key = read_varint(buf, &mut pos)?;
        let num = (key >> 3) as u32;
        let wire = (key & 7) as u8;
        let mut varint = 0u64;
        let mut bytes = &buf[0..0];
        match wire {
            0 => varint = read_varint(buf, &mut pos)?,
            1 => {
                if pos + 8 > buf.len() {
                    return Err(SpotifyError::Io(std::io::Error::other("protobuf: fixed64")));
                }
                bytes = &buf[pos..pos + 8];
                pos += 8;
            }
            2 => {
                let len = read_varint(buf, &mut pos)? as usize;
                if len > buf.len() - pos {
                    return Err(SpotifyError::Io(std::io::Error::other("protobuf: len")));
                }
                bytes = &buf[pos..pos + len];
                pos += len;
            }
            5 => {
                if pos + 4 > buf.len() {
                    return Err(SpotifyError::Io(std::io::Error::other("protobuf: fixed32")));
                }
                bytes = &buf[pos..pos + 4];
                pos += 4;
            }
            _ => {
                return Err(SpotifyError::Io(std::io::Error::other(
                    "protobuf: unsupported wire type",
                )))
            }
        }
        out.push(Field {
            num,
            wire,
            varint,
            bytes,
        });
    }
    Ok(out)
}

pub(crate) fn first_bytes<'a>(fields: &[Field<'a>], num: u32) -> Option<&'a [u8]> {
    fields
        .iter()
        .find(|f| f.num == num && f.wire == 2)
        .map(|f| f.bytes)
}

pub(crate) fn first_varint(fields: &[Field<'_>], num: u32) -> Option<u64> {
    fields
        .iter()
        .find(|f| f.num == num && f.wire == 0)
        .map(|f| f.varint)
}
