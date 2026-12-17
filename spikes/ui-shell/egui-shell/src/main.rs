//! Club Voice main window shell on egui/eframe (immediate mode, glow backend).
//!
//! Menus follow the mockups: participant, room, password, server, devices and
//! plain-language errors. An in-process `MockServer` stands in for the v5
//! server so permission checks and error codes can be tried without a network.

// No console window for testers; redirected stdout still receives the report.
#![windows_subsystem = "windows"]

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

mod admin;
mod audio_check;
#[cfg(windows)]
mod background_keys;
mod groups;
mod i18n;
mod last_login;
mod local_server;
mod net;
mod settings;

use cv_ui_model as model;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, RichText, Sense, Stroke, Vec2,
};
use i18n::{Lang, tr, trf};
use model::{
    DirectMessages, LocalState, MemberId, MockServer, Options, Role, RoomId, RowKind, Scenario,
};

/// Voice activity opens the mic above this level (dBFS) unless you change
/// the sensitivity. The v5 engine accepts -60 to -15; -45 passes normal
/// speech and drops room hiss.
const VOICE_ACTIVITY_DB: i32 = settings::DEFAULT_VOICE_ACTIVITY_DB;

/// Window colours for one theme. Read them through `pal()`, which follows
/// the theme picked in Settings.
struct Palette {
    bar: Color32,
    sidebar: Color32,
    center: Color32,
    raised: Color32,
    hover: Color32,
    line: Color32,
    text: Color32,
    muted: Color32,
    dim: Color32,
    accent: Color32,
    /// Text drawn on an `accent` fill.
    on_accent: Color32,
    active_row: Color32,
    speaking: Color32,
    off: Color32,
    danger: Color32,
    /// Your own chat bubbles.
    own_bubble: Color32,
    /// The faint chat background pattern.
    pattern: Color32,
}

const DARK: Palette = Palette {
    bar: Color32::from_rgb(0x0B, 0x0D, 0x10),
    sidebar: Color32::from_rgb(0x13, 0x17, 0x1C),
    center: Color32::from_rgb(0x17, 0x1B, 0x21),
    raised: Color32::from_rgb(0x20, 0x25, 0x2D),
    hover: Color32::from_rgb(0x2B, 0x31, 0x3A),
    line: Color32::from_rgb(0x2A, 0x30, 0x3A),
    text: Color32::from_rgb(0xE6, 0xE8, 0xEB),
    muted: Color32::from_rgb(0x9A, 0xA3, 0xAE),
    dim: Color32::from_rgb(0x6B, 0x73, 0x7E),
    accent: Color32::from_rgb(0xF5, 0xB0, 0x41),
    on_accent: Color32::from_rgb(0x0B, 0x0D, 0x10),
    active_row: Color32::from_rgb(0x2A, 0x24, 0x18),
    speaking: Color32::from_rgb(0x4F, 0xD1, 0xA5),
    off: Color32::from_rgb(0xFF, 0x8A, 0x80),
    danger: Color32::from_rgb(0xC6, 0x2F, 0x35),
    own_bubble: Color32::from_rgb(0x33, 0x2B, 0x1C),
    pattern: Color32::from_rgb(0x1D, 0x22, 0x29),
};

const LIGHT: Palette = Palette {
    bar: Color32::from_rgb(0xE9, 0xEC, 0xF0),
    sidebar: Color32::from_rgb(0xF3, 0xF5, 0xF7),
    center: Color32::from_rgb(0xFA, 0xFB, 0xFC),
    raised: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    hover: Color32::from_rgb(0xE2, 0xE6, 0xEB),
    line: Color32::from_rgb(0xD5, 0xDA, 0xE1),
    text: Color32::from_rgb(0x1B, 0x1F, 0x24),
    muted: Color32::from_rgb(0x5B, 0x64, 0x70),
    dim: Color32::from_rgb(0x86, 0x8E, 0x99),
    accent: Color32::from_rgb(0xB8, 0x6E, 0x00),
    on_accent: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    active_row: Color32::from_rgb(0xFB, 0xEC, 0xCC),
    speaking: Color32::from_rgb(0x12, 0x8F, 0x64),
    off: Color32::from_rgb(0xC6, 0x3A, 0x30),
    danger: Color32::from_rgb(0xC6, 0x2F, 0x35),
    own_bubble: Color32::from_rgb(0xFD, 0xF1, 0xD8),
    pattern: Color32::from_rgb(0xEE, 0xF0, 0xF3),
};

static LIGHT_THEME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn pal() -> &'static Palette {
    if LIGHT_THEME.load(std::sync::atomic::Ordering::Relaxed) {
        &LIGHT
    } else {
        &DARK
    }
}

const MENU_WIDTH: f32 = 340.0;
const MEMBERS_WIDTH: f32 = 248.0;
const VOICE_ICON_SIZE: f32 = 22.0;
/// Below this window width the member list hides so the chat stays usable.
const MEMBERS_MIN_WINDOW: f32 = 1000.0;
/// Below this width (in points, so also at large interface sizes) bars drop
/// their secondary labels.
const COMPACT_WIDTH: f32 = 900.0;
/// Wait before reading the room history again after a live message, so a
/// burst of messages costs one read.
const HISTORY_REFRESH_DELAY: Duration = Duration::from_millis(800);
const DEMO_REPLY_AFTER: Duration = Duration::from_millis(1500);
const DEMO_REPLIES: [&str; 5] = [
    "Ok!",
    "Got it, thanks.",
    "Sure, one sec.",
    "Привет! Сейчас подойду.",
    "Can you hear me in Team A?",
];
/// Room open/close animation (arrow turn and list slide).
const ROOM_ANIMATION: f32 = 0.1;
const TOAST_TIME: Duration = Duration::from_secs(6);
const LOBBY: RoomId = 0;
const SERVER_NAME: &str = "Arena Club";
const SERVER_ADDR: &str = "192.168.1.20:40772";
const NOT_IN_BUILD: &str = "Not in this test build yet";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Popover {
    Member {
        id: MemberId,
        anchor: Pos2,
        moving: bool,
    },
    Room {
        id: RoomId,
        anchor: Pos2,
    },
    Server {
        anchor: Pos2,
    },
}

struct PasswordPrompt {
    room: RoomId,
    text: String,
    show: bool,
    listener: bool,
    error: Option<String>,
}

#[derive(Debug, Clone)]
enum Confirm {
    Kick { member: MemberId, name: String },
    /// `index` finds the line in the demo; `id` names it to the server.
    DeleteMessage {
        room: RoomId,
        index: usize,
        id: Option<u64>,
        preview: String,
        own: bool,
    },
    DeleteRoom { room: RoomId, name: String },
    Disconnect,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum TalkMode {
    PushToTalk,
    VoiceActivity,
}

struct Toast {
    title: String,
    hint: String,
    error: bool,
    until: Duration,
}

/// What a click in the room tree asks for, applied after drawing.
#[derive(Default)]
struct TreeOut {
    toggle: Option<RoomId>,
    open: Option<Popover>,
    join: Option<RoomId>,
    create_temp: bool,
}

/// Work queued while drawing and applied once the frame's widgets are done,
/// so menus never mutate the snapshot they are iterating.
enum Action {
    Join {
        room: RoomId,
        password: String,
        listener: bool,
    },
    Move {
        member: MemberId,
        room: RoomId,
    },
    Kick(MemberId),
    DeleteRoom(RoomId),
    Disconnect,
    Reconnect,
    CopyInvite,
    ExitDemo,
    CreateTemporary {
        name: String,
        password: String,
    },
    /// Copy a link that opens this room on this server.
    InviteLink(RoomId),
    /// Demo only: ask someone to come to your room.
    InviteMember(MemberId),
    /// Server management panel (owner and room managers).
    CreateRoom {
        name: String,
        password: String,
        parent: Option<RoomId>,
        access: model::Access,
    },
    EditRoom {
        room: RoomId,
        name: String,
        /// `None` keeps the current password; `Some("")` removes it.
        password: Option<String>,
        parent: Option<RoomId>,
        access: model::Access,
    },
    SetRole {
        member: MemberId,
        role: net::AssignableRole,
    },
    DeleteMessage {
        room: RoomId,
        index: usize,
        id: Option<u64>,
    },
    Grant {
        member: MemberId,
        moderate: bool,
        enabled: bool,
    },
    /// Start the built-in server and join it as owner.
    HostServer(local_server::Reach),
    StopServer,
}

/// A key with modifiers, pressed while the Club Voice window is focused.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Bind {
    key: egui::Key,
    mods: egui::Modifiers,
}

impl Bind {
    const fn plain(key: egui::Key) -> Self {
        Self {
            key,
            mods: egui::Modifiers::NONE,
        }
    }

    const fn ctrl(key: egui::Key) -> Self {
        Self {
            key,
            mods: egui::Modifiers::COMMAND,
        }
    }

    fn text(self) -> String {
        let mut t = String::new();
        if self.mods.command || self.mods.ctrl {
            t.push_str("Ctrl+");
        }
        if self.mods.alt {
            t.push_str("Alt+");
        }
        if self.mods.shift {
            t.push_str("Shift+");
        }
        t.push_str(self.key.name());
        t
    }

    /// Reads `text()` back ("Ctrl+Shift+F8").
    fn parse(text: &str) -> Option<Self> {
        let mut mods = egui::Modifiers::NONE;
        let mut parts: Vec<&str> = text.split('+').collect();
        let key = egui::Key::from_name(parts.pop()?)?;
        for p in parts {
            match p {
                "Ctrl" => mods.command = true,
                "Alt" => mods.alt = true,
                "Shift" => mods.shift = true,
                _ => return None,
            }
        }
        Some(Self { key, mods })
    }

    fn function_key(self) -> bool {
        self.key.name().starts_with('F')
            && self.key.name().len() > 1
            && self.key.name()[1..].chars().all(|c| c.is_ascii_digit())
    }

    /// Pressed this frame with exactly these modifiers.
    fn pressed(self, i: &egui::InputState) -> bool {
        i.key_pressed(self.key) && i.modifiers.matches_logically(self.mods)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum BindSlot {
    PushToTalk,
    Mute,
    Deafen,
    VolumeUp,
    VolumeDown,
}

impl BindSlot {
    const ALL: [Self; 5] = [
        Self::PushToTalk,
        Self::Mute,
        Self::Deafen,
        Self::VolumeUp,
        Self::VolumeDown,
    ];

    fn label(self) -> &'static str {
        tr(match self {
            Self::PushToTalk => "Push to talk (hold)",
            Self::Mute => "Mute or unmute mic",
            Self::Deafen => "Toggle sound",
            Self::VolumeUp => "Volume up",
            Self::VolumeDown => "Volume down",
        })
    }

    /// Name in the settings file.
    fn id(self) -> &'static str {
        match self {
            Self::PushToTalk => "push_to_talk",
            Self::Mute => "mute",
            Self::Deafen => "deafen",
            Self::VolumeUp => "volume_up",
            Self::VolumeDown => "volume_down",
        }
    }

    fn hint(self) -> &'static str {
        tr(match self {
            Self::PushToTalk => "Hold to talk when \"Push to talk\" is on.",
            Self::Mute => "Turns your microphone off or on.",
            Self::Deafen => "Turns incoming sound off or on.",
            Self::VolumeUp => "Everyone louder for you, 10% a press.",
            Self::VolumeDown => "Everyone quieter for you, 10% a press.",
        })
    }

    fn default_bind(self) -> Bind {
        match self {
            Self::PushToTalk => Bind::plain(egui::Key::F8),
            Self::Mute => Bind::plain(egui::Key::F9),
            Self::Deafen => Bind::plain(egui::Key::F10),
            Self::VolumeUp => Bind::ctrl(egui::Key::ArrowUp),
            Self::VolumeDown => Bind::ctrl(egui::Key::ArrowDown),
        }
    }
}

const VOLUME_STEP: u8 = 10;

/// The "Create temporary room" dialog.
struct TempRoomForm {
    name: String,
    password: String,
    show: bool,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SettingsPage {
    Appearance,
    Sound,
    Keys,
    Connection,
    /// Server pages, for the owner, admins, moderators and room managers.
    Rooms,
    Roles,
    People,
    Bans,
}

impl SettingsPage {
    const USER: [Self; 4] = [Self::Appearance, Self::Sound, Self::Keys, Self::Connection];
    const SERVER: [Self; 4] = [Self::Rooms, Self::Roles, Self::People, Self::Bans];

    fn label(self) -> &'static str {
        match self {
            Self::Appearance => tr("Appearance"),
            Self::Sound => tr("Sound"),
            Self::Keys => tr("Keyboard shortcuts"),
            Self::Connection => tr("Connection"),
            Self::Rooms => tr("Rooms"),
            Self::Roles => tr("Roles"),
            Self::People => tr("People"),
            Self::Bans => tr("Bans"),
        }
    }

    fn is_server(self) -> bool {
        Self::SERVER.contains(&self)
    }
}

struct ShellApp {
    options: Options,
    server: MockServer,
    local: LocalState,
    stats: model::FrameStats,
    /// Unsent room chat text, kept per room so it never follows you into
    /// another room. Cleared when the line is sent.
    room_drafts: BTreeMap<RoomId, String>,
    popover: Option<Popover>,
    popover_frame: u64,
    password: Option<PasswordPrompt>,
    confirm: Option<Confirm>,
    toasts: Vec<Toast>,
    pending: Vec<Action>,
    connected: bool,
    listener: bool,
    talk_mode: TalkMode,
    frame_no: u64,
    last_tick: u64,
    debug_repaint: bool,
    /// Showing the made-up club. Off at launch unless `--demo` is given:
    /// the app starts empty, with the start screen in the middle.
    demo: bool,
    demo_role: Role,
    address: String,
    nickname: String,
    /// Optional name shown instead of the address.
    server_name: String,
    /// Private conversations. `chat_tab` is the one on screen; `None` is the
    /// room chat.
    dms: DirectMessages,
    chat_tab: Option<MemberId>,
    /// Unsent private text, kept per recipient.
    dm_drafts: BTreeMap<MemberId, String>,
    /// Demo only: canned answers delivered after a short delay.
    replies: Vec<(Duration, MemberId)>,
    reply_no: usize,
    member_filter: String,
    show_members: bool,
    /// Set from inside a menu; the conversation opens after drawing.
    pending_dm: Option<MemberId>,
    // ---- real server (v5) ----
    online: Option<net::Session>,
    /// Interface scale in use (egui zoom factor).
    scale: f32,
    scale_applied: bool,
    /// Size of chat message text, in points before scaling.
    message_size: f32,
    light_theme: bool,
    /// Faint wallpaper behind the chat.
    chat_pattern: bool,
    settings_page: Option<SettingsPage>,
    groups: groups::Editor,
    remember_last_connection: bool,
    mic_live_level: Option<(std::time::Instant, u64)>,
    /// The scale dialog is open with this value; nothing changes until Save.
    scale_preview: Option<f32>,
    binds: BTreeMap<u8, Option<Bind>>,
    /// Waiting for a key for this action (Devices -> Keys).
    capturing: Option<BindSlot>,
    #[cfg(windows)]
    background_keys: Option<background_keys::BackgroundKeys>,
    /// Everyone's volume for you, 0 to 100%.
    output_volume: u8,
    /// Chats you looked at, like browser history: back and forward with the
    /// side mouse buttons. `None` is the room chat.
    chat_history: Vec<Option<MemberId>>,
    chat_history_pos: usize,
    temp_form: Option<TempRoomForm>,
    /// Room to open after connecting from an invite link.
    invite_room: Option<RoomId>,
    /// Demo only: invited people arriving after a short delay.
    arrivals: Vec<(Duration, MemberId, RoomId)>,
    /// Height of each room's people and subrooms, measured while animating.
    room_heights: BTreeMap<RoomId, f32>,
    ctx: Option<egui::Context>,
    /// Set after a live session ends: why, shown with Reconnect.
    disconnected: Option<String>,
    /// The session finished joining; rooms and chat are live.
    live: bool,
    server_password: String,
    certificate_path: String,
    pinned_certificate: Option<Vec<u8>>,
    public_endpoint: String,
    join_error: Option<String>,
    /// Kept in memory only, for Reconnect.
    last_form: Option<net::JoinForm>,
    last_join_as_host: bool,
    /// Start screen details to remember once this connection succeeds.
    pending_login: Option<last_login::LastLogin>,
    /// Owner password typed on the start screen. Memory only, never saved.
    owner_password: String,
    transfer: net::transfer::Transfer,
    /// Owner password used by the current connection (and Reconnect).
    owner_auth: Option<String>,
    /// The built-in server, while it runs.
    local_server: Option<local_server::LocalServer>,
    /// Start screen choice for the built-in server.
    host_lan: bool,
    host_ip: String,
    admin: admin::AdminPanel,
    ban_form: Option<admin::BanForm>,
    /// The server acknowledges room chat lines (`room_chat_submission`).
    chat_confirmed: bool,
    /// A room line waiting for the server's acknowledgement.
    chat_pending: Option<RoomId>,
    history_note: Option<String>,
    /// When to fetch the current room's history again, so live lines get
    /// their IDs (for deleting) and deleted lines disappear.
    history_refresh_at: Option<Duration>,
    history_refreshing: bool,
    /// Live lines that arrived after the refresh request went out.
    live_since_refresh: usize,
    mic_pending: bool,
    // Latest user intent, including a second toggle while the device is opening.
    mic_target: bool,
    mic_feedback_pending: bool,
    /// The mic was on when sound went off; sound on turns it back on.
    mic_before_deafen: bool,
    audio_note: Option<String>,
    playback: Option<String>,
    output_retry: Option<std::time::Instant>,
    devices: Option<Result<net::DeviceLists, String>>,
    device_scan: Option<std::sync::mpsc::Receiver<Result<net::DeviceLists, String>>>,
    next_device_scan: std::time::Instant,
    applied_devices: [Option<String>; 2],
    connection_sounds: bool,
    connection_sound: Option<audio_check::ConnectionSound>,
    /// Microphone check running from the devices menu.
    mic_test: Option<net::MicTest>,
    /// Headphone or echo check running from the devices menu.
    audio_check: Option<audio_check::AudioCheck>,
    /// Voice activity threshold in dBFS: the mic sensitivity setting.
    vad_db: i32,
    /// Mic volume in percent, 0 to 200: how loud others hear you.
    mic_volume: u8,
    input_profile: u8,
    denoise: bool,
    auto_gain: bool,
    /// Voice frames sent so far, to light your own ring while you talk.
    last_sent: u64,
    last_presence: Option<model::VoicePresence>,
    next_presence_attempt: std::time::Instant,
    sending_until: Option<std::time::Instant>,
    mic_choice: Option<String>,
    out_choice: Option<String>,
    /// Interface language; `None` follows the system language.
    language: Option<Lang>,
}

impl ShellApp {
    fn new(options: Options) -> Self {
        let mut server = MockServer::demo(options.role);
        server.snapshot = model::empty_snapshot();
        let mut app = Self {
            stats: model::FrameStats::new("egui", options.scenario),
            room_drafts: BTreeMap::new(),
            popover: None,
            popover_frame: 0,
            password: None,
            confirm: None,
            toasts: Vec::new(),
            pending: Vec::new(),
            connected: true,
            listener: false,
            talk_mode: TalkMode::PushToTalk,
            frame_no: 0,
            last_tick: u64::MAX,
            debug_repaint: std::env::var_os("CV_DEBUG_REPAINT").is_some(),
            demo: false,
            demo_role: options.role,
            address: String::new(),
            nickname: String::new(),
            server_name: String::new(),
            dms: DirectMessages::default(),
            chat_tab: None,
            dm_drafts: BTreeMap::new(),
            replies: Vec::new(),
            reply_no: 0,
            member_filter: String::new(),
            show_members: true,
            pending_dm: None,
            online: None,
            scale: 1.0,
            scale_applied: false,
            message_size: settings::DEFAULT_MESSAGE_SIZE,
            light_theme: false,
            chat_pattern: true,
            settings_page: None,
            groups: Default::default(),
            remember_last_connection: true,
            mic_live_level: None,
            scale_preview: None,
            binds: BindSlot::ALL
                .iter()
                .map(|s| (*s as u8, Some(s.default_bind())))
                .collect(),
            capturing: None,
            #[cfg(windows)]
            background_keys: None,
            output_volume: 100,
            chat_history: vec![None],
            chat_history_pos: 0,
            temp_form: None,
            invite_room: None,
            arrivals: Vec::new(),
            room_heights: BTreeMap::new(),
            ctx: None,
            disconnected: None,
            live: false,
            server_password: String::new(),
            certificate_path: String::new(),
            pinned_certificate: None,
            public_endpoint: String::new(),
            join_error: None,
            last_form: None,
            last_join_as_host: false,
            pending_login: None,
            owner_password: String::new(),
            transfer: Default::default(),
            owner_auth: None,
            local_server: None,
            host_lan: false,
            host_ip: local_server::lan_address()
                .map(|ip| ip.to_string())
                .unwrap_or_default(),
            admin: admin::AdminPanel::default(),
            ban_form: None,
            chat_confirmed: false,
            chat_pending: None,
            history_note: None,
            history_refresh_at: None,
            history_refreshing: false,
            live_since_refresh: 0,
            mic_pending: false,
            mic_target: false,
            mic_feedback_pending: false,
            mic_before_deafen: false,
            audio_note: None,
            playback: None,
            output_retry: None,
            devices: None,
            device_scan: None,
            next_device_scan: std::time::Instant::now(),
            applied_devices: [None, None],
            connection_sounds: true,
            connection_sound: None,
            mic_choice: None,
            mic_test: None,
            audio_check: None,
            vad_db: VOICE_ACTIVITY_DB,
            mic_volume: 100,
            input_profile: 0,
            denoise: true,
            auto_gain: false,
            last_sent: 0,
            last_presence: None,
            next_presence_attempt: std::time::Instant::now(),
            sending_until: None,
            out_choice: None,
            language: None,
            options,
            server,
            local: LocalState::default(),
        };
        app.load_settings();
        if app.remember_last_connection
            && let Some(login) = last_login::LastLogin::load()
        {
            app.address = login.address;
            app.nickname = login.name;
            app.server_name = login.server_name;
            app.certificate_path = login.certificate_path;
            app.pinned_certificate = login.pinned_certificate;
        }
        if let Some(path) = app.options.invitation.take() {
            app.import_file(&path);
        } else if app.options.demo {
            app.enter_demo();
        }
        app
    }

    /// Fill the window with the made-up club so every menu can be tried.
    fn enter_demo(&mut self) {
        self.server = MockServer::demo(self.demo_role);
        self.local = LocalState::default();
        for line in model::demo_chat() {
            self.local.push_chat(line);
        }
        self.reset_conversations();
        self.demo = true;
        self.connected = true;
        self.listener = false;
        self.last_tick = u64::MAX;
    }

    fn room_allows_talk(&self) -> bool {
        let snap = self.snap();
        snap.rooms
            .iter()
            .find(|r| r.id == snap.current_room)
            .is_some_and(|r| model::can_talk(r, snap.role))
    }

    fn reset_conversations(&mut self) {
        self.dms = DirectMessages::default();
        self.chat_tab = None;
        self.chat_history = vec![None];
        self.chat_history_pos = 0;
        self.dm_drafts.clear();
        self.room_drafts.clear();
        self.replies.clear();
        self.member_filter.clear();
    }

    /// Show a private conversation with `id`, opening its tab.
    fn open_dm(&mut self, id: MemberId) {
        self.dms.open(id);
        self.chat_tab = Some(id);
        self.close_popover();
    }

    fn send_dm(&mut self, id: MemberId, text: String) {
        let me = self.my_name();
        self.dms.push(
            id,
            model::ChatLine {
                author: me,
                time: tr("now").into(),
                text,
                ..Default::default()
            },
            true,
        );
        // Demo only: the other side answers once, shortly after.
        if !self.replies.iter().any(|(_, m)| *m == id) {
            self.replies
                .push((self.stats.elapsed() + DEMO_REPLY_AFTER, id));
        }
    }

    fn deliver_replies(&mut self, ctx: &egui::Context) {
        let now = self.stats.elapsed();
        let (due, later): (Vec<_>, Vec<_>) = self.replies.drain(..).partition(|(t, _)| *t <= now);
        self.replies = later;
        for (_, id) in due {
            let Some(name) = model::member_name(self.snap(), id).map(|(n, _)| n.to_owned()) else {
                continue;
            };
            let text = DEMO_REPLIES[self.reply_no % DEMO_REPLIES.len()].to_string();
            self.reply_no += 1;
            let seen = self.chat_tab == Some(id);
            self.dms.push(
                id,
                model::ChatLine {
                    author: name,
                    time: tr("now").into(),
                    text,
                    ..Default::default()
                },
                seen,
            );
        }
        // Wake only for the next pending answer; nothing is scheduled when idle.
        if let Some(next) = self.replies.iter().map(|(t, _)| *t).min() {
            ctx.request_repaint_after(next.saturating_sub(now));
        }
    }

    /// Back to the empty start state: no rooms, no people, no chat.
    fn leave_demo(&mut self) {
        self.close_popover();
        self.password = None;
        self.confirm = None;
        self.ban_form = None;
        self.admin = admin::AdminPanel::default();
        self.server.snapshot = model::empty_snapshot();
        self.local = LocalState::default();
        self.reset_conversations();
        self.demo = false;
        self.listener = false;
    }

    // ---- real server -------------------------------------------------

    /// Showing a server: the demo club or a live v5 connection.
    fn in_server(&self) -> bool {
        self.demo || self.live
    }

    fn server_title(&self) -> String {
        if self.demo {
            SERVER_NAME.to_string()
        } else if self.server_name.trim().is_empty() {
            self.address.trim().to_string()
        } else {
            self.server_name.trim().to_string()
        }
    }

    fn start_connect(&mut self, ctx: &egui::Context) {
        // Disconnect leaves the embedded host running. Use the same verified
        // owner path as "Join it again", only for its exact local endpoint.
        if self.certificate_path.is_empty()
            && self.pinned_certificate.is_none()
            && self.server_password.is_empty()
            && self.owner_password.is_empty()
            && let Some(host) = &self.local_server
            && self.address.trim() == host.info.address.to_string()
        {
            self.host_server(host.reach);
            return;
        }
        if self.address.trim().starts_with(local_server::LINK_PREFIX) {
            self.import_guest_link();
            return;
        }
        self.invite_room = None;
        if let Some(invite) = model::RoomInvite::parse(&self.address) {
            self.address = invite.address;
            self.invite_room = Some(invite.room);
        }
        let certificate = if self.certificate_path.trim().is_empty() {
            self.pinned_certificate.clone()
        } else {
            match net::read_certificate(std::path::Path::new(self.certificate_path.trim())) {
                Ok((cert, address)) => {
                    if let Some(a) = address {
                        if !self.address.trim().is_empty() && self.address.trim() != a {
                            self.join_error = Some(tr("The invitation is for another address. Drop it again or remove the file.").into());
                            return;
                        }
                        self.address = a;
                    }
                    Some(cert)
                }
                Err(e) => {
                    self.join_error = Some(e);
                    return;
                }
            }
        };
        let form = net::JoinForm {
            address: self.address.trim().to_string(),
            name: self.nickname.trim().to_string(),
            password: self.server_password.clone(),
            certificate,
        };
        // The password is left out on purpose.
        self.pending_login = self
            .remember_last_connection
            .then(|| last_login::LastLogin {
                address: form.address.clone(),
                name: form.name.clone(),
                server_name: self.server_name.trim().to_string(),
                // Keep the verified public certificate even if the download is moved.
                certificate_path: String::new(),
                pinned_certificate: form.certificate.clone(),
            });
        self.owner_auth =
            (!self.owner_password.is_empty()).then(|| std::mem::take(&mut self.owner_password));
        self.last_join_as_host = false;
        self.connect_with(form, ctx);
    }

