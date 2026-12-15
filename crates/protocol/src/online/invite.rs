//! Invitations carry only the endpoint and public certificate. Version 1 stays LAN-only.
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    net::SocketAddrV4,
};

pub const EXTENSION: &str = "cvjoin";
const VERSION: u8 = 1;
const DIRECT_VERSION: u8 = 2;
const MAX_BYTES: usize = 20 * 1024;
const MAX_CERTIFICATE: usize = 4096;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LocalInvite {
    version: u8,
    address: SocketAddrV4,
    certificate: Vec<u8>,
}

impl LocalInvite {
    pub fn supports_public_address(address: SocketAddrV4) -> bool {
        let ip = address.ip();
        let [a, b, c, _] = ip.octets();
        address.port() != 0
            && !Self::supports_address(address)
            && !ip.is_loopback()
            && !ip.is_link_local()
            && !ip.is_documentation()
            && !matches!(a, 0 | 224..=255)
            && !matches!((a, b, c), (192, 0, 0) | (192, 88, 99) | (198, 18..=19, _))
    }

    pub fn direct(address: SocketAddrV4, certificate: Vec<u8>) -> io::Result<Self> {
        let invite = Self {
            version: DIRECT_VERSION,
            address,
            certificate,
        };
        invite.validate()?;
        Ok(invite)
    }

    pub fn supports_address(address: SocketAddrV4) -> bool {
        let ip = address.ip();
        address.port() != 0 && (ip.is_private() || matches!(ip.octets(), [100, 64..=127, _, _]))
    }

    pub fn new(address: SocketAddrV4, certificate: Vec<u8>) -> io::Result<Self> {
        let invite = Self {
            version: VERSION,
            address,
            certificate,
        };
        invite.validate()?;
        Ok(invite)
    }

    pub fn read(input: impl Read) -> io::Result<Self> {
        let mut bytes = Vec::new();
        input.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Club Voice invitation is too large.",
            ));
        }
        let invite: Self = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        invite.validate()?;
        Ok(invite)
    }

    pub fn write(&self, output: impl Write) -> io::Result<()> {
        serde_json::to_writer(output, self).map_err(io::Error::other)
    }

    pub fn into_parts(self) -> (SocketAddrV4, Vec<u8>) {
        (self.address, self.certificate)
    }

    fn validate(&self) -> io::Result<()> {
        let valid_address = match self.version {
            VERSION => Self::supports_address(self.address),
            DIRECT_VERSION => Self::supports_public_address(self.address),
            _ => false,
        };
        if !valid_address || self.certificate.is_empty() || self.certificate.len() > MAX_CERTIFICATE
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid Club Voice invitation.",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_invites_are_explicit_and_never_target_local_or_reserved_hosts() {
        let endpoint = "13.60.64.17:40772".parse().unwrap();
        assert!(LocalInvite::new(endpoint, vec![1]).is_err());
        let mut bytes = vec![];
        LocalInvite::direct(endpoint, vec![1])
            .unwrap()
            .write(&mut bytes)
            .unwrap();
        assert_eq!(
            LocalInvite::read(&bytes[..]).unwrap().into_parts(),
            (endpoint, vec![1])
        );
        for invalid in [
            "10.0.0.1:42",
            "100.72.0.1:42",
            "127.0.0.1:42",
            "169.254.1.1:42",
            "224.1.1.1:42",
            "192.0.2.1:42",
            "0.0.0.0:42",
            "1.1.1.1:0",
        ] {
            assert!(LocalInvite::direct(invalid.parse().unwrap(), vec![1]).is_err());
        }
    }

    #[test]
    fn invitation_round_trips_without_accepting_extra_fields_or_public_addresses() {
        let address = "192.168.1.32:40772".parse().unwrap();
        let invite = LocalInvite::new(address, vec![7]).unwrap();
        let mut bytes = Vec::new();
        invite.write(&mut bytes).unwrap();
        assert_eq!(
            LocalInvite::read(bytes.as_slice()).unwrap().into_parts(),
            (address, vec![7])
        );
        let extra = br#"{"version":1,"address":"192.168.1.32:40772","certificate":[7],"password":"example"}"#;
        assert!(LocalInvite::read(&extra[..]).is_err());
        assert!(LocalInvite::new("203.0.113.7:40772".parse().unwrap(), vec![7]).is_err());
        assert!(LocalInvite::read(&vec![b' '; MAX_BYTES + 1][..]).is_err());
    }

    #[test]
    fn invitation_round_trips_shared_ipv4_and_rejects_addresses_outside_that_range() {
        for address in [
            "100.64.0.0:40772",
            "100.103.221.7:40772",
            "100.127.255.255:40772",
        ] {
            let address = address.parse().unwrap();
            let mut bytes = Vec::new();
            LocalInvite::new(address, vec![7])
                .unwrap()
                .write(&mut bytes)
                .unwrap();
            assert_eq!(
                LocalInvite::read(bytes.as_slice()).unwrap().into_parts(),
                (address, vec![7])
            );
        }
        for address in [
            "100.63.255.255:40772",
            "100.128.0.0:40772",
            "100.103.221.7:0",
        ] {
            assert!(LocalInvite::new(address.parse().unwrap(), vec![7]).is_err());
        }
    }
}
