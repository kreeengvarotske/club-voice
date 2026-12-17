use super::{ShellApp, model, net, popup_frame, roomy, tr};
use club_voice_protocol::online::rooms::{
    GroupCommand as Command, GroupPanel, GroupRights as Rights,
};
use eframe::egui;

#[derive(Default)]
pub(super) struct Editor {
    open: bool,
    pub pending: bool,
    pub message: String,
    panel: GroupPanel,
    token: String,
    form: Option<Form>,
    deleting: Option<u32>,
    pub(super) focus_member: Option<u64>,
    changed: bool,
}

struct Form {
    id: Option<u32>,
    name: String,
    rights: Rights,
}

impl Editor {
    pub fn receive(&mut self, panel: GroupPanel) {
        self.pending = false;
        self.panel = panel;
        self.form = None;
        self.deleting = None;
        self.token.clear();
        self.message = if self.changed {
            tr("Group changes saved").into()
        } else {
            String::new()
        };
    }

    fn send(&mut self, session: &net::Session, command: Command) {
        self.changed = !matches!(command, Command::List);
        self.pending = session.control(net::Tag::Groups, net::Request::Groups { command });
        if !self.pending {
            self.message = tr("The server did not answer.").to_owned();
        }
    }

    fn contents(&mut self, ui: &mut egui::Ui, snap: &model::Snapshot) -> Option<Command> {
        let mut action = None;
        let owner = snap.role == model::Role::Owner;
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.token)
                    .password(true)
                    .hint_text(tr("One-time privilege key"))
                    .char_limit(96),
            );
            if ui
                .add_enabled(
                    !self.token.trim().is_empty(),
                    egui::Button::new(tr("Redeem key")),
                )
                .clicked()
            {
                action = Some(Command::Redeem {
                    token: self.token.trim().to_owned(),
                });
            }
            if ui.button(tr("Refresh")).clicked() {
                action = Some(Command::List);
            }
        });
        if let Some(key) = &self.panel.issued {
            ui.label(tr(
                "Only this window shows the new key. Give it privately to one person.",
            ));
            if ui.button(tr("Copy new key")).clicked() {
                ui.ctx().copy_text(key.clone());
            }
        }
        if !self.message.is_empty() {
            ui.strong(&self.message);
        }
        ui.separator();
        if owner && self.panel.owner_bound {
            if ui.button(tr("Revoke automatic owner login")).clicked() {
                action = Some(Command::RememberOwner { enabled: false });
            }
        } else if owner && self.panel.can_bind {
            ui.label(tr(
                "Anyone with a copy of this profile will also have owner access.",
            ));
            if ui.button(tr("Remember this profile as owner")).clicked() {
                action = Some(Command::RememberOwner { enabled: true });
            }
        }
        if owner && ui.button(tr("Create group")).clicked() {
            self.form = Some(Form {
                id: None,
                name: String::new(),
                rights: if snap.extra_rights.is_some() {
                    Rights::Custom {
                        create: false,
                        delete_messages: false,
                        move_members: false,
                        kick: false,
                        mute: false,
                    }
                } else {
                    Rights::Server {
                        create: false,
                        moderate: false,
                    }
                },
            });
        }
        if let Some(form) = &mut self.form {
            ui.text_edit_singleline(&mut form.name);
            ui.horizontal_wrapped(|ui| {
                if snap.extra_rights.is_some()
                    && ui
                        .selectable_label(
                            matches!(form.rights, Rights::Custom { .. }),
                            tr("Custom role"),
                        )
                        .clicked()
                    && !matches!(form.rights, Rights::Custom { .. })
                {
                    form.rights = Rights::Custom {
                        create: false,
                        delete_messages: false,
                        move_members: false,
                        kick: false,
                        mute: false,
                    };
                }
                if ui
                    .selectable_label(
                        matches!(form.rights, Rights::Server { .. }),
                        tr("Server group"),
                    )
                    .clicked()
                    && !matches!(form.rights, Rights::Server { .. })
                {
                    form.rights = Rights::Server {
                        create: false,
                        moderate: false,
                    };
                }
                if ui
                    .selectable_label(
                        matches!(form.rights, Rights::Channel { .. }),
                        tr("Channel group"),
                    )
                    .clicked()
                    && !matches!(form.rights, Rights::Channel { .. })
                {
                    form.rights = Rights::Channel {
                        room: 0,
                        enter: true,
                        speak: false,
                        inherit: false,
                    };
                }
            });
            match &mut form.rights {
                Rights::Custom {
                    create,
                    delete_messages,
                    move_members,
                    kick,
                    mute,
                } => {
                    ui.strong(tr("Roles and permissions"));
                    ui.checkbox(create, tr("Create and enter manager rooms"));
                    ui.checkbox(move_members, tr("Move participants"));
                    ui.checkbox(kick, tr("Kick participants"));
                    ui.checkbox(mute, tr("Mute and deafen participants"));
                    ui.checkbox(delete_messages, tr("Delete anyone's messages"));
                    ui.small(tr("Delete other people's messages in rooms you can access. Own messages can always be deleted."));
                }
                Rights::Server { create, moderate } => {
                    ui.checkbox(create, tr("Create and enter manager rooms"));
                    ui.checkbox(moderate, tr("Moderate across the server"));
                    ui.small(tr(
                        "Full moderation includes bans and deleting other people's messages.",
                    ));
                    ui.label(tr("Together these rights grant administrator access."));
                }
                Rights::Channel {
                    room,
                    enter,
                    speak,
                    inherit,
                } => {
                    ui.horizontal_wrapped(|ui| {
                        for r in snap.rooms.iter().filter(|r| !r.temporary) {
                            ui.selectable_value(room, r.id, &r.name);
                        }
                    });
                    ui.checkbox(enter, tr("Enter restricted rooms"));
                    ui.checkbox(speak, tr("Speak in restricted rooms"));
                    ui.checkbox(inherit, tr("Include subrooms"));
                }
            }
            if form.id.is_some() {
                ui.label(tr("Changing permissions revokes unused keys."));
            }
            if ui
                .add_enabled(
                    !form.name.trim().is_empty() && form.name.len() <= 48,
                    egui::Button::new(tr("Save")),
                )
                .clicked()
            {
                action = Some(Command::Save {
                    id: form.id,
                    name: form.name.clone(),
                    rights: form.rights,
                });
            }
            if ui.button(tr("Cancel")).clicked() {
                self.form = None;
            }
            return action;
        }
        if self.panel.groups.is_empty() {
            ui.label(tr("No groups assigned"));
        }
        let people = model::server_members(snap, "");
        for group in &self.panel.groups {
            let id = group.id;
            ui.separator();
            ui.strong(&group.name);
            match group.rights {
                Rights::Custom {
                    create,
                    delete_messages,
                    move_members,
                    kick,
                    mute,
                } => {
                    ui.label(tr("Custom role"));
                    for (allowed, label) in [
                        (create, tr("Create and enter manager rooms")),
                        (move_members, tr("Move participants")),
                        (kick, tr("Kick participants")),
                        (mute, tr("Mute and deafen participants")),
                        (delete_messages, tr("Delete anyone's messages")),
                    ] {
                        if allowed {
                            ui.label(label);
                        }
                    }
                }
                Rights::Server { create, moderate } => {
                    ui.label(tr("Server group"));
                    if create {
                        ui.label(tr("Create and enter manager rooms"));
                    }
                    if moderate {
                        ui.label(tr("Moderate across the server"));
                    }
                }
                Rights::Channel {
                    room,
                    enter,
                    speak,
                    inherit,
                } => {
                    let name = snap
                        .rooms
                        .iter()
                        .find(|r| r.id == room)
                        .map_or("?", |r| r.name.as_str());
                    ui.label(format!("{} · {}", tr("Channel group"), name));
                    if enter {
                        ui.label(tr("Enter restricted rooms"));
                    }
                    if speak {
                        ui.label(tr("Speak in restricted rooms"));
                    }
                    if inherit {
                        ui.label(tr("Include subrooms"));
                    }
                }
            }
            if !owner {
                continue;
            }
            ui.push_id(id, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button(tr("Edit")).clicked() {
                        self.form = Some(Form {
                            id: Some(id),
                            name: group.name.clone(),
                            rights: group.rights,
                        });
                    }
                    if ui.button(tr("Issue a one-time key")).clicked() {
                        action = Some(Command::Issue { group: id });
                    }
                    if ui.button(tr("Delete")).clicked() {
                        self.deleting = Some(id);
                    }
                });
                if self.deleting == Some(id) {
                    ui.label(tr("Delete this group and revoke its keys"));
                    if ui.button(tr("Confirm deletion")).clicked() {
                        action = Some(Command::Delete { group: id });
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        self.deleting = None;
                    }
                }
                for &key in &group.keys {
                    if ui
                        .button(format!("{} #{}", tr("Revoke key"), key))
                        .clicked()
                    {
                        action = Some(Command::Revoke { key });
                    }
                }
                for (grant, name, online) in &group.members {
                    ui.horizontal(|ui| {
                        ui.label(format!(
                            "{} {} · #{}",
                            if online.is_some() { "●" } else { "○" },
                            name,
                            grant
                        ));
                        if ui.button(tr("Remove from group")).clicked() {
                            action = Some(Command::Remove {
                                group: id,
                                grant: *grant,
                            });
                        }
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr("Add to group"));
                    for person in &people {
                        if self.focus_member.is_some_and(|id| id != person.id)
                            || group.members.iter().any(|m| m.2 == Some(person.id))
                        {
                            continue;
                        }
                        if ui.button(&person.name).clicked() {
                            action = Some(Command::Assign {
                                group: id,
                                member: person.id,
                                enabled: true,
                            });
                        }
                    }
                });
            });
        }
        ui.label(tr("Use the same profile to keep these rights on rejoin."));
        action
    }
}

