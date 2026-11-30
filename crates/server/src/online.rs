//! Room-scoped voice relay for a certificate-authenticated QUIC endpoint.
use crate::{
    AdmissionError, online_audit,
    online_room_storage::{Record, Store},
    online_rooms::{ROOM_LIMIT, Rooms},
};
use club_voice_protocol::{
    DEFAULT_ROOMS, JoinRequest,
    media::{GroupRoute, Header, ONLINE_MAX_OPUS_BYTES, ROOM_VOICE_LIMIT, SessionCommand},
    online::{
        self, ADMISSION_TIMEOUT, ALPN, CHAT_TIMEOUT, ChatSubmitReply, MAX_CHAT_BYTES,
        MAX_JOIN_BYTES,
    },
};
use online::rooms as wire_rooms;
use quinn::rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use quinn::{Connection, Endpoint, Incoming, crypto::rustls::QuicServerConfig};
use std::{
    collections::BTreeSet,
    io,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{Semaphore, watch},
    task::JoinSet,
    time::timeout,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const MAX_CONNECTIONS: usize = 32;
const PEER_IDLE: Duration = Duration::from_secs(15);

pub struct OnlineHost {
    endpoint: Endpoint,
    secondary: Option<Endpoint>,
    lobby: Arc<Mutex<Lobby>>,
}

struct HostConfiguration {
    quic: quinn::ServerConfig,
    rooms: Rooms,
    store: Option<Arc<Store>>,
}

impl OnlineHost {
    pub fn bind(
        address: SocketAddr,
        cert: Vec<u8>,
        key: Vec<u8>,
        password: String,
    ) -> Result<Self> {
        Self::bind_with_owner(address, cert, key, password, None)
    }

    pub fn bind_with_owner(
        address: SocketAddr,
        cert: Vec<u8>,
        key: Vec<u8>,
        password: String,
        owner_credential: Option<String>,
    ) -> Result<Self> {
        Self::bind_with_rooms((address, None), cert, key, password, owner_credential, None)
    }

    pub fn bind_with_room_directory(
        address: SocketAddr,
        cert: Vec<u8>,
        key: Vec<u8>,
        password: String,
        owner_credential: Option<String>,
        directory: PathBuf,
    ) -> Result<Self> {
        Self::bind_with_room_directory_on(
            address,
            None,
            cert,
            key,
            password,
            owner_credential,
            directory,
        )
    }

    pub fn bind_with_room_directory_on(
        address: SocketAddr,
        secondary: Option<SocketAddr>,
        cert: Vec<u8>,
        key: Vec<u8>,
        password: String,
        owner_credential: Option<String>,
        directory: PathBuf,
    ) -> Result<Self> {
        Self::bind_with_rooms(
            (address, secondary),
            cert,
            key,
            password,
            owner_credential,
            Some(directory),
        )
    }

    fn bind_with_rooms(
        (primary, secondary): (SocketAddr, Option<SocketAddr>),
        cert: Vec<u8>,
        key: Vec<u8>,
        password: String,
        owner_credential: Option<String>,
        directory: Option<PathBuf>,
    ) -> Result<Self> {
        let HostConfiguration { quic, rooms, store } =
            Self::prepare(cert, key, password, owner_credential, directory, true)?;
        let endpoint = Endpoint::server(quic.clone(), primary)?;
        let secondary = secondary
            .map(|address| Endpoint::server(quic, address))
            .transpose()?;
        Ok(Self {
            endpoint,
            secondary,
            lobby: Arc::new(Mutex::new(Lobby {
                rooms,
                store,
                chat_history_rooms: None,
                room_creates: Arc::new(Semaphore::new(1)),
                password_checks: Arc::new(Semaphore::new(2)),
                peers: Vec::with_capacity(MAX_CONNECTIONS),
                last_stream: 0,
                changes: watch::channel(()).0,
            })),
        })
    }

    /// Validate the hosted configuration without creating a network endpoint.
    pub fn check_configuration(
        cert: Vec<u8>,
        key: Vec<u8>,
        password: String,
        owner_credential: Option<String>,
        directory: PathBuf,
    ) -> Result<()> {
        let config = Self::prepare(
            cert,
            key,
            password,
            owner_credential,
            Some(directory),
            false,
        )?;
        if let Some(store) = config.store {
            store.check_writable()?;
        }
        Ok(())
    }

    fn prepare(
        cert: Vec<u8>,
        key: Vec<u8>,
        password: String,
        owner_credential: Option<String>,
        directory: Option<PathBuf>,
        exclusive: bool,
    ) -> Result<HostConfiguration> {
        if !online::valid_admission_password(&password) {
            return Err("server password must be empty for open admission or 16–128 bytes".into());
        }
        if owner_credential
            .as_ref()
            .is_some_and(|secret| !online::valid_invite(secret) || secret == &password)
        {
            return Err(
                "owner password must be 16–128 bytes and differ from the server password".into(),
            );
        }
        let mut tls = quinn::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certificate_chain(cert)?, private_key(key)?)?;
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let mut config =
            quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
        config.transport_config(online::transport());
        config
            .max_incoming(MAX_CONNECTIONS)
            .incoming_buffer_size(8192)
            .incoming_buffer_size_total(8192 * MAX_CONNECTIONS as u64);
        let store = directory
            .map(|path| Store::open(path, exclusive))
            .transpose()?
            .map(Arc::new);
        let saved = store
            .as_ref()
            .map(|store| store.load(DEFAULT_ROOMS.len() as u32, ROOM_LIMIT - DEFAULT_ROOMS.len()))
            .transpose()?
            .unwrap_or_default();
        let managers = store
            .as_ref()
            .map(|store| store.load_grants(wire_rooms::Privilege::ManageRooms))
            .transpose()?
            .unwrap_or_default();
        let moderators = store
            .as_ref()
            .map(|store| store.load_grants(wire_rooms::Privilege::Moderate))
            .transpose()?
            .unwrap_or_default();
        let rooms = Rooms::new(password, owner_credential, saved, managers, moderators)?;
        Ok(HostConfiguration {
            quic: config,
            rooms,
            store,
        })
    }

    pub fn address(&self) -> io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    pub fn secondary_address(&self) -> io::Result<Option<SocketAddr>> {
        self.secondary
            .as_ref()
            .map(Endpoint::local_addr)
            .transpose()
    }

    pub async fn shutdown(&self) {
        self.endpoint
            .close(0u32.into(), b"Club Voice server stopped");
        if let Some(secondary) = &self.secondary {
            secondary.close(0u32.into(), b"Club Voice server stopped");
            tokio::join!(self.endpoint.wait_idle(), secondary.wait_idle());
        } else {
            self.endpoint.wait_idle().await;
        }
    }

    pub fn with_temporary_rooms(self) -> Self {
        self.lobby.lock().unwrap().rooms.temporary_rooms_enabled = true;
        self
    }

    pub fn restrict_chat_history(self, rooms: BTreeSet<u32>) -> Self {
        self.lobby.lock().unwrap().chat_history_rooms = Some(rooms);
        self
    }

    pub async fn serve(&self) {
        let temporary_rooms_enabled = self.lobby.lock().unwrap().rooms.temporary_rooms_enabled;
        if temporary_rooms_enabled {
            tokio::select! {
                () = self.serve_listeners() => {}
                () = self.expire_temporary_rooms() => {}
            }
        } else {
            self.serve_listeners().await;
        }
    }

    async fn expire_temporary_rooms(&self) {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let mut state = self.lobby.lock().unwrap();
            if state.rooms.expire_temporary_rooms(Instant::now()) {
                state.changes.send_replace(());
            }
        }
    }

    async fn serve_listeners(&self) {
        let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        // Bound validated handshake starts even when rejected clients leave quickly.
        let handshakes = Mutex::new(Rate::new(16.0, 16.0));
        let primary = self.serve_endpoint(&self.endpoint, &slots, &handshakes);
        if let Some(secondary) = &self.secondary {
            tokio::join!(primary, self.serve_endpoint(secondary, &slots, &handshakes));
        } else {
            primary.await;
        }
    }

    async fn serve_endpoint(
        &self,
        endpoint: &Endpoint,
        slots: &Arc<Semaphore>,
        handshakes: &Mutex<Rate>,
    ) {
        let mut peers = JoinSet::new();
        loop {
            let incoming = tokio::select! {
                incoming = endpoint.accept() => incoming,
                _ = peers.join_next(), if !peers.is_empty() => continue,
            };
            let Some(incoming) = incoming else { break };
            if !incoming.remote_address_validated() && incoming.may_retry() {
                let _ = incoming.retry();
                continue;
            }
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                incoming.refuse();
                continue;
            };
            if !handshakes.lock().unwrap().take() {
                incoming.refuse();
                continue;
            }
            let lobby = self.lobby.clone();
            peers.spawn(async move {
                let _slot = slot;
                let _ = serve_peer(incoming, lobby).await;
            });
        }
        while peers.join_next().await.is_some() {}
    }
}

