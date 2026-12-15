use super::{ERROR, Result};
use club_voice_client::{headset::VoiceControls, online::RoomQuery};
use club_voice_protocol::online::rooms::{
    Error, Privilege, Reply, Request, Role, Room, RoomAccess, Snapshot,
};
use eframe::egui;
use std::collections::HashSet;
use tokio::sync::mpsc::Sender;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Selection {
    #[default]
    Server,
    Room(u32),
    Participant(u64),
}

#[derive(Default)]
pub(super) struct Rooms {
    requests: Option<Sender<RoomQuery>>,
    presence_pending: bool,
    snapshot: Option<Snapshot>,
    notice: Option<String>,
    locked_room: Option<(u32, String)>,
    join_password: String,
    management: bool,
    owner_password: String,
    new_name: String,
    new_password: String,
    new_parent: Option<u32>,
    new_access: RoomAccess,
    temporary_dialog: bool,
    temporary_name: String,
    temporary_password: String,
    editing: Option<u32>,
    edit_name: String,
    edit_password: String,
    edit_parent: Option<u32>,
    edit_access: RoomAccess,
    change_password: bool,
    confirm_delete: Option<(u32, String)>,
    moderation_target: Option<(u64, String)>,
    move_destination: Option<u32>,
    collapsed: HashSet<u32>,
    selection: Selection,
}

impl Rooms {
    pub(super) fn connect(&mut self, requests: Sender<RoomQuery>) {
        self.requests = Some(requests);
    }

    pub(super) fn update(&mut self, update: Result<Reply>) -> bool {
        match update {
            Ok(Ok(snapshot)) => {
                let changed = self
                    .snapshot
                    .as_ref()
                    .is_some_and(|prior| prior.current_room != snapshot.current_room);
                self.notice = None;
                self.collapsed
                    .retain(|id| snapshot.rooms.iter().any(|room| room.id == *id));
                if changed {
                    self.selection = Selection::Room(snapshot.current_room);
                }
                self.snapshot = Some(snapshot);
                changed
            }
            Ok(Err(error)) => {
                if self.snapshot.is_none() && matches!(error, Error::IdentityInUse) {
                    self.refresh_presence();
                }
                self.notice = Some(error_text(error).into());
                false
            }
            Err(error) => {
                self.notice = Some(error.to_string());
                false
            }
        }
    }

    pub(super) fn current_name(&self) -> &str {
        self.current_room()
            .map_or("Lobby", |room| room.name.as_str())
    }

    pub(super) fn current_room_id(&self) -> Option<u32> {
        self.snapshot.as_ref().map(|snapshot| snapshot.current_room)
    }

    pub(super) fn can_use_current_room(&self) -> bool {
        self.snapshot
            .as_ref()
            .zip(self.current_room())
            .is_some_and(|(snapshot, room)| room.access.can_enter(snapshot.role))
    }

    pub(super) fn request_history(&self, room: u32) -> bool {
        self.requests
            .as_ref()
            .is_some_and(|sender| sender.try_send(RoomQuery::History(room)).is_ok())
    }

