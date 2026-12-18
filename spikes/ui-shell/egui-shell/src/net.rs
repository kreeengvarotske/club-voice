//! Connection to a real v5 server, built on the server team's client crate
//! (`club-voice-client`, branch `codex/v5-team-handoff`).
//!
//! Everything that touches the network or audio devices runs on worker
//! threads. The window only reads [`NetEvent`]s from a channel and sends
//! requests through [`Session`]; each event wakes the window once.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::i18n::{tr, trf};

use club_voice_client::headset::{self, DesktopAudioEvent, VoiceControls};
use club_voice_client::online::{
    ChatEvent, OnlineConnection, RoomQuery, RoomUpdate, ServerAddress,
};
use club_voice_protocol::online::discovery::LOCAL_CERTIFICATE_NAME;
use club_voice_protocol::online::invite::{self, LocalInvite};
use club_voice_protocol::online::rooms;
pub use club_voice_protocol::online::rooms::{AssignableRole, Privilege, Request, RoomAccess};
use club_voice_protocol::online::{self as proto, ChatSubmitReply, HistoryError};
use cv_ui_model as model;
use eframe::egui;
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};

pub mod transfer;

type TokioSender<T> = tokio::sync::mpsc::Sender<T>;

/// What the start screen collects. The password lives only in memory.
#[derive(Clone)]
pub struct JoinForm {
    pub address: String,
    pub name: String,
    pub password: String,
    /// A private server's certificate (`club-voice.der` or the one inside
    /// a `.cvjoin` invitation). `None` means a hosted server whose
    /// certificate the system trusts.
    pub certificate: Option<Vec<u8>>,
}

/// What a room reply belongs to, so the window can word the result.
#[derive(Debug, Clone, PartialEq)]
pub enum Tag {
    Groups,
    Refresh,
    Identify,
    VoicePresence,
    ServerVoice,
    Ban,
    ListBans,
    Unban,
    Join {
        room: model::RoomId,
        listener: bool,
    },
    Move {
        name: String,
        room: model::RoomId,
    },
    Kick {
        name: String,
    },
    Delete {
        name: String,
    },
    CreateTemporary {
        name: String,
    },
    /// Owner password sent after joining.
    Owner,
    CreateRoom {
        name: String,
    },
    EditRoom {
        name: String,
    },
    SetRole {
        name: String,
    },
    DeleteMessage {
        room: model::RoomId,
    },
    Grant {
        name: String,
        /// `Moderate` when true, `ManageRooms` when false.
        moderate: bool,
        enabled: bool,
    },
}

pub enum ControlError {
    /// A v5 error code, snake_case, for `model::error_text`.
    Code(String),
    /// The request did not complete (timeout, connection lost).
    Transport(String),
}

pub enum NetEvent {
    Groups(rooms::GroupPanel),
    Connected,
    IdentityUnavailable,
    Bans(rooms::BanPage),
    /// Could not join. Plain text for the start screen.
    Failed(String),
    Control {
        tag: Tag,
        result: Result<(model::Snapshot, bool), ControlError>,
    },
    History {
        room: model::RoomId,
        lines: Result<Vec<model::ChatLine>, String>,
    },
    /// A message was deleted in the current room; fetch its history.
    ChatChanged,
    /// A room chat line from someone else.
    Chat {
        author: String,
        text: String,
    },
    ChatSent {
        room: model::RoomId,
        text: String,
        saved: bool,
    },
    ChatRejected {
        room: model::RoomId,
        text: String,
        reason: String,
    },
    Playback(String),
    PlaybackFailed(String),
    Microphone(Result<Option<String>, String>),
    AudioUnavailable(String),
    /// The session is over. `Some` carries the reason when it was not asked for.
    Ended(Option<String>),
}

struct Queries {
    tx: TokioSender<RoomQuery>,
    tags: Mutex<VecDeque<Tag>>,
    /// (refresh in flight, another change arrived meanwhile)
    refresh: Mutex<(bool, bool)>,
}

impl Queries {
    fn control(&self, tag: Tag, request: Request) -> bool {
        // Hold the lock while queueing so tags stay in reply order.
        let mut tags = self.tags.lock().unwrap();
        if self.tx.try_send(RoomQuery::Control(request)).is_ok() {
            tags.push_back(tag);
            true
        } else {
            false
        }
    }

    /// `rooms-changed` coalescing: at most one `list` in flight; a change
    /// that arrives meanwhile triggers exactly one more afterwards.
    fn rooms_changed(&self) {
        let mut state = self.refresh.lock().unwrap();
        if state.0 {
            state.1 = true;
        } else if self.control(Tag::Refresh, Request::List) {
            *state = (true, false);
        }
    }

    fn refresh_done(&self) {
        let again = {
            let mut state = self.refresh.lock().unwrap();
            let again = state.1;
            *state = (false, false);
            again
        };
        if again {
            self.rooms_changed();
        }
    }
}

struct Links {
    queries: Arc<Queries>,
    legacy_chat: TokioSender<String>,
}

pub struct Session {
    pub events: mpsc::Receiver<NetEvent>,
    links: Arc<Mutex<Option<Links>>>,
    voice: VoiceControls,
    stop: Arc<AtomicBool>,
}

impl Session {
    /// Start joining in the background. Results arrive as events.
    pub fn connect(form: JoinForm, devices: [Option<String>; 2], ctx: egui::Context) -> Self {
        let (tx, events) = mpsc::channel();
        let (voice, voice_done) = VoiceControls::new();
        let stop = Arc::new(AtomicBool::new(false));
        let links = Arc::new(Mutex::new(None));
        let send = Sender { tx, ctx };
        {
            let (voice, stop, links) = (voice.clone(), stop.clone(), links.clone());
            thread::Builder::new()
                .name("cv-session".into())
                .spawn(move || {
                    let result = run(form, devices, &send, voice, voice_done, &stop, &links);
                    links.lock().unwrap().take();
                    let reason = match result {
                        Ok(()) => None,
                        Err(Stage::Join(text)) => {
                            send.send(NetEvent::Failed(text));
                            return;
                        }
                        Err(Stage::Session(text)) => (!stop.load(Relaxed)).then_some(text),
                    };
                    send.send(NetEvent::Ended(reason));
                })
                .expect("spawn session thread");
        }
        Self {
            events,
            links,
            voice,
            stop,
        }
    }

