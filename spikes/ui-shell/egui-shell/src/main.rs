//! Club Voice main window shell on egui/eframe (immediate mode, glow backend).
//!
//! Menus follow the mockups: participant, room, password, server, devices and
//! plain-language errors. An in-process `MockServer` stands in for the v5
//! server so permission checks and error codes can be tried without a network.

// No console window for testers; redirected stdout still receives the report.
#![windows_subsystem = "windows"]

use std::collections::BTreeMap;
use std::time::Duration;

mod net;

use cv_ui_model as model;
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, RichText, Sense, Stroke, Vec2};
use model::{DirectMessages, LocalState, MemberId, MockServer, Options, Role, RoomId, RowKind, Scenario};

const BAR: Color32 = Color32::from_rgb(0x0B, 0x0D, 0x10);
const SIDEBAR: Color32 = Color32::from_rgb(0x13, 0x17, 0x1C);
const CENTER: Color32 = Color32::from_rgb(0x17, 0x1B, 0x21);
const RAISED: Color32 = Color32::from_rgb(0x20, 0x25, 0x2D);
const HOVER: Color32 = Color32::from_rgb(0x2B, 0x31, 0x3A);
const LINE: Color32 = Color32::from_rgb(0x2A, 0x30, 0x3A);
const TEXT: Color32 = Color32::from_rgb(0xE6, 0xE8, 0xEB);
const MUTED: Color32 = Color32::from_rgb(0x9A, 0xA3, 0xAE);
const DIM: Color32 = Color32::from_rgb(0x6B, 0x73, 0x7E);
const ACCENT: Color32 = Color32::from_rgb(0xF5, 0xB0, 0x41);
const ACTIVE_ROW: Color32 = Color32::from_rgb(0x2A, 0x24, 0x18);
const SPEAKING: Color32 = Color32::from_rgb(0x4F, 0xD1, 0xA5);
const OFF: Color32 = Color32::from_rgb(0xFF, 0x8A, 0x80);
const DANGER: Color32 = Color32::from_rgb(0xC6, 0x2F, 0x35);

const MENU_WIDTH: f32 = 280.0;
const MEMBERS_WIDTH: f32 = 248.0;
/// Below this window width the member list hides so the chat stays usable.
const MEMBERS_MIN_WINDOW: f32 = 1000.0;
const DEMO_REPLY_AFTER: Duration = Duration::from_millis(1500);
const DEMO_REPLIES: [&str; 5] = ["Ok!", "Got it, thanks.", "Sure, one sec.", "Привет! Сейчас подойду.", "Can you hear me in Team A?"];
const TOAST_TIME: Duration = Duration::from_secs(6);
const LOBBY: RoomId = 0;
const SERVER_NAME: &str = "Arena Club";
const SERVER_ADDR: &str = "192.168.1.20:40772";
const NOT_IN_BUILD: &str = "Not in this test build yet";