    pub(super) fn supports_chat_submission(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.room_chat_submission)
    }

    pub(super) fn submit_chat(&self, room: u32, text: String) -> bool {
        self.requests
            .as_ref()
            .is_some_and(|sender| sender.try_send(RoomQuery::Chat { room, text }).is_ok())
    }

    pub(super) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub(super) fn participants(&mut self, ui: &mut egui::Ui) {
        let Some(room) = self.current_room() else {
            return;
        };
        ui.label(egui::RichText::new(format!("In this room · {}", room.members.len())).strong());
        let mut selection = None;
        for participant in &room.members {
            if ui
                .selectable_label(
                    self.selection == Selection::Participant(participant.id),
                    &participant.name,
                )
                .clicked()
            {
                selection = Some(Selection::Participant(participant.id));
            }
        }
        if let Some(selection) = selection {
            self.selection = selection;
        }
    }

    fn current_room(&self) -> Option<&club_voice_protocol::online::rooms::Room> {
        let snapshot = self.snapshot.as_ref()?;
        snapshot
            .rooms
            .iter()
            .find(|room| room.id == snapshot.current_room)
    }

    pub(super) fn voice_epoch(&self) -> Option<u64> {
        self.snapshot.as_ref().map(|snapshot| snapshot.voice_epoch)
    }

    pub(super) fn can_speak(&self) -> bool {
        self.snapshot
            .as_ref()
            .zip(self.current_room())
            .is_some_and(|(snapshot, room)| {
                room.access.can_enter(snapshot.role) && room.access.can_speak(snapshot.role)
            })
    }

    pub(super) fn details(
        &self,
        ui: &mut egui::Ui,
        server: &str,
        address: &str,
        voice: Option<&VoiceControls>,
    ) {
        let Some(snapshot) = &self.snapshot else {
            ui.heading(server);
            ui.label("Loading rooms…");
            return;
        };
        match self.selection {
            Selection::Room(id) => {
                if let Some(room) = snapshot.rooms.iter().find(|room| room.id == id) {
                    ui.heading(&room.name);
                    ui.label(format!("Participants · {}", room.members.len()));
                    ui.label(if room.locked {
                        "Password required"
                    } else {
                        "No room password"
                    });
                    ui.label(if room.access.can_enter(snapshot.role) {
                        "You can join this room"
                    } else {
                        "Entry restricted by role"
                    });
                    ui.label(if room.access.can_speak(snapshot.role) {
                        "You can speak in this room"
                    } else {
                        "Listen only for your role"
                    });
                    if room.temporary {
                        ui.label("Temporary room");
                    }
                    return;
                }
            }
            Selection::Participant(id) => {
                if let Some((room, person)) = snapshot.rooms.iter().find_map(|room| {
                    room.members
                        .iter()
                        .find(|person| person.id == id)
                        .map(|person| (room, person))
                }) {
                    ui.heading(&person.name);
                    ui.label(format!("Room · {}", room.name));
                    ui.label(format!("Role · {}", role_name(person.role)));
                    if let Some(voice) = voice
                        .filter(|_| room.id == snapshot.current_room && id != snapshot.member_id)
                    {
                        let mut volume = voice.participant_volume(id);
                        if ui
                            .add(
                                egui::Slider::new(&mut volume, 0..=100)
                                    .suffix("%")
                                    .text("Local volume"),
                            )
                            .changed()
                        {
                            voice.set_participant_volume(id, volume);
                        }
                    }
                    return;
                }
            }
            Selection::Server => {}
        }
        ui.heading(server);
        if server != address {
            ui.label(address);
        }
        ui.label(format!(
            "Participants · {}",
            snapshot
                .rooms
                .iter()
                .map(|room| room.members.len())
                .sum::<usize>()
        ));
        ui.label(format!("Rooms · {}", snapshot.rooms.len()));
        ui.label(format!("Your role · {}", role_name(snapshot.role)));
    }

    fn request(&mut self, request: Request) {
        if let Some(sender) = &self.requests {
            self.notice = sender
                .try_send(RoomQuery::Control(request))
                .err()
                .map(|_| "Room controls are busy. Try again.".into());
        }
    }

    pub(super) fn refresh_presence(&mut self) {
        self.presence_pending = true;
        self.flush_presence();
    }

    pub(super) fn flush_presence(&mut self) {
        if self.presence_pending {
            self.presence_pending = self.requests.as_ref().is_some_and(|sender| {
                matches!(
                    sender.try_send(RoomQuery::Control(Request::List)),
                    Err(tokio::sync::mpsc::error::TrySendError::Full(_))
                )
            });
        }
    }

    pub(super) fn sidebar(
        &mut self,
        ui: &mut egui::Ui,
        voice: Option<&VoiceControls>,
        server: &str,
    ) -> Option<(u64, String)> {
        let mut requested = None;
        let mut selected_volume = None;
        if let Some(snapshot) = &self.snapshot {
            let root = ui.selectable_label(self.selection == Selection::Server, server);
            if root.clicked() {
                self.selection = Selection::Server;
            }
            root.context_menu(|ui| {
                if snapshot.role.can_create_rooms() && ui.button("Create room…").clicked() {
                    self.new_parent = None;
                    self.management = true;
                    ui.close();
                }
                if ui.button("Expand all").clicked() {
                    self.collapsed.clear();
                    ui.close();
                }
                if ui.button("Collapse all").clicked() {
                    self.collapsed
                        .extend(snapshot.rooms.iter().map(|room| room.id));
                    ui.close();
                }
            });
            egui::ScrollArea::vertical()
                .max_height((ui.available_height() - 88.0).max(40.0))
                .show(ui, |ui| {
                    let mut hidden_below = None;
                    for (room, depth) in room_tree(&snapshot.rooms) {
                        if hidden_below.is_some_and(|parent_depth| depth > parent_depth) {
                            continue;
                        }
                        hidden_below = None;
                        let active = room.id == snapshot.current_room;
                        let suffix = match (room.access.can_enter(snapshot.role), room.locked) {
                            (false, _) => " · Restricted",
                            (true, true) => " · Locked",
                            (true, false) => "",
                        };
                        let temporary = if room.temporary { " · Temporary" } else { "" };
                        let label = format!("{}{suffix}{temporary}", room.name);
                        let label = if active {
                            egui::RichText::new(label).strong().color(super::CONNECTED)
                        } else {
                            egui::RichText::new(label)
                        };
                        let indent = depth.min(8) as f32 * 12.0;
                        let has_children = snapshot
                            .rooms
                            .iter()
                            .any(|child| child.parent == Some(room.id));
                        let expandable = has_children || !room.members.is_empty();
                        let can_join = !active && room.access.can_enter(snapshot.role);
                        ui.horizontal(|ui| {
                            ui.add_space(indent);
                            if expandable
                                && ui
                                    .small_button(if self.collapsed.contains(&room.id) {
                                        "+"
                                    } else {
                                        "−"
                                    })
                                    .on_hover_text("Expand or collapse room")
                                    .clicked()
                                && !self.collapsed.remove(&room.id)
                            {
                                self.collapsed.insert(room.id);
                            }
                            let button = ui.add(
                                egui::Button::new(label)
                                    .selected(self.selection == Selection::Room(room.id))
                                    .min_size(egui::vec2(ui.available_width(), 29.0)),
                            );
                            if button.clicked() || button.secondary_clicked() {
                                self.selection = Selection::Room(room.id);
                            }
                            if button.double_clicked() && can_join {
                                requested = Some((room.id, room.name.clone(), room.locked));
                            }
                            button.context_menu(|ui| {
                                if ui
                                    .add_enabled(can_join, egui::Button::new("Join room"))
                                    .clicked()
                                {
                                    requested = Some((room.id, room.name.clone(), room.locked));
                                    ui.close();
                                }
                                if snapshot.role.can_create_rooms()
                                    && !room.temporary
                                    && ui.button("Create subroom…").clicked()
                                {
                                    self.new_parent = Some(room.id);
                                    self.management = true;
                                    ui.close();
                                }
                                if snapshot.role == Role::Owner && custom_room(room) {
                                    if ui.button("Edit room…").clicked() {
                                        self.editing = Some(room.id);
                                        self.edit_name.clone_from(&room.name);
                                        self.edit_parent = room.parent;
                                        self.edit_access = room.access;
                                        self.edit_password.clear();
                                        self.change_password = false;
                                        self.confirm_delete = None;
                                        self.management = true;
                                        ui.close();
                                    }
                                    if ui
                                        .add_enabled(
                                            !has_children && room.members.is_empty(),
                                            egui::Button::new("Delete room…"),
                                        )
                                        .clicked()
                                    {
                                        self.confirm_delete = Some((room.id, room.name.clone()));
                                        self.editing = None;
                                        self.management = true;
                                        ui.close();
                                    }
                                }
                            });
                        });
                        if self.collapsed.contains(&room.id) {
                            hidden_below = Some(depth);
                            continue;
                        }
                        for participant in &room.members {
                            ui.horizontal(|ui| {
                                ui.add_space(indent + 12.0);
                                let participant_voice = voice
                                    .filter(|_| active && participant.id != snapshot.member_id);
                                let can_moderate =
                                    snapshot.role.can_moderate_member(participant.role);
                                let response = ui.selectable_label(
                                    self.selection == Selection::Participant(participant.id),
                                    &participant.name,
                                );
                                if response.clicked() || response.secondary_clicked() {
                                    self.selection = Selection::Participant(participant.id);
                                }
                                if participant_voice.is_some() || can_moderate {
                                    response.context_menu(|ui| {
                                        if let Some(voice) = participant_voice {
                                            if ui.button("Adjust volume…").clicked() {
                                                selected_volume = Some((
                                                    participant.id,
                                                    participant.name.clone(),
                                                ));
                                                ui.close();
                                            }
                                            let muted =
                                                voice.participant_volume(participant.id) == 0;
                                            if ui
                                                .button(if muted {
                                                    "Reset volume to 100%"
                                                } else {
                                                    "Mute locally"
                                                })
                                                .clicked()
                                            {
                                                voice.set_participant_volume(
                                                    participant.id,
                                                    if muted { 100 } else { 0 },
                                                );
                                                ui.close();
                                            }
                                        }
                                        if can_moderate
                                            && ui.button("Move or remove participant…").clicked()
                                        {
                                            self.moderation_target =
                                                Some((participant.id, participant.name.clone()));
                                            self.move_destination = None;
                                            ui.close();
                                        }
                                    });
                                }
                            });
                        }
                    }
                });
        } else {
            ui.label("Lobby");
        }
        if let Some((room, name, locked)) = requested {
            if locked {
                self.locked_room = Some((room, name));
                self.join_password.clear();
            } else {
                self.request(Request::Join {
                    room,
                    password: String::new(),
                });
            }
        }
        if ui.small_button("Refresh rooms").clicked() {
            self.request(Request::List);
        }
        if self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.temporary_rooms_enabled)
            && ui.small_button("Create temporary room").clicked()
        {
            self.temporary_dialog = true;
        }
        if self.snapshot.is_some() && ui.small_button("Manage rooms").clicked() {
            self.management = true;
            self.request(Request::List);
        }
        if let Some(notice) = &self.notice {
            ui.colored_label(ERROR, notice);
        }
        selected_volume
    }

    pub(super) fn windows(&mut self, context: &egui::Context) {
        if self.temporary_dialog {
            let mut submitted = false;
            egui::Window::new("Create temporary room")
                .open(&mut self.temporary_dialog)
                .collapsible(false)
                .show(context, |ui| {
                    ui.label("Room name");
                    ui.text_edit_singleline(&mut self.temporary_name);
                    ui.label("Room password (optional, at least 16 bytes)");
                    ui.add(egui::TextEdit::singleline(&mut self.temporary_password).password(true));
                    ui.label("Closes after five minutes without participants.");
                    submitted = ui.button("Create and join").clicked();
                });
            if submitted {
                self.temporary_dialog = false;
                let request = Request::CreateTemporary {
                    name: std::mem::take(&mut self.temporary_name),
                    password: std::mem::take(&mut self.temporary_password),
                };
                self.request(request);
            }
            if !self.temporary_dialog {
                self.temporary_password.clear();
            }
        }
        if let Some((room, name)) = self.locked_room.clone() {
            let mut open = true;
            let mut submit = false;
            egui::Window::new(format!("Join {name}"))
                .open(&mut open)
                .collapsible(false)
                .show(context, |ui| {
                    ui.label("Room password");
                    ui.add(egui::TextEdit::singleline(&mut self.join_password).password(true));
                    submit = ui.button("Join room").clicked();
                });
            if submit {
                let password = std::mem::take(&mut self.join_password);
                self.request(Request::Join { room, password });
            }
            if submit || !open {
                self.locked_room = None;
                self.join_password.clear();
            }
        }
        if self.management {
            self.management_window(context);
        }
        self.moderation_window(context);
    }

    fn moderation_window(&mut self, context: &egui::Context) {
        let Some((member, name)) = self.moderation_target.clone() else {
            return;
        };
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        if !snapshot
            .rooms
            .iter()
            .flat_map(|room| &room.members)
            .any(|person| person.id == member && snapshot.role.can_moderate_member(person.role))
        {
            self.moderation_target = None;
            return;
        }
        let mut open = true;
        let mut request = None;
        egui::Window::new(format!("Moderate · {name}"))
            .open(&mut open)
            .collapsible(false)
            .show(context, |ui| {
                select_room(
                    ui,
                    "move_destination",
                    &room_tree(&snapshot.rooms),
                    &mut self.move_destination,
                    "Choose destination",
                    false,
                    None,
                );
                if let Some(room) = self.move_destination
                    && ui.button("Move participant").clicked()
                {
                    request = Some(Request::Move { member, room });
                }
                if ui.button("Remove from server").clicked() {
                    request = Some(Request::Kick { member });
                }
            });
        if !open || request.is_some() {
            self.moderation_target = None;
        }
        if let Some(request) = request {
            self.request(request);
        }
    }

    fn management_window(&mut self, context: &egui::Context) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let role = snapshot.role;
        let tree = room_tree(&snapshot.rooms);
        let mut action = None;
        egui::Window::new("Room management")
            .open(&mut self.management)
            .collapsible(false)
            .vscroll(true)
            .default_width(440.0)
            .show(context, |ui| {
                if role != Role::Owner {
                    ui.label("Server owner password");
                    ui.add(egui::TextEdit::singleline(&mut self.owner_password).password(true));
                    if ui.button("Authenticate as owner").clicked() {
                        action = Some(Request::AuthenticateOwner {
                            credential: std::mem::take(&mut self.owner_password),
                        });
                    }
                }
                if role.can_create_rooms() {
                    ui.separator();
                    ui.label("New room name");
                    ui.text_edit_singleline(&mut self.new_name);
                    select_parent(ui, "new_room_parent", &tree, &mut self.new_parent, None);
                    edit_access(ui, &mut self.new_access);
                    ui.label("Room password (optional, at least 16 bytes)");
                    ui.add(egui::TextEdit::singleline(&mut self.new_password).password(true));
                    if ui.button("Create room").clicked() {
                        action = Some(Request::Create {
                            name: std::mem::take(&mut self.new_name),
                            password: std::mem::take(&mut self.new_password),
                            parent: self.new_parent,
                            access: self.new_access,
                        });
                    }
                }
                if role == Role::Owner {
                    ui.separator();
                    ui.heading("Custom rooms");
                    for &(room, depth) in tree.iter().filter(|(room, _)| custom_room(room)) {
                        ui.horizontal(|ui| {
                            ui.add_space(depth.min(8) as f32 * 12.0);
                            ui.label(&room.name);
                            if ui.small_button("Edit").clicked() {
                                self.editing = Some(room.id);
                                self.edit_name.clone_from(&room.name);
                                self.edit_parent = room.parent;
                                self.edit_access = room.access;
                                self.edit_password.clear();
                                self.change_password = false;
                                self.confirm_delete = None;
                            }
                            if ui
                                .add_enabled(
                                    room.members.is_empty()
                                        && !tree
                                            .iter()
                                            .any(|(child, _)| child.parent == Some(room.id)),
                                    egui::Button::new("Delete").small(),
                                )
                                .clicked()
                            {
                                self.confirm_delete = Some((room.id, room.name.clone()));
                                self.editing = None;
                            }
                        });
                    }
                    if let Some(room) = self.editing {
                        ui.label("Room name");
                        ui.text_edit_singleline(&mut self.edit_name);
                        select_parent(
                            ui,
                            "edit_room_parent",
                            &tree,
                            &mut self.edit_parent,
                            Some(room),
                        );
                        edit_access(ui, &mut self.edit_access);
                        ui.checkbox(&mut self.change_password, "Change room password");
                        if self.change_password {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.edit_password)
                                    .password(true)
                                    .hint_text("Leave blank to unlock"),
                            );
                        }
                        ui.horizontal(|ui| {
                            if ui.button("Save room").clicked() {
                                action = Some(Request::Edit {
                                    room,
                                    name: self.edit_name.clone(),
                                    password: self
                                        .change_password
                                        .then(|| std::mem::take(&mut self.edit_password)),
                                    parent: self.edit_parent,
                                    access: self.edit_access,
                                });
                                self.editing = None;
                            }
                            if ui.button("Cancel").clicked() {
                                self.editing = None;
                                self.edit_password.clear();
                            }
                        });
                    }
                    if let Some((room, name)) = self.confirm_delete.clone() {
                        ui.horizontal(|ui| {
                            ui.label(format!("Delete {name}?"));
                            if ui.button("Delete room").clicked() {
                                action = Some(Request::Delete { room });
                                self.confirm_delete = None;
                            }
                            if ui.button("Cancel").clicked() {
                                self.confirm_delete = None;
                            }
                        });
                    }
                }
                if role.can_moderate() {
                    ui.separator();
                    ui.heading("Participants");
                    for member in snapshot
                        .rooms
                        .iter()
                        .flat_map(|room| &room.members)
                        .filter(|member| role.can_moderate_member(member.role))
                    {
                        ui.horizontal(|ui| {
                            ui.label(&member.name);
                            if role == Role::Owner {
                                for (privilege, label, mut enabled) in [
                                    (
                                        Privilege::ManageRooms,
                                        "Can create rooms",
                                        member.role.can_create_rooms(),
                                    ),
                                    (Privilege::Moderate, "Moderator", member.role.can_moderate()),
                                ] {
                                    if ui.checkbox(&mut enabled, label).changed() {
                                        action = Some(Request::Grant {
                                            member: member.id,
                                            privilege,
                                            enabled,
                                        });
                                    }
                                }
                            }
                            if ui.small_button("Moderate").clicked() {
                                self.moderation_target = Some((member.id, member.name.clone()));
                                self.move_destination = None;
                            }
                        });
                    }
                }
                if let Some(notice) = &self.notice {
                    ui.colored_label(ERROR, notice);
                }
            });
        if let Some(action) = action {
            self.request(action);
        }
    }
}

