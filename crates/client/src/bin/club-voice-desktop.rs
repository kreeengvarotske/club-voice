#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use club_voice_client::{
    device_inventory,
    devices::AudioDevices,
    headset::{self, DesktopAudioEvent, VoiceCommand, VoiceControls},
    online::{ChatEvent, OnlineConnection, RoomQuery, RoomUpdate, ServerAddress},
};
use club_voice_protocol::online::rooms::Request as RoomRequest;
use club_voice_protocol::online::{
    ChatLine, ChatSubmitReply, HistoryError, MAX_CHAT_BYTES,
    discovery::LOCAL_CERTIFICATE_NAME,
    invite::{self, LocalInvite},
    valid_admission_password, valid_chat, valid_name,
};
#[path = "desktop/identity.rs"]
mod identity;
#[path = "desktop/lan.rs"]
mod lan;
#[path = "desktop/recent.rs"]
mod recent;
#[path = "desktop/rooms.rs"]
mod room_ui;
use eframe::egui::{self, Color32, RichText};
use recent::{Bookmark, Bookmarks, RecentServer};
use std::{
    collections::VecDeque,
    net::SocketAddrV4,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc,
    },
    thread,
};
use tokio::sync::mpsc::Sender as ChatSender;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const HISTORY_LIMIT: usize = 100;
const ACCENT: Color32 = Color32::from_rgb(128, 146, 255);
const CONNECTED: Color32 = Color32::from_rgb(113, 235, 187);
const ERROR: Color32 = Color32::from_rgb(255, 155, 158);
const NAV_BG: Color32 = Color32::from_rgb(23, 26, 40);
const CHAT_BG: Color32 = Color32::from_rgb(31, 34, 49);
const BAR_BG: Color32 = Color32::from_rgb(17, 20, 31);

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([988.0, 640.0])
            .with_min_inner_size([790.0, 480.0]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Club Voice",
        options,
        Box::new(|context| {
            let mut style = (*context.egui_ctx.style()).clone();
            style.visuals = egui::Visuals::dark();
            style.visuals.panel_fill = CHAT_BG;
            style.visuals.window_fill = Color32::from_rgb(27, 30, 46);
            style.visuals.extreme_bg_color = Color32::from_rgb(15, 18, 30);
            style.visuals.override_text_color = Some(Color32::from_rgb(237, 240, 250));
            style.visuals.selection.bg_fill = Color32::from_rgb(68, 65, 152);
            style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(43, 49, 70);
            style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(57, 66, 94);
            style
                .text_styles
                .insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
            style
                .text_styles
                .insert(egui::TextStyle::Button, egui::FontId::proportional(15.0));
            style
                .text_styles
                .insert(egui::TextStyle::Heading, egui::FontId::proportional(23.0));
            style.spacing.item_spacing = egui::vec2(10.0, 10.0);
            style.spacing.button_padding = egui::vec2(12.0, 7.0);
            context.egui_ctx.set_style(style);
            install_symbol_font(&context.egui_ctx);
            let mut desktop = Desktop::new();
            match prefilled_join() {
                Ok(Some((form, join_text))) => {
                    desktop.form = form;
                    if join_text {
                        desktop.save_recent = false;
                        desktop.playback_on_join = false;
                        desktop.connect(&context.egui_ctx);
                    }
                }
                Ok(None) => {}
                Err(error) => desktop.error = Some(error.to_string()),
            }
            Ok(Box::new(desktop))
        }),
    )
}

fn prefilled_join() -> Result<Option<(JoinForm, bool)>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    parse_prefilled_join(&args)
}

fn parse_prefilled_join(args: &[String]) -> Result<Option<(JoinForm, bool)>> {
    if args.is_empty() {
        return Ok(None);
    }
    let invitation = match args {
        [flag, path] if flag == "--invite" => Some(Path::new(path)),
        [path] if is_invitation(Path::new(path)) => Some(Path::new(path)),
        _ => None,
    };
    if let Some(path) = invitation {
        let mut form = JoinForm::default();
        form.load_invitation(path)?;
        return Ok(Some((form, false)));
    }
    let [flag, address, server_name, certificate, name, rest @ ..] = args else {
        return Err("Usage: club-voice-desktop [--prefill|--join-text|--club-seat] ADDRESS SERVER_NAME CERTIFICATE NAME_OR_SEAT [PASSWORD_FILE [ROOM_ID]]".into());
    };
    let join_text = match flag.as_str() {
        "--prefill" | "--club-seat" => false,
        "--join-text" => true,
        _ => return Err("Unknown desktop argument".into()),
    };
    let club_seat = flag == "--club-seat";
    let name = if club_seat {
        let seat = name
            .parse::<std::num::NonZeroU16>()
            .map_err(|_| "Enter a positive club seat number.")?;
        format!("Machine {seat}")
    } else {
        name.clone()
    };
    let (password_file, club_room) = match rest {
        [] if !join_text && !club_seat => (None, None),
        [password_file] => (Some(password_file), None),
        [password_file, room] if club_seat => (
            Some(password_file),
            Some(
                room.parse::<u32>()
                    .map_err(|_| "Enter a valid club room ID.")?,
            ),
        ),
        _ => return Err(
            "Pass one password file for --join-text or --club-seat. It is optional for --prefill."
                .into(),
        ),
    };
    let password = password_file
        .map(std::fs::read_to_string)
        .transpose()
        .map_err(|error| format!("Could not read the server password file: {error}"))?
        .unwrap_or_default();
    Ok(Some((
        JoinForm {
            address: address.clone(),
            server_name: server_name.clone(),
            certificate: certificate.clone(),
            name,
            password: password.trim_end_matches(['\r', '\n']).to_owned(),
            club_seat,
            club_room,
            invitation_certificate: None,
            remember_password: false,
        },
        join_text,
    )))
}

fn is_invitation(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(invite::EXTENSION))
}

fn install_symbol_font(context: &egui::Context) {
    let Some(windows) = std::env::var_os("WINDIR") else {
        return;
    };
    let Ok(data) = std::fs::read(std::path::PathBuf::from(windows).join("Fonts/seguisym.ttf"))
    else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    let symbols = "Windows symbols".to_owned();
    fonts
        .font_data
        .insert(symbols.clone(), Arc::new(egui::FontData::from_owned(data)));
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .push(symbols);
    context.set_fonts(fonts);
}

enum Event {
    ConfirmServer(Vec<u8>),
    Joined(
        ChatSender<String>,
        ChatSender<RoomQuery>,
        Option<RecentServer>,
    ),
    Audio(DesktopAudioEvent),
    AudioUnavailable(String),
    MicrophoneTestLevel(u64),
    MicrophoneTestFinished(std::result::Result<(), String>),
    Chat(ChatEvent),
    Closed(std::result::Result<(), String>),
    Devices(std::result::Result<Arc<AudioDevices>, String>),
    Rooms(RoomUpdate),
    LanDiscovery(std::result::Result<Vec<SocketAddrV4>, String>),
}

#[derive(Default)]
enum LanSearch {
    #[default]
    Idle,
    Searching,
    Complete(std::result::Result<Vec<SocketAddrV4>, String>),
}

#[derive(Clone)]
struct Events {
    sender: mpsc::SyncSender<Event>,
    context: egui::Context,
}

impl Events {
    fn send(&self, event: Event) {
        if self.sender.send(event).is_ok() {
            self.context.request_repaint();
        }
    }
}

#[derive(Default)]
struct JoinForm {
    address: String,
    server_name: String,
    certificate: String,
    name: String,
    password: String,
    club_seat: bool,
    club_room: Option<u32>,
    invitation_certificate: Option<Vec<u8>>,
    remember_password: bool,
}

impl JoinForm {
    fn load_invitation(&mut self, path: &Path) -> Result<()> {
        let (address, certificate) = LocalInvite::read(std::fs::File::open(path)?)?.into_parts();
        self.address = address.to_string();
        self.server_name = LOCAL_CERTIFICATE_NAME.into();
        self.certificate.clear();
        self.invitation_certificate = Some(certificate);
        self.password.clear();
        Ok(())
    }
}