const MICS: [&str; 3] = ["System default", "USB headset microphone", "Webcam microphone"];
const OUTPUTS: [&str; 3] = ["System default", "USB headset", "Speakers"];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Popover {
    Member { id: MemberId, anchor: Pos2, moving: bool },
    Room { id: RoomId, anchor: Pos2 },
    Server { anchor: Pos2 },
    Devices { anchor: Pos2 },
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

/// Work queued while drawing and applied once the frame's widgets are done,
/// so menus never mutate the snapshot they are iterating.
enum Action {
    Join { room: RoomId, password: String, listener: bool },
    Move { member: MemberId, room: RoomId },
    Kick(MemberId),
    DeleteRoom(RoomId),
    Disconnect,
    Reconnect,
    CopyInvite,
    ExitDemo,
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
    mic_device: usize,
    out_device: usize,
    frame_no: u64,
    last_tick: u64,
    debug_repaint: bool,
    /// Showing the made-up club. Off at launch unless `--demo` is given:
    /// the app starts empty, with the start screen in the middle.
    demo: bool,
    demo_role: Role,
    address: String,
    nickname: String,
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
    ctx: Option<egui::Context>,
    /// Set after a live session ends: why, shown with Reconnect.
    disconnected: Option<String>,
    /// The session finished joining; rooms and chat are live.
    live: bool,
    server_password: String,
    certificate_path: String,
    join_error: Option<String>,
    /// Kept in memory only, for Reconnect.
    last_form: Option<net::JoinForm>,
    /// The server acknowledges room chat lines (`room_chat_submission`).
    chat_confirmed: bool,
    /// A room line waiting for the server's acknowledgement.
    chat_pending: Option<RoomId>,
    history_note: Option<String>,
    mic_pending: bool,
    audio_note: Option<String>,
    playback: Option<String>,
    devices: Option<Result<net::DeviceLists, String>>,
    mic_choice: Option<String>,
    out_choice: Option<String>,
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
            mic_device: 0,
            out_device: 0,
            frame_no: 0,
            last_tick: u64::MAX,
            debug_repaint: std::env::var_os("CV_DEBUG_REPAINT").is_some(),
            demo: false,
            demo_role: options.role,
            address: String::new(),
            nickname: String::new(),
            dms: DirectMessages::default(),
            chat_tab: None,
            dm_drafts: BTreeMap::new(),
            replies: Vec::new(),
            reply_no: 0,
            member_filter: String::new(),
            show_members: true,
            pending_dm: None,
            online: None,
            ctx: None,
            disconnected: None,
            live: false,
            server_password: String::new(),
            certificate_path: String::new(),
            join_error: None,
            last_form: None,
            chat_confirmed: false,
            chat_pending: None,
            history_note: None,
            mic_pending: false,
            audio_note: None,
            playback: None,
            devices: None,
            mic_choice: None,
            out_choice: None,
            options,
            server,
            local: LocalState::default(),
        };
        if app.options.demo {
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
        snap.rooms.iter().find(|r| r.id == snap.current_room).is_some_and(|r| model::can_talk(r, snap.role))
    }

    fn reset_conversations(&mut self) {
        self.dms = DirectMessages::default();
        self.chat_tab = None;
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
        self.dms.push(id, model::ChatLine { author: me, time: "now".into(), text }, true);
        // Demo only: the other side answers once, shortly after.
        if !self.replies.iter().any(|(_, m)| *m == id) {
            self.replies.push((self.stats.elapsed() + DEMO_REPLY_AFTER, id));
        }
    }

    fn deliver_replies(&mut self, ctx: &egui::Context) {
        let now = self.stats.elapsed();
        let (due, later): (Vec<_>, Vec<_>) = self.replies.drain(..).partition(|(t, _)| *t <= now);
        self.replies = later;
        for (_, id) in due {
            let Some(name) = model::member_name(self.snap(), id).map(|(n, _)| n.to_owned()) else { continue };
            let text = DEMO_REPLIES[self.reply_no % DEMO_REPLIES.len()].to_string();
            self.reply_no += 1;
            let seen = self.chat_tab == Some(id);
            self.dms.push(id, model::ChatLine { author: name, time: "now".into(), text }, seen);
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
        if self.live { self.address.trim().to_string() } else { SERVER_NAME.to_string() }
    }

    fn start_connect(&mut self, ctx: &egui::Context) {
        let certificate = if self.certificate_path.trim().is_empty() {
            None
        } else {
            match net::read_certificate(std::path::Path::new(self.certificate_path.trim())) {
                Ok((cert, address)) => {
                    if let Some(a) = address {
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
        self.connect_with(form, ctx);
    }

    fn connect_with(&mut self, form: net::JoinForm, ctx: &egui::Context) {
        self.join_error = None;
        self.last_form = Some(form.clone());
        let devices = [self.mic_choice.clone(), self.out_choice.clone()];
        self.online = Some(net::Session::connect(form, devices, ctx.clone()));
    }

    /// Back to the start screen. The form keeps address and name; the
    /// password stays in memory for Reconnect until the app closes.
    fn end_session(&mut self, reason: Option<String>) {
        if let Some(s) = self.online.take() {
            s.close();
        }
        let was_live = self.live;
        self.live = false;
        self.close_popover();
        self.password = None;
        self.confirm = None;
        self.server.snapshot = model::empty_snapshot();
        self.local = LocalState::default();
        self.reset_conversations();
        self.listener = false;
        self.chat_pending = None;
        self.history_note = None;
        self.mic_pending = false;
        self.audio_note = None;
        self.playback = None;
        if was_live {
            // Show "Disconnected" with Reconnect instead of the start form.
            self.disconnected = Some(reason.unwrap_or_default());
        } else {
            self.join_error = reason;
        }
    }

    fn poll_net(&mut self) {
        loop {
            let Some(event) = self.online.as_ref().and_then(|s| s.events.try_recv().ok()) else { return };
            self.on_net(event);
        }
    }

    fn on_net(&mut self, event: net::NetEvent) {
        use net::NetEvent as E;
        match event {
            E::Connected => {
                self.live = true;
                self.connected = true;
                self.demo = false;
                self.local = LocalState::default();
                // Explicit action only: the mic stays closed until you turn it on.
                self.local.mic_on = false;
                self.reset_conversations();
            }
            E::Failed(text) => {
                self.online = None;
                self.live = false;
                self.join_error = Some(text);
            }
            E::Ended(reason) => {
                // A deliberate Disconnect already cleared the session.
                if self.online.is_some() {
                    self.end_session(Some(reason.unwrap_or_else(|| "You left the server.".into())));
                }
            }
            E::Control { tag, result } => self.on_control(tag, result),
            E::History { room, lines } => {
                if room != self.snap().current_room {
                    return;
                }
                match lines {
                    Ok(lines) => {
                        // Saved lines first, then anything that arrived while waiting.
                        let live = std::mem::take(&mut self.local.chat);
                        self.history_note = lines.is_empty().then(|| "No saved messages in this room.".to_string());
                        for line in lines.into_iter().chain(live) {
                            self.local.push_chat(line);
                        }
                    }
                    Err(note) => self.history_note = Some(note),
                }
            }
            E::Chat { author, text } => {
                self.local.push_chat(model::ChatLine { author, time: net::now_clock(), text });
            }
            E::ChatSent { room, text, saved } => {
                self.chat_pending = None;
                if room == self.snap().current_room {
                    if self.room_drafts.get(&room).is_some_and(|d| d.trim() == text.trim()) {
                        self.room_drafts.remove(&room);
                    }
                    self.local.push_chat(model::ChatLine { author: self.my_name(), time: net::now_clock(), text });
                }
                if !saved {
                    self.toast("Message sent, but not saved.", "The server could not add it to the room history.", true);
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
                self.audio_note = None;
            }
            E::Microphone(result) => {
                self.mic_pending = false;
                match result {
                    Ok(Some(_)) => self.local.mic_on = true,
                    Ok(None) => self.local.mic_on = false,
                    Err(e) => {
                        self.local.mic_on = false;
                        self.audio_note = Some(format!("Microphone unavailable. {e}"));
                    }
                }
            }
            E::AudioUnavailable(e) => {
                self.playback = None;
                self.local.mic_on = false;
                self.mic_pending = false;
                self.audio_note = Some(format!("Voice unavailable. {e}"));
            }
        }
    }

    fn on_control(&mut self, tag: net::Tag, result: Result<(model::Snapshot, bool), net::ControlError>) {
        use net::Tag;
        let (snapshot, confirmed) = match result {
            Ok(ok) => ok,
            Err(err) => {
                let code = match err {
                    net::ControlError::Code(c) => c,
                    net::ControlError::Transport(t) => {
                        if tag != Tag::Refresh {
                            self.toast("The server did not answer.", t, true);
                        }
                        return;
                    }
                };
                match tag {
                    Tag::Join { .. } if code == "wrong_password" && self.password.is_some() => {
                        let (t, h) = model::error_text(&code);
                        if let Some(p) = &mut self.password {
                            p.error = Some(format!("{t} {h}"));
                            p.text.clear();
                        }
                    }
                    Tag::Identify => {
                        // The session asks for the plain list by itself.
                        let (t, h) = model::error_text(&code);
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
                    self.local.mic_on = false;
                }
                let name = model::room_name(&next, room).to_owned();
                let how = if listener { " as listener" } else { "" };
                let hint = if listener { "Your mic stays off here." } else { "" };
                self.toast(format!("Joined {name}{how}."), hint, false);
            }
            Tag::Move { name, room } => {
                let to = model::room_name(&next, room).to_owned();
                self.toast(format!("Moved {name} to {to}."), "", false);
            }
            Tag::Kick { name } => self.toast(format!("{name} was disconnected."), "", false),
            Tag::Delete { name } => self.toast(format!("Deleted {name}."), "", false),
            Tag::Refresh | Tag::Identify => {}
        }
        if self.popover.is_some_and(|p| matches!(p, Popover::Member { id, .. } if model::member_name(&next, id).is_none())) {
            self.close_popover();
        }
        self.sync_voice_settings();
    }

    /// Apply mute, deafen and per-person volume to the live voice session.
    fn sync_voice_settings(&self) {
        let Some(s) = &self.online else { return };
        let v = s.voice();
        v.set_deafened(!self.local.sound_on);
        for m in model::server_members(self.snap(), "") {
            if m.is_self {
                continue;
            }
            let vol = if self.local.locally_muted.contains(&m.id) { 0 } else { self.local.volume_of(m.id).min(100) };
            v.set_participant_volume(m.id, vol);
        }
    }

    /// Whether your voice goes out this frame. Push to talk listens to F8
    /// while the window is focused; voice activity sends while the mic is on.
    fn sync_capture(&mut self, ctx: &egui::Context) {
        let Some(s) = &self.online else { return };
        let held = ctx.input(|i| i.focused && !i.viewport().minimized.unwrap_or(false) && i.key_down(egui::Key::F8));
        self.local.ptt_down = held;
        let pressed = self.talk_mode == TalkMode::VoiceActivity || held;
        let open = self.live && self.local.mic_on && !self.mic_pending && !self.listener && self.room_allows_talk() && pressed;
        s.voice().set_muted(!open);
    }

    fn toggle_mic(&mut self) {
        let Some(s) = &self.online else { return };
        let want = !self.local.mic_on || self.listener;
        self.listener = false;
        if want == self.local.mic_on {
            return;
        }
        // Opening or closing the capture device is reported back as an event.
        if s.voice().set_microphone(want) {
            self.mic_pending = true;
            s.voice().set_muted(true);
            self.audio_note = None;
        }
    }

    fn snap(&self) -> &model::Snapshot {
        &self.server.snapshot
    }

    fn my_name(&self) -> String {
        model::member_name(self.snap(), self.snap().member_id).map_or("You".into(), |(n, _)| n.to_owned())
    }

    fn open(&mut self, p: Popover) {
        // A second click on the same thing closes it, like a toggle.
        let same = match (self.popover, p) {
            (Some(Popover::Member { id: a, .. }), Popover::Member { id: b, .. }) => a == b,
            (Some(Popover::Room { id: a, .. }), Popover::Room { id: b, .. }) => a == b,
            (Some(Popover::Server { .. }), Popover::Server { .. }) => true,
            (Some(Popover::Devices { .. }), Popover::Devices { .. }) => true,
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
        self.toasts.push(Toast { title: title.into(), hint: hint.into(), error, until });
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
    }

    fn error_toast(&mut self, code: &str) {
        let (t, h) = model::error_text(code);
        self.toast(t, h, true);
    }

    fn begin_join(&mut self, room: RoomId, listener: bool) {
        self.close_popover();
        let locked = self.snap().rooms.iter().any(|r| r.id == room && r.locked);
        if locked {
            self.password = Some(PasswordPrompt { room, text: String::new(), show: false, listener, error: None });
        } else {
            self.pending.push(Action::Join { room, password: String::new(), listener });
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
                Action::Join { room, password, listener } => {
                    let r = self.server.join(room, &password);
                    match r {
                        Ok(()) => {
                            self.password = None;
                            self.listener = listener;
                            if listener {
                                self.local.mic_on = false;
                            }
                            let name = model::room_name(self.snap(), room).to_owned();
                            let how = if listener { " as listener" } else { "" };
                            let hint = if listener { "Your mic stays off here." } else { "" };
                            self.toast(format!("Joined {name}{how}."), hint, false);
                        }
                        Err("wrong_password") if self.password.is_some() => {
                            let (t, h) = model::error_text("wrong_password");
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
                    let name = model::member_name(self.snap(), member).map(|(n, _)| n.to_owned()).unwrap_or_default();
                    self.server.move_member(member, room).map(|()| {
                        let to = model::room_name(&self.server.snapshot, room).to_owned();
                        self.toast(format!("Moved {name} to {to}."), "", false);
                    })
                }
                Action::Kick(member) => {
                    let name = model::member_name(self.snap(), member).map(|(n, _)| n.to_owned()).unwrap_or_default();
                    self.server.kick(member).map(|()| self.toast(format!("{name} was disconnected."), "", false))
                }
                Action::DeleteRoom(room) => {
                    let name = model::room_name(self.snap(), room).to_owned();
                    self.server.delete_room(room).map(|()| self.toast(format!("Deleted {name}."), "", false))
                }
                Action::Disconnect => {
                    self.connected = false;
                    self.local.speaking.clear();
                    Ok(())
                }
                Action::Reconnect => {
                    self.connected = true;
                    self.toast(format!("Connected to {SERVER_NAME}."), "", false);
                    Ok(())
                }
                Action::ExitDemo => {
                    self.leave_demo();
                    return;
                }
                Action::CopyInvite => {
                    // Clipboard output is applied by eframe at the end of the frame.
                    self.toast("Invite copied.", "Send it to a friend on the same network.", false);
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
        let name_of = |s: &Self, id| model::member_name(s.snap(), id).map(|(n, _)| n.to_owned()).unwrap_or_default();
        let (tag, request) = match action {
            Action::Join { room, password, listener } => (Tag::Join { room, listener }, Request::Join { room, password }),
            Action::Move { member, room } => (Tag::Move { name: name_of(self, member), room }, Request::Move { member, room }),
            Action::Kick(member) => (Tag::Kick { name: name_of(self, member) }, Request::Kick { member }),
            Action::DeleteRoom(room) => {
                (Tag::Delete { name: model::room_name(self.snap(), room).to_owned() }, Request::Delete { room })
            }
            Action::Disconnect => {
                self.end_session(None);
                return;
            }
            Action::Reconnect => {
                self.disconnected = None;
                if let (Some(form), Some(ctx)) = (self.last_form.clone(), self.ctx.clone()) {
                    self.connect_with(form, &ctx);
                }
                return;
            }
            Action::CopyInvite => {
                self.toast("Address copied.", "Friends also need the server password and, for a private server, its certificate or invitation.", false);
                return;
            }
            Action::ExitDemo => return,
        };
        let sent = self.online.as_ref().is_some_and(|s| s.control(tag, request));
        if !sent {
            self.error_toast("busy");
        }
    }

    // ---- main window --------------------------------------------------

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            ui.label(RichText::new("Club Voice").strong().color(ACCENT));
            ui.add_space(8.0);
            if !self.in_server() {
                ui.label(RichText::new("No server").color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let _ = ui.add_enabled(false, egui::Button::new("Settings")).on_disabled_hover_text(NOT_IN_BUILD);
                    ui.label(RichText::new("Not connected").color(MUTED));
                    dot(ui, DIM);
                });
                return;
            }
            let label = if self.demo {
                pill(ui, "DEMO", ACCENT).on_hover_text("Made-up club with test people. Exit it from the server menu.");
                RichText::new(format!("{SERVER_NAME}   LAN · {SERVER_ADDR}")).color(TEXT)
            } else {
                RichText::new(self.server_title()).color(TEXT)
            };
            let resp = ui.button(label).on_hover_text("Server: invite, saved servers, disconnect");
            if resp.clicked() {
                self.open(Popover::Server { anchor: resp.rect.left_bottom() + Vec2::new(0.0, 4.0) });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let _ = ui.add_enabled(false, egui::Button::new("Settings")).on_disabled_hover_text(NOT_IN_BUILD);
                let narrow = ui.ctx().content_rect().width() < MEMBERS_MIN_WINDOW;
                let members = egui::Button::new("Members").selected(self.show_members && !narrow);
                let resp = ui
                    .add_enabled(!narrow, members)
                    .on_hover_text("Show or hide everyone on the server")
                    .on_disabled_hover_text("Make the window wider to see the member list");
                if resp.clicked() {
                    self.show_members = !self.show_members;
                }
                let (text, color) = if self.connected { ("Connected", SPEAKING) } else { ("Disconnected", OFF) };
                ui.label(RichText::new(text).color(color));
                dot(ui, color);
                ui.add_space(12.0);
                if self.demo {
                    ui.label(RichText::new(format!("Demo role: {}", role_name(self.snap().role))).small().color(DIM))
                        .on_hover_text("Pick another role on the start screen: exit the demo from the server menu");
                } else {
                    ui.label(RichText::new(format!("Your role: {}", role_name(self.snap().role))).small().color(DIM))
                        .on_hover_text("Given by the server owner");
                }
            });
        });
    }

    fn tree(&mut self, ui: &mut egui::Ui) {
        if !self.in_server() {
            ui.label(RichText::new("ROOMS").small().strong().color(MUTED));
            ui.add_space(8.0);
            ui.label(RichText::new("Connect to a server to see its rooms and who is in them.").color(DIM));
            return;
        }
        ui.label(RichText::new(self.server_title().to_uppercase()).small().strong().color(MUTED));
        if self.live && self.snap().rooms.is_empty() {
            ui.label(RichText::new("Loading rooms...").color(DIM));
        }
        ui.add_space(4.0);
        let rows = model::tree_rows(self.snap(), &self.local.collapsed);
        let mut toggle = None;
        let mut open = None;
        let mut join = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (i, row) in rows.iter().enumerate() {
                // Rooms read as groups: a hairline and a little air before each
                // top-level room, a faint guide line along each room's people.
                let is_room = matches!(row.kind, RowKind::Room { .. });
                if is_room && row.depth == 0 && i > 0 {
                    ui.add_space(5.0);
                    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, LINE));
                    ui.add_space(4.0);
                } else if is_room && i > 0 {
                    ui.add_space(2.0);
                }
                let row_resp = ui.horizontal(|ui| {
                    ui.set_min_height(26.0);
                    ui.add_space(row.depth as f32 * 16.0);
                    match &row.kind {
                        RowKind::Room { id, locked, entry_restricted, voice_restricted, member_count, collapsed, current } => {
                            let (rect, resp) = ui.allocate_exact_size(Vec2::new(14.0, 26.0), Sense::click());
                            chevron(ui, rect.center(), *collapsed);
                            if resp.on_hover_text(if *collapsed { "Expand" } else { "Collapse" }).clicked() {
                                toggle = Some(*id);
                            }
                            let mut text = RichText::new(&row.label).color(if *current { TEXT } else { MUTED });
                            if *current {
                                text = text.strong();
                            }
                            let fill = if *current { ACTIVE_ROW } else { Color32::TRANSPARENT };
                            let resp = ui
                                .add(egui::Button::new(text).fill(fill).frame(*current))
                                .on_hover_text("Double-click to join. Right-click for options.");
                            if resp.double_clicked() {
                                join = Some(*id);
                            } else if resp.secondary_clicked() {
                                let at = resp.interact_pointer_pos().unwrap_or(resp.rect.right_top());
                                open = Some(Popover::Room { id: *id, anchor: at });
                            }
                            if *locked {
                                pill(ui, "Password", ACCENT).on_hover_text("Asks for a password to join");
                            }
                            if *entry_restricted {
                                pill(ui, "Managers", MUTED).on_hover_text("Only room managers can enter");
                            } else if *voice_restricted {
                                pill(ui, "Listen only", MUTED).on_hover_text("Only room managers can talk here");
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let more = ui
                                    .add(egui::Button::new(RichText::new("...").color(MUTED)).frame(false))
                                    .on_hover_text("Room options");
                                if more.clicked() {
                                    open = Some(Popover::Room { id: *id, anchor: more.rect.right_bottom() });
                                }
                                ui.label(RichText::new(member_count.to_string()).small().color(MUTED));
                            });
                        }
                        RowKind::Member { id, role, is_self, .. } => {
                            let speaking = self.local.speaking.contains(id);
                            avatar(ui, &row.label, speaking, 20.0);
                            let mut name = RichText::new(&row.label).color(if speaking { Color32::WHITE } else { TEXT });
                            if speaking {
                                name = name.strong();
                            }
                            let selected = self.local.selected == Some(*id);
                            let mut button = egui::Button::new(name).frame(selected);
                            if selected {
                                button = button.fill(HOVER);
                            }
                            let resp = ui.add(button);
                            if !*is_self && (resp.clicked() || resp.secondary_clicked()) {
                                open = Some(Popover::Member { id: *id, anchor: resp.rect.right_top() + Vec2::new(8.0, 0.0), moving: false });
                            }
                            if *is_self {
                                ui.label(RichText::new("you").small().color(MUTED));
                            } else {
                                let _ = resp.on_hover_text("Click for volume and options");
                            }
                            if let Some(badge) = role.badge() {
                                ui.label(RichText::new(badge).small().color(MUTED));
                            }
                            let vol = self.local.volume_of(*id);
                            if vol != 100 {
                                ui.label(RichText::new(format!("{vol}%")).small().color(ACCENT));
                            }
                            if self.local.locally_muted.contains(id) {
                                ui.label(RichText::new("muted for you").small().color(OFF));
                            }
                        }
                    }
                });
                if !is_room {
                    let x = row_resp.response.rect.left() + (row.depth as f32 - 1.0) * 16.0 + 7.0;
                    let y = row_resp.response.rect.y_range();
                    ui.painter().vline(x, y, Stroke::new(1.0, LINE));
                }
            }
        });
        if let Some(id) = toggle {
            self.local.toggle_collapsed(id);
        }
        if let Some(p) = open {
            self.open(p);
        }
        if let Some(room) = join {
            let blocked = self.snap().rooms.iter().find(|r| r.id == room).and_then(|r| model::join_blocker(self.snap(), r, None));
            match blocked {
                Some(reason) if room != self.snap().current_room => self.toast(reason, "", true),
                Some(_) => {}
                None => self.begin_join(room, false),
            }
        }
    }

    fn start_screen(&mut self, ui: &mut egui::Ui) {
        ui.add_space((ui.available_height() / 2.0 - 230.0).max(16.0));
        ui.vertical_centered(|ui| {
            ui.set_max_width(420.0);
            popup_frame().inner_margin(egui::Margin::same(20)).show(ui, |ui| {
                ui.set_width(380.0);
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| self.start_form(ui));
            });
        });
    }

    fn start_form(&mut self, ui: &mut egui::Ui) {
        {
            {
                ui.label(RichText::new("Welcome to Club Voice").strong().size(20.0));
                ui.add_space(10.0);
                ui.label(RichText::new("CONNECT TO A SERVER").small().strong().color(DIM));
                ui.add_space(2.0);
                let connecting = self.online.is_some() && !self.live;
                ui.add_enabled_ui(!connecting, |ui| {
                    ui.label(RichText::new("Server address").color(MUTED));
                    ui.add(egui::TextEdit::singleline(&mut self.address).hint_text("192.168.1.20:40772").desired_width(f32::INFINITY));
                    ui.label(RichText::new("Your name").color(MUTED));
                    ui.add(egui::TextEdit::singleline(&mut self.nickname).hint_text("How others see you").desired_width(f32::INFINITY));
                    ui.label(RichText::new("Server password").color(MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.server_password)
                            .password(true)
                            .hint_text("From the server owner")
                            .desired_width(f32::INFINITY),
                    );
                    ui.label(RichText::new("Certificate or invitation (private server)").color(MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.certificate_path)
                            .hint_text("Drop club-voice.der or a .cvjoin file here")
                            .desired_width(f32::INFINITY),
                    )
                    .on_hover_text("A private server proves who it is with this file. Leave empty for a hosted server with a public certificate.");
                });
                ui.add_space(6.0);
                let blocker = if connecting {
                    Some("Connecting...")
                } else if self.address.trim().is_empty() && self.certificate_path.trim().is_empty() {
                    Some("Enter the server address")
                } else if !net::name_ok(self.nickname.trim()) {
                    Some("Enter your name (up to 48 bytes)")
                } else if !net::password_ok(&self.server_password) {
                    Some("The server password has 16 to 128 characters")
                } else {
                    None
                };
                ui.horizontal(|ui| {
                    let label = if connecting { "Connecting..." } else { "Connect" };
                    let connect = egui::Button::new(RichText::new(label).strong().color(BAR)).fill(ACCENT).min_size(Vec2::new(110.0, 32.0));
                    let resp = ui.add_enabled(blocker.is_none(), connect);
                    let resp = match blocker {
                        Some(b) => resp.on_disabled_hover_text(b),
                        None => resp,
                    };
                    if resp.clicked() {
                        let ctx = ui.ctx().clone();
                        self.start_connect(&ctx);
                    }
                    if connecting && ui.button("Cancel").clicked() {
                        self.online = None;
                    }
                });
                if let Some(err) = &self.join_error {
                    ui.label(RichText::new(err).color(OFF));
                } else {
                    ui.label(RichText::new("The server checks its certificate before your password is sent.").small().color(DIM));
                }
                section(ui, "Or look around first");
                ui.label(
                    RichText::new("The demo is a made-up club with test people in rooms. Try the menus, passwords and moderation. Nothing leaves your PC.")
                        .color(MUTED),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("See the demo as");
                    let roles = [Role::Member, Role::RoomManager, Role::Moderator, Role::Owner];
                    egui::ComboBox::from_id_salt("cv-demo-role").selected_text(role_name(self.demo_role)).show_ui(ui, |ui| {
                        for r in roles {
                            ui.selectable_value(&mut self.demo_role, r, role_name(r));
                        }
                    });
                });
                ui.add_space(8.0);
                if primary(ui, "Open demo").clicked() {
                    self.enter_demo();
                }
            }
        }
    }

    fn center(&mut self, ui: &mut egui::Ui) {
        if let Some(reason) = self.disconnected.clone() {
            ui.add_space(ui.available_height() / 3.0);
            ui.vertical_centered(|ui| {
                ui.heading(format!("Disconnected from {}", self.address.trim()));
                if !reason.is_empty() {
                    ui.label(RichText::new(reason).color(MUTED));
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.add_space((ui.available_width() - 220.0).max(0.0) / 2.0);
                    if primary(ui, "Reconnect").clicked() {
                        self.pending.push(Action::Reconnect);
                    }
                    if ui.button("Back to start").clicked() {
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
                ui.heading(format!("Disconnected from {}", self.server_title()));
                ui.label(RichText::new("You left the server. Nobody can hear you.").color(MUTED));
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
        let room = self.snap().rooms.iter().find(|r| r.id == self.snap().current_room).cloned();
        ui.horizontal(|ui| {
            ui.heading(model::room_name(self.snap(), self.snap().current_room));
            if let Some(room) = &room {
                ui.label(RichText::new(people(room.members.len())).color(MUTED));
                if !model::can_talk(room, self.snap().role) {
                    ui.label(RichText::new("Listen only").color(MUTED));
                } else if self.listener {
                    ui.label(RichText::new("Listening").color(MUTED));
                } else {
                    ui.label(RichText::new("You can talk").color(SPEAKING));
                }
            }
        });
        ui.separator();
        let input_h = 44.0;
        let log_h = (ui.available_height() - input_h).max(0.0);
        egui::ScrollArea::vertical()
            .max_height(log_h)
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if let Some(note) = &self.history_note {
                    ui.label(RichText::new(note).color(DIM));
                } else if self.local.chat.is_empty() {
                    ui.label(RichText::new("No messages in this room yet.").color(MUTED));
                }
                for line in &self.local.chat {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&line.author).strong().color(TEXT));
                        ui.label(RichText::new(&line.time).small().color(MUTED));
                    });
                    ui.label(RichText::new(&line.text).color(TEXT));
                    ui.add_space(8.0);
                }
            });
        let current = self.snap().current_room;
        let waiting = self.chat_pending == Some(current);
        let draft = self.room_drafts.entry(current).or_default();
        let hint = if waiting { "Sending..." } else { "Message this room" };
        let resp = ui.add_enabled(
            !waiting,
            egui::TextEdit::singleline(draft).hint_text(hint).desired_width(f32::INFINITY).min_size(Vec2::new(0.0, 36.0)),
        );
        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !draft.trim().is_empty() {
            if self.live {
                // The draft stays until the server confirms the line.
                let text = draft.trim().to_string();
                let sent = self.online.as_ref().is_some_and(|s| s.chat(current, text.clone(), self.chat_confirmed));
                if !sent {
                    self.error_toast("busy");
                } else if self.chat_confirmed {
                    self.chat_pending = Some(current);
                } else {
                    // Older servers do not confirm; show the line as sent.
                    self.room_drafts.remove(&current);
                    self.local.push_chat(model::ChatLine { author: self.my_name(), time: net::now_clock(), text });
                }
            } else {
                let text = std::mem::take(draft);
                self.local.push_chat(model::ChatLine { author: self.my_name(), time: "now".into(), text });
            }
            resp.request_focus();
        }
    }

    /// Room chat first, then one tab per private conversation.
    fn chat_tabs(&mut self, ui: &mut egui::Ui) {
        if self.dms.open.is_empty() {
            return;
        }
        let mut select = None;
        let mut close = None;
        ui.horizontal_wrapped(|ui| {
            let room = format!("# {}", model::room_name(self.snap(), self.snap().current_room));
            if ui.add(egui::Button::new(room).selected(self.chat_tab.is_none())).on_hover_text("Room chat").clicked() {
                select = Some(None);
            }
            for &id in &self.dms.open {
                let name = model::member_name(self.snap(), id).map_or("Offline".to_string(), |(n, _)| n.to_owned());
                let unread = self.dms.unread.contains(&id);
                let mut text = RichText::new(&name);
                if unread {
                    text = text.strong().color(ACCENT);
                }
                let tab = ui.add(egui::Button::new(text).selected(self.chat_tab == Some(id)));
                if tab.on_hover_text(if unread { "New private message" } else { "Private conversation" }).clicked() {
                    select = Some(Some(id));
                }
                let x = ui.add(egui::Button::new(RichText::new("x").small().color(MUTED)).frame(false)).on_hover_text(format!("Close the conversation with {name}"));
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
        let room = self.snap().rooms.iter().find(|r| r.members.iter().any(|m| m.id == id)).map(|r| r.name.clone());
        ui.horizontal(|ui| {
            match &who {
                Some((name, _)) => ui.heading(name),
                None => ui.heading("Offline"),
            };
            if let Some((_, role)) = who {
                let mut sub = role_name(role).to_string();
                if let Some(room) = &room {
                    sub = format!("{sub} · in {room}");
                }
                ui.label(RichText::new(sub).color(MUTED));
            }
            ui.label(RichText::new("Private").color(ACCENT)).on_hover_text("Only you and this person see these messages");
        });
        ui.separator();
        let input_h = 44.0;
        let log_h = (ui.available_height() - input_h).max(0.0);
        egui::ScrollArea::vertical()
            .id_salt(("dm", id))
            .max_height(log_h)
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                let lines = self.dms.lines(id);
                if lines.is_empty() {
                    let name = who.as_ref().map_or("them", |(n, _)| n.as_str());
                    ui.label(RichText::new(format!("This is the start of your private conversation with {name}.")).color(MUTED));
                    ui.label(RichText::new("Demo: messages stay in this window. The v5 server has no private messages yet.").small().color(DIM));
                }
                for line in lines {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&line.author).strong().color(TEXT));
                        ui.label(RichText::new(&line.time).small().color(MUTED));
                    });
                    ui.label(RichText::new(&line.text).color(TEXT));
                    ui.add_space(8.0);
                }
            });
        let online = who.is_some();
        let hint = match &who {
            Some((n, _)) => format!("Message {n}"),
            None => "They left the server. You cannot message them now.".to_string(),
        };
        let draft = self.dm_drafts.entry(id).or_default();
        let resp = ui.add_enabled(online, egui::TextEdit::singleline(draft).hint_text(hint).desired_width(f32::INFINITY).min_size(Vec2::new(0.0, 36.0)));
        if online && resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !draft.trim().is_empty() {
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
            ui.label(RichText::new(format!("MEMBERS · {}", all.len())).small().strong().color(MUTED));
        });
        ui.add_space(4.0);
        ui.add(egui::TextEdit::singleline(&mut self.member_filter).hint_text("Find a person").desired_width(f32::INFINITY));
        ui.add_space(6.0);
        let list = model::server_members(self.snap(), &self.member_filter);
        let mut open = None;
        let mut message = None;
        egui::ScrollArea::vertical().id_salt("members").auto_shrink([false, false]).show(ui, |ui| {
            if list.is_empty() {
                ui.label(RichText::new("Nobody with that name.").color(DIM));
            }
            let mut group = None;
            for m in &list {
                let rank = model::role_rank(m.role);
                if group != Some(rank) {
                    group = Some(rank);
                    let title = match rank {
                        0 => "OWNER",
                        1 => "MODERATORS",
                        2 => "ROOM MANAGERS",
                        _ => "MEMBERS",
                    };
                    let n = list.iter().filter(|x| model::role_rank(x.role) == rank).count();
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("{title} · {n}")).small().strong().color(DIM));
                }
                let speaking = self.local.speaking.contains(&m.id);
                let selected = self.local.selected == Some(m.id) || self.chat_tab == Some(m.id);
                let unread = self.dms.unread.contains(&m.id);
                let w = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 40.0), Sense::click());
                if selected {
                    ui.painter().rect_filled(rect, CornerRadius::same(6), HOVER);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, CornerRadius::same(6), RAISED);
                }
                let c = egui::pos2(rect.left() + 18.0, rect.center().y);
                ui.painter().circle_filled(c, 13.0, HOVER);
                if speaking {
                    ui.painter().circle_stroke(c, 14.0, Stroke::new(2.0, SPEAKING));
                }
                let initial: String = m.name.chars().take(1).collect();
                ui.painter().text(c, Align2::CENTER_CENTER, initial, FontId::proportional(13.0), TEXT);
                let name_color = if speaking { Color32::WHITE } else { TEXT };
                let name = if m.is_self { format!("{} (you)", m.name) } else { m.name.clone() };
                ui.painter().text(rect.left_top() + Vec2::new(38.0, 4.0), Align2::LEFT_TOP, name, FontId::proportional(14.0), name_color);
                let room = format!("in {}", model::room_name(self.snap(), m.room));
                ui.painter().text(rect.left_top() + Vec2::new(38.0, 22.0), Align2::LEFT_TOP, room, FontId::proportional(11.5), MUTED);
                if unread {
                    ui.painter().circle_filled(egui::pos2(rect.right() - 12.0, rect.center().y), 4.0, ACCENT);
                }
                if m.is_self {
                    continue;
                }
                let tip = if unread { "New private message. Double-click to read it." } else if self.live { "Click for volume and options" } else { "Click for options. Double-click to send a message." };
                let resp = resp.on_hover_text(tip);
                if resp.double_clicked() && !self.live {
                    message = Some(m.id);
                } else if resp.clicked() || resp.secondary_clicked() {
                    let anchor = rect.left_top() - Vec2::new(MENU_WIDTH + 24.0 + 8.0, 0.0);
                    open = Some(Popover::Member { id: m.id, anchor, moving: false });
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
                let me = if self.in_server() { self.my_name() } else { "You".to_string() };
                ui.label(RichText::new(me).strong());
                // One source of truth for talking: the room's voice rule, then
                // listener mode, then the mic switch.
                let room_allows = self.room_allows_talk();
                let status = if !on_server {
                    "Not connected"
                } else if self.live && self.audio_note.is_some() {
                    "Voice unavailable"
                } else if self.live && self.playback.is_none() {
                    "Starting voice..."
                } else if !room_allows {
                    "Listen only"
                } else if self.listener {
                    "Listening"
                } else {
                    "Voice connected"
                };
                let status = ui.label(RichText::new(status).small().color(MUTED));
                if let Some(note) = &self.audio_note {
                    status.on_hover_text(note);
                } else if let Some(out) = &self.playback {
                    status.on_hover_text(format!("Playing through {out}"));
                }
                ui.add_space(24.0);
                let talking = room_allows && !self.listener && self.local.mic_on;
                let mic = if self.mic_pending { "Mic..." } else if talking { "Mic on" } else { "Mic off" };
                let mic_color = if talking { TEXT } else { OFF };
                let button = egui::Button::new(RichText::new(mic).color(mic_color)).min_size(Vec2::new(80.0, 36.0));
                let resp = ui
                    .add_enabled(room_allows, button)
                    .on_disabled_hover_text("Only room managers can talk in this room");
                let resp = if self.listener {
                    resp.on_hover_text("You joined as listener. Turning the mic on makes you a speaker.")
                } else {
                    resp
                };
                if resp.clicked() {
                    if self.live {
                        self.toggle_mic();
                    } else if self.listener {
                        self.listener = false;
                        self.local.mic_on = true;
                    } else {
                        self.local.mic_on = !self.local.mic_on;
                    }
                }
                let sound = if self.local.sound_on { "Sound on" } else { "Sound off" };
                let sound_color = if self.local.sound_on { TEXT } else { OFF };
                if ui.add(egui::Button::new(RichText::new(sound).color(sound_color)).min_size(Vec2::new(80.0, 36.0))).clicked() {
                    self.local.sound_on = !self.local.sound_on;
                    self.sync_voice_settings();
                }
                let mode = match self.talk_mode {
                    TalkMode::PushToTalk if self.local.ptt_down => "Push to talk · talking".to_string(),
                    TalkMode::PushToTalk if self.live => "Push to talk · hold F8".to_string(),
                    TalkMode::PushToTalk => "Push to talk · Mouse 4".to_string(),
                    TalkMode::VoiceActivity => "Voice activity".to_string(),
                };
                ui.label(RichText::new(mode).color(ACCENT));
                let dev = ui.add(egui::Button::new("Devices").min_size(Vec2::new(80.0, 36.0)));
                if dev.clicked() {
                    self.open(Popover::Devices { anchor: dev.rect.left_top() - Vec2::new(0.0, 6.0) });
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let in_lobby = !self.in_server() || self.snap().current_room == LOBBY;
                    let leave = egui::Button::new(RichText::new("Leave room").color(Color32::WHITE).strong())
                        .fill(DANGER)
                        .min_size(Vec2::new(110.0, 36.0));
                    let resp = ui.add_enabled(!in_lobby, leave).on_disabled_hover_text("You are in the Lobby");
                    if resp.on_hover_text("Go back to the Lobby").clicked() {
                        self.pending.push(Action::Join { room: LOBBY, password: String::new(), listener: false });
                    }
                });
            });
        });
    }

    // ---- popovers -----------------------------------------------------

    fn popovers(&mut self, ctx: &egui::Context) {
        let Some(p) = self.popover else { return };
        let (anchor, pivot) = match p {
            Popover::Member { anchor, .. } | Popover::Room { anchor, .. } | Popover::Server { anchor } => (anchor, Align2::LEFT_TOP),
            Popover::Devices { anchor } => (anchor, Align2::LEFT_BOTTOM),
        };
        // A combo box list is its own popup. If one was open when this frame
        // began, the click belongs to it and must not close the menu.
        let list_was_open = egui::Popup::is_any_open(ctx);
        let resp = egui::Area::new(egui::Id::unique("cv-popover"))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor)
            .pivot(pivot)
            .constrain(true)
            .show(ctx, |ui| {
                popup_frame().show(ui, |ui| {
                    ui.set_width(MENU_WIDTH);
                    match p {
                        Popover::Member { id, moving, .. } => self.member_menu(ui, id, moving),
                        Popover::Room { id, .. } => self.room_menu(ui, id),
                        Popover::Server { .. } => self.server_menu(ui),
                        Popover::Devices { .. } => self.devices_menu(ui),
                    }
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
        let Some((name, role)) = model::member_name(self.snap(), id).map(|(n, r)| (n.to_owned(), r)) else {
            self.close_popover();
            return;
        };
        ui.horizontal(|ui| {
            avatar(ui, &name, self.local.speaking.contains(&id), 32.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(&name).strong().size(15.0));
                let room = self.snap().rooms.iter().find(|r| r.members.iter().any(|m| m.id == id)).map(|r| r.name.clone());
                let mut sub = role_name(role).to_string();
                if let Some(room) = room {
                    sub = format!("{sub} · in {room}");
                }
                ui.label(RichText::new(sub).small().color(MUTED));
            });
        });
        ui.add_space(4.0);
        let no_dm = self.live.then_some("This server has no private messages yet");
        if menu_item(ui, "Send message", Some(&format!("Private: only you and {name} see it")), no_dm, false) {
            self.pending_dm = Some(id);
        }
        section(ui, "Only for you");
        // The live voice engine plays people at up to 100%.
        let max_vol = if self.live { 100 } else { 200 };
        let mut vol = (self.local.volume_of(id) as u32).min(max_vol);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Volume").color(TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(format!("{vol}%")).color(if vol == 100 { MUTED } else { ACCENT }));
            });
        });
        ui.spacing_mut().slider_width = MENU_WIDTH - 8.0;
        if ui.add(egui::Slider::new(&mut vol, 0..=max_vol).show_value(false)).changed() {
            self.local.set_volume(id, vol as u8);
            self.sync_voice_settings();
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Changes how loud {name} is for you only.")).small().color(DIM));
        });
        if menu_item(ui, "Reset to 100%", None, (vol == 100).then_some("Already at 100%"), false) {
            self.local.set_volume(id, 100);
            self.sync_voice_settings();
        }
        let mut muted = self.local.locally_muted.contains(&id);
        if toggle_row(ui, &format!("Don't hear {name}"), "They are not told and can still hear you.", &mut muted) {
            if muted {
                self.local.locally_muted.insert(id);
            } else {
                self.local.locally_muted.remove(&id);
            }
            self.sync_voice_settings();
        }

        let viewer = self.snap().role;
        if !viewer.moderates() {
            return;
        }
        section(ui, "Moderation");
        let blocked = (!model::can_moderate(viewer, role)).then_some(match role {
            Role::Owner => "Nobody can move or disconnect the owner",
            _ => "Moderators can act only on members and room managers",
        });
        let label = if moving { "Move to room (choose below)" } else { "Move to room..." };
        if menu_item(ui, label, Some("Pick the room to put them in"), blocked, false) {
            self.popover = Some(match self.popover {
                Some(Popover::Member { id, anchor, moving }) => Popover::Member { id, anchor, moving: !moving },
                other => other.unwrap_or(Popover::Member { id, anchor: Pos2::ZERO, moving: true }),
            });
        }
        if moving && blocked.is_none() {
            let rows: Vec<(RoomId, String, Option<&'static str>)> = self
                .snap()
                .rooms
                .iter()
                .map(|r| {
                    let reason = if r.members.iter().any(|m| m.id == id) {
                        Some("Already there")
                    } else if !model::can_enter(r, role) {
                        Some("Only room managers can enter")
                    } else {
                        None
                    };
                    (r.id, r.name.clone(), reason)
                })
                .collect();
            egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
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
        if menu_item(ui, "Disconnect from server...", Some("Asks first. They can reconnect."), blocked, true) {
            self.confirm = Some(Confirm::Kick { member: id, name });
            self.close_popover();
        }
    }

    fn room_menu(&mut self, ui: &mut egui::Ui, id: RoomId) {
        let Some(room) = self.snap().rooms.iter().find(|r| r.id == id).cloned() else {
            self.close_popover();
            return;
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(&room.name).strong().size(15.0));
            if room.locked {
                pill(ui, "Password", ACCENT);
            }
            if room.access.manager_entry {
                pill(ui, "Managers", MUTED);
            } else if room.access.manager_voice {
                pill(ui, "Listen only", MUTED);
            }
        });
        ui.label(RichText::new(people(room.members.len())).small().color(MUTED));
        ui.add_space(4.0);
        let blocker = model::join_blocker(self.snap(), &room, None);
        let join_label = if room.locked { "Join..." } else { "Join" };
        let join_hint = if room.locked { "Asks for the room password" } else { "Talk and listen here" };
        if menu_item(ui, join_label, Some(join_hint), blocker, false) {
            self.begin_join(id, false);
        }
        if menu_item(ui, "Join as listener", Some("Your mic stays off in this room"), blocker, false) {
            self.begin_join(id, true);
        }

        let viewer = self.snap().role;
        if !viewer.manages_rooms() {
            return;
        }
        section(ui, "Manage room");
        let _ = menu_item(ui, "Create subroom...", None, Some(NOT_IN_BUILD), false);
        let _ = menu_item(ui, "Rename and access...", None, Some(NOT_IN_BUILD), false);
        let _ = menu_item(ui, "Change password...", None, Some(NOT_IN_BUILD), false);
        let delete_blocked = if viewer != Role::Owner {
            Some("Only the owner can delete rooms")
        } else if model::is_builtin_room(id) {
            Some("Built-in room: Lobby, Team A and Team B always stay")
        } else if self.snap().rooms.iter().any(|r| r.parent == Some(id)) {
            Some("Delete its subrooms first")
        } else if !room.members.is_empty() {
            Some("Move everyone out first")
        } else {
            None
        };
        if menu_item(ui, "Delete room...", Some("Asks first. Cannot be undone."), delete_blocked, true) {
            self.confirm = Some(Confirm::DeleteRoom { room: id, name: room.name.clone() });
            self.close_popover();
        }
    }

    fn server_menu(&mut self, ui: &mut egui::Ui) {
        if self.live {
            let address = self.server_title();
            ui.label(RichText::new(&address).strong().size(15.0));
            let kind = if self.last_form.as_ref().is_some_and(|f| f.certificate.is_some()) { "Private server" } else { "Hosted server" };
            ui.label(RichText::new(kind).small().color(MUTED));
            ui.add_space(4.0);
            if menu_item(ui, "Copy address", Some("Friends also need the server password"), None, false) {
                ui.ctx().copy_text(address);
                self.pending.push(Action::CopyInvite);
                self.close_popover();
            }
            ui.add_space(4.0);
            ui.separator();
            if menu_item(ui, "Disconnect", Some("Asks first. You leave voice and chat."), None, true) {
                self.confirm = Some(Confirm::Disconnect);
                self.close_popover();
            }
            return;
        }
        ui.label(RichText::new(SERVER_NAME).strong().size(15.0));
        ui.label(RichText::new(format!("LAN · {SERVER_ADDR}")).small().color(MUTED));
        ui.add_space(4.0);
        if menu_item(ui, "Copy invite", Some("Server address for friends on this network"), None, false) {
            ui.ctx().copy_text(format!("club-voice://{SERVER_ADDR}"));
            self.pending.push(Action::CopyInvite);
            self.close_popover();
        }
        section(ui, "Saved servers");
        let _ = menu_item(ui, &format!("{SERVER_NAME} (connected)"), Some(SERVER_ADDR), Some("You are connected to it"), false);
        let _ = menu_item(ui, "Home LAN", Some("192.168.0.10:40772"), Some(NOT_IN_BUILD), false);
        let _ = menu_item(ui, "Add server...", None, Some(NOT_IN_BUILD), false);
        section(ui, "Demo");
        if menu_item(ui, "Exit demo", Some("Back to the start screen. The test people go away."), None, false) {
            self.pending.push(Action::ExitDemo);
            self.close_popover();
        }
        ui.add_space(4.0);
        ui.separator();
        if self.connected {
            if menu_item(ui, "Disconnect", Some("Asks first. You leave voice and chat."), None, true) {
                self.confirm = Some(Confirm::Disconnect);
                self.close_popover();
            }
        } else if menu_item(ui, "Reconnect", None, None, false) {
            self.pending.push(Action::Reconnect);
            self.close_popover();
        }
    }

    fn devices_menu(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Voice devices").strong().size(15.0));
        ui.add_space(4.0);
        if self.live || self.disconnected.is_some() {
            self.real_devices(ui);
        } else {
        ui.label(RichText::new("Microphone").color(MUTED));
        combo(ui, "cv-mic", &MICS, &mut self.mic_device);
        level_meter(ui, 0.35);
        ui.add_enabled(false, egui::Button::new("Test microphone")).on_disabled_hover_text("Audio is not in this test build");
        ui.add_space(6.0);
        ui.label(RichText::new("Output").color(MUTED));
        combo(ui, "cv-out", &OUTPUTS, &mut self.out_device);
        ui.add_enabled(false, egui::Button::new("Play test sound")).on_disabled_hover_text("Audio is not in this test build");
        }
        section(ui, "How you talk");
        ui.radio_value(&mut self.talk_mode, TalkMode::PushToTalk, "Push to talk");
        ui.label(RichText::new("Hold the talk key. Others hear you only while it is held.").small().color(DIM));
        ui.horizontal(|ui| {
            ui.add_space(22.0);
            ui.label("Talk key");
            let key = if self.live { "F8" } else { "Mouse 4" };
            let hint = if self.live { "Works while the Club Voice window is focused. Changing the key is not in this build." } else { "Changing the key is not in this test build" };
            ui.add_enabled(self.talk_mode == TalkMode::PushToTalk, egui::Button::new(key)).on_hover_text(hint);
        });
        ui.radio_value(&mut self.talk_mode, TalkMode::VoiceActivity, "Voice activity");
        ui.label(RichText::new("Your mic opens when you speak.").small().color(DIM));
        ui.add_space(4.0);
        if !self.live {
            ui.label(RichText::new("Device choices are shown only; audio comes in a later build.").small().color(DIM));
        }
    }

    /// Microphones and outputs on this computer. A new choice is used the
    /// next time you connect.
    fn real_devices(&mut self, ui: &mut egui::Ui) {
        if self.devices.is_none() {
            self.devices = Some(net::list_devices());
        }
        let Some(Ok((inputs, outputs))) = self.devices.clone() else {
            if let Some(Err(e)) = &self.devices {
                ui.label(RichText::new(format!("Could not list devices: {e}")).color(OFF));
            }
            return;
        };
        for (label, id, list, choice) in [
            ("Microphone", "cv-real-mic", &inputs, &mut self.mic_choice),
            ("Output", "cv-real-out", &outputs, &mut self.out_choice),
        ] {
            ui.label(RichText::new(label).color(MUTED));
            egui::ComboBox::from_id_salt(id)
                .width(MENU_WIDTH - 8.0)
                .selected_text(choice.clone().unwrap_or_else(|| "System default".into()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(choice, None, "System default");
                    for d in list {
                        ui.selectable_value(choice, Some(d.clone()), d);
                    }
                });
        }
        if let Some(out) = &self.playback {
            ui.label(RichText::new(format!("Playing through {out}")).small().color(DIM));
        }
        ui.label(RichText::new("A new choice is used the next time you connect.").small().color(DIM));
    }

    // ---- dialogs and toasts -------------------------------------------

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(mut p) = self.password.take() {
            let room_name = model::room_name(self.snap(), p.room).to_owned();
            let mut submit = false;
            let mut cancel = false;
            let modal = egui::Modal::new(egui::Id::unique("cv-password")).frame(popup_frame()).show(ctx, |ui| {
                ui.set_width(340.0);
                ui.label(RichText::new(format!("Join {room_name}")).strong().size(16.0));
                ui.label(RichText::new("This room asks for a password.").color(MUTED));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let edit = egui::TextEdit::singleline(&mut p.text)
                        .password(!p.show)
                        .hint_text("Room password")
                        .desired_width(250.0);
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
                    if ui.button(if p.show { "Hide" } else { "Show" }).clicked() {
                        p.show = !p.show;
                    }
                });
                if let Some(err) = &p.error {
                    ui.label(RichText::new(err).color(OFF));
                }
                if !self.live {
                    ui.label(RichText::new(format!("Test build password: {}", model::DEMO_ROOM_PASSWORD)).small().color(DIM));
                }
                if p.listener {
                    ui.label(RichText::new("You join as listener. Your mic stays off.").small().color(MUTED));
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if primary(ui, "Join").clicked() {
                        submit = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
            if modal.should_close() || cancel {
                return;
            }
            if submit && !p.text.is_empty() {
                self.pending.push(Action::Join { room: p.room, password: p.text.clone(), listener: p.listener });
            }
            self.password = Some(p);
        }

        if let Some(c) = self.confirm.clone() {
            let (title, body, button) = match &c {
                Confirm::Kick { name, .. } => (
                    format!("Disconnect {name}?"),
                    "They leave the server now and can reconnect right away. This build has no bans.".to_string(),
                    "Disconnect",
                ),
                Confirm::DeleteRoom { name, .. } => {
                    (format!("Delete {name}?"), "The room and its chat are removed for everyone. This cannot be undone.".to_string(), "Delete room")
                }
                Confirm::Disconnect => (
                    format!("Disconnect from {}?", self.server_title()),
                    "You leave voice and chat. You can reconnect from the same menu.".to_string(),
                    "Disconnect",
                ),
            };
            let mut yes = false;
            let mut no = false;
            let modal = egui::Modal::new(egui::Id::unique("cv-confirm")).frame(popup_frame()).show(ctx, |ui| {
                ui.set_width(340.0);
                ui.label(RichText::new(title).strong().size(16.0));
                ui.add_space(4.0);
                ui.label(RichText::new(body).color(MUTED));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        no = true;
                    }
                    let b = egui::Button::new(RichText::new(button).color(Color32::WHITE).strong()).fill(DANGER);
                    if ui.add(b).clicked() {
                        yes = true;
                    }
                });
            });
            if yes {
                self.pending.push(match c {
                    Confirm::Kick { member, .. } => Action::Kick(member),
                    Confirm::DeleteRoom { room, .. } => Action::DeleteRoom(room),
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
        let Some(next) = self.toasts.iter().map(|t| t.until).min() else { return };
        // Wake once when the next toast expires; no repaint while none is shown.
        ctx.request_repaint_after(next - now);
        let mut dismiss = None;
        egui::Area::new(egui::Id::unique("cv-toasts"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -80.0))
            .show(ctx, |ui| {
                for (i, t) in self.toasts.iter().enumerate() {
                    let stroke = if t.error { OFF } else { LINE };
                    popup_frame().stroke(Stroke::new(1.0, stroke)).show(ui, |ui| {
                        ui.set_width(320.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&t.title).strong().color(if t.error { OFF } else { TEXT }));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                if ui.add(egui::Button::new(RichText::new("Close").small().color(MUTED)).frame(false)).clicked() {
                                    dismiss = Some(i);
                                }
                            });
                        });
                        if !t.hint.is_empty() {
                            ui.label(RichText::new(&t.hint).color(MUTED));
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
        0 => "Nobody here".to_string(),
        1 => "1 person".to_string(),
        n => format!("{n} people"),
    }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Member => "Member",
        Role::RoomManager => "Room manager",
        Role::Moderator => "Moderator",
        Role::RoomManagerModerator => "Room manager and moderator",
        Role::Owner => "Owner",
    }
}

fn popup_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(RAISED)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(12))
        .shadow(egui::epaint::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(110) })
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, LINE));
    ui.add_space(4.0);
    ui.label(RichText::new(title.to_uppercase()).small().strong().color(DIM));
}

