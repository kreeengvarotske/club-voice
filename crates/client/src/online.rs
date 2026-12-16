//! Blocking adapter for the headset workers over a single QUIC session.
use club_voice_protocol::{
    JoinRequest,
    online::{self, ADMISSION_TIMEOUT, ALPN, CHAT_TIMEOUT, MAX_CHAT_RELAY_BYTES},
};
use online::rooms::{self, Reply, Request};
use quinn::rustls::{RootCertStore, pki_types::ServerName};
use quinn::{Connection, Endpoint, SendDatagramError, crypto::rustls::QuicClientConfig};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    str::FromStr,
    sync::Arc,
    time::Duration,
};
use tokio::{runtime::Runtime, sync::mpsc, time::timeout};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub struct ServerAddress {
    host: String,
    port: u16,
    literal: Option<SocketAddr>,
}

impl ServerAddress {
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl FromStr for ServerAddress {
    type Err = io::Error;

    fn from_str(value: &str) -> io::Result<Self> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Enter a server hostname or IP address with an optional port.",
            )
        };
        let value = value.trim();
        let target = if let Ok(address) = value.parse::<SocketAddr>() {
            Self::from(address)
        } else if let Ok(ip) = value.parse::<IpAddr>() {
            Self::from(SocketAddr::new(ip, online::DEFAULT_PORT))
        } else if let Some(ip) = value.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            Self::from(SocketAddr::new(
                ip.parse::<Ipv6Addr>().map_err(|_| invalid())?.into(),
                online::DEFAULT_PORT,
            ))
        } else {
            let (host, port) = match value.split_once(':') {
                Some((host, port)) => (host, port.parse().map_err(|_| invalid())?),
                None => (value, online::DEFAULT_PORT),
            };
            Self {
                host: host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase(),
                port,
                literal: None,
            }
        };
        if target.port == 0 || ServerName::try_from(target.host.as_str()).is_err() {
            return Err(invalid());
        }
        Ok(target)
    }
}

impl From<SocketAddr> for ServerAddress {
    fn from(address: SocketAddr) -> Self {
        Self {
            host: address.ip().to_string(),
            port: address.port(),
            literal: Some(address),
        }
    }
}

pub struct OnlineConnection {
    connection: Connection,
    _endpoint: Endpoint,
    runtime: Runtime,
    same_host: bool,
}

#[cfg(feature = "desktop")]
pub enum RoomQuery {
    Control(Request),
    History(u32),
    Chat { room: u32, text: String },
}

#[cfg(feature = "desktop")]
pub enum RoomUpdate {
    Control(Result<Reply>),
    History(u32, Result<online::HistoryReply>),
    Chat {
        room: u32,
        text: String,
        reply: Result<online::ChatSubmitReply>,
    },
}

pub enum ChatEvent {
    Message { sender: String, text: String },
    SendFailed,
    RoomsChanged,
    /// A message was deleted in the current room; fetch its history again.
    ChatChanged,
}

// The observation handshake always aborts and never sends a join request.
#[cfg(feature = "desktop")]
mod certificate_observation {
    use quinn::rustls::{
        self, DigitallySignedStruct, SignatureScheme,
        client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        pki_types::{CertificateDer, ServerName, UnixTime},
    };
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    pub(super) struct CertificateObservation(pub Mutex<Option<Vec<u8>>>);

    impl ServerCertVerifier for CertificateObservation {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            if end_entity.len() <= 4096 {
                *self.0.lock().unwrap() = Some(end_entity.as_ref().to_vec());
            }
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ))
        }

        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::BadSignature,
            ))
        }

        fn verify_tls13_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::BadSignature,
            ))
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            rustls::crypto::ring::default_provider()
                .signature_verification_algorithms
                .supported_schemes()
        }
    }
}

#[cfg(feature = "desktop")]
use certificate_observation::CertificateObservation;

impl OnlineConnection {
    #[cfg(feature = "desktop")]
    pub fn server_certificate(target: &ServerAddress, server_name: &str) -> Result<Vec<u8>> {
        let observation = Arc::new(CertificateObservation::default());
        let mut tls = quinn::rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(observation.clone())
            .with_no_client_auth();
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let result = runtime.block_on(dial(target, server_name, &config));
        if let Some(certificate) = observation.0.lock().unwrap().take() {
            return Ok(certificate);
        }
        result?;
        Err("The server did not present a certificate.".into())
    }

