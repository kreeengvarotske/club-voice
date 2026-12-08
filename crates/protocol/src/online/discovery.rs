//! Small IPv4 LAN discovery messages. Discovery only supplies an address.

pub const PORT: u16 = 40770;
pub const LOCAL_CERTIFICATE_NAME: &str = "club-voice.test";
pub const PACKET_BYTES: usize = 26;
pub type Nonce = [u8; 16];
const MAGIC: &[u8; 8] = b"CVDISC01";

pub fn packet(nonce: Nonce, voice_port: u16) -> [u8; PACKET_BYTES] {
    let mut bytes = [0; PACKET_BYTES];
    bytes[..8].copy_from_slice(MAGIC);
    bytes[8..24].copy_from_slice(&nonce);
    bytes[24..].copy_from_slice(&voice_port.to_be_bytes());
    bytes
}

pub fn parse(bytes: &[u8]) -> Option<(Nonce, u16)> {
    if bytes.len() != PACKET_BYTES || &bytes[..8] != MAGIC {
        return None;
    }
    Some((
        bytes[8..24].try_into().ok()?,
        u16::from_be_bytes(bytes[24..].try_into().ok()?),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_format_carries_queries_and_same_size_replies() {
        let nonce = [0x7a; 16];
        assert_eq!(parse(&packet(nonce, 0)), Some((nonce, 0)));
        assert_eq!(parse(&packet(nonce, 40772)), Some((nonce, 40772)));
        assert_eq!(parse(&packet(nonce, 0)[..25]), None);
        assert_eq!(parse(&[0; PACKET_BYTES]), None);
    }
}