    /// Start the built-in server (or reuse the running one) and join it as owner.
    fn host_server(&mut self, reach: local_server::Reach) {
        let Some(ctx) = self.ctx.clone() else { return };
        if self.local_server.as_ref().is_some_and(|h| h.reach != reach) {
            self.stop_server();
        }
        if self.local_server.is_none() {
            match local_server::LocalServer::start(reach) {
                Ok(h) => self.local_server = Some(h),
                Err(e) => {
                    self.join_error = Some(e);
                    return;
                }
            }
        }
        let Some(info) = self.local_server.as_ref().map(|h| h.info.clone()) else {
            return;
        };
        self.invite_room = None;
        self.pending_login = None;
        self.last_join_as_host = true;
        self.owner_auth = Some(info.owner_password.clone());
        self.pinned_certificate = None;
        self.certificate_path.clear();
        self.server_password.clear();
        self.owner_password.clear();
        self.server_name = String::new();
        let form = net::JoinForm {
            address: info.address.to_string(),
            name: self.nickname.trim().to_string(),
            password: info.server_password.clone(),
            certificate: Some(info.certificate.clone()),
        };
        self.address = form.address.clone();
        self.connect_with(form, &ctx);
    }

    /// Stop the built-in server. Everyone on it is disconnected; rooms,
    /// roles and chat stay in its folder for the next start.
    fn stop_server(&mut self) {
        let mine = self
            .local_server
            .as_ref()
            .map(|h| h.info.address.to_string());
        if mine.is_some()
            && self.online.is_some()
            && mine.as_deref() == self.last_form.as_ref().map(|f| f.address.as_str())
        {
            self.end_session(None);
        }
        if let Some(mut h) = self.local_server.take() {
            h.stop();
            self.toast(
                tr("Your server stopped."),
                tr("Rooms and chat are kept for the next start."),
                false,
            );
        }
    }

    fn connect_with(&mut self, form: net::JoinForm, ctx: &egui::Context) {
        self.transfer = Default::default();
        self.join_error = None;
        self.last_form = Some(form.clone());
        self.applied_devices = self.selected_devices();
        self.online = Some(net::Session::connect(
            form,
            self.applied_devices.clone(),
            ctx.clone(),
        ));
    }

    /// Back to the start screen. The form keeps address and name; the
    /// password stays in memory for Reconnect until the app closes.
    fn end_session(&mut self, reason: Option<String>) {
        self.groups = Default::default();
        self.history_refresh_at = None;
        self.history_refreshing = false;
        self.live_since_refresh = 0;
        if let Some(s) = self.online.take() {
            s.close();
        }
        let was_live = self.live;
        if was_live {
            self.play_sound(audio_check::Cue::Disconnected, false);
        }
        self.live = false;
        self.close_popover();
        self.password = None;
        self.confirm = None;
        self.ban_form = None;
        self.admin = admin::AdminPanel::default();
        self.server.snapshot = model::empty_snapshot();
        self.local = LocalState::default();
        self.reset_conversations();
        self.listener = false;
        self.chat_pending = None;
        self.history_note = None;
        self.mic_pending = false;
        self.mic_target = false;
        self.mic_feedback_pending = false;
        self.audio_note = None;
        self.playback = None;
        self.output_retry = None;
        // Keep the reconnect screen for an unexpected loss of connection.
        (self.disconnected, self.join_error) = if was_live {
            (reason, None)
        } else {
            (None, reason)
        };
    }

    fn poll_net(&mut self) {
        loop {
            let Some(event) = self.online.as_ref().and_then(|s| s.events.try_recv().ok()) else {
                return;
            };
            self.on_net(event);
        }
    }

    fn on_net(&mut self, event: net::NetEvent) {
        use net::NetEvent as E;
        match event {
            E::Connected => {
                // Only a connection that worked replaces the saved details.
                if let Some(login) = self.pending_login.take()
                    && self.remember_last_connection
                {
                    login.save();
                }
                self.live = true;
                self.play_sound(audio_check::Cue::Connected, false);
                self.connected = true;
                self.demo = false;
                self.local = LocalState::default();
                // Explicit action only: the mic stays closed until you turn it on.
                self.local.mic_on = false;
                self.mic_before_deafen = false;
                self.last_sent = 0;
                self.sending_until = None;
                self.last_presence = None;
                self.next_presence_attempt = std::time::Instant::now();
                if let Some(s) = &self.online {
                    s.voice().set_peer_volume(self.output_volume);
                    if let Some(credential) = self.owner_auth.take() {
                        s.control(
                            net::Tag::Owner,
                            net::Request::AuthenticateOwner { credential },
                        );
                    }
                }
                self.reset_conversations();
            }
            E::IdentityUnavailable => {
                self.toast(tr("Could not read or save the profile."), tr("Roles granted during this visit will expire when you leave."), true);
            }
            E::Failed(text) => {
                self.pending_login = None;
                self.online = None;
                self.live = false;
                self.join_error = Some(text);
            }
            E::Ended(reason) => {
                // A deliberate Disconnect already cleared the session.
                if self.online.is_some() {
                    self.end_session(Some(
                        reason.unwrap_or_else(|| tr("You left the server.").into()),
                    ));
                }
            }
            E::Control { tag, result } => self.on_control(tag, result),
            E::Groups(panel) => self.groups.receive(panel),
            E::Bans(page) => self.receive_ban_page(page),
            E::History { room, lines } => {
                let refresh = std::mem::take(&mut self.history_refreshing);
                if room != self.snap().current_room {
                    return;
                }
                match lines {
                    Ok(lines) if refresh => {
                        // The saved history is the truth; keep only live lines
                        // that came after the request and are not in it yet.
                        let fresh = std::mem::take(&mut self.live_since_refresh);
                        let live: Vec<model::ChatLine> = self
                            .local
                            .chat
                            .iter()
                            .rev()
                            .take(fresh)
                            .filter(|l| l.id.is_none())
                            .filter(|l| {
                                !lines.iter().rev().take(fresh.max(1) + 1).any(|h| {
                                    h.author == l.author && h.text == l.text
                                })
                            })
                            .cloned()
                            .collect();
                        self.local.chat.clear();
                        self.history_note = (lines.is_empty() && live.is_empty())
                            .then(|| tr("No saved messages in this room.").to_string());
                        for line in lines.into_iter().chain(live.into_iter().rev()) {
                            self.local.push_chat(line);
                        }
                    }
                    Ok(lines) => {
                        // Saved lines first, then anything that arrived while waiting.
                        let live = std::mem::take(&mut self.local.chat);
                        self.history_note = lines
                            .is_empty()
                            .then(|| tr("No saved messages in this room.").to_string());
                        for line in lines.into_iter().chain(live) {
                            self.local.push_chat(line);
                        }
                    }
                    Err(note) => self.history_note = Some(note),
                }
            }
            E::ChatChanged => self.schedule_history_refresh(Duration::ZERO),
            E::Chat { author, text } => {
                self.live_since_refresh += 1;
                self.schedule_history_refresh(HISTORY_REFRESH_DELAY);
                self.local.push_chat(model::ChatLine {
                    author,
                    time: net::now_clock(),
                    text,
                    ..Default::default()
                });
            }
            E::ChatSent { room, text, saved } => {
                self.chat_pending = None;
                if room == self.snap().current_room {
                    if self
                        .room_drafts
                        .get(&room)
                        .is_some_and(|d| d.trim() == text.trim())
                    {
                        self.room_drafts.remove(&room);
                    }
                    self.live_since_refresh += 1;
                    if saved {
                        self.schedule_history_refresh(HISTORY_REFRESH_DELAY);
                    }
                    self.local.push_chat(model::ChatLine {
                        author: self.my_name(),
                        time: net::now_clock(),
                        text,
                        own: true,
                        ..Default::default()
                    });
                }
                if !saved {
                    self.toast(
                        tr("Message sent, but not saved."),
                        tr("The server could not add it to the room history."),
                        true,
                    );
                }
            }
            E::ChatRejected { room, text, reason } => {
                if room != u32::MAX {
                    self.chat_pending = None;
                }
                // Keep the text so it can be sent again; never move it to another room.
                if !text.is_empty() {
                    self.room_drafts.entry(room).or_insert(text);
                }
                self.toast(reason, "", true);
            }
            E::Playback(output) => {
                self.playback = Some(output);
                self.output_retry = None;
                self.audio_note = None;
            }
            E::Microphone(result) => {
                self.mic_pending = false;
                if let Ok(device) = &result {
                    self.local.mic_on = device.is_some();
                    if self.local.mic_on != self.mic_target {
                        self.set_mic(self.mic_target);
                        return;
                    }
                }
                if std::mem::take(&mut self.mic_feedback_pending)
                    && let Ok(device) = &result
                {
                    self.play_sound(
                        if device.is_some() {
                            audio_check::Cue::MicOn
                        } else {
                            audio_check::Cue::MicOff
                        },
                        false,
                    );
                }
                if let Err(e) = result {
                    self.local.mic_on = false;
                    self.mic_target = false;
                    self.audio_note = Some(trf("Microphone unavailable. {0}", &[&e]));
                }
            }
            E::PlaybackFailed(e) => {
                self.playback = None;
                self.output_retry = Some(std::time::Instant::now() + Duration::from_secs(3));
                self.audio_note = Some(trf("Audio output unavailable. {0}", &[&e]));
            }
            E::AudioUnavailable(e) => {
                self.playback = None;
                self.output_retry = None;
                self.local.mic_on = false;
                self.mic_pending = false;
                self.mic_target = false;
                self.audio_note = Some(trf("Voice unavailable. {0}", &[&e]));
            }
        }
    }

    fn on_control(
        &mut self,
        tag: net::Tag,
        result: Result<(model::Snapshot, bool), net::ControlError>,
    ) {
        use net::Tag;
        if tag == Tag::Groups {
            self.groups.pending = false;
            if let Err(ref err) = result {
                let message = match err {
                    net::ControlError::Code(c) => error_text(c).0.to_owned(),
                    net::ControlError::Transport(_) => tr("The server did not answer.").to_owned(),
                };
                self.groups.message = message;
            }
            return;
        }
        if matches!(tag, Tag::ListBans | Tag::Unban) {
            self.admin.bans_loading = false;
        }
        if tag == Tag::Ban
            && let Some(form) = &mut self.ban_form
        {
            form.sending = false;
        }
        let (snapshot, confirmed) = match result {
            Ok(ok) => ok,
            Err(err) => {
                if tag == Tag::VoicePresence {
                    self.last_presence = None;
                    return;
                }
                let code = match err {
                    net::ControlError::Code(c) => c,
                    net::ControlError::Transport(t) => {
                        if tag != Tag::Refresh {
                            self.toast(tr("The server did not answer."), t, true);
                        }
                        return;
                    }
                };
                match tag {
                    Tag::Join { .. } if code == "wrong_password" && self.password.is_some() => {
                        let (t, h) = error_text(&code);
                        if let Some(p) = &mut self.password {
                            p.error = Some(format!("{t} {h}"));
                            p.text.clear();
                        }
                    }
                    Tag::CreateTemporary { .. } => self.temp_room_error(&code),
                    Tag::CreateRoom { .. } | Tag::EditRoom { .. } if self.admin.form.is_some() => {
                        let (t, h) = error_text(&code);
                        if let Some(f) = &mut self.admin.form {
                            f.error = Some(format!("{t} {h}"));
                        }
                    }
                    Tag::Owner => {
                        let (t, h) = error_text(&code);
                        self.toast(trf("Owner password not accepted: {0}", &[&t]), h, true);
                    }
                    Tag::Identify => {
                        // The session asks for the plain list by itself.
                        let (t, h) = error_text(&code);
                        self.toast(t, h, true);
                    }
                    _ => {
                        self.password = None;
                        self.error_toast(&code);
                    }
                }
                return;
            }
        };
        let before = std::mem::replace(&mut self.server.snapshot, snapshot);
        self.chat_confirmed = confirmed;
        let next = self.server.snapshot.clone();
        let first = before.rooms.is_empty();
        self.local.on_snapshot(Some(&before), &next);
        if !first {
            if before.current_room != next.current_room {
                self.play_sound(audio_check::Cue::RoomJoined, false);
            } else if room_has_new_arrivals(&before, &next) {
                self.play_sound(audio_check::Cue::SomeoneJoined, false);
            }
        }
        if first && let Some(room) = self.invite_room.take() {
            match next.rooms.iter().find(|r| r.id == room) {
                Some(r) if r.id != next.current_room => {
                    let blocked = model::join_blocker(&next, r, None).map(tr);
                    match blocked {
                        Some(reason) => self.toast(
                            trf("Could not open the invited room: {0}.", &[&reason]),
                            "",
                            true,
                        ),
                        None => self.begin_join(room, false),
                    }
                }
                Some(_) => {}
                None => self.toast(
                    tr("The invited room no longer exists."),
                    tr("You are in the Lobby."),
                    true,
                ),
            }
        }
        if first || before.current_room != next.current_room {
            // New room: its chat starts from the saved history.
            self.local.chat.clear();
            self.history_note = None;
            self.chat_pending = None;
            if !first {
                self.listener = self.listener && next.current_room != LOBBY;
            }
            if let Some(s) = &self.online {
                s.history(next.current_room);
            }
        }
        match tag {
            Tag::Join { room, listener } => {
                self.password = None;
                self.listener = listener;
                if listener {
                    self.mic_before_deafen = false;
                    self.set_mic(false);
                }
                let name = model::room_name(&next, room).to_owned();
                let (title, hint) = if listener {
                    (
                        trf("Joined {0} as listener.", &[&name]),
                        tr("Your mic stays off here."),
                    )
                } else {
                    (trf("Joined {0}.", &[&name]), "")
                };
                self.toast(title, hint, false);
            }
            Tag::Move { name, room } => {
                let to = model::room_name(&next, room).to_owned();
                self.toast(trf("Moved {0} to {1}.", &[&name, &to]), "", false);
            }
            Tag::Kick { name } => self.toast(trf("{0} was disconnected.", &[&name]), "", false),
            Tag::Delete { name } => self.toast(trf("Deleted {0}.", &[&name]), "", false),
            Tag::CreateTemporary { name } => {
                self.temp_form = None;
                self.listener = false;
                self.toast(
                    trf("Created {0}.", &[&name]),
                    tr("It closes 5 minutes after the last person leaves."),
                    false,
                );
            }
            Tag::Owner => self.toast(
                tr("You are the owner of this server."),
                tr("Server settings are in the server menu."),
                false,
            ),
            Tag::CreateRoom { name } => {
                self.admin.form = None;
                self.toast(trf("Created {0}.", &[&name]), "", false);
            }
            Tag::EditRoom { name } => {
                self.admin.form = None;
                self.toast(trf("Saved {0}.", &[&name]), "", false);
            }
            Tag::Grant {
                name,
                moderate,
                enabled,
            } => {
                let what = if moderate {
                    tr("moderate")
                } else {
                    tr("manage rooms")
                };
                let title = if enabled {
                    trf("{0} can now {1}.", &[&name, &what])
                } else {
                    trf("{0} can no longer {1}.", &[&name, &what])
                };
                self.toast(title, "", false);
            }
            Tag::SetRole { name } => self.toast(trf("Role updated for {0}.", &[&name]), "", false),
            Tag::DeleteMessage { room } => {
                self.toast(tr("Message deleted."), "", false);
                if room == next.current_room {
                    self.schedule_history_refresh(Duration::ZERO);
                }
            }
            Tag::ServerVoice => self.toast(tr("Server voice settings updated."), "", false),
            Tag::Ban => {
                self.ban_form = None;
                self.toast(tr("Participant banned."), "", false);
            }
            Tag::Unban => {
                self.toast(tr("Ban lifted."), "", false);
                if self.admin.open {
                    self.request_bans(None);
                }
            }
            Tag::Groups | Tag::ListBans | Tag::Refresh | Tag::Identify | Tag::VoicePresence => {}
        }
        if self.popover.is_some_and(
            |p| matches!(p, Popover::Member { id, .. } if model::member_name(&next, id).is_none()),
        ) {
            self.close_popover();
        }
        self.sync_voice_settings();
    }

    /// Apply mute, deafen and per-person volume to the live voice session.
    fn processing(&self) -> (bool, bool) {
        match self.input_profile {
            1 => (false, false),
            2 => (self.denoise, self.auto_gain),
            _ => (true, true),
        }
    }

    fn sync_voice_settings(&self) {
        let Some(s) = &self.online else { return };
        let v = s.voice();
        v.set_deafened(!self.local.sound_on);
        let snap = self.snap();
        let members = snap
            .rooms
            .iter()
            .find(|room| room.id == snap.current_room)
            .into_iter()
            .flat_map(|room| &room.members)
            .filter(|m| m.id != snap.member_id);
        v.set_room_participant_volumes(members.map(|m| {
            let volume = if self.local.locally_muted.contains(&m.id) {
                0
            } else {
                self.local.volume_of(m.id)
            };
            (m.id, volume)
        }));
    }