fn certificate_chain(bytes: Vec<u8>) -> Result<Vec<CertificateDer<'static>>> {
    const PEM_CERTIFICATE: &[u8] = b"-----BEGIN CERTIFICATE-----";
    if bytes
        .windows(PEM_CERTIFICATE.len())
        .any(|part| part == PEM_CERTIFICATE)
    {
        let chain =
            CertificateDer::pem_slice_iter(&bytes).collect::<std::result::Result<Vec<_>, _>>()?;
        if chain.is_empty() {
            return Err("PEM file contains no certificates".into());
        }
        Ok(chain)
    } else {
        Ok(vec![bytes.into()])
    }
}

fn private_key(bytes: Vec<u8>) -> Result<PrivateKeyDer<'static>> {
    if bytes.starts_with(b"\x30") {
        Ok(PrivateKeyDer::try_from(bytes)?)
    } else {
        Ok(PrivateKeyDer::from_pem_slice(&bytes)?)
    }
}

struct Lobby {
    rooms: Rooms,
    store: Option<Arc<Store>>,
    chat_history_rooms: Option<BTreeSet<u32>>,
    room_creates: Arc<Semaphore>,
    password_checks: Arc<Semaphore>,
    peers: Vec<Peer>,
    last_stream: u64,
    changes: watch::Sender<()>,
}

