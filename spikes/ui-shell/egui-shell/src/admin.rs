//! Server settings panel for the owner, room managers and moderators:
//! rooms and subrooms, room access, and who may manage rooms or moderate.
//!
//! All changes use requests authorized by the server.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AdminTab {
    #[default]
    Rooms,
    People,
    Bans,
}

/// Who may enter a room. v5 has one role-based rule: only people who
/// manage rooms (and the owner) may enter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessMode {
    Open,
    Password,
    Role,
    RoleAndPassword,
}

impl AccessMode {
    pub const ALL: [Self; 4] = [
        Self::Open,
        Self::Password,
        Self::Role,
        Self::RoleAndPassword,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open to all",
            Self::Password => "By password",
            Self::Role => "By role",
            Self::RoleAndPassword => "By role and password",
        }
    }

    pub fn caption(self) -> &'static str {
        match self {
            Self::Open => "Anyone on the server can come in",
            Self::Password => "Anyone who knows the room password",
            Self::Role => "Only room managers and the owner",
            Self::RoleAndPassword => "Only room managers and the owner, with the password",
        }
    }

    pub fn of(room: &model::Room) -> Self {
        match (room.access.manager_entry, room.locked) {
            (false, false) => Self::Open,
            (false, true) => Self::Password,
            (true, false) => Self::Role,
            (true, true) => Self::RoleAndPassword,
        }
    }

    pub fn needs_password(self) -> bool {
        matches!(self, Self::Password | Self::RoleAndPassword)
    }

    pub fn needs_role(self) -> bool {
        matches!(self, Self::Role | Self::RoleAndPassword)
    }
}

/// New room or changes to one, before Save.
#[derive(Debug, Clone)]
pub struct RoomForm {
    /// `None` makes a new room.
    pub room: Option<RoomId>,
    pub name: String,
    pub parent: Option<RoomId>,
    pub mode: AccessMode,
    pub password: String,
    /// Editing a room that already has a password: replace it only when ticked.
    pub new_password: bool,
    pub had_password: bool,
    /// Only room managers may speak.
    pub managers_speak: bool,
    pub error: Option<String>,
}

impl RoomForm {
    pub fn create(parent: Option<RoomId>) -> Self {
        Self {
            room: None,
            name: String::new(),
            parent,
            mode: AccessMode::Open,
            password: String::new(),
            new_password: true,
            had_password: false,
            managers_speak: false,
            error: None,
        }
    }

    pub fn edit(room: &model::Room) -> Self {
        Self {
            room: Some(room.id),
            name: room.name.clone(),
            parent: room.parent,
            mode: AccessMode::of(room),
            password: String::new(),
            new_password: !room.locked,
            had_password: room.locked,
            managers_speak: room.access.manager_voice,
            error: None,
        }
    }

    /// What is wrong before sending, or `None` when the form can be saved.
    pub fn problem(&self) -> Option<&'static str> {
        if !model::room_name_ok(self.name.trim()) {
            return Some("Enter a room name (up to 48 bytes)");
        }
        if self.mode.needs_password() && self.new_password {
            if self.password.is_empty() {
                return Some("Enter the room password");
            }
            if !model::room_password_ok(&self.password) {
                return Some("A room password has 16 to 128 characters");
            }
        }
        None
    }

    /// The request this form sends. Call only when `problem()` is `None`.
    pub fn action(&self) -> Action {
        let access = model::Access {
            manager_entry: self.mode.needs_role(),
            manager_voice: self.managers_speak,
        };
        let name = self.name.trim().to_string();
        let password = if !self.mode.needs_password() {
            String::new()
        } else {
            self.password.clone()
        };
        match self.room {
            None => Action::CreateRoom {
                name,
                password,
                parent: self.parent,
                access,
            },
            Some(room) => Action::EditRoom {
                room,
                name,
                password: if !self.mode.needs_password() {
                    // Removes a password the room had; nothing to do otherwise.
                    self.had_password.then(String::new)
                } else if self.new_password {
                    Some(password)
                } else {
                    None
                },
                parent: self.parent,
                access,
            },
        }
    }
}

#[derive(Default)]
pub struct AdminPanel {
    pub open: bool,
    pub tab: AdminTab,
    pub form: Option<RoomForm>,
    pub bans_loading: bool,
    bans: Option<club_voice_protocol::online::rooms::BanPage>,
}

pub struct BanForm {
    member: model::MemberId,
    name: String,
    reason: String,
    duration: Option<u32>,
    pub sending: bool,
}