    pub fn control(&self, tag: Tag, request: Request) -> bool {
        self.links
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|l| l.queries.control(tag, request))
    }

    pub fn history(&self, room: model::RoomId) -> bool {
        self.links
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|l| l.queries.tx.try_send(RoomQuery::History(room)).is_ok())
    }

    /// Room chat. With `confirmed` (the server said `room_chat_submission`)
    /// the line is bound to `room` and acknowledged; otherwise it goes out on
    /// the older broadcast path with no acknowledgement.
    pub fn chat(&self, room: model::RoomId, text: String, confirmed: bool) -> bool {
        let links = self.links.lock().unwrap();
        let Some(l) = links.as_ref() else {
            return false;
        };
        if confirmed {
            l.queries
                .tx
                .try_send(RoomQuery::Chat { room, text })
                .is_ok()
        } else {
            l.legacy_chat.try_send(text).is_ok()
        }
    }

    pub fn voice(&self) -> &VoiceControls {
        &self.voice
    }

    /// Leave voice and the server. Returns at once; the worker finishes the
    /// goodbye on its own thread.
    pub fn close(&self) {
        self.stop.store(true, Relaxed);
        self.voice.stop();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Clone)]
struct Sender {
    tx: mpsc::Sender<NetEvent>,
    ctx: egui::Context,
}

impl Sender {
    fn send(&self, event: NetEvent) {
        if self.tx.send(event).is_ok() {
            self.ctx.request_repaint();
        }
    }
}

enum Stage {
    Join(String),
    Session(String),
}

fn run(
    form: JoinForm,
    devices: [Option<String>; 2],
    events: &Sender,
    voice: VoiceControls,
    voice_done: mpsc::Receiver<headset::VoiceCommand>,
    stop: &AtomicBool,
    links: &Mutex<Option<Links>>,
) -> Result<(), Stage> {
    let target: ServerAddress = form.address.parse().map_err(|_| {
        Stage::Join(tr("Enter the server address, for example 192.168.1.20:40772.").into())
    })?;
    let joined = match form.certificate {
        Some(certificate) => {
            let key = server_key(LOCAL_CERTIFICATE_NAME, &certificate);
            // The TLS handshake checks the certificate before the password
            // is sent on the admission stream.
            OnlineConnection::join_private(
                &target,
                LOCAL_CERTIFICATE_NAME,
                certificate,
                &form.name,
                &form.password,
            )
            .map(|s| (s, key))
        }
        None => {
            OnlineConnection::join_hosted(&target, &form.name, &form.password)
                .map(|s| (s, hosted_key(&target)))
        }
    };
    let ((socket, stream), key) = joined.map_err(|e| Stage::Join(admission_text(e.as_ref())))?;
    if stop.load(Relaxed) {
        let _ = headset::leave_online(&socket, stream);
        return Ok(());
    }
    let (legacy_chat, mut chat) = socket.start_chat();
    let (tx, mut updates) = socket.start_room_queries();
    let queries = Arc::new(Queries {
        tx,
        tags: Mutex::new(VecDeque::new()),
        refresh: Mutex::new((false, false)),
    });
    // A per-server identity keeps your role on this server across visits.
    let profile = credential(&key);
    let identity_unavailable = profile.is_err();
    match profile {
        Ok(credential) => queries.control(Tag::Identify, Request::Identify { credential }),
        Err(_) => queries.control(Tag::Refresh, Request::List),
    };
    *links.lock().unwrap() = Some(Links {
        queries: queries.clone(),
        legacy_chat,
    });
    events.send(NetEvent::Connected);
    if identity_unavailable {
        events.send(NetEvent::IdentityUnavailable);
    }

    let chat_thread = {
        let (events, queries) = (events.clone(), queries.clone());
        thread::spawn(move || {
            while let Some(event) = chat.blocking_recv() {
                match event {
                    ChatEvent::Message { sender, text } => events.send(NetEvent::Chat {
                        author: sender,
                        text,
                    }),
                    ChatEvent::SendFailed => events.send(NetEvent::ChatRejected {
                        room: u32::MAX,
                        text: String::new(),
                        reason: tr("A message could not be sent.").into(),
                    }),
                    ChatEvent::RoomsChanged => queries.rooms_changed(),
                    ChatEvent::ChatChanged => events.send(NetEvent::ChatChanged),
                }
            }
        })
    };
    let room_thread = {
        let (events, queries, voice) = (events.clone(), queries.clone(), voice.clone());
        thread::spawn(move || {
            while let Some(update) = updates.blocking_recv() {
                match update {
                    RoomUpdate::Control(mut result) => {
                        let tag = queries
                            .tags
                            .lock()
                            .unwrap()
                            .pop_front()
                            .unwrap_or(Tag::Refresh);
                        if tag == Tag::Groups && let Ok(Ok(snapshot)) = &mut result
                            && let Some(panel) = snapshot.groups.take() {
                            events.send(NetEvent::Groups(panel));
                            continue;
                        }
                        if tag == Tag::ListBans
                            && let Ok(Ok(snapshot)) = &mut result
                            && let Some(page) = snapshot.bans.take()
                        {
                            events.send(NetEvent::Bans(page));
                            continue;
                        }
                        let result = match result {
                            Ok(Ok(snapshot)) => {
                                voice.advance_room_epoch(snapshot.voice_epoch);
                                convert(&snapshot).map_err(ControlError::Transport)
                            }
                            Ok(Err(code)) => Err(ControlError::Code(code_name(&code))),
                            Err(error) => Err(ControlError::Transport(error.to_string())),
                        };
                        let refresh = tag == Tag::Refresh;
                        // Without the saved identity the session still works with
                        // the default role: ask for the plain room list.
                        let unidentified = tag == Tag::Identify && result.is_err();
                        events.send(NetEvent::Control { tag, result });
                        if refresh {
                            queries.refresh_done();
                        } else if unidentified {
                            queries.rooms_changed();
                        }
                    }
                    RoomUpdate::History(room, result) => {
                        let lines = match result {
                            Ok(Ok(lines)) => Ok(lines
                                .into_iter()
                                .map(|l| model::ChatLine {
                                    author: l.sender,
                                    time: clock(l.unix_ms),
                                    text: l.text,
                                    id: l.id,
                                    own: l.own,
                                })
                                .collect()),
                            Ok(Err(HistoryError::NotInRoom)) => {
                                Err(tr("History is only available in your current room.").into())
                            }
                            Ok(Err(HistoryError::Unavailable)) => {
                                Err(tr("This room keeps no history.").into())
                            }
                            Err(error) => Err(error.to_string()),
                        };
                        events.send(NetEvent::History { room, lines });
                    }
                    RoomUpdate::Chat { room, text, reply } => events.send(match reply {
                        Ok(ChatSubmitReply::Accepted) => NetEvent::ChatSent {
                            room,
                            text,
                            saved: true,
                        },
                        Ok(ChatSubmitReply::HistoryUnavailable) => NetEvent::ChatSent {
                            room,
                            text,
                            saved: false,
                        },
                        Ok(ChatSubmitReply::RoomUnavailable) => NetEvent::ChatRejected {
                            room,
                            text,
                            reason: tr("The room changed or is gone. The message was not sent.")
                                .into(),
                        },
                        Ok(ChatSubmitReply::InvalidMessage) => NetEvent::ChatRejected {
                            room,
                            text,
                            reason: tr("The server refused this message.").into(),
                        },
                        Err(_) => NetEvent::ChatRejected {
                            room,
                            text,
                            reason: tr(
                                "Delivery was not confirmed. Check the chat before sending again.",
                            )
                            .into(),
                        },
                    }),
                }
            }
        })
    };

    let devices = [devices[0].as_deref(), devices[1].as_deref()];
    let audio_events = events.clone();
    let result = match headset::run_online_desktop_audio(
        &socket,
        stream,
        voice,
        voice_done,
        devices,
        |audio| {
            audio_events.send(match audio {
                DesktopAudioEvent::Playback(output) => NetEvent::Playback(output),
                DesktopAudioEvent::PlaybackFailed(error) => NetEvent::PlaybackFailed(error),
                DesktopAudioEvent::Microphone(result) => NetEvent::Microphone(result),
            })
        },
    ) {
        Ok(()) => Ok(()),
        Err(error) => {
            events.send(NetEvent::AudioUnavailable(error.to_string()));
            headset::keep_online_room(&socket, stream, || stop.load(Relaxed))
        }
    };
    let departed = headset::leave_online(&socket, stream);
    links.lock().unwrap().take();
    drop(queries);
    drop(socket);
    let _ = chat_thread.join();
    let _ = room_thread.join();
    result
        .and(departed)
        .map_err(|e| Stage::Session(session_text(e.as_ref())))
}