    /// Apply capture intent before processing the next block of voice.
    fn sync_capture(&mut self, ctx: &egui::Context) {
        let Some(s) = &self.online else { return };
        let ptt = self.bind(BindSlot::PushToTalk);
        let typing = ctx.memory(|m| m.focused().is_some());
        let held = ctx.input(|i| {
            i.raw.focused
                && !i.viewport().minimized.unwrap_or(false)
                && ptt.is_some_and(|b| {
                    (!typing || b.function_key() || b.mods.any())
                        && i.key_down(b.key)
                        && i.modifiers.matches_logically(b.mods)
                })
        });
        #[cfg(windows)]
        let held = self
            .background_keys
            .as_ref()
            .map_or(held, |keys| keys.held(BindSlot::PushToTalk));
        let held = held && self.capturing.is_none();
        self.local.ptt_down = held;
        let pressed = self.talk_mode == TalkMode::VoiceActivity || held;
        let open = self.live
            && self.local.mic_on
            && !self.mic_pending
            && self.local.sound_on
            && !self.listener
            && self.room_allows_talk()
            && !self
                .audio_check
                .as_ref()
                .is_some_and(|check| !check.finished())
            && !self
                .mic_test
                .as_ref()
                .is_some_and(|check| !check.finished())
            && pressed;
        s.voice().set_muted(!open);
        // Voice activity gates on loudness; push to talk sends everything
        // while the key is held. Both are atomic stores, cheap every frame.
        let gate = (self.talk_mode == TalkMode::VoiceActivity).then_some(self.vad_db);
        s.voice().set_activation_threshold(gate);
        s.voice().set_microphone_gain(self.mic_volume);
        let (denoise, auto_gain) = self.processing();
        s.voice().set_processing(denoise, auto_gain);
        let me = self.snap().member_id;
        let remote_speakers = s.voice().speaking_members(self.snap().voice_epoch);
        let sent = s.voice().diagnostics().sent;
        let now = std::time::Instant::now();
        if sent > self.last_sent {
            self.sending_until = Some(now + Duration::from_millis(250));
        }
        self.last_sent = sent;
        let talking = open && self.sending_until.is_some_and(|t| t > now);
        self.local.speaking.clear();
        self.local
            .speaking
            .extend(remote_speakers.into_iter().flatten());
        if talking {
            self.local.speaking.insert(me);
        }
        let presence = model::VoicePresence {
            mic_muted: !self.local.mic_on
                || self.listener
                || !self.room_allows_talk()
                || !self.local.sound_on,
            deafened: !self.local.sound_on,
        };
        if self.live
            && self.snap().voice_presence_supported
            && self.last_presence != Some(presence)
        {
            if now < self.next_presence_attempt {
                ctx.request_repaint_after(self.next_presence_attempt - now);
            } else {
                let request = net::Request::SetVoicePresence {
                    presence: club_voice_protocol::online::rooms::VoicePresence {
                        mic_muted: presence.mic_muted,
                        deafened: presence.deafened,
                    },
                };
                if s.control(net::Tag::VoicePresence, request) {
                    self.last_presence = Some(presence);
                    self.next_presence_attempt = now + Duration::from_secs(1);
                } else {
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
            }
        }
        if self.live && !ctx.input(|i| i.viewport().minimized.unwrap_or(false)) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Mic button or key. Turning the mic on while sound is off turns sound
    /// back on, as you cannot talk without hearing the reply.
    fn mic_click(&mut self) {
        let turning_on = !self.desired_mic() || self.listener;
        if turning_on && !self.local.sound_on {
            self.local.sound_on = true;
            self.mic_before_deafen = false;
            self.sync_voice_settings();
        }
        self.listener = false;
        self.mic_feedback_pending |= self.set_mic(turning_on);
    }

    /// Sound button. Sound off also turns the mic off; sound on brings the
    /// mic back if it was on before.
    fn sound_click(&mut self) {
        if self.local.sound_on {
            self.mic_before_deafen = self.desired_mic() && !self.listener;
            if self.mic_before_deafen {
                self.set_mic(false);
            }
            self.local.sound_on = false;
            self.play_sound(audio_check::Cue::SoundOff, true);
        } else {
            self.local.sound_on = true;
            self.play_sound(audio_check::Cue::SoundOn, false);
            if std::mem::take(&mut self.mic_before_deafen) && self.room_allows_talk() {
                self.set_mic(true);
            }
        }
        self.sync_voice_settings();
    }

    fn desired_mic(&self) -> bool {
        if self.mic_pending {
            self.mic_target
        } else {
            self.local.mic_on
        }
    }

    fn set_mic(&mut self, on: bool) -> bool {
        if on == self.desired_mic() {
            return false;
        }
        if !self.live {
            self.local.mic_on = on;
            return false;
        }
        let Some(s) = &self.online else { return false };
        if self.mic_pending {
            self.mic_target = on;
            return true;
        }
        // Opening or closing the capture device is reported back as an event.
        if s.voice().set_microphone(on) {
            self.mic_target = on;
            self.mic_pending = true;
            s.voice().set_muted(true);
            self.audio_note = None;
            return true;
        }
        false
    }

    fn temp_room_error(&mut self, code: &str) {
        let (t, h) = match code {
            "room_limit" => (
                tr("You cannot create another temporary room now.").to_string(),
                tr("One per person at a time, and the server allows only a few. Leave your temporary room first.").to_string(),
            ),
            "invalid_request" => (
                tr("Check the name and password.").to_string(),
                tr("Name up to 48 bytes; password empty or 16 to 128 characters.").to_string(),
            ),
            other => error_text(other),
        };
        match &mut self.temp_form {
            Some(f) => f.error = Some(format!("{t} {h}")),
            None => self.toast(t, h, true),
        }
    }

    /// Link that opens `room` on this server from the start screen.
    fn copy_invite(&mut self, room: RoomId) {
        let address = if self.demo {
            SERVER_ADDR.to_string()
        } else {
            self.address.trim().to_string()
        };
        let link = if let Some(cert) = self
            .last_form
            .as_ref()
            .filter(|_| self.live)
            .and_then(|form| form.certificate.as_ref())
            && let Ok(endpoint) = address.parse::<std::net::SocketAddrV4>()
            && (local_server::lan_ok(*endpoint.ip())
                || local_server::public_address(&address, endpoint.port()).is_some())
        {
            format!(
                "{}{endpoint}/{}/room/{room}",
                local_server::LINK_PREFIX,
                data_encoding::BASE64URL_NOPAD.encode(cert)
            )
        } else {
            model::RoomInvite { address, room }.link()
        };
        if let Some(ctx) = &self.ctx {
            ctx.copy_text(link);
        }
        let name = model::room_name(self.snap(), room).to_owned();
        self.toast(
            trf("Invite to {0} copied.", &[&name]),
            tr("Paste it to a friend. They paste it into Server address; they still need the server password."),
            false,
        );
    }

    /// Demo: invited people walk in after a moment; temporary rooms close
    /// five minutes after they empty. Wakes only when something is due.
    fn demo_timers(&mut self, ctx: &egui::Context) {
        let now = self.stats.elapsed();
        let (due, later): (Vec<_>, Vec<_>) =
            self.arrivals.drain(..).partition(|(t, _, _)| *t <= now);
        self.arrivals = later;
        for (_, member, room) in due {
            let name = model::member_name(self.snap(), member).map(|(n, _)| n.to_owned());
            let before = self.server.snapshot.clone();
            if self.server.bring(member, room).is_ok() {
                self.local
                    .on_snapshot(Some(&before), &self.server.snapshot.clone());
                if let Some(n) = name {
                    self.toast(trf("{0} joined your room.", &[&n]), "", false);
                }
            }
        }
        let (closed, next) = self.server.expire_temporary(now);
        for name in closed {
            self.toast(
                trf("{0} closed.", &[&name]),
                tr("Temporary rooms close 5 minutes after the last person leaves."),
                false,
            );
        }
        let wake = self.arrivals.iter().map(|(t, _, _)| *t).chain(next).min();
        if let Some(t) = wake {
            ctx.request_repaint_after(t.saturating_sub(now));
        }
    }

    fn load_settings(&mut self) {
        let st = settings::Settings::load();
        self.language = st.language;
        i18n::set(st.language.unwrap_or_else(i18n::system));
        self.scale = st.scale;
        self.message_size = st.message_size;
        self.light_theme = st.light_theme;
        self.chat_pattern = st.chat_pattern;
        self.show_members = st.show_members;
        self.remember_last_connection = st.remember_last_connection;
        LIGHT_THEME.store(st.light_theme, std::sync::atomic::Ordering::Relaxed);
        self.output_volume = st.output_volume;
        self.connection_sounds = st.connection_sounds;
        self.mic_choice = st.mic_device;
        self.out_choice = st.output_device;
        self.vad_db = st.voice_activity_db;
        self.mic_volume = st.mic_volume;
        self.input_profile = st.input_profile;
        self.denoise = st.denoise;
        self.auto_gain = st.auto_gain;
        self.talk_mode = if st.voice_activity {
            TalkMode::VoiceActivity
        } else {
            TalkMode::PushToTalk
        };
        for slot in BindSlot::ALL {
            if let Some((_, v)) = st.keys.iter().find(|(k, _)| k == slot.id()) {
                self.binds
                    .insert(slot as u8, v.as_deref().and_then(Bind::parse));
            }
        }
    }

    fn save_settings(&self) {
        settings::Settings {
            scale: self.scale,
            message_size: self.message_size,
            language: self.language,
            output_volume: self.output_volume,
            connection_sounds: self.connection_sounds,
            mic_device: self.mic_choice.clone(),
            output_device: self.out_choice.clone(),
            voice_activity: self.talk_mode == TalkMode::VoiceActivity,
            voice_activity_db: self.vad_db,
            mic_volume: self.mic_volume,
            input_profile: self.input_profile,
            denoise: self.denoise,
            auto_gain: self.auto_gain,
            light_theme: self.light_theme,
            chat_pattern: self.chat_pattern,
            show_members: self.show_members,
            remember_last_connection: self.remember_last_connection,
            keys: BindSlot::ALL
                .iter()
                .map(|s| (s.id().to_string(), self.bind(*s).map(Bind::text)))
                .collect(),
        }
        .save();
    }

    fn set_theme(&mut self, ctx: &egui::Context, light: bool) {
        self.light_theme = light;
        LIGHT_THEME.store(light, std::sync::atomic::Ordering::Relaxed);
        style(ctx);
        self.save_settings();
    }

    /// Apply the interface scale, and keep the window big enough for it.
    fn apply_scale(&mut self, ctx: &egui::Context) {
        ctx.set_zoom_factor(self.scale);
        let min = Vec2::from(settings::MIN_WINDOW) * self.scale;
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(min));
        // Read the zoom outside `input`: nested context locks deadlock.
        let zoom = ctx.zoom_factor();
        let now = ctx.input(|i| i.viewport().inner_rect.map(|r| r.size() * zoom));
        if let Some(size) = now
            && (size.x < min.x || size.y < min.y)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size.max(min)));
        }
        self.scale_applied = true;
    }

    fn bind(&self, slot: BindSlot) -> Option<Bind> {
        self.binds.get(&(slot as u8)).copied().flatten()
    }

    fn bind_text(&self, slot: BindSlot) -> String {
        self.bind(slot)
            .map_or_else(|| tr("Not set").to_string(), Bind::text)
    }

    /// Keys and side mouse buttons, read once per frame.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        if let Some(slot) = self.capturing {
            let got = ctx.input_mut(|i| {
                let found = i.events.iter().find_map(|e| match e {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => Some((*key, *modifiers)),
                    _ => None,
                });
                if let Some((key, mods)) = found {
                    i.consume_key(mods, key);
                }
                found
            });
            match got {
                Some((egui::Key::Escape, _)) => self.capturing = None,
                Some((egui::Key::Backspace | egui::Key::Delete, _)) => {
                    self.binds.insert(slot as u8, None);
                    self.capturing = None;
                    self.save_settings();
                }
                Some((key, mods)) => {
                    let new = Bind {
                        key,
                        mods: egui::Modifiers {
                            mac_cmd: false,
                            command: mods.command || mods.ctrl,
                            ctrl: false,
                            ..mods
                        },
                    };
                    #[cfg(windows)]
                    if background_keys::Chord::from_bind(new).is_none() {
                        self.toast(
                            tr("Choose a key supported by Windows background shortcuts."),
                            "",
                            true,
                        );
                        return;
                    }
                    // One key, one action: a key taken from another action leaves it unset.
                    for b in self.binds.values_mut() {
                        if *b == Some(new) {
                            *b = None;
                        }
                    }
                    self.binds.insert(slot as u8, Some(new));
                    self.capturing = None;
                    self.save_settings();
                }
                None => {}
            }
            return;
        }
        if !self.in_server() || !self.connected {
            return;
        }
        // While typing, plain letter keys belong to the text field.
        let typing = ctx.memory(|m| m.focused().is_some());
        let usable = |b: Option<Bind>| b.filter(|b| !typing || b.function_key() || b.mods.any());
        #[cfg(windows)]
        while let Some(slot) = self.background_keys.as_ref().and_then(|keys| keys.next_press()) {
            self.perform_shortcut(slot);
        }
        if !window_focused(ctx) {
            return;
        }
        for slot in BindSlot::ALL {
            if slot != BindSlot::PushToTalk
                && usable(self.bind(slot)).is_some_and(|b| ctx.input(|i| b.pressed(i)))
            {
                self.perform_shortcut(slot);
            }
        }
        let (back, forward) = ctx.input(|i| {
            (
                i.pointer.button_pressed(egui::PointerButton::Extra1),
                i.pointer.button_pressed(egui::PointerButton::Extra2),
            )
        });
        if back {
            self.chat_step(-1);
        } else if forward {
            self.chat_step(1);
        }
    }

    fn perform_shortcut(&mut self, slot: BindSlot) {
        match slot {
            BindSlot::Mute if self.room_allows_talk() => self.mic_click(),
            BindSlot::Deafen => self.sound_click(),
            BindSlot::VolumeUp | BindSlot::VolumeDown => {
                let v = if slot == BindSlot::VolumeUp {
                    self.output_volume.saturating_add(VOLUME_STEP).min(100)
                } else {
                    self.output_volume.saturating_sub(VOLUME_STEP)
                };
                self.set_output_volume(v);
                self.toast(trf("Volume {0}%", &[&v]), "", false);
            }
            _ => {}
        }
    }

    fn set_output_volume(&mut self, v: u8) {
        self.output_volume = v;
        self.save_settings();
        if let Some(s) = &self.online {
            s.voice().set_peer_volume(v);
        }
    }

    /// Remember the chat on screen, dropping any "forward" entries, the way
    /// a browser does when you open a new page after going back.
    fn note_chat(&mut self) {
        if self.chat_history.get(self.chat_history_pos) == Some(&self.chat_tab) {
            return;
        }
        self.chat_history.truncate(self.chat_history_pos + 1);
        self.chat_history.push(self.chat_tab);
        if self.chat_history.len() > 50 {
            self.chat_history.remove(0);
        }
        self.chat_history_pos = self.chat_history.len() - 1;
    }

    /// Back (-1) or forward (+1), skipping conversations that were closed.
    fn chat_step(&mut self, dir: i32) {
        let mut pos = self.chat_history_pos as i64;
        loop {
            pos += i64::from(dir);
            let Some(entry) = usize::try_from(pos)
                .ok()
                .and_then(|p| self.chat_history.get(p))
                .copied()
            else {
                return;
            };
            let alive = entry.is_none_or(|id| self.dms.open.contains(&id));
            if alive && entry != self.chat_tab {
                self.chat_history_pos = pos as usize;
                self.chat_tab = entry;
                if let Some(id) = entry {
                    self.dms.open(id);
                }
                return;
            }
        }
    }

    fn voice_status(&self, id: model::MemberId) -> MemberVoiceStatus {
        let presence = model::member_voice_presence(self.snap(), id);
        MemberVoiceStatus {
            mic_muted: presence.is_some_and(|p| p.mic_muted || p.deafened),
            deafened: presence.is_some_and(|p| p.deafened),
            locally_muted: self.local.locally_muted.contains(&id),
        }
    }

    fn snap(&self) -> &model::Snapshot {
        &self.server.snapshot
    }

    fn my_name(&self) -> String {
        model::member_name(self.snap(), self.snap().member_id)
            .map_or(tr("You").into(), |(n, _)| n.to_owned())
    }

    fn open(&mut self, p: Popover) {
        // A second click on the same thing closes it, like a toggle.
        let same = match (self.popover, p) {
            (Some(Popover::Member { id: a, .. }), Popover::Member { id: b, .. }) => a == b,
            (Some(Popover::Room { id: a, .. }), Popover::Room { id: b, .. }) => a == b,
            (Some(Popover::Server { .. }), Popover::Server { .. }) => true,
            _ => false,
        };
        self.close_popover();
        if !same {
            if let Popover::Member { id, .. } = p {
                self.local.selected = Some(id);
            }
            self.popover = Some(p);
            self.popover_frame = self.frame_no;
        }
    }

    fn close_popover(&mut self) {
        self.popover = None;
        self.local.selected = None;
    }

    fn toast(&mut self, title: impl Into<String>, hint: impl Into<String>, error: bool) {
        let until = self.stats.elapsed() + TOAST_TIME;
        self.toasts.push(Toast {
            title: title.into(),
            hint: hint.into(),
            error,
            until,
        });
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
    }

    fn error_toast(&mut self, code: &str) {
        let (t, h) = error_text(code);
        self.toast(t, h, true);
    }

    fn begin_join(&mut self, room: RoomId, listener: bool) {
        self.close_popover();
        let locked = self.snap().rooms.iter().any(|r| r.id == room && r.locked);
        if locked {
            self.password = Some(PasswordPrompt {
                room,
                text: String::new(),
                show: false,
                listener,
                error: None,
            });
        } else {
            self.pending.push(Action::Join {
                room,
                password: String::new(),
                listener,
            });
        }
    }

    fn apply(&mut self) {
        for action in std::mem::take(&mut self.pending) {
            if self.live || self.disconnected.is_some() {
                self.apply_online(action);
                continue;
            }
            let before = self.server.snapshot.clone();
            let result = match action {
                Action::Join {
                    room,
                    password,
                    listener,
                } => {
                    let r = self.server.join(room, &password);
                    match r {
                        Ok(()) => {
                            self.password = None;
                            self.listener = listener;
                            if listener {
                                self.local.mic_on = false;
                            }
                            let name = model::room_name(self.snap(), room).to_owned();
                            let (title, hint) = if listener {
                                (
                                    trf("Joined {0} as listener.", &[&name]),
                                    tr("Your mic stays off here."),
                                )
                            } else {
                                (trf("Joined {0}.", &[&name]), "")
                            };
                            self.toast(title, hint, false);
                        }
                        Err("wrong_password") if self.password.is_some() => {
                            let (t, h) = error_text("wrong_password");
                            if let Some(p) = &mut self.password {
                                p.error = Some(format!("{t} {h}"));
                                p.text.clear();
                            }
                        }
                        Err(code) => {
                            self.password = None;
                            self.error_toast(code);
                        }
                    }
                    Ok(())
                }
                Action::Move { member, room } => {
                    let name = model::member_name(self.snap(), member)
                        .map(|(n, _)| n.to_owned())
                        .unwrap_or_default();
                    self.server.move_member(member, room).map(|()| {
                        let to = model::room_name(&self.server.snapshot, room).to_owned();
                        self.toast(trf("Moved {0} to {1}.", &[&name, &to]), "", false);
                    })
                }
                Action::Kick(member) => {
                    let name = model::member_name(self.snap(), member)
                        .map(|(n, _)| n.to_owned())
                        .unwrap_or_default();
                    self.server
                        .kick(member)
                        .map(|()| self.toast(trf("{0} was disconnected.", &[&name]), "", false))
                }
                Action::DeleteRoom(room) => {
                    let name = model::room_name(self.snap(), room).to_owned();
                    self.server
                        .delete_room(room)
                        .map(|()| self.toast(trf("Deleted {0}.", &[&name]), "", false))
                }
                Action::Disconnect => {
                    self.connected = false;
                    self.local.speaking.clear();
                    Ok(())
                }
                Action::Reconnect => {
                    self.connected = true;
                    self.toast(trf("Connected to {0}.", &[&SERVER_NAME]), "", false);
                    Ok(())
                }
                Action::ExitDemo => {
                    self.leave_demo();
                    return;
                }
                Action::CopyInvite => {
                    // Clipboard output is applied by eframe at the end of the frame.
                    self.toast(
                        tr("Invite copied."),
                        tr("Send it to a friend on the same network."),
                        false,
                    );
                    Ok(())
                }
                Action::CreateTemporary { name, password } => {
                    match self.server.create_temporary(&name, &password) {
                        Ok(_) => {
                            self.temp_form = None;
                            self.listener = false;
                            self.toast(
                                trf("Created {0}.", &[&name.trim()]),
                                tr("It closes 5 minutes after the last person leaves."),
                                false,
                            );
                            Ok(())
                        }
                        Err(code) => {
                            self.temp_room_error(code);
                            Ok(())
                        }
                    }
                }
                Action::InviteLink(room) => {
                    self.copy_invite(room);
                    Ok(())
                }
                Action::InviteMember(member) => {
                    let name = model::member_name(self.snap(), member)
                        .map(|(n, _)| n.to_owned())
                        .unwrap_or_default();
                    let room = self.snap().current_room;
                    let to = model::room_name(self.snap(), room).to_owned();
                    self.arrivals
                        .push((self.stats.elapsed() + DEMO_REPLY_AFTER, member, room));
                    self.toast(
                        trf("Invited {0} to {1}.", &[&name, &to]),
                        tr("Demo: they accept in a moment."),
                        false,
                    );
                    Ok(())
                }
                Action::DeleteMessage { room, index, .. } => {
                    if room == self.snap().current_room && index < self.local.chat.len() {
                        self.local.chat.remove(index);
                        self.toast(tr("Message deleted."), "", false);
                    }
                    Ok(())
                }
                Action::SetRole { member, role } => {
                    let role = model_role(role);
                    for m in self
                        .server
                        .snapshot
                        .rooms
                        .iter_mut()
                        .flat_map(|r| r.members.iter_mut())
                        .filter(|m| m.id == member)
                    {
                        m.role = role;
                    }
                    let name = model::member_name(self.snap(), member)
                        .map(|(n, _)| n.to_owned())
                        .unwrap_or_default();
                    self.toast(
                        trf("Role updated for {0}.", &[&name]),
                        tr("Demo: kept until you leave the demo."),
                        false,
                    );
                    Ok(())
                }
                Action::CreateRoom { .. }
                | Action::EditRoom { .. }
                | Action::Grant { .. } => {
                    self.toast(
                        tr("Not saved in the demo."),
                        tr("Connect to a server or start your own to manage rooms and roles."),
                        false,
                    );
                    Ok(())
                }
                Action::HostServer(reach) => {
                    self.host_server(reach);
                    Ok(())
                }
                Action::StopServer => {
                    self.stop_server();
                    Ok(())
                }
            };
            if let Err(code) = result {
                self.error_toast(code);
            }
            let next = self.server.snapshot.clone();
            self.local.on_snapshot(Some(&before), &next);
            if before.current_room != next.current_room {
                self.listener = self.listener && next.current_room != LOBBY;
            }
            if self.popover.is_some_and(|p| matches!(p, Popover::Member { id, .. } if model::member_name(&next, id).is_none())) {
                self.close_popover();
            }
        }
    }

    /// Same actions against the real server. Results come back as events.
    fn apply_online(&mut self, action: Action) {
        use net::{Request, Tag};
        let name_of = |s: &Self, id| {
            model::member_name(s.snap(), id)
                .map(|(n, _)| n.to_owned())
                .unwrap_or_default()
        };
        let (tag, request) = match action {
            Action::Join {
                room,
                password,
                listener,
            } => (
                Tag::Join { room, listener },
                Request::Join { room, password },
            ),
            Action::Move { member, room } => (
                Tag::Move {
                    name: name_of(self, member),
                    room,
                },
                Request::Move { member, room },
            ),
            Action::Kick(member) => (
                Tag::Kick {
                    name: name_of(self, member),
                },
                Request::Kick { member },
            ),
            Action::DeleteRoom(room) => (
                Tag::Delete {
                    name: model::room_name(self.snap(), room).to_owned(),
                },
                Request::Delete { room },
            ),
            Action::Disconnect => {
                self.end_session(None);
                return;
            }
            Action::Reconnect => {
                self.disconnected = None;
                if let (Some(form), Some(ctx)) = (self.last_form.clone(), self.ctx.clone()) {
                    if self.last_join_as_host
                        && let Some(host) = &self.local_server
                        && form.address == host.info.address.to_string()
                        && form.certificate.as_ref() == Some(&host.info.certificate)
                        && form.password == host.info.server_password
                    {
                        self.owner_auth = Some(host.info.owner_password.clone());
                    }
                    self.connect_with(form, &ctx);
                }
                return;
            }
            Action::CopyInvite => {
                self.toast(tr("Address copied."), tr("Friends also need the server password and, for a private server, its certificate or invitation."), false);
                return;
            }
            Action::CreateTemporary { name, password } => {
                let name = name.trim().to_string();
                (
                    Tag::CreateTemporary { name: name.clone() },
                    Request::CreateTemporary { name, password },
                )
            }
            Action::InviteLink(room) => {
                self.copy_invite(room);
                return;
            }
            Action::CreateRoom {
                name,
                password,
                parent,
                access,
            } => (
                Tag::CreateRoom { name: name.clone() },
                Request::Create {
                    name,
                    password,
                    parent,
                    access: wire_access(access),
                },
            ),
            Action::EditRoom {
                room,
                name,
                password,
                parent,
                access,
            } => (
                Tag::EditRoom { name: name.clone() },
                Request::Edit {
                    room,
                    name,
                    password,
                    parent,
                    access: wire_access(access),
                },
            ),
            Action::SetRole { member, role } => (
                Tag::SetRole {
                    name: name_of(self, member),
                },
                Request::SetRole { member, role },
            ),
            Action::DeleteMessage { room, id, .. } => {
                let Some(message) = id else {
                    // A live line gets its ID from the next history read.
                    self.toast(
                        tr("Try again in a moment."),
                        tr("The server has not confirmed this message yet."),
                        true,
                    );
                    self.schedule_history_refresh(Duration::ZERO);
                    return;
                };
                (Tag::DeleteMessage { room }, Request::DeleteMessage { room, message })
            }
            Action::Grant {
                member,
                moderate,
                enabled,
            } => (
                Tag::Grant {
                    name: name_of(self, member),
                    moderate,
                    enabled,
                },
                Request::Grant {
                    member,
                    privilege: if moderate {
                        net::Privilege::Moderate
                    } else {
                        net::Privilege::ManageRooms
                    },
                    enabled,
                },
            ),
            Action::HostServer(reach) => {
                self.host_server(reach);
                return;
            }
            Action::StopServer => {
                self.stop_server();
                return;
            }
            Action::ExitDemo | Action::InviteMember(_) => return,
        };
        let sent = self
            .online
            .as_ref()
            .is_some_and(|s| s.control(tag, request));
        if !sent {
            self.error_toast("busy");
        }
    }

    // ---- main window --------------------------------------------------

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            ui.label(RichText::new("Club Voice").strong().color(pal().accent));
            ui.add_space(8.0);
            if !self.in_server() {
                ui.label(RichText::new(tr("No server")).color(pal().muted));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button(tr("Settings"))
                        .on_hover_text(tr("Language, interface size, text size and keys"))
                        .clicked()
                    {
                        self.settings_page = Some(SettingsPage::Appearance);
                    }
                    ui.label(RichText::new(tr("Not connected")).color(pal().muted));
                    dot(ui, pal().dim);
                });
                return;
            }
            let label = if self.demo {
                pill(ui, tr("DEMO"), pal().accent).on_hover_text(tr(
                    "Made-up club with test people. Exit it from the server menu.",
                ));
                RichText::new(format!("{SERVER_NAME}   LAN · {SERVER_ADDR}")).color(pal().text)
            } else if self.server_name.trim().is_empty() {
                RichText::new(self.server_title()).color(pal().text)
            } else {
                RichText::new(format!("{}   {}", self.server_title(), self.address.trim()))
                    .color(pal().text)
            };
            let resp = ui
                .button(label)
                .on_hover_text(tr("Server: invite, saved servers, disconnect"));
            if resp.clicked() {
                self.open(Popover::Server {
                    anchor: resp.rect.left_bottom() + Vec2::new(0.0, 4.0),
                });
            }
            if self.live && ui.button(tr("Disconnect")).clicked() {
                self.close_popover();
                self.confirm = Some(Confirm::Disconnect);
            }
            if self.live
                && self.local_server.as_ref().is_some_and(|host| {
                    matches!(host.reach, local_server::Reach::Lan(_))
                        && self.address == host.info.address.to_string()
                })
                && ui.button(tr("Invite friends")).clicked()
            {
                self.open(Popover::Server {
                    anchor: resp.rect.left_bottom() + Vec2::new(0.0, 4.0),
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button(tr("Settings"))
                    .on_hover_text(tr("Language, interface size, text size and keys"))
                    .clicked()
                {
                    self.settings_page = Some(SettingsPage::Appearance);
                }
                let narrow = ui.ctx().content_rect().width() < MEMBERS_MIN_WINDOW;
                let members =
                    egui::Button::new(tr("Members")).selected(self.show_members && !narrow);
                let resp = lit(ui.add_enabled(!narrow, members))
                    .on_hover_text(tr("Show or hide everyone on the server"))
                    .on_disabled_hover_text(tr("Make the window wider to see the member list"));
                if resp.clicked() {
                    self.show_members = !self.show_members;
                    self.save_settings();
                }
                let (text, color) = if self.connected {
                    (tr("Connected"), pal().speaking)
                } else {
                    (tr("Disconnected"), pal().off)
                };
                // Narrow window (or large interface size): keep only the dot.
                let compact = ui.ctx().content_rect().width() < COMPACT_WIDTH;
                if !compact {
                    ui.label(RichText::new(text).color(color));
                }
                dot(ui, color);
                ui.add_space(12.0);
                if compact {
                } else if self.demo {
                    ui.label(
                        RichText::new(trf("Demo role: {0}", &[&role_name(self.snap().role)]))
                            .small()
                            .color(pal().dim),
                    )
                    .on_hover_text(tr(
                        "Pick another role on the start screen: exit the demo from the server menu",
                    ));
                } else {
                    ui.label(
                        RichText::new(trf("Your role: {0}", &[&role_name(self.snap().role)]))
                            .small()
                            .color(pal().dim),
                    )
                    .on_hover_text(tr("Given by the server owner"));
                }
            });
        });
    }

    fn tree(&mut self, ui: &mut egui::Ui) {
        if !self.in_server() {
            ui.label(
                RichText::new(tr("ROOMS"))
                    .small()
                    .strong()
                    .color(pal().muted),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(tr(
                    "Connect to a server to see its rooms and who is in them.",
                ))
                .color(pal().dim),
            );
            return;
        }
        if self.live && self.snap().rooms.is_empty() {
            ui.label(RichText::new(tr("Loading rooms...")).color(pal().dim));
        }
        // Rooms open and close with a short animation: the arrow turns and
        // the room's people slide in or out. A room still closing keeps its
        // rows until the animation ends.
        let ctx = ui.ctx().clone();
        let openness: BTreeMap<RoomId, f32> = self
            .snap()
            .rooms
            .iter()
            .map(|r| {
                let open = !self.local.collapsed.contains(&r.id);
                (
                    r.id,
                    ctx.animate_bool_with_time(
                        egui::Id::unique(("cv-room-open", r.id)),
                        open,
                        ROOM_ANIMATION,
                    ),
                )
            })
            .collect();
        let shown: BTreeSet<RoomId> = openness
            .iter()
            .filter(|(_, t)| **t <= 0.0)
            .map(|(id, _)| *id)
            .collect();
        let rows = model::tree_rows(self.snap(), &shown);
        let mut out = TreeOut::default();
        let mut measured = Vec::new();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let mut i = 0;
            while i < rows.len() {
                let row = &rows[i];
                let room = match row.kind {
                    RowKind::Room { id, .. } => Some(id),
                    RowKind::Member { .. } => None,
                };
                let t = room.and_then(|id| openness.get(&id).copied()).unwrap_or(1.0);
                self.tree_row(ui, i, row, t, &mut out);
                i += 1;
                let (Some(id), true) = (room, t > 0.0 && t < 1.0) else { continue };
                // Everything deeper than this room belongs to it.
                let end = rows[i..].iter().position(|r| r.depth <= row.depth).map_or(rows.len(), |n| i + n);
                let guess = (end - i) as f32 * 30.0;
                let full = self.room_heights.get(&id).copied().unwrap_or(guess);
                let height = full * t;
                let used = ui
                    .scope(|ui| {
                        let mut clip = ui.clip_rect();
                        clip.max.y = clip.max.y.min(ui.max_rect().top() + height);
                        ui.set_clip_rect(clip);
                        for (k, r) in rows.iter().enumerate().take(end).skip(i) {
                            self.tree_row(ui, k, r, 1.0, &mut out);
                        }
                    })
                    .response
                    .rect
                    .height();
                measured.push((id, used));
                // Take back the space the hidden part used, so rows below slide.
                ui.add_space(height - used);
                i = end;
            }
            if self.snap().temporary_rooms_enabled {
                ui.add_space(10.0);
                let resp = ui
                    .add(egui::Button::new(RichText::new(tr("+  Temporary room")).color(pal().muted)).frame_when_inactive(false))
                    .on_hover_text(tr("A room for you and your friends. It closes 5 minutes after the last person leaves."));
                if resp.clicked() {
                    out.create_temp = true;
                }
            }
        });
        self.room_heights.extend(measured);
        let TreeOut {
            toggle,
            open,
            join,
            create_temp,
        } = out;
        if create_temp {
            self.temp_form = Some(TempRoomForm {
                name: trf("{0}'s room", &[&self.my_name()]),
                password: String::new(),
                show: false,
                error: None,
            });
        }
        if let Some(id) = toggle {
            self.local.toggle_collapsed(id);
        }
        if let Some(p) = open {
            self.open(p);
        }
        if let Some(room) = join {
            let blocked = self
                .snap()
                .rooms
                .iter()
                .find(|r| r.id == room)
                .and_then(|r| model::join_blocker(self.snap(), r, None))
                .map(tr);
            match blocked {
                Some(reason) if room != self.snap().current_room => self.toast(reason, "", true),
                Some(_) => {}
                None => self.begin_join(room, false),
            }
        }
    }

    /// One tree row: a room with its arrow, name and badges, or a person.
    fn tree_row(
        &self,
        ui: &mut egui::Ui,
        i: usize,
        row: &model::Row,
        openness: f32,
        out: &mut TreeOut,
    ) {
        // Rooms read as groups: a hairline and a little air before each
        // top-level room, a faint guide line along each room's people.
        let is_room = matches!(row.kind, RowKind::Room { .. });
        if is_room && row.depth == 0 && i > 0 {
            ui.add_space(5.0);
            let (r, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
            ui.painter()
                .hline(r.x_range(), r.center().y, Stroke::new(1.0, pal().line));
            ui.add_space(4.0);
        } else if is_room && i > 0 {
            ui.add_space(2.0);
        }
        let row_resp = ui.horizontal(|ui| {
            ui.set_min_height(26.0);
            ui.add_space(row.depth as f32 * 16.0);
            match &row.kind {
                RowKind::Room {
                    id,
                    locked,
                    entry_restricted,
                    voice_restricted,
                    member_count,
                    collapsed,
                    current,
                    temporary,
                } => {
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(20.0, 26.0), Sense::click());
                    chevron_box(ui, rect, openness, resp.hovered());
                    if resp
                        .on_hover_text(if *collapsed {
                            tr("Expand")
                        } else {
                            tr("Collapse")
                        })
                        .clicked()
                    {
                        out.toggle = Some(*id);
                    }
                    let mut text = RichText::new(&row.label).color(if *current {
                        pal().text
                    } else {
                        pal().muted
                    });
                    if *current {
                        text = text.strong();
                    }
                    let mut button = egui::Button::new(text).frame_when_inactive(*current);
                    if *current {
                        button = button.fill(pal().active_row);
                    }
                    let resp = lit(ui.add(button))
                        .on_hover_text(tr("Double-click to join. Right-click for options."));
                    if resp.double_clicked() {
                        out.join = Some(*id);
                    } else if resp.secondary_clicked() {
                        let at = resp.interact_pointer_pos().unwrap_or(resp.rect.right_top());
                        out.open = Some(Popover::Room {
                            id: *id,
                            anchor: at,
                        });
                    }
                    // Badges that fit; the rest fold into "+N" with the same hints.
                    let mut badges: Vec<(&str, Color32, &str)> = Vec::new();
                    if *locked {
                        badges.push((
                            tr("Password"),
                            pal().accent,
                            tr("Asks for a password to join"),
                        ));
                    }
                    if *temporary {
                        badges.push((
                            tr("Temporary"),
                            pal().speaking,
                            tr("Made by a player. Closes 5 minutes after the last person leaves."),
                        ));
                    }
                    if *entry_restricted {
                        badges.push((
                            tr("Managers"),
                            pal().muted,
                            tr("Only room managers can enter"),
                        ));
                    } else if *voice_restricted {
                        badges.push((
                            tr("Listen only"),
                            pal().muted,
                            tr("Only room managers can talk here"),
                        ));
                    }
                    let reserve = 56.0;
                    let mut hidden = Vec::new();
                    for (text, color, hint) in badges {
                        let w = ui.fonts_mut(|f| {
                            f.layout_no_wrap(text.to_string(), FontId::proportional(11.5), color)
                                .size()
                                .x
                        }) + 22.0;
                        if hidden.is_empty() && ui.available_width() - reserve >= w {
                            pill(ui, text, color).on_hover_text(hint);
                        } else {
                            hidden.push(format!("{text}: {hint}"));
                        }
                    }
                    if !hidden.is_empty() {
                        ui.label(
                            RichText::new(format!("+{}", hidden.len()))
                                .small()
                                .color(pal().muted),
                        )
                        .on_hover_text(hidden.join("\n"));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let more = ui
                            .add(
                                egui::Button::new(RichText::new("...").color(pal().muted))
                                    .frame_when_inactive(false),
                            )
                            .on_hover_text(tr("Room options"));
                        if more.clicked() {
                            out.open = Some(Popover::Room {
                                id: *id,
                                anchor: more.rect.right_bottom(),
                            });
                        }
                        ui.label(
                            RichText::new(member_count.to_string())
                                .small()
                                .color(pal().muted),
                        );
                    });
                }
                RowKind::Member {
                    id, role, is_self, ..
                } => {
                    let speaking = self.local.speaking.contains(id);
                    avatar(ui, &row.label, speaking, 20.0);
                    let mut name =
                        RichText::new(&row.label).color(role_color(*role).unwrap_or(pal().text));
                    if speaking {
                        name = name.strong();
                    }
                    let selected = self.local.selected == Some(*id);
                    let mut button = egui::Button::new(name).frame_when_inactive(selected);
                    if selected {
                        button = button.fill(pal().hover);
                    }
                    let status = self.voice_status(*id);
                    let volume = self.local.volume_of(*id);
                    let volume_label = (volume != 100).then(|| format!("{volume}%"));
                    let labels = [
                        (is_self.then(|| tr("you")), pal().muted),
                        (role.badge().map(tr), pal().muted),
                        (volume_label.as_deref(), pal().accent),
                    ];
                    let small = egui::TextStyle::Small.resolve(ui.style());
                    let spacing = ui.spacing().item_spacing.x;
                    let labels_width: f32 = labels
                        .iter()
                        .filter_map(|(label, color)| {
                            label.map(|label| {
                                ui.painter()
                                    .layout_no_wrap(label.to_owned(), small.clone(), *color)
                                    .size()
                                    .x
                                    + spacing
                            })
                        })
                        .sum();
                    let bounds = ui.available_rect_before_wrap();
                    let mut name_bounds = bounds;
                    let status_width = status.width();
                    let trailing_space = if status_width > 0.0 {
                        status_width + 4.0 + spacing
                    } else {
                        0.0
                    };
                    name_bounds.max.x =
                        (bounds.right() - labels_width - trailing_space).max(bounds.left());
                    let resp = ui
                        .scope_builder(egui::UiBuilder::new().max_rect(name_bounds), |ui| {
                            lit(ui.add(button.truncate()))
                        })
                        .inner;
                    if resp.clicked() || resp.secondary_clicked() {
                        out.open = Some(Popover::Member {
                            id: *id,
                            anchor: resp.rect.right_top() + Vec2::new(8.0, 0.0),
                            moving: false,
                        });
                    }
                    let _ = resp.on_hover_text(if *is_self {
                        tr("Click for your microphone, sound and settings")
                    } else {
                        tr("Click for volume and options")
                    });
                    for (label, color) in labels {
                        if let Some(label) = label {
                            ui.label(RichText::new(label).small().color(color));
                        }
                    }
                    if status_width > 0.0 {
                        let right = bounds.right() - 4.0;
                        ui.add_space((right - status_width - ui.cursor().left()).max(0.0));
                        let (rect, _) = ui.allocate_exact_size(
                            Vec2::new(status_width, VOICE_ICON_SIZE),
                            Sense::hover(),
                        );
                        status.paint(ui, *id, rect.right_center(), pal().sidebar);
                    }
                }
            }
        });
        if !is_room {
            let x = row_resp.response.rect.left() + (row.depth as f32 - 1.0) * 16.0 + 10.0;
            let y = row_resp.response.rect.y_range();
            ui.painter().vline(x, y, Stroke::new(1.0, pal().line));
        }
    }

    fn start_screen(&mut self, ui: &mut egui::Ui) {
        // Scrolls when the window is short or the interface is large.
        egui::ScrollArea::vertical()
            .id_salt("start")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space((ui.available_height() / 2.0 - 280.0).max(16.0));
                ui.vertical_centered(|ui| {
                    let w = (ui.available_width() - 8.0).clamp(240.0, 420.0);
                    ui.set_max_width(w);
                    popup_frame()
                        .inner_margin(egui::Margin::same(20))
                        .show(ui, |ui| {
                            ui.set_width(w - 40.0);
                            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                self.start_form(ui)
                            });
                        });
                });
                ui.add_space(16.0);
            });
    }

    fn start_form(&mut self, ui: &mut egui::Ui) {
        {
            {
                ui.label(
                    RichText::new(tr("Welcome to Club Voice"))
                        .strong()
                        .size(20.0),
                );
                ui.add_space(10.0);
                ui.label(
                    RichText::new(tr("CONNECT TO A SERVER"))
                        .small()
                        .strong()
                        .color(pal().dim),
                );
                ui.add_space(2.0);
                let connecting = self.online.is_some() && !self.live;
                let mut submit = false;
                ui.add_enabled_ui(!connecting, |ui| {
                    ui.label(RichText::new(tr("Server address")).color(pal().muted));
                    let address_id = ui.make_persistent_id("join-address");
                    if ui.memory(|m| m.has_focus(address_id)) {
                        let pasted = ui.input_mut(|input| {
                            let index = input.events.iter().position(|event| matches!(event,
                                egui::Event::Paste(text) if text.trim().starts_with(local_server::LINK_PREFIX)))?;
                            match input.events.remove(index) {
                                egui::Event::Paste(text) => Some(text),
                                _ => None,
                            }
                        });
                        if let Some(link) = pasted {
                            self.address = link;
                            self.import_guest_link();
                        }
                    }
                    let address = ui.add(egui::TextEdit::singleline(&mut self.address).id(address_id).hint_text(tr("192.168.1.20:40772 or an invite link")).desired_width(f32::INFINITY))
                        .on_hover_text(tr("An invite link (club-voice://...) also opens its room after you connect."));
                    submit |= address.lost_focus();
                    if address.changed() {
                        self.owner_password.clear();
                        self.server_password.clear();
                        self.server_name.clear();
                        self.pinned_certificate = None;
                        self.certificate_path.clear();
                        self.join_error = None;
                        if self.address.trim().starts_with(local_server::LINK_PREFIX) {
                            self.import_guest_link();
                        }
                    }
                    self.invitation_row(ui);
                    ui.label(RichText::new(tr("Your name")).color(pal().muted));
                    submit |= ui.add(egui::TextEdit::singleline(&mut self.nickname).hint_text(tr("How others see you")).desired_width(f32::INFINITY)).lost_focus();
                    ui.label(RichText::new(tr("Server password (optional)")).color(pal().muted));
                    submit |= ui.add(
                        egui::TextEdit::singleline(&mut self.server_password)
                            .password(true)
                            .hint_text(tr("From the server owner"))
                            .desired_width(f32::INFINITY),
                    ).lost_focus();
                    egui::CollapsingHeader::new(tr("More connection options"))
                        .id_salt("cv-connect-options")
                        .default_open(!self.certificate_path.is_empty())
                        .show(ui, |ui| {
                            ui.label(RichText::new(tr("Server name (optional)")).color(pal().muted));
                            ui.add(egui::TextEdit::singleline(&mut self.server_name).hint_text(tr("Shown instead of the address")).desired_width(f32::INFINITY));
                            ui.label(RichText::new(tr("Certificate or invitation (private server)")).color(pal().muted));
                            if ui.add(
                                egui::TextEdit::singleline(&mut self.certificate_path)
                                    .hint_text(tr("Drop club-voice.der or a .cvjoin file here"))
                                    .desired_width(f32::INFINITY),
                            )
                            .on_hover_text(tr("A private server proves who it is with this file. Leave empty for a hosted server with a public certificate.")).changed()
                            {
                                self.pinned_certificate = None;
                                self.server_password.clear();
                                self.owner_password.clear();
                            }
                            ui.label(RichText::new(tr("Owner password (optional)")).color(pal().muted));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.owner_password)
                                    .password(true)
                                    .hint_text(tr("Only for the server owner"))
                                    .desired_width(f32::INFINITY),
                            )
                            .on_hover_text(tr("Sent after you join to get owner rights. Never saved."));
                            self.transfer.show(ui, &self.address, &self.certificate_path, self.pinned_certificate.as_deref());
                        });
                });
                ui.add_space(6.0);
                let blocker = if connecting {
                    Some(tr("Connecting..."))
                } else if self.address.trim().is_empty() && self.certificate_path.trim().is_empty()
                {
                    Some(tr("Enter the server address"))
                } else if !net::name_ok(self.nickname.trim()) {
                    Some(tr("Enter your name (up to 48 bytes)"))
                } else if !net::password_ok(&self.server_password) {
                    Some(tr("The server password has 16 to 128 characters"))
                } else {
                    None
                };
                ui.horizontal(|ui| {
                    let label = if connecting {
                        tr("Connecting...")
                    } else {
                        tr("Connect")
                    };
                    let connect =
                        egui::Button::new(RichText::new(label).strong().color(pal().on_accent))
                            .fill(pal().accent)
                            .min_size(Vec2::new(110.0, 32.0));
                    let resp = lit(ui.add_enabled(blocker.is_none(), connect));
                    let resp = match blocker {
                        Some(b) => resp.on_disabled_hover_text(b),
                        None => resp,
                    };
                    if resp.clicked()
                        || (blocker.is_none()
                            && submit
                            && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        let ctx = ui.ctx().clone();
                        self.start_connect(&ctx);
                    }
                    if connecting && ui.button(tr("Cancel")).clicked() {
                        self.online = None;
                    }
                });
                if let Some(err) = &self.join_error {
                    ui.label(RichText::new(i18n::retranslate(err)).color(pal().off));
                } else if let Some(reason) = blocker {
                    ui.label(RichText::new(reason).color(pal().muted));
                } else {
                    ui.label(
                        RichText::new(tr(
                            "The server checks its certificate before your password is sent.",
                        ))
                        .small()
                        .color(pal().dim),
                    );
                }
                self.host_section(ui, connecting);
                ui.add_space(8.0);
                egui::CollapsingHeader::new(tr("Or look around first")).show(ui, |ui| {
                ui.label(
                    RichText::new(tr("The demo is a made-up club with test people in rooms. Try the menus, passwords and moderation. Nothing leaves your PC."))
                        .color(pal().muted),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(tr("See the demo as"));
                    let roles = [
                        Role::Member,
                        Role::RoomManager,
                        Role::Moderator,
                        Role::Owner,
                    ];
                    egui::ComboBox::from_id_salt("cv-demo-role")
                        .selected_text(role_name(self.demo_role))
                        .show_ui(ui, |ui| {
                            for r in roles {
                                ui.selectable_value(&mut self.demo_role, r, role_name(r));
                            }
                        });
                });
                ui.add_space(8.0);
                if primary(ui, "Open demo").clicked() {
                    self.enter_demo();
                }
                });
            }
        }
    }

    fn import_file(&mut self, path: &std::path::Path) {
        self.owner_password.clear();
        self.server_password.clear();
        self.pinned_certificate = None;
        self.certificate_path.clear();
        // Never fall back to a previously saved server if the invitation is broken.
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cvjoin"))
        {
            self.address.clear();
            self.server_name.clear();
        }
        match net::read_certificate(path) {
            Ok((cert, address)) => {
                if let Some(address) = address {
                    self.address = address;
                    self.pinned_certificate = Some(cert);
                } else {
                    self.certificate_path = path.display().to_string();
                }
                self.join_error = None;
            }
            Err(error) => self.join_error = Some(error),
        }
    }

    fn import_guest_link(&mut self) {
        let link = std::mem::take(&mut self.address);
        self.owner_password.clear();
        self.server_password.clear();
        self.server_name.clear();
        self.pinned_certificate = None;
        self.certificate_path.clear();
        let Some(guest) = local_server::GuestLink::parse(&link) else {
            self.join_error =
                Some(tr("Invalid guest link. Copy the full link from the host.").into());
            return;
        };
        let address = guest.address.to_string();
        self.address = match guest.room {
            Some(room) => model::RoomInvite { address, room }.link(),
            None => address,
        };
        self.pinned_certificate = Some(guest.certificate);
        self.server_password = guest.password;
        self.join_error = None;
    }

    fn invitation_row(&mut self, ui: &mut egui::Ui) {
        if self.pinned_certificate.is_some() {
            ui.label(RichText::new(tr("Guest certificate loaded")).color(pal().speaking));
            return;
        }
        if self.certificate_path.trim().is_empty() {
            ui.label(
                RichText::new(tr(
                    "Have a .cvjoin file? Drop it here to fill the server address.",
                ))
                .small()
                .color(pal().muted),
            );
            return;
        }
        ui.horizontal(|ui| {
            let path = self.certificate_path.trim();
            let file = std::path::Path::new(path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(path);
            ui.label(RichText::new(file).small()).on_hover_text(path);
            if ui.small_button(tr("Remove file")).clicked() {
                self.certificate_path.clear();
                self.server_password.clear();
                self.owner_password.clear();
                self.join_error = None;
            }
        });
    }

    /// Start screen: run the built-in server and join it as owner.
    fn host_section(&mut self, ui: &mut egui::Ui, connecting: bool) {
        section(ui, "Or start your own server");
        if let Some(h) = &self.local_server {
            let addr = h.info.address.to_string();
            ui.label(
                RichText::new(trf("Your server is running at {0}.", &[&addr])).color(pal().muted),
            );
            ui.horizontal(|ui| {
                let reach = h.reach;
                if ui
                    .add_enabled(
                        !connecting && net::name_ok(self.nickname.trim()),
                        egui::Button::new(tr("Join it again")),
                    )
                    .clicked()
                {
                    self.pending.push(Action::HostServer(reach));
                }
                if ui.button(tr("Stop server")).clicked() {
                    self.pending.push(Action::StopServer);
                }
            });
            return;
        }
        ui.label(
            RichText::new(tr("Runs a real server inside this app and joins you as its owner. Rooms, roles and chat are kept for the next start."))
                .color(pal().muted),
        );
        ui.radio_value(&mut self.host_lan, false, tr("Only this computer"));
        ui.radio_value(
            &mut self.host_lan,
            true,
            tr("Local network: invite another computer"),
        );
        let lan_ip = self.host_ip.trim().parse::<std::net::Ipv4Addr>().ok();
        if self.host_lan {
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr("This computer's address")).color(pal().muted));
                ui.add(
                    egui::TextEdit::singleline(&mut self.host_ip)
                        .hint_text("192.168.1.20")
                        .desired_width(140.0),
                );
            });
            ui.label(
                RichText::new(tr("Windows may ask to allow Club Voice on the network. Allow it for private networks."))
                    .small()
                    .color(pal().dim),
            );
        }
        let blocker = if connecting {
            Some(tr("Connecting..."))
        } else if !net::name_ok(self.nickname.trim()) {
            Some(tr("Enter your name (up to 48 bytes)"))
        } else if self.host_lan && !lan_ip.is_some_and(local_server::lan_ok) {
            Some(tr(
                "Enter this computer's local network address, such as 192.168.1.20",
            ))
        } else {
            None
        };
        ui.add_space(4.0);
        let resp = lit(ui.add_enabled(
            blocker.is_none(),
            egui::Button::new(
                RichText::new(tr("Start server and join"))
                    .strong()
                    .color(pal().on_accent),
            )
            .fill(pal().accent)
            .min_size(Vec2::new(110.0, 30.0)),
        ));
        let resp = match blocker {
            Some(b) => resp.on_disabled_hover_text(b),
            None => resp,
        };
        if resp.clicked() {
            let reach = match (self.host_lan, lan_ip) {
                (true, Some(ip)) => local_server::Reach::Lan(ip),
                _ => local_server::Reach::ThisPc,
            };
            self.pending.push(Action::HostServer(reach));
        }
    }

    fn center(&mut self, ui: &mut egui::Ui) {
        if let Some(reason) = self.disconnected.clone() {
            ui.add_space(ui.available_height() / 3.0);
            ui.vertical_centered(|ui| {
                ui.heading(trf("Disconnected from {0}", &[&self.server_title()]));
                if !reason.is_empty() {
                    ui.label(RichText::new(i18n::retranslate(&reason)).color(pal().muted));
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.add_space((ui.available_width() - 220.0).max(0.0) / 2.0);
                    if primary(ui, "Reconnect").clicked() {
                        self.pending.push(Action::Reconnect);
                    }
                    if ui.button(tr("Back to start")).clicked() {
                        self.disconnected = None;
                    }
                });
            });
            return;
        }
        if !self.in_server() {
            self.start_screen(ui);
            return;
        }
        if !self.connected {
            ui.add_space(ui.available_height() / 3.0);
            ui.vertical_centered(|ui| {
                ui.heading(trf("Disconnected from {0}", &[&self.server_title()]));
                ui.label(
                    RichText::new(tr("You left the server. Nobody can hear you."))
                        .color(pal().muted),
                );
                ui.add_space(12.0);
                if primary(ui, "Reconnect").clicked() {
                    self.pending.push(Action::Reconnect);
                }
            });
            return;
        }
        self.chat_tabs(ui);
        if let Some(id) = self.chat_tab {
            self.dm_view(ui, id);
            return;
        }
        let room = self
            .snap()
            .rooms
            .iter()
            .find(|r| r.id == self.snap().current_room)
            .cloned();
        ui.horizontal(|ui| {
            ui.heading(model::room_name(self.snap(), self.snap().current_room));
            if let Some(room) = &room {
                ui.label(RichText::new(people(room.members.len())).color(pal().muted));
                if !model::can_talk(room, self.snap().role) {
                    ui.label(RichText::new(tr("Listen only")).color(pal().muted));
                } else if self.listener {
                    ui.label(RichText::new(tr("Listening")).color(pal().muted));
                } else {
                    ui.label(RichText::new(tr("You can talk")).color(pal().speaking));
                }
            }
        });
        ui.separator();
        let input_h = 44.0;
        let log_h = (ui.available_height() - input_h).max(0.0);
        let me = self.my_name();
        egui::ScrollArea::vertical()
            .max_height(log_h)
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if self.chat_pattern {
                    chat_pattern(ui.painter(), ui.clip_rect());
                }
                if let Some(note) = &self.history_note {
                    ui.label(RichText::new(i18n::retranslate(note)).color(pal().dim));
                } else if self.local.chat.is_empty() {
                    ui.label(RichText::new(tr("No messages in this room yet.")).color(pal().muted));
                }
                let demo = self.demo && !self.live;
                let deletable = self.live && self.snap().chat_deletion_supported || demo;
                let viewer = self.snap().role;
                let room = self.snap().current_room;
                if let Some((index, action)) = chat_log(
                    ui,
                    &self.local.chat,
                    &me,
                    self.message_size,
                    &|line| {
                        deletable
                            && (self.snap().granted("delete_messages")
                                || model::can_delete_line(viewer, line)
                                || demo && line.author == me)
                    },
                    &|name| {
                        let snap = self.snap();
                        snap.rooms
                            .iter()
                            .flat_map(|r| &r.members)
                            .find(|m| m.name == name)
                            .and_then(|m| role_color(m.role))
                    },
                ) {
                    self.chat_line_action(room, index, action, ui.ctx());
                }
            });
        let current = self.snap().current_room;
        let waiting = self.chat_pending == Some(current);
        let draft = self.room_drafts.entry(current).or_default();
        let hint = if waiting {
            tr("Sending...")
        } else {
            tr("Message this room")
        };
        let resp = ui.add_enabled(
            !waiting,
            egui::TextEdit::singleline(draft)
                .hint_text(hint)
                .desired_width(f32::INFINITY)
                .min_size(Vec2::new(0.0, 36.0)),
        );
        if resp.lost_focus()
            && ui.input(|i| i.key_pressed(egui::Key::Enter))
            && !draft.trim().is_empty()
        {
            if self.live {
                // The draft stays until the server confirms the line.
                let text = draft.trim().to_string();
                let sent = self
                    .online
                    .as_ref()
                    .is_some_and(|s| s.chat(current, text.clone(), self.chat_confirmed));
                if !sent {
                    self.error_toast("busy");
                } else if self.chat_confirmed {
                    self.chat_pending = Some(current);
                } else {
                    // Older servers do not confirm; show the line as sent.
                    self.room_drafts.remove(&current);
                    self.local.push_chat(model::ChatLine {
                        author: self.my_name(),
                        time: net::now_clock(),
                        text,
                        ..Default::default()
                    });
                }
            } else {
                let text = std::mem::take(draft);
                self.local.push_chat(model::ChatLine {
                    author: self.my_name(),
                    time: tr("now").into(),
                    text,
                    ..Default::default()
                });
            }
            resp.request_focus();
        }
    }

    /// Room chat first, then one tab per private conversation.
    /// Fetch the current room's history after `delay`, unless an earlier
    /// fetch is already planned.
    fn schedule_history_refresh(&mut self, delay: Duration) {
        if !self.live {
            return;
        }
        let at = self.stats.elapsed() + delay;
        self.history_refresh_at = Some(self.history_refresh_at.map_or(at, |t| t.min(at)));
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint_after(delay);
        }
    }

    fn history_tick(&mut self, ctx: &egui::Context) {
        let Some(at) = self.history_refresh_at else { return };
        let now = self.stats.elapsed();
        if now < at {
            ctx.request_repaint_after(at - now);
            return;
        }
        if self.history_refreshing {
            // One fetch at a time; look again shortly.
            self.history_refresh_at = Some(now + HISTORY_REFRESH_DELAY);
            ctx.request_repaint_after(HISTORY_REFRESH_DELAY);
            return;
        }
        self.history_refresh_at = None;
        let room = self.snap().current_room;
        if self.online.as_ref().is_some_and(|s| s.history(room)) {
            self.history_refreshing = true;
            self.live_since_refresh = 0;
        }
    }

    fn chat_line_action(
        &mut self,
        room: RoomId,
        index: usize,
        action: LineAction,
        ctx: &egui::Context,
    ) {
        let Some(line) = self.local.chat.get(index) else { return };
        match action {
            LineAction::Copy => {
                ctx.copy_text(line.text.clone());
                self.toast(tr("Copied."), "", false);
            }
            LineAction::Delete => {
                let mut preview: String = line.text.chars().take(80).collect();
                if preview.len() < line.text.len() {
                    preview.push('…');
                }
                self.confirm = Some(Confirm::DeleteMessage {
                    room,
                    index,
                    id: line.id,
                    preview,
                    own: line.own || line.author == self.my_name() && self.demo,
                });
            }
        }
    }

    fn chat_tabs(&mut self, ui: &mut egui::Ui) {
        if self.dms.open.is_empty() {
            return;
        }
        let mut select = None;
        let mut close = None;
        ui.horizontal_wrapped(|ui| {
            let room = format!(
                "# {}",
                model::room_name(self.snap(), self.snap().current_room)
            );
            if lit(ui.add(egui::Button::new(room).selected(self.chat_tab.is_none())))
                .on_hover_text(tr("Room chat"))
                .clicked()
            {
                select = Some(None);
            }
            for &id in &self.dms.open {
                let name = model::member_name(self.snap(), id)
                    .map_or(tr("Offline").to_string(), |(n, _)| n.to_owned());
                let unread = self.dms.unread.contains(&id);
                let mut text = RichText::new(&name);
                if unread {
                    text = text.strong().color(pal().accent);
                }
                let tab = lit(ui.add(egui::Button::new(text).selected(self.chat_tab == Some(id))));
                if tab
                    .on_hover_text(if unread {
                        tr("New private message")
                    } else {
                        tr("Private conversation")
                    })
                    .clicked()
                {
                    select = Some(Some(id));
                }
                let x = ui
                    .add(
                        egui::Button::new(RichText::new("x").small().color(pal().muted))
                            .frame_when_inactive(false),
                    )
                    .on_hover_text(trf("Close the conversation with {0}", &[&name]));
                if x.clicked() {
                    close = Some(id);
                }
                ui.add_space(4.0);
            }
        });
        ui.add_space(4.0);
        if let Some(tab) = select {
            self.chat_tab = tab;
            if let Some(id) = tab {
                self.dms.open(id);
            }
        }
        if let Some(id) = close {
            self.dms.close(id);
            if self.chat_tab == Some(id) {
                self.chat_tab = None;
            }
        }
    }

    fn dm_view(&mut self, ui: &mut egui::Ui, id: MemberId) {
        let who = model::member_name(self.snap(), id).map(|(n, r)| (n.to_owned(), r));
        let room = self
            .snap()
            .rooms
            .iter()
            .find(|r| r.members.iter().any(|m| m.id == id))
            .map(|r| r.name.clone());
        ui.horizontal(|ui| {
            match &who {
                Some((name, _)) => ui.heading(name),
                None => ui.heading(tr("Offline")),
            };
            if let Some((_, role)) = who {
                let mut sub = role_name(role).to_string();
                if let Some(room) = &room {
                    sub = trf("{0} · in {1}", &[&sub, &room]);
                }
                ui.label(RichText::new(sub).color(pal().muted));
            }
            ui.label(RichText::new(tr("Private")).color(pal().accent))
                .on_hover_text(tr("Only you and this person see these messages"));
        });
        ui.separator();
        let input_h = 44.0;
        let log_h = (ui.available_height() - input_h).max(0.0);
        let me = self.my_name();
        egui::ScrollArea::vertical()
            .id_salt(("dm", id))
            .max_height(log_h)
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if self.chat_pattern {
                    chat_pattern(ui.painter(), ui.clip_rect());
                }
                let lines = self.dms.lines(id);
                if lines.is_empty() {
                    let name = who.as_ref().map_or(tr("them"), |(n, _)| n.as_str());
                    ui.label(RichText::new(trf("This is the start of your private conversation with {0}.", &[&name])).color(pal().muted));
                    ui.label(RichText::new(tr("Demo: messages stay in this window. The v5 server has no private messages yet.")).small().color(pal().dim));
                }
                if let Some((index, LineAction::Copy)) =
                    chat_log(ui, lines, &me, self.message_size, &|_| false, &|_| None)
                    && let Some(line) = lines.get(index)
                {
                    ui.ctx().copy_text(line.text.clone());
                }
            });
        let online = who.is_some();
        let hint = match &who {
            Some((n, _)) => trf("Message {0}", &[n]),
            None => tr("They left the server. You cannot message them now.").to_string(),
        };
        let draft = self.dm_drafts.entry(id).or_default();
        let resp = ui.add_enabled(
            online,
            egui::TextEdit::singleline(draft)
                .hint_text(hint)
                .desired_width(f32::INFINITY)
                .min_size(Vec2::new(0.0, 36.0)),
        );
        if online
            && resp.lost_focus()
            && ui.input(|i| i.key_pressed(egui::Key::Enter))
            && !draft.trim().is_empty()
        {
            let text = std::mem::take(draft);
            self.send_dm(id, text);
            resp.request_focus();
        }
    }

    /// Everyone on the server, grouped by role, with search. Click a name
    /// for the usual participant menu; double-click to message them.
    fn members_panel(&mut self, ui: &mut egui::Ui) {
        let all = model::server_members(self.snap(), "");
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(trf("MEMBERS · {0}", &[&all.len()]))
                    .small()
                    .strong()
                    .color(pal().muted),
            );
        });
        ui.add_space(4.0);
        ui.add(
            egui::TextEdit::singleline(&mut self.member_filter)
                .hint_text(tr("Find a person"))
                .desired_width(f32::INFINITY),
        );
        ui.add_space(6.0);
        let list = model::server_members(self.snap(), &self.member_filter);
        let mut open = None;
        let mut message = None;
        egui::ScrollArea::vertical()
            .id_salt("members")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if list.is_empty() {
                    ui.label(RichText::new(tr("Nobody with that name.")).color(pal().dim));
                }
                let mut group = None;
                for m in &list {
                    let rank = model::role_rank(m.role);
                    if group != Some(rank) {
                        group = Some(rank);
                        let title = tr(match rank {
                            0 => "OWNER",
                            1 => "ADMINS",
                            2 => "MODERATORS",
                            3 => "ROOM MANAGERS",
                            _ => "MEMBERS",
                        });
                        let n = list
                            .iter()
                            .filter(|x| model::role_rank(x.role) == rank)
                            .count();
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!("{title} · {n}"))
                                .small()
                                .strong()
                                .color(pal().dim),
                        );
                    }
                    let speaking = self.local.speaking.contains(&m.id);
                    let selected = self.local.selected == Some(m.id) || self.chat_tab == Some(m.id);
                    let unread = self.dms.unread.contains(&m.id);
                    let w = ui.available_width();
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 40.0), Sense::click());
                    let background = if selected {
                        pal().hover
                    } else if resp.hovered() {
                        pal().raised
                    } else {
                        pal().sidebar
                    };
                    if selected || resp.hovered() {
                        ui.painter()
                            .rect_filled(rect, CornerRadius::same(6), background);
                    }
                    let c = egui::pos2(rect.left() + 18.0, rect.center().y);
                    ui.painter().circle_filled(c, 13.0, pal().hover);
                    if speaking {
                        ui.painter()
                            .circle_stroke(c, 14.0, Stroke::new(2.0, pal().speaking));
                    }
                    let initial: String = m.name.chars().take(1).collect();
                    ui.painter().text(
                        c,
                        Align2::CENTER_CENTER,
                        initial,
                        FontId::proportional(13.0),
                        pal().text,
                    );
                    let name = if m.is_self {
                        trf("{0} (you)", &[&m.name])
                    } else {
                        m.name.clone()
                    };
                    let status = self.voice_status(m.id);
                    let right = rect.right() - if unread { 24.0 } else { 6.0 };
                    let text_width = (right - status.width() - 6.0 - rect.left() - 38.0).max(0.0);
                    let room = trf("in {0}", &[&model::room_name(self.snap(), m.room)]);
                    for (text, y, font_size, color) in [
                        (name, 4.0, 14.0, role_color(m.role).unwrap_or(pal().text)),
                        (room, 22.0, 11.5, pal().muted),
                    ] {
                        let mut job = egui::text::LayoutJob::simple(
                            text,
                            FontId::proportional(font_size),
                            color,
                            text_width,
                        );
                        job.wrap.max_rows = 1;
                        job.wrap.break_anywhere = true;
                        let galley = ui.painter().layout_job(job);
                        ui.painter()
                            .galley(rect.left_top() + Vec2::new(38.0, y), galley, color);
                    }
                    status.paint(ui, m.id, egui::pos2(right, rect.center().y), background);
                    if unread {
                        ui.painter().circle_filled(
                            egui::pos2(rect.right() - 12.0, rect.center().y),
                            4.0,
                            pal().accent,
                        );
                    }
                    let tip = if m.is_self {
                        tr("Click for your microphone, sound and settings")
                    } else if unread {
                        tr("New private message. Double-click to read it.")
                    } else if self.live {
                        tr("Click for volume and options")
                    } else {
                        tr("Click for options. Double-click to send a message.")
                    };
                    let resp = resp.on_hover_text(tip);
                    if resp.double_clicked() && !self.live && !m.is_self {
                        message = Some(m.id);
                    } else if resp.clicked() || resp.secondary_clicked() {
                        let anchor = rect.left_top() - Vec2::new(MENU_WIDTH + 24.0 + 8.0, 0.0);
                        open = Some(Popover::Member {
                            id: m.id,
                            anchor,
                            moving: false,
                        });
                    }
                }
            });
        if let Some(id) = message {
            self.open_dm(id);
        } else if let Some(p) = open {
            self.open(p);
        }
    }

    fn call_bar(&mut self, ui: &mut egui::Ui) {
        let on_server = self.connected && self.in_server();
        ui.add_enabled_ui(on_server, |ui| {
            ui.horizontal_centered(|ui| {
                let me = if self.in_server() {
                    self.my_name()
                } else {
                    tr("You").to_string()
                };
                ui.label(RichText::new(me).strong());
                // One source of truth for talking: the room's voice rule, then
                // listener mode, then the mic switch.
                let room_allows = self.room_allows_talk();
                let status = if !on_server {
                    tr("Not connected")
                } else if self.live && self.audio_note.is_some() {
                    tr("Voice unavailable")
                } else if self.live && self.playback.is_none() {
                    tr("Starting voice...")
                } else if !room_allows {
                    tr("Listen only")
                } else if self.listener {
                    tr("Listening")
                } else {
                    tr("Voice connected")
                };
                let compact = ui.ctx().content_rect().width() < COMPACT_WIDTH;
                let button_w = if compact { 64.0 } else { 80.0 };
                if !compact {
                    let status = ui.label(RichText::new(status).small().color(pal().muted));
                    if let Some(note) = &self.audio_note {
                        status.on_hover_text(i18n::retranslate(note));
                    } else if let Some(out) = &self.playback {
                        status.on_hover_text(trf("Playing through {0}", &[&device_label(out)]));
                    }
                }
                ui.add_space(if compact { 8.0 } else { 24.0 });
                let talking = room_allows && !self.listener && self.local.mic_on;
                let mic_hint = if self.mic_pending {
                    tr("Mic...")
                } else if talking {
                    tr("Mic on")
                } else {
                    tr("Mic off")
                };
                let icon_w = if compact { 44.0 } else { 52.0 };
                let resp = icon_button(
                    ui,
                    room_allows,
                    icon_w,
                    paint_mic,
                    talking,
                    self.mic_pending,
                );
                let resp = resp
                    .on_disabled_hover_text(tr("Only room managers can talk in this room"))
                    .on_hover_text(if self.listener {
                        tr("You joined as listener. Turning the mic on makes you a speaker.")
                    } else {
                        mic_hint
                    });
                if resp.clicked() {
                    self.mic_click();
                }
                let sound_hint = if self.local.sound_on {
                    tr("Sound on")
                } else {
                    tr("Sound off")
                };
                let resp = icon_button(
                    ui,
                    true,
                    icon_w,
                    paint_headphones,
                    self.local.sound_on,
                    false,
                )
                .on_hover_text(sound_hint);
                if resp.clicked() {
                    self.sound_click();
                }
                let mode = match self.talk_mode {
                    TalkMode::PushToTalk if self.local.ptt_down => {
                        tr("Push to talk · talking").to_string()
                    }
                    TalkMode::PushToTalk => trf(
                        tr("Push to talk · hold {0}"),
                        &[&self.bind_text(BindSlot::PushToTalk)],
                    ),
                    TalkMode::VoiceActivity => tr("Voice activity").to_string(),
                };
                if !compact {
                    ui.label(RichText::new(mode).color(pal().accent));
                }
                if ui
                    .add(
                        egui::Button::new(tr("Sound settings")).min_size(Vec2::new(button_w, 36.0)),
                    )
                    .clicked()
                {
                    self.close_popover();
                    self.settings_page = Some(SettingsPage::Sound);
                }
                if !on_server {
                    return;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let in_lobby = self.snap().current_room == LOBBY;
                    let disconnect = self.live && in_lobby;
                    let (label, hint) = if disconnect {
                        ("Disconnect", "Asks first. You leave voice and chat.")
                    } else {
                        ("Leave room", "Go back to the Lobby")
                    };
                    let leave =
                        egui::Button::new(RichText::new(tr(label)).color(Color32::WHITE).strong())
                            .fill(pal().danger)
                            .min_size(Vec2::new(if compact { 84.0 } else { 110.0 }, 36.0));
                    let resp = lit(ui.add_enabled(disconnect || !in_lobby, leave))
                        .on_disabled_hover_text(tr("You are in the Lobby"));
                    if resp.on_hover_text(tr(hint)).clicked() {
                        if disconnect {
                            self.close_popover();
                            self.confirm = Some(Confirm::Disconnect);
                        } else {
                            self.pending.push(Action::Join {
                                room: LOBBY,
                                password: String::new(),
                                listener: false,
                            });
                        }
                    }
                });
            });
        });
    }

    // ---- popovers -----------------------------------------------------

    fn popovers(&mut self, ctx: &egui::Context) {
        let Some(p) = self.popover else { return };
        let (anchor, pivot) = match p {
            Popover::Member { anchor, .. }
            | Popover::Room { anchor, .. }
            | Popover::Server { anchor } => (anchor, Align2::LEFT_TOP),
        };
        // A combo box list is its own popup. If one was open when this frame
        // began, the click belongs to it and must not close the menu.
        let list_was_open = egui::Popup::is_any_open(ctx);
        let resp = egui::Area::new(egui::Id::unique("cv-popover"))
            .order(egui::Order::Foreground)
            // Measure the menu against the window height, not egui's 400 px
            // default, so a long menu is not cut off before its last items.
            .default_height(ctx.content_rect().height())
            .fixed_pos(anchor)
            .pivot(pivot)
            .constrain(true)
            .show(ctx, |ui| {
                popup_frame().show(ui, |ui| {
                    roomy(ui);
                    ui.set_width(MENU_WIDTH);
                    egui::ScrollArea::vertical()
                        .id_salt(("menu", self.popover_frame))
                        .max_height((ctx.content_rect().height() - 48.0).max(100.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| match p {
                            Popover::Member { id, moving, .. } => self.member_menu(ui, id, moving),
                            Popover::Room { id, .. } => self.room_menu(ui, id),
                            Popover::Server { .. } => self.server_menu(ui),
                        });
                });
            })
            .response;
        // The click that opened the menu lands outside it in the same frame.
        let fresh = self.popover_frame == self.frame_no;
        if !fresh && !list_was_open && resp.clicked_elsewhere() {
            self.close_popover();
        }
    }

    fn member_menu(&mut self, ui: &mut egui::Ui, id: MemberId, moving: bool) {
        let Some((name, role)) =
            model::member_name(self.snap(), id).map(|(n, r)| (n.to_owned(), r))
        else {
            self.close_popover();
            return;
        };
        let is_self = id == self.snap().member_id;
        ui.horizontal(|ui| {
            avatar(ui, &name, self.local.speaking.contains(&id), 32.0);
            ui.vertical(|ui| {
                let shown = if is_self {
                    trf("{0} (you)", &[&name])
                } else {
                    name.clone()
                };
                ui.label(
                    RichText::new(shown)
                        .strong()
                        .size(15.0)
                        .color(role_color(role).unwrap_or(pal().text)),
                );
                let room = self
                    .snap()
                    .rooms
                    .iter()
                    .find(|r| r.members.iter().any(|m| m.id == id))
                    .map(|r| r.name.clone());
                let mut sub = role_name(role).to_string();
                if let Some(room) = room {
                    sub = trf("{0} · in {1}", &[&sub, &room]);
                }
                ui.label(RichText::new(sub).small().color(pal().muted));
            });
        });
        ui.add_space(4.0);
        if is_self {
            self.self_menu_items(ui, role);
            return;
        }
        let here = self
            .snap()
            .rooms
            .iter()
            .any(|r| r.id == self.snap().current_room && r.members.iter().any(|m| m.id == id));
        if self.live {
            if !here && menu_item(ui, tr("Copy invite to this room"), None, None, false) {
                self.pending
                    .push(Action::InviteLink(self.snap().current_room));
                self.close_popover();
            }
        } else {
            let no_invite = if here {
                Some(tr("Already in your room"))
            } else {
                None
            };
            if menu_item(
                ui,
                tr("Invite to your room"),
                Some(tr("Asks them to come to the room you are in")),
                no_invite,
                false,
            ) {
                self.pending.push(Action::InviteMember(id));
                self.close_popover();
            }
            if menu_item(
                ui,
                tr("Send message"),
                Some(&trf("Private: only you and {0} see it", &[&name])),
                None,
                false,
            ) {
                self.pending_dm = Some(id);
            }
        }
        self.role_items(ui, id, role, false);
        section(ui, "Only for you");
        let max_vol = 200;
        let mut vol = (self.local.volume_of(id) as u32).min(max_vol);
        let mut muted = self.local.locally_muted.contains(&id);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Participant volume")).color(pal().text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(format!("{vol}%")).color(if muted {
                    pal().dim
                } else if vol == 100 {
                    pal().muted
                } else {
                    pal().accent
                }));
            });
        });
        ui.spacing_mut().slider_width = MENU_WIDTH - 8.0;
        if ui
            .add_enabled(
                !muted,
                egui::Slider::new(&mut vol, 0..=max_vol).show_value(false),
            )
            .changed()
        {
            self.local.set_volume(id, vol as u8);
            self.sync_voice_settings();
        }
        if ui.checkbox(&mut muted, tr("Mute for me")).changed() {
            if muted {
                self.local.locally_muted.insert(id);
            } else {
                self.local.locally_muted.remove(&id);
            }
            self.sync_voice_settings();
            self.play_sound(
                if muted {
                    audio_check::Cue::MicOff
                } else {
                    audio_check::Cue::MicOn
                },
                false,
            );
        }
        ui.horizontal(|ui| {
            let note = trf("Changes how loud {0} is for you only.", &[&name]);
            ui.add(egui::Label::new(RichText::new(note).small().color(pal().dim)).wrap());
        });
        if menu_item(
            ui,
            tr("Reset to 100%"),
            None,
            (vol == 100).then_some(tr("Already at 100%")),
            false,
        ) {
            self.local.set_volume(id, 100);
            self.sync_voice_settings();
        }

        let viewer = self.snap().role;
        let can_move = self.snap().granted("move");
        let can_kick = self.snap().granted("kick");
        let can_mute = self.snap().granted("mute");
        if !(can_move || can_kick || can_mute) {
            return;
        }
        section(ui, "Moderation");
        let blocked = (role != Role::Member && !model::can_moderate(viewer, role)).then_some(tr(match role {
            Role::Owner => "Nobody can move or disconnect the owner",
            _ => "Moderators can act only on regular members",
        }));
        let label = if moving {
            tr("Move to room (choose below)")
        } else {
            tr("Move to room...")
        };
        if can_move && menu_item(
            ui,
            label,
            Some(tr("Pick the room to put them in")),
            blocked,
            false,
        ) {
            self.popover = Some(match self.popover {
                Some(Popover::Member { id, anchor, moving }) => Popover::Member {
                    id,
                    anchor,
                    moving: !moving,
                },
                other => other.unwrap_or(Popover::Member {
                    id,
                    anchor: Pos2::ZERO,
                    moving: true,
                }),
            });
        }
        if can_move && moving && blocked.is_none() {
            let rows: Vec<(RoomId, String, Option<&'static str>)> = self
                .snap()
                .rooms
                .iter()
                .map(|r| {
                    let reason = if r.members.iter().any(|m| m.id == id) {
                        Some(tr("Already there"))
                    } else if !model::can_enter(r, role) {
                        Some(tr("Only room managers can enter"))
                    } else {
                        None
                    };
                    (r.id, r.name.clone(), reason)
                })
                .collect();
            egui::ScrollArea::vertical()
                .max_height(180.0)
                .show(ui, |ui| {
                    for (room, rname, reason) in rows {
                        ui.horizontal(|ui| {
                            ui.add_space(14.0);
                            ui.vertical(|ui| {
                                if menu_item(ui, &rname, None, reason, false) {
                                    self.pending.push(Action::Move { member: id, room });
                                    self.close_popover();
                                }
                            });
                        });
                    }
                });
        }
        if can_kick && menu_item(
            ui,
            tr("Disconnect from server..."),
            Some(tr("Asks first. They can reconnect.")),
            blocked,
            true,
        ) {
            self.confirm = Some(Confirm::Kick {
                member: id,
                name: name.clone(),
            });
            self.close_popover();
        }
        let flags = self
            .snap()
            .rooms
            .iter()
            .flat_map(|room| &room.members)
            .find(|member| member.id == id)
            .and_then(|member| member.server_voice);
        let mut mic_muted = flags.is_some_and(|p| p.mic_muted);
        let mut deafened = flags.is_some_and(|p| p.deafened);
        ui.add_enabled_ui(
            can_mute && blocked.is_none() && self.live && self.snap().server_voice_supported,
            |ui| {
                let mute_changed = ui.checkbox(&mut mic_muted, tr("Server mute")).changed();
                let deafen_changed = ui.checkbox(&mut deafened, tr("Server deafen")).changed();
                if mute_changed || deafen_changed {
                    self.send_moderation(
                        net::Tag::ServerVoice,
                        net::Request::SetServerVoice {
                            member: id,
                            mic_muted,
                            deafened,
                        },
                    );
                    self.close_popover();
                }
            },
        );
        if viewer.moderates() && menu_item(
            ui,
            tr("Ban..."),
            Some(tr("For a time or for good, with a reason")),
            blocked.or((!self.live || !self.snap().server_bans_supported)
                .then_some(tr("Unavailable on this server"))),
            true,
        ) {
            self.ban_form = Some(admin::BanForm::new(id, name));
            self.close_popover();
        }
    }

    /// Discord-style role picker inside a person's menu. Shown to those who
    /// may change roles; each choice says why it is unavailable.
    fn role_items(&mut self, ui: &mut egui::Ui, id: MemberId, role: Role, is_self: bool) {
        let viewer = self.snap().role;
        let supported = self.snap().role_selection_supported || (self.demo && !self.live);
        if !model::assigns_roles(viewer) || !supported || role == Role::Owner {
            return;
        }
        if self.live && self.snap().groups_supported && viewer == Role::Owner {
            if ui.button(tr("Groups and privilege keys")).clicked() {
                self.open_groups();
                self.groups.focus_member = Some(id);
                self.close_popover();
            }
            ui.small(tr(
                "Setting a direct role removes server group memberships.",
            ));
        }
        section(ui, "Role");
        for choice in model::ASSIGNABLE {
            let allowed = model::can_assign_role(viewer, is_self, role, choice);
            let why = (!allowed).then(|| {
                tr(if is_self {
                    "You cannot change your own role"
                } else if role == Role::RoomManagerModerator {
                    "Only the owner changes an admin's role"
                } else {
                    "Only the owner makes admins"
                })
            });
            let current = role == choice;
            if role_choice(ui, choice, current, why) && !current {
                if let Some(wire) = wire_role(choice) {
                    self.pending.push(Action::SetRole {
                        member: id,
                        role: wire,
                    });
                }
            }
        }
    }

    /// Your own entry in the member list or the room tree.
    fn self_menu_items(&mut self, ui: &mut egui::Ui, role: Role) {
        ui.label(
            RichText::new(role_summary(role))
                .small()
                .color(pal().dim),
        );
        ui.add_space(2.0);
        let in_voice = self.connected && self.in_server();
        let mic = if self.local.mic_on {
            tr("Turn microphone off")
        } else {
            tr("Turn microphone on")
        };
        if menu_item(ui, mic, None, (!in_voice).then_some(tr("Join a room first")), false) {
            self.mic_click();
        }
        let sound = if self.local.sound_on {
            tr("Turn sound off")
        } else {
            tr("Turn sound on")
        };
        if menu_item(ui, sound, None, None, false) {
            self.sound_click();
        }
        if menu_item(
            ui,
            tr("Sound settings..."),
            Some(tr("Microphone, speakers, sensitivity")),
            None,
            false,
        ) {
            self.settings_page = Some(SettingsPage::Sound);
            self.close_popover();
        }
        if menu_item(ui, tr("Settings..."), None, None, false) {
            self.settings_page = Some(SettingsPage::Appearance);
            self.close_popover();
        }
        self.server_admin_items(ui);
    }

    fn room_menu(&mut self, ui: &mut egui::Ui, id: RoomId) {
        let Some(room) = self.snap().rooms.iter().find(|r| r.id == id).cloned() else {
            self.close_popover();
            return;
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(&room.name).strong().size(18.0));
            if room.locked {
                pill(ui, tr("Password"), pal().accent);
            }
            if room.access.manager_entry {
                pill(ui, tr("Managers"), pal().muted);
            } else if room.access.manager_voice {
                pill(ui, tr("Listen only"), pal().muted);
            }
        });
        ui.label(
            RichText::new(people(room.members.len()))
                .small()
                .color(pal().muted),
        );
        ui.add_space(4.0);
        let blocker = model::join_blocker(self.snap(), &room, None).map(tr);
        let join_label = if room.locked {
            tr("Join...")
        } else {
            tr("Join")
        };
        let join_hint = if room.locked {
            tr("Asks for the room password")
        } else {
            tr("Talk and listen here")
        };
        if menu_item(ui, join_label, Some(join_hint), blocker, false) {
            self.begin_join(id, false);
        }
        if menu_item(
            ui,
            tr("Join as listener"),
            Some(tr("Your mic stays off in this room")),
            blocker,
            false,
        ) {
            self.begin_join(id, true);
        }
        if menu_item(
            ui,
            tr("Copy invite to this room"),
            Some(tr("A link that opens this room on this server")),
            None,
            false,
        ) {
            self.pending.push(Action::InviteLink(id));
            self.close_popover();
        }
        if room.temporary {
            ui.label(
                RichText::new(tr(
                    "Temporary: closes 5 minutes after the last person leaves.",
                ))
                .small()
                .color(pal().dim),
            );
        }

        let viewer = self.snap().role;
        if !viewer.manages_rooms() {
            return;
        }
        section(ui, "Manage room");
        if self.live && !room.temporary {
            let create = menu_item(ui, tr("Create subroom..."), None, None, false);
            let editable = viewer == Role::Owner && !model::is_builtin_room(id);
            let edit = editable && menu_item(ui, tr("Rename and access..."), None, None, false);
            let password = editable && menu_item(ui, tr("Change password..."), None, None, false);
            if create || edit || password {
                let mut form = if create {
                    admin::RoomForm::create(Some(id))
                } else {
                    admin::RoomForm::edit(&room)
                };
                if password {
                    form.new_password = true;
                    form.mode = if form.mode.needs_role() {
                        admin::AccessMode::RoleAndPassword
                    } else {
                        admin::AccessMode::Password
                    };
                }
                self.admin.form = Some(form);
                self.settings_page = Some(SettingsPage::Rooms);
                self.admin.open = true;
                self.close_popover();
            }
        }
        let delete_blocked = if viewer != Role::Owner {
            Some(tr("Only the owner can delete rooms"))
        } else if room.temporary {
            Some(tr("Built-in and temporary rooms stay as they are"))
        } else if model::is_builtin_room(id) {
            Some(tr("Built-in room: Lobby, Team A and Team B always stay"))
        } else if self.snap().rooms.iter().any(|r| r.parent == Some(id)) {
            Some(tr("Delete its subrooms first"))
        } else if !room.members.is_empty() {
            Some(tr("Move everyone out first"))
        } else {
            None
        };
        if menu_item(
            ui,
            tr("Delete room..."),
            Some(tr("Asks first. Cannot be undone.")),
            delete_blocked,
            true,
        ) {
            self.confirm = Some(Confirm::DeleteRoom {
                room: id,
                name: room.name.clone(),
            });
            self.close_popover();
        }
    }

    fn server_menu(&mut self, ui: &mut egui::Ui) {
        if self.live {
            let address = self.server_title();
            ui.label(RichText::new(&address).strong().size(18.0));
            let kind = if self
                .last_form
                .as_ref()
                .is_some_and(|f| f.certificate.is_some())
            {
                tr("Private server")
            } else {
                tr("Hosted server")
            };
            ui.label(RichText::new(kind).small().color(pal().muted));
            ui.add_space(4.0);
            if menu_item(
                ui,
                tr("Copy address"),
                Some(tr("Friends also need the server password")),
                None,
                false,
            ) {
                if let Some(form) = &self.last_form {
                    ui.ctx().copy_text(form.address.clone());
                }
                self.pending.push(Action::CopyInvite);
                self.close_popover();
            }
            self.server_admin_items(ui);
            self.own_server_items(ui);
            ui.add_space(4.0);
            ui.separator();
            if menu_item(
                ui,
                tr("Disconnect"),
                Some(tr("Asks first. You leave voice and chat.")),
                None,
                true,
            ) {
                self.confirm = Some(Confirm::Disconnect);
                self.close_popover();
            }
            return;
        }
        ui.label(RichText::new(SERVER_NAME).strong().size(18.0));
        ui.label(
            RichText::new(format!("LAN · {SERVER_ADDR}"))
                .small()
                .color(pal().muted),
        );
        ui.add_space(4.0);
        if menu_item(
            ui,
            tr("Copy invite"),
            Some(tr("Server address for friends on this network")),
            None,
            false,
        ) {
            ui.ctx().copy_text(format!("club-voice://{SERVER_ADDR}"));
            self.pending.push(Action::CopyInvite);
            self.close_popover();
        }
        self.server_admin_items(ui);
        section(ui, "Saved servers");
        let _ = menu_item(
            ui,
            &trf("{0} (connected)", &[&SERVER_NAME]),
            Some(SERVER_ADDR),
            Some(tr("You are connected to it")),
            false,
        );
        let _ = menu_item(
            ui,
            tr("Home LAN"),
            Some("192.168.0.10:40772"),
            Some(tr(NOT_IN_BUILD)),
            false,
        );
        let _ = menu_item(ui, tr("Add server..."), None, Some(tr(NOT_IN_BUILD)), false);
        section(ui, "Demo");
        if menu_item(
            ui,
            tr("Exit demo"),
            Some(tr("Back to the start screen. The test people go away.")),
            None,
            false,
        ) {
            self.pending.push(Action::ExitDemo);
            self.close_popover();
        }
        ui.add_space(4.0);
        ui.separator();
        if self.connected {
            if menu_item(
                ui,
                tr("Disconnect"),
                Some(tr("Asks first. You leave voice and chat.")),
                None,
                true,
            ) {
                self.confirm = Some(Confirm::Disconnect);
                self.close_popover();
            }
        } else if menu_item(ui, tr("Reconnect"), None, None, false) {
            self.pending.push(Action::Reconnect);
            self.close_popover();
        }
    }

    /// "Server settings..." for the owner, room managers and moderators.
    fn server_admin_items(&mut self, ui: &mut egui::Ui) {
        if self.live
            && self.snap().groups_supported
            && menu_item(ui, tr("Groups and privilege keys"), None, None, false)
        {
            self.open_groups();
            self.close_popover();
        }
        if !admin::can_open(self.snap().role) {
            return;
        }
        if menu_item(
            ui,
            tr("Server settings..."),
            Some(tr("Rooms, room access and roles")),
            None,
            false,
        ) {
            self.settings_page = Some(SettingsPage::Rooms);
            self.admin.open = true;
            self.close_popover();
        }
    }

    /// Invitation and Stop for the server started from this window.
    fn own_server_items(&mut self, ui: &mut egui::Ui) {
        let Some(info) = self.local_server.as_ref().map(|h| h.info.clone()) else {
            return;
        };
        section(ui, "Your server");
        if let std::net::SocketAddr::V4(lan) = info.address
            && local_server::lan_ok(*lan.ip())
        {
            ui.label(
                RichText::new(tr(
                    "Guest links include the server password. Share privately.",
                ))
                .small(),
            );
            if ui.button(tr("Copy LAN link")).clicked() {
                self.copy_guest_link(ui, &info, lan);
            }
            egui::CollapsingHeader::new(tr("Friends on the internet")).show(ui, |ui| {
                ui.label(trf("Forward UDP to {0}. Enter your public IPv4 and external port.", &[&lan.to_string()]));
                ui.add(egui::TextEdit::singleline(&mut self.public_endpoint)
                    .hint_text(tr("Public IPv4 or IPv4:port")).desired_width(f32::INFINITY));
                if let Some(public) = local_server::public_address(&self.public_endpoint, lan.port()) {
                    if ui.button(tr("Copy internet link")).clicked() {
                        self.copy_guest_link(ui, &info, public);
                    }
                    if ui.button(tr("Save internet .cvjoin without password")).clicked() {
                        match info.export_direct(public) {
                            Ok(path) => {
                                ui.ctx().copy_text(path.display().to_string());
                                self.toast(tr("Invitation path copied."), tr("Send this .cvjoin file to the other computer"), false);
                            }
                            Err(error) => self.toast(tr("Could not create the guest link."), error.to_string(), true),
                        }
                    }
                    ui.label(tr("External access is unverified. If your ISP uses CGNAT, join a hosted server together."));
                } else {
                    ui.label(tr("Direct access requires a public IPv4 address and an open UDP port."));
                }
            });
        }
        if let Some(path) = &info.invitation {
            if menu_item(
                ui,
                tr("Copy invitation file path"),
                Some(tr("Send this .cvjoin file to the other computer")),
                None,
                false,
            ) {
                ui.ctx().copy_text(path.display().to_string());
                self.toast(
                    tr("Invitation path copied."),
                    tr("The other computer opens the file in Club Voice and enters the server password."),
                    false,
                );
                self.close_popover();
            }
        }
        if menu_item(
            ui,
            tr("Copy server password"),
            Some(tr("Others need it to join")),
            None,
            false,
        ) {
            ui.ctx().copy_text(info.server_password.clone());
            self.toast(tr("Server password copied."), "", false);
            self.close_popover();
        }
        if menu_item(
            ui,
            tr("Stop server"),
            Some(tr("Everyone is disconnected. Rooms and chat are kept.")),
            None,
            true,
        ) {
            self.pending.push(Action::StopServer);
            self.close_popover();
        }
    }

    fn copy_guest_link(
        &mut self,
        ui: &egui::Ui,
        info: &local_server::HostInfo,
        address: std::net::SocketAddrV4,
    ) {
        if let Ok(link) = info.guest_link(address) {
            ui.ctx().copy_text(link);
            self.close_popover();
            self.toast(
                tr("Guest link copied."),
                tr("Paste it into Server address and enter a nickname."),
                false,
            );
        } else {
            self.toast(tr("Could not create the guest link."), "", true);
        }
    }

    fn volume_row(&mut self, ui: &mut egui::Ui) {
        let mut v = u32::from(self.output_volume);
        ui.horizontal(|ui| {
            ui.spacing_mut().slider_width = (ui.available_width() - 56.0).max(80.0);
            let r = ui
                .add(egui::Slider::new(&mut v, 0..=100).show_value(false))
                .on_hover_text(tr("How loud everyone is for you. Each person also has their own volume in their menu."));
            if r.changed() {
                self.set_output_volume(v as u8);
            }
            ui.label(RichText::new(format!("{v}%")).color(if v == 100 { pal().muted } else { pal().accent }));
        });
    }

    fn keys_section(&mut self, ui: &mut egui::Ui) {
        for slot in BindSlot::ALL {
            ui.horizontal(|ui| {
                ui.label(slot.label()).on_hover_text(slot.hint());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let waiting = self.capturing == Some(slot);
                    let text = if waiting {
                        tr("Press a key...").to_string()
                    } else {
                        self.bind_text(slot)
                    };
                    let b = egui::Button::new(RichText::new(text).color(if waiting {
                        pal().accent
                    } else {
                        pal().text
                    }))
                    .selected(waiting)
                    .min_size(Vec2::new(110.0, 0.0));
                    if lit(ui.add(b))
                        .on_hover_text(tr(
                            "Click, then press the new key. Esc cancels, Backspace clears.",
                        ))
                        .clicked()
                    {
                        self.capturing = if waiting { None } else { Some(slot) };
                    }
                });
            });
        }
        if ui.button(tr("Restore default shortcuts")).clicked() {
            self.capturing = None;
            for slot in BindSlot::ALL {
                self.binds.insert(slot as u8, Some(slot.default_bind()));
            }
            #[cfg(windows)]
            {
                self.background_keys = None;
            }
            self.save_settings();
        }
        ui.label(
            RichText::new(if cfg!(windows) {
                tr("Shortcuts also work when minimized. Esc cancels a binding and Backspace clears it.")
            } else {
                tr("Keys work while the Club Voice window is focused. Side mouse buttons go back and forward between chats.")
            })
                .small()
                .color(pal().dim),
        );
    }

    /// Language picker. "System" follows the computer's language and falls
    /// back to English when it is neither English nor Russian.
    fn language_row(&mut self, ui: &mut egui::Ui) {
        let system = i18n::system();
        let name = |choice: Option<Lang>| match choice {
            None => trf("System ({0})", &[&system.native_name()]),
            Some(lang) => lang.native_name().to_string(),
        };
        let mut picked = None;
        ui.horizontal(|ui| {
            ui.label(tr("Language")).on_hover_text(tr(
                "Language of menus and messages. System follows your computer.",
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::ComboBox::from_id_salt("cv-language")
                    .selected_text(name(self.language))
                    .show_ui(ui, |ui| {
                        for choice in [None, Some(Lang::En), Some(Lang::Ru)] {
                            if ui
                                .selectable_label(self.language == choice, name(choice))
                                .clicked()
                            {
                                picked = Some(choice);
                            }
                        }
                    });
            });
        });
        if let Some(choice) = picked
            && choice != self.language
        {
            self.language = choice;
            i18n::set(choice.unwrap_or(system));
            self.save_settings();
        }
    }

    /// One settings window for you and, if you run the server, for the
    /// server, laid out like Discord's: it covers most of the window, pages
    /// on the left, the page on the right, Esc or the cross closes it.
    fn settings_window(&mut self, ctx: &egui::Context) {
        let Some(current) = self.settings_page else {
            return;
        };
        if self.scale_preview.is_some() {
            return;
        }
        let server_pages = admin::can_open(self.snap().role) && (self.live || self.demo);
        let current = if current.is_server() && !server_pages {
            SettingsPage::Appearance
        } else {
            current
        };
        self.admin.open = current.is_server();
        let mut selected = current;
        let mut close = false;
        let screen = ctx.content_rect();
        let margin = (screen.width().min(screen.height()) * 0.04).clamp(8.0, 40.0);
        let size = Vec2::new(
            (screen.width() - 2.0 * margin).max(320.0),
            (screen.height() - 2.0 * margin).max(240.0),
        );
        let modal = egui::Modal::new(egui::Id::unique("cv-settings"))
            .frame(popup_frame().inner_margin(egui::Margin::ZERO))
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                let nav_w = (size.x * 0.26).clamp(170.0, 270.0);
                let nav = egui::Rect::from_min_size(rect.min, Vec2::new(nav_w, size.y));
                let body = egui::Rect::from_min_max(egui::pos2(nav.right(), rect.top()), rect.max);
                ui.painter().rect_filled(
                    nav,
                    CornerRadius {
                        nw: 10,
                        sw: 10,
                        ne: 0,
                        se: 0,
                    },
                    pal().sidebar,
                );
                ui.painter().rect_filled(
                    body,
                    CornerRadius {
                        nw: 0,
                        sw: 0,
                        ne: 10,
                        se: 10,
                    },
                    pal().center,
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(nav.shrink2(Vec2::new(10.0, 18.0))), |ui| {
                    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                    egui::ScrollArea::vertical().id_salt("cv-settings-nav").show(ui, |ui| {
                        nav_heading(ui, tr("USER SETTINGS"));
                        for page in SettingsPage::USER {
                            nav_item(ui, page.label(), selected == page, &mut selected, page);
                        }
                        if server_pages {
                            ui.add_space(10.0);
                            nav_heading(ui, &self.server_title().to_uppercase());
                            for page in SettingsPage::SERVER {
                                nav_item(ui, page.label(), selected == page, &mut selected, page);
                            }
                        }
                    });
                });
                // Close button with the Esc hint, as in Discord.
                let x = egui::Rect::from_center_size(
                    egui::pos2(body.right() - 36.0, body.top() + 34.0),
                    Vec2::splat(30.0),
                );
                let xr = ui.interact(x, egui::Id::unique("cv-settings-close"), Sense::click());
                let ring = if xr.hovered() { pal().text } else { pal().muted };
                ui.painter().circle_stroke(x.center(), 14.0, Stroke::new(1.5, ring));
                let d = 5.0;
                for (a, b) in [(Vec2::new(-d, -d), Vec2::new(d, d)), (Vec2::new(-d, d), Vec2::new(d, -d))] {
                    ui.painter()
                        .line_segment([x.center() + a, x.center() + b], Stroke::new(1.6, ring));
                }
                ui.painter().text(
                    egui::pos2(x.center().x, x.bottom() + 6.0),
                    Align2::CENTER_TOP,
                    "ESC",
                    FontId::proportional(10.0),
                    pal().muted,
                );
                if xr.on_hover_text(tr("Close")).clicked() {
                    close = true;
                }
                // Page column: up to 740 wide, centred in the space left.
                let inner = body.shrink2(Vec2::new(28.0, 22.0));
                let col_w = (inner.width() - 64.0).clamp(200.0, 920.0);
                let left = inner.left() + ((inner.width() - 64.0 - col_w) / 2.0).max(0.0);
                let column = egui::Rect::from_min_size(
                    egui::pos2(left, inner.top()),
                    Vec2::new(col_w, inner.height()),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
                    roomy(ui);
                    ui.label(RichText::new(selected.label()).strong().size(24.0).color(pal().text));
                    ui.add_space(10.0);
                    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                    egui::ScrollArea::vertical()
                        .id_salt(selected)
                        .auto_shrink([false, false])
                        .max_height(ui.available_height())
                        .show(ui, |ui| {
                            ui.set_max_width(col_w - 14.0);
                            match selected {
                                SettingsPage::Appearance => self.appearance_settings(ui),
                                SettingsPage::Sound => self.devices_menu(ui),
                                SettingsPage::Keys => self.keys_section(ui),
                                SettingsPage::Connection => self.connection_settings(ui),
                                SettingsPage::Rooms => self.admin_rooms(ui),
                                SettingsPage::Roles => self.admin_roles(ui),
                                SettingsPage::People => self.admin_people(ui),
                                SettingsPage::Bans => self.admin_bans(ui),
                            }
                        });
                });
            });

        let busy = self.capturing.is_some() || self.admin.form.is_some();
        if close || (modal.should_close() && !busy) {
            self.settings_page = None;
            self.capturing = None;
            if current.is_server() {
                self.admin = admin::AdminPanel::default();
            }
        } else if selected != current {
            self.settings_page = Some(selected);
            self.capturing = None;
            if selected == SettingsPage::Bans {
                self.admin.open = true;
                self.request_bans(None);
            }
            if !selected.is_server() {
                self.admin.form = None;
            }
        }
        if current == SettingsPage::Sound && self.settings_page != Some(SettingsPage::Sound) {
            self.stop_audio_tests();
        }
    }

    fn appearance_settings(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.language_row(ui);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(tr("Interface size"))
                .on_hover_text(tr("Makes buttons, panels and their text bigger or smaller. You see a preview before it changes."));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(tr("Change...")).on_hover_text(tr("Pick a size and preview it")).clicked() {
                    self.scale_preview = Some(self.scale);
                }
                ui.label(RichText::new(percent(self.scale)).color(pal().muted));
            });
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(tr("Message text")).on_hover_text(tr(
                "Size of chat messages only. Names and buttons follow the interface size.",
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button(tr("Reset"))
                    .on_hover_text(tr("Back to 14"))
                    .clicked()
                {
                    self.message_size = settings::DEFAULT_MESSAGE_SIZE;
                    self.save_settings();
                }
                let r = ui.add(
                    egui::Slider::new(&mut self.message_size, settings::MESSAGE_SIZES)
                        .step_by(1.0)
                        .fixed_decimals(0),
                );
                if r.drag_stopped() || (r.changed() && !r.dragged()) {
                    self.save_settings();
                }
            });
        });
        egui::Frame::new()
            .fill(pal().raised)
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(tr("Rotate to B after this round."))
                        .size(self.message_size)
                        .color(pal().text),
                );
            });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(tr("Theme"))
                .on_hover_text(tr("Dark or light colours for the whole window."));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut light = self.light_theme;
                ui.selectable_value(&mut light, true, tr("Light"));
                ui.selectable_value(&mut light, false, tr("Dark"));
                if light != self.light_theme {
                    self.set_theme(&ctx, light);
                }
            });
        });
        ui.horizontal(|ui| {
            ui.label(tr("Chat background")).on_hover_text(tr(
                "A faint pattern behind the chat. Messages stay on plain bubbles.",
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.checkbox(&mut self.chat_pattern, tr("Pattern")).changed() {
                    self.save_settings();
                }
            });
        });
        if ui
            .checkbox(&mut self.show_members, tr("Show the member list"))
            .changed()
        {
            self.save_settings();
        }
    }

    fn connection_settings(&mut self, ui: &mut egui::Ui) {
        if ui
            .checkbox(
                &mut self.remember_last_connection,
                tr("Remember the last connection"),
            )
            .changed()
        {
            if !self.remember_last_connection {
                self.pending_login = None;
                last_login::LastLogin::forget();
            }
            self.save_settings();
        }
        ui.label(tr("Restore the server address, name and invitation when Club Voice opens. Passwords are never saved."));
    }

    /// Scale picker with a live preview. Nothing changes until Save.
    fn scale_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut pending) = self.scale_preview else {
            return;
        };
        let mut save = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::unique("cv-scale")).frame(popup_frame()).show(ctx, |ui| {
            roomy(ui);
            ui.set_width(560.0);
            ui.label(RichText::new(tr("Interface size")).strong().size(MODAL_TITLE));
            ui.label(RichText::new(tr("Pick a size. The preview shows it; the window changes when you press Save.")).color(pal().muted));
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                for step in settings::SCALES {
                    let b = egui::Button::new(percent(step)).selected((pending - step).abs() < 0.001);
                    if lit(ui.add(b)).clicked() {
                        pending = step;
                    }
                }
            });
            ui.add_space(6.0);
            let k = pending / self.scale;
            let size = Vec2::new(436.0, 196.0);
            egui::Frame::new().fill(pal().center).stroke(Stroke::new(1.0, pal().line)).corner_radius(CornerRadius::same(8)).show(ui, |ui| {
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                scale_preview(ui, rect, k, self.message_size);
            });
            ui.label(RichText::new(trf("Preview at {0}. Now: {1}.", &[&percent(pending), &percent(self.scale)])).small().color(pal().dim));
            if pending > 1.25 {
                ui.label(RichText::new(tr("Large sizes need a bigger window; it grows if needed.")).small().color(pal().dim));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let changed = (pending - self.scale).abs() > 0.001;
                let b = egui::Button::new(RichText::new(tr("Save")).color(pal().on_accent).strong()).fill(pal().accent).min_size(Vec2::new(90.0, 30.0));
                if lit(ui.add_enabled(changed, b)).on_disabled_hover_text(tr("This is the size in use")).clicked() {
                    save = true;
                }
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
                if ui.button(tr("100%")).on_hover_text(tr("Default size")).clicked() {
                    pending = 1.0;
                }
            });
        });
        if save {
            self.scale = pending;
            self.scale_preview = None;
            self.apply_scale(ctx);
            self.save_settings();
        } else if cancel || modal.should_close() {
            self.scale_preview = None;
        } else {
            self.scale_preview = Some(pending);
        }
    }

    fn stop_audio_tests(&mut self) {
        self.mic_test = None;
        self.audio_check = None;
        self.mic_live_level = None;
        if let Some(session) = &self.online {
            session.voice().set_metering(false);
            session.voice().take_microphone_rms();
        }
    }

    fn devices_menu(&mut self, ui: &mut egui::Ui) {
        if self.demo {
            ui.label(tr("Audio devices are available outside the demo."));
        } else {
            self.real_devices(ui);
            self.mic_test_row(ui);
            self.audio_check_row(ui);
        }
        if ui
            .checkbox(&mut self.connection_sounds, tr("Interface sounds"))
            .changed()
        {
            if !self.connection_sounds {
                self.connection_sound = None;
            }
            self.save_settings();
        }
        section(ui, "How you talk");
        let before = self.talk_mode;
        ui.radio_value(
            &mut self.talk_mode,
            TalkMode::PushToTalk,
            tr("Push to talk"),
        )
        .on_hover_text(tr(
            "Others hear you only while you hold the talk key. Best in loud rooms.",
        ));
        ui.label(
            RichText::new(tr(
                "Hold the talk key. Others hear you only while it is held.",
            ))
            .small()
            .color(pal().dim),
        );
        ui.radio_value(
            &mut self.talk_mode,
            TalkMode::VoiceActivity,
            tr("Voice activity"),
        )
        .on_hover_text(tr(
            "Your mic sends when you speak. Mute it with the mic button or its key.",
        ));
        ui.label(
            RichText::new(tr("Your mic opens when you speak."))
                .small()
                .color(pal().dim),
        );
        if self.talk_mode != before {
            self.save_settings();
        }
        section(ui, "Input profile");
        let previous = (self.input_profile, self.denoise, self.auto_gain);
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut self.input_profile, 0, tr("Voice isolation"));
            ui.radio_value(&mut self.input_profile, 1, tr("Studio"));
            ui.radio_value(&mut self.input_profile, 2, tr("Custom"));
        });
        match self.input_profile {
            0 => {
                ui.small(tr("Reduces background noise and levels speech."));
            }
            1 => {
                ui.small(tr(
                    "Uses your manual microphone level without noise suppression.",
                ));
            }
            _ => {
                ui.checkbox(&mut self.denoise, tr("Noise suppression (RNNoise)"));
                ui.checkbox(&mut self.auto_gain, tr("Automatic gain control"));
            }
        }
        if previous != (self.input_profile, self.denoise, self.auto_gain) {
            self.save_settings();
        }
        section(ui, "Microphone");
        self.mic_volume_row(ui);
        self.sensitivity_row(ui);
        section(ui, "Volume");
        self.volume_row(ui);
        if ui.button(tr("Reset audio levels")).clicked() {
            let defaults = settings::Settings::default();
            self.mic_volume = defaults.mic_volume;
            self.set_vad_db(defaults.voice_activity_db);
            self.set_output_volume(defaults.output_volume);
        }
    }

    fn play_sound(&mut self, cue: audio_check::Cue, when_deafened: bool) {
        if self.connection_sounds
            && (self.local.sound_on || when_deafened)
            && self.output_volume > 0
        {
            self.connection_sound = audio_check::ConnectionSound::play(
                self.selected_devices()[1].clone(),
                self.output_volume,
                cue,
            );
        }
    }

    fn selected_devices(&self) -> [Option<String>; 2] {
        let Ok(inv) = self
            .devices
            .as_ref()
            .map_or(Err(()), |result| result.as_ref().map_err(|_| ()))
        else {
            return [self.mic_choice.clone(), self.out_choice.clone()];
        };
        [
            selected_endpoint(&self.mic_choice, &inv.inputs, &inv.default_input),
            selected_endpoint(&self.out_choice, &inv.outputs, &inv.default_output),
        ]
    }

    fn apply_audio_devices(&mut self, retry_output: bool) {
        let selected = self.selected_devices();
        let Some(session) = self.online.as_ref().filter(|_| self.live) else {
            return;
        };
        if (selected == self.applied_devices && !retry_output) || self.mic_pending {
            return;
        }
        if session.voice().select_devices(
            selected[0].clone(),
            selected[1].clone(),
            self.local.mic_on,
        ) {
            if selected[0] != self.applied_devices[0] && self.local.mic_on {
                self.mic_target = true;
                self.mic_pending = true;
                session.voice().set_muted(true);
            }
            self.applied_devices = selected;
            self.output_retry = None;
        }
    }

    fn refresh_audio_devices(&mut self, ctx: &egui::Context) {
        if let Some(scan) = &self.device_scan {
            use std::sync::mpsc::TryRecvError;
            match scan.try_recv() {
                Ok(result) => {
                    let recovered = result.is_ok()
                        && (self.devices.as_ref().is_none_or(Result::is_err)
                            || self.devices.as_ref() != Some(&result));
                    // A transient error should not discard a working inventory.
                    if result.is_ok() || self.devices.as_ref().is_none_or(Result::is_err) {
                        self.devices = Some(result);
                    }
                    self.device_scan = None;
                    let retry = self
                        .output_retry
                        .is_some_and(|at| std::time::Instant::now() >= at);
                    self.apply_audio_devices((recovered || retry) && self.playback.is_none());
                }
                Err(TryRecvError::Disconnected) => self.device_scan = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let picker_visible = self.settings_page == Some(SettingsPage::Sound);
        if (self.live || picker_visible) && self.device_scan.is_none() {
            let now = std::time::Instant::now();
            let wait = self.next_device_scan.saturating_duration_since(now);
            if wait.is_zero() {
                self.device_scan = Some(net::scan_devices(ctx.clone()));
                self.next_device_scan = now + std::time::Duration::from_secs(2);
            } else {
                ctx.request_repaint_after(wait);
            }
        }
    }

    fn real_devices(&mut self, ui: &mut egui::Ui) {
        if ui.button(tr("Refresh audio devices")).clicked() {
            self.next_device_scan = std::time::Instant::now();
            self.apply_audio_devices(self.playback.is_none());
            ui.ctx().request_repaint();
        }
        let Some(Ok(inv)) = self.devices.as_ref() else {
            match &self.devices {
                Some(Err(e)) => {
                    ui.label(
                        RichText::new(trf("Could not list devices: {0}", &[e])).color(pal().off),
                    );
                }
                _ => {
                    ui.label(tr("Finding audio devices..."));
                }
            }
            return;
        };
        let mut changed = false;
        for (label, id, list, choice) in [
            (
                "Microphone",
                "cv-real-mic",
                &inv.inputs,
                &mut self.mic_choice,
            ),
            ("Output", "cv-real-out", &inv.outputs, &mut self.out_choice),
        ] {
            ui.label(RichText::new(tr(label)).color(pal().muted));
            egui::ComboBox::from_id_salt(id)
                .width(ui.available_width())
                .selected_text(choice.as_deref().map_or_else(
                    || tr("System default").into(),
                    |d| device_label(d).to_string(),
                ))
                .show_ui(ui, |ui| {
                    changed |= ui
                        .selectable_value(choice, None, tr("System default"))
                        .changed();
                    for d in list {
                        changed |= ui
                            .selectable_value(choice, Some(d.clone()), device_label(d))
                            .on_hover_text(d)
                            .changed();
                    }
                });
            if choice.as_ref().is_some_and(|d| !list.contains(d)) {
                ui.label(tr("Device unplugged. Using system default."));
            }
        }
        if changed {
            self.mic_test = None;
            self.audio_check = None;
            self.apply_audio_devices(false);
            self.save_settings();
        }
        if let Some(out) = &self.playback {
            ui.label(
                RichText::new(trf("Playing through {0}", &[&device_label(out)]))
                    .small()
                    .color(pal().dim),
            );
        }
    }

    /// "Test microphone": a live level bar with the voice activity
    /// threshold marked, so you can see whether your speech opens the mic.
    fn mic_test_row(&mut self, ui: &mut egui::Ui) {
        let testing = self.mic_test.as_ref().is_some_and(|test| !test.finished());
        let checking = self
            .audio_check
            .as_ref()
            .is_some_and(|check| !check.finished());
        let label = if testing {
            tr("Stop test")
        } else {
            tr("Test microphone")
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Microphone level")).strong());
            if ui
                .add_enabled(!checking, egui::Button::new(label))
                .clicked()
            {
                self.mic_test = if testing {
                    None
                } else {
                    if let Some(session) = self.online.as_ref() {
                        session.voice().set_muted(true);
                    }
                    Some(net::MicTest::start(
                        self.selected_devices()[0].clone(),
                        ui.ctx().clone(),
                    ))
                };
            }
        });
        let (rms, measuring) = self.microphone_level(ui.ctx());
        let level = input_db(rms);
        let open = rms > 0 && level >= self.vad_db as f32;
        let (bar, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 16.0),
            Sense::click_and_drag(),
        );
        let response = response.on_hover_text(tr("Click or drag to move the mark."));
        if let Some(pos) = response.interact_pointer_pos()
            && (response.dragged() || response.clicked())
        {
            self.set_vad_db(bar_to_db((pos.x - bar.left()) / bar.width()));
        }
        if response.drag_stopped() || response.clicked() {
            self.save_settings();
        }
        let meter = bar.shrink2(Vec2::new(0.0, 3.0));
        let painter = ui.painter();
        painter.rect_filled(meter, CornerRadius::same(3), pal().line);
        let mut fill = meter;
        fill.set_width(meter.width() * db_to_bar(level));
        painter.rect_filled(
            fill,
            CornerRadius::same(3),
            if open { pal().speaking } else { pal().muted },
        );
        let x = meter.left() + meter.width() * db_to_bar(self.vad_db as f32);
        painter.vline(x, bar.y_range(), Stroke::new(2.0, pal().accent));
        let error = self.mic_test.as_ref().and_then(net::MicTest::error);
        ui.horizontal_wrapped(|ui| {
            if let Some(error) = error {
                ui.label(
                    RichText::new(trf("Microphone test failed: {0}", &[&error]))
                        .small()
                        .color(pal().off),
                );
            } else if measuring {
                let input_level = if rms > 0 {
                    format!("{level:.0} dBFS")
                } else {
                    "−∞ dBFS".into()
                };
                ui.label(RichText::new(input_level).small().color(if open {
                    pal().speaking
                } else {
                    pal().muted
                }));
            } else {
                ui.label(
                    RichText::new(tr("Enable your mic or start a test to see the level."))
                        .small()
                        .color(pal().dim),
                );
            }
            ui.label(
                RichText::new(trf("Threshold {0} dBFS", &[&self.vad_db]))
                    .small()
                    .color(pal().muted),
            );
        });
    }

    fn microphone_level(&mut self, ctx: &egui::Context) -> (u64, bool) {
        let echo = self
            .audio_check
            .as_ref()
            .filter(|check| check.phase() == audio_check::Phase::Recording);
        let test = self.mic_test.as_ref().filter(|test| !test.finished());
        let live = self.local.mic_on && self.live && echo.is_none() && test.is_none();
        if let Some(session) = self.online.as_ref() {
            session.voice().set_metering(live);
            if live {
                let now = std::time::Instant::now();
                let interval = Duration::from_millis(80);
                if self
                    .mic_live_level
                    .is_none_or(|(last, _)| now.duration_since(last) >= interval)
                {
                    self.mic_live_level = Some((now, session.voice().take_microphone_rms()));
                }
                ctx.request_repaint_after(interval);
                return (self.mic_live_level.map_or(0, |(_, rms)| rms), true);
            }
            session.voice().take_microphone_rms();
        }
        self.mic_live_level = None;
        let rms = echo
            .map(audio_check::AudioCheck::rms)
            .or_else(|| test.map(net::MicTest::rms));
        (
            rms.map_or(0, |level| apply_mic_volume(level, self.mic_volume)),
            rms.is_some(),
        )
    }

    fn set_vad_db(&mut self, db: i32) {
        self.vad_db = db.clamp(MIN_VAD_DB, MAX_VAD_DB);
    }

    /// Mic volume: how loud your voice is for others, 0 to 200%.
    fn mic_volume_row(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(tr("Mic volume")).color(pal().muted));
        let mut v = u32::from(self.mic_volume);
        ui.horizontal(|ui| {
            ui.spacing_mut().slider_width = (ui.available_width() - 56.0).max(80.0);
            let r = ui
                .add(
                    egui::Slider::new(&mut v, 0..=u32::from(settings::MAX_MIC_VOLUME))
                        .show_value(false),
                )
                .on_hover_text(tr(
                    "How loud your voice is for others. Above 100% boosts a quiet mic.",
                ));
            if r.changed() {
                self.mic_volume = v as u8;
            }
            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                self.save_settings();
            }
            ui.label(RichText::new(format!("{v}%")).color(if v == 100 {
                pal().muted
            } else {
                pal().accent
            }));
        });
    }

    /// Mic sensitivity: where voice activity opens the mic. Further right
    /// is more sensitive (a lower dBFS threshold).
    fn sensitivity_row(&mut self, ui: &mut egui::Ui) {
        let enabled = self.talk_mode == TalkMode::VoiceActivity;
        ui.add_space(2.0);
        ui.add_enabled_ui(enabled, |ui| {
            ui.label(RichText::new(tr("Mic sensitivity")).color(pal().muted));
            let mut sens = sensitivity_percent(self.vad_db);
            let resp = ui
                .add(
                    egui::Slider::new(&mut sens, 0..=100)
                        .suffix("%")
                        .show_value(true),
                )
                .on_hover_text(tr(
                    "Higher: quieter sounds open the mic. Lower: only loud speech does. Use Test microphone to check.",
                ))
                .on_disabled_hover_text(tr("Used with voice activity."));
            if resp.changed() {
                self.set_vad_db(vad_db_from_percent(sens));
            }
            if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                self.save_settings();
            }
            ui.label(
                RichText::new(trf("Mic opens above {0} dB.", &[&self.vad_db]))
                    .small()
                    .color(pal().dim),
            );
        });
    }

    /// "Test headphones" plays a tone left, right, then both. "Hear
    /// yourself" records a few seconds and plays them back.
    fn audio_check_row(&mut self, ui: &mut egui::Ui) {
        use audio_check::{Kind, Phase};
        let running = self
            .audio_check
            .as_ref()
            .filter(|c| !c.finished())
            .map(audio_check::AudioCheck::kind);
        ui.horizontal(|ui| {
            for (kind, label, hint) in [
                (
                    Kind::Headphones,
                    tr("Test headphones"),
                    tr("Plays a short tone in the left ear, then the right, then both."),
                ),
                (
                    Kind::Echo,
                    tr("Hear yourself"),
                    tr("Records 3 seconds from the microphone and plays them back."),
                ),
            ] {
                let this = running == Some(kind);
                let text = if this { tr("Stop") } else { label };
                if ui
                    .add_enabled(running.is_none() || this, egui::Button::new(text))
                    .on_hover_text(hint)
                    .clicked()
                {
                    self.audio_check = if this {
                        None
                    } else {
                        if let Some(session) = self.online.as_ref() {
                            session.voice().set_muted(true);
                        }
                        let previous_capture = if kind == Kind::Echo {
                            self.mic_test
                                .take()
                                .and_then(net::MicTest::stop_and_take_worker)
                        } else {
                            None
                        };
                        Some(audio_check::AudioCheck::start(
                            kind,
                            self.selected_devices()[0].clone(),
                            self.selected_devices()[1].clone(),
                            self.output_volume,
                            self.mic_volume,
                            self.processing(),
                            previous_capture,
                            ui.ctx().clone(),
                        ))
                    };
                }
            }
        });
        let Some(check) = &self.audio_check else {
            return;
        };
        let note = if let Some(e) = check.error() {
            RichText::new(trf("Sound check failed: {0}", &[&e])).color(pal().off)
        } else {
            let text = match check.phase() {
                Phase::Starting => tr("Starting…"),
                Phase::Left => tr("Left ear…"),
                Phase::Right => tr("Right ear…"),
                Phase::Both => tr("Both ears…"),
                Phase::Recording => tr("Recording, say something…"),
                Phase::PlayingBack => tr("Playing back…"),
                Phase::Done if check.kind() == Kind::Headphones => {
                    tr("Done. Did you hear left, right, then both?")
                }
                Phase::Done => tr("Done. That is how others hear you."),
            };
            RichText::new(text).color(pal().dim)
        };
        ui.label(note.small());
        if self.output_volume == 0 {
            ui.label(
                RichText::new(tr("Your volume is at 0%, so the check is silent."))
                    .small()
                    .color(pal().off),
            );
        }
    }

    // ---- dialogs and toasts -------------------------------------------

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(mut f) = self.temp_form.take() {
            let mut submit = false;
            let mut cancel = false;
            let modal = egui::Modal::new(egui::Id::unique("cv-temp-room")).frame(popup_frame()).show(ctx, |ui| {
                roomy(ui);
                ui.set_width(460.0);
                ui.label(RichText::new(tr("Create a temporary room")).strong().size(MODAL_TITLE));
                ui.label(RichText::new(tr("You move into it right away. It closes 5 minutes after the last person leaves.")).color(pal().muted));
                ui.add_space(8.0);
                ui.label(RichText::new(tr("Name")).color(pal().muted));
                let r = ui.add(egui::TextEdit::singleline(&mut f.name).desired_width(f32::INFINITY).char_limit(48));
                if r.changed() {
                    f.error = None;
                }
                ui.label(RichText::new(tr("Password (optional)")).color(pal().muted));
                ui.horizontal(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut f.password).password(!f.show).hint_text(tr("Empty: anyone can join")).desired_width(270.0));
                    if r.changed() {
                        f.error = None;
                    }
                    if ui.button(if f.show { tr("Hide") } else { tr("Show") }).clicked() {
                        f.show = !f.show;
                    }
                });
                ui.label(RichText::new(tr("A password has 16 to 128 characters.")).small().color(pal().dim));
                if let Some(err) = &f.error {
                    ui.label(RichText::new(err).color(pal().off));
                }
                ui.add_space(8.0);
                let blocker = if !model::room_name_ok(&f.name) {
                    Some(tr("Enter a name (up to 48 bytes)"))
                } else if !model::room_password_ok(&f.password) {
                    Some(tr("The password needs 16 to 128 characters, or leave it empty"))
                } else {
                    None
                };
                ui.horizontal(|ui| {
                    let create = egui::Button::new(RichText::new(tr("Create")).color(pal().on_accent).strong()).fill(pal().accent).min_size(Vec2::new(90.0, 30.0));
                    let resp = lit(ui.add_enabled(blocker.is_none(), create));
                    let resp = match blocker {
                        Some(b) => resp.on_disabled_hover_text(b),
                        None => resp,
                    };
                    if resp.clicked() {
                        submit = true;
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
            if !(modal.should_close() || cancel) {
                if submit {
                    self.pending.push(Action::CreateTemporary {
                        name: f.name.clone(),
                        password: f.password.clone(),
                    });
                }
                self.temp_form = Some(f);
            }
        }
        if let Some(mut p) = self.password.take() {
            let room_name = model::room_name(self.snap(), p.room).to_owned();
            let mut submit = false;
            let mut cancel = false;
            let modal = egui::Modal::new(egui::Id::unique("cv-password"))
                .frame(popup_frame())
                .show(ctx, |ui| {
                    roomy(ui);
                    ui.set_width(440.0);
                    ui.label(
                        RichText::new(trf("Join {0}", &[&room_name]))
                            .strong()
                            .size(MODAL_TITLE),
                    );
                    ui.label(
                        RichText::new(tr("This room asks for a password.")).color(pal().muted),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let edit = egui::TextEdit::singleline(&mut p.text)
                            .password(!p.show)
                            .hint_text(tr("Room password"))
                            .desired_width(330.0);
                        let r = ui.add(edit);
                        if r.changed() {
                            p.error = None;
                        }
                        if !r.has_focus() && !r.lost_focus() && p.text.is_empty() {
                            r.request_focus();
                        }
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            submit = true;
                        }
                        if ui
                            .button(if p.show { tr("Hide") } else { tr("Show") })
                            .clicked()
                        {
                            p.show = !p.show;
                        }
                    });
                    if let Some(err) = &p.error {
                        ui.label(RichText::new(err).color(pal().off));
                    }
                    if !self.live {
                        ui.label(
                            RichText::new(trf(
                                tr("Test build password: {0}"),
                                &[&model::DEMO_ROOM_PASSWORD],
                            ))
                            .small()
                            .color(pal().dim),
                        );
                    }
                    if p.listener {
                        ui.label(
                            RichText::new(tr("You join as listener. Your mic stays off."))
                                .small()
                                .color(pal().muted),
                        );
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if primary(ui, "Join").clicked() {
                            submit = true;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            cancel = true;
                        }
                    });
                });
            if modal.should_close() || cancel {
                return;
            }
            if submit && !p.text.is_empty() {
                self.pending.push(Action::Join {
                    room: p.room,
                    password: p.text.clone(),
                    listener: p.listener,
                });
            }
            self.password = Some(p);
        }

        if let Some(c) = self.confirm.clone() {
            let (title, body, button) = match &c {
                Confirm::Kick { name, .. } => (
                    trf("Disconnect {0}?", &[name]),
                    tr("They leave the server now and can reconnect right away.").to_string(),
                    tr("Disconnect"),
                ),
                Confirm::DeleteRoom { name, .. } => (
                    trf("Delete {0}?", &[name]),
                    tr("The room and its chat are removed for everyone. This cannot be undone.")
                        .to_string(),
                    tr("Delete room"),
                ),
                Confirm::DeleteMessage { preview, own, .. } => (
                    tr("Delete message?").to_string(),
                    if *own {
                        trf("“{0}” is removed for everyone in the room, also from the saved history.", &[preview])
                    } else {
                        trf("“{0}” is removed for everyone in the room. The moderation log records that you deleted it, without the text.", &[preview])
                    },
                    tr("Delete"),
                ),
                Confirm::Disconnect => (
                    trf("Disconnect from {0}?", &[&self.server_title()]),
                    tr("You leave voice and chat and return to the start screen.").to_string(),
                    tr("Disconnect"),
                ),
            };
            let mut yes = false;
            let mut no = false;
            let modal = egui::Modal::new(egui::Id::unique("cv-confirm"))
                .frame(popup_frame())
                .show(ctx, |ui| {
                    roomy(ui);
                    ui.set_width(440.0);
                    ui.label(RichText::new(title).strong().size(MODAL_TITLE));
                    ui.add_space(4.0);
                    ui.label(RichText::new(body).color(pal().muted));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button(tr("Cancel")).clicked() {
                            no = true;
                        }
                        let b =
                            egui::Button::new(RichText::new(button).color(Color32::WHITE).strong())
                                .fill(pal().danger);
                        if lit(ui.add(b)).clicked() {
                            yes = true;
                        }
                    });
                });
            if yes {
                self.pending.push(match c {
                    Confirm::Kick { member, .. } => Action::Kick(member),
                    Confirm::DeleteRoom { room, .. } => Action::DeleteRoom(room),
                    Confirm::DeleteMessage { room, index, id, .. } => {
                        Action::DeleteMessage { room, index, id }
                    }
                    Confirm::Disconnect => Action::Disconnect,
                });
            }
            if yes || no || modal.should_close() {
                self.confirm = None;
            }
        }
    }

    fn toasts(&mut self, ctx: &egui::Context) {
        let now = self.stats.elapsed();
        self.toasts.retain(|t| t.until > now);
        let Some(next) = self.toasts.iter().map(|t| t.until).min() else {
            return;
        };
        // Wake once when the next toast expires; no repaint while none is shown.
        ctx.request_repaint_after(next - now);
        let mut dismiss = None;
        egui::Area::new(egui::Id::unique("cv-toasts"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -80.0))
            .show(ctx, |ui| {
                for (i, t) in self.toasts.iter().enumerate() {
                    let stroke = if t.error { pal().off } else { pal().line };
                    popup_frame()
                        .stroke(Stroke::new(1.0, stroke))
                        .show(ui, |ui| {
                            roomy(ui);
                            ui.set_width(380.0);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&t.title).strong().color(if t.error {
                                    pal().off
                                } else {
                                    pal().text
                                }));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Min),
                                    |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(tr("Close"))
                                                        .small()
                                                        .color(pal().muted),
                                                )
                                                .frame_when_inactive(false),
                                            )
                                            .clicked()
                                        {
                                            dismiss = Some(i);
                                        }
                                    },
                                );
                            });
                            if !t.hint.is_empty() {
                                ui.label(RichText::new(&t.hint).color(pal().muted));
                            }
                        });
                    ui.add_space(6.0);
                }
            });
        if let Some(i) = dismiss {
            self.toasts.remove(i);
        }
    }
}

