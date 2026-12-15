//! "Start your own server": the server team's v5 server (`OnlineHost` from
//! `club-voice-server`) running inside the client on a worker thread.
//!
//! The profile lives in `Club Voice/local-server/` under the user data
//! directory: certificate, key, server and owner passwords, saved rooms,
//! role grants and chat history. Stopping and starting again keeps all of
//! it. The layout matches `online_host --setup`, so the same folder also
//! works with the stand-alone server.

use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime};

use club_voice_protocol::online::discovery::LOCAL_CERTIFICATE_NAME;
use club_voice_protocol::online::invite::LocalInvite;
use club_voice_protocol::online::{DEFAULT_PORT, valid_invite};
use club_voice_server::online::OnlineHost;
use data_encoding::BASE64URL_NOPAD;
use ring::rand::{SecureRandom, SystemRandom};

use crate::i18n::trf;

/// Who can reach the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Only this computer (127.0.0.1).
    ThisPc,
    /// Computers on the same local network, at this address of this PC.
    Lan(Ipv4Addr),
}

/// What the window needs to connect and to invite others.
#[derive(Clone)]
pub struct HostInfo {
    pub address: SocketAddr,
    pub certificate: Vec<u8>,
    pub server_password: String,
    pub owner_password: String,
    /// `.cvjoin` file for another computer (local network only).
    pub invitation: Option<PathBuf>,
}

pub const LINK_PREFIX: &str = "club-voice://join/";

/// A guest link is a bearer credential. Only the public certificate is remembered.
pub struct GuestLink {
    pub address: SocketAddrV4,
    pub certificate: Vec<u8>,
    pub password: String,
    pub room: Option<u32>,
}

impl GuestLink {
    pub fn parse(text: &str) -> Option<Self> {
        let body = text.trim().strip_prefix(LINK_PREFIX)?;
        if body.len() > 6000 {
            return None;
        }
        let (endpoint, payload) = body.split_once('/')?;
        let (encoded, secret) = payload.split_once('#').unwrap_or((payload, ""));
        let (encoded, room) = match encoded.split_once("/room/") {
            Some((cert, id)) => (cert, Some(id.parse().ok()?)),
            None => (encoded, None),
        };
        let address = endpoint.parse().ok()?;
        let certificate = BASE64URL_NOPAD.decode(encoded.as_bytes()).ok()?;
        let password = String::from_utf8(BASE64URL_NOPAD.decode(secret.as_bytes()).ok()?).ok()?;
        if !(valid_invite(&password) || (room.is_some() && secret.is_empty())) {
            return None;
        }
        let invite = checked_invite(address, certificate).ok()?;
        let (address, certificate) = invite.into_parts();
        Some(Self {
            address,
            certificate,
            password,
            room,
        })
    }
}

fn checked_invite(address: SocketAddrV4, certificate: Vec<u8>) -> io::Result<LocalInvite> {
    if LocalInvite::supports_address(address) {
        LocalInvite::new(address, certificate)
    } else {
        LocalInvite::direct(address, certificate)
    }
}

impl HostInfo {
    pub fn export_direct(&self, address: SocketAddrV4) -> io::Result<PathBuf> {
        let directory = folder().ok_or_else(|| io::Error::other("No server folder"))?;
        let path = directory.join(format!(
            "Club Voice-{}-{}.cvjoin",
            address.ip(),
            address.port()
        ));
        let mut bytes = vec![];
        LocalInvite::direct(address, self.certificate.clone())?.write(&mut bytes)?;
        write_new(&path, &bytes)?;
        Ok(path)
    }

    pub fn guest_link(&self, address: SocketAddrV4) -> io::Result<String> {
        checked_invite(address, self.certificate.clone())?;
        Ok(format!(
            "{LINK_PREFIX}{address}/{}#{}",
            BASE64URL_NOPAD.encode(&self.certificate),
            BASE64URL_NOPAD.encode(self.server_password.as_bytes())
        ))
    }
}

pub fn public_address(text: &str, port: u16) -> Option<SocketAddrV4> {
    let text = text.trim();
    let address = text
        .parse::<SocketAddrV4>()
        .or_else(|_| text.parse().map(|ip| SocketAddrV4::new(ip, port)))
        .ok()?;
    LocalInvite::supports_public_address(address).then_some(address)
}