impl Lobby {
    fn publish(
        &mut self,
        change: impl FnOnce(&mut Rooms) -> wire_rooms::Reply,
    ) -> wire_rooms::Reply {
        let reply = change(&mut self.rooms);
        // A disk-backed change can commit after the requesting member disconnects.
        self.changes.send_replace(());
        reply
    }

    fn history_store(&self, room: u32) -> Option<&Arc<Store>> {
        self.store.as_ref().filter(|_| {
            self.rooms.persistent_room(room)
                && self
                    .chat_history_rooms
                    .as_ref()
                    .is_none_or(|rooms| rooms.contains(&room))
        })
    }
    fn audit_entry(
        &self,
        actor: u64,
        target: u64,
        action: online_audit::Action,
    ) -> Option<online_audit::Entry> {
        self.store.as_ref()?;
        Some(online_audit::Entry::new(
            self.rooms.audit_member(actor)?,
            self.rooms.audit_member(target)?,
            action,
        ))
    }
}

struct Peer {
    stream: u64,
    connection: Connection,
}

struct Membership {
    stream: u64,
    name: String,
    lobby: Arc<Mutex<Lobby>>,
}

impl Membership {
    fn admit(
        lobby: Arc<Mutex<Lobby>>,
        request: JoinRequest,
        connection: Connection,
    ) -> std::result::Result<Self, AdmissionError> {
        let mut state = lobby.lock().unwrap();
        let stream = state
            .last_stream
            .checked_add(1)
            .ok_or(AdmissionError::ServerFull)?;
        let name = request.display_name.clone();
        state.rooms.admit(stream, request)?;
        state.last_stream = stream;
        state.peers.push(Peer { stream, connection });
        state.changes.send_replace(());
        drop(state);
        Ok(Self {
            stream,
            name,
            lobby,
        })
    }

    fn voice_recipients(&self) -> Option<(GroupRoute, [Option<Connection>; ROOM_VOICE_LIMIT - 1])> {
        let lobby = self.lobby.lock().unwrap();
        if !lobby.rooms.may_speak(self.stream) {
            return None;
        }
        let mut peers = lobby
            .peers
            .iter()
            .filter(|peer| peer.stream != self.stream)
            .filter_map(|peer| {
                let route = lobby.rooms.recipient(self.stream, peer.stream)?;
                Some((peer.connection.clone(), route))
            });
        let (first, route) = peers.next()?;
        let mut first = Some(first);
        Some((
            route,
            std::array::from_fn(|_| first.take().or_else(|| peers.next().map(|(peer, _)| peer))),
        ))
    }
}