// ---- small widgets ------------------------------------------------------

fn people(n: usize) -> String {
    match n {
        0 => tr("Nobody here").to_string(),
        n => i18n::count(n, "person", "people"),
    }
}

fn wire_access(a: model::Access) -> net::RoomAccess {
    net::RoomAccess {
        manager_entry: a.manager_entry,
        manager_voice: a.manager_voice,
    }
}

/// Name colour per role, as Discord colours names by their top role.
fn role_color(role: Role) -> Option<Color32> {
    let light = LIGHT_THEME.load(std::sync::atomic::Ordering::Relaxed);
    let (dark_c, light_c) = match role {
        Role::Owner => ((0xF0, 0xB2, 0x32), (0xB0, 0x74, 0x00)),
        Role::RoomManagerModerator => ((0xF2, 0x6D, 0x6D), (0xC0, 0x33, 0x33)),
        Role::Moderator => ((0x4F, 0xC7, 0x8A), (0x1E, 0x8A, 0x52)),
        Role::RoomManager => ((0x6E, 0xA8, 0xFE), (0x2F, 0x63, 0xC4)),
        Role::Member => return None,
    };
    let (r, g, b) = if light { light_c } else { dark_c };
    Some(Color32::from_rgb(r, g, b))
}

/// One line on what a role may do.
fn role_summary(role: Role) -> &'static str {
    tr(match role {
        Role::Owner => "Everything, including deleting rooms and making admins.",
        Role::RoomManagerModerator => {
            "Creates rooms, moderates people, deletes any message, gives the Moderator and User roles."
        }
        Role::Moderator => "Moves, mutes, disconnects and bans users; deletes any message.",
        Role::RoomManager => "Creates rooms. An older role; pick a new one to replace it.",
        Role::Member => "Talks and writes where rooms allow; deletes own messages.",
    })
}

