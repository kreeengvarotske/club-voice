use super::*;
use club_voice_protocol::online::rooms::{GroupCommand, GroupPanel, GroupRights, GroupView};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

// Keep the administrative page below the v5 wire limit, including escaped names.
const GROUP_LIMIT: usize = 16;
const MEMBERSHIP_LIMIT: usize = 48;
const KEY_LIMIT: usize = 32;

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct Directory {
    #[serde(default)]
    owner_proof: Option<Identity>,
    serial: u32,
    groups: BTreeMap<u32, Group>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Group {
    name: String,
    rights: GroupRights,
    members: BTreeMap<u32, (Identity, String)>,
    keys: BTreeMap<u32, Identity>,
}

impl Group {
    fn contains(&self, user: Identity) -> bool {
        self.members.values().any(|(id, _)| *id == user)
    }
}

impl Directory {
    fn next_id(&mut self) -> Result<u32, Error> {
        self.serial = self.serial.checked_add(1).ok_or(Error::RoleLimit)?;
        Ok(self.serial)
    }

    fn group(&mut self, group: u32) -> Result<&mut Group, Error> {
        self.groups.get_mut(&group).ok_or(Error::InvalidRequest)
    }

    fn assign(&mut self, group: u32, member: &Member, enabled: bool) -> Result<(), Error> {
        let user = member.identity.ok_or(Error::InvalidRequest)?;
        if self.group(group)?.contains(user) == enabled {
            return Err(Error::InvalidRequest);
        }
        if !enabled {
            self.group(group)?.members.retain(|_, (id, _)| *id != user);
            return Ok(());
        }
        if self.groups.values().map(|g| g.members.len()).sum::<usize>() >= MEMBERSHIP_LIMIT {
            return Err(Error::RoleLimit);
        }
        let grant = self.next_id()?;
        self.group(group)?
            .members
            .insert(grant, (user, member.name.clone()));
        Ok(())
    }

    pub(super) fn uses_room(&self, id: u32) -> bool {
        self.groups
            .values()
            .any(|g| matches!(g.rights, GroupRights::Channel {room, ..} if room == id))
    }

    pub(super) fn clear_server_memberships(&mut self, user: Identity) {
        for g in self.groups.values_mut() {
            if !matches!(g.rights, GroupRights::Channel { .. }) {
                g.members.retain(|_, (id, _)| *id != user);
            }
        }
    }
}

// Bind a trusted profile to the current owner password. Rotating that
// password invalidates the remembered login without storing the password.
fn owner_proof(user: Identity, password: &str) -> Identity {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, password.as_bytes());
    ring::hmac::sign(&key, &user).as_ref().try_into().unwrap()
}

impl RoleGrants {
    pub(super) fn for_login(&self, user: Identity, password: Option<&str>) -> Role {
        if let Some(password) = password
            && self.groups.owner_proof == Some(owner_proof(user, password))
        {
            return Role::Owner;
        }
        self.effective(user)
    }
    pub(super) fn effective(&self, user: Identity) -> Role {
        let mut manager = self.managers.contains(&user);
        let mut moderator = self.moderators.contains(&user);
        for group in self.groups.groups.values() {
            if matches!(group.rights, GroupRights::Custom { create: true, .. })
                && group.contains(user)
            {
                manager = true;
            }
            if let GroupRights::Server { create, moderate } = group.rights
                && group.contains(user)
            {
                manager |= create;
                moderator |= moderate;
            }
        }
        Role::Member
            .with_grant(Privilege::ManageRooms, manager)
            .with_grant(Privilege::Moderate, moderator)
    }
}

pub(crate) struct Change {
    pub grants: RoleGrants,
    pub audit: online_audit::Entry,
    pub issued: Option<String>,
}

