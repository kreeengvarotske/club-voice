//! Toolkit-independent client view model for the Club Voice UI shell spike.
//!
//! The snapshot types follow the v5 client contract posted in Issue #1. The
//! server snapshot is authoritative for rooms, membership and roles; speaking
//! state, local mutes, per-member volume and collapsed rooms are client-local.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

use serde::Deserialize;

pub type RoomId = u32;
pub type MemberId = u64;

/// Deepest room nesting the tree renders. Deeper rooms are clamped so a
/// malformed snapshot cannot produce unbounded indentation.
pub const MAX_DEPTH: usize = 8;

/// Bound on retained chat lines per room view.
pub const CHAT_HISTORY_LIMIT: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Member,
    RoomManager,
    Moderator,
    RoomManagerModerator,
    Owner,
}

impl Role {
    pub fn manages_rooms(self) -> bool {
        matches!(
            self,
            Role::RoomManager | Role::RoomManagerModerator | Role::Owner
        )
    }

    pub fn moderates(self) -> bool {
        matches!(
            self,
            Role::Moderator | Role::RoomManagerModerator | Role::Owner
        )
    }

    /// Short badge for the tree. `None` for ordinary members.
    pub fn badge(self) -> Option<&'static str> {
        match self {
            Role::Member => None,
            Role::RoomManager => Some("Manager"),
            Role::Moderator => Some("Mod"),
            Role::RoomManagerModerator => Some("Admin"),
            Role::Owner => Some("Owner"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Access {
    pub manager_entry: bool,
    pub manager_voice: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct VoicePresence {
    pub mic_muted: bool,
    pub deafened: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Member {
    pub id: MemberId,
    pub name: String,
    pub role: Role,
    #[serde(default)]
    pub voice_presence: Option<VoicePresence>,
    #[serde(default)]
    pub server_voice: Option<VoicePresence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Room {
    pub id: RoomId,
    pub name: String,
    pub parent: Option<RoomId>,
    pub access: Access,
    pub locked: bool,
    /// Made by a player; the server closes it after it has been empty for
    /// five minutes. Absent in older replies.
    #[serde(default)]
    pub temporary: bool,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Snapshot {
    pub current_room: RoomId,
    pub member_id: MemberId,
    pub role: Role,
    pub voice_epoch: u64,
    /// The server lets players create temporary rooms.
    #[serde(default)]
    pub temporary_rooms_enabled: bool,
    #[serde(default)]
    pub voice_presence_supported: bool,
    #[serde(default)]
    pub server_voice_supported: bool,
    #[serde(default)]
    pub server_bans_supported: bool,
    #[serde(default)]
    pub role_selection_supported: bool,
    #[serde(default)]
    pub groups_supported: bool,
    #[serde(default)]
    pub extra_rights: Option<Vec<String>>,
    #[serde(default)]
    pub chat_deletion_supported: bool,
    pub rooms: Vec<Room>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub enum Reply {
    Ok(Snapshot),
    Err(String),
}

pub fn parse_reply(json: &str) -> Result<Reply, serde_json::Error> {
    serde_json::from_str(json)
}

/// Whether `viewer` may move or disconnect `target`, per the v5 contract:
/// moderators act on ordinary members, owners on any non-owner. The server
/// remains the authority; this only decides which actions the UI offers.
pub fn can_moderate(viewer: Role, target: Role) -> bool {
    match viewer {
        Role::Owner => target != Role::Owner,
        Role::Moderator | Role::RoomManagerModerator => target == Role::Member,
        Role::Member | Role::RoomManager => false,
    }
}

/// The v5 server keeps three built-in rooms that nobody can delete: Lobby,
/// Team A and Team B. In the contract example and the demo they are ids 0-2.
pub const BUILTIN_ROOMS: [RoomId; 3] = [0, 1, 2];

pub fn is_builtin_room(id: RoomId) -> bool {
    BUILTIN_ROOMS.contains(&id)
}

impl Snapshot {
    pub fn granted(&self, right: &str) -> bool {
        self.role.moderates()
            || self
                .extra_rights
                .as_ref()
                .is_some_and(|rights| rights.iter().any(|r| r == right))
    }
}
pub fn can_enter(room: &Room, viewer: Role) -> bool {
    !room.access.manager_entry || viewer.manages_rooms()
}

pub fn can_talk(room: &Room, viewer: Role) -> bool {
    !room.access.manager_voice || viewer.manages_rooms()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    Room {
        id: RoomId,
        locked: bool,
        entry_restricted: bool,
        voice_restricted: bool,
        member_count: usize,
        collapsed: bool,
        current: bool,
        temporary: bool,
    },
    Member {
        id: MemberId,
        room: RoomId,
        role: Role,
        is_self: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub depth: usize,
    pub label: String,
    pub kind: RowKind,
}

/// Flattens the snapshot into tree rows: rooms in snapshot order under their
/// parent, occupants directly below their room. Rooms whose parent is missing
/// or that sit on a parent cycle are shown at the root so nobody disappears.
pub fn tree_rows(snapshot: &Snapshot, collapsed: &BTreeSet<RoomId>) -> Vec<Row> {
    let known: BTreeSet<RoomId> = snapshot.rooms.iter().map(|r| r.id).collect();
    let mut children: BTreeMap<Option<RoomId>, Vec<&Room>> = BTreeMap::new();
    for room in &snapshot.rooms {
        let parent = match room.parent {
            Some(p) if p != room.id && known.contains(&p) && !on_cycle(snapshot, room.id) => {
                Some(p)
            }
            _ => None,
        };
        children.entry(parent).or_default().push(room);
    }

    let mut rows = Vec::new();
    let mut visited = BTreeSet::new();
    let mut stack: Vec<(&Room, usize)> = children
        .get(&None)
        .map(|v| v.iter().rev().map(|r| (*r, 0)).collect())
        .unwrap_or_default();
    while let Some((room, depth)) = stack.pop() {
        if !visited.insert(room.id) {
            continue;
        }
        let is_collapsed = collapsed.contains(&room.id);
        rows.push(Row {
            depth,
            label: room.name.clone(),
            kind: RowKind::Room {
                id: room.id,
                locked: room.locked,
                entry_restricted: room.access.manager_entry,
                voice_restricted: room.access.manager_voice,
                member_count: room.members.len(),
                collapsed: is_collapsed,
                current: room.id == snapshot.current_room,
                temporary: room.temporary,
            },
        });
        if is_collapsed {
            continue;
        }
        let member_depth = (depth + 1).min(MAX_DEPTH);
        for m in &room.members {
            rows.push(Row {
                depth: member_depth,
                label: m.name.clone(),
                kind: RowKind::Member {
                    id: m.id,
                    room: room.id,
                    role: m.role,
                    is_self: m.id == snapshot.member_id,
                },
            });
        }
        if let Some(kids) = children.get(&Some(room.id)) {
            for kid in kids.iter().rev() {
                stack.push((*kid, (depth + 1).min(MAX_DEPTH)));
            }
        }
    }
    rows
}

fn on_cycle(snapshot: &Snapshot, start: RoomId) -> bool {
    let parent_of: HashMap<RoomId, Option<RoomId>> =
        snapshot.rooms.iter().map(|r| (r.id, r.parent)).collect();
    let mut seen = BTreeSet::new();
    let mut cur = Some(start);
    while let Some(id) = cur {
        if !seen.insert(id) {
            return id == start;
        }
        cur = parent_of.get(&id).copied().flatten();
    }
    false
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatLine {
    pub author: String,
    pub time: String,
    pub text: String,
    /// Server ID, known once the line came from the room's saved history.
    pub id: Option<u64>,
    /// Written by this user (the server says so in history; live lines
    /// you sent are marked locally).
    pub own: bool,
}

/// Client-local state that the server snapshot does not carry.
#[derive(Debug, Clone)]
pub struct LocalState {
    pub collapsed: BTreeSet<RoomId>,
    pub speaking: BTreeSet<MemberId>,
    pub locally_muted: BTreeSet<MemberId>,
    /// Per-member playback gain in percent, 0..=200. Missing means 100.
    pub volume: BTreeMap<MemberId, u8>,
    pub selected: Option<MemberId>,
    pub mic_on: bool,
    pub sound_on: bool,
    pub ptt_down: bool,
    pub chat: Vec<ChatLine>,
}

impl Default for LocalState {
    fn default() -> Self {
        Self {
            collapsed: BTreeSet::new(),
            speaking: BTreeSet::new(),
            locally_muted: BTreeSet::new(),
            volume: BTreeMap::new(),
            selected: None,
            mic_on: true,
            sound_on: true,
            ptt_down: false,
            chat: Vec::new(),
        }
    }
}

impl LocalState {
    pub fn volume_of(&self, id: MemberId) -> u8 {
        self.volume.get(&id).copied().unwrap_or(100)
    }

    pub fn set_volume(&mut self, id: MemberId, percent: u8) {
        let p = percent.min(200);
        if p == 100 {
            self.volume.remove(&id);
        } else {
            self.volume.insert(id, p);
        }
    }

    pub fn toggle_collapsed(&mut self, room: RoomId) {
        if !self.collapsed.remove(&room) {
            self.collapsed.insert(room);
        }
    }

    pub fn push_chat(&mut self, line: ChatLine) {
        self.chat.push(line);
        let excess = self.chat.len().saturating_sub(CHAT_HISTORY_LIMIT);
        if excess > 0 {
            self.chat.drain(..excess);
        }
    }

    /// Applies a new authoritative snapshot. A changed current room resets
    /// room-local chat and participant controls, as the contract requires.
    pub fn on_snapshot(&mut self, previous: Option<&Snapshot>, next: &Snapshot) {
        let present: BTreeSet<MemberId> = next
            .rooms
            .iter()
            .flat_map(|r| r.members.iter().map(|m| m.id))
            .collect();
        self.speaking.retain(|id| present.contains(id));
        if previous.is_some_and(|p| p.current_room != next.current_room) {
            self.chat.clear();
            self.selected = None;
        }
        if self.selected.is_some_and(|id| !present.contains(&id)) {
            self.selected = None;
        }
    }
}

/// Deterministic speaking simulation for the "speaking" scenario: at each
/// tick a rotating pair of non-self members in the current room talks.
pub fn simulated_speakers(snapshot: &Snapshot, tick: u64) -> BTreeSet<MemberId> {
    let Some(room) = snapshot
        .rooms
        .iter()
        .find(|r| r.id == snapshot.current_room)
    else {
        return BTreeSet::new();
    };
    let others: Vec<MemberId> = room
        .members
        .iter()
        .map(|m| m.id)
        .filter(|id| *id != snapshot.member_id)
        .collect();
    if others.is_empty() {
        return BTreeSet::new();
    }
    let n = others.len() as u64;
    [tick % n, (tick / 3) % n]
        .into_iter()
        .map(|i| others[i as usize])
        .collect()
}

/// Speaking indicator update period in the "speaking" scenario.
pub const SPEAKING_TICK: Duration = Duration::from_millis(250);

pub fn room_name(snapshot: &Snapshot, id: RoomId) -> &str {
    snapshot
        .rooms
        .iter()
        .find(|r| r.id == id)
        .map(|r| r.name.as_str())
        .unwrap_or("Unknown room")
}

pub fn member_voice_presence(snapshot: &Snapshot, id: MemberId) -> Option<VoicePresence> {
    snapshot
        .rooms
        .iter()
        .flat_map(|room| &room.members)
        .find(|member| member.id == id)?
        .voice_presence
}

pub fn member_name(snapshot: &Snapshot, id: MemberId) -> Option<(&str, Role)> {
    snapshot
        .rooms
        .iter()
        .flat_map(|r| r.members.iter())
        .find(|m| m.id == id)
        .map(|m| (m.name.as_str(), m.role))
}

/// Plain-language text for a v5 error code: what happened and what to do.
/// Unknown codes still produce a readable message that names the code.
pub fn error_text(code: &str) -> (String, String) {
    let (t, h) = match code {
        "wrong_password" => (
            "Wrong room password.",
            "Check it with the room owner and try again.",
        ),
        "entry_restricted" => (
            "Only room managers can enter this room.",
            "Ask a manager to move you in.",
        ),
        "room_full" => ("This room is full.", "Try again when someone leaves."),
        "missing_room" => (
            "This room no longer exists.",
            "The tree shows the current rooms.",
        ),
        "permission_denied" => (
            "You cannot do that with your role.",
            "Your role may have changed. The tree shows the current state.",
        ),
        "busy" => ("The server is busy.", "Wait a moment and try again."),
        "room_has_children" => (
            "Remove the subrooms first.",
            "A room with subrooms cannot be deleted.",
        ),
        "invalid_parent" => (
            "That room cannot be placed there.",
            "Choose another parent room.",
        ),
        "room_limit" => (
            "The server has as many rooms as it allows.",
            "Delete a room you no longer need first.",
        ),
        "name_already_used" => (
            "A room with that name already exists.",
            "Pick another name.",
        ),
        "unknown_member" => (
            "That person is no longer on the server.",
            "The member list shows who is here now.",
        ),
        "storage_unavailable" => (
            "The server could not save this change.",
            "Try again later. If it repeats, tell the server owner.",
        ),
        "protected_room" => (
            "This room cannot be changed or deleted.",
            "Lobby, Team A and Team B always stay.",
        ),
        "room_occupied" => ("People are still in this room.", "Move everyone out first."),
        "identity_in_use" => (
            "You are already connected from another window.",
            "Close the other Club Voice window and reconnect.",
        ),
        "role_limit" => (
            "The server has as many staff in that role as it allows.",
            "Remove the role from someone else first.",
        ),
        "invalid_request" => (
            "The server did not understand the request.",
            "Check that the app and the server are the same version.",
        ),
        other => {
            return (
                format!("The server refused the request ({other})."),
                "Try again. If it repeats, report the code.".to_string(),
            );
        }
    };
    (t.to_string(), h.to_string())
}

/// Why the viewer cannot join `room` right now, as a short reason for a
/// disabled menu item. `None` means the join can be attempted (a locked room
/// still asks for its password).
pub fn join_blocker(
    snapshot: &Snapshot,
    room: &Room,
    capacity: Option<usize>,
) -> Option<&'static str> {
    if room.id == snapshot.current_room {
        return Some("You are already here");
    }
    if !can_enter(room, snapshot.role) {
        return Some("Only room managers can enter");
    }
    if capacity.is_some_and(|c| room.members.len() >= c) {
        return Some("The room is full");
    }
    None
}

/// In-process stand-in for the v5 server so the shell can exercise menus,
/// errors and permission checks without a network. Behaves like the contract
/// describes; it is not the server.
#[derive(Debug, Clone)]
pub struct MockServer {
    pub snapshot: Snapshot,
    /// Per-room member limits. The v5 snapshot does not carry limits, so
    /// the UI only learns about them from `room_full`.
    pub capacity: BTreeMap<RoomId, usize>,
    /// Room passwords. Never sent to the UI.
    passwords: BTreeMap<RoomId, String>,
    /// Temporary rooms that are empty, and since when.
    empty_since: BTreeMap<RoomId, Duration>,
}

/// How long an empty temporary room stays (server default in v5).
pub const TEMPORARY_IDLE: Duration = Duration::from_secs(5 * 60);
/// Temporary rooms a server allows at once (v5).
pub const TEMPORARY_LIMIT: usize = 8;

/// A room password, when set, has 16 to 128 bytes (v5).
pub fn room_password_ok(password: &str) -> bool {
    password.is_empty() || ((16..=128).contains(&password.len()) && !password.contains('\0'))
}

/// A room name: not blank, at most 48 bytes, no control characters (v5).
pub fn room_name_ok(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 48 && !name.chars().any(char::is_control)
}

/// Password for every locked room in the demo.
pub const DEMO_ROOM_PASSWORD: &str = "club-voice-demo";

impl MockServer {
    pub fn demo(role: Role) -> Self {
        let mut snapshot = demo_snapshot();
        snapshot.role = role;
        for room in &mut snapshot.rooms {
            for m in &mut room.members {
                if m.id == snapshot.member_id {
                    m.role = role;
                }
            }
        }
        let passwords = snapshot
            .rooms
            .iter()
            .filter(|r| r.locked)
            .map(|r| (r.id, DEMO_ROOM_PASSWORD.to_string()))
            .collect();
        let capacity = snapshot
            .rooms
            .iter()
            .filter(|r| r.name == "Team B")
            .map(|r| (r.id, 5))
            .collect();
        snapshot.temporary_rooms_enabled = true;
        Self {
            snapshot,
            capacity,
            passwords,
            empty_since: BTreeMap::new(),
        }
    }

    /// Create a temporary root room and move into it, like `create_temporary`.
    /// One per person at a time, at most `TEMPORARY_LIMIT` on the server.
    pub fn create_temporary(&mut self, name: &str, password: &str) -> Result<RoomId, &'static str> {
        if !self.snapshot.temporary_rooms_enabled {
            return Err("permission_denied");
        }
        if !room_name_ok(name) || !room_password_ok(password) {
            return Err("invalid_request");
        }
        if self
            .snapshot
            .rooms
            .iter()
            .any(|r| r.name.eq_ignore_ascii_case(name.trim()))
        {
            return Err("name_already_used");
        }
        let current = self.room(self.snapshot.current_room).ok();
        if current.is_some_and(|r| r.temporary)
            || self.snapshot.rooms.iter().filter(|r| r.temporary).count() >= TEMPORARY_LIMIT
        {
            return Err("room_limit");
        }
        let id = self.snapshot.rooms.iter().map(|r| r.id).max().unwrap_or(0) + 1;
        self.snapshot.rooms.push(Room {
            id,
            name: name.trim().to_string(),
            parent: None,
            access: Access {
                manager_entry: false,
                manager_voice: false,
            },
            locked: !password.is_empty(),
            temporary: true,
            members: Vec::new(),
        });
        if !password.is_empty() {
            self.passwords.insert(id, password.to_string());
        }
        self.join(id, password)?;
        Ok(id)
    }

    /// Close temporary rooms that have been empty for `TEMPORARY_IDLE`.
    /// Returns the closed rooms' names and when to call again, if ever.
    pub fn expire_temporary(&mut self, now: Duration) -> (Vec<String>, Option<Duration>) {
        for r in self.snapshot.rooms.iter().filter(|r| r.temporary) {
            if r.members.is_empty() {
                self.empty_since.entry(r.id).or_insert(now);
            } else {
                self.empty_since.remove(&r.id);
            }
        }
        let due: Vec<RoomId> = self
            .empty_since
            .iter()
            .filter(|(_, t)| now >= **t + TEMPORARY_IDLE)
            .map(|(id, _)| *id)
            .collect();
        let mut closed = Vec::new();
        for id in due {
            self.empty_since.remove(&id);
            if let Some(i) = self.snapshot.rooms.iter().position(|r| r.id == id) {
                closed.push(self.snapshot.rooms.remove(i).name);
                self.passwords.remove(&id);
            }
        }
        self.empty_since
            .retain(|id, _| self.snapshot.rooms.iter().any(|r| r.id == *id));
        let next = self.empty_since.values().map(|t| *t + TEMPORARY_IDLE).min();
        (closed, next)
    }

    /// Demo only: someone accepts an invitation and comes to `room`.
    pub fn bring(&mut self, member: MemberId, room: RoomId) -> Result<(), &'static str> {
        let r = self.room(room)?;
        let role = self.role_of(member).ok_or("unknown_member")?;
        if !can_enter(r, role) {
            return Err("entry_restricted");
        }
        let m = self.take_member(member).ok_or("unknown_member")?;
        self.put_member(room, m);
        Ok(())
    }

    fn room(&self, id: RoomId) -> Result<&Room, &'static str> {
        self.snapshot
            .rooms
            .iter()
            .find(|r| r.id == id)
            .ok_or("missing_room")
    }

    fn take_member(&mut self, id: MemberId) -> Option<Member> {
        for room in &mut self.snapshot.rooms {
            if let Some(i) = room.members.iter().position(|m| m.id == id) {
                return Some(room.members.remove(i));
            }
        }
        None
    }

    fn put_member(&mut self, room: RoomId, m: Member) {
        if let Some(r) = self.snapshot.rooms.iter_mut().find(|r| r.id == room) {
            r.members.push(m);
        }
    }

    fn role_of(&self, id: MemberId) -> Option<Role> {
        member_name(&self.snapshot, id).map(|(_, r)| r)
    }

    pub fn join(&mut self, room: RoomId, password: &str) -> Result<(), &'static str> {
        let r = self.room(room)?;
        if !can_enter(r, self.snapshot.role) {
            return Err("entry_restricted");
        }
        if self
            .capacity
            .get(&room)
            .is_some_and(|c| r.members.len() >= *c)
        {
            return Err("room_full");
        }
        if r.locked && self.passwords.get(&room).map(String::as_str) != Some(password) {
            return Err("wrong_password");
        }
        let me = self.snapshot.member_id;
        let m = self.take_member(me).ok_or("permission_denied")?;
        self.put_member(room, m);
        self.snapshot.current_room = room;
        self.snapshot.voice_epoch += 1;
        Ok(())
    }

    pub fn move_member(&mut self, member: MemberId, room: RoomId) -> Result<(), &'static str> {
        let target = self.role_of(member).ok_or("permission_denied")?;
        if !can_moderate(self.snapshot.role, target) {
            return Err("permission_denied");
        }
        let r = self.room(room)?;
        if !can_enter(r, target) {
            return Err("entry_restricted");
        }
        if self
            .capacity
            .get(&room)
            .is_some_and(|c| r.members.len() >= *c)
        {
            return Err("room_full");
        }
        let m = self.take_member(member).ok_or("permission_denied")?;
        self.put_member(room, m);
        Ok(())
    }

    pub fn kick(&mut self, member: MemberId) -> Result<(), &'static str> {
        let target = self.role_of(member).ok_or("permission_denied")?;
        if !can_moderate(self.snapshot.role, target) {
            return Err("permission_denied");
        }
        self.take_member(member);
        Ok(())
    }

    pub fn delete_room(&mut self, room: RoomId) -> Result<(), &'static str> {
        if self.snapshot.role != Role::Owner {
            return Err("permission_denied");
        }
        let r = self.room(room)?;
        if self.snapshot.rooms.iter().any(|c| c.parent == Some(room)) {
            return Err("room_has_children");
        }
        if !r.members.is_empty() || is_builtin_room(room) {
            return Err("permission_denied");
        }
        self.snapshot.rooms.retain(|r| r.id != room);
        Ok(())
    }
}

/// The club demo snapshot used by every shell: the v5 example extended with
/// more rooms and occupants, including Cyrillic names to exercise fonts.
pub const DEMO_SNAPSHOT: &str = include_str!("../../fixtures/club-demo.json");

/// The exact example from the v5 contract.
pub const CONTRACT_EXAMPLE: &str = include_str!("../../fixtures/v5-contract-example.json");

/// What the client shows before it is connected anywhere: no rooms, nobody.
pub fn empty_snapshot() -> Snapshot {
    Snapshot {
        current_room: 0,
        member_id: 0,
        role: Role::Member,
        voice_epoch: 0,
        temporary_rooms_enabled: false,
        voice_presence_supported: false,
        server_voice_supported: false,
        server_bans_supported: false,
        role_selection_supported: false,
        groups_supported: false,
        extra_rights: None,
        chat_deletion_supported: false,
        rooms: Vec::new(),
    }
}

pub fn demo_snapshot() -> Snapshot {
    match parse_reply(DEMO_SNAPSHOT) {
        Ok(Reply::Ok(s)) => s,
        other => panic!("bundled demo snapshot is invalid: {other:?}"),
    }
}

pub fn demo_chat() -> Vec<ChatLine> {
    let line = |a: &str, t: &str, x: &str| ChatLine {
        author: a.into(),
        time: t.into(),
        text: x.into(),
        ..Default::default()
    };
    vec![
        line("Лена", "21:02", "Rotate to B after this round."),
        line("Костя", "21:03", "OK, I will take mid."),
        line(
            "Alex",
            "21:03",
            "Push-to-talk is on F8, ping me if I cut out.",
        ),
        line("Тимур", "21:05", "Back in two minutes, sound off."),
    ]
}

/// Minute of the day from a chat time such as "21:03" or "18:50 UTC".
/// `None` for anything else ("now").
pub fn chat_minute(time: &str) -> Option<u32> {
    let (h, rest) = time.split_once(':')?;
    let m: String = rest.chars().take(2).collect();
    let (h, m): (u32, u32) = (h.trim().parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Gap after which a new block starts even for the same author.
pub const CHAT_GROUP_MINUTES: u32 = 3;

/// For each line, whether it starts a new block: another author, or more
/// than `CHAT_GROUP_MINUTES` since the previous line.
pub fn chat_breaks(lines: &[ChatLine]) -> Vec<bool> {
    let mut out = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        let new = match i.checked_sub(1).map(|p| &lines[p]) {
            None => true,
            Some(prev) if prev.author != line.author => true,
            Some(prev) => match (chat_minute(&prev.time), chat_minute(&line.time)) {
                (Some(a), Some(b)) => (b + 1440 - a) % 1440 > CHAT_GROUP_MINUTES,
                _ => false,
            },
        };
        out.push(new);
    }
    out
}

/// An invitation to one room on one server, as a short link people can
/// paste into the start screen: `club-voice://HOST:PORT/room/ID`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomInvite {
    pub address: String,
    pub room: RoomId,
}

impl RoomInvite {
    pub const SCHEME: &'static str = "club-voice://";

    pub fn link(&self) -> String {
        format!("{}{}/room/{}", Self::SCHEME, self.address, self.room)
    }

    /// Accepts the link, with or without a trailing slash. A plain address
    /// is not an invitation.
    pub fn parse(text: &str) -> Option<Self> {
        let rest = text.trim().strip_prefix(Self::SCHEME)?;
        let (address, room) = rest.trim_end_matches('/').split_once("/room/")?;
        let room = room.parse().ok()?;
        let ok = !address.is_empty() && !address.contains(['/', ' ', '?', '#']);
        ok.then(|| Self {
            address: address.to_string(),
            room,
        })
    }
}

/// Command-line options shared by all shells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scenario {
    /// Nothing changes after the first frame. Redraws should stop.
    Idle,
    /// Speaking indicators change every [`SPEAKING_TICK`].
    Speaking,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub invitation: Option<std::path::PathBuf>,
    pub scenario: Scenario,
    pub exit_after: Option<Duration>,
    /// Viewer role in the demo, to see which menu items each role gets.
    pub role: Role,
    /// Open the demo club right away instead of the start screen. The
    /// measurement scripts pass it so every run shows the same window.
    pub demo: bool,
}

impl Options {
    pub fn from_args() -> Self {
        Self::parse(std::env::args().skip(1))
    }