/// A selectable role row: colour dot, name, one-line summary.
fn role_choice(ui: &mut egui::Ui, role: Role, current: bool, blocked: Option<&str>) -> bool {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 38.0), Sense::click());
    let enabled = blocked.is_none();
    if current {
        ui.painter().rect_filled(rect, CornerRadius::same(6), pal().hover);
    } else if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(6), pal().raised);
    }
    let color = role_color(role).unwrap_or(pal().muted);
    let c = egui::pos2(rect.left() + 12.0, rect.top() + 12.0);
    ui.painter().circle_filled(c, 5.0, color);
    if current {
        ui.painter().circle_stroke(c, 7.5, Stroke::new(1.5, color));
    }
    let text_color = if enabled || current { pal().text } else { pal().dim };
    ui.painter().text(
        rect.left_top() + Vec2::new(26.0, 4.0),
        Align2::LEFT_TOP,
        role_name(role),
        FontId::proportional(14.0),
        text_color,
    );
    let mut job = egui::text::LayoutJob::simple(
        role_summary(role).to_owned(),
        FontId::proportional(10.5),
        pal().muted,
        w - 30.0,
    );
    job.wrap.max_rows = 1;
    let galley = ui.painter().layout_job(job);
    ui.painter()
        .galley(rect.left_top() + Vec2::new(26.0, 21.0), galley, pal().muted);
    let resp = match blocked {
        Some(why) if !current => resp.on_hover_text(why),
        _ => resp.on_hover_text(role_summary(role)),
    };
    enabled && resp.clicked()
}