impl BanForm {
    pub fn new(member: model::MemberId, name: String) -> Self {
        Self {
            member,
            name,
            reason: String::new(),
            duration: Some(3600),
            sending: false,
        }
    }

    fn reason_valid(&self) -> bool {
        let reason = self.reason.trim();
        !reason.is_empty() && reason.len() <= 160 && !reason.chars().any(char::is_control)
    }
}

/// Rooms in tree order with their depth: parents first, subrooms under them.
pub fn room_order(snapshot: &model::Snapshot) -> Vec<(usize, &model::Room)> {
    fn walk<'a>(
        snapshot: &'a model::Snapshot,
        parent: Option<RoomId>,
        depth: usize,
        out: &mut Vec<(usize, &'a model::Room)>,
    ) {
        for r in snapshot.rooms.iter().filter(|r| r.parent == parent) {
            if out.iter().any(|(_, seen)| seen.id == r.id) || depth > model::MAX_DEPTH {
                continue;
            }
            out.push((depth, r));
            walk(snapshot, Some(r.id), depth + 1, out);
        }
    }
    let mut out = Vec::new();
    walk(snapshot, None, 0, &mut out);
    // Rooms whose parent is missing still show, at the top level.
    for r in &snapshot.rooms {
        if !out.iter().any(|(_, seen)| seen.id == r.id) {
            out.push((0, r));
        }
    }
    out
}

/// `room` and every room under it, which cannot become its parent.
fn subtree(snapshot: &model::Snapshot, room: RoomId) -> Vec<RoomId> {
    let mut out = vec![room];
    let mut i = 0;
    while i < out.len() {
        let id = out[i];
        out.extend(
            snapshot
                .rooms
                .iter()
                .filter(|r| r.parent == Some(id) && !out.contains(&r.id))
                .map(|r| r.id)
                .collect::<Vec<_>>(),
        );
        i += 1;
    }
    out
}

pub fn can_open(role: Role) -> bool {
    role.manages_rooms() || role.moderates()
}

