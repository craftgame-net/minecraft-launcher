//! Minecraft protocol primitives used by the server list ping.

/// Error while decoding a packet.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    #[error("VarInt is too big")]
    VarIntTooBig,
    #[error("unexpected end of packet")]
    UnexpectedEof,
}

/// Appends `value` as a VarInt. Negative values use their unsigned 32-bit form.
pub fn write_var_int(buf: &mut Vec<u8>, value: i32) {
    let mut v = value as u32;
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        buf.push(byte);
        if v == 0 {
            break;
        }
    }
}

/// Number of bytes [`write_var_int`] uses for `value`.
pub fn var_int_size(value: i32) -> usize {
    let mut v = value as u32;
    let mut size = 0;
    loop {
        size += 1;
        v >>= 7;
        if v == 0 {
            return size;
        }
    }
}

/// Appends a length-prefixed string.
///
/// Written as UTF-8, so non-ASCII hostnames work.
pub fn write_string(buf: &mut Vec<u8>, value: &str) {
    write_var_int(buf, value.len() as i32);
    buf.extend_from_slice(value.as_bytes());
}

/// Appends a big-endian unsigned short.
pub fn write_unsigned_short(buf: &mut Vec<u8>, value: u16) {
    buf.extend_from_slice(&value.to_be_bytes());
}

/// Wraps `body` into a packet: `VarInt(len(body)) ++ body`.
pub fn packet(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 5);
    write_var_int(&mut out, body.len() as i32);
    out.extend_from_slice(body);
    out
}

/// Handshake packet with next state 1 (status).
pub fn handshake(protocol: i32, host: &str, port: u16) -> Vec<u8> {
    let mut body = Vec::new();
    write_var_int(&mut body, 0x00);
    write_var_int(&mut body, protocol);
    write_string(&mut body, host);
    write_unsigned_short(&mut body, port);
    write_var_int(&mut body, 1);
    packet(&body)
}

/// Status request packet.
pub fn status_request() -> Vec<u8> {
    packet(&[0x00])
}

/// Sequential reader over a received buffer.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// Bytes consumed so far.
    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn read_byte(&mut self) -> Result<u8, ProtocolError> {
        let b = *self
            .data
            .get(self.pos)
            .ok_or(ProtocolError::UnexpectedEof)?;
        self.pos += 1;
        Ok(b)
    }

    /// Reads a VarInt of at most 5 bytes.
    pub fn read_var_int(&mut self) -> Result<i32, ProtocolError> {
        let mut result: u32 = 0;
        for n in 0..5 {
            let b = self.read_byte()?;
            result |= u32::from(b & 0x7F) << (7 * n);
            if b & 0x80 == 0 {
                return Ok(result as i32);
            }
        }
        Err(ProtocolError::VarIntTooBig)
    }

    /// Reads a length-prefixed string. Decoded as UTF-8 (lossy).
    pub fn read_string(&mut self) -> Result<String, ProtocolError> {
        let len =
            usize::try_from(self.read_var_int()?).map_err(|_| ProtocolError::UnexpectedEof)?;
        let end = self
            .pos
            .checked_add(len)
            .ok_or(ProtocolError::UnexpectedEof)?;
        let bytes = self
            .data
            .get(self.pos..end)
            .ok_or(ProtocolError::UnexpectedEof)?;
        self.pos = end;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }

    pub fn read_unsigned_short(&mut self) -> Result<u16, ProtocolError> {
        let hi = self.read_byte()?;
        let lo = self.read_byte()?;
        Ok(u16::from_be_bytes([hi, lo]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_round_trip_var_ints_and_strings() {
        let bytes = handshake(47, "localhost", 25565);
        let mut r = Reader::new(&bytes);
        let len = r.read_var_int().unwrap();
        assert_eq!(len as usize, bytes.len() - 1);
        assert_eq!(r.read_var_int().unwrap(), 0);
        assert_eq!(r.read_var_int().unwrap(), 47);
        assert_eq!(r.read_string().unwrap(), "localhost");
        assert_eq!(r.read_unsigned_short().unwrap(), 25565);
        assert_eq!(r.read_var_int().unwrap(), 1);
        assert_eq!(r.position(), bytes.len());
    }

    #[test]
    fn var_int_size_matches_encoded_length() {
        for v in [0, 1, 127, 128, 255, 300, 2_147_483_647, -1] {
            let mut buf = Vec::new();
            write_var_int(&mut buf, v);
            assert_eq!(var_int_size(v), buf.len(), "value {v}");
            assert_eq!(Reader::new(&buf).read_var_int().unwrap(), v);
        }
    }

    #[test]
    fn read_var_int_rejects_oversized_values() {
        let bytes = [0xFF; 6];
        assert_eq!(
            Reader::new(&bytes).read_var_int(),
            Err(ProtocolError::VarIntTooBig)
        );
        assert_eq!(ProtocolError::VarIntTooBig.to_string(), "VarInt is too big");
    }

    #[test]
    fn handshake_bytes_match_the_js_client() {
        let mut bytes = handshake(47, "localhost", 25565);
        bytes.extend(status_request());
        assert_eq!(
            bytes,
            [
                0x0F, 0x00, 0x2F, 0x09, 0x6C, 0x6F, 0x63, 0x61, 0x6C, 0x68, 0x6F, 0x73, 0x74, 0x63,
                0xDD, 0x01, 0x01, 0x00
            ]
        );
    }

    #[test]
    fn strings_are_utf8() {
        let mut buf = Vec::new();
        write_string(&mut buf, "сервер");
        assert_eq!(buf[0] as usize, "сервер".len());
        assert_eq!(Reader::new(&buf).read_string().unwrap(), "сервер");
    }
}