/// A full-width menu row: label, optional caption, and when `blocked` is set
/// the row is greyed and shows why instead of the caption.
fn menu_item(ui: &mut egui::Ui, label: &str, caption: Option<&str>, blocked: Option<&str>, danger: bool) -> bool {
    let enabled = blocked.is_none();
    let w = ui.available_width();
    let color = if !enabled { DIM } else if danger { OFF } else { TEXT };
    let label_g = ui.painter().layout(label.to_owned(), FontId::proportional(14.0), color, w - 20.0);
    let sub = blocked.or(caption);
    let sub_color = if enabled { MUTED } else { DIM };
    let sub_g = sub.map(|s| ui.painter().layout(s.to_owned(), FontId::proportional(12.0), sub_color, w - 20.0));
    let h = 12.0 + label_g.size().y + sub_g.as_ref().map_or(0.0, |g| g.size().y + 2.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(6), HOVER);
    }
    let mut pos = rect.min + Vec2::new(10.0, 6.0);
    let lh = label_g.size().y;
    ui.painter().galley(pos, label_g, color);
    pos.y += lh + 2.0;
    if let Some(g) = sub_g {
        ui.painter().galley(pos, g, sub_color);
    }
    enabled && resp.clicked()
}

fn toggle_row(ui: &mut egui::Ui, label: &str, caption: &str, on: &mut bool) -> bool {
    let w = ui.available_width();
    let label_g = ui.painter().layout(label.to_owned(), FontId::proportional(14.0), TEXT, w - 64.0);
    let cap_g = ui.painter().layout(caption.to_owned(), FontId::proportional(12.0), MUTED, w - 64.0);
    let h = 12.0 + label_g.size().y + 2.0 + cap_g.size().y;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(6), HOVER);
    }
    let lh = label_g.size().y;
    ui.painter().galley(rect.min + Vec2::new(10.0, 6.0), label_g, TEXT);
    ui.painter().galley(rect.min + Vec2::new(10.0, 8.0 + lh), cap_g, MUTED);
    let sw = egui::Rect::from_center_size(egui::pos2(rect.right() - 26.0, rect.center().y), Vec2::new(32.0, 18.0));
    ui.painter().rect_filled(sw, CornerRadius::same(9), if *on { ACCENT } else { LINE });
    let knob_x = if *on { sw.right() - 9.0 } else { sw.left() + 9.0 };
    ui.painter().circle_filled(egui::pos2(knob_x, sw.center().y), 6.5, if *on { BAR } else { MUTED });
    if resp.clicked() {
        *on = !*on;
        return true;
    }
    false
}