fn model_role(role: net::AssignableRole) -> Role {
    match role {
        net::AssignableRole::User => Role::Member,
        net::AssignableRole::Moderator => Role::Moderator,
        net::AssignableRole::Admin => Role::RoomManagerModerator,
    }
}

fn wire_role(role: Role) -> Option<net::AssignableRole> {
    match role {
        Role::Member => Some(net::AssignableRole::User),
        Role::Moderator => Some(net::AssignableRole::Moderator),
        Role::RoomManagerModerator => Some(net::AssignableRole::Admin),
        Role::RoomManager | Role::Owner => None,
    }
}

fn role_name(role: Role) -> &'static str {
    tr(match role {
        Role::Member => "User",
        Role::RoomManager => "Legacy room manager",
        Role::Moderator => "Moderator",
        Role::RoomManagerModerator => "Admin",
        Role::Owner => "Owner",
    })
}

/// `model::error_text` in the interface language.
fn error_text(code: &str) -> (String, String) {
    let (t, h) = model::error_text(code);
    // Unknown codes come back with the code inside the sentence.
    let title = if t == format!("The server refused the request ({code}).") {
        trf("The server refused the request ({0}).", &[&code])
    } else {
        tr(&t).to_string()
    };
    (title, tr(&h).to_string())
}

