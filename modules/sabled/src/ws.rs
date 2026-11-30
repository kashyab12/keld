//! WebSocket frames (RFC 6455) for `/v1/devices/{d}/ws`. Client frames are
//! untrusted: they must be masked, unfragmented, at most [`MAX_CLIENT_FRAME`]
//! bytes, with reserved bits clear; control frames at most 125 bytes.
use std::io::Read;

/// Client messages are small JSON actions.
pub const MAX_CLIENT_FRAME: u64 = 64 * 1024;

pub const TEXT: u8 = 0x1;
pub const BINARY: u8 = 0x2;
pub const CLOSE: u8 = 0x8;
pub const PING: u8 = 0x9;
pub const PONG: u8 = 0xA;

fn err(m: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_string())
}

/// Read one client frame: (opcode, unmasked payload).
pub fn read_client_frame<R: Read>(r: &mut R) -> std::io::Result<(u8, Vec<u8>)> {
    let mut h = [0u8; 2];
    r.read_exact(&mut h)?;
    let fin = h[0] & 0x80 != 0;
    let opcode = h[0] & 0x0f;
    if h[0] & 0x70 != 0 {
        return Err(err("websocket reserved bits set"));
    }
    if !matches!(opcode, TEXT | BINARY | CLOSE | PING | PONG) {
        return Err(err("websocket opcode not accepted (fragmented or unknown)"));
    }
    if !fin {
        return Err(err("fragmented websocket messages are not accepted"));
    }
    if h[1] & 0x80 == 0 {
        return Err(err("client websocket frames must be masked"));
    }
    let mut len = (h[1] & 0x7f) as u64;
    if len == 126 {
        let mut b = [0u8; 2];
        r.read_exact(&mut b)?;
        len = u16::from_be_bytes(b) as u64;
    } else if len == 127 {
        let mut b = [0u8; 8];
        r.read_exact(&mut b)?;
        len = u64::from_be_bytes(b);
    }
    if opcode >= CLOSE && len > 125 {
        return Err(err("websocket control frame over 125 bytes"));
    }
    if len > MAX_CLIENT_FRAME {
        return Err(err("websocket message too large"));
    }
    let mut mask = [0u8; 4];
    r.read_exact(&mut mask)?;
    let mut payload = vec![0u8; len as usize];
    r.read_exact(&mut payload)?;
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    Ok((opcode, payload))
}

/// Encode a server frame (unmasked, final).
pub fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0x80 | opcode];
    match payload.len() {
        n if n < 126 => out.push(n as u8),
        n if n < 65536 => {
            out.push(126);
            out.extend((n as u16).to_be_bytes());
        }
        n => {
            out.push(127);
            out.extend((n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(payload);
    out
}

pub fn accept_key(key: &str) -> String {
    crate::codec::base64(&crate::codec::sha1(
        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rfc_6455_rules() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        let masked = [0x81, 0x82, 1, 2, 3, 4, b'h' ^ 1, b'i' ^ 2];
        assert_eq!(
            read_client_frame(&mut &masked[..]).unwrap(),
            (TEXT, b"hi".to_vec())
        );
        assert!(
            read_client_frame(&mut &[0x81u8, 0x02, b'h', b'i'][..]).is_err(),
            "unmasked"
        );
        assert!(
            read_client_frame(&mut &[0x01u8, 0x80, 0, 0, 0, 0][..]).is_err(),
            "fragment"
        );
        assert!(
            read_client_frame(&mut &[0x89u8, 0xFE, 0, 200][..]).is_err(),
            "big control"
        );
        let mut huge = vec![0x82u8, 0xFF];
        huge.extend(u64::MAX.to_be_bytes());
        assert!(read_client_frame(&mut &huge[..]).is_err(), "huge length");
    }
}
