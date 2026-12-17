pub(crate) mod groups;
use crate::{
    AdmissionError, online_audit,
    online_room_storage::{Identity, PasswordHash, ROLE_LIMIT, Record, RoleGrants, identity},
};
use club_voice_protocol::{
    DEFAULT_ROOMS, JoinRequest,
    media::{GroupRoute, ROOM_VOICE_LIMIT},
    online::{
        rooms::{
            Error, Person, Privilege, Reply, Request, Role, Room, RoomAccess, Snapshot,
            VoicePresence,
        },
        valid_invite, valid_name,
    },
};
use std::{
    collections::BTreeMap,
    io,
    time::{Duration, Instant},
};

const LOBBY: u32 = 0;
pub(crate) const ROOM_LIMIT: usize = 20;
const TEMPORARY_LIMIT: usize = 8;
const TEMPORARY_IDLE: Duration = Duration::from_secs(5 * 60);

pub(crate) struct Rooms {
    password: String,
    owner_credential: Option<String>,
    rooms: BTreeMap<u32, Channel>,
    members: BTreeMap<u64, Member>,
    epoch: u64,
    next_room_id: u32,
    grants: RoleGrants,
    pub temporary_rooms_enabled: bool,
    pub server_bans_enabled: bool,
}

struct Channel {
    name: String,
    parent: Option<u32>,
    access: RoomAccess,
    password: Option<PasswordHash>,
    voice_epoch: u64,
    revision: u64,
    deleting: bool,
    temporary: Option<Temporary>,
}

struct Temporary {
    creator: u64,
    expires_at: Option<Instant>,
}

impl Channel {
    fn expired(&self, now: Instant) -> bool {
        self.temporary
            .as_ref()
            .and_then(|room| room.expires_at)
            .is_some_and(|deadline| deadline <= now)
    }
}
struct Member {
    name: String,
    room: u32,
    role: Role,
    authenticated_owner: bool,
    identity: Option<Identity>,
    slot: usize,
    voice_presence: Option<VoicePresence>,
    server_voice: Option<VoicePresence>,
}

impl Member {
    fn effective_voice_presence(&self) -> Option<VoicePresence> {
        match (self.voice_presence, self.server_voice) {
            (Some(local), Some(server)) => Some(VoicePresence {
                mic_muted: local.mic_muted || server.mic_muted || server.deafened,
                deafened: local.deafened || server.deafened,
            }),
            (None, Some(server)) => Some(VoicePresence {
                mic_muted: server.mic_muted || server.deafened,
                deafened: server.deafened,
            }),
            (local, None) => local,
        }
    }
}
impl Rooms {
    pub fn current_room(&self, member: u64) -> Option<u32> {
        self.members.get(&member).map(|member| member.room)
    }

    pub fn persistent_room(&self, room: u32) -> bool {
        self.rooms
            .get(&room)
            .is_some_and(|room| !room.deleting && room.temporary.is_none())
    }

    pub fn may_access_room(&self, member: u64, room: u32) -> bool {
        self.members.get(&member).is_some_and(|member| {
            member.room == room && self.access_for(member, room).can_enter(member.role)
        })
    }

