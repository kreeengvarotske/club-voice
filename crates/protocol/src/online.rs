//! Shared limits and admission framing for the QUIC voice pilot.
use crate::{
    JoinRequest,
    media::{MAX_GROUP_DATAGRAM, ROOM_VOICE_LIMIT},
};
use std::{
    io::{self, IsTerminal, Write},
    sync::Arc,
    time::Duration,
};
pub mod discovery;
pub mod invite;
pub mod rooms;

pub const ALPN: &[u8] = b"club-voice-online/5";
pub const DEFAULT_PORT: u16 = 40772;
pub const ADMISSION_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_JOIN_BYTES: usize = 48 + 1 + 128;
pub const MAX_CHAT_BYTES: usize = 512;
pub const MAX_CHAT_RELAY_BYTES: usize = 48 + 1 + MAX_CHAT_BYTES;
pub const CHAT_TIMEOUT: Duration = Duration::from_secs(2);
pub const ROOMS_CHANGED: &[u8] = b"\0rooms-changed";
/// Sent on the notification stream after a message was deleted from a room
/// the receiver can read. Fetch that room's history again on receipt.
pub const CHAT_CHANGED: &[u8] = b"\0chat-changed";
pub const CHAT_HISTORY_LIMIT: usize = 32;
pub const CHAT_HISTORY_BYTES: usize = 40 * 1024;
const HISTORY_PREFIX: &[u8; 4] = b"CVH1";
const CHAT_SUBMIT_PREFIX: &[u8; 4] = b"CVS1";

#[derive(serde::Serialize, serde::Deserialize)]
pub struct ChatLine {
    pub sender: String,
    pub text: String,
    pub unix_ms: u64,
    /// Stable ID within the room's saved history, for `delete_message`.
    /// Missing on servers that cannot delete messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// True when the reader wrote this message (same identity).
    #[serde(default, skip_serializing_if = "is_false")]
    pub own: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HistoryError {
    NotInRoom,
    Unavailable,
}

pub type HistoryReply = Result<Vec<ChatLine>, HistoryError>;

#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChatSubmitReply {
    Accepted,
    HistoryUnavailable,
    RoomUnavailable,
    InvalidMessage,
}

pub fn chat_submission(room: u32, text: &str) -> Vec<u8> {
    let mut request = Vec::with_capacity(8 + text.len());
    request.extend_from_slice(CHAT_SUBMIT_PREFIX);
    request.extend_from_slice(&room.to_be_bytes());
    request.extend_from_slice(text.as_bytes());
    request
}

pub fn parse_chat_submission(request: &[u8]) -> Option<(u32, &[u8])> {
    let (room, text) = request
        .strip_prefix(CHAT_SUBMIT_PREFIX)?
        .split_at_checked(4)?;
    Some((u32::from_be_bytes(room.try_into().ok()?), text))
}

pub fn history_request(room: u32) -> [u8; 8] {
    let mut request = [0; 8];
    request[..4].copy_from_slice(HISTORY_PREFIX);
    request[4..].copy_from_slice(&room.to_be_bytes());
    request
}

pub fn history_room(request: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(
        request.strip_prefix(HISTORY_PREFIX)?.try_into().ok()?,
    ))
}

pub fn transport() -> Arc<quinn::TransportConfig> {
    let mut config = quinn::TransportConfig::default();
    config
        .max_concurrent_bidi_streams(1u32.into())
        .max_concurrent_uni_streams(1u32.into())
        .stream_receive_window(4096u32.into())
        .receive_window(8192u32.into())
        .max_idle_timeout(Some(
            quinn::IdleTimeout::try_from(Duration::from_secs(15)).unwrap(),
        ))
        .datagram_receive_buffer_size(Some(MAX_GROUP_DATAGRAM * (ROOM_VOICE_LIMIT - 1) * 3))
        .datagram_send_buffer_size(MAX_GROUP_DATAGRAM * (ROOM_VOICE_LIMIT - 1));
    Arc::new(config)
}

pub fn valid_invite(password: &str) -> bool {
    (16..=128).contains(&password.len()) && !password.contains('\0')
}

pub fn valid_admission_password(password: &str) -> bool {
    password.is_empty() || valid_invite(password)
}

pub fn prompt_password() -> io::Result<String> {
    print!("Online server password: ");
    io::stdout().flush()?;
    if io::stdin().is_terminal() {
        return rpassword::read_password();
    }
    let mut password = String::new();
    if io::stdin().read_line(&mut password)? == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "input closed"));
    }
    Ok(password.trim_end_matches(['\r', '\n']).to_owned())
}

pub fn decode_join(bytes: &[u8]) -> Option<JoinRequest> {
    let (name, password) = std::str::from_utf8(bytes).ok()?.split_once('\0')?;
    (valid_name(name) && valid_admission_password(password)).then(|| JoinRequest {
        display_name: name.into(),
        password: password.into(),
    })
}

pub fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 48 && !name.chars().any(char::is_control)
}

pub fn valid_chat(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_CHAT_BYTES && !text.chars().any(char::is_control)
}

pub async fn send_chat(connection: &quinn::Connection, message: &[u8]) -> io::Result<()> {
    let mut stream = connection.open_uni().await.map_err(io::Error::other)?;
    stream.write_all(message).await.map_err(io::Error::other)?;
    stream.finish().map_err(io::Error::other)?;
    match stream.stopped().await.map_err(io::Error::other)? {
        None => Ok(()),
        Some(_) => Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "chat stream stopped",
        )),
    }
}

pub fn admission_ack(stream: u64) -> [u8; 12] {
    let mut bytes = *b"CV2A00000000";
    bytes[4..].copy_from_slice(&stream.to_be_bytes());
    bytes
}

pub fn admission_stream(bytes: &[u8]) -> Option<u64> {
    let id = u64::from_be_bytes(bytes.strip_prefix(b"CV2A")?.try_into().ok()?);
    (id != 0).then_some(id)
}