pub struct LocalServer {
    pub info: HostInfo,
    pub reach: Reach,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

/// Certificates are made for 90 days; make a new one 10 days before.
const CERTIFICATE_RENEW_AFTER: Duration = Duration::from_secs(80 * 24 * 60 * 60);

impl LocalServer {
    /// Start the server and wait until it listens. Errors are plain text.
    pub fn start(reach: Reach) -> Result<Self, String> {
        let folder = folder().ok_or_else(|| "No user data folder for the server.".to_string())?;
        Self::start_in(reach, folder)
    }

    pub(crate) fn start_in(reach: Reach, folder: PathBuf) -> Result<Self, String> {
        let profile = prepare_profile(&folder).map_err(|e| {
            trf(
                "Could not prepare the server folder {0}: {1}",
                &[&folder.display(), &e],
            )
        })?;
        let ip = match reach {
            Reach::ThisPc => Ipv4Addr::LOCALHOST,
            Reach::Lan(ip) => ip,
        };
        let (ready_tx, ready_rx) = mpsc::channel();
        let (stop, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let rooms = profile.rooms.clone();
        let files = profile.clone();
        let thread = thread::Builder::new()
            .name("cv-local-server".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(r) => r,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.to_string()));
                        return;
                    }
                };
                runtime.block_on(async move {
                    let bind = |port| {
                        OnlineHost::bind_with_room_directory_on(
                            SocketAddr::from((ip, port)),
                            None,
                            files.certificate.clone(),
                            files.key.clone(),
                            files.server_password.clone(),
                            Some(files.owner_password.clone()),
                            rooms.clone(),
                        )
                    };
                    // Like online_host: the usual port, or any free one.
                    let host = match bind(DEFAULT_PORT) {
                        Err(e) if in_use(&*e) => bind(0),
                        other => other,
                    };
                    let host = match host {
                        Ok(h) => h.with_temporary_rooms(),
                        Err(e) => {
                            let _ = ready_tx.send(Err(e.to_string()));
                            return;
                        }
                    };
                    match host.address() {
                        Ok(a) => {
                            let _ = ready_tx.send(Ok(a));
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e.to_string()));
                            return;
                        }
                    }
                    tokio::select! {
                        () = host.serve() => {}
                        _ = stop_rx => {}
                    }
                    host.shutdown().await;
                });
            })
            .map_err(|e| e.to_string())?;
        let address = match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(a)) => a,
            Ok(Err(e)) => {
                let _ = thread.join();
                return Err(trf("The server did not start: {0}", &[&e]));
            }
            Err(_) => return Err("The server did not start in 10 seconds.".into()),
        };
        let invitation = match (reach, address) {
            (Reach::Lan(_), SocketAddr::V4(a)) => {
                write_invitation(&folder, a, &profile.certificate).ok()
            }
            _ => None,
        };
        Ok(Self {
            info: HostInfo {
                address,
                certificate: profile.certificate,
                server_password: profile.server_password,
                owner_password: profile.owner_password,
                invitation,
            },
            reach,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    /// Close every connection and wait for the server thread.
    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn in_use(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur = Some(e);
    while let Some(err) = cur {
        if err
            .downcast_ref::<io::Error>()
            .is_some_and(|io| io.kind() == io::ErrorKind::AddrInUse)
        {
            return true;
        }
        cur = err.source();
    }
    false
}

pub fn folder() -> Option<PathBuf> {
    crate::net::data_directory().map(|d| d.join("Club Voice").join("local-server"))
}

#[derive(Clone)]
struct Profile {
    certificate: Vec<u8>,
    key: Vec<u8>,
    server_password: String,
    owner_password: String,
    rooms: PathBuf,
}

/// Same files as `online_host --setup`: `profile/club-voice.der`,
/// `server-key.der`, `server-password.txt`, `owner-password.txt`, `rooms/`.
fn prepare_profile(base: &Path) -> io::Result<Profile> {
    let profile = base.join("profile");
    fs::create_dir_all(&profile)?;
    let cert_path = profile.join("club-voice.der");
    let key_path = profile.join("server-key.der");
    let stale = fs::metadata(&cert_path)
        .and_then(|m| m.modified())
        .map_or(true, |t| {
            SystemTime::now()
                .duration_since(t)
                .is_ok_and(|age| age > CERTIFICATE_RENEW_AFTER)
        });
    if stale || !key_path.exists() {
        let (cert, key) = make_certificate()?;
        write_new(&key_path, &key)?;
        write_new(&cert_path, &cert)?;
    }
    let server_password = secret(&profile.join("server-password.txt"))?;
    let owner_password = secret(&profile.join("owner-password.txt"))?;
    if server_password == owner_password {
        return Err(io::Error::other("server and owner passwords are the same"));
    }
    Ok(Profile {
        certificate: fs::read(&cert_path)?,
        key: fs::read(&key_path)?,
        server_password,
        owner_password,
        rooms: profile.join("rooms"),
    })
}

/// Read a password file, or make a new random one.
fn secret(path: &Path) -> io::Result<String> {
    if let Ok(text) = fs::read_to_string(path) {
        let text = text.trim_end_matches(['\r', '\n']).to_string();
        if valid_invite(&text) {
            return Ok(text);
        }
    }
    let mut bytes = [0u8; 18];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("no random numbers"))?;
    let text: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    write_new(path, text.as_bytes())?;
    Ok(text)
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(tmp, path)
}

fn make_certificate() -> io::Result<(Vec<u8>, Vec<u8>)> {
    let fail = |e: rcgen::Error| io::Error::other(e.to_string());
    let mut params =
        rcgen::CertificateParams::new(vec![LOCAL_CERTIFICATE_NAME.into()]).map_err(fail)?;
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::minutes(10);
    params.not_after = now + time::Duration::days(90);
    let key = rcgen::KeyPair::generate().map_err(fail)?;
    let cert = params.self_signed(&key).map_err(fail)?;
    Ok((cert.der().to_vec(), key.serialize_der()))
}

fn write_invitation(base: &Path, address: SocketAddrV4, cert: &[u8]) -> io::Result<PathBuf> {
    if !LocalInvite::supports_address(address) {
        return Err(io::Error::other("not a local network address"));
    }
    let path = base.join(format!("Club Voice-{}.cvjoin", address.port()));
    let mut bytes = Vec::new();
    LocalInvite::new(address, cert.to_vec())?.write(&mut bytes)?;
    write_new(&path, &bytes)?;
    Ok(path)
}

/// This PC's address on the local network: the one its default route
/// uses. Nothing is sent; connecting a UDP socket only picks a route.
pub fn lan_address() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if lan_ok(ip) => Some(ip),
        _ => None,
    }
}