impl ShellApp {
    pub(crate) fn admin_window(&mut self, ctx: &egui::Context) {
        if !self.admin.open {
            return;
        }
        if !can_open(self.snap().role) || (!self.live && !self.demo) {
            self.admin = AdminPanel::default();
            return;
        }
        let mut close = false;
        let previous_tab = self.admin.tab;
        let modal = egui::Modal::new(egui::Id::unique("cv-admin"))
            .frame(popup_frame())
            .show(ctx, |ui| {
                ui.set_width(super::settings_width(ctx, 880.0));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr("Server settings")).strong().size(18.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(tr("Close")).clicked() {
                            close = true;
                        }
                    });
                });
                ui.horizontal(|ui| {
                    for (tab, label) in [
                        (AdminTab::Rooms, tr("Rooms")),
                        (AdminTab::People, tr("People and roles")),
                        (AdminTab::Bans, tr("Bans")),
                    ] {
                        ui.selectable_value(&mut self.admin.tab, tab, label);
                    }
                });
                ui.separator();
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                let max_h = super::settings_height(ctx);
                // Fixed height, so the panel does not jump when a form opens.
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .min_scrolled_height(max_h)
                    .max_height(max_h)
                    .show(ui, |ui| match self.admin.tab {
                        AdminTab::Rooms => self.admin_rooms(ui),
                        AdminTab::People => self.admin_people(ui),
                        AdminTab::Bans => self.admin_bans(ui),
                    });
            });
        if close || (modal.should_close() && self.admin.form.is_none()) {
            self.admin = AdminPanel::default();
        } else if previous_tab != AdminTab::Bans && self.admin.tab == AdminTab::Bans {
            self.request_bans(None);
        }
    }

    pub(crate) fn send_moderation(&mut self, tag: net::Tag, request: net::Request) -> bool {
        if self
            .online
            .as_ref()
            .is_some_and(|session| session.control(tag, request))
        {
            true
        } else {
            self.toast(tr("The server is busy. Try again."), "", true);
            false
        }
    }

    pub(crate) fn request_bans(&mut self, after: Option<u32>) {
        if self.live
            && self.snap().role.moderates()
            && self.snap().server_bans_supported
            && !self.admin.bans_loading
        {
            self.admin.bans_loading =
                self.send_moderation(net::Tag::ListBans, net::Request::ListBans { after });
        }
    }

    pub(crate) fn receive_ban_page(&mut self, page: club_voice_protocol::online::rooms::BanPage) {
        self.admin.bans_loading = false;
        if self.admin.open && self.snap().role.moderates() {
            self.admin.bans = Some(page);
        }
    }

    fn admin_bans(&mut self, ui: &mut egui::Ui) {
        if !self.live || !self.snap().role.moderates() || !self.snap().server_bans_supported {
            ui.label(tr("Ban list unavailable for this account or server."));
            return;
        }
        if ui
            .add_enabled(!self.admin.bans_loading, egui::Button::new(tr("Refresh")))
            .clicked()
        {
            self.request_bans(None);
        }
        let Some(page) = &self.admin.bans else { return };
        if page.entries.is_empty() {
            ui.label(tr("No active bans."));
        }
        let mut lift = None;
        for ban in &page.entries {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&ban.name).strong());
                if ui
                    .add_enabled(!self.admin.bans_loading, egui::Button::new(tr("Lift ban")))
                    .clicked()
                {
                    lift = Some(ban.id);
                }
            });
            ui.label(&ban.reason);
            let expires = ban
                .expires_at_unix_secs
                .and_then(|stamp| i64::try_from(stamp).ok())
                .and_then(|stamp| time::OffsetDateTime::from_unix_timestamp(stamp).ok());
            if let Some(expires) = expires {
                let stamp = format!(
                    "{} {:02}:{:02} UTC",
                    expires.date(),
                    expires.hour(),
                    expires.minute()
                );
                ui.label(trf("Expires {0}", &[&stamp]));
            } else {
                ui.label(tr("Permanent"));
            }
            ui.separator();
        }
        let next = page.next_after;
        if let Some(ban) = lift {
            self.admin.bans_loading =
                self.send_moderation(net::Tag::Unban, net::Request::Unban { ban });
        } else if let Some(after) = next
            && ui
                .add_enabled(!self.admin.bans_loading, egui::Button::new(tr("Next page")))
                .clicked()
        {
            self.request_bans(Some(after));
        }
    }

    pub(crate) fn ban_window(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.ban_form.take() else {
            return;
        };
        if !self.live || !self.snap().role.moderates() || !self.snap().server_bans_supported {
            return;
        }
        let mut cancel = false;
        let mut submit = false;
        let modal = egui::Modal::new(egui::Id::unique("cv-ban"))
            .frame(popup_frame())
            .show(ctx, |ui| {
                ui.set_width(340.0);
                ui.label(
                    RichText::new(trf("Ban {0}?", &[&form.name]))
                        .strong()
                        .size(16.0),
                );
                ui.add_enabled_ui(!form.sending, |ui| {
                    ui.label(tr("Reason"));
                    ui.text_edit_singleline(&mut form.reason);
                    ui.label(tr("Duration"));
                    for (duration, title) in [
                        (Some(3600), "1 hour"),
                        (Some(86400), "1 day"),
                        (Some(604800), "7 days"),
                        (None, "Permanent"),
                    ] {
                        ui.radio_value(&mut form.duration, duration, tr(title));
                    }
                    ui.horizontal(|ui| {
                        cancel = ui.button(tr("Cancel")).clicked();
                        submit = ui
                            .add_enabled(
                                form.reason_valid(),
                                egui::Button::new(tr("Ban participant")),
                            )
                            .clicked();
                    });
                });
            });
        if submit {
            form.sending = self.send_moderation(
                net::Tag::Ban,
                net::Request::Ban {
                    member: form.member,
                    duration_secs: form.duration,
                    reason: form.reason.trim().to_owned(),
                },
            );
        }
        if form.sending || (!cancel && !modal.should_close()) {
            self.ban_form = Some(form);
        }
    }

    fn admin_rooms(&mut self, ui: &mut egui::Ui) {
        let role = self.snap().role;
        let owner = role == Role::Owner;
        let rows: Vec<(usize, model::Room)> = room_order(self.snap())
            .into_iter()
            .map(|(d, r)| (d, r.clone()))
            .collect();
        ui.horizontal(|ui| {
            let blocked = (!role.manages_rooms()).then_some(tr("Only room managers and the owner"));
            let new = ui.add_enabled(blocked.is_none(), egui::Button::new(tr("New room")));
            let new = match blocked {
                Some(b) => new.on_disabled_hover_text(b),
                None => new,
            };
            if new.clicked() {
                self.admin.form = Some(RoomForm::create(None));
            }
            ui.label(
                RichText::new(tr(
                    "Order follows creation. Moving rooms up and down needs server support.",
                ))
                .small()
                .color(pal().dim),
            );
        });
        ui.add_space(4.0);
        if let Some(form) = self
            .admin
            .form
            .as_mut()
            .filter(|f| f.room.is_none() && f.parent.is_none())
        {
            let mut out = FormOut::default();
            room_form(ui, form, &rows, &mut out);
            self.form_out(out);
        }
        for (depth, room) in &rows {
            let fixed = model::is_builtin_room(room.id) || room.temporary;
            ui.horizontal(|ui| {
                ui.add_space(depth.min(&model::MAX_DEPTH).to_owned() as f32 * 18.0);
                ui.label(RichText::new(&room.name).strong());
                let mode = AccessMode::of(room);
                let mut tags = vec![tr(mode.label()).to_string()];
                if room.access.manager_voice {
                    tags.push(tr("managers speak").to_string());
                }
                if room.temporary {
                    tags.push(tr("temporary").to_string());
                }
                ui.label(RichText::new(tags.join(" · ")).small().color(pal().muted));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let why = if !owner {
                        Some(tr("Only the owner"))
                    } else if fixed {
                        Some(tr("Built-in and temporary rooms stay as they are"))
                    } else {
                        None
                    };
                    let del = ui.add_enabled(why.is_none(), egui::Button::new(tr("Delete")));
                    let del = match why {
                        Some(w) => del.on_disabled_hover_text(w),
                        None => del,
                    };
                    if del.clicked() {
                        self.confirm = Some(Confirm::DeleteRoom {
                            room: room.id,
                            name: room.name.clone(),
                        });
                    }
                    let edit = ui.add_enabled(why.is_none(), egui::Button::new(tr("Edit")));
                    let edit = match why {
                        Some(w) => edit.on_disabled_hover_text(w),
                        None => edit,
                    };
                    if edit.clicked() {
                        self.admin.form = Some(RoomForm::edit(room));
                    }
                    let sub_why = if room.temporary {
                        Some(tr("Built-in and temporary rooms stay as they are"))
                    } else {
                        (!role.manages_rooms()).then_some(tr("Only room managers and the owner"))
                    };
                    let sub =
                        ui.add_enabled(sub_why.is_none(), egui::Button::new(tr("Add subroom")));
                    let sub = match sub_why {
                        Some(w) => sub.on_disabled_hover_text(w),
                        None => sub,
                    };
                    if sub.clicked() {
                        self.admin.form = Some(RoomForm::create(Some(room.id)));
                    }
                });
            });
            let here = self.admin.form.as_ref().is_some_and(|f| {
                f.room == Some(room.id) || (f.room.is_none() && f.parent == Some(room.id))
            });
            if here && let Some(form) = self.admin.form.as_mut() {
                let mut out = FormOut::default();
                ui.horizontal(|ui| {
                    ui.add_space((depth + 1).min(model::MAX_DEPTH) as f32 * 18.0);
                    ui.vertical(|ui| room_form(ui, form, &rows, &mut out));
                });
                self.form_out(out);
            }
        }
    }

    fn form_out(&mut self, out: FormOut) {
        if out.cancel {
            self.admin.form = None;
        } else if let Some(action) = out.save {
            if let Some(f) = &mut self.admin.form {
                f.error = None;
            }
            self.pending.push(action);
            if self.demo {
                self.admin.form = None;
            }
        }
    }

    fn admin_people(&mut self, ui: &mut egui::Ui) {
        let viewer = self.snap().role;
        let people = model::server_members(self.snap(), "");
        ui.label(
            RichText::new(if viewer == Role::Owner {
                tr("Tick what each person may do. The server keeps it for their computer and restores it when they come back.")
            } else {
                tr("Only the owner can change roles.")
            })
            .color(pal().muted),
        );
        ui.add_space(6.0);
        if self.snap().role_selection_supported {
            for member in people {
                ui.horizontal(|ui| {
                    ui.label(&member.name);
                    if viewer != Role::Owner || member.role == Role::Owner {
                        ui.label(role_name(member.role));
                        return;
                    }
                    egui::ComboBox::from_id_salt(("cv-assign-role", member.id))
                        .selected_text(role_name(member.role))
                        .show_ui(ui, |ui| {
                            for (choice, role) in [
                                (net::AssignableRole::User, Role::Member),
                                (net::AssignableRole::Moderator, Role::Moderator),
                                (net::AssignableRole::Admin, Role::RoomManagerModerator),
                            ] {
                                if ui
                                    .selectable_label(member.role == role, role_name(role))
                                    .clicked()
                                    && member.role != role
                                {
                                    self.pending.push(Action::SetRole {
                                        member: member.id,
                                        role: choice,
                                    });
                                    ui.close();
                                }
                            }
                        });
                });
            }
            return;
        }
        egui::Grid::new("cv-admin-people")
            .num_columns(4)
            .spacing([12.0, 6.0])
            .striped(true)
            .show(ui, |ui| {
                ui.label(
                    RichText::new(tr("Person"))
                        .small()
                        .strong()
                        .color(pal().dim),
                );
                ui.label(RichText::new(tr("Role")).small().strong().color(pal().dim));
                ui.label(
                    RichText::new(tr("Manage rooms"))
                        .small()
                        .strong()
                        .color(pal().dim),
                );
                ui.label(
                    RichText::new(tr("Moderate"))
                        .small()
                        .strong()
                        .color(pal().dim),
                );
                ui.end_row();
                for m in people {
                    let name = if m.is_self {
                        trf("{0} (you)", &[&m.name])
                    } else {
                        m.name.clone()
                    };
                    ui.label(name);
                    ui.label(RichText::new(role_name(m.role)).color(pal().muted));
                    let why = if viewer != Role::Owner {
                        Some(tr("Only the owner"))
                    } else if m.role == Role::Owner {
                        Some(tr("The owner can do everything"))
                    } else {
                        None
                    };
                    for moderate in [false, true] {
                        let mut on = if moderate {
                            m.role.moderates()
                        } else {
                            m.role.manages_rooms()
                        };
                        let r =
                            ui.add_enabled(why.is_none(), egui::Checkbox::without_text(&mut on));
                        let r = match why {
                            Some(w) => r.on_disabled_hover_text(w),
                            None => r,
                        };
                        if r.changed() {
                            self.pending.push(Action::Grant {
                                member: m.id,
                                moderate,
                                enabled: on,
                            });
                        }
                    }
                    ui.end_row();
                }
            });
    }
}