impl Drop for Membership {
    fn drop(&mut self) {
        let mut state = self.lobby.lock().unwrap();
        if let Some(index) = state
            .peers
            .iter()
            .position(|peer| peer.stream == self.stream)
        {
            state.peers.swap_remove(index);
            state.rooms.leave(self.stream);
            state.changes.send_replace(());
        }
    }
}

async fn serve_peer(incoming: Incoming, lobby: Arc<Mutex<Lobby>>) -> Result<()> {
    let connection = timeout(ADMISSION_TIMEOUT, incoming).await??;
    if connection.max_datagram_size().is_none() {
        return Err("online voice requires QUIC datagrams".into());
    }
    let membership = timeout(ADMISSION_TIMEOUT, admit(&connection, lobby)).await??;
    if let Some(member) = membership {
        let changes = member.lobby.lock().unwrap().changes.subscribe();
        let outcome = tokio::select! {
            outcome = relay(&connection, &member) => outcome,
            () = relay_chat(&connection, &member) => Ok(false),
            () = manage_rooms(&connection, &member) => Ok(false),
            () = announce_rooms(&connection, changes) => Ok(false),
        };
        let stream = member.stream;
        drop(member);
        if outcome? {
            let _ = timeout(
                Duration::from_secs(2),
                confirm_departure(&connection, stream),
            )
            .await;
        }
    }
    Ok(())
}

async fn announce_rooms(connection: &Connection, mut changes: watch::Receiver<()>) {
    while changes.changed().await.is_ok() {
        tokio::time::sleep(Duration::from_millis(150)).await;
        changes.borrow_and_update();
        let _ = timeout(
            CHAT_TIMEOUT,
            online::send_chat(connection, online::ROOMS_CHANGED),
        )
        .await;
    }
}

async fn admit(connection: &Connection, lobby: Arc<Mutex<Lobby>>) -> Result<Option<Membership>> {
    let (mut send, mut receive) = connection.accept_bi().await?;
    let bytes = receive.read_to_end(MAX_JOIN_BYTES).await?;
    let member = online::decode_join(&bytes)
        .map(|request| Membership::admit(lobby, request, connection.clone()));
    let ack;
    let response = match &member {
        Some(Ok(member)) => {
            ack = online::admission_ack(member.stream);
            ack.as_slice()
        }
        Some(Err(AdmissionError::WrongPassword)) => b"DENIED",
        Some(Err(AdmissionError::ServerFull)) => b"FULL",
        _ => b"INVALID",
    };
    send.write_all(response).await?;
    send.finish()?;
    // For rejected connections, keep the transport alive until the reply reaches the client.
    if !matches!(member, Some(Ok(_))) {
        let _ = send.stopped().await?;
    }
    Ok(member.and_then(std::result::Result::ok))
}

async fn relay(connection: &Connection, member: &Membership) -> Result<bool> {
    let mut packets = Rate::new(24.0, 100.0);
    loop {
        let packet = timeout(PEER_IDLE, connection.read_datagram()).await??;
        if !packets.take() {
            connection.close(1u32.into(), b"rate limit");
            return Ok(false);
        }
        match SessionCommand::parse(&packet) {
            Some((SessionCommand::Leave, id)) if id == member.stream => return Ok(true),
            Some((SessionCommand::Ping, id)) if id == member.stream => {
                connection.send_datagram(b"PONG".as_slice().into())?;
            }
            _ => {
                if let Some((header, payload)) = Header::parse(&packet)
                    && header.stream == member.stream
                    && header.frame_ms == 20
                    && payload.len() <= ONLINE_MAX_OPUS_BYTES
                    && let Some((route, recipients)) = member.voice_recipients()
                {
                    let routed: bytes::Bytes = route.relay(header, payload).into();
                    for other in recipients.into_iter().flatten() {
                        // A congested, closed or smaller-MTU destination can lose a voice frame.
                        let _ = other.send_datagram(routed.clone());
                    }
                }
            }
        }
    }
}

async fn relay_chat(connection: &Connection, member: &Membership) {
    let mut messages = Rate::new(8.0, 4.0);
    while let Ok(mut stream) = connection.accept_uni().await {
        if !messages.take() {
            let _ = stream.stop(1u32.into());
            continue;
        }
        let Ok(Ok(bytes)) = timeout(CHAT_TIMEOUT, stream.read_to_end(MAX_CHAT_BYTES)).await else {
            continue;
        };
        let Ok(message) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let room = member
            .lobby
            .lock()
            .unwrap()
            .rooms
            .current_room(member.stream);
        if let Some(room) = room {
            submit_chat(member, room, message).await;
        }
    }
}