enum PrivateCertificate {
    File(String),
    Invitation(Vec<u8>),
}

struct JoinOptions {
    address: ServerAddress,
    server_name: String,
    certificate: Option<PrivateCertificate>,
    name: String,
    password: String,
    playback: bool,
    club_seat: bool,
    club_room: Option<u32>,
    devices: [Option<String>; 2],
    recent_address: Option<String>,
    remember_password: bool,
}

struct Call {
    stop: Arc<AtomicBool>,
    voice: VoiceControls,
    outgoing: Option<ChatSender<String>>,
    voice_devices: Option<(String, String)>,
    microphone_pending: bool,
    audio_error: Option<String>,
    muted: bool,
    deafened: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VoiceActivation {
    OpenMic,
    VoiceActivity,
    PushToTalk,
}

struct MicrophoneTest {
    stop: Arc<AtomicBool>,
    peak: u64,
}

impl Drop for MicrophoneTest {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        self.voice.stop();
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Conversation {
    #[default]
    Chat,
    Activity,
    History,
}

struct Desktop {
    form: JoinForm,
    show_join: bool,
    save_recent: bool,
    playback_on_join: bool,
    pending_certificate: Option<Vec<u8>>,
    bookmark_store: Option<Bookmarks>,
    bookmarks: Vec<Bookmark>,
    connected_server: Option<RecentServer>,
    bookmark_edit: Option<Bookmark>,
    manage_bookmarks: bool,
    bookmark_error: Option<String>,
    lan_search: LanSearch,
    sender: mpsc::SyncSender<Event>,
    events: mpsc::Receiver<Event>,
    call: Option<Call>,
    messages: VecDeque<(String, String)>,
    activity: VecDeque<String>,
    conversation_view: Conversation,
    chat_history: Vec<ChatLine>,
    history_notice: Option<String>,
    history_pending: bool,
    show_details: bool,
    draft: String,
    chat_pending: bool,
    error: Option<String>,
    settings: bool,
    playback_settings: bool,
    peer_volume_window: bool,
    participant_volume_window: Option<(u64, String)>,
    audio_diagnostics: bool,
    volume: u8,
    local_mute: bool,
    settings_runtime: Option<Arc<shared_runtime::Runtime>>,
    devices: Option<Arc<AudioDevices>>,
    selected_devices: [Option<String>; 2],
    voice_activation: VoiceActivation,
    activation_threshold: i32,
    microphone_test: Option<MicrophoneTest>,
    microphone_test_error: Option<String>,
    scanning_devices: bool,
    device_error: Option<String>,
    rooms: room_ui::Rooms,
}

impl Desktop {
    fn new() -> Self {
        let (sender, events) = mpsc::sync_channel(32);
        let bookmark_store = Bookmarks::for_user();
        let bookmarks = bookmark_store
            .as_ref()
            .map_or_else(Vec::new, Bookmarks::list);
        Self {
            form: RecentServer::load()
                .map(RecentServer::into_form)
                .unwrap_or_default(),
            show_join: true,
            save_recent: true,
            playback_on_join: true,
            pending_certificate: None,
            bookmark_store,
            bookmarks,
            connected_server: None,
            bookmark_edit: None,
            manage_bookmarks: false,
            bookmark_error: None,
            lan_search: LanSearch::default(),
            sender,
            events,
            call: None,
            messages: VecDeque::new(),
            activity: VecDeque::new(),
            conversation_view: Conversation::Chat,
            chat_history: Vec::new(),
            history_notice: None,
            history_pending: false,
            show_details: true,
            draft: String::new(),
            chat_pending: false,
            error: None,
            settings: false,
            playback_settings: false,
            peer_volume_window: false,
            participant_volume_window: None,
            audio_diagnostics: false,
            volume: 100,
            local_mute: false,
            settings_runtime: None,
            devices: None,
            selected_devices: [None, None],
            voice_activation: VoiceActivation::OpenMic,
            activation_threshold: -40,
            microphone_test: None,
            microphone_test_error: None,
            scanning_devices: false,
            device_error: None,
            rooms: room_ui::Rooms::default(),
        }
    }

    fn notifier(&self, context: &egui::Context) -> Events {
        Events {
            sender: self.sender.clone(),
            context: context.clone(),
        }
    }

    fn receive(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::ConfirmServer(certificate) => {
                    if self
                        .call
                        .as_ref()
                        .is_some_and(|call| !call.stop.load(Relaxed))
                    {
                        self.pending_certificate = Some(certificate);
                    }
                }
                Event::Joined(outgoing, rooms, server) => {
                    self.activity(format!("Connected to {}", self.form.address));
                    if let Some(call) = self.call.as_mut() {
                        call.outgoing = Some(outgoing);
                    }
                    self.rooms.connect(rooms);
                    if let (Some(store), Some(server)) = (&self.bookmark_store, &server) {
                        self.bookmark_error =
                            store.refresh(server).err().map(|error| error.to_string());
                        self.bookmarks = store.list();
                    }
                    self.connected_server = server;
                }
                Event::Audio(DesktopAudioEvent::Playback(output)) => {
                    self.activity("Voice connected".into());
                    if let Some(call) = self.call.as_mut() {
                        call.voice_devices = Some(("Microphone off".into(), output));
                    }
                }
                Event::Audio(DesktopAudioEvent::Microphone(result)) => {
                    if let Some(call) = self.call.as_mut() {
                        let (input, error) = match result {
                            Ok(input) => (input, None),
                            Err(error) => (None, Some(format!("Microphone unavailable. {error}"))),
                        };
                        call.microphone_pending = false;
                        call.muted = input.is_none();
                        call.audio_error = error;
                        if let Some((active_input, _)) = &mut call.voice_devices {
                            *active_input = input.unwrap_or_else(|| "Microphone off".into());
                        }
                    }
                }
                Event::Audio(DesktopAudioEvent::PlaybackFailed(error)) => {
                    if let Some(call) = self.call.as_mut() {
                        if let Some((_, output)) = &mut call.voice_devices {
                            *output = "Playback unavailable".into();
                        }
                        call.audio_error = Some(format!("Audio output unavailable. {error}"));
                    }
                }
                Event::AudioUnavailable(error) => {
                    if let Some(call) = self.call.as_mut() {
                        call.voice_devices = None;
                        call.microphone_pending = false;
                        call.muted = true;
                        call.audio_error = Some(format!("Voice unavailable. {error}"));
                    }
                    self.audio_diagnostics = false;
                    self.peer_volume_window = false;
                    self.participant_volume_window = None;
                }
                Event::MicrophoneTestLevel(peak) => {
                    if let Some(test) = &mut self.microphone_test {
                        test.peak = peak;
                    }
                }
                Event::MicrophoneTestFinished(result) => {
                    self.microphone_test = None;
                    self.microphone_test_error = result.err();
                }
                Event::Chat(ChatEvent::Message { sender, text }) => {
                    if self.rooms.current_room_id().is_none() || self.rooms.can_use_current_room() {
                        self.message(sender, text);
                    }
                }
                Event::Chat(ChatEvent::SendFailed) => {
                    self.error = Some("A message could not be sent.".into())
                }
                Event::Chat(ChatEvent::RoomsChanged) => self.rooms.refresh_presence(),
                Event::Chat(ChatEvent::ChatChanged) => {
                    // A message was deleted: the saved history is the truth.
                    self.messages.clear();
                    self.load_history();
                }
                Event::Closed(result) => {
                    self.call = None;
                    self.connected_server = None;
                    self.clear_history();
                    self.show_join = true;
                    self.rooms = room_ui::Rooms::default();
                    self.peer_volume_window = false;
                    self.participant_volume_window = None;
                    self.audio_diagnostics = false;
                    match result {
                        Ok(()) => {
                            if self.pending_certificate.is_none() {
                                self.activity("Disconnected".into());
                            }
                        }
                        Err(error) => {
                            self.activity(error.clone());
                            self.error = Some(error);
                        }
                    }
                }
                Event::Devices(result) => {
                    self.scanning_devices = false;
                    match result {
                        Ok(devices) => self.devices = Some(devices),
                        Err(error) => self.device_error = Some(error),
                    }
                }
                Event::LanDiscovery(result) => self.lan_search = LanSearch::Complete(result),
                Event::Rooms(RoomUpdate::History(room, result)) => {
                    if self.rooms.current_room_id() == Some(room)
                        && self.rooms.can_use_current_room()
                        && self.call.is_some()
                    {
                        self.history_pending = false;
                        self.history_notice = match result {
                            Ok(Ok(lines)) => {
                                self.chat_history = lines;
                                self.chat_history
                                    .is_empty()
                                    .then(|| "No saved messages in this room.".into())
                            }
                            Ok(Err(HistoryError::NotInRoom)) => {
                                Some("History is only available in your current room.".into())
                            }
                            Ok(Err(HistoryError::Unavailable)) => {
                                Some("History is unavailable in this room.".into())
                            }
                            Err(error) => Some(error.to_string()),
                        };
                    }
                }
                Event::Rooms(RoomUpdate::Chat { room, text, reply }) => {
                    self.chat_pending = false;
                    if self.rooms.current_room_id() != Some(room)
                        || !self.rooms.can_use_current_room()
                    {
                        continue;
                    }
                    match reply {
                        Ok(ChatSubmitReply::Accepted) => {
                            self.draft.clear();
                            self.message(self.form.name.clone(), text);
                        }
                        Ok(ChatSubmitReply::HistoryUnavailable) => {
                            self.draft.clear();
                            self.message(self.form.name.clone(), text);
                            self.error = Some(
                                "Message accepted, but the server could not save it to history."
                                    .into(),
                            );
                        }
                        result => {
                            if self.draft.is_empty() {
                                self.draft = text;
                            }
                            self.error = Some(match result {
                                Ok(ChatSubmitReply::RoomUnavailable) => "The room changed or is no longer available. Message rejected.",
                                Ok(ChatSubmitReply::InvalidMessage) => "The server rejected the message.",
                                _ => "Delivery was not confirmed. Check the chat before retrying.",
                            }.into());
                        }
                    }
                }
                Event::Rooms(RoomUpdate::Control(update)) => {
                    let had_access = self.rooms.can_use_current_room();
                    if self.rooms.update(update) {
                        self.activity(format!("Joined {}", self.rooms.current_name()));
                        self.messages.clear();
                        self.clear_history();
                        self.conversation_view = Conversation::Chat;
                        self.participant_volume_window = None;
                        self.draft.clear();
                    }
                    if had_access && !self.rooms.can_use_current_room() {
                        self.messages.clear();
                        self.draft.clear();
                    }
                    if let Some(notice) = self.rooms.notice() {
                        self.activity(notice.to_owned());
                    }
                    if self.conversation_view == Conversation::History
                        && !self.rooms.can_use_current_room()
                    {
                        self.clear_history();
                        self.history_notice = Some(
                            "History is unavailable with your current room permissions.".into(),
                        );
                    }
                    if let (Some(call), Some(epoch)) = (&self.call, self.rooms.voice_epoch()) {
                        call.voice.advance_room_epoch(epoch);
                    }
                }
            }
        }
        self.rooms.flush_presence();
    }