fn combo(ui: &mut egui::Ui, id: &str, items: &[&str], value: &mut usize) {
    egui::ComboBox::from_id_salt(id).width(MENU_WIDTH - 8.0).selected_text(items[*value]).show_ui(ui, |ui| {
        for (i, item) in items.iter().enumerate() {
            ui.selectable_value(value, i, *item);
        }
    });
}

/// Static input level. A live meter needs audio, which this build lacks.
fn level_meter(ui: &mut egui::Ui, level: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(MENU_WIDTH - 8.0, 6.0), Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::same(3), LINE);
    let mut fill = r;
    fill.set_width(r.width() * level);
    ui.painter().rect_filled(fill, CornerRadius::same(3), SPEAKING);
}

fn pill(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let g = ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(11.0), color);
    let size = g.size() + Vec2::new(12.0, 4.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, color.gamma_multiply(0.6)), egui::StrokeKind::Inside);
    ui.painter().galley(rect.min + Vec2::new(6.0, 2.0), g, color);
    resp
}

fn dot(ui: &mut egui::Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 4.0, color);
}

/// Default egui fonts lack arrow glyphs; paint the chevron.
fn chevron(ui: &egui::Ui, c: Pos2, collapsed: bool) {
    let pts = if collapsed {
        vec![c + Vec2::new(-3.0, -5.0), c + Vec2::new(4.0, 0.0), c + Vec2::new(-3.0, 5.0)]
    } else {
        vec![c + Vec2::new(-5.0, -3.0), c + Vec2::new(5.0, -3.0), c + Vec2::new(0.0, 4.0)]
    };
    ui.painter().add(egui::Shape::convex_polygon(pts, MUTED, Stroke::NONE));
}