/// Our model reads the same JSON the server sends, so convert through it.
fn convert(snapshot: &rooms::Snapshot) -> Result<(model::Snapshot, bool), String> {
    let bytes = rooms::encode(snapshot).map_err(|e| e.to_string())?;
    let parsed =
        serde_json::from_slice(&bytes).map_err(|e| trf("Unreadable room list: {0}", &[&e]))?;
    Ok((parsed, snapshot.room_chat_submission))
}

fn code_name(error: &rooms::Error) -> String {
    serde_json::to_value(error)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{error:?}"))
}

/// Plain text for a failed join. Never echoes the password.
fn admission_text(error: &(dyn std::error::Error + 'static)) -> String {
    let text = error.to_string();
    if text.contains("password rejected") {
        return tr("Wrong server password. Ask the server owner for the current one.").into();
    }
    if text.contains("is full") {
        return tr("The server is full. Try again later.").into();
    }
    if text.contains("invalid display name") {
        return tr(
            "Check your name (up to 48 bytes) and the server password (16 to 128 characters).",
        )
        .into();
    }
    let certificate = error.downcast_ref::<quinn::ConnectionError>().is_some_and(|e| {
        matches!(e, quinn::ConnectionError::TransportError(t) if matches!(u64::from(t.code), 0x12a | 0x130))
    }) || text.contains("certificate")
        || text.contains("UnknownIssuer");
    if certificate {
        return tr("Could not verify the server. Choose the server's certificate file or .cvjoin invitation, or check that it is current. The password was not sent.").into();
    }
    if text.contains("did not respond") || text.contains("timed out") {
        return tr("The server did not answer. Check the address and that UDP port is open.")
            .into();
    }
    trf("Could not connect: {0}", &[&text])
}

fn session_text(error: &(dyn std::error::Error + 'static)) -> String {
    let text = error.to_string();
    if text.contains("stopped responding") {
        tr("The server stopped responding.").into()
    } else {
        trf("The connection ended: {0}", &[&text])
    }
}

/// Read a certificate or a `.cvjoin` invitation. An invitation also gives
/// the address.
pub fn read_certificate(path: &Path) -> Result<(Vec<u8>, Option<String>), String> {
    let invite_ext = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(invite::EXTENSION));
    let file = fs::File::open(path).map_err(|e| trf("Could not open the file: {0}", &[&e]))?;
    if invite_ext {
        let (address, certificate) = LocalInvite::read(file)
            .map_err(|e| trf("Not a valid invitation: {0}", &[&e]))?
            .into_parts();
        return Ok((certificate, Some(address.to_string())));
    }
    let bytes = fs::read(path).map_err(|e| trf("Could not read the file: {0}", &[&e]))?;
    if bytes.is_empty() || bytes.len() > 16 * 1024 {
        return Err(tr("This does not look like a server certificate (club-voice.der).").into());
    }
    Ok((bytes, None))
}

/// "HH:MM UTC" for a chat line.
fn clock(unix_ms: u64) -> String {
    let minutes = unix_ms / 60_000;
    format!("{:02}:{:02} UTC", (minutes / 60) % 24, minutes % 60)
}

pub fn now_clock() -> String {
    clock(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64),
    )
}