fn custom_room(room: &Room) -> bool {
    room.id >= club_voice_protocol::DEFAULT_ROOMS.len() as u32 && !room.temporary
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

fn room_tree(rooms: &[Room]) -> Vec<(&Room, usize)> {
    fn children<'a>(
        rooms: &'a [Room],
        parent: Option<u32>,
        depth: usize,
        rows: &mut Vec<(&'a Room, usize)>,
    ) {
        for room in rooms.iter().filter(|room| room.parent == parent) {
            if rows.iter().any(|(seen, _)| seen.id == room.id) {
                continue;
            }
            rows.push((room, depth));
            children(rooms, Some(room.id), depth + 1, rows);
        }
    }
    let mut rows = Vec::with_capacity(rooms.len());
    children(rooms, None, 0, &mut rows);
    rows
}

fn edit_access(ui: &mut egui::Ui, access: &mut RoomAccess) {
    ui.checkbox(
        &mut access.manager_entry,
        "Only managers and owners can enter",
    );
    ui.checkbox(
        &mut access.manager_voice,
        "Only managers and owners can speak",
    );
}

fn select_parent(
    ui: &mut egui::Ui,
    id: &str,
    tree: &[(&Room, usize)],
    parent: &mut Option<u32>,
    editing: Option<u32>,
) {
    select_room(ui, id, tree, parent, "Server root", true, editing);
}

fn select_room(
    ui: &mut egui::Ui,
    id: &str,
    tree: &[(&Room, usize)],
    chosen: &mut Option<u32>,
    empty_label: &str,
    allow_root: bool,
    editing: Option<u32>,
) {
    let selected = tree.iter().find(|(room, _)| Some(room.id) == *chosen);
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected.map_or(empty_label, |(room, _)| &room.name))
        .show_ui(ui, |ui| {
            if allow_root {
                ui.selectable_value(chosen, None, empty_label);
            }
            let mut excluded_depth = None;
            for &(room, depth) in tree {
                if allow_root && room.temporary {
                    continue;
                }
                if excluded_depth.is_some_and(|ancestor| depth > ancestor) {
                    continue;
                }
                excluded_depth = None;
                if Some(room.id) == editing {
                    excluded_depth = Some(depth);
                    continue;
                }
                ui.horizontal(|ui| {
                    ui.add_space(depth.min(8) as f32 * 12.0);
                    ui.selectable_value(chosen, Some(room.id), &room.name);
                });
            }
        });
}