fn nav_heading(ui: &mut egui::Ui, text: &str) {
    ui.add(
        egui::Label::new(RichText::new(text).small().strong().color(pal().dim))
            .truncate(),
    );
    ui.add_space(2.0);
}

fn nav_item(
    ui: &mut egui::Ui,
    label: &str,
    on: bool,
    selected: &mut SettingsPage,
    page: SettingsPage,
) {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 40.0), Sense::click());
    if on {
        ui.painter().rect_filled(rect, CornerRadius::same(6), pal().hover);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(6), pal().raised);
    }
    ui.painter().text(
        rect.left_center() + Vec2::new(12.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(16.5),
        if on { pal().text } else { pal().muted },
    );
    if resp.clicked() {
        *selected = page;
    }
}

/// Title size for dialog boxes.
const MODAL_TITLE: f32 = 19.0;

/// Bigger text, buttons and gaps for menus, dialogs and the settings window,
/// so they are easier to read and hit. The main window keeps its compact look.
/// Sizes are set, not multiplied, so calling it twice changes nothing.
fn roomy(ui: &mut egui::Ui) {
    let s = ui.style_mut();
    for (style, font) in &mut s.text_styles {
        font.size = match style {
            egui::TextStyle::Small => 12.5,
            egui::TextStyle::Heading => 22.0,
            egui::TextStyle::Monospace => 14.0,
            _ => 15.5,
        };
    }
    let sp = &mut s.spacing;
    sp.item_spacing = Vec2::new(10.0, 8.0);
    sp.button_padding = Vec2::new(14.0, 7.0);
    sp.interact_size.y = 30.0;
    sp.icon_width = 18.0;
    sp.icon_width_inner = 10.0;
    sp.icon_spacing = 7.0;
    sp.combo_width = sp.combo_width.max(150.0);
    sp.slider_width = sp.slider_width.max(160.0);
    sp.text_edit_width = sp.text_edit_width.max(320.0);
}

fn popup_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(pal().raised)
        .stroke(Stroke::new(1.0, pal().line))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(12))
        .shadow(egui::epaint::Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(110),
        })
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .hline(r.x_range(), r.center().y, Stroke::new(1.0, pal().line));
    ui.add_space(4.0);
    ui.label(
        RichText::new(tr(title).to_uppercase())
            .small()
            .strong()
            .color(pal().dim),
    );
}

/// A full-width menu row: label, optional caption, and when `blocked` is set
/// the row is greyed and shows why instead of the caption.
fn menu_item(
    ui: &mut egui::Ui,
    label: &str,
    caption: Option<&str>,
    blocked: Option<&str>,
    danger: bool,
) -> bool {
    let enabled = blocked.is_none();
    let w = ui.available_width();
    let color = if !enabled {
        pal().dim
    } else if danger {
        pal().off
    } else {
        pal().text
    };
    let label_g = ui.painter().layout(
        label.to_owned(),
        FontId::proportional(16.0),
        color,
        w - 24.0,
    );
    let sub = blocked.or(caption);
    let sub_color = if enabled { pal().muted } else { pal().dim };
    let sub_g = sub.map(|s| {
        ui.painter().layout(
            s.to_owned(),
            FontId::proportional(13.5),
            sub_color,
            w - 24.0,
        )
    });
    let h = 16.0 + label_g.size().y + sub_g.as_ref().map_or(0.0, |g| g.size().y + 2.0);
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(w, h),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if enabled && resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), pal().hover);
    }
    let mut pos = rect.min + Vec2::new(12.0, 8.0);
    let lh = label_g.size().y;
    ui.painter().galley(pos, label_g, color);
    pos.y += lh + 2.0;
    if let Some(g) = sub_g {
        ui.painter().galley(pos, g, sub_color);
    }
    enabled && resp.clicked()
}

#[allow(dead_code)]
fn toggle_row(ui: &mut egui::Ui, label: &str, caption: &str, on: &mut bool) -> bool {
    let w = ui.available_width();
    let label_g = ui.painter().layout(
        label.to_owned(),
        FontId::proportional(14.0),
        pal().text,
        w - 64.0,
    );
    let cap_g = ui.painter().layout(
        caption.to_owned(),
        FontId::proportional(12.0),
        pal().muted,
        w - 64.0,
    );
    let h = 12.0 + label_g.size().y + 2.0 + cap_g.size().y;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), pal().hover);
    }
    let lh = label_g.size().y;
    ui.painter()
        .galley(rect.min + Vec2::new(10.0, 6.0), label_g, pal().text);
    ui.painter()
        .galley(rect.min + Vec2::new(10.0, 8.0 + lh), cap_g, pal().muted);
    let sw = egui::Rect::from_center_size(
        egui::pos2(rect.right() - 26.0, rect.center().y),
        Vec2::new(32.0, 18.0),
    );
    ui.painter().rect_filled(
        sw,
        CornerRadius::same(9),
        if *on { pal().accent } else { pal().line },
    );
    let knob_x = if *on {
        sw.right() - 9.0
    } else {
        sw.left() + 9.0
    };
    ui.painter().circle_filled(
        egui::pos2(knob_x, sw.center().y),
        6.5,
        if *on { pal().bar } else { pal().muted },
    );
    if resp.clicked() {
        *on = !*on;
        return true;
    }
    false
}

const MIN_VAD_DB: i32 = *settings::VOICE_ACTIVITY_DB_RANGE.start();
const MAX_VAD_DB: i32 = *settings::VOICE_ACTIVITY_DB_RANGE.end();

/// A 0 to 32768 sample peak after mic volume, clipped like the engine.
fn apply_mic_volume(peak: u64, percent: u8) -> u64 {
    (peak * u64::from(percent) / 100).min(32_768)
}

/// Convert the frame RMS to dBFS; silence never crosses the threshold.
fn input_db(rms: u64) -> f32 {
    if rms == 0 {
        f32::NEG_INFINITY
    } else {
        20.0 * (rms as f32 / 32_768.0).log10()
    }
}

/// -60 dBFS at the left end of a meter, 0 at the right.
fn db_to_bar(db: f32) -> f32 {
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// Sensitivity shown to people: 0% opens only on loud speech (-15 dBFS),
/// 100% on the quietest sound the engine allows (-60 dBFS).
fn sensitivity_percent(db: i32) -> u8 {
    let span = (MAX_VAD_DB - MIN_VAD_DB) as f32;
    ((MAX_VAD_DB - db.clamp(MIN_VAD_DB, MAX_VAD_DB)) as f32 * 100.0 / span).round() as u8
}

fn vad_db_from_percent(percent: u8) -> i32 {
    let span = (MAX_VAD_DB - MIN_VAD_DB) as f32;
    MAX_VAD_DB - (f32::from(percent.min(100)) * span / 100.0).round() as i32
}

fn bar_to_db(position: f32) -> i32 {
    (position.clamp(0.0, 1.0) * 60.0 - 60.0).round() as i32
}

fn pill(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let g = ui
        .painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(11.0), color);
    let size = g.size() + Vec2::new(12.0, 4.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, color.gamma_multiply(0.6)),
        egui::StrokeKind::Inside,
    );
    ui.painter()
        .galley(rect.min + Vec2::new(6.0, 2.0), g, color);
    resp
}

fn dot(ui: &mut egui::Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 4.0, color);
}

/// Default egui fonts lack arrow glyphs; paint the chevron.
/// The room arrow in a thin square. `openness` 1 points down (open), 0
/// points right (closed); values between turn it.
fn chevron_box(ui: &egui::Ui, rect: egui::Rect, openness: f32, hovered: bool) {
    let side = 18.0;
    let b = egui::Rect::from_center_size(rect.center(), Vec2::splat(side));
    let p = ui.painter();
    if hovered {
        p.rect_filled(b, CornerRadius::same(4), pal().hover);
    }
    p.rect_stroke(
        b,
        CornerRadius::same(4),
        Stroke::new(1.0, if hovered { pal().muted } else { pal().line }),
        egui::StrokeKind::Inside,
    );
    let angle = -(1.0 - openness) * std::f32::consts::FRAC_PI_2;
    let (sin, cos) = angle.sin_cos();
    let c = b.center();
    let pts = [
        Vec2::new(-4.5, -2.5),
        Vec2::new(4.5, -2.5),
        Vec2::new(0.0, 3.5),
    ]
    .iter()
    .map(|v| c + Vec2::new(v.x * cos - v.y * sin, v.x * sin + v.y * cos))
    .collect();
    p.add(egui::Shape::convex_polygon(
        pts,
        if hovered { pal().text } else { pal().muted },
        Stroke::NONE,
    ));
}

fn avatar(ui: &mut egui::Ui, name: &str, speaking: bool, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    ui.painter()
        .circle_filled(rect.center(), size / 2.0 - 1.0, pal().hover);
    if speaking {
        // A soft halo and a solid ring, easy to spot at a glance.
        let halo = pal().speaking.gamma_multiply(0.35);
        ui.painter()
            .circle_stroke(rect.center(), size / 2.0 + 2.0, Stroke::new(3.0, halo));
        ui.painter()
            .circle_stroke(rect.center(), size / 2.0, Stroke::new(2.0, pal().speaking));
    }
    let initial: String = name.chars().take(1).collect();
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        initial,
        FontId::proportional(size * 0.55),
        pal().text,
    );
}

/// A device as people know it: "Microphone (Razer Seiren V3 Mini)" without
/// the " [id=wasapi:...]" tail the engine needs to tell twins apart.
fn room_has_new_arrivals(before: &model::Snapshot, next: &model::Snapshot) -> bool {
    if before.current_room != next.current_room {
        return false;
    }
    let members = |snapshot: &model::Snapshot| {
        snapshot
            .rooms
            .iter()
            .find(|room| room.id == snapshot.current_room)
            .map(|room| {
                room.members
                    .iter()
                    .map(|member| member.id)
                    .collect::<std::collections::BTreeSet<_>>()
            })
    };
    let (Some(previous), Some(current)) = (members(before), members(next)) else {
        return false;
    };
    current
        .difference(&previous)
        .any(|&id| id != next.member_id)
}

fn selected_endpoint(
    preferred: &Option<String>,
    available: &[String],
    default: &Option<String>,
) -> Option<String> {
    preferred
        .as_ref()
        .filter(|p| available.contains(p))
        .cloned()
        .or_else(|| default.clone())
}

fn device_label(device: &str) -> &str {
    device
        .rfind(" [id=")
        .map_or(device, |i| device[..i].trim_end())
}

fn percent(scale: f32) -> String {
    format!("{}%", (scale * 100.0).round() as i32)
}

/// A small piece of the window drawn `k` times bigger than now: top bar,
/// a room with a person, a chat line and the call bar buttons.
fn scale_preview(ui: &egui::Ui, rect: egui::Rect, k: f32, message: f32) {
    let p = ui.painter().with_clip_rect(rect);
    let f = |px: f32| FontId::proportional(px * k);
    let mut y = rect.top();
    let bar = egui::Rect::from_min_size(rect.min, Vec2::new(rect.width(), 34.0 * k));
    p.rect_filled(bar, CornerRadius::ZERO, pal().bar);
    p.text(
        bar.left_center() + Vec2::new(10.0 * k, 0.0),
        Align2::LEFT_CENTER,
        "Club Voice",
        f(14.0),
        pal().accent,
    );
    let chip = egui::Rect::from_min_size(
        bar.left_top() + Vec2::new(110.0 * k, 6.0 * k),
        Vec2::new(110.0 * k, 22.0 * k),
    );
    p.rect_filled(chip, CornerRadius::same(6), pal().raised);
    p.text(
        chip.center(),
        Align2::CENTER_CENTER,
        "Arena Club",
        f(13.0),
        pal().text,
    );
    y += 34.0 * k + 8.0 * k;
    let side = egui::Rect::from_min_max(
        egui::pos2(rect.left(), bar.bottom()),
        egui::pos2(rect.left() + 150.0 * k, rect.bottom()),
    );
    p.rect_filled(side, CornerRadius::ZERO, pal().sidebar);
    let x = rect.left() + 10.0 * k;
    let b = egui::Rect::from_min_size(egui::pos2(x, y), Vec2::splat(18.0 * k));
    p.rect_stroke(
        b,
        CornerRadius::same(4),
        Stroke::new(1.0, pal().line),
        egui::StrokeKind::Inside,
    );
    let c = b.center();
    p.add(egui::Shape::convex_polygon(
        vec![
            c + Vec2::new(-4.5, -2.5) * k,
            c + Vec2::new(4.5, -2.5) * k,
            c + Vec2::new(0.0, 3.5) * k,
        ],
        pal().muted,
        Stroke::NONE,
    ));
    p.text(
        egui::pos2(b.right() + 8.0 * k, c.y),
        Align2::LEFT_CENTER,
        "Team A",
        f(14.0),
        pal().text,
    );
    let row = y + 28.0 * k;
    p.circle_filled(
        egui::pos2(x + 18.0 * k, row + 9.0 * k),
        10.0 * k,
        pal().hover,
    );
    p.text(
        egui::pos2(x + 18.0 * k, row + 9.0 * k),
        Align2::CENTER_CENTER,
        "L",
        f(11.0),
        pal().text,
    );
    p.text(
        egui::pos2(x + 34.0 * k, row + 9.0 * k),
        Align2::LEFT_CENTER,
        "Лена",
        f(14.0),
        pal().text,
    );
    let cx = side.right() + 12.0 * k;
    p.text(
        egui::pos2(cx, y),
        Align2::LEFT_TOP,
        "Лена",
        FontId::proportional(14.0 * k),
        pal().text,
    );
    let galley = p.layout_no_wrap(
        tr("Rotate to B after this round.").into(),
        FontId::proportional(message * k),
        pal().text,
    );
    let bubble = egui::Rect::from_min_size(
        egui::pos2(cx, y + 22.0 * k),
        galley.size() + Vec2::new(20.0, 12.0) * k,
    );
    p.rect_filled(bubble, CornerRadius::same(8), pal().raised);
    p.galley(bubble.min + Vec2::new(10.0, 6.0) * k, galley, pal().text);
    let by = bubble.bottom() + 12.0 * k;
    for (i, (label, fill)) in [
        ("Mic on", pal().raised),
        ("Sound on", pal().raised),
        ("Leave room", pal().danger),
    ]
    .into_iter()
    .enumerate()
    {
        let r = egui::Rect::from_min_size(
            egui::pos2(cx + i as f32 * 90.0 * k, by),
            Vec2::new(82.0 * k, 30.0 * k),
        );
        p.rect_filled(r, CornerRadius::same(6), fill);
        p.text(
            r.center(),
            Align2::CENTER_CENTER,
            tr(label),
            f(13.0),
            pal().text,
        );
    }
}