    pub fn join(
        address: SocketAddr,
        server_name: &str,
        certificate: Vec<u8>,
        name: &str,
        password: &str,
    ) -> Result<(Self, u64)> {
        let target = ServerAddress::from(address);
        Self::join_private(&target, server_name, certificate, name, password)
    }

    pub fn join_private(
        target: &ServerAddress,
        server_name: &str,
        certificate: Vec<u8>,
        name: &str,
        password: &str,
    ) -> Result<(Self, u64)> {
        let mut roots = RootCertStore::empty();
        roots.add(certificate.into())?;
        Self::join_target(target, server_name, roots, name, password)
    }

    pub fn join_hosted(target: &ServerAddress, name: &str, password: &str) -> Result<(Self, u64)> {
        let loaded = rustls_native_certs::load_native_certs();
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(loaded.certs);
        if roots.is_empty() {
            return Err(
                "No trusted certificates were found in the system certificate store.".into(),
            );
        }
        Self::join_target(target, target.host(), roots, name, password)
    }

    fn join_target(
        target: &ServerAddress,
        server_name: &str,
        roots: RootCertStore,
        name: &str,
        password: &str,
    ) -> Result<(Self, u64)> {
        if !online::valid_name(name) || !online::valid_admission_password(password) {
            return Err("invalid display name or online room password".into());
        }
        let request = JoinRequest {
            display_name: name.into(),
            password: password.into(),
        };
        request
            .validate()
            .map_err(|_| "invalid display name or online room password")?;
        let mut tls = quinn::rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
        config.transport_config(online::transport());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let (connection, endpoint, address, stream) = runtime.block_on(async {
            let (connection, endpoint, address) = dial(target, server_name, &config).await?;
            let stream = timeout(ADMISSION_TIMEOUT, admit(&connection, &request)).await??;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((
                connection, endpoint, address, stream,
            ))
        })?;
        Ok((
            Self {
                connection,
                _endpoint: endpoint,
                runtime,
                same_host: address.ip().is_loopback(),
            },
            stream,
        ))
    }

    pub fn send(&self, packet: &[u8]) -> io::Result<usize> {
        match self.connection.send_datagram(packet.to_vec().into()) {
            Ok(()) => Ok(packet.len()),
            // Oversized voice frames are dropped instead of fragmenting or ending the call.
            Err(SendDatagramError::TooLarge) => Ok(0),
            Err(error) => Err(io::Error::new(io::ErrorKind::ConnectionAborted, error)),
        }
    }

    pub fn receive(&self, packet: &mut [u8]) -> io::Result<usize> {
        let result = self.runtime.block_on(async {
            timeout(Duration::from_millis(100), self.connection.read_datagram()).await
        });
        let data = result
            .map_err(|e| io::Error::new(io::ErrorKind::TimedOut, e))?
            .map_err(|e| io::Error::new(io::ErrorKind::ConnectionAborted, e))?;
        if data.len() > packet.len() {
            return Ok(0);
        }
        packet[..data.len()].copy_from_slice(&data);
        Ok(data.len())
    }

    pub fn same_host_clock(&self) -> bool {
        self.same_host
    }

    #[cfg(feature = "media-smoke")]
    pub(crate) fn transport_stats(&self) -> quinn::ConnectionStats {
        self.connection.stats()
    }

    #[cfg(feature = "media-smoke")]
    pub(crate) fn list_rooms(&self) -> Result<Reply> {
        self.runtime.block_on(async {
            timeout(CHAT_TIMEOUT, room_request(&self.connection, Request::List)).await?
        })
    }

    #[cfg(feature = "desktop")]
    pub fn join_open_room(&self, room: u32) -> Result<Reply> {
        self.runtime.block_on(async {
            timeout(
                CHAT_TIMEOUT,
                room_request(
                    &self.connection,
                    Request::Join {
                        room,
                        password: String::new(),
                    },
                ),
            )
            .await?
        })
    }