async fn submit_chat(member: &Membership, room: u32, text: &str) -> ChatSubmitReply {
    if !online::valid_chat(text) {
        return ChatSubmitReply::InvalidMessage;
    }
    let store = {
        let state = member.lobby.lock().unwrap();
        if !state.rooms.may_access_room(member.stream, room) {
            return ChatSubmitReply::RoomUnavailable;
        }
        state.history_store(room).cloned()
    };
    let recorded = match store {
        Some(store) => record_chat(member, room, text, store).await,
        None => true,
    };
    let others: Vec<_> = {
        let state = member.lobby.lock().unwrap();
        state
            .peers
            .iter()
            .filter(|other| {
                other.stream != member.stream && state.rooms.may_access_room(other.stream, room)
            })
            .map(|other| other.connection.clone())
            .collect()
    };
    if !others.is_empty() {
        let body: Arc<str> = format!("{}\0{text}", member.name).into();
        let mut sends = tokio::task::JoinSet::new();
        for other in others {
            let body = body.clone();
            sends.spawn(async move {
                let _ = timeout(CHAT_TIMEOUT, online::send_chat(&other, body.as_bytes())).await;
            });
        }
        while sends.join_next().await.is_some() {}
    }
    if recorded {
        ChatSubmitReply::Accepted
    } else {
        ChatSubmitReply::HistoryUnavailable
    }
}

async fn record_chat(member: &Membership, room: u32, text: &str, store: Arc<Store>) -> bool {
    let line = online::ChatLine {
        sender: member.name.clone(),
        text: text.to_owned(),
        unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX),
    };
    let state = member.lobby.clone();
    let result = tokio::task::spawn_blocking(move || {
        store.chat.append(room, line, || {
            state.lock().unwrap().rooms.persistent_room(room)
        })
    })
    .await;
    match result {
        Ok(Ok(())) => return true,
        Ok(Err(error)) => eprintln!("Could not save chat for room {room}: {error}"),
        Err(error) => eprintln!("Chat storage task failed for room {room}: {error}"),
    }
    false
}

async fn chat_history(member: &Membership, room: u32) -> online::HistoryReply {
    use online::HistoryError;
    let store = {
        let state = member.lobby.lock().unwrap();
        if !state.rooms.may_access_room(member.stream, room) {
            return Err(HistoryError::NotInRoom);
        }
        state
            .history_store(room)
            .cloned()
            .ok_or(HistoryError::Unavailable)?
    };
    let lines = tokio::task::spawn_blocking(move || store.chat.read(room))
        .await
        .map_err(|_| HistoryError::Unavailable)?
        .map_err(|_| HistoryError::Unavailable)?;
    if !member
        .lobby
        .lock()
        .unwrap()
        .rooms
        .may_access_room(member.stream, room)
    {
        return Err(HistoryError::NotInRoom);
    }
    Ok(lines)
}

async fn manage_rooms(connection: &Connection, member: &Membership) {
    let mut requests = Rate::new(8.0, 3.0);
    while let Ok((mut send, mut receive)) = connection.accept_bi().await {
        if !requests.take() {
            let _ = receive.stop(1u32.into());
            let _ = send.reset(1u32.into());
            continue;
        }
        let Ok(Ok(bytes)) =
            timeout(CHAT_TIMEOUT, receive.read_to_end(wire_rooms::REQUEST_LIMIT)).await
        else {
            continue;
        };
        let response = if let Some((room, text)) = online::parse_chat_submission(&bytes) {
            let reply = if let Ok(text) = std::str::from_utf8(text) {
                submit_chat(member, room, text).await
            } else {
                ChatSubmitReply::InvalidMessage
            };
            wire_rooms::encode(&reply)
        } else if let Some(room) = online::history_room(&bytes) {
            wire_rooms::encode(&chat_history(member, room).await)
        } else {
            let result = match wire_rooms::decode(&bytes) {
                Ok(request) => {
                    let changed = matches!(
                        request,
                        wire_rooms::Request::Join { .. }
                            | wire_rooms::Request::Identify { .. }
                            | wire_rooms::Request::AuthenticateOwner { .. }
                    );
                    let result = room_request(member, request).await;
                    if changed && result.is_ok() {
                        member.lobby.lock().unwrap().changes.send_replace(());
                    }
                    result
                }
                Err(_) => Err(wire_rooms::Error::InvalidRequest),
            };
            wire_rooms::encode(&result)
        };
        if let Ok(bytes) = response
            && matches!(
                timeout(CHAT_TIMEOUT, send.write_all(&bytes)).await,
                Ok(Ok(()))
            )
        {
            let _ = send.finish();
        }
    }
}