    fn bookmark_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Bookmarks", |ui| {
            for bookmark in &self.bookmarks {
                if ui
                    .add_enabled(self.call.is_none(), egui::Button::new(&bookmark.title))
                    .on_hover_text(&bookmark.server.address)
                    .clicked()
                {
                    self.form = bookmark.server.clone().into_form();
                    self.pending_certificate = None;
                    self.error = None;
                    self.show_join = true;
                    ui.close();
                }
            }
            if let Some(server) = &self.connected_server
                && ui.button("Add current server…").clicked()
            {
                self.bookmark_edit = Some(Bookmark {
                    title: server.address.clone(),
                    server: server.clone(),
                });
                self.bookmark_error = None;
                self.manage_bookmarks = true;
                ui.close();
            }
            if ui.button("Manage bookmarks…").clicked() {
                self.manage_bookmarks = true;
                ui.close();
            }
        });
    }

    fn bookmarks_window(&mut self, context: &egui::Context) {
        let Some(store) = &self.bookmark_store else {
            return;
        };
        let mut remove = None;
        let mut save = false;
        egui::Window::new("Bookmarks")
            .open(&mut self.manage_bookmarks)
            .vscroll(true)
            .show(context, |ui| {
                for bookmark in &self.bookmarks {
                    ui.horizontal(|ui| {
                        ui.label(&bookmark.title)
                            .on_hover_text(&bookmark.server.address);
                        if ui.small_button("Rename").clicked() {
                            self.bookmark_edit = Some(Bookmark {
                                title: bookmark.title.clone(),
                                server: bookmark.server.clone(),
                            });
                        }
                        if ui.small_button("Remove").clicked() {
                            remove = Some(bookmark.server.address.clone());
                        }
                    });
                }
                if let Some(bookmark) = &mut self.bookmark_edit {
                    ui.label(&bookmark.server.address);
                    ui.text_edit_singleline(&mut bookmark.title);
                    save = ui
                        .add_enabled(
                            !bookmark.title.trim().is_empty(),
                            egui::Button::new("Save bookmark"),
                        )
                        .clicked();
                } else if self.bookmarks.is_empty() {
                    ui.label("Connect to a server to add your first bookmark.");
                }
                if let Some(error) = &self.bookmark_error {
                    ui.colored_label(ERROR, error);
                }
            });
        if let Some(address) = remove {
            self.bookmark_error = store.remove(&address).err().map(|error| error.to_string());
            self.bookmark_edit = None;
            self.bookmarks = store.list();
        }
        if save && let Some(bookmark) = self.bookmark_edit.as_mut() {
            bookmark.title = bookmark.title.trim().to_owned();
            self.bookmark_error = store.store(bookmark).err().map(|error| error.to_string());
            if self.bookmark_error.is_none() {
                self.bookmark_edit = None;
                self.bookmarks = store.list();
            }
        }
    }

    fn message(&mut self, sender: String, text: String) {
        if self.messages.len() == HISTORY_LIMIT {
            self.messages.pop_front();
        }
        self.messages.push_back((sender, text));
    }

    fn activity(&mut self, message: String) {
        if self.activity.len() == HISTORY_LIMIT {
            self.activity.pop_front();
        }
        self.activity.push_back(message);
    }

    fn connect(&mut self, context: &egui::Context) {
        let address = match self.form.address.parse::<ServerAddress>() {
            Ok(address) => address,
            Err(error) => {
                self.error = Some(error.to_string());
                return;
            }
        };
        if !valid_name(&self.form.name) || !valid_admission_password(&self.form.password) {
            self.error =
                Some("Enter a display name and, if required, a valid server password.".into());
            return;
        }
        let path = self.form.certificate.trim().trim_matches('"');
        let certificate = self
            .form
            .invitation_certificate
            .clone()
            .map(PrivateCertificate::Invitation)
            .or_else(|| (!path.is_empty()).then(|| PrivateCertificate::File(path.to_owned())));
        if certificate.is_none() && !self.form.server_name.trim().is_empty() {
            self.error = Some("Select a certificate file to override the certificate name.".into());
            return;
        }
        let options = JoinOptions {
            address,
            server_name: self.form.server_name.trim().to_owned(),
            certificate,
            name: self.form.name.clone(),
            password: self.form.password.clone(),
            playback: self.playback_on_join,
            club_seat: self.form.club_seat,
            club_room: self.form.club_room,
            devices: self.selected_devices.clone(),
            recent_address: (self.save_recent && !self.form.club_seat)
                .then(|| self.form.address.trim().to_owned()),
            remember_password: self.form.remember_password,
        };
        let events = self.notifier(context);
        self.stop_microphone_test();
        let (voice, voice_done) = VoiceControls::new();
        voice.set_activation_threshold(self.voice_activity_threshold());
        let stop = Arc::new(AtomicBool::new(false));
        self.error = None;
        self.messages.clear();
        self.activity.clear();
        self.conversation_view = Conversation::Chat;
        self.clear_history();
        self.activity(format!("Connecting to {}", self.form.address.trim()));
        self.draft.clear();
        self.chat_pending = false;
        self.volume = 100;
        self.local_mute = false;
        self.call = Some(Call {
            stop: stop.clone(),
            voice: voice.clone(),
            outgoing: None,
            voice_devices: None,
            microphone_pending: false,
            audio_error: None,
            muted: true,
            deafened: false,
        });
        thread::spawn(move || {
            let result = connect_room(options, &events, &stop, voice, voice_done);
            events.send(Event::Closed(result.map_err(|error| error.to_string())));
        });
    }

    fn refresh_devices(&mut self, context: &egui::Context) {
        if self.scanning_devices {
            return;
        }
        self.scanning_devices = true;
        self.device_error = None;
        let runtime = self
            .settings_runtime
            .get_or_insert_with(|| Arc::new(club_voice_client::build_sdk_runtime()))
            .clone();
        let events = self.notifier(context);
        thread::spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())
                .and_then(|executor| {
                    executor.block_on(device_inventory::snapshot(
                        &runtime,
                        &shared_runtime::Caller::window("settings"),
                    ))
                });
            events.send(Event::Devices(result));
        });
    }

    fn send_message(&mut self) {
        if self.chat_pending || !self.rooms.can_use_current_room() {
            return;
        }
        let Some(outgoing) = self.call.as_ref().and_then(|call| call.outgoing.as_ref()) else {
            return;
        };
        let text = self.draft.trim();
        if !valid_chat(text) {
            self.error = Some(format!(
                "Enter a message of at most {MAX_CHAT_BYTES} UTF-8 bytes."
            ));
        } else if self.rooms.supports_chat_submission() {
            if self
                .rooms
                .current_room_id()
                .is_some_and(|room| self.rooms.submit_chat(room, text.to_owned()))
            {
                self.chat_pending = true;
                self.error = None;
            } else {
                self.error = Some("Chat is busy or disconnected. Try again.".into());
            }
        } else if outgoing.try_send(text.to_owned()).is_err() {
            self.error = Some("Chat is busy or disconnected. Try again.".into());
        } else {
            self.message(self.form.name.clone(), text.to_owned());
            self.draft.clear();
            self.error = None;
        }
    }

    fn join_form(&mut self, ui: &mut egui::Ui) {
        ui.heading("Connect to a server");
        let mut submit = false;
        if self.form.club_seat {
            ui.label(&self.form.name);
            ui.label(&self.form.address);
        } else {
            ui.label("Server address");
            let address = ui.add(
                egui::TextEdit::singleline(&mut self.form.address)
                    .hint_text("voice.example.net or IP:port")
                    .desired_width(380.0),
            );
            if address.changed() {
                self.form.certificate.clear();
                self.form.server_name.clear();
                self.form.invitation_certificate = None;
                self.form.password.clear();
                self.pending_certificate = None;
                self.error = None;
            }
            ui.label("Nickname");
            let nickname =
                ui.add(egui::TextEdit::singleline(&mut self.form.name).desired_width(380.0));
            ui.label("Server password (if required)");
            let password = ui.add(
                egui::TextEdit::singleline(&mut self.form.password)
                    .password(true)
                    .desired_width(380.0),
            );
            submit = (address.lost_focus() || nickname.lost_focus() || password.lost_focus())
                && ui.input(|input| input.key_pressed(egui::Key::Enter));
        }
        if let Some(certificate) = self.pending_certificate.as_ref() {
            use std::fmt::Write as _;
            let fingerprint = ring::digest::digest(&ring::digest::SHA256, certificate);
            let code = fingerprint
                .as_ref()
                .chunks(8)
                .map(|chunk| {
                    let mut text = String::with_capacity(16);
                    for byte in chunk {
                        let _ = write!(text, "{byte:02x}");
                    }
                    text
                })
                .collect::<Vec<_>>()
                .join(" ");
            ui.separator();
            ui.label(RichText::new("Verify this server on first connection").strong());
            ui.label("Ask the server owner for their SHA-256 code. Continue only if it matches.");
            ui.monospace(code);
            ui.horizontal(|ui| {
                if ui.button("Code matches · Connect").clicked() {
                    self.form.invitation_certificate = self.pending_certificate.take();
                    self.form.server_name = LOCAL_CERTIFICATE_NAME.into();
                    self.connect(ui.ctx());
                }
                if ui.button("Cancel").clicked() {
                    self.pending_certificate = None;
                }
            });
        } else {
            ui.horizontal(|ui| {
                if ui
                    .button(RichText::new("Connect").color(ACCENT).strong())
                    .clicked()
                    || submit
                {
                    self.connect(ui.ctx());
                }
                if !self.form.club_seat && ui.button("Cancel").clicked() {
                    self.show_join = false;
                }
            });
        }
        if !self.form.club_seat {
            egui::CollapsingHeader::new("More options").show(ui, |ui| {
                #[cfg(windows)]
                ui.checkbox(&mut self.form.remember_password, "Remember password");
                if self.form.invitation_certificate.is_some() {
                    ui.label("Private server verified");
                    if ui.small_button("Remove saved verification").clicked() {
                        self.form.invitation_certificate = None;
                        self.form.server_name.clear();
                        self.form.password.clear();
                    }
                } else {
                    self.lan_picker(ui);
                    ui.label("Drop a .cvjoin invitation into the window.");
                    egui::Grid::new("private server")
                        .num_columns(2)
                        .show(ui, |ui| {
                            field(
                                ui,
                                "Certificate file",
                                &mut self.form.certificate,
                                "Path to a .der file",
                            );
                            field(
                                ui,
                                "Certificate name",
                                &mut self.form.server_name,
                                "Optional name override",
                            );
                        });
                }
            });
        }
    }

    fn lan_picker(&mut self, ui: &mut egui::Ui) -> bool {
        let searching = matches!(self.lan_search, LanSearch::Searching);
        let label = if searching {
            "Searching the local network…"
        } else {
            "Find LAN servers"
        };
        if ui
            .add_enabled(!searching, egui::Button::new(label))
            .clicked()
        {
            self.lan_search = LanSearch::Searching;
            let events = self.notifier(ui.ctx());
            thread::spawn(move || {
                events.send(Event::LanDiscovery(
                    lan::discover().map_err(|error| error.to_string()),
                ));
            });
        }
        let selected = match &self.lan_search {
            LanSearch::Complete(Ok(addresses)) if addresses.is_empty() => {
                ui.label("No local servers found. Enter the host's address if you know it.");
                None
            }
            LanSearch::Complete(Ok(addresses)) => addresses
                .iter()
                .find(|address| ui.small_button(address.to_string()).clicked())
                .copied(),
            LanSearch::Complete(Err(error)) => {
                ui.colored_label(ERROR, format!("LAN search failed: {error}"));
                None
            }
            _ => None,
        };
        if let Some(address) = selected {
            let address = address.to_string();
            if self.form.address.trim() != address {
                self.form.address = address;
                self.form.certificate.clear();
                self.form.password.clear();
            }
            self.form.server_name = LOCAL_CERTIFICATE_NAME.into();
            self.lan_search = LanSearch::Idle;
            return true;
        }
        false
    }

    fn open_settings(&mut self, context: &egui::Context) {
        self.settings = true;
        if self.devices.is_none() {
            self.refresh_devices(context);
        }
    }

    fn start_microphone_test(&mut self, context: &egui::Context) {
        let stop = Arc::new(AtomicBool::new(false));
        let device = self.selected_devices[0].clone();
        let events = self.notifier(context);
        self.microphone_test_error = None;
        self.microphone_test = Some(MicrophoneTest {
            stop: stop.clone(),
            peak: 0,
        });
        thread::spawn(move || {
            let result = headset::test_microphone(device.as_deref(), &stop, |peak| {
                events.send(Event::MicrophoneTestLevel(peak));
            });
            events.send(Event::MicrophoneTestFinished(
                result.map_err(|error| error.to_string()),
            ));
        });
    }

    fn stop_microphone_test(&self) {
        if let Some(test) = &self.microphone_test {
            test.stop.store(true, Relaxed);
        }
    }

    fn call_controls(&mut self, ui: &mut egui::Ui, context: &egui::Context) {
        let Some(call) = self.call.as_mut() else {
            return;
        };
        let can_speak = self.rooms.current_room_id().is_some() && self.rooms.can_speak();
        let voice_started = call.voice_devices.is_some();
        let status = match (voice_started, can_speak) {
            (true, true) => "Voice connected",
            (true, false) => "Listen only",
            (false, _) => "Text connected",
        };
        let mut settings = false;
        egui::Frame::new()
            .fill(BAR_BG)
            .corner_radius(8)
            .inner_margin(egui::Margin::same(9))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                if voice_started {
                    ui.label(RichText::new(status).color(CONNECTED).strong());
                    ui.label(self.rooms.current_name());
                    if self.voice_activation == VoiceActivation::PushToTalk
                        && !call.muted
                        && can_speak
                    {
                        ui.weak("Hold F8 to talk in this window");
                    }
                } else {
                    ui.weak(status);
                }
                if let Some(error) = &call.audio_error {
                    ui.colored_label(ERROR, error);
                }
                ui.separator();
                ui.label(RichText::new(&self.form.name).strong());
                ui.horizontal_wrapped(|ui| {
                    if voice_started {
                        if ui
                            .add_enabled(
                                !call.microphone_pending
                                    && !call.stop.load(Relaxed)
                                    && (can_speak || !call.muted),
                                egui::Button::new(if call.microphone_pending {
                                    "Mic…"
                                } else if call.muted {
                                    "Mic off"
                                } else {
                                    "Mic on"
                                }),
                            )
                            .on_hover_text(if call.muted {
                                "Enable microphone"
                            } else {
                                "Mute microphone"
                            })
                            .clicked()
                            && call.voice.set_microphone(call.muted)
                        {
                            call.microphone_pending = true;
                            call.voice.set_muted(true);
                            call.audio_error = None;
                        }
                        if ui
                            .button(if call.deafened { "Undeafen" } else { "Deafen" })
                            .clicked()
                        {
                            call.deafened = !call.deafened;
                            call.voice.set_deafened(call.deafened);
                        }
                        ui.menu_button("Audio", |ui| {
                            if ui.button("Output volume").clicked() {
                                self.peer_volume_window = true;
                                ui.close();
                            }
                            if ui.button("Audio diagnostics").clicked() {
                                call.voice.reset_peaks();
                                call.voice.set_metering(true);
                                self.audio_diagnostics = true;
                                ui.close();
                            }
                        });
                    }
                    settings = ui.button("Settings").clicked();
                });
                if ui
                    .add_enabled(
                        !call.stop.load(Relaxed),
                        egui::Button::new(RichText::new("Disconnect").color(ERROR)),
                    )
                    .clicked()
                {
                    call.stop.store(true, Relaxed);
                    call.voice.set_muted(true);
                    call.voice.stop();
                }
            });
        if settings {
            self.open_settings(context);
        }
    }

    fn server_title(&self) -> &str {
        self.bookmarks
            .iter()
            .find(|bookmark| bookmark.server.address == self.form.address.trim())
            .map_or("Club Voice server", |bookmark| bookmark.title.as_str())
    }

    fn clear_history(&mut self) {
        self.chat_history.clear();
        self.history_notice = None;
        self.history_pending = false;
    }

    fn load_history(&mut self) {
        self.clear_history();
        if !self.rooms.can_use_current_room() {
            self.history_notice =
                Some("History is unavailable with your current room permissions.".into());
            return;
        }
        self.history_pending = self
            .rooms
            .current_room_id()
            .is_some_and(|room| self.rooms.request_history(room));
        if !self.history_pending {
            self.history_notice = Some("Could not request room history. Try again.".into());
        }
    }

    fn conversation(&mut self, ui: &mut egui::Ui) {
        ui.set_min_height(ui.available_height());
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut self.conversation_view,
                Conversation::Chat,
                format!("Room chat · {}", self.rooms.current_name()),
            );
            if ui
                .selectable_value(
                    &mut self.conversation_view,
                    Conversation::History,
                    "History",
                )
                .changed()
            {
                self.load_history();
            }
            ui.selectable_value(
                &mut self.conversation_view,
                Conversation::Activity,
                "Activity",
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.toggle_value(&mut self.show_details, "Details");
            });
        });
        ui.separator();
        if self.conversation_view == Conversation::History {
            if ui
                .add_enabled(!self.history_pending, egui::Button::new("Refresh history"))
                .clicked()
            {
                self.load_history();
            }
            if self.history_pending {
                ui.label("Loading saved messages…");
            }
            if let Some(notice) = &self.history_notice {
                ui.label(notice);
            }
        }
        let height = (ui.available_height()
            - if self.conversation_view == Conversation::Chat {
                42.0
            } else {
                0.0
            })
        .max(30.0);
        egui::ScrollArea::vertical()
            .id_salt(match self.conversation_view {
                Conversation::Activity => "activity",
                Conversation::Chat => "room chat",
                Conversation::History => "room history",
            })
            .max_height(height)
            .min_scrolled_height(height)
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| match self.conversation_view {
                Conversation::Activity => {
                    for event in &self.activity {
                        ui.label(event);
                    }
                }
                Conversation::Chat => {
                    for (sender, text) in &self.messages {
                        chat_row(ui, sender, text);
                    }
                }
                Conversation::History => {
                    for line in &self.chat_history {
                        chat_row(ui, &line.sender, &line.text);
                    }
                }
            });
        if self.conversation_view != Conversation::Chat {
            return;
        }
        if !self.rooms.can_use_current_room() {
            ui.label(if self.rooms.current_room_id().is_none() {
                "Loading room…"
            } else {
                "You no longer have access to this room. Select another room to continue."
            });
            return;
        }
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 75.0).max(120.0);
            let input = ui.add_enabled(
                !self.chat_pending,
                egui::TextEdit::singleline(&mut self.draft)
                    .hint_text("Write a message…")
                    .desired_width(width),
            );
            if ui
                .add_enabled(
                    !self.chat_pending,
                    egui::Button::new(if self.chat_pending {
                        "Sending…"
                    } else {
                        "Send"
                    }),
                )
                .clicked()
                || (input.lost_focus() && ui.input(|keys| keys.key_pressed(egui::Key::Enter)))
            {
                self.send_message();
                input.request_focus();
            }
        });
    }

    fn settings_window(&mut self, context: &egui::Context) {
        let mut open = self.settings;
        let previous_activation = (self.voice_activation, self.activation_threshold);
        egui::Window::new("Audio settings")
            .open(&mut open)
            .collapsible(false)
            .default_width(430.0)
            .show(context, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.playback_settings, false, "Capture");
                    ui.selectable_value(&mut self.playback_settings, true, "Playback");
                });
                ui.separator();
                if ui
                    .add_enabled(!self.scanning_devices, egui::Button::new("Refresh devices"))
                    .clicked()
                {
                    self.refresh_devices(context);
                }
                if self.scanning_devices {
                    ui.label("Checking audio devices…");
                }
                if let Some(error) = &self.device_error {
                    ui.colored_label(ERROR, error);
                }
                if let Some(devices) = &self.devices {
                    let (index, label, list) = if self.playback_settings {
                        (1, "Output device", &devices.outputs)
                    } else {
                        (0, "Input device", &devices.inputs)
                    };
                    ui.add_enabled_ui(
                        self.call.is_none() && self.microphone_test.is_none(),
                        |ui| {
                            select_device(ui, label, &mut self.selected_devices[index], list);
                        },
                    );
                    if self.call.is_some() {
                        ui.label("Disconnect to change devices.");
                    }
                }
                if let Some(call) = &self.call
                    && let Some((input, output)) = &call.voice_devices
                {
                    ui.label(if self.playback_settings {
                        output
                    } else {
                        input
                    });
                    if self.playback_settings {
                        ui.add(
                            egui::Slider::new(&mut self.volume, 0..=100)
                                .suffix("%")
                                .text("Voice volume"),
                        );
                        call.voice
                            .set_peer_volume(if self.local_mute { 0 } else { self.volume });
                    }
                }
                if !self.playback_settings {
                    ui.separator();
                    ui.label("Microphone activation");
                    ui.radio_value(
                        &mut self.voice_activation,
                        VoiceActivation::OpenMic,
                        "Open mic",
                    );
                    ui.radio_value(
                        &mut self.voice_activation,
                        VoiceActivation::VoiceActivity,
                        "Voice activity",
                    );
                    ui.radio_value(
                        &mut self.voice_activation,
                        VoiceActivation::PushToTalk,
                        "Push to talk · F8",
                    );
                    match self.voice_activation {
                        VoiceActivation::VoiceActivity => {
                            ui.add(
                                egui::Slider::new(&mut self.activation_threshold, -60..=-15)
                                    .suffix(" dB")
                                    .text("Activation threshold"),
                            );
                        }
                        VoiceActivation::PushToTalk => {
                            ui.weak("Hold F8 while the Club Voice window has focus.");
                        }
                        VoiceActivation::OpenMic => {}
                    }
                    if self.call.is_none() {
                        ui.separator();
                        if let Some(test) = &self.microphone_test {
                            ui.add(
                                egui::ProgressBar::new(test.peak as f32 / 32768.0)
                                    .text("Microphone level"),
                            );
                            if ui.button("Stop test").clicked() {
                                self.stop_microphone_test();
                            }
                        } else if ui.button("Test microphone · 15 s").clicked() {
                            self.start_microphone_test(context);
                        }
                        if let Some(error) = &self.microphone_test_error {
                            ui.colored_label(ERROR, error);
                        }
                    }
                }
            });
        if previous_activation != (self.voice_activation, self.activation_threshold)
            && let Some(call) = &self.call
        {
            call.voice
                .set_activation_threshold(self.voice_activity_threshold());
        }
        self.settings = open;
        if !open || self.playback_settings {
            self.stop_microphone_test();
        }
    }

    fn voice_activity_threshold(&self) -> Option<i32> {
        (self.voice_activation == VoiceActivation::VoiceActivity)
            .then_some(self.activation_threshold)
    }

    fn sync_capture(&self, context: &egui::Context) {
        if let Some(call) = &self.call {
            let pressed = self.voice_activation != VoiceActivation::PushToTalk
                || context.input(|input| {
                    input.focused
                        && !input.viewport().minimized.unwrap_or(false)
                        && input.key_down(egui::Key::F8)
                });
            call.voice.set_muted(
                call.stop.load(Relaxed)
                    || call.microphone_pending
                    || call.muted
                    || !self.rooms.can_speak()
                    || !pressed,
            );
        }
    }

    fn volume_window(&mut self, context: &egui::Context) {
        let Some(call) = &self.call else {
            return;
        };
        egui::Window::new("Output volume")
            .open(&mut self.peer_volume_window)
            .collapsible(false)
            .show(context, |ui| {
                ui.label("Volume on your device");
                ui.add(egui::Slider::new(&mut self.volume, 0..=100).suffix("%"));
                ui.checkbox(&mut self.local_mute, "Mute locally");
                if ui.button("Reset to 100%").clicked() {
                    self.volume = 100;
                    self.local_mute = false;
                }
                call.voice
                    .set_peer_volume(if self.local_mute { 0 } else { self.volume });
            });
    }

    fn individual_volume_window(&mut self, context: &egui::Context) {
        let Some((member, name)) = self.participant_volume_window.as_ref() else {
            return;
        };
        let Some(call) = &self.call else {
            return;
        };
        let mut open = true;
        let mut volume = call.voice.participant_volume(*member);
        egui::Window::new(format!("Volume · {name}"))
            .open(&mut open)
            .collapsible(false)
            .show(context, |ui| {
                if ui
                    .add(egui::Slider::new(&mut volume, 0..=100).suffix("%"))
                    .changed()
                {
                    call.voice.set_participant_volume(*member, volume);
                }
                if ui.button("Mute locally").clicked() {
                    call.voice.set_participant_volume(*member, 0);
                }
                if ui.button("Reset to 100%").clicked() {
                    call.voice.set_participant_volume(*member, 100);
                }
            });
        if !open {
            self.participant_volume_window = None;
        }
    }

    fn audio_diagnostics_window(&mut self, context: &egui::Context) {
        let Some(call) = self.call.as_ref() else {
            return;
        };
        let Some((input, output)) = call.voice_devices.as_ref() else {
            return;
        };
        let values = call.voice.diagnostics();
        let input_peak = 100.0 * values.microphone_peak as f64 / 32768.0;
        let received_peak = 100.0 * values.received_peak as f64 / 32768.0;
        let volume = if self.local_mute { 0 } else { self.volume };
        let report = format!(
            "Input: {input}\nOutput: {output}\nMicrophone peak: {input_peak:.2}%\nRemote peak before volume: {received_peak:.2}%\nMicrophone muted: {}\nDeafened: {}\nParticipant volume: {volume}%\nSent / decoded / rendered frames: {} / {} / {}\nCapture drops / playback queue full / device xruns: {} / {} / {}",
            call.voice.is_muted(),
            call.deafened,
            values.sent,
            values.decoded,
            values.rendered,
            values.capture_drops,
            values.playback_queue_full,
            values.device_xruns,
        );
        egui::Window::new("Audio diagnostics")
            .open(&mut self.audio_diagnostics)
            .collapsible(false)
            .default_width(460.0)
            .show(context, |ui| {
                ui.label(&report);
                ui.horizontal(|ui| {
                    if ui.button("Reset peaks").clicked() {
                        call.voice.reset_peaks();
                    }
                    if ui.button("Copy report").clicked() {
                        context.copy_text(report);
                    }
                });
            });
        if !self.audio_diagnostics {
            call.voice.set_metering(false);
        } else if !context.input(|input| input.viewport().minimized.unwrap_or(false)) {
            context.request_repaint_after(std::time::Duration::from_millis(500));
        }
    }
}