    pub fn start_rooms(&self) -> (mpsc::Sender<Request>, mpsc::Receiver<Result<Reply>>) {
        let (outgoing, mut requests) = mpsc::channel::<Request>(4);
        let (events, inbox) = mpsc::channel(4);
        let connection = self.connection.clone();
        self.runtime.spawn(async move {
            while let Some(request) = requests.recv().await {
                let result = match timeout(CHAT_TIMEOUT, room_request(&connection, request)).await {
                    Ok(result) => result,
                    Err(_) => Err(
                        "Room controls timed out. Check the server version and connection.".into(),
                    ),
                };
                if events.send(result).await.is_err() {
                    break;
                }
            }
        });
        (outgoing, inbox)
    }

    pub fn start_chat(&self) -> (mpsc::Sender<String>, mpsc::Receiver<ChatEvent>) {
        let (outgoing, mut queued) = mpsc::channel::<String>(4);
        let (events, inbox) = mpsc::channel(8);
        let connection = self.connection.clone();
        let send_events = events.clone();
        self.runtime.spawn(async move {
            while let Some(text) = queued.recv().await {
                let result = timeout(
                    CHAT_TIMEOUT,
                    online::send_chat(&connection, text.as_bytes()),
                );
                if (!online::valid_chat(&text) || !matches!(result.await, Ok(Ok(()))))
                    && send_events.send(ChatEvent::SendFailed).await.is_err()
                {
                    break;
                }
            }
        });
        let connection = self.connection.clone();
        self.runtime.spawn(async move {
            while let Ok(mut stream) = connection.accept_uni().await {
                let Ok(Ok(bytes)) =
                    timeout(CHAT_TIMEOUT, stream.read_to_end(MAX_CHAT_RELAY_BYTES)).await
                else {
                    continue;
                };
                if bytes == online::ROOMS_CHANGED {
                    if events.send(ChatEvent::RoomsChanged).await.is_err() {
                        break;
                    }
                    continue;
                }
                if bytes == online::CHAT_CHANGED {
                    if events.send(ChatEvent::ChatChanged).await.is_err() {
                        break;
                    }
                    continue;
                }
                let Some((sender, text)) = std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(|body| body.split_once('\0'))
                else {
                    continue;
                };
                if online::valid_name(sender)
                    && online::valid_chat(text)
                    && events
                        .send(ChatEvent::Message {
                            sender: sender.into(),
                            text: text.into(),
                        })
                        .await
                        .is_err()
                {
                    break;
                }
            }
        });
        (outgoing, inbox)
    }

    #[cfg(feature = "desktop")]
    pub fn start_room_queries(&self) -> (mpsc::Sender<RoomQuery>, mpsc::Receiver<RoomUpdate>) {
        let (requests, mut queued) = mpsc::channel(4);
        let (events, updates) = mpsc::channel(4);
        let connection = self.connection.clone();
        self.runtime.spawn(async move {
            let spacing = Duration::from_millis(365);
            let mut next_dispatch = tokio::time::Instant::now();
            while let Some(query) = queued.recv().await {
                // Allow a short burst and keep sustained traffic below the
                // server's limit of three room queries per second.
                let now = tokio::time::Instant::now();
                next_dispatch = next_dispatch.max(now.checked_sub(spacing * 4).unwrap_or(now));
                tokio::time::sleep_until(next_dispatch).await;
                next_dispatch += spacing;
                let event = match query {
                    RoomQuery::Control(request) => RoomUpdate::Control(
                        timeout(CHAT_TIMEOUT, room_request(&connection, request))
                            .await
                            .unwrap_or_else(|_| Err("Room controls timed out.".into())),
                    ),
                    RoomQuery::History(room) => {
                        let result = timeout(CHAT_TIMEOUT, async {
                            let (mut send, mut receive) = connection.open_bi().await?;
                            send.write_all(&online::history_request(room)).await?;
                            send.finish()?;
                            let reply = receive.read_to_end(online::CHAT_HISTORY_BYTES).await?;
                            let result = rooms::decode(&reply)
                                .map_err(|_| "This server does not support room history.")?;
                            Ok(result)
                        })
                        .await
                        .unwrap_or_else(|_| Err("History request timed out.".into()));
                        RoomUpdate::History(room, result)
                    }
                    RoomQuery::Chat { room, text } => {
                        let reply = timeout(ADMISSION_TIMEOUT, async {
                            let (mut send, mut receive) = connection.open_bi().await?;
                            send.write_all(&online::chat_submission(room, &text))
                                .await?;
                            send.finish()?;
                            Ok(rooms::decode(&receive.read_to_end(128).await?)?)
                        })
                        .await
                        .unwrap_or_else(|_| Err("The server did not confirm the message.".into()));
                        RoomUpdate::Chat { room, text, reply }
                    }
                };
                if events.send(event).await.is_err() {
                    break;
                }
            }
        });
        (requests, updates)
    }
}