/// A faint wallpaper behind the chat so the middle of the window is not
/// empty. It is fixed to the view (it does not scroll), costs about a hundred
/// small shapes, and never asks for a repaint.
fn chat_pattern(painter: &egui::Painter, rect: egui::Rect) {
    /// Motifs are 5x the first version (Maxim asked); the grid grows less
    /// so the chat still has a few of them on screen.
    const K: f32 = 5.0;
    const TILE: f32 = 150.0;
    let color = pal().pattern;
    let stroke = Stroke::new(2.4, color);
    let cols = (rect.width() / TILE).ceil() as i32 + 1;
    let rows = (rect.height() / TILE).ceil() as i32 + 1;
    for row in 0..rows {
        for col in 0..cols {
            // Cheap hash so neighbours differ but every frame looks the same.
            let h = (col.wrapping_mul(73_856_093) ^ row.wrapping_mul(19_349_663)) as u32;
            let shift = if row % 2 == 1 { TILE / 2.0 } else { 0.0 };
            let jitter =
                Vec2::new(((h >> 4) % 13) as f32 - 6.0, ((h >> 8) % 13) as f32 - 6.0) * 2.0;
            let c = rect.min
                + Vec2::new(
                    col as f32 * TILE + shift + TILE / 2.0,
                    row as f32 * TILE + TILE / 2.0,
                )
                + jitter;
            match h % 6 {
                0 => {
                    painter.circle_stroke(c, 5.0 * K, stroke);
                }
                1 => {
                    painter.line_segment([c - Vec2::X * 4.0 * K, c + Vec2::X * 4.0 * K], stroke);
                    painter.line_segment([c - Vec2::Y * 4.0 * K, c + Vec2::Y * 4.0 * K], stroke);
                }
                2 => {
                    let points = (0..33)
                        .map(|i| {
                            let t = i as f32 / 32.0;
                            c + Vec2::new(t * 16.0 - 8.0, (t * std::f32::consts::TAU).sin() * 3.0)
                                * K
                        })
                        .collect();
                    painter.add(egui::Shape::line(points, stroke));
                }
                3 => {
                    painter.circle_filled(c, 2.0 * K, color);
                }
                4 => {
                    // Voice bars.
                    for (i, h) in [4.0, 9.0, 6.0].into_iter().enumerate() {
                        let x = c.x + (i as f32 * 4.0 - 4.0) * K;
                        let h = h * K;
                        painter.line_segment(
                            [egui::pos2(x, c.y - h / 2.0), egui::pos2(x, c.y + h / 2.0)],
                            stroke,
                        );
                    }
                }
                _ => {
                    let r = egui::Rect::from_center_size(c, Vec2::splat(8.0 * K));
                    painter.rect_stroke(
                        r,
                        CornerRadius::same(10),
                        stroke,
                        egui::StrokeKind::Middle,
                    );
                }
            }
        }
    }
}

/// Chat lines in blocks: yours on the right, others on the left. Each line
/// sits in a framed bubble that covers the wallpaper; the first bubble of a
/// block carries the author and time. A thin line separates blocks; a block
/// ends when the author changes or more than three minutes pass.
#[derive(Clone, Copy, PartialEq)]
enum LineAction {
    Copy,
    Delete,
}

/// Chat bubbles. Right-click a bubble for Copy text and, where allowed,
/// Delete message; hovering a deletable bubble also shows a delete button.
fn chat_log(
    ui: &mut egui::Ui,
    lines: &[model::ChatLine],
    me: &str,
    message_size: f32,
    can_delete: &dyn Fn(&model::ChatLine) -> bool,
    color_of: &dyn Fn(&str) -> Option<Color32>,
) -> Option<(usize, LineAction)> {
    let mut picked = None;
    let breaks = model::chat_breaks(lines);
    let width = ui.available_width();
    let bubble_max = (width * 0.7).max(200.0);
    for (n, (line, new_block)) in lines.iter().zip(breaks).enumerate() {
        let mine = line.own || line.author == me;
        let deletable = can_delete(line);
        if new_block && n == 0 {
            ui.add_space(4.0);
        } else if new_block {
            ui.add_space(6.0);
            let (r, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
            ui.painter()
                .hline(r.x_range(), r.center().y, Stroke::new(1.0, pal().line));
            ui.add_space(6.0);
        } else {
            ui.add_space(3.0);
        }
        let align = if mine {
            egui::Align::Max
        } else {
            egui::Align::Min
        };
        let row = if mine {
            egui::Layout::right_to_left(egui::Align::Min)
        } else {
            egui::Layout::left_to_right(egui::Align::Min)
        };
        let _ = align;
        ui.with_layout(row, |ui| {
            let fill = if mine { pal().own_bubble } else { pal().raised };
            let bubble = egui::Frame::new()
                .fill(fill)
                .stroke(Stroke::new(1.0, pal().line))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::symmetric(11, 7))
                .show(ui, |ui| {
                    // Width of the widest line, so a right-aligned bubble
                    // hugs its text instead of spanning the column.
                    let measure = |text: &str, font: FontId| {
                        ui.painter()
                            .layout_no_wrap(text.to_owned(), font, pal().text)
                            .size()
                            .x
                    };
                    let body = ui.style().text_styles[&egui::TextStyle::Body].clone();
                    let small = ui.style().text_styles[&egui::TextStyle::Small].clone();
                    let mut want = measure(&line.text, FontId::proportional(message_size));
                    if new_block {
                        let who = if mine {
                            tr("You")
                        } else {
                            line.author.as_str()
                        };
                        want = want.max(
                            measure(who, body)
                                + measure(&line.time, small)
                                + ui.spacing().item_spacing.x
                                + 4.0,
                        );
                    }
                    ui.set_max_width(bubble_max.min(want + 1.0));
                    ui.vertical(|ui| {
                        if new_block {
                            // Sized to its content, so short bubbles stay short.
                            ui.allocate_ui_with_layout(
                                Vec2::ZERO,
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    if mine {
                                        ui.label(
                                            RichText::new(tr("You")).strong().color(pal().accent),
                                        );
                                    } else {
                                        ui.label(
                                            RichText::new(&line.author)
                                                .strong()
                                                .color(color_of(&line.author).unwrap_or(pal().text)),
                                        );
                                    }
                                    ui.label(RichText::new(&line.time).small().color(pal().muted));
                                },
                            );
                        }
                        ui.add(
                            egui::Label::new(
                                RichText::new(&line.text)
                                    .size(message_size)
                                    .color(pal().text),
                            )
                            .wrap(),
                        );
                    });
                })
                .response;
            let bubble = ui.interact(bubble.rect, ui.make_persistent_id(("chat-line", n)), Sense::click());
            bubble.context_menu(|ui| {
                if ui.button(tr("Copy text")).clicked() {
                    picked = Some((n, LineAction::Copy));
                    ui.close();
                }
                if deletable
                    && ui
                        .button(RichText::new(tr("Delete message")).color(pal().danger))
                        .clicked()
                {
                    picked = Some((n, LineAction::Delete));
                    ui.close();
                }
            });
            // Keep the space so bubbles do not shift when the button shows.
            let (rect, button) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
            let near = ui
                .ctx()
                .pointer_hover_pos()
                .is_some_and(|p| bubble.rect.union(rect).expand(2.0).contains(p))
                && ui.ui_contains_pointer();
            if deletable && near {
                let hot = button.hovered();
                if hot {
                    ui.painter().rect_filled(rect, CornerRadius::same(6), pal().hover);
                }
                paint_trash(
                    ui.painter(),
                    rect.center(),
                    if hot { pal().danger } else { pal().muted },
                );
                if button.on_hover_text(tr("Delete message")).clicked() {
                    picked = Some((n, LineAction::Delete));
                }
            }
        });
    }
    ui.add_space(6.0);
    picked
}

fn paint_trash(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let stroke = Stroke::new(1.4, color);
    let body = egui::Rect::from_center_size(c + Vec2::new(0.0, 1.5), Vec2::new(9.0, 10.0));
    p.rect_stroke(body, CornerRadius::same(1), stroke, egui::StrokeKind::Middle);
    p.line_segment([c + Vec2::new(-6.0, -4.5), c + Vec2::new(6.0, -4.5)], stroke);
    p.line_segment([c + Vec2::new(-2.0, -6.5), c + Vec2::new(2.0, -6.5)], stroke);
    for x in [-2.0, 0.0, 2.0] {
        p.line_segment([c + Vec2::new(x, -1.0), c + Vec2::new(x, 4.5)], Stroke::new(1.0, color));
    }
}

fn primary(ui: &mut egui::Ui, text: &str) -> egui::Response {
    lit(ui.add(
        egui::Button::new(RichText::new(tr(text)).color(pal().on_accent).strong())
            .fill(pal().accent)
            .min_size(Vec2::new(90.0, 30.0)),
    ))
}

/// A square call-bar button with a painted icon; off draws a red slash.
fn icon_button(
    ui: &mut egui::Ui,
    enabled: bool,
    w: f32,
    icon: impl Fn(&egui::Painter, egui::Pos2, Color32),
    on: bool,
    pending: bool,
) -> egui::Response {
    let resp = ui.add_enabled(enabled, egui::Button::new("").min_size(Vec2::new(w, 36.0)));
    let p = ui.painter();
    let c = resp.rect.center();
    let color = if !enabled || pending {
        pal().dim
    } else if on {
        pal().text
    } else {
        pal().off
    };
    icon(p, c, color);
    if !on {
        let bg = if resp.hovered() {
            ui.visuals().widgets.hovered.weak_bg_fill
        } else {
            ui.visuals().widgets.inactive.weak_bg_fill
        };
        paint_off_slash(p, c, bg, if enabled { pal().danger } else { pal().dim });
    }
    resp
}

fn paint_off_slash(p: &egui::Painter, c: egui::Pos2, background: Color32, color: Color32) {
    let points = [c + Vec2::new(-9.0, -9.0), c + Vec2::new(9.0, 9.0)];
    p.line_segment(points, Stroke::new(4.0, background));
    p.line_segment(points, Stroke::new(2.0, color));
}

struct MemberVoiceStatus {
    mic_muted: bool,
    deafened: bool,
    locally_muted: bool,
}

impl MemberVoiceStatus {
    fn width(&self) -> f32 {
        VOICE_ICON_SIZE
            * f32::from(u8::from(self.mic_muted || self.locally_muted) + u8::from(self.deafened))
    }

    fn paint(&self, ui: &egui::Ui, id: model::MemberId, right: egui::Pos2, background: Color32) {
        type Icon = fn(&egui::Painter, egui::Pos2, Color32);
        let mic_tip = match (self.mic_muted, self.locally_muted) {
            (true, true) => Some(format!("{} · {}", tr("Mic off"), tr("muted for you"))),
            (true, false) => Some(tr("Mic off").to_owned()),
            (false, true) => Some(tr("muted for you").to_owned()),
            (false, false) => None,
        };
        let icons: [(Icon, Option<String>); 2] = [
            (paint_mic, mic_tip),
            (
                paint_headphones,
                self.deafened.then(|| tr("Sound off").to_owned()),
            ),
        ];
        let mut center = right - Vec2::new(self.width() - VOICE_ICON_SIZE / 2.0, 0.0);
        for (index, (icon, tip)) in icons.into_iter().enumerate() {
            if let Some(tip) = tip {
                let area = egui::Rect::from_center_size(center, Vec2::splat(VOICE_ICON_SIZE));
                let response = ui.interact(
                    area,
                    ui.scope_id().with(("voice-status", id, index)),
                    Sense::hover(),
                );
                response.on_hover_text(tip);
                if index == 0 && self.locally_muted {
                    paint_local_mute(ui.painter(), center, background, pal().muted);
                } else {
                    icon(ui.painter(), center, pal().muted);
                    paint_off_slash(ui.painter(), center, background, pal().muted);
                }
                center.x += VOICE_ICON_SIZE;
            }
        }
    }
}

fn arc(c: egui::Pos2, r: f32, from: f32, to: f32) -> Vec<egui::Pos2> {
    (0..=16)
        .map(|i| {
            let t = from + (to - from) * i as f32 / 16.0;
            c + Vec2::new(t.cos(), t.sin()) * r
        })
        .collect()
}

fn paint_mic(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let stroke = Stroke::new(1.8, color);
    let body = egui::Rect::from_center_size(c + Vec2::new(0.0, -3.5), Vec2::new(8.0, 13.0));
    p.rect_stroke(
        body,
        CornerRadius::same(4),
        stroke,
        egui::StrokeKind::Middle,
    );
    p.add(egui::Shape::line(
        arc(c + Vec2::new(0.0, -2.0), 7.0, 0.0, std::f32::consts::PI),
        stroke,
    ));
    p.line_segment([c + Vec2::new(0.0, 5.0), c + Vec2::new(0.0, 9.0)], stroke);
    p.line_segment([c + Vec2::new(-4.5, 9.0), c + Vec2::new(4.5, 9.0)], stroke);
}

fn paint_local_mute(painter: &egui::Painter, center: Pos2, background: Color32, color: Color32) {
    paint_mic(painter, center, color);
    let badge = center + Vec2::new(6.5, -6.0);
    painter.circle_filled(badge, 5.4, background);
    let stroke = Stroke::new(1.4, color);
    painter.circle_stroke(badge, 4.0, stroke);
    let offset = Vec2::new(2.7, -2.7);
    painter.line_segment([badge - offset, badge + offset], stroke);
}

fn paint_headphones(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    use std::f32::consts::PI;
    let stroke = Stroke::new(1.8, color);
    p.add(egui::Shape::line(
        arc(c + Vec2::new(0.0, 1.0), 8.5, PI, 2.0 * PI),
        stroke,
    ));
    for x in [-8.5, 8.5] {
        let cup = egui::Rect::from_center_size(c + Vec2::new(x, 5.0), Vec2::new(5.0, 9.0));
        p.rect_filled(cup, CornerRadius::same(2), color);
    }
}

/// A button with its own fill loses egui's hover change, so light it up here:
/// brighter in the dark theme, darker in the light one.
fn lit(resp: egui::Response) -> egui::Response {
    if resp.hovered() && resp.enabled() {
        let tint = if LIGHT_THEME.load(std::sync::atomic::Ordering::Relaxed) {
            Color32::from_black_alpha(if resp.is_pointer_button_down_on() {
                40
            } else {
                24
            })
        } else {
            Color32::from_white_alpha(if resp.is_pointer_button_down_on() {
                40
            } else {
                24
            })
        };
        resp.ctx
            .layer_painter(resp.layer_id)
            .rect_filled(resp.rect, CornerRadius::same(6), tint);
    }
    resp
}

fn window_focused(ctx: &egui::Context) -> bool {
    // In a minimized logic-only pass egui updates raw input, while the
    // processed focus and key events can still describe the last visible frame.
    ctx.input(|i| i.raw.focused && !i.viewport().minimized.unwrap_or(false))
}

#[cfg(windows)]
impl ShellApp {
    fn update_background_keys(&mut self, ctx: &egui::Context) {
        let active = self.live && self.capturing.is_none() && !window_focused(ctx);
        if !active {
            if let Some(keys) = self.background_keys.take()
                && self.live
                && self.capturing.is_none()
            {
                while let Some(slot) = keys.next_press() {
                    self.perform_shortcut(slot);
                }
            }
        } else if self.background_keys.is_none() {
            let bindings = BindSlot::ALL.map(|slot| self.bind(slot));
            self.background_keys = background_keys::BackgroundKeys::start(ctx.clone(), bindings);
        }
    }
}

impl eframe::App for ShellApp {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_settings();
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let elapsed = self.stats.elapsed();
        if let Some(limit) = self.options.exit_after {
            if elapsed >= limit {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            ctx.request_repaint_after(limit - elapsed);
        }
        if self.options.scenario == Scenario::Speaking && self.connected && self.demo {
            let tick = (elapsed.as_millis() / model::SPEAKING_TICK.as_millis()) as u64;
            if tick != self.last_tick {
                self.last_tick = tick;
                self.local.speaking = model::simulated_speakers(self.snap(), tick);
            }
            let next = model::SPEAKING_TICK * (tick as u32 + 1);
            ctx.request_repaint_after(next.saturating_sub(elapsed));
        }
        if self.demo {
            self.deliver_replies(ctx);
            self.demo_timers(ctx);
        }
        if self.ctx.is_none() {
            self.ctx = Some(ctx.clone());
        }
        if !self.scale_applied {
            self.apply_scale(ctx);
        }
        self.poll_net();
        self.history_tick(ctx);
        self.refresh_audio_devices(ctx);
        #[cfg(windows)]
        self.update_background_keys(ctx);
        self.shortcuts(ctx);
        self.sync_capture(ctx);
        if !self.in_server() && self.online.is_none() {
            let dropped = ctx.input(|i| {
                i.raw.dropped_files.iter().find_map(|file| {
                    let path = file.path();
                    path.extension()
                        .filter(|ext| {
                            ext.eq_ignore_ascii_case("cvjoin") || ext.eq_ignore_ascii_case("der")
                        })
                        .map(|_| path.to_path_buf())
                })
            });
            if let Some(path) = dropped {
                self.import_file(&path);
            }
        }
        if self.password.is_none()
            && self.confirm.is_none()
            && ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            self.close_popover();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.stats.frame();
        self.frame_no += 1;
        if self.debug_repaint {
            let causes = ui.ctx().repaint_causes();
            let events = ui.ctx().input(|i| {
                i.raw
                    .events
                    .iter()
                    .map(|e| format!("{e:?}"))
                    .collect::<Vec<_>>()
            });
            eprintln!(
                "frame t={:.3}s minimized={:?} focused={:?} causes={:?} events={:?}",
                self.stats.elapsed().as_secs_f32(),
                ui.ctx().input(|i| i.viewport().minimized),
                ui.ctx().input(|i| i.viewport().focused),
                causes
                    .iter()
                    .map(|c| format!("{}:{} {}", c.file, c.line, c.reason))
                    .collect::<Vec<_>>(),
                events
            );
        }
        let frame = |fill| {
            egui::Frame::new()
                .fill(fill)
                .inner_margin(egui::Margin::symmetric(12, 8))
        };
        egui::Panel::top("top")
            .exact_size(48.0)
            .frame(frame(pal().bar))
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("call")
            .exact_size(64.0)
            .frame(frame(pal().bar))
            .show(ui, |ui| self.call_bar(ui));
        let tree_w = (ui.ctx().content_rect().width() * 0.3).clamp(200.0, 296.0);
        egui::Panel::left("tree")
            .exact_size(tree_w)
            .frame(frame(pal().sidebar))
            .show(ui, |ui| {
                ui.add_enabled_ui(self.connected, |ui| self.tree(ui));
            });
        let wide = ui.ctx().content_rect().width() >= MEMBERS_MIN_WINDOW;
        if self.in_server() && self.connected && self.show_members && wide {
            egui::Panel::right("members")
                .exact_size(MEMBERS_WIDTH)
                .frame(frame(pal().sidebar))
                .show(ui, |ui| self.members_panel(ui));
        }
        egui::CentralPanel::default()
            .frame(frame(pal().center).inner_margin(egui::Margin::symmetric(20, 12)))
            .show(ui, |ui| self.center(ui));
        let ctx = ui.ctx().clone();
        self.popovers(&ctx);
        if let Some(id) = self.pending_dm.take() {
            self.open_dm(id);
        }
        self.settings_window(&ctx);
        self.groups_window(&ctx);
        self.dialogs(&ctx);
        self.ban_window(&ctx);
        self.scale_dialog(&ctx);
        self.apply();
        self.note_chat();
        self.toasts(&ctx);
    }
}

impl Drop for ShellApp {
    fn drop(&mut self) {
        println!("{}", self.stats.report());
    }
}

fn style(ctx: &egui::Context) {
    let light = LIGHT_THEME.load(std::sync::atomic::Ordering::Relaxed);
    let mut visuals = if light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    visuals.panel_fill = pal().center;
    visuals.window_fill = pal().raised;
    visuals.extreme_bg_color = pal().sidebar;
    visuals.override_text_color = Some(pal().text);
    for w in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
    ] {
        w.corner_radius = CornerRadius::same(6);
    }
    visuals.selection.bg_fill = if light {
        Color32::from_rgb(0xF6, 0xD9, 0x9E)
    } else {
        Color32::from_rgb(0x5A, 0x48, 0x22)
    };
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal().line);
    // Pin egui's theme to ours. Left on "follow the system", a light Windows
    // theme switched egui to its own light style after start-up, which drew
    // our light text on light buttons.
    ctx.set_theme(if light {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    });
    ctx.set_visuals(visuals);
    ctx.global_style_mut(|s| {
        // Hints stay short and narrow so they do not cover the window.
        s.spacing.tooltip_width = 300.0;
        s.interaction.tooltip_delay = 0.4;
    });
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 4.0);
        s.spacing.button_padding = Vec2::new(10.0, 4.0);
    });
}

fn main() -> eframe::Result {
    let options = Options::from_args();
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Club Voice")
            .with_inner_size([1280.0, 760.0])
            .with_min_inner_size(settings::MIN_WINDOW),
        ..Default::default()
    };
    eframe::run_native(
        "Club Voice (egui shell)",
        native,
        Box::new(move |cc| {
            // Settings first: they pick the theme that style() applies.
            let app = ShellApp::new(options);
            style(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
mod device_label_tests {
    /// Use a scratch user data directory and a working output device.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn failed_playback_reopens_without_inventory_changes() {
        use super::*;
        let ctx = egui::Context::default();
        let mut app = ShellApp::new(Options {
            invitation: None,
            scenario: Scenario::Idle,
            exit_after: None,
            role: Role::Member,
            demo: false,
        });
        app.ctx = Some(ctx.clone());
        app.nickname = "Playback test".into();
        app.connection_sounds = false;
        app.devices = Some(Ok(club_voice_client::devices::enumerate().unwrap()));
        app.host_server(local_server::Reach::ThisPc);
        let wait = |app: &mut ShellApp, ready: fn(&ShellApp) -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(12);
            while !ready(app) {
                app.poll_net();
                app.refresh_audio_devices(&ctx);
                assert!(app.join_error.is_none(), "{:?}", app.join_error);
                assert!(std::time::Instant::now() < deadline, "{:?}", app.audio_note);
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        wait(&mut app, |app| app.live && app.playback.is_some());
        let original = app.playback.clone();
        let devices = app.applied_devices.clone();
        // Force a real output-open failure in the audio worker. The UI's
        // preferred endpoint and the Windows device inventory stay unchanged.
        assert!(app.online.as_ref().unwrap().voice().select_devices(
            devices[0].clone(), Some("Club Voice absent output".into()), false
        ));
        wait(&mut app, |app| app.output_retry.is_some());
        assert!(app.playback.is_none());
        wait(&mut app, |app| app.playback.is_some());
        assert_eq!(app.playback, original);
        assert_eq!(app.applied_devices, devices);
        assert!(app.live && !app.local.mic_on);
        app.stop_server();
    }

    #[test]
    fn logic_only_focus_uses_current_window_input() {
        let ctx = eframe::egui::Context::default();
        let mut input = eframe::egui::RawInput::default();
        input.focused = false;
        let _ = ctx.run_logic(&input, |ctx| assert!(!super::window_focused(ctx)));
        input.focused = true;
        input.viewports.get_mut(&input.viewport_id).unwrap().minimized = Some(true);
        let _ = ctx.run_logic(&input, |ctx| assert!(!super::window_focused(ctx)));
    }

    /// Run with an isolated user data directory, like the embedded LAN tests.
    #[test]
    #[ignore]
    fn primary_button_and_reconnect_restore_embedded_owner() {
        use super::*;
        let ctx = egui::Context::default();
        let mut app = ShellApp::new(Options {
            invitation: None,
            scenario: Scenario::Idle,
            exit_after: None,
            role: Role::Member,
            demo: false,
        });
        app.ctx = Some(ctx.clone());
        app.nickname = "Owner test".into();
        app.connection_sounds = false;
        let wait_for_owner = |app: &mut ShellApp| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            while app.snap().role != Role::Owner {
                app.poll_net();
                assert!(app.join_error.is_none(), "{:?}", app.join_error);
                assert!(
                    std::time::Instant::now() < deadline,
                    "owner sign-in timed out"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert!(app.live);
            assert!(app.pending_login.is_none());
            assert!(!app.local.mic_on);
        };
        app.host_server(local_server::Reach::ThisPc);
        wait_for_owner(&mut app);
        #[cfg(windows)]
        {
            // Exercise the real minimized logic path without sending keystrokes to other apps.
            let mut input = egui::RawInput::default();
            input.focused = false;
            input.viewports.get_mut(&input.viewport_id).unwrap().minimized = Some(true);
            app.output_volume = 100;
            app.background_keys = Some(background_keys::BackgroundKeys::from_presses(&[
                BindSlot::VolumeDown, BindSlot::VolumeDown, BindSlot::Mute, BindSlot::Mute,
            ]));
            let _ = ctx.run_logic(&input, |ctx| {
                app.update_background_keys(ctx);
                app.shortcuts(ctx);
                app.sync_capture(ctx);
            });
            assert_eq!(app.output_volume, 80);
            assert_eq!(settings::Settings::load().output_volume, 80);
            assert!(!app.desired_mic());
            assert!(app.online.as_ref().unwrap().voice().is_muted());
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            while app.mic_pending {
                app.poll_net();
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(!app.local.mic_on);
        }
        app.apply_online(Action::Disconnect);
        assert!(!app.live && app.local_server.is_some());
        app.start_connect(&ctx);
        wait_for_owner(&mut app);
        app.end_session(Some("test disconnect".into()));
        app.apply_online(Action::Reconnect);
        wait_for_owner(&mut app);
        app.stop_server();
        assert!(!app.live && app.local_server.is_none());
    }

    #[test]
    fn arrival_sound_is_only_for_new_people_in_the_current_room() {
        let before = super::model::demo_snapshot();
        let mut after = before.clone();
        let mut member = before
            .rooms
            .iter()
            .find_map(|room| room.members.first())
            .unwrap()
            .clone();
        member.id = u64::MAX;
        let current = after
            .rooms
            .iter_mut()
            .find(|room| room.id == before.current_room)
            .unwrap();
        current.members.push(member);
        assert!(super::room_has_new_arrivals(&before, &after));
        assert!(!super::room_has_new_arrivals(&after, &before));
        after.current_room = u32::MAX;
        assert!(!super::room_has_new_arrivals(&before, &after));
    }

    #[test]
    fn new_default_and_reconnected_preferred_device_are_resolved() {
        let preferred = Some("USB".into());
        let default = Some("Built-in".into());
        assert_eq!(
            super::selected_endpoint(&preferred, &["Built-in".into()], &default),
            default
        );
        assert_eq!(
            super::selected_endpoint(&preferred, &["USB".into(), "Built-in".into()], &default),
            preferred
        );
        assert_eq!(
            super::selected_endpoint(&None, &["USB".into()], &preferred),
            preferred
        );
    }

    #[test]
    fn device_label_drops_the_engine_id() {
        let d = "Микрофон (2- Razer Seiren V3 Mini)  [id=wasapi:{0.0.1.00000000}.{44ea061c}]";
        assert_eq!(super::device_label(d), "Микрофон (2- Razer Seiren V3 Mini)");
        assert_eq!(super::device_label("Speakers"), "Speakers");
    }
}

#[cfg(test)]
mod sensitivity_tests {
    use super::*;

    #[test]
    fn sensitivity_maps_to_the_engine_range() {
        assert_eq!(vad_db_from_percent(0), -15);
        assert_eq!(vad_db_from_percent(100), -60);
        assert_eq!(sensitivity_percent(VOICE_ACTIVITY_DB), 67);
        assert_eq!(vad_db_from_percent(67), -45);
        assert_eq!(sensitivity_percent(-5), 0);
        assert_eq!(sensitivity_percent(-90), 100);
        for db in -60..=-15 {
            assert_eq!(vad_db_from_percent(sensitivity_percent(db)), db);
        }
        assert!(input_db(0) < -60.0);
        assert_eq!(input_db(32_768), 0.0);
        assert_eq!(db_to_bar(-60.0), 0.0);
        assert_eq!(apply_mic_volume(1000, 200), 2000);
        assert_eq!(apply_mic_volume(30_000, 200), 32_768);
        assert_eq!(apply_mic_volume(1000, 0), 0);
    }
}