impl ShellApp {
    pub(super) fn open_groups(&mut self) {
        self.settings_page = None;
        self.admin.open = false;
        self.groups = Editor {
            open: true,
            ..Default::default()
        };
        if let Some(session) = &self.online {
            self.groups.send(session, Command::List);
        }
    }

    pub(super) fn groups_window(&mut self, ctx: &egui::Context) {
        if !self.groups.open || !self.live {
            return;
        }
        let mut editor = std::mem::take(&mut self.groups);
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::unique("cv-groups"))
            .frame(popup_frame())
            .show(ctx, |ui| {
                roomy(ui);
                ui.set_width((ctx.content_rect().width() - 60.0).clamp(290.0, 820.0));
                ui.horizontal(|ui| {
                    ui.heading(tr("Groups and privilege keys"));
                    if ui.button("×").clicked() {
                        close = true;
                    }
                });
                egui::ScrollArea::vertical()
                    .max_height(ctx.content_rect().height() * 0.72)
                    .show(ui, |ui| {
                        ui.add_enabled_ui(!editor.pending, |ui| {
                            if let Some(command) = editor.contents(ui, self.snap())
                                && let Some(s) = &self.online
                            {
                                editor.send(s, command);
                            }
                        });
                    });
            });
        if !close && !modal.should_close() {
            self.groups = editor;
        }
    }
}