impl eframe::App for Desktop {
    fn update(&mut self, context: &egui::Context, _: &mut eframe::Frame) {
        self.receive();
        self.sync_capture(context);
        if self.call.is_none()
            && !self.form.club_seat
            && context.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::S))
        {
            self.show_join = true;
        }
        if let Some(call) = &self.call
            && context.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::D))
        {
            call.stop.store(true, Relaxed);
            call.voice.stop();
        }
        if self.call.is_none() && !self.form.club_seat {
            let path = context.input(|input| {
                input
                    .raw
                    .dropped_files
                    .iter()
                    .filter_map(|file| file.path.as_ref())
                    .find(|path| is_invitation(path))
                    .cloned()
            });
            if let Some(path) = path {
                self.pending_certificate = None;
                self.show_join = true;
                self.error = self
                    .form
                    .load_invitation(&path)
                    .err()
                    .map(|error| format!("Could not open the local invitation: {error}"));
            }
        }
        egui::TopBottomPanel::top("header")
            .frame(panel(BAR_BG, 10))
            .show(context, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Club Voice").size(23.0).strong());
                    if !self.form.club_seat {
                        ui.menu_button("Connection", |ui| {
                            if ui
                                .add_enabled(
                                    self.call.is_none(),
                                    egui::Button::new("Connect…  Ctrl+S"),
                                )
                                .clicked()
                            {
                                self.show_join = true;
                                ui.close();
                            }
                            if let Some(call) = &self.call
                                && ui
                                    .add_enabled(
                                        !call.stop.load(Relaxed),
                                        egui::Button::new("Disconnect  Ctrl+D"),
                                    )
                                    .clicked()
                            {
                                call.stop.store(true, Relaxed);
                                call.voice.stop();
                                ui.close();
                            }
                        });
                        if self.bookmark_store.is_some() {
                            self.bookmark_menu(ui);
                        }
                    }
                    if self
                        .call
                        .as_ref()
                        .is_none_or(|call| call.outgoing.is_none())
                        && ui.button("Settings").clicked()
                    {
                        self.open_settings(context);
                    }
                });
            });
        let joined = self
            .call
            .as_ref()
            .is_some_and(|call| call.outgoing.is_some());
        if joined {
            let server = self.server_title().to_owned();
            egui::SidePanel::left("navigation")
                .default_width(248.0)
                .width_range(210.0..=340.0)
                .resizable(true)
                .frame(panel(NAV_BG, 12))
                .show(context, |ui| {
                    egui::TopBottomPanel::bottom("call controls")
                        .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 8)))
                        .show_inside(ui, |ui| self.call_controls(ui, context));
                    if let Some(call) = &self.call {
                        let voice = call.voice_devices.is_some().then_some(&call.voice);
                        if let Some(participant) = self.rooms.sidebar(ui, voice, &server) {
                            self.participant_volume_window = Some(participant);
                        }
                    }
                });
            if self.show_details {
                egui::SidePanel::right("room details")
                    .default_width(218.0)
                    .width_range(175.0..=270.0)
                    .resizable(true)
                    .frame(panel(NAV_BG, 12))
                    .show(context, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("room details")
                            .show(ui, |ui| {
                                let voice = self
                                    .call
                                    .as_ref()
                                    .filter(|call| call.voice_devices.is_some())
                                    .map(|call| &call.voice);
                                self.rooms.details(ui, &server, &self.form.address, voice);
                                ui.separator();
                                self.rooms.participants(ui);
                            });
                    });
            }
        }
        egui::CentralPanel::default()
            .frame(panel(CHAT_BG, 15))
            .show(context, |ui| {
                if self.call.is_some()
                    && let Some(error) = &self.error
                {
                    ui.colored_label(ERROR, error);
                }
                match self.call.as_ref() {
                    Some(call) if call.stop.load(Relaxed) => {
                        ui.heading("Disconnecting…");
                    }
                    Some(call) if call.outgoing.is_none() => {
                        ui.heading("Connecting…");
                    }
                    Some(_) => self.conversation(ui),
                    None if self.show_join => {
                        ui.vertical_centered(|ui| {
                            ui.add_space(28.0);
                            egui::Frame::new()
                                .fill(NAV_BG)
                                .corner_radius(12)
                                .inner_margin(egui::Margin::same(22))
                                .show(ui, |ui| {
                                    ui.set_width(420.0);
                                    ui.with_layout(
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            if let Some(error) = &self.error {
                                                ui.colored_label(ERROR, error);
                                            }
                                            self.join_form(ui);
                                        },
                                    );
                                });
                        });
                    }
                    None => {
                        ui.vertical_centered(|ui| {
                            ui.add_space(48.0);
                            ui.heading("Disconnected");
                            if ui.button("Connect to a server").clicked() {
                                self.show_join = true;
                            }
                        });
                    }
                }
            });
        if self.settings {
            self.settings_window(context);
        }
        if self.manage_bookmarks && !self.form.club_seat {
            self.bookmarks_window(context);
        }
        if self.peer_volume_window {
            self.volume_window(context);
        }
        if self.participant_volume_window.is_some() {
            self.individual_volume_window(context);
        }
        if self.audio_diagnostics {
            self.audio_diagnostics_window(context);
        }
        self.rooms.windows(context);
        self.sync_capture(context);
    }
}