fn avatar(ui: &mut egui::Ui, name: &str, speaking: bool, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    ui.painter().circle_filled(rect.center(), size / 2.0 - 1.0, HOVER);
    if speaking {
        ui.painter().circle_stroke(rect.center(), size / 2.0, Stroke::new(2.0, SPEAKING));
    }
    let initial: String = name.chars().take(1).collect();
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, initial, FontId::proportional(size * 0.55), TEXT);
}

fn primary(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(text).color(BAR).strong()).fill(ACCENT).min_size(Vec2::new(90.0, 30.0)))
}

impl eframe::App for ShellApp {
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
        }
        if self.ctx.is_none() {
            self.ctx = Some(ctx.clone());
        }
        self.poll_net();
        self.sync_capture(ctx);
        if !self.in_server() {
            // A dropped certificate or invitation fills the start form.
            let dropped = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()));
            if let Some(path) = dropped {
                self.certificate_path = path.display().to_string();
                self.join_error = None;
            }
        }
        if self.password.is_none() && self.confirm.is_none() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.close_popover();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.stats.frame();
        self.frame_no += 1;
        if self.debug_repaint {
            let causes = ui.ctx().repaint_causes();
            let events = ui.ctx().input(|i| i.raw.events.iter().map(|e| format!("{e:?}")).collect::<Vec<_>>());
            eprintln!(
                "frame t={:.3}s minimized={:?} focused={:?} causes={:?} events={:?}",
                self.stats.elapsed().as_secs_f32(),
                ui.ctx().input(|i| i.viewport().minimized),
                ui.ctx().input(|i| i.viewport().focused),
                causes.iter().map(|c| format!("{}:{} {}", c.file, c.line, c.reason)).collect::<Vec<_>>(),
                events
            );
        }
        let frame = |fill| egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(12, 8));
        egui::Panel::top("top").exact_size(48.0).frame(frame(BAR)).show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("call").exact_size(64.0).frame(frame(BAR)).show(ui, |ui| self.call_bar(ui));
        egui::Panel::left("tree").exact_size(296.0).frame(frame(SIDEBAR)).show(ui, |ui| {
            ui.add_enabled_ui(self.connected, |ui| self.tree(ui));
        });
        let wide = ui.ctx().content_rect().width() >= MEMBERS_MIN_WINDOW;
        if self.in_server() && self.connected && self.show_members && wide {
            egui::Panel::right("members").exact_size(MEMBERS_WIDTH).frame(frame(SIDEBAR)).show(ui, |ui| self.members_panel(ui));
        }
        egui::CentralPanel::default()
            .frame(frame(CENTER).inner_margin(egui::Margin::symmetric(20, 12)))
            .show(ui, |ui| self.center(ui));
        let ctx = ui.ctx().clone();
        self.popovers(&ctx);
        if let Some(id) = self.pending_dm.take() {
            self.open_dm(id);
        }
        self.dialogs(&ctx);
        self.apply();
        self.toasts(&ctx);
    }
}

impl Drop for ShellApp {
    fn drop(&mut self) {
        println!("{}", self.stats.report());
    }
}

fn style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = CENTER;
    visuals.window_fill = RAISED;
    visuals.extreme_bg_color = SIDEBAR;
    visuals.override_text_color = Some(TEXT);
    for w in [&mut visuals.widgets.inactive, &mut visuals.widgets.hovered, &mut visuals.widgets.active] {
        w.corner_radius = CornerRadius::same(6);
    }
    visuals.selection.bg_fill = Color32::from_rgb(0x5A, 0x48, 0x22);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    ctx.set_visuals(visuals);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 4.0);
        s.spacing.button_padding = Vec2::new(10.0, 4.0);
    });
}

fn main() -> eframe::Result {
    let options = Options::from_args();
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Club Voice (egui shell)")
            .with_inner_size([1280.0, 760.0])
            .with_min_inner_size([720.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Club Voice (egui shell)",
        native,
        Box::new(move |cc| {
            style(&cc.egui_ctx);
            Ok(Box::new(ShellApp::new(options)))
        }),
    )
}