async fn dial(
    target: &ServerAddress,
    server_name: &str,
    config: &quinn::ClientConfig,
) -> Result<(Connection, Endpoint, SocketAddr)> {
    let addresses: Vec<_> = match target.literal {
        Some(address) => vec![address],
        None => timeout(
            ADMISSION_TIMEOUT,
            tokio::net::lookup_host((target.host(), target.port())),
        )
        .await
        .map_err(|_| "Server address lookup timed out")?
        .map_err(|error| format!("Could not resolve the server address: {error}"))?
        .take(4)
        .collect(),
    };
    let mut addresses = addresses.into_iter().peekable();
    let mut last_error = None;
    while let Some(address) = addresses.next() {
        let local = if address.is_ipv4() {
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
        } else {
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
        };
        let attempt = async {
            let mut endpoint = Endpoint::client(local)?;
            endpoint.set_default_client_config(config.clone());
            let connection = endpoint.connect(address, server_name)?.await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((connection, endpoint, address))
        };
        let deadline = if addresses.peek().is_some() {
            Duration::from_secs(2)
        } else {
            ADMISSION_TIMEOUT
        };
        match timeout(deadline, attempt).await {
            Ok(Ok(success)) => return Ok(success),
            Ok(Err(error)) => last_error = Some(error),
            Err(_) => {
                last_error =
                    Some("The voice server did not respond. Check the address and UDP port.".into())
            }
        }
    }
    Err(last_error.unwrap_or_else(|| "The server address has no usable IP addresses.".into()))
}

async fn room_request(connection: &Connection, request: Request) -> Result<Reply> {
    let packet = rooms::encode(&request)?;
    if packet.len() > rooms::REQUEST_LIMIT {
        return Err("room request is too long".into());
    }
    let (mut send, mut receive) = connection.open_bi().await?;
    send.write_all(&packet).await?;
    send.finish()?;
    let response = receive.read_to_end(rooms::REPLY_LIMIT).await?;
    Ok(rooms::decode(&response)?)
}

async fn admit(connection: &Connection, request: &JoinRequest) -> Result<u64> {
    let (mut send, mut receive) = connection.open_bi().await?;
    let bytes = format!("{}\0{}", request.display_name, request.password);
    send.write_all(bytes.as_bytes()).await?;
    send.finish()?;
    let response = receive.read_to_end(12).await?;
    if let Some(stream) = online::admission_stream(&response) {
        return Ok(stream);
    }
    Err(match response.as_slice() {
        b"DENIED" => "online room password rejected",
        b"FULL" => "online room is full",
        b"BANNED" => "this network address is banned from the server",
        _ => "invalid online admission response",
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::ServerAddress;

    #[test]
    fn hosted_address_defaults_port_and_preserves_explicit_addresses() {
        for (input, host, port) in [
            ("VOICE.example.net.", "voice.example.net", 40772),
            ("voice.example.net:49999", "voice.example.net", 49999),
            ("192.0.2.31", "192.0.2.31", 40772),
            ("[2001:db8::1]:49999", "2001:db8::1", 49999),
            ("[2001:db8::1]", "2001:db8::1", 40772),
            ("2001:db8::1", "2001:db8::1", 40772),
        ] {
            let address = input.parse::<ServerAddress>().unwrap();
            assert_eq!((address.host(), address.port()), (host, port));
        }
        for invalid in [
            "",
            "host:0",
            "host:65536",
            "host:",
            "https://host",
            "[host]",
        ] {
            assert!(invalid.parse::<ServerAddress>().is_err(), "{invalid}");
        }
    }
}
