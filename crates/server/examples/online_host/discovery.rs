use club_voice_protocol::online::discovery;
use std::{
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    time::Duration,
};
use tokio::{net::UdpSocket, time::Instant};

pub(super) async fn serve(voice: SocketAddrV4, prefix: u8) -> io::Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, discovery::PORT)).await?;
    respond(&socket, voice, prefix).await
}

async fn respond(socket: &UdpSocket, voice: SocketAddrV4, prefix: u8) -> io::Result<()> {
    let mut bytes = [0; discovery::PACKET_BYTES + 1];
    let mut next_reply = Instant::now();
    loop {
        let (size, source) = match socket.recv_from(&mut bytes).await {
            Ok(request) => request,
            Err(error) if matches!(error.raw_os_error(), Some(10040 | 10054)) => continue,
            Err(error) => return Err(error),
        };
        let SocketAddr::V4(source) = source else {
            continue;
        };
        if !same_subnet(*voice.ip(), *source.ip(), prefix) || Instant::now() < next_reply {
            continue;
        }
        if let Some((nonce, 0)) = discovery::parse(&bytes[..size]) {
            next_reply = Instant::now() + Duration::from_millis(20);
            let _ = socket
                .send_to(&discovery::packet(nonce, voice.port()), source)
                .await;
        }
    }
}

fn same_subnet(local: Ipv4Addr, peer: Ipv4Addr, prefix: u8) -> bool {
    let mask = u32::MAX << (32 - prefix);
    peer.is_private() && (u32::from(local) & mask) == (u32::from(peer) & mask)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responder_accepts_only_the_configured_private_subnet() {
        let local = Ipv4Addr::new(10, 10, 2, 193);
        assert!(same_subnet(local, Ipv4Addr::new(10, 10, 3, 5), 22));
        assert!(!same_subnet(local, Ipv4Addr::new(10, 10, 4, 5), 22));
        assert!(!same_subnet(local, Ipv4Addr::new(100, 64, 1, 5), 22));
    }
}