async fn room_request(member: &Membership, request: wire_rooms::Request) -> wire_rooms::Reply {
    use wire_rooms::{Error, Request};
    let id = member.stream;
    match request {
        action @ (Request::Move { .. } | Request::Kick { .. }) => {
            let lobby = member.lobby.clone();
            tokio::task::spawn_blocking(move || moderate_member(&lobby, id, action))
                .await
                .map_err(|_| Error::StorageUnavailable)?
        }
        Request::Join { room, password } => {
            let (current, revision, expected) =
                member.lobby.lock().unwrap().rooms.join_password(id, room)?;
            if !current {
                if let Some(hash) = expected {
                    let permit = member
                        .lobby
                        .lock()
                        .unwrap()
                        .password_checks
                        .clone()
                        .try_acquire_owned()
                        .map_err(|_| Error::Busy)?;
                    let valid = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        hash.matches(&password)
                    })
                    .await
                    .map_err(|_| Error::Busy)?;
                    if !valid {
                        return Err(Error::WrongPassword);
                    }
                } else if !password.is_empty() {
                    return Err(Error::WrongPassword);
                }
            }
            member
                .lobby
                .lock()
                .unwrap()
                .rooms
                .join_verified(id, room, revision)
        }
        change @ (Request::Create { .. }
        | Request::CreateTemporary { .. }
        | Request::Edit { .. }
        | Request::Delete { .. }
        | Request::Grant { .. }) => {
            let lobby = member.lobby.clone();
            let (write_permit, password_permit, store) = {
                let state = lobby.lock().unwrap();
                let write_permit = state
                    .room_creates
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| Error::Busy)?;
                let password_permit = state
                    .password_checks
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| Error::Busy)?;
                (write_permit, password_permit, state.store.clone())
            };
            tokio::task::spawn_blocking(move || {
                // Complete the disk write and publish together even if the client disconnects.
                let (_write, _password) = (write_permit, password_permit);
                change_room_state(&lobby, store.as_deref(), id, change)
            })
            .await
            .map_err(|_| Error::StorageUnavailable)?
        }
        request => member.lobby.lock().unwrap().rooms.handle(id, request),
    }
}

fn moderate_member(
    lobby: &Mutex<Lobby>,
    actor: u64,
    request: wire_rooms::Request,
) -> wire_rooms::Reply {
    use online_audit::Action;
    use wire_rooms::{Error, Request};

    let (store, entry, snapshot) = {
        let mut lobby = lobby.lock().unwrap();
        let (entry, snapshot) = match request {
            Request::Move { member, room } => {
                let entry = lobby
                    .audit_entry(actor, member, Action::Move { destination: room })
                    .filter(|entry| entry.target.room != room);
                let snapshot = lobby.rooms.moderate_move(actor, member, room)?;
                (entry, snapshot)
            }
            Request::Kick { member } => {
                let entry = lobby.audit_entry(actor, member, Action::Kick);
                let snapshot = lobby.rooms.moderate_kick(actor, member)?;
                if let Some(peer) = lobby.peers.iter().find(|peer| peer.stream == member) {
                    peer.connection
                        .close(1u32.into(), b"Removed by server staff");
                }
                (entry, snapshot)
            }
            _ => return Err(Error::InvalidRequest),
        };
        lobby.changes.send_replace(());
        (lobby.store.clone(), entry, snapshot)
    };
    if let (Some(store), Some(entry)) = (store, entry) {
        store.audit.record(&entry);
    }
    Ok(snapshot)
}