    pub fn new(
        password: String,
        owner_credential: Option<String>,
        saved: Vec<Record>,
        grants: RoleGrants,
    ) -> io::Result<Self> {
        let mut rooms: BTreeMap<_, _> = DEFAULT_ROOMS
            .into_iter()
            .enumerate()
            .map(|(id, name)| {
                (
                    id as u32,
                    Channel {
                        name: name.into(),
                        parent: None,
                        access: RoomAccess::default(),
                        password: None,
                        voice_epoch: 0,
                        revision: 0,
                        deleting: false,
                        temporary: None,
                    },
                )
            })
            .collect();
        for room in saved {
            rooms.insert(
                room.id,
                Channel {
                    name: room.name,
                    parent: room.parent,
                    access: room.access,
                    password: room.password,
                    voice_epoch: 0,
                    revision: 0,
                    deleting: false,
                    temporary: None,
                },
            );
        }
        let next_room_id = rooms.last_key_value().unwrap().0 + 1;
        let configuration = Self {
            password,
            owner_credential,
            rooms,
            members: BTreeMap::new(),
            epoch: 0,
            next_room_id,
            grants,
            temporary_rooms_enabled: false,
            server_bans_enabled: false,
        };
        for (&id, room) in &configuration.rooms {
            configuration
                .check_placement(id, &room.name, room.parent)
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid saved room tree")
                })?;
        }
        Ok(configuration)
    }

    pub fn admit(&mut self, id: u64, request: JoinRequest) -> Result<(), AdmissionError> {
        request.validate().map_err(AdmissionError::InvalidRequest)?;
        if !self.password.is_empty() && request.password != self.password {
            return Err(AdmissionError::WrongPassword);
        }
        let slot = self.open_slot(LOBBY).ok_or(AdmissionError::ServerFull)?;
        self.members.insert(
            id,
            Member {
                name: request.display_name,
                room: LOBBY,
                role: Role::Member,
                authenticated_owner: false,
                identity: None,
                slot,
                voice_presence: None,
                server_voice: None,
            },
        );
        self.refresh_voice(LOBBY);
        Ok(())
    }

    pub fn leave(&mut self, id: u64) {
        if let Some(member) = self.members.remove(&id) {
            self.refresh_voice(member.room);
        }
    }

    pub fn recipient(&self, source: u64, target: u64) -> Option<GroupRoute> {
        let source = self.members.get(&source)?;
        let target = self.members.get(&target)?;
        let room = &self.rooms[&source.room];
        (target.room == source.room
            && self.access_for(target, source.room).can_enter(target.role)
            && !target.server_voice.is_some_and(|voice| voice.deafened))
        .then_some(GroupRoute {
            epoch: room.voice_epoch,
            slot: source.slot,
        })
    }

    pub fn may_speak(&self, id: u64) -> bool {
        self.members.get(&id).is_some_and(|member| {
            let access = self.access_for(member, member.room);
            access.can_enter(member.role)
                && access.can_speak(member.role)
                && !member
                    .server_voice
                    .is_some_and(|voice| voice.mic_muted || voice.deafened)
        })
    }

    pub fn handle(&mut self, id: u64, request: Request) -> Reply {
        let member = self.members.get(&id).ok_or(Error::UnknownMember)?;
        match request {
            Request::List => {}
            Request::SetVoicePresence { mut presence } => {
                presence.mic_muted |= presence.deafened;
                self.members
                    .get_mut(&id)
                    .ok_or(Error::UnknownMember)?
                    .voice_presence = Some(presence);
            }
            Request::Groups { .. }
            | Request::Join { .. }
            | Request::Create { .. }
            | Request::CreateTemporary { .. }
            | Request::Edit { .. }
            | Request::Delete { .. }
            | Request::Grant { .. }
            | Request::SetRole { .. }
            | Request::Move { .. }
            | Request::Kick { .. }
            | Request::Ban { .. }
            | Request::ListBans { .. }
            | Request::Unban { .. }
            | Request::DeleteMessage { .. }
            | Request::SetServerVoice { .. } => return Err(Error::InvalidRequest),
            Request::AuthenticateOwner { credential } => {
                if !valid_invite(&credential) || self.owner_credential.as_ref() != Some(&credential)
                {
                    return Err(Error::PermissionDenied);
                }
                let current = self.members.get_mut(&id).unwrap();
                current.role = Role::Owner;
                current.authenticated_owner = true;
            }
            Request::Identify { credential } => {
                let identity = identity(&credential).ok_or(Error::InvalidRequest)?;
                if member.identity != Some(identity) {
                    if member.identity.is_some()
                        || self
                            .members
                            .values()
                            .any(|user| user.identity == Some(identity))
                    {
                        return Err(Error::IdentityInUse);
                    }
                    let current = self.members.get_mut(&id).unwrap();
                    current.identity = Some(identity);
                    if !current.authenticated_owner {
                        current.role = self
                            .grants
                            .for_login(identity, self.owner_credential.as_deref());
                    }
                }
            }
        }
        self.snapshot(id)
    }

    pub fn join_password(
        &self,
        id: u64,
        room: u32,
    ) -> Result<(bool, u64, Option<PasswordHash>), Error> {
        let member = self.members.get(&id).ok_or(Error::UnknownMember)?;
        let desired = self.rooms.get(&room).ok_or(Error::MissingRoom)?;
        if desired.expired(Instant::now()) {
            return Err(Error::MissingRoom);
        }
        if desired.deleting {
            return Err(Error::Busy);
        }
        if member.room != room && !self.access_for(member, room).can_enter(member.role) {
            return Err(Error::EntryRestricted);
        }
        Ok((
            member.room == room,
            desired.revision,
            desired.password.clone(),
        ))
    }

    pub fn join_verified(&mut self, id: u64, room: u32, revision: u64) -> Reply {
        let previous = self.members.get(&id).ok_or(Error::UnknownMember)?.room;
        if previous != room {
            let desired = self.rooms.get(&room).ok_or(Error::MissingRoom)?;
            if desired.expired(Instant::now()) {
                return Err(Error::MissingRoom);
            }
            if desired.deleting || desired.revision != revision {
                return Err(Error::Busy);
            }
            if !self
                .access_for(&self.members[&id], room)
                .can_enter(self.members[&id].role)
            {
                return Err(Error::EntryRestricted);
            }
            self.move_member(id, previous, room)?;
        }
        self.snapshot(id)
    }

    pub fn authorize_moderation(&self, actor: u64, target: u64) -> Result<(), Error> {
        let actor = self.members.get(&actor).ok_or(Error::UnknownMember)?.role;
        if !actor.can_moderate() {
            return Err(Error::PermissionDenied);
        }
        let target = self.members.get(&target).ok_or(Error::UnknownMember)?.role;
        if !actor.can_moderate_member(target) {
            return Err(Error::PermissionDenied);
        }
        Ok(())
    }

    /// The persistent identity and role of a session, if it is still here.
    pub fn author(&self, member: u64) -> Option<(Option<Identity>, Role)> {
        self.members
            .get(&member)
            .map(|member| (member.identity, member.role))
    }

    pub fn audit_member(&self, id: u64) -> Option<online_audit::Member> {
        let member = self.members.get(&id)?;
        Some(online_audit::Member {
            id,
            name: member.name.clone(),
            role: member.role,
            room: member.room,
        })
    }

    pub fn moderate_move(&mut self, actor: u64, target: u64, room: u32) -> Reply {
        self.check_action(actor, target, "move")?;
        let previous = self.members[&target].room;
        if previous != room {
            let desired = self.rooms.get(&room).ok_or(Error::MissingRoom)?;
            if desired.expired(Instant::now()) {
                return Err(Error::MissingRoom);
            }
            if desired.deleting {
                return Err(Error::Busy);
            }
            if !self
                .access_for(&self.members[&target], room)
                .can_enter(self.members[&target].role)
            {
                return Err(Error::EntryRestricted);
            }
            self.move_member(target, previous, room)?;
        }
        self.snapshot(actor)
    }

    fn move_member(&mut self, id: u64, previous: u32, room: u32) -> Result<(), Error> {
        let slot = self.open_slot(room).ok_or(Error::RoomFull)?;
        let member = self.members.get_mut(&id).unwrap();
        member.room = room;
        member.slot = slot;
        self.refresh_voice(previous);
        self.refresh_voice(room);
        Ok(())
    }

    pub fn moderate_kick(&mut self, actor: u64, target: u64) -> Reply {
        self.check_action(actor, target, "kick")?;
        self.leave(target);
        self.snapshot(actor)
    }

    pub fn moderate_voice(
        &mut self,
        actor: u64,
        target: u64,
        restrictions: VoicePresence,
    ) -> Result<(Snapshot, bool), Error> {
        self.check_action(actor, target, "mute")?;
        let member = self.members.get_mut(&target).unwrap();
        let next = (restrictions.mic_muted || restrictions.deafened).then_some(restrictions);
        let changed = member.server_voice != next;
        member.server_voice = next;
        Ok((self.snapshot(actor)?, changed))
    }

    pub fn next_room(
        &self,
        member: u64,
        name: &str,
        password: &str,
        parent: Option<u32>,
    ) -> Result<u32, Error> {
        if !self
            .members
            .get(&member)
            .ok_or(Error::UnknownMember)?
            .role
            .can_create_rooms()
        {
            return Err(Error::PermissionDenied);
        }
        self.available_room(name, password, parent)
    }

    pub fn next_temporary_room(
        &self,
        member: u64,
        name: &str,
        password: &str,
    ) -> Result<u32, Error> {
        if !self.temporary_rooms_enabled {
            return Err(Error::PermissionDenied);
        }
        if !self.members.contains_key(&member) {
            return Err(Error::UnknownMember);
        }
        let mut temporary = self
            .rooms
            .values()
            .filter_map(|room| room.temporary.as_ref());
        if temporary.clone().count() >= TEMPORARY_LIMIT
            || temporary.any(|room| room.creator == member)
        {
            return Err(Error::RoomLimit);
        }
        self.available_room(name, password, None)
    }

    fn available_room(
        &self,
        name: &str,
        password: &str,
        parent: Option<u32>,
    ) -> Result<u32, Error> {
        if !valid_name(name) || (!password.is_empty() && !valid_invite(password)) {
            return Err(Error::InvalidRequest);
        }
        if self.rooms.len() >= ROOM_LIMIT {
            return Err(Error::RoomLimit);
        }
        if self.next_room_id == u32::MAX {
            return Err(Error::RoomLimit);
        }
        self.check_placement(self.next_room_id, name, parent)?;
        Ok(self.next_room_id)
    }

    fn check_placement(&self, id: u32, name: &str, parent: Option<u32>) -> Result<(), Error> {
        let mut ancestor = parent;
        for _ in 0..self.rooms.len() {
            let Some(room) = ancestor else { break };
            if room == id {
                return Err(Error::InvalidParent);
            }
            let channel = self.rooms.get(&room).ok_or(Error::InvalidParent)?;
            if channel.temporary.is_some() {
                return Err(Error::InvalidParent);
            }
            ancestor = channel.parent;
        }
        if ancestor.is_some() {
            return Err(Error::InvalidParent);
        }
        if self.rooms.iter().any(|(&other_id, room)| {
            other_id != id && room.parent == parent && room.name.eq_ignore_ascii_case(name)
        }) {
            return Err(Error::NameAlreadyUsed);
        }
        Ok(())
    }

    pub fn publish_room(&mut self, member: u64, room: Record) -> Reply {
        self.insert_room(room, None);
        self.snapshot(member)
    }

    pub fn publish_temporary_room(&mut self, member: u64, room: Record) -> Reply {
        let previous = self.members.get(&member).ok_or(Error::UnknownMember)?.room;
        let id = room.id;
        self.insert_room(
            room,
            Some(Temporary {
                creator: member,
                expires_at: None,
            }),
        );
        self.move_member(member, previous, id)?;
        self.snapshot(member)
    }

    fn insert_room(&mut self, room: Record, temporary: Option<Temporary>) {
        self.next_room_id = self.next_room_id.max(room.id + 1);
        self.epoch += 1;
        self.rooms.insert(
            room.id,
            Channel {
                name: room.name,
                parent: room.parent,
                access: room.access,
                password: room.password,
                voice_epoch: 0,
                revision: self.epoch,
                deleting: false,
                temporary,
            },
        );
    }

    fn check_custom_room(&self, member: u64, room: u32) -> Result<&Channel, Error> {
        if self.members.get(&member).ok_or(Error::UnknownMember)?.role != Role::Owner {
            return Err(Error::PermissionDenied);
        }
        if room < DEFAULT_ROOMS.len() as u32 {
            return Err(Error::ProtectedRoom);
        }
        let room = self.rooms.get(&room).ok_or(Error::MissingRoom)?;
        if room.temporary.is_some() {
            return Err(Error::ProtectedRoom);
        }
        Ok(room)
    }

    pub fn edit_room(
        &self,
        member: u64,
        room: u32,
        name: &str,
        password: Option<&str>,
        parent: Option<u32>,
    ) -> Result<Option<PasswordHash>, Error> {
        let existing = self.check_custom_room(member, room)?;
        if !valid_name(name)
            || password.is_some_and(|value| !value.is_empty() && !valid_invite(value))
        {
            return Err(Error::InvalidRequest);
        }
        self.check_placement(room, name, parent)?;
        Ok(existing.password.clone())
    }

    pub fn publish_edit(&mut self, member: u64, record: Record) -> Reply {
        let room = self.rooms.get_mut(&record.id).ok_or(Error::MissingRoom)?;
        self.epoch += 1;
        room.revision = self.epoch;
        room.name = record.name;
        room.parent = record.parent;
        room.access = record.access;
        room.password = record.password;
        self.snapshot(member)
    }

    pub fn mark_deletion(&mut self, member: u64, room: u32) -> Result<(), Error> {
        self.check_custom_room(member, room)?;
        if self.grants.groups.uses_room(room) {
            return Err(Error::ProtectedRoom);
        }
        if self
            .rooms
            .values()
            .any(|channel| channel.parent == Some(room))
        {
            return Err(Error::RoomHasChildren);
        }
        if self.members.values().any(|current| current.room == room) {
            return Err(Error::RoomOccupied);
        }
        self.rooms.get_mut(&room).unwrap().deleting = true;
        Ok(())
    }

    pub fn cancel_deletion(&mut self, room: u32) {
        self.rooms.get_mut(&room).unwrap().deleting = false;
    }

    pub fn publish_deletion(&mut self, member: u64, room: u32) -> Reply {
        self.rooms.remove(&room);
        self.snapshot(member)
    }

    pub fn plan_role_change(
        &self,
        owner: u64,
        member: u64,
        next: impl FnOnce(Role) -> Role,
    ) -> Result<(Option<Identity>, Role, RoleGrants), Error> {
        let actor = self.members.get(&owner).ok_or(Error::UnknownMember)?.role;
        let target = self.members.get(&member).ok_or(Error::UnknownMember)?;
        if target.role == Role::Owner {
            return Err(Error::PermissionDenied);
        }
        let role = next(target.role);
        // As in Discord, an admin manages the roles below their own: they can
        // make someone a moderator or a user, but not an admin, and cannot
        // change another admin. The owner can change everyone but the owner.
        let allowed = match actor {
            Role::Owner => true,
            Role::RoomManagerModerator => {
                owner != member
                    && target.role != Role::RoomManagerModerator
                    && role != Role::RoomManagerModerator
            }
            _ => false,
        };
        if !allowed {
            return Err(Error::PermissionDenied);
        }
        let mut grants = self.grants.clone();
        if let Some(identity) = target.identity {
            grants.groups.clear_server_memberships(identity);
            for (enabled, set) in [
                (role.can_create_rooms(), &mut grants.managers),
                (role.can_moderate(), &mut grants.moderators),
            ] {
                if enabled {
                    if !set.contains(&identity) && set.len() >= ROLE_LIMIT {
                        return Err(Error::RoleLimit);
                    }
                    set.insert(identity);
                } else {
                    set.remove(&identity);
                }
            }
        }
        Ok((target.identity, role, grants))
    }

    pub fn publish_role(
        &mut self,
        owner: u64,
        member: u64,
        identity: Option<Identity>,
        role: Role,
        grants: RoleGrants,
    ) -> Reply {
        self.grants = grants;
        // The target may have reconnected while the role was written to disk.
        for (&id, target) in &mut self.members {
            if target.role != Role::Owner
                && (id == member
                    || identity.is_some_and(|identity| target.identity == Some(identity)))
            {
                target.role = role;
            }
        }
        self.snapshot(owner)
    }

    fn open_slot(&self, room: u32) -> Option<usize> {
        (0..ROOM_VOICE_LIMIT).find(|slot| {
            !self
                .members
                .values()
                .any(|member| member.room == room && member.slot == *slot)
        })
    }

    fn refresh_voice(&mut self, room: u32) {
        self.epoch += 1;
        let channel = self.rooms.get_mut(&room).unwrap();
        channel.voice_epoch = self.epoch;
        if let Some(temporary) = &mut channel.temporary {
            temporary.expires_at = (!self.members.values().any(|member| member.room == room))
                .then(|| Instant::now() + TEMPORARY_IDLE);
        }
    }

    pub fn expire_temporary_rooms(&mut self, now: Instant) -> bool {
        let prior = self.rooms.len();
        self.rooms.retain(|_, room| !room.expired(now));
        self.rooms.len() != prior
    }

    fn snapshot(&self, id: u64) -> Reply {
        let member = self.members.get(&id).ok_or(Error::UnknownMember)?;
        let rooms = self
            .rooms
            .iter()
            .map(|(&room_id, room)| {
                let access = self.access_for(member, room_id);
                let show_roster = access.can_enter(member.role)
                    && (room.password.is_none()
                        || member.room == room_id
                        || member.role.can_moderate());
                Room {
                    id: room_id,
                    name: room.name.clone(),
                    parent: room.parent,
                    access,
                    locked: room.password.is_some(),
                    temporary: room.temporary.is_some(),
                    members: self
                        .members
                        .iter()
                        .filter(|&(&occupant_id, occupant)| {
                            occupant.room == room_id && (show_roster || occupant_id == id)
                        })
                        .map(|(&id, member)| Person {
                            id,
                            name: member.name.clone(),
                            role: member.role,
                            voice_presence: member.effective_voice_presence(),
                            server_voice: member.server_voice,
                        })
                        .collect(),
                }
            })
            .collect();
        Ok(Snapshot {
            groups_supported: self.server_bans_enabled,
            extra_rights: Some(
                self.extra_rights(id)
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            ),
            groups: None,
            current_room: member.room,
            voice_epoch: self.rooms[&member.room].voice_epoch,
            temporary_rooms_enabled: self.temporary_rooms_enabled,
            room_chat_submission: true,
            voice_presence_supported: true,
            server_voice_supported: true,
            server_bans_supported: self.server_bans_enabled,
            role_selection_supported: true,
            // Saved history is what messages are deleted from.
            chat_deletion_supported: self.server_bans_enabled,
            bans: None,
            member_id: id,
            role: member.role,
            rooms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_room_closes_only_after_a_full_empty_interval() {
        let mut rooms = Rooms::new(
            "temporary-test-password".into(),
            None,
            vec![],
            RoleGrants::default(),
        )
        .unwrap();
        for id in [1, 2] {
            assert!(
                rooms
                    .admit(
                        id,
                        JoinRequest {
                            display_name: format!("Player {id}"),
                            password: "temporary-test-password".into(),
                        }
                    )
                    .is_ok()
            );
        }
        assert!(matches!(
            rooms.next_temporary_room(1, "Scrim", ""),
            Err(Error::PermissionDenied)
        ));
        rooms.temporary_rooms_enabled = true;
        let id = rooms
            .next_temporary_room(1, "Scrim", "")
            .unwrap_or_else(|_| panic!("room id"));
        let record = Record::new(
            id,
            "Scrim".into(),
            String::new(),
            None,
            RoomAccess::default(),
        )
        .unwrap();
        assert!(
            matches!(rooms.publish_temporary_room(1, record), Ok(snapshot) if snapshot.current_room == id)
        );
        assert!(matches!(
            rooms.next_temporary_room(1, "Second", ""),
            Err(Error::RoomLimit)
        ));
        assert!(matches!(
            rooms.check_placement(99, "Child", Some(id)),
            Err(Error::InvalidParent)
        ));

        rooms.leave(1);
        let first_deadline = rooms.rooms[&id]
            .temporary
            .as_ref()
            .unwrap()
            .expires_at
            .unwrap();
        assert!(!rooms.expire_temporary_rooms(first_deadline - Duration::from_millis(1)));
        let revision = rooms.rooms[&id].revision;
        assert!(rooms.join_verified(2, id, revision).is_ok());
        assert!(!rooms.expire_temporary_rooms(first_deadline));
        rooms.leave(2);
        let next_deadline = rooms.rooms[&id]
            .temporary
            .as_ref()
            .unwrap()
            .expires_at
            .unwrap();
        assert!(next_deadline >= first_deadline);
        assert!(!rooms.expire_temporary_rooms(next_deadline - Duration::from_millis(1)));
        assert!(rooms.expire_temporary_rooms(next_deadline));
        assert!(!rooms.rooms.contains_key(&id));
        assert!(rooms.rooms.contains_key(&LOBBY));
    }
}