    fn parse(mut args: impl Iterator<Item = String>) -> Self {
        let mut invitation = None;
        let mut scenario = Scenario::Idle;
        let mut exit_after = None;
        let mut role = Role::Moderator;
        let mut demo = false;
        while let Some(a) = args.next() {
            match a.as_str() {
                "--scenario" => match args.next().as_deref() {
                    Some("speaking") => scenario = Scenario::Speaking,
                    Some("idle") => scenario = Scenario::Idle,
                    other => panic!("unknown scenario {other:?}; use idle or speaking"),
                },
                "--exit-after" => {
                    let secs: u64 = args
                        .next()
                        .and_then(|s| s.parse().ok())
                        .expect("--exit-after takes whole seconds");
                    exit_after = Some(Duration::from_secs(secs));
                }
                "--role" => {
                    role = match args.next().as_deref() {
                        Some("member") => Role::Member,
                        Some("moderator") => Role::Moderator,
                        Some("manager") => Role::RoomManager,
                        Some("owner") => Role::Owner,
                        other => panic!(
                            "unknown role {other:?}; use member, moderator, manager or owner"
                        ),
                    }
                }
                "--demo" => demo = true,
                other
                    if std::path::Path::new(other)
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("cvjoin")) =>
                {
                    invitation = Some(other.into());
                }
                other => panic!("unknown argument {other}"),
            }
        }
        Self {
            invitation,
            scenario,
            exit_after,
            role,
            demo,
        }
    }
}