fn change_room_state(
    lobby: &Mutex<Lobby>,
    store: Option<&Store>,
    id: u64,
    request: wire_rooms::Request,
) -> wire_rooms::Reply {
    use wire_rooms::{Error, Request};
    match request {
        Request::CreateTemporary { name, password } => {
            let name = name.trim();
            let room = lobby
                .lock()
                .unwrap()
                .rooms
                .next_temporary_room(id, name, &password)?;
            let room = Record::new(
                room,
                name.into(),
                password,
                None,
                wire_rooms::RoomAccess::default(),
            )
            .map_err(|_| Error::StorageUnavailable)?;
            lobby
                .lock()
                .unwrap()
                .publish(|rooms| rooms.publish_temporary_room(id, room))
        }
        Request::Create {
            name,
            password,
            parent,
            access,
        } => {
            let name = name.trim();
            let room = lobby
                .lock()
                .unwrap()
                .rooms
                .next_room(id, name, &password, parent)?;
            let record = Record::new(room, name.into(), password, parent, access)
                .map_err(|_| Error::StorageUnavailable)?;
            if let Some(store) = store {
                store
                    .chat
                    .clear(room)
                    .map_err(|_| Error::StorageUnavailable)?;
                store.save(&record).map_err(|_| Error::StorageUnavailable)?;
            }
            lobby
                .lock()
                .unwrap()
                .publish(|rooms| rooms.publish_room(id, record))
        }
        Request::Edit {
            room,
            name,
            password,
            parent,
            access,
        } => {
            let name = name.trim();
            let existing = lobby.lock().unwrap().rooms.edit_room(
                id,
                room,
                name,
                password.as_deref(),
                parent,
            )?;
            let record = Record::edit(room, name.into(), existing, password, parent, access)
                .map_err(|_| Error::StorageUnavailable)?;
            if let Some(store) = store {
                store
                    .replace(&record)
                    .map_err(|_| Error::StorageUnavailable)?;
            }
            lobby
                .lock()
                .unwrap()
                .publish(|rooms| rooms.publish_edit(id, record))
        }
        Request::Delete { room } => {
            lobby.lock().unwrap().rooms.mark_deletion(id, room)?;
            if let Some(store) = store
                && store.delete(room).is_err()
            {
                lobby.lock().unwrap().rooms.cancel_deletion(room);
                return Err(Error::StorageUnavailable);
            }
            if let Some(store) = store
                && let Err(error) = store.chat.clear(room)
            {
                eprintln!("Could not remove chat for deleted room {room}: {error}");
            }
            lobby
                .lock()
                .unwrap()
                .publish(|rooms| rooms.publish_deletion(id, room))
        }
        Request::Grant {
            member,
            privilege,
            enabled,
        } => {
            let (identity, audit) = {
                let lobby = lobby.lock().unwrap();
                let identity = lobby.rooms.grant_identity(id, member, privilege, enabled)?;
                let audit = lobby.audit_entry(
                    id,
                    member,
                    online_audit::Action::Grant { privilege, enabled },
                );
                (identity, audit)
            };
            if let (Some(store), Some(identity)) = (store, identity) {
                store
                    .set_grant(identity, privilege, enabled)
                    .map_err(|_| Error::StorageUnavailable)?;
            }
            let reply = lobby
                .lock()
                .unwrap()
                .publish(|rooms| rooms.publish_grant(id, member, identity, privilege, enabled));
            if let (Some(store), Some(entry)) = (store, audit) {
                store.audit.record(&entry);
            }
            reply
        }
        _ => Err(Error::InvalidRequest),
    }
}

async fn confirm_departure(connection: &Connection, stream: u64) -> Result<()> {
    let mut replies = Rate::new(4.0, 10.0);
    connection.send_datagram(b"LEFT".as_slice().into())?;
    loop {
        let packet = connection.read_datagram().await?;
        if !replies.take() {
            return Ok(());
        }
        if matches!(SessionCommand::parse(&packet), Some((SessionCommand::Leave, id)) if id == stream)
        {
            connection.send_datagram(b"LEFT".as_slice().into())?;
        }
    }
}

struct Rate {
    credit: f64,
    capacity: f64,
    per_second: f64,
    last: Instant,
}

impl Rate {
    fn new(capacity: f64, per_second: f64) -> Self {
        Self {
            credit: capacity,
            capacity,
            per_second,
            last: Instant::now(),
        }
    }

    fn take(&mut self) -> bool {
        let now = Instant::now();
        self.credit =
            (self.credit + (now - self.last).as_secs_f64() * self.per_second).min(self.capacity);
        self.last = now;
        if self.credit < 1.0 {
            return false;
        }
        self.credit -= 1.0;
        true
    }
}