impl Rooms {
    pub(crate) fn extra_rights(&self, id: u64) -> Vec<&'static str> {
        let mut rights = Vec::new();
        if let Some(user) = self.members.get(&id).and_then(|m| m.identity) {
            for group in self.grants.groups.groups.values() {
                if let GroupRights::Custom {
                    delete_messages,
                    move_members,
                    kick,
                    mute,
                    ..
                } = group.rights
                    && group.contains(user)
                {
                    for (allowed, name) in [
                        (delete_messages, "delete_messages"),
                        (move_members, "move"),
                        (kick, "kick"),
                        (mute, "mute"),
                    ] {
                        if allowed && !rights.contains(&name) {
                            rights.push(name);
                        }
                    }
                }
            }
        }
        rights
    }

    pub(super) fn check_action(&self, actor: u64, target: u64, action: &str) -> Result<(), Error> {
        if actor != target
            && self.extra_rights(actor).contains(&action)
            && self
                .members
                .get(&target)
                .is_some_and(|m| m.role == Role::Member)
        {
            return Ok(());
        }
        self.authorize_moderation(actor, target)
    }
    pub(super) fn access_for(&self, member: &Member, room: u32) -> RoomAccess {
        let mut access = self.rooms[&room].access;
        if access.is_open() || member.role.can_create_rooms() {
            return access;
        }
        let Some(user) = member.identity else {
            return access;
        };
        for group in self.grants.groups.groups.values() {
            let GroupRights::Channel {
                room: root,
                enter,
                speak,
                inherit,
            } = group.rights
            else {
                continue;
            };
            if !group.contains(user) {
                continue;
            }
            let mut cursor = Some(room);
            while let Some(id) = cursor {
                if id == root {
                    access.manager_entry &= !enter;
                    access.manager_voice &= !speak;
                    break;
                }
                if !inherit {
                    break;
                }
                cursor = self.rooms[&id].parent;
            }
        }
        access
    }

    pub(crate) fn group_panel(&self, actor: u64, issued: Option<String>) -> Reply {
        let mut snapshot = self.snapshot(actor)?;
        let viewer = &self.members[&actor];
        let owner = viewer.role == Role::Owner;
        let mut panel = GroupPanel {
            owner_bound: owner && self.grants.groups.owner_proof.is_some(),
            can_bind: viewer.authenticated_owner && viewer.identity.is_some(),
            groups: vec![],
            issued,
        };
        for (&id, group) in &self.grants.groups.groups {
            if !owner && !viewer.identity.is_some_and(|user| group.contains(user)) {
                continue;
            }
            let mut view = GroupView {
                id,
                name: group.name.clone(),
                rights: group.rights,
                members: vec![],
                keys: vec![],
            };
            if owner {
                view.keys.extend(group.keys.keys().copied());
                for (&grant, (user, name)) in &group.members {
                    let online = self.members.iter().find(|(_, m)| m.identity == Some(*user));
                    let label = online.map_or(name, |(_, m)| &m.name);
                    view.members
                        .push((grant, label.clone(), online.map(|(&id, _)| id)));
                }
            }
            panel.groups.push(view);
        }
        snapshot.rooms.clear();
        snapshot.groups = Some(panel);
        Ok(snapshot)
    }

    pub(crate) fn plan_groups(&self, actor: u64, command: GroupCommand) -> Result<Change, Error> {
        let who = self.audit_member(actor).ok_or(Error::UnknownMember)?;
        if who.role != Role::Owner && !matches!(command, GroupCommand::Redeem { .. }) {
            return Err(Error::PermissionDenied);
        }
        let mut grants = self.grants.clone();
        let directory = &mut grants.groups;
        let mut issued = None;
        let mut target = None;
        let (operation, group) =
            match command {
                GroupCommand::List => return Err(Error::InvalidRequest),
                GroupCommand::RememberOwner { enabled } => {
                    let person = &self.members[&actor];
                    if enabled {
                        if !person.authenticated_owner || directory.owner_proof.is_some() {
                            return Err(Error::PermissionDenied);
                        }
                        let user = person.identity.ok_or(Error::InvalidRequest)?;
                        let password = self
                            .owner_credential
                            .as_deref()
                            .ok_or(Error::PermissionDenied)?;
                        directory.owner_proof = Some(owner_proof(user, password));
                    } else {
                        directory.owner_proof = None;
                    }
                    (
                        if enabled {
                            "remember_owner"
                        } else {
                            "forget_owner"
                        },
                        0,
                    )
                }
                GroupCommand::Save { id, name, rights } => {
                    let name = name.trim();
                    if !valid_name(name) {
                        return Err(Error::InvalidRequest);
                    }
                    if directory.groups.iter().any(|(&n, g)| {
                        Some(n) != id && g.name.to_lowercase() == name.to_lowercase()
                    }) {
                        return Err(Error::NameAlreadyUsed);
                    }
                    if let GroupRights::Channel { room, .. } = rights
                        && !self.persistent_room(room)
                    {
                        return Err(Error::MissingRoom);
                    }
                    if let Some(id) = id {
                        let group = directory.group(id)?;
                        if group.rights != rights {
                            group.keys.clear();
                        }
                        group.name = name.to_owned();
                        group.rights = rights;
                        ("edit", id)
                    } else {
                        if directory.groups.len() >= GROUP_LIMIT {
                            return Err(Error::RoleLimit);
                        }
                        let id = directory.next_id()?;
                        directory.groups.insert(
                            id,
                            Group {
                                name: name.to_owned(),
                                rights,
                                members: BTreeMap::new(),
                                keys: BTreeMap::new(),
                            },
                        );
                        ("create", id)
                    }
                }
                GroupCommand::Delete { group } => {
                    directory
                        .groups
                        .remove(&group)
                        .ok_or(Error::InvalidRequest)?;
                    ("delete", group)
                }
                GroupCommand::Assign {
                    group,
                    member,
                    enabled,
                } => {
                    let person = self.members.get(&member).ok_or(Error::UnknownMember)?;
                    target = self.audit_member(member);
                    directory.assign(group, person, enabled)?;
                    (if enabled { "assign" } else { "remove" }, group)
                }
                GroupCommand::Remove { group, grant } => {
                    directory
                        .group(group)?
                        .members
                        .remove(&grant)
                        .ok_or(Error::InvalidRequest)?;
                    ("remove", group)
                }
                GroupCommand::Issue { group } => {
                    if directory
                        .groups
                        .values()
                        .map(|g| g.keys.len())
                        .sum::<usize>()
                        >= KEY_LIMIT
                    {
                        return Err(Error::RoleLimit);
                    }
                    let mut random = [0; 32];
                    SystemRandom::new()
                        .fill(&mut random)
                        .map_err(|_| Error::StorageUnavailable)?;
                    let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
                    let key = directory.next_id()?;
                    directory
                        .group(group)?
                        .keys
                        .insert(key, identity(&token).ok_or(Error::InvalidRequest)?);
                    issued = Some(format!("cvkey1-{token}"));
                    ("issue", group)
                }
                GroupCommand::Revoke { key } => {
                    let (&group, _) = directory
                        .groups
                        .iter_mut()
                        .find(|(_, g)| g.keys.contains_key(&key))
                        .ok_or(Error::InvalidRequest)?;
                    directory.group(group)?.keys.remove(&key);
                    ("revoke", group)
                }
                GroupCommand::Redeem { token } => {
                    let digest = token
                        .trim()
                        .strip_prefix("cvkey1-")
                        .and_then(identity)
                        .ok_or(Error::InvalidRequest)?;
                    let (group, key) = directory
                        .groups
                        .iter()
                        .find_map(|(&id, g)| {
                            g.keys
                                .iter()
                                .find_map(|(&key, hash)| (*hash == digest).then_some((id, key)))
                        })
                        .ok_or(Error::PermissionDenied)?;
                    directory.assign(group, &self.members[&actor], true)?;
                    directory.group(group)?.keys.remove(&key);
                    ("redeem", group)
                }
            };
        let audit = online_audit::Entry::with_target(
            who,
            target,
            online_audit::Action::Groups {
                operation: operation.into(),
                group: (group != 0).then_some(group),
            },
        );
        Ok(Change {
            grants,
            audit,
            issued,
        })
    }

    pub(crate) fn publish_groups(
        &mut self,
        actor: u64,
        grants: RoleGrants,
        issued: Option<String>,
    ) -> Reply {
        self.grants = grants;
        for member in self.members.values_mut() {
            if !member.authenticated_owner
                && let Some(id) = member.identity
            {
                member.role = self.grants.for_login(id, self.owner_credential.as_deref());
            }
        }
        self.group_panel(actor, issued)
    }
}