#[test]
fn open_with_accepts_invitation_paths_with_spaces_and_unicode() {
    let path = r"C:\Мой сервер\Club Voice.CVJOIN";
    let options = Options::parse([path.to_owned()].into_iter());
    assert_eq!(
        options.invitation.as_deref(),
        Some(std::path::Path::new(path))
    );
    assert!(!options.demo);
}

/// Counts frames and reports one JSON line on stdout at exit, so the
/// measurement script can compare redraw behavior across toolkits.
#[derive(Debug)]
pub struct FrameStats {
    toolkit: &'static str,
    scenario: Scenario,
    started: std::time::Instant,
    first_frame: Option<Duration>,
    frames: u64,
}

impl FrameStats {
    pub fn new(toolkit: &'static str, scenario: Scenario) -> Self {
        Self {
            toolkit,
            scenario,
            started: std::time::Instant::now(),
            first_frame: None,
            frames: 0,
        }
    }

    pub fn frame(&mut self) {
        self.frames += 1;
        if self.first_frame.is_none() {
            self.first_frame = Some(self.started.elapsed());
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub fn report(&self) -> String {
        format!(
            "{{\"toolkit\":\"{}\",\"scenario\":\"{}\",\"first_frame_ms\":{},\"frames\":{},\"run_ms\":{}}}",
            self.toolkit,
            match self.scenario {
                Scenario::Idle => "idle",
                Scenario::Speaking => "speaking",
            },
            self.first_frame.map(|d| d.as_millis() as i64).unwrap_or(-1),
            self.frames,
            self.started.elapsed().as_millis()
        )
    }
}

/// One row of the server-wide member list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerMember {
    pub id: MemberId,
    pub name: String,
    pub role: Role,
    pub room: RoomId,
    pub is_self: bool,
}

/// Everyone on the server, staff first (owner, moderators, room managers,
/// members), then by name. Names compare case-insensitively.
pub fn server_members(snapshot: &Snapshot, filter: &str) -> Vec<ServerMember> {
    let needle = filter.trim().to_lowercase();
    let mut out: Vec<ServerMember> = snapshot
        .rooms
        .iter()
        .flat_map(|r| {
            r.members.iter().map(move |m| ServerMember {
                id: m.id,
                name: m.name.clone(),
                role: m.role,
                room: r.id,
                is_self: m.id == snapshot.member_id,
            })
        })
        .filter(|m| needle.is_empty() || m.name.to_lowercase().contains(&needle))
        .collect();
    out.sort_by(|a, b| {
        role_rank(a.role)
            .cmp(&role_rank(b.role))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

/// Group heading order for the member list.
pub fn role_rank(role: Role) -> u8 {
    match role {
        Role::Owner => 0,
        Role::RoomManagerModerator => 1,
        Role::Moderator => 2,
        Role::RoomManager => 3,
        Role::Member => 4,
    }
}

/// Roles that can be handed out, highest first, as the server names them.
pub const ASSIGNABLE: [Role; 3] = [Role::RoomManagerModerator, Role::Moderator, Role::Member];

/// Mirrors the server: the owner sets anyone but the owner to any role; an
/// admin, as in Discord, manages only the roles below their own.
pub fn can_assign_role(viewer: Role, is_self: bool, target: Role, to: Role) -> bool {
    if target == Role::Owner || to == Role::Owner {
        return false;
    }
    match viewer {
        Role::Owner => true,
        Role::RoomManagerModerator => {
            !is_self && target != Role::RoomManagerModerator && to != Role::RoomManagerModerator
        }
        _ => false,
    }
}

/// Whether this viewer may change anyone's role at all.
pub fn assigns_roles(viewer: Role) -> bool {
    matches!(viewer, Role::Owner | Role::RoomManagerModerator)
}

/// Authors delete their own lines; the owner, admins and moderators any.
pub fn can_delete_line(viewer: Role, line: &ChatLine) -> bool {
    line.own || viewer.moderates()
}

/// Private conversations, client side. The v5 contract has no private
/// messages, so in this build they exist only against the demo server.
#[derive(Debug, Default, Clone)]
pub struct DirectMessages {
    /// Open conversation tabs, in the order they were opened.
    pub open: Vec<MemberId>,
    pub history: BTreeMap<MemberId, Vec<ChatLine>>,
    pub unread: BTreeSet<MemberId>,
}

impl DirectMessages {
    pub fn open(&mut self, id: MemberId) {
        if !self.open.contains(&id) {
            self.open.push(id);
        }
        self.unread.remove(&id);
    }

    pub fn close(&mut self, id: MemberId) {
        self.open.retain(|m| *m != id);
        self.unread.remove(&id);
    }

    /// Adds a line. `seen` is false when the conversation is not on screen,
    /// which marks it unread and opens its tab.
    pub fn push(&mut self, id: MemberId, line: ChatLine, seen: bool) {
        let h = self.history.entry(id).or_default();
        h.push(line);
        if h.len() > CHAT_HISTORY_LIMIT {
            let extra = h.len() - CHAT_HISTORY_LIMIT;
            h.drain(..extra);
        }
        if !self.open.contains(&id) {
            self.open.push(id);
        }
        if !seen {
            self.unread.insert(id);
        }
    }

    pub fn lines(&self, id: MemberId) -> &[ChatLine] {
        self.history.get(&id).map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract() -> Snapshot {
        match parse_reply(CONTRACT_EXAMPLE).unwrap() {
            Reply::Ok(s) => s,
            Reply::Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn parses_contract_example_and_error() {
        let s = contract();
        assert_eq!(s.current_room, 3);
        assert_eq!(s.member_id, 17);
        assert_eq!(s.rooms[3].members[1].role, Role::RoomManagerModerator);
        assert_eq!(
            parse_reply(r#"{"Err":"entry_restricted"}"#).unwrap(),
            Reply::Err("entry_restricted".into())
        );
    }

    #[test]
    fn tree_puts_subroom_and_occupants_under_parent() {
        let s = contract();
        let rows = tree_rows(&s, &BTreeSet::new());
        let labels: Vec<(usize, &str)> = rows.iter().map(|r| (r.depth, r.label.as_str())).collect();
        assert_eq!(
            labels,
            vec![
                (0, "Lobby"),
                (0, "Team A"),
                (1, "Briefing"),
                (2, "Alex"),
                (2, "Sam"),
                (0, "Team B"),
            ]
        );
        assert!(matches!(
            rows[2].kind,
            RowKind::Room {
                current: true,
                locked: true,
                voice_restricted: true,
                ..
            }
        ));
        assert!(matches!(
            rows[3].kind,
            RowKind::Member { is_self: true, .. }
        ));
    }

    #[test]
    fn collapsed_room_hides_members_and_subrooms() {
        let s = contract();
        let collapsed = BTreeSet::from([1]);
        let rows = tree_rows(&s, &collapsed);
        let labels: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, vec!["Lobby", "Team A", "Team B"]);
    }

    #[test]
    fn missing_parent_and_cycles_stay_visible() {
        let mut s = contract();
        s.rooms[2].parent = Some(99);
        s.rooms[1].parent = Some(3); // Team A -> Briefing -> Team A
        let rows = tree_rows(&s, &BTreeSet::new());
        let rooms: BTreeSet<&str> = rows
            .iter()
            .filter(|r| matches!(r.kind, RowKind::Room { .. }))
            .map(|r| r.label.as_str())
            .collect();
        assert_eq!(
            rooms,
            BTreeSet::from(["Lobby", "Team A", "Team B", "Briefing"])
        );
    }

    #[test]
    fn moderation_matrix_matches_contract() {
        use Role::*;
        assert!(!can_moderate(Member, Member));
        assert!(!can_moderate(RoomManager, Member));
        assert!(can_moderate(Moderator, Member));
        assert!(!can_moderate(Moderator, Moderator));
        assert!(!can_moderate(Moderator, Owner));
        assert!(can_moderate(Owner, RoomManagerModerator));
        assert!(!can_moderate(Owner, Owner));
    }

    #[test]
    fn restricted_room_allows_listening_but_not_talking() {
        let s = contract();
        let briefing = &s.rooms[3];
        assert!(can_enter(briefing, Role::Member));
        assert!(!can_talk(briefing, Role::Member));
        assert!(can_talk(briefing, Role::RoomManager));
    }

    #[test]
    fn room_change_resets_room_local_state() {
        let before = contract();
        let mut after = before.clone();
        after.current_room = 1;
        let mut local = LocalState::default();
        local.push_chat(ChatLine {
            author: "a".into(),
            time: "t".into(),
            text: "x".into(),
            ..Default::default()
        });
        local.selected = Some(21);
        local.on_snapshot(Some(&before), &after);
        assert!(local.chat.is_empty());
        assert_eq!(local.selected, None);
    }

    #[test]
    fn chat_history_is_bounded_and_volume_clamped() {
        let mut local = LocalState::default();
        for i in 0..(CHAT_HISTORY_LIMIT + 5) {
            local.push_chat(ChatLine {
                author: "a".into(),
                time: "t".into(),
                text: i.to_string(),
                ..Default::default()
            });
        }
        assert_eq!(local.chat.len(), CHAT_HISTORY_LIMIT);
        assert_eq!(local.chat[0].text, "5");
        local.set_volume(7, 250);
        assert_eq!(local.volume_of(7), 200);
        local.set_volume(7, 100);
        assert!(local.volume.is_empty());
    }

    #[test]
    fn demo_snapshot_is_valid() {
        let s = demo_snapshot();
        assert!(s.rooms.iter().any(|r| r.id == s.current_room));
        assert!(!simulated_speakers(&s, 0).is_empty());
    }

    #[test]
    fn mock_server_enforces_contract_rules() {
        let mut srv = MockServer::demo(Role::Member);
        let team_b = 2;
        assert_eq!(srv.join(team_b, "x"), Err("room_full"));
        srv.kick(44).unwrap_err();
        let mut owner = MockServer::demo(Role::Owner);
        owner.kick(44).unwrap();
        assert_eq!(owner.join(team_b, "wrong"), Err("wrong_password"));
        assert_eq!(owner.join(team_b, DEMO_ROOM_PASSWORD), Ok(()));
        assert_eq!(owner.snapshot.current_room, team_b);
        assert_eq!(srv.join(4, ""), Err("entry_restricted"));
        assert_eq!(owner.delete_room(1), Err("room_has_children"));
    }

    #[test]
    fn moderator_cannot_move_owner_or_into_manager_room() {
        let mut srv = MockServer::demo(Role::Moderator);
        assert_eq!(srv.move_member(1, 0), Err("permission_denied"));
        assert_eq!(srv.move_member(21, 4), Err("entry_restricted"));
        assert_eq!(srv.move_member(21, 0), Ok(()));
    }

    #[test]
    fn every_contract_error_has_plain_text() {
        // Every v5 error (docs/ROOM_PROTOCOL_V5.md at c56ce1d) has its own words.
        let v5 = [
            "invalid_request",
            "permission_denied",
            "entry_restricted",
            "wrong_password",
            "missing_room",
            "room_full",
            "room_limit",
            "name_already_used",
            "unknown_member",
            "storage_unavailable",
            "busy",
            "protected_room",
            "room_occupied",
            "room_has_children",
            "invalid_parent",
            "identity_in_use",
            "role_limit",
        ];
        for code in v5 {
            let (text, hint) = error_text(code);
            assert!(!text.is_empty() && !hint.is_empty(), "{code}");
            assert!(
                !text.starts_with("The server refused the request"),
                "{code} falls back to the generic text"
            );
        }
        assert!(error_text("something_new").0.contains("something_new"));
    }
    #[test]
    fn temporary_rooms_follow_the_contract_and_close_when_empty() {
        let mut s = MockServer::demo(Role::Member);
        let t0 = Duration::from_secs(10);
        assert_eq!(s.create_temporary("  ", ""), Err("invalid_request"));
        assert_eq!(s.create_temporary("Duo", "short"), Err("invalid_request"));
        assert_eq!(s.create_temporary("Team A", ""), Err("name_already_used"));
        let id = s.create_temporary("Duo", "duo-password-1234").unwrap();
        assert_eq!(s.snapshot.current_room, id);
        let room = s.snapshot.rooms.iter().find(|r| r.id == id).unwrap();
        assert!(room.temporary && room.locked && room.parent.is_none());
        assert_eq!(s.create_temporary("Second", ""), Err("room_limit"));
        // Occupied: never closes.
        assert_eq!(s.expire_temporary(t0), (vec![], None));
        s.join(0, "").unwrap();
        let (closed, next) = s.expire_temporary(t0);
        assert!(closed.is_empty());
        assert_eq!(next, Some(t0 + TEMPORARY_IDLE));
        // Coming back clears the countdown.
        s.join(id, "duo-password-1234").unwrap();
        assert_eq!(s.expire_temporary(t0 + Duration::from_secs(60)).1, None);
        s.join(0, "").unwrap();
        let later = t0 + Duration::from_secs(120);
        assert!(s.expire_temporary(later).0.is_empty());
        assert!(
            s.expire_temporary(later + TEMPORARY_IDLE - Duration::from_secs(1))
                .0
                .is_empty()
        );
        assert_eq!(
            s.expire_temporary(later + TEMPORARY_IDLE).0,
            vec!["Duo".to_string()]
        );
        assert!(s.snapshot.rooms.iter().all(|r| r.id != id));
    }

    #[test]
    fn chat_blocks_break_on_author_and_three_minutes() {
        let l = |a: &str, t: &str| ChatLine {
            author: a.into(),
            time: t.into(),
            text: "x".into(),
            ..Default::default()
        };
        let lines = [
            l("A", "21:00"),
            l("A", "21:03"),
            l("A", "21:07"),
            l("B", "21:07"),
            l("B", "now"),
            l("A", "23:59 UTC"),
            l("A", "00:01 UTC"),
        ];
        assert_eq!(
            chat_breaks(&lines),
            vec![true, false, true, true, false, true, false]
        );
        assert_eq!(chat_minute("18:50 UTC"), Some(18 * 60 + 50));
        assert_eq!(chat_minute("now"), None);
    }

    #[test]
    fn room_invite_links_round_trip() {
        let i = RoomInvite {
            address: "192.168.1.20:40772".into(),
            room: 7,
        };
        assert_eq!(i.link(), "club-voice://192.168.1.20:40772/room/7");
        assert_eq!(RoomInvite::parse(&i.link()), Some(i.clone()));
        assert_eq!(
            RoomInvite::parse(" club-voice://192.168.1.20:40772/room/7/ "),
            Some(i)
        );
        assert_eq!(RoomInvite::parse("192.168.1.20:40772"), None);
        assert_eq!(RoomInvite::parse("club-voice://host/room/x"), None);
        assert_eq!(RoomInvite::parse("club-voice:///room/1"), None);
    }

    #[test]
    fn server_members_lists_everyone_staff_first_and_filters() {
        let s = demo_snapshot();
        let all = server_members(&s, "");
        let total: usize = s.rooms.iter().map(|r| r.members.len()).sum();
        assert_eq!(all.len(), total);
        let ranks: Vec<u8> = all.iter().map(|m| role_rank(m.role)).collect();
        let mut sorted = ranks.clone();
        sorted.sort();
        assert_eq!(ranks, sorted);
        assert_eq!(all.iter().filter(|m| m.is_self).count(), 1);
        let found = server_members(&s, "  КОС ");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Костя");
        assert!(server_members(&s, "nobody-has-this-name").is_empty());
    }

    #[test]
    fn direct_messages_track_tabs_unread_and_limit() {
        let mut dm = DirectMessages::default();
        let line = |t: &str| ChatLine {
            author: "A".into(),
            time: "now".into(),
            text: t.into(),
            ..Default::default()
        };
        dm.push(7, line("hi"), false);
        assert_eq!(dm.open, vec![7]);
        assert!(dm.unread.contains(&7));
        dm.open(7);
        assert!(dm.unread.is_empty());
        for i in 0..(CHAT_HISTORY_LIMIT + 5) {
            dm.push(7, line(&i.to_string()), true);
        }
        assert_eq!(dm.lines(7).len(), CHAT_HISTORY_LIMIT);
        assert_eq!(
            dm.lines(7).last().unwrap().text,
            (CHAT_HISTORY_LIMIT + 4).to_string()
        );
        dm.close(7);
        assert!(dm.open.is_empty());
        assert_eq!(
            dm.lines(7).len(),
            CHAT_HISTORY_LIMIT,
            "closing a tab keeps the history"
        );
        assert!(dm.lines(8).is_empty());
    }
    #[test]
    fn builtin_rooms_cannot_be_deleted() {
        let mut server = MockServer::demo(Role::Owner);
        for id in BUILTIN_ROOMS {
            assert!(server.delete_room(id).is_err(), "room {id} must stay");
        }
        // A non-built-in empty room with no subrooms can go.
        assert_eq!(server.delete_room(3), Ok(()));
    }
}