/// Addresses an invitation can carry: private ranges and Tailscale (100.64/10).
pub fn lan_ok(ip: Ipv4Addr) -> bool {
    LocalInvite::supports_address(SocketAddrV4::new(ip, DEFAULT_PORT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_links_keep_owner_credentials_out_and_reject_bad_endpoints() {
        let info = HostInfo {
            address: "10.0.0.2:40772".parse().unwrap(),
            certificate: vec![1, 2, 3],
            server_password: "guest-password-for-test".into(),
            owner_password: "owner-password-for-test".into(),
            invitation: None,
        };
        for endpoint in ["10.0.0.2:40772", "13.60.64.17:50000"] {
            let endpoint = endpoint.parse().unwrap();
            let link = info.guest_link(endpoint).unwrap();
            let guest = GuestLink::parse(&link).unwrap();
            assert_eq!(guest.address, endpoint);
            assert_eq!(guest.password, info.server_password);
            assert_eq!(guest.certificate, info.certificate);
            let room_link = format!("{}/room/4", link.split_once('#').unwrap().0);
            let room_guest = GuestLink::parse(&room_link).unwrap();
            assert_eq!(room_guest.room, Some(4));
            assert!(room_guest.password.is_empty());
            assert!(!link.contains(&BASE64URL_NOPAD.encode(info.owner_password.as_bytes())));
            assert!(GuestLink::parse(link.split_once('#').unwrap().0).is_none());
            assert!(
                GuestLink::parse(&link.replace(&endpoint.to_string(), "127.0.0.1:42")).is_none()
            );
        }
        assert!(public_address("100.64.1.1", 40772).is_none());
        assert_eq!(public_address("13.60.64.17", 40772).unwrap().port(), 40772);
    }

    #[test]
    fn profile_is_made_once_and_kept() {
        let dir = std::env::temp_dir().join(format!("cv-local-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let a = prepare_profile(&dir).unwrap();
        let b = prepare_profile(&dir).unwrap();
        assert_eq!(a.certificate, b.certificate);
        assert_eq!(a.server_password, b.server_password);
        assert_eq!(a.owner_password, b.owner_password);
        assert_ne!(a.server_password, a.owner_password);
        assert!(valid_invite(&a.owner_password));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_local_addresses_get_invitations() {
        assert!(lan_ok(Ipv4Addr::new(192, 168, 1, 20)));
        assert!(lan_ok(Ipv4Addr::new(100, 119, 132, 93)));
        assert!(!lan_ok(Ipv4Addr::new(8, 8, 8, 8)));
    }
}