#[derive(Default)]
struct FormOut {
    save: Option<Action>,
    cancel: bool,
}

fn room_form(
    ui: &mut egui::Ui,
    form: &mut RoomForm,
    rows: &[(usize, model::Room)],
    out: &mut FormOut,
) {
    egui::Frame::new()
        .fill(pal().hover)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.label(
                RichText::new(if form.room.is_some() {
                    tr("Edit room")
                } else if form.parent.is_some() {
                    tr("New subroom")
                } else {
                    tr("New room")
                })
                .strong(),
            );
            ui.label(RichText::new(tr("Name")).color(pal().muted));
            ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(f32::INFINITY));
            ui.label(RichText::new(tr("Inside")).color(pal().muted));
            let blocked = form
                .room
                .map(|id| {
                    let snap = model::Snapshot {
                        rooms: rows.iter().map(|(_, r)| r.clone()).collect(),
                        ..model::empty_snapshot()
                    };
                    subtree(&snap, id)
                })
                .unwrap_or_default();
            let parent_name = form
                .parent
                .and_then(|p| rows.iter().find(|(_, r)| r.id == p))
                .map_or_else(|| tr("Top level").to_string(), |(_, r)| r.name.clone());
            egui::ComboBox::from_id_salt("cv-room-parent")
                .selected_text(parent_name)
                .width(240.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut form.parent, None, tr("Top level"));
                    for (depth, r) in rows {
                        if blocked.contains(&r.id) || r.temporary {
                            continue;
                        }
                        let label = format!("{}{}", "   ".repeat(*depth), r.name);
                        ui.selectable_value(&mut form.parent, Some(r.id), label);
                    }
                });
            ui.label(RichText::new(tr("Who can enter")).color(pal().muted));
            for mode in AccessMode::ALL {
                ui.radio_value(&mut form.mode, mode, tr(mode.label()))
                    .on_hover_text(tr(mode.caption()));
            }
            ui.label(
                RichText::new(tr(form.mode.caption()))
                    .small()
                    .color(pal().dim),
            );
            if form.mode.needs_password() {
                if form.had_password {
                    ui.checkbox(&mut form.new_password, tr("Set a new password"));
                }
                if form.new_password {
                    ui.add(
                        egui::TextEdit::singleline(&mut form.password)
                            .password(true)
                            .hint_text(tr("16 to 128 characters"))
                            .desired_width(f32::INFINITY),
                    );
                } else {
                    ui.label(
                        RichText::new(tr("The current password stays."))
                            .small()
                            .color(pal().dim),
                    );
                }
            }
            ui.checkbox(
                &mut form.managers_speak,
                tr("Only room managers and the owner can speak"),
            );
            let problem = form.problem();
            ui.horizontal(|ui| {
                let save = lit(ui.add_enabled(
                    problem.is_none(),
                    egui::Button::new(RichText::new(tr("Save")).strong().color(pal().on_accent))
                        .fill(pal().accent),
                ));
                let save = match problem {
                    Some(p) => save.on_disabled_hover_text(tr(p)),
                    None => save,
                };
                if save.clicked() {
                    out.save = Some(form.action());
                }
                if ui.button(tr("Cancel")).clicked() {
                    out.cancel = true;
                }
            });
            if let Some(e) = &form.error {
                ui.label(RichText::new(e).color(pal().off));
            } else if let Some(p) = problem {
                ui.label(RichText::new(tr(p)).small().color(pal().dim));
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(id: RoomId, parent: Option<RoomId>, locked: bool, role: bool) -> model::Room {
        model::Room {
            id,
            name: format!("Room {id}"),
            parent,
            access: model::Access {
                manager_entry: role,
                manager_voice: false,
            },
            locked,
            temporary: false,
            members: Vec::new(),
        }
    }

    #[test]
    fn access_modes_map_to_v5_fields() {
        assert_eq!(
            AccessMode::of(&room(3, None, false, false)),
            AccessMode::Open
        );
        assert_eq!(
            AccessMode::of(&room(3, None, true, false)),
            AccessMode::Password
        );
        assert_eq!(
            AccessMode::of(&room(3, None, false, true)),
            AccessMode::Role
        );
        assert_eq!(
            AccessMode::of(&room(3, None, true, true)),
            AccessMode::RoleAndPassword
        );
    }

    #[test]
    fn editing_keeps_or_replaces_or_removes_the_password() {
        let locked = room(5, None, true, false);
        let mut f = RoomForm::edit(&locked);
        assert!(
            f.problem().is_none(),
            "keeping the password needs no new one"
        );
        let Action::EditRoom { password, .. } = f.action() else {
            panic!()
        };
        assert_eq!(password, None);
        f.new_password = true;
        assert!(f.problem().is_some());
        f.password = "a-long-room-password".into();
        let Action::EditRoom { password, .. } = f.action() else {
            panic!()
        };
        assert_eq!(password.as_deref(), Some("a-long-room-password"));
        f.mode = AccessMode::Role;
        let Action::EditRoom {
            password, access, ..
        } = f.action()
        else {
            panic!()
        };
        assert_eq!(password.as_deref(), Some(""));
        assert!(access.manager_entry);
        let open = RoomForm::edit(&room(6, None, false, false));
        let Action::EditRoom { password, .. } = open.action() else {
            panic!()
        };
        assert_eq!(password, None);
    }

    #[test]
    fn mode_texts_and_form_problems_have_russian() {
        use crate::i18n::{Lang, translate};
        let mut texts: Vec<&str> = AccessMode::ALL
            .iter()
            .flat_map(|m| [m.label(), m.caption()])
            .collect();
        let mut f = RoomForm::create(None);
        texts.extend(f.problem());
        f.name = "Raid".into();
        f.mode = AccessMode::Password;
        texts.extend(f.problem());
        f.password = "short".into();
        texts.extend(f.problem());
        assert_eq!(texts.len(), 11);
        for t in texts {
            assert_ne!(translate(Lang::Ru, t), t, "{t}");
        }
    }

    #[test]
    fn short_room_password_is_refused_before_sending() {
        let mut f = RoomForm::create(None);
        f.name = "Raid".into();
        f.mode = AccessMode::Password;
        f.password = "short".into();
        assert!(f.problem().is_some());
    }

    #[test]
    fn tree_order_puts_subrooms_under_parents() {
        let snap = model::Snapshot {
            member_id: 1,
            role: Role::Owner,
            rooms: vec![
                room(0, None, false, false),
                room(4, Some(3), false, false),
                room(3, Some(0), false, false),
                room(9, Some(77), false, false),
            ],
            ..model::empty_snapshot()
        };
        let order: Vec<_> = room_order(&snap).iter().map(|(d, r)| (*d, r.id)).collect();
        assert_eq!(order, [(0, 0), (1, 3), (2, 4), (0, 9)]);
        assert_eq!(subtree(&snap, 0), [0, 3, 4]);
    }
}