// ---- per-server identity ---------------------------------------------
// Same key and file layout as the server team's desktop client, so both
// clients present the same identity to a server.

pub(crate) fn server_key(name: &str, certificate: &[u8]) -> String {
    let mut context = digest::Context::new(&digest::SHA256);
    context.update(name.to_ascii_lowercase().as_bytes());
    context.update(&[0]);
    context.update(certificate);
    hex(context.finish().as_ref())
}

fn hosted_key(target: &ServerAddress) -> String {
    let endpoint = format!("{}:{}", target.host(), target.port());
    server_key("hosted", endpoint.as_bytes())
}

fn credential_path(server: &str) -> io::Result<PathBuf> {
    let dir = data_directory()
        .ok_or_else(|| io::Error::other("no data directory"))?
        .join("Club Voice")
        .join("identities");
    fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{server}.key")))
}

fn staged_key(path: &Path, value: &str) -> io::Result<tempfile::NamedTempFile> {
    let mut temp = tempfile::NamedTempFile::new_in(
        path.parent().ok_or_else(|| io::Error::other("missing profile directory"))?,
    )?;
    io::Write::write_all(&mut temp, value.as_bytes())?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn credential(server: &str) -> io::Result<String> {
    let path = credential_path(server)?;
    match fs::read_to_string(&path) {
        Ok(existing) => return validate(existing),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut random = [0u8; 32];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| io::Error::other("no randomness"))?;
    let credential = hex(&random);
    match staged_key(&path, &credential)?.persist_noclobber(&path) {
        Ok(_) => Ok(credential),
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => validate(fs::read_to_string(path)?),
        Err(e) => Err(e.error),
    }
}

pub(crate) fn data_directory() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    return std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    return std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    std::env::var_os("XDG_DATA_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
}

fn validate(existing: String) -> io::Result<String> {
    if existing.len() == 64 && existing.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(existing)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid saved identity",
        ))
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(text, "{b:02x}");
    }
    text
}

pub type DeviceLists = club_voice_client::devices::AudioDevices;

pub fn scan_devices(ctx: egui::Context) -> mpsc::Receiver<Result<DeviceLists, String>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(club_voice_client::devices::enumerate().map_err(|e| e.to_string()));
        ctx.request_repaint();
    });
    rx
}
/// A microphone check on its own capture stream, so it works before
/// connecting and while the voice engine keeps the mic closed. The v5
/// engine stops it after 15 s; dropping the handle stops it sooner.
pub struct MicTest {
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
    rms: Arc<std::sync::atomic::AtomicU64>,
    done: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
}

impl MicTest {
    pub fn start(device: Option<String>, ctx: egui::Context) -> Self {
        let mut test = Self {
            stop: Arc::default(),
            worker: None,
            rms: Arc::default(),
            done: Arc::default(),
            error: Arc::default(),
        };
        let (stop, rms, done, error) = (
            test.stop.clone(),
            test.rms.clone(),
            test.done.clone(),
            test.error.clone(),
        );
        test.worker = Some(thread::spawn(move || {
            let result = headset::test_microphone_rms(device.as_deref(), &stop, |p| {
                rms.store(p, Relaxed);
                ctx.request_repaint();
            });
            if let Err(e) = result {
                *error.lock().unwrap_or_else(|p| p.into_inner()) = Some(e.to_string());
            }
            done.store(true, Relaxed);
            ctx.request_repaint();
        }));
        test
    }

    pub fn stop_and_take_worker(mut self) -> Option<thread::JoinHandle<()>> {
        self.stop.store(true, Relaxed);
        self.worker.take()
    }

    /// Loudest 20 ms RMS in the last 100 ms, 0 to 32768.
    pub fn rms(&self) -> u64 {
        self.rms.load(Relaxed)
    }