fn chat_row(ui: &mut egui::Ui, sender: &str, text: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(sender).strong().color(ACCENT));
        ui.label(text);
    });
}

fn panel(fill: Color32, vertical_padding: i8) -> egui::Frame {
    egui::Frame::new()
        .fill(fill)
        .inner_margin(egui::Margin::symmetric(14, vertical_padding))
}

fn field(ui: &mut egui::Ui, title: &str, value: &mut String, hint: &str) {
    ui.label(title);
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(290.0),
    );
    ui.end_row();
}

fn select_device(
    ui: &mut egui::Ui,
    label: &str,
    selected: &mut Option<String>,
    devices: &[String],
) {
    let clean_name = |device: &str| {
        device
            .rsplit_once("  [id=")
            .map_or_else(|| device.to_owned(), |(name, _)| name.to_owned())
    };
    egui::ComboBox::from_label(label)
        .width(285.0)
        .selected_text(
            selected
                .as_deref()
                .map_or_else(|| "System default".to_owned(), clean_name),
        )
        .show_ui(ui, |ui| {
            ui.selectable_value(selected, None, "System default");
            for device in devices {
                ui.selectable_value(selected, Some(device.clone()), clean_name(device));
            }
        });
}

fn connect_room(
    options: JoinOptions,
    events: &Events,
    stop: &AtomicBool,
    voice: VoiceControls,
    voice_done: mpsc::Receiver<VoiceCommand>,
) -> Result<()> {
    let mut recent_certificate = None;
    let ((socket, stream), server_key) = if let Some(certificate) = options.certificate {
        let certificate = match certificate {
            PrivateCertificate::File(path) => std::fs::read(path)
                .map_err(|error| format!("Could not read the certificate file: {error}"))?,
            PrivateCertificate::Invitation(bytes) => bytes,
        };
        let server_name = if options.server_name.is_empty() {
            options.address.host()
        } else {
            &options.server_name
        };
        let server_key = identity::server_key(&server_name.to_ascii_lowercase(), &certificate);
        if options.recent_address.is_some() {
            recent_certificate = Some(certificate.clone());
        }
        let socket = OnlineConnection::join_private(
            &options.address,
            server_name,
            certificate,
            &options.name,
            &options.password,
        )?;
        (socket, server_key)
    } else {
        let socket =
            match OnlineConnection::join_hosted(&options.address, &options.name, &options.password)
            {
                Ok(socket) => socket,
                Err(error)
                    if options.recent_address.is_some()
                        && options.address.host().parse::<std::net::IpAddr>().is_ok()
                        && matches!(error.downcast_ref::<quinn::ConnectionError>(),
                    Some(quinn::ConnectionError::TransportError(transport))
                    if matches!(u64::from(transport.code), 0x12a | 0x130)) =>
                {
                    let certificate = OnlineConnection::server_certificate(
                        &options.address,
                        LOCAL_CERTIFICATE_NAME,
                    )
                    .map_err(|_| error)?;
                    events.send(Event::ConfirmServer(certificate));
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
        let endpoint = format!("{}:{}", options.address.host(), options.address.port());
        (socket, identity::server_key("hosted", endpoint.as_bytes()))
    };
    if stop.load(Relaxed) {
        return headset::leave_online(&socket, stream);
    }
    if let Some(room) = options.club_room {
        let joined = socket.join_open_room(room).and_then(|reply| {
            let snapshot = reply.map_err(room_ui::error_text)?;
            if snapshot.current_room != room {
                return Err("The club server did not place this seat in its assigned room.".into());
            }
            Ok(snapshot)
        });
        if let Err(error) = joined {
            let _ = headset::leave_online(&socket, stream);
            return Err(format!("Assigned club room {room}: {error}").into());
        }
    }
    let (outgoing, mut chat) = socket.start_chat();
    let (rooms, mut room_updates) = socket.start_room_queries();
    let request = if options.club_seat {
        RoomRequest::List
    } else {
        match identity::credential(&server_key) {
            Ok(credential) => RoomRequest::Identify { credential },
            Err(_) => RoomRequest::List,
        }
    };
    let _ = rooms.try_send(RoomQuery::Control(request));
    let recent = options.recent_address.map(|address| {
        let mut server = RecentServer {
            address,
            name: options.name.clone(),
            certificate_name: options.server_name,
            certificate: recent_certificate,
            remember_password: options.remember_password,
        };
        let _ = server.save(&options.password);
        server
    });
    events.send(Event::Joined(outgoing, rooms, recent));
    let chat_events = events.clone();
    let chat_thread = thread::spawn(move || {
        while let Some(event) = chat.blocking_recv() {
            chat_events.send(Event::Chat(event));
        }
    });
    let room_events = events.clone();
    let room_thread = thread::spawn(move || {
        while let Some(update) = room_updates.blocking_recv() {
            room_events.send(Event::Rooms(update));
        }
    });
    let result = if options.playback {
        match headset::run_online_desktop_audio(
            &socket,
            stream,
            voice,
            voice_done,
            [options.devices[0].as_deref(), options.devices[1].as_deref()],
            |audio| events.send(Event::Audio(audio)),
        ) {
            Ok(()) => Ok(()),
            Err(error) => {
                events.send(Event::AudioUnavailable(error.to_string()));
                headset::keep_online_room(&socket, stream, || stop.load(Relaxed))
            }
        }
    } else {
        headset::keep_online_room(&socket, stream, || stop.load(Relaxed))
    };
    let departed = headset::leave_online(&socket, stream);
    drop(socket);
    let _ = chat_thread.join();
    let _ = room_thread.join();
    result.and(departed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn room_snapshot(room: u32) -> club_voice_protocol::online::rooms::Snapshot {
        use club_voice_protocol::online::rooms::{Role, Room, RoomAccess, Snapshot};
        Snapshot {
            current_room: room,
            member_id: 1,
            role: Role::Member,
            voice_epoch: u64::from(room),
            temporary_rooms_enabled: false,
            room_chat_submission: true,
            voice_presence_supported: false,
            server_voice_supported: false,
            server_bans_supported: false,
            role_selection_supported: false,
            groups_supported: false,
            extra_rights: None,
            groups: None,
            chat_deletion_supported: false,
            bans: None,
            rooms: vec![Room {
                id: room,
                name: "Team A".into(),
                parent: None,
                access: RoomAccess::default(),
                locked: false,
                temporary: false,
                members: vec![],
            }],
        }
    }

    #[test]
    fn push_to_talk_stops_on_focus_loss() {
        let mut desktop = Desktop::new();
        let (voice, _commands) = VoiceControls::new();
        desktop.rooms.update(Ok(Ok(room_snapshot(1))));
        desktop.voice_activation = VoiceActivation::PushToTalk;
        desktop.call = Some(Call {
            stop: Arc::new(AtomicBool::new(false)),
            voice: voice.clone(),
            outgoing: None,
            voice_devices: None,
            microphone_pending: false,
            audio_error: None,
            muted: false,
            deafened: false,
        });
        let context = egui::Context::default();
        let f8 = egui::Event::Key {
            key: egui::Key::F8,
            physical_key: Some(egui::Key::F8),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        for (focused, events, muted) in [
            (true, vec![], true),
            (true, vec![f8], false),
            (false, vec![egui::Event::WindowFocused(false)], true),
            (true, vec![egui::Event::WindowFocused(true)], true),
        ] {
            let _ = context.run(
                egui::RawInput {
                    focused,
                    events,
                    ..Default::default()
                },
                |context| desktop.sync_capture(context),
            );
            assert_eq!(voice.is_muted(), muted);
        }
    }

    #[test]
    fn chat_echo_waits_for_server_acceptance() {
        let mut desktop = Desktop::new();
        desktop.rooms.update(Ok(Ok(room_snapshot(1))));
        desktop.draft = "Team message".into();
        for reply in [ChatSubmitReply::RoomUnavailable, ChatSubmitReply::Accepted] {
            let accepted = reply == ChatSubmitReply::Accepted;
            desktop.chat_pending = true;
            desktop
                .sender
                .send(Event::Rooms(RoomUpdate::Chat {
                    room: 1,
                    text: "Team message".into(),
                    reply: Ok(reply),
                }))
                .unwrap();
            desktop.receive();
            assert!(!desktop.chat_pending);
            assert_eq!(desktop.draft.is_empty(), accepted);
            assert_eq!(desktop.messages.len(), usize::from(accepted));
        }
    }

    #[test]
    fn moving_rooms_drops_the_previous_chat_and_draft() {
        let mut desktop = Desktop::new();
        desktop.rooms.update(Ok(Ok(room_snapshot(1))));
        desktop.message("Player".into(), "From the first room".into());
        desktop.draft = "Private draft".into();
        desktop
            .sender
            .send(Event::Rooms(RoomUpdate::Control(Ok(Ok(room_snapshot(2))))))
            .unwrap();
        desktop.receive();

        assert_eq!(desktop.rooms.current_room_id(), Some(2));
        assert!(desktop.messages.is_empty());
        assert!(desktop.draft.is_empty());
    }

    #[test]
    fn presence_refresh_survives_a_full_request_queue() {
        let (requests, mut queued) = tokio::sync::mpsc::channel(1);
        requests.try_send(RoomQuery::History(1)).unwrap();
        let mut rooms = room_ui::Rooms::default();
        rooms.connect(requests);

        rooms.refresh_presence();
        rooms.refresh_presence();
        assert!(matches!(queued.try_recv(), Ok(RoomQuery::History(1))));
        rooms.flush_presence();
        assert!(matches!(
            queued.try_recv(),
            Ok(RoomQuery::Control(RoomRequest::List))
        ));
        rooms.flush_presence();
        assert!(queued.try_recv().is_err());
    }

    #[test]
    fn initial_identity_conflict_still_loads_rooms() {
        let (requests, mut queued) = tokio::sync::mpsc::channel(1);
        let mut rooms = room_ui::Rooms::default();
        rooms.connect(requests);

        rooms.update(Ok(Err(
            club_voice_protocol::online::rooms::Error::IdentityInUse,
        )));

        assert!(matches!(
            queued.try_recv(),
            Ok(RoomQuery::Control(RoomRequest::List))
        ));
        assert!(rooms.notice().is_some());
    }

    #[test]
    fn opens_local_invitation_without_connecting_or_enabling_microphone() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let address = "192.168.1.32:40772".parse().unwrap();
        LocalInvite::new(address, vec![1])
            .unwrap()
            .write(file.as_file())
            .unwrap();
        let args = ["--invite", file.path().to_str().unwrap()].map(String::from);
        let (form, auto_join) = parse_prefilled_join(&args).unwrap().unwrap();
        assert_eq!(form.address, "192.168.1.32:40772");
        assert_eq!(form.server_name, LOCAL_CERTIFICATE_NAME);
        assert_eq!(form.invitation_certificate, Some(vec![1]));
        assert!(form.password.is_empty() && !auto_join);
    }

    #[test]
    fn club_preset_requires_a_seat_number_and_player_password_file() {
        let mut password = tempfile::NamedTempFile::new().unwrap();
        writeln!(password, "club-test-password").unwrap();
        let mut args = [
            "--club-seat",
            "192.168.1.25:40772",
            "club-voice.test",
            "club-voice.der",
            "12",
            password.path().to_str().unwrap(),
        ]
        .map(String::from);
        let (form, auto_join) = parse_prefilled_join(&args).unwrap().unwrap();
        assert!(form.club_seat);
        assert_eq!(form.name, "Machine 12");
        assert_eq!(form.password, "club-test-password");
        assert!(!auto_join);
        args[4] = "0".into();
        assert!(parse_prefilled_join(&args).is_err());
        args[4] = "12".into();
        assert!(parse_prefilled_join(&args[..5]).is_err());
        let mut tournament = args.to_vec();
        tournament.push("2".into());
        let (form, _) = parse_prefilled_join(&tournament).unwrap().unwrap();
        assert_eq!(form.club_room, Some(2));
    }
}
