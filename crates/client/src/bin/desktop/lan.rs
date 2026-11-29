use club_voice_protocol::online::discovery;
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    collections::BTreeSet,
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    time::{Duration, Instant},
};

const MAX_RESULTS: usize = 12;
const PROBE_WINDOW: Duration = Duration::from_millis(350);

pub(super) fn discover() -> io::Result<Vec<SocketAddrV4>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    let destination = (Ipv4Addr::BROADCAST, discovery::PORT);
    let mut nonce = [0; 16];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| io::Error::other("Could not initialize LAN discovery."))?;
    let request = discovery::packet(nonce, 0);
    let mut found = BTreeSet::new();
    let mut reply = [0; discovery::PACKET_BYTES + 1];
    for _ in 0..2 {
        socket.send_to(&request, destination)?;
        let deadline = Instant::now() + PROBE_WINDOW;
        while let Some(wait) = deadline.checked_duration_since(Instant::now()) {
            socket.set_read_timeout(Some(wait.max(Duration::from_millis(1))))?;
            match socket.recv_from(&mut reply) {
                Ok((size, SocketAddr::V4(source))) => {
                    if let Some(address) = candidate(nonce, source, &reply[..size]) {
                        found.insert(address);
                        if found.len() == MAX_RESULTS {
                            return Ok(found.into_iter().collect());
                        }
                    }
                }
                Ok(_) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    break;
                }
                Err(error) if matches!(error.raw_os_error(), Some(10040 | 10054)) => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(found.into_iter().collect())
}

fn candidate(nonce: discovery::Nonce, source: SocketAddrV4, reply: &[u8]) -> Option<SocketAddrV4> {
    let (actual_nonce, port) = discovery::parse(reply)?;
    (actual_nonce == nonce
        && port != 0
        && source.port() == discovery::PORT
        && source.ip().is_private())
    .then(|| SocketAddrV4::new(*source.ip(), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_local_responses_to_current_query() {
        let nonce = [1; 16];
        let source = SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 7), discovery::PORT);
        assert_eq!(
            candidate(nonce, source, &discovery::packet(nonce, 49321)),
            Some(SocketAddrV4::new(*source.ip(), 49321))
        );
        assert!(candidate(nonce, source, &discovery::packet([2; 16], 49321)).is_none());
        assert!(candidate(nonce, source, &discovery::packet(nonce, 0)).is_none());
        let public = SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 7), discovery::PORT);
        assert!(candidate(nonce, public, &discovery::packet(nonce, 49321)).is_none());
    }
}