    pub fn finished(&self) -> bool {
        self.done.load(Relaxed)
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

impl Drop for MicTest {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

/// Server password limits from the contract, for the start form.
pub fn password_ok(password: &str) -> bool {
    proto::valid_admission_password(password)
}

pub fn name_ok(name: &str) -> bool {
    proto::valid_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_key_matches_reference_layout() {
        // name, NUL, certificate bytes; lower-cased name.
        assert_eq!(
            server_key("Club-Voice.TEST", b"x"),
            server_key("club-voice.test", b"x")
        );
        assert_ne!(server_key("hosted", b"a:1"), server_key("hosted", b"a:2"));
        assert_eq!(server_key("a", b"").len(), 64);
    }

    #[test]
    fn clock_formats_utc() {
        assert_eq!(clock(0), "00:00 UTC");
        assert_eq!(clock((13 * 60 + 5) * 60_000), "13:05 UTC");
    }

    /// Next event that `pick` accepts, skipping others, within 10 s.
    fn wait<T>(s: &Session, what: &str, mut pick: impl FnMut(NetEvent) -> Option<T>) -> T {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match s.events.recv_timeout(left) {
                Ok(e) => {
                    if let Some(v) = pick(e) {
                        return v;
                    }
                }
                Err(_) => panic!("timed out waiting for {what}"),
            }
        }
    }

    fn snapshot(s: &Session, what: &str) -> (Tag, model::Snapshot, bool) {
        wait(s, what, |e| match e {
            NetEvent::Control {
                tag,
                result: Ok((snap, confirmed)),
            } => Some((tag, snap, confirmed)),
            NetEvent::Control {
                tag,
                result: Err(ControlError::Code(c)),
            } if tag != Tag::Identify => panic!("{what}: {tag:?} {c}"),
            _ => None,
        })
    }

    /// Join `room` and wait for that reply (refreshes may arrive first).
    fn join(s: &Session, room: u32, password: &str) -> model::Snapshot {
        let tag = Tag::Join {
            room,
            listener: false,
        };
        assert!(s.control(
            tag.clone(),
            Request::Join {
                room,
                password: password.into()
            }
        ));
        loop {
            let (t, snap, _) = snapshot(s, "join reply");
            if t == tag {
                assert_eq!(snap.current_room, room);
                return snap;
            }
        }
    }

    fn code(s: &Session, what: &str) -> String {
        wait(s, what, |e| match e {
            NetEvent::Control {
                tag,
                result: Err(ControlError::Code(c)),
            } if tag != Tag::Identify => Some(c),
            NetEvent::Control { result: Ok(_), tag }
                if tag != Tag::Refresh && tag != Tag::Identify =>
            {
                panic!("{what}: unexpected success")
            }
            _ => None,
        })
    }

    fn connect(name: &str, password: &str) -> Session {
        let cert = std::env::var("CV_TEST_CERT").expect("CV_TEST_CERT");
        let form = JoinForm {
            address: std::env::var("CV_TEST_ADDR").unwrap_or_else(|_| "127.0.0.1:40772".into()),
            name: name.into(),
            password: password.into(),
            certificate: Some(read_certificate(Path::new(&cert)).unwrap().0),
        };
        Session::connect(form, [None, None], egui::Context::default())
    }

    fn secret(var: &str) -> String {
        let path = std::env::var(var).unwrap_or_else(|_| panic!("{var}"));
        fs::read_to_string(path).unwrap().trim_end().to_string()
    }

    /// The shared scenario against a local `online_host --setup`. Needs
    /// CV_TEST_CERT (club-voice.der), CV_TEST_PASSWORD_FILE and
    /// CV_TEST_OWNER_FILE. Run with `cargo test -p cv-shell-egui -- --ignored`.
    /// Voice falls back to keep-alive where no audio device exists.
    #[test]
    #[ignore]
    fn live_server_scenario() {
        let password = secret("CV_TEST_PASSWORD_FILE");
        // 1. Wrong server password is refused before any room data.
        let wrong = connect("Ada", "not-the-server-password");
        let text = wait(&wrong, "refusal", |e| match e {
            NetEvent::Failed(t) => Some(t),
            NetEvent::Connected => panic!("joined with a wrong password"),
            _ => None,
        });
        assert!(text.starts_with("Wrong server password"), "{text}");
        assert!(!text.contains("not-the-server-password"));

        // 2. Sign in: both land in the Lobby.
        let ada = connect("Ada", &password);
        wait(&ada, "Ada connected", |e| {
            matches!(e, NetEvent::Connected).then_some(())
        });
        let (_, snap, confirmed) = snapshot(&ada, "Ada first rooms");
        assert_eq!(snap.current_room, 0);
        let ada_id = snap.member_id;
        let lin = connect("Lin", &password);
        wait(&lin, "Lin connected", |e| {
            matches!(e, NetEvent::Connected).then_some(())
        });
        let (_, snap, _) = snapshot(&lin, "Lin first rooms");
        assert_eq!(snap.current_room, 0);

        // 3. Team A: chat reaches the other side, the sender gets the ack.
        join(&ada, 1, "");
        let snap = join(&lin, 1, "");
        assert!(
            snap.rooms
                .iter()
                .find(|r| r.id == 1)
                .unwrap()
                .members
                .iter()
                .any(|m| m.id == ada_id)
        );
        assert!(ada.chat(1, "hello Team A".into(), confirmed));
        if confirmed {
            let (room, text) = wait(&ada, "ack", |e| match e {
                NetEvent::ChatSent { room, text, .. } => Some((room, text)),
                NetEvent::ChatRejected { reason, .. } => panic!("{reason}"),
                _ => None,
            });
            assert_eq!((room, text.as_str()), (1, "hello Team A"));
        }
        let (author, text) = wait(&lin, "chat at Lin", |e| match e {
            NetEvent::Chat { author, text } => Some((author, text)),
            _ => None,
        });
        assert_eq!((author.as_str(), text.as_str()), ("Ada", "hello Team A"));

        // 4. Lin moves to Team B: rooms stay separate, and Ada sees the move.
        join(&lin, 2, "");
        wait(&ada, "Ada sees the move", |e| match e {
            NetEvent::Control {
                tag: Tag::Refresh,
                result: Ok((s, _)),
            } => s
                .rooms
                .iter()
                .find(|r| r.id == 2)
                .is_some_and(|r| r.members.iter().any(|m| m.name == "Lin"))
                .then_some(()),
            _ => None,
        });
        assert!(ada.chat(1, "only Team A".into(), confirmed));
        if confirmed {
            wait(&ada, "second ack", |e| {
                matches!(e, NetEvent::ChatSent { .. }).then_some(())
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        while let Ok(e) = lin.events.try_recv() {
            assert!(
                !matches!(e, NetEvent::Chat { .. }),
                "Team A chat leaked into Team B"
            );
        }

        // 5. Locked room: the owner creates one; wrong then right password.
        let owner = secret("CV_TEST_OWNER_FILE");
        assert!(ada.control(
            Tag::Owner,
            Request::AuthenticateOwner { credential: owner }
        ));
        let snap = reply(&ada, &Tag::Owner);
        assert_eq!(snap.role, model::Role::Owner);
        let room_pw = "locked-room-test-1234".to_string();
        let existing = snap
            .rooms
            .iter()
            .find(|r| r.name == "Locked test")
            .map(|r| r.id);
        let locked = match existing {
            Some(id) => id,
            None => {
                let create = Request::Create {
                    name: "Locked test".into(),
                    password: room_pw.clone(),
                    parent: None,
                    access: rooms::RoomAccess::default(),
                };
                let tag = Tag::CreateRoom { name: "Locked test".into() };
                assert!(ada.control(tag.clone(), create));
                let snap = reply(&ada, &tag);
                snap.rooms
                    .iter()
                    .find(|r| r.name == "Locked test")
                    .expect("created")
                    .id
            }
        };
        assert!(lin.control(
            Tag::Join {
                room: locked,
                listener: false
            },
            Request::Join {
                room: locked,
                password: "wrong-password-0000".into()
            }
        ));
        assert_eq!(code(&lin, "wrong room password"), "wrong_password");
        join(&lin, locked, &room_pw);

        // 6. Mute and deafen are local switches on the live voice session.
        ada.voice().set_muted(true);
        ada.voice().set_deafened(true);
        assert!(ada.voice().is_muted());

        // 7. Leave and reconnect: Team A history is still there.
        drop(ada);
        let ada = connect("Ada", &password);
        wait(&ada, "Ada back", |e| {
            matches!(e, NetEvent::Connected).then_some(())
        });
        snapshot(&ada, "Ada rooms again");
        join(&ada, 1, "");
        assert!(ada.history(1));
        let lines = wait(&ada, "history", |e| match e {
            NetEvent::History { room: 1, lines } => Some(lines),
            _ => None,
        })
        .expect("history");
        assert!(
            lines.iter().any(|l| l.text == "hello Team A"),
            "history: {}",
            lines.len()
        );
        eprintln!(
            "scenario passed; chat confirmed by server: {confirmed}; history lines: {}",
            lines.len()
        );
    }

    pub(super) fn join_local(info: &crate::local_server::HostInfo, name: &str) -> (Session, model::Snapshot) {
        let form = JoinForm {
            address: info.address.to_string(),
            name: name.into(),
            password: info.server_password.clone(),
            certificate: Some(info.certificate.clone()),
        };
        let s = Session::connect(form, [None, None], egui::Context::default());
        wait(&s, name, |e| match e {
            NetEvent::Connected => Some(()),
            NetEvent::Failed(t) => panic!("{name}: {t}"),
            _ => None,
        });
        let (_, snap, _) = snapshot(&s, "first rooms");
        (s, snap)
    }

    /// Wait for a reply to `tag` (refreshes may come first).
    pub(super) fn reply(s: &Session, tag: &Tag) -> model::Snapshot {
        loop {
            let (t, snap, _) = snapshot(s, "reply");
            if &t == tag {
                return snap;
            }
        }
    }

    /// Wait until a refresh shows what `ok` looks for.
    fn until(s: &Session, what: &str, ok: impl Fn(&model::Snapshot) -> bool) -> model::Snapshot {
        wait(s, what, |e| match e {
            NetEvent::Control {
                result: Ok((snap, _)),
                ..
            } if ok(&snap) => Some(snap),
            _ => None,
        })
    }

    fn no_chat(s: &Session, what: &str) {
        std::thread::sleep(std::time::Duration::from_millis(600));
        while let Ok(e) = s.events.try_recv() {
            assert!(!matches!(e, NetEvent::Chat { .. }), "{what}");
        }
    }

    /// Run with a scratch profile and CV_TEST_LAN_IP set to this PC's LAN IPv4.
    #[test]
    #[ignore]
    fn embedded_lan_server_accepts_two_clients() {
        use crate::local_server::{LocalServer, Reach};
        let address: std::net::Ipv4Addr = std::env::var("CV_TEST_LAN_IP")
            .expect("CV_TEST_LAN_IP")
            .parse()
            .expect("valid LAN IPv4");
        assert!(address.is_private() && !address.is_loopback());
        let host = LocalServer::start(Reach::Lan(address)).expect("embedded LAN listener starts");
        assert_eq!(host.info.address.ip(), std::net::IpAddr::V4(address));
        assert!(
            host.info
                .invitation
                .as_ref()
                .is_some_and(|path| path.is_file())
        );
        let (first, _) = join_local(&host.info, "LAN test A");
        let std::net::SocketAddr::V4(lan) = host.info.address else {
            unreachable!()
        };
        let link = host.info.guest_link(lan).unwrap();
        let guest = crate::local_server::GuestLink::parse(&link).unwrap();
        let (second, snap) = join_local(
            &crate::local_server::HostInfo {
                address: guest.address.into(),
                certificate: guest.certificate,
                server_password: guest.password,
                owner_password: String::new(),
                invitation: None,
            },
            "LAN test B",
        );
        assert_eq!(snap.role, model::Role::Member);
        assert_eq!(
            snap.rooms
                .iter()
                .find(|room| room.id == snap.current_room)
                .unwrap()
                .members
                .len(),
            2
        );
        assert!(first.chat(snap.current_room, "LAN check".into(), true));
        let received = wait(&second, "chat through LAN address", |event| match event {
            NetEvent::Chat { author, text } => Some((author, text)),
            _ => None,
        });
        assert_eq!(received, ("LAN test A".into(), "LAN check".into()));
    }

    /// Message deletion against the built-in server: members delete only
    /// their own lines, moderators any; readers are told to re-read history.
    /// `XDG_DATA_HOME=$(mktemp -d) cargo test -p cv-shell-egui message_deletion -- --ignored`
    #[test]
    #[ignore]
    fn local_server_message_deletion() {
        use crate::local_server::{LocalServer, Reach};
        let profile = tempfile::tempdir().expect("isolated server profile");
        let host = LocalServer::start_in(Reach::ThisPc, profile.path().to_path_buf())
            .expect("server starts");
        let info = host.info.clone();
        let (owner, _) = join_local(&info, "Olga");
        assert!(owner.control(
            Tag::Owner,
            Request::AuthenticateOwner {
                credential: info.owner_password.clone()
            }
        ));
        let snap = reply(&owner, &Tag::Owner);
        assert!(snap.chat_deletion_supported);
        let (moder, snap) = join_local(&info, "Mira");
        let mira = snap.member_id;
        let (member, snap) = join_local(&info, "Max");
        let room = snap.current_room;
        // All test clients share one key file, which the server lets only
        // one session use; on real PCs each person has their own.
        for (s, key) in [(&moder, "13"), (&member, "14")] {
            assert!(s.control(Tag::Refresh, Request::Identify { credential: key.repeat(32) }));
            until(s, "identified", |_| true);
        }
        let tag = Tag::SetRole { name: "Mira".into() };
        assert!(owner.control(
            tag.clone(),
            Request::SetRole {
                member: mira,
                role: AssignableRole::Moderator
            }
        ));
        reply(&owner, &tag);
        until(&moder, "Mira is moderator", |s| s.role == model::Role::Moderator);
        let send = |s: &Session, text: &str| {
            assert!(s.chat(room, text.into(), true));
            wait(s, "chat confirmed", |e| match e {
                NetEvent::ChatSent { saved: true, .. } => Some(()),
                NetEvent::ChatRejected { reason, .. } => panic!("{reason}"),
                _ => None,
            });
        };
        send(&owner, "line from Olga");
        send(&member, "line from Max");
        let history = |s: &Session| {
            assert!(s.history(room));
            wait(s, "history", |e| match e {
                NetEvent::History { lines: Ok(lines), .. } => Some(lines),
                NetEvent::History { lines: Err(e), .. } => panic!("{e}"),
                _ => None,
            })
        };
        let lines = history(&member);
        let mine: Vec<_> = lines.iter().map(|l| (l.text.as_str(), l.own)).collect();
        assert_eq!(mine, [("line from Olga", false), ("line from Max", true)]);
        let (olga_line, max_line) = (lines[0].id.unwrap(), lines[1].id.unwrap());
        // A member cannot delete someone else's line.
        assert!(member.control(
            Tag::Refresh,
            Request::DeleteMessage { room, message: olga_line }
        ));
        assert_eq!(code(&member, "member deletes Olga's"), "permission_denied");
        // Their own line goes, and the others are told.
        assert!(member.control(
            Tag::DeleteMessage { room },
            Request::DeleteMessage { room, message: max_line }
        ));
        reply(&member, &Tag::DeleteMessage { room });
        wait(&moder, "chat changed", |e| matches!(e, NetEvent::ChatChanged).then_some(()));
        // A moderator deletes anyone's line.
        assert!(moder.control(
            Tag::DeleteMessage { room },
            Request::DeleteMessage { room, message: olga_line }
        ));
        reply(&moder, &Tag::DeleteMessage { room });
        wait(&owner, "chat changed", |e| matches!(e, NetEvent::ChatChanged).then_some(()));
        assert!(history(&owner).is_empty());
        assert!(member.control(
            Tag::Refresh,
            Request::DeleteMessage { room, message: max_line }
        ));
        assert_eq!(code(&member, "deleted twice"), "unknown_message");
        drop((owner, moder, member));
        drop(host);
    }

    /// Owner, moderator and member against the built-in server ("Start your
    /// own server"): roles, room access, closed-room chat, moderation limits,
    /// and rooms plus history after a restart. Writes to the user data folder,
    /// so run it with a scratch one:
    /// `XDG_DATA_HOME=$(mktemp -d) cargo test -p cv-shell-egui three_roles -- --ignored`
    #[test]
    #[ignore]
    fn local_server_three_roles() {
        use crate::local_server::{LocalServer, Reach};
        let mut host = LocalServer::start(Reach::ThisPc).expect("server starts");
        let info = host.info.clone();

        // 1. Owner signs in with the owner password; two more people join.
        let (owner, snap) = join_local(&info, "Olga");
        assert_eq!(snap.role, model::Role::Member);
        assert!(owner.control(
            Tag::Owner,
            Request::AuthenticateOwner {
                credential: info.owner_password.clone()
            }
        ));
        assert_eq!(reply(&owner, &Tag::Owner).role, model::Role::Owner);
        let (moder, snap) = join_local(&info, "Mira");
        let mod_id = snap.member_id;
        let (member, snap) = join_local(&info, "Max");
        let member_id = snap.member_id;

        // 2. A member cannot hand out rights or create rooms.
        assert!(member.control(
            Tag::Refresh,
            Request::Grant {
                member: member_id,
                privilege: Privilege::Moderate,
                enabled: true
            }
        ));
        assert_eq!(code(&member, "member grants"), "permission_denied");
        assert!(member.control(
            Tag::Refresh,
            Request::Create {
                name: "Mine".into(),
                password: String::new(),
                parent: None,
                access: RoomAccess::default()
            }
        ));
        assert_eq!(code(&member, "member creates"), "permission_denied");

        // 3. The owner makes Mira a moderator; she sees it.
        let tag = Tag::Grant {
            name: "Mira".into(),
            moderate: true,
            enabled: true,
        };
        assert!(owner.control(
            tag.clone(),
            Request::Grant {
                member: mod_id,
                privilege: Privilege::Moderate,
                enabled: true
            }
        ));
        reply(&owner, &tag);
        until(&moder, "Mira is moderator", |s| {
            s.role == model::Role::Moderator
        });

        // A moderator cannot assign roles. The owner can assign Admin and
        // change back to Moderator in one request, without a mixed state.
        assert!(moder.control(
            Tag::SetRole { name: "Max".into() },
            Request::SetRole {
                member: member_id,
                role: AssignableRole::Admin,
            }
        ));
        assert_eq!(code(&moder, "moderator assigns admin"), "permission_denied");
        let tag = Tag::SetRole {
            name: "Mira".into(),
        };
        assert!(owner.control(
            tag.clone(),
            Request::SetRole {
                member: mod_id,
                role: AssignableRole::Admin,
            }
        ));
        assert!(reply(&owner, &tag).role_selection_supported);
        until(&moder, "Mira is admin", |snap| {
            snap.role == model::Role::RoomManagerModerator
        });
        assert!(owner.control(
            tag.clone(),
            Request::SetRole {
                member: mod_id,
                role: AssignableRole::Moderator,
            }
        ));
        reply(&owner, &tag);
        until(&moder, "Mira is moderator again", |snap| {
            snap.role == model::Role::Moderator
        });

        // 4. Rooms: role-only, password, role+password, and a subroom.
        let pw = "closed-room-password-1".to_string();
        let staff = "Staff";
        let mut ids = std::collections::BTreeMap::new();
        for (name, password, role, parent) in [
            (staff, "", true, None),
            ("Closed", pw.as_str(), false, None),
            ("Vault", pw.as_str(), true, None),
        ]
        .into_iter()
        .chain([("Closed side", "", false, Some("Closed"))])
        {
            let parent = parent.map(|p| ids[p]);
            let tag = Tag::CreateRoom { name: name.into() };
            assert!(owner.control(
                tag.clone(),
                Request::Create {
                    name: name.into(),
                    password: password.into(),
                    parent,
                    access: RoomAccess {
                        manager_entry: role,
                        manager_voice: false
                    },
                }
            ));
            let snap = reply(&owner, &tag);
            let room = snap.rooms.iter().find(|r| r.name == name).expect("created");
            assert_eq!(room.parent, parent);
            assert_eq!(room.locked, !password.is_empty());
            ids.insert(name, room.id);
        }
        let try_join = |s: &Session, room: u32, password: &str| {
            assert!(s.control(
                Tag::Join {
                    room,
                    listener: false
                },
                Request::Join {
                    room,
                    password: password.into()
                }
            ));
        };
        try_join(&member, ids[staff], "");
        assert_eq!(code(&member, "member into Staff"), "entry_restricted");
        try_join(&member, ids["Vault"], &pw);
        assert_eq!(code(&member, "member into Vault"), "entry_restricted");
        try_join(&member, ids["Closed"], "wrong-password-0000");
        assert_eq!(code(&member, "wrong password"), "wrong_password");
        join(&owner, ids["Vault"], &pw);

        // 5. Closed room chat: no history and no live lines for outsiders.
        join(&owner, ids["Closed"], &pw);
        assert!(owner.chat(ids["Closed"], "only for Closed".into(), true));
        wait(&owner, "ack", |e| match e {
            NetEvent::ChatSent { .. } => Some(()),
            NetEvent::ChatRejected { reason, .. } => panic!("{reason}"),
            _ => None,
        });
        no_chat(&member, "Closed chat reached the Lobby");
        assert!(member.history(ids["Closed"]));
        let refused = wait(&member, "history refused", |e| match e {
            NetEvent::History { room, lines } if room == ids["Closed"] => Some(lines),
            _ => None,
        });
        assert!(refused.is_err(), "outsider got Closed history");
        assert!(member.chat(ids["Closed"], "sneak in".into(), true));
        wait(&member, "outsider line refused", |e| match e {
            NetEvent::ChatRejected { .. } => Some(()),
            NetEvent::ChatSent { .. } => panic!("outsider wrote into Closed"),
            _ => None,
        });

        // A moderator sees the restriction separately from the member's local mute.
        assert!(moder.control(
            Tag::ServerVoice,
            Request::SetServerVoice {
                member: member_id,
                mic_muted: true,
                deafened: false
            },
        ));
        let snap = reply(&moder, &Tag::ServerVoice);
        let flags = snap
            .rooms
            .iter()
            .flat_map(|r| &r.members)
            .find(|m| m.id == member_id)
            .and_then(|m| m.server_voice)
            .expect("server mute present");
        assert!(flags.mic_muted && !flags.deafened);
        assert!(moder.control(
            Tag::ServerVoice,
            Request::SetServerVoice {
                member: member_id,
                mic_muted: false,
                deafened: false
            },
        ));
        reply(&moder, &Tag::ServerVoice);
        assert!(member.control(Tag::ListBans, Request::ListBans { after: None }));
        assert_eq!(code(&member, "member lists bans"), "permission_denied");
        assert!(moder.control(Tag::ListBans, Request::ListBans { after: None }));
        let page = wait(&moder, "moderator sees ban list", |e| match e {
            NetEvent::Bans(page) => Some(page),
            _ => None,
        });
        assert!(page.entries.is_empty() && page.next_after.is_none());

        // 6. Moderation: Mira moves Max, cannot touch the owner, Max cannot act.
        let tag = Tag::Move {
            name: "Max".into(),
            room: 1,
        };
        assert!(moder.control(
            tag.clone(),
            Request::Move {
                member: member_id,
                room: 1
            }
        ));
        reply(&moder, &tag);
        until(&member, "Max moved", |s| s.current_room == 1);
        let owner_id = until(&moder, "owner listed", |s| {
            s.rooms
                .iter()
                .any(|r| r.members.iter().any(|m| m.role == model::Role::Owner))
        })
        .rooms
        .iter()
        .flat_map(|r| &r.members)
        .find(|m| m.role == model::Role::Owner)
        .unwrap()
        .id;
        assert!(moder.control(Tag::Refresh, Request::Kick { member: owner_id }));
        assert_eq!(code(&moder, "mod kicks owner"), "permission_denied");
        assert!(member.control(Tag::Refresh, Request::Kick { member: mod_id }));
        assert_eq!(code(&member, "member kicks mod"), "permission_denied");
        let tag = Tag::Kick { name: "Max".into() };
        assert!(moder.control(tag.clone(), Request::Kick { member: member_id }));
        reply(&moder, &tag);
        wait(&member, "Max disconnected", |e| {
            matches!(e, NetEvent::Ended(_)).then_some(())
        });

        // 7. Owner edits a room: rename, drop the password, keep it role-free.
        let tag = Tag::EditRoom {
            name: "Closed side 2".into(),
        };
        assert!(owner.control(
            tag.clone(),
            Request::Edit {
                room: ids["Closed side"],
                name: "Closed side 2".into(),
                password: None,
                parent: Some(ids["Closed"]),
                access: RoomAccess::default(),
            }
        ));
        assert!(
            reply(&owner, &tag)
                .rooms
                .iter()
                .any(|r| r.name == "Closed side 2")
        );

        // 8. Stop and start again: rooms and the Closed history are still there.
        drop((owner, moder, member));
        host.stop();
        let host = LocalServer::start(Reach::ThisPc).expect("restart");
        assert_eq!(host.info.certificate, info.certificate, "same certificate");
        let (owner, snap) = join_local(&host.info, "Olga");
        for name in [staff, "Closed", "Vault", "Closed side 2"] {
            assert!(
                snap.rooms.iter().any(|r| r.name == name),
                "{name} lost on restart"
            );
        }
        join(&owner, ids["Closed"], &pw);
        assert!(owner.history(ids["Closed"]));
        let lines = wait(&owner, "history after restart", |e| match e {
            NetEvent::History { room, lines } if room == ids["Closed"] => Some(lines),
            _ => None,
        })
        .expect("history");
        assert!(lines.iter().any(|l| l.text == "only for Closed"));
        eprintln!("three roles passed on {}", host.info.address);
    }

    #[test]
    fn error_codes_are_snake_case() {
        assert_eq!(code_name(&rooms::Error::WrongPassword), "wrong_password");
        assert_eq!(
            code_name(&rooms::Error::RoomHasChildren),
            "room_has_children"
        );
    }
}