pub(super) fn error_text(error: Error) -> &'static str {
    match error {
        Error::InvalidRequest => "Check the room name and password.",
        Error::PermissionDenied => "Room management permission was denied.",
        Error::EntryRestricted => "Only room managers and owners can enter this room.",
        Error::WrongPassword => "Wrong room password.",
        Error::MissingRoom => "This room is no longer available.",
        Error::RoomFull => "This voice room is full.",
        Error::RoomLimit => "The room limit for this server or session has been reached.",
        Error::NameAlreadyUsed => "Another room at this level already uses this name.",
        Error::UnknownMember => "The participant has disconnected.",
        Error::StorageUnavailable => "The server could not save the room.",
        Error::Busy => "The server is busy. Try again in a moment.",
        Error::ProtectedRoom => "Built-in rooms cannot be edited or deleted.",
        Error::RoomOccupied => "Participants must leave the room before it can be deleted.",
        Error::RoomHasChildren => "Move or delete the subrooms first.",
        Error::InvalidParent => "Choose an existing parent outside this room and its subrooms.",
        Error::IdentityInUse => "This server identity is already connected.",
        Error::RoleLimit => "The server has reached its limit for this permission.",
        Error::BanLimit => "The server's ban list is full.",
        Error::UnknownBan => "That ban no longer exists.",
        Error::SharedStaffAddress => "That network address is shared with a protected participant.",
        Error::ResponseTooLarge => "The server could not fit the reply within the supported size.",
        Error::UnknownMessage => "That message was already deleted.",
    }
}
