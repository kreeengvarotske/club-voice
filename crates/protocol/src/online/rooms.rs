//! Bounded, reliable room-management requests carried by a QUIC stream.
use serde::{Deserialize, Serialize};
use std::io;

pub const REQUEST_LIMIT: usize = 1536;
pub const REPLY_LIMIT: usize = 12 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Request {
    Groups {
        command: GroupCommand,
    },
    List,
    SetVoicePresence {
        presence: VoicePresence,
    },
    Join {
        room: u32,
        password: String,
    },
    Create {
        name: String,
        password: String,
        parent: Option<u32>,
        access: RoomAccess,
    },
    CreateTemporary {
        name: String,
        password: String,
    },
    Edit {
        room: u32,
        name: String,
        password: Option<String>,
        parent: Option<u32>,
        access: RoomAccess,
    },
    Delete {
        room: u32,
    },
    Identify {
        credential: String,
    },
    AuthenticateOwner {
        credential: String,
    },
    Grant {
        member: u64,
        privilege: Privilege,
        enabled: bool,
    },
    SetRole {
        member: u64,
        role: AssignableRole,
    },
    Move {
        member: u64,
        room: u32,
    },
    Kick {
        member: u64,
    },
    SetServerVoice {
        member: u64,
        mic_muted: bool,
        deafened: bool,
    },
    Ban {
        member: u64,
        duration_secs: Option<u32>,
        reason: String,
    },
    ListBans {
        after: Option<u32>,
    },
    Unban {
        ban: u32,
    },
    /// Removes one saved room message. Authors may delete their own
    /// messages; owners and moderators may delete any message.
    DeleteMessage {
        room: u32,
        message: u64,
    },
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Member,
    RoomManager,
    Moderator,
    RoomManagerModerator,
    Owner,
}

/// Owner status comes from owner authentication and is never assignable.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AssignableRole {
    User,
    Moderator,
    Admin,
}

impl From<AssignableRole> for Role {
    fn from(role: AssignableRole) -> Self {
        match role {
            AssignableRole::User => Self::Member,
            AssignableRole::Moderator => Self::Moderator,
            AssignableRole::Admin => Self::RoomManagerModerator,
        }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Privilege {
    ManageRooms,
    Moderate,
}

impl Role {
    pub fn can_create_rooms(self) -> bool {
        matches!(
            self,
            Self::RoomManager | Self::RoomManagerModerator | Self::Owner
        )
    }

    pub fn can_moderate(self) -> bool {
        matches!(
            self,
            Self::Moderator | Self::RoomManagerModerator | Self::Owner
        )
    }

    pub fn can_moderate_member(self, target: Self) -> bool {
        match self {
            Self::Owner => target != Self::Owner,
            Self::Moderator | Self::RoomManagerModerator => target == Self::Member,
            _ => false,
        }
    }

    pub fn with_grant(self, privilege: Privilege, enabled: bool) -> Self {
        if self == Self::Owner {
            return self;
        }
        let (manager, moderator) = match privilege {
            Privilege::ManageRooms => (enabled, self.can_moderate()),
            Privilege::Moderate => (self.can_create_rooms(), enabled),
        };
        match (manager, moderator) {
            (false, false) => Self::Member,
            (true, false) => Self::RoomManager,
            (false, true) => Self::Moderator,
            (true, true) => Self::RoomManagerModerator,
        }
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoomAccess {
    pub manager_entry: bool,
    pub manager_voice: bool,
}

impl RoomAccess {
    pub fn can_enter(self, role: Role) -> bool {
        !self.manager_entry || role.can_create_rooms()
    }

    pub fn can_speak(self, role: Role) -> bool {
        !self.manager_voice || role.can_create_rooms()
    }

    pub fn is_open(self) -> bool {
        !self.manager_entry && !self.manager_voice
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct VoicePresence {
    pub mic_muted: bool,
    pub deafened: bool,
}

#[derive(Deserialize, Serialize)]
pub struct Person {
    pub id: u64,
    pub name: String,
    pub role: Role,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_presence: Option<VoicePresence>,
    /// Server-imposed restrictions, independent of the member's own toggles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_voice: Option<VoicePresence>,
}

#[derive(Deserialize, Serialize)]
pub struct Room {
    pub id: u32,
    pub name: String,
    pub parent: Option<u32>,
    pub access: RoomAccess,
    pub locked: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub temporary: bool,
    pub members: Vec<Person>,
}

#[derive(Deserialize, Serialize)]
pub struct Snapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_rights: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groups: Option<GroupPanel>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub groups_supported: bool,
    pub current_room: u32,
    pub member_id: u64,
    pub role: Role,
    pub voice_epoch: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub temporary_rooms_enabled: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub room_chat_submission: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub voice_presence_supported: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub server_voice_supported: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub server_bans_supported: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub role_selection_supported: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub chat_deletion_supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bans: Option<BanPage>,
    pub rooms: Vec<Room>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct BanSummary {
    pub id: u32,
    pub name: String,
    pub reason: String,
    pub expires_at_unix_secs: Option<u64>,
}

#[derive(Deserialize, Serialize)]
pub struct BanPage {
    pub entries: Vec<BanSummary>,
    pub next_after: Option<u32>,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    InvalidRequest,
    PermissionDenied,
    EntryRestricted,
    WrongPassword,
    MissingRoom,
    RoomFull,
    RoomLimit,
    NameAlreadyUsed,
    UnknownMember,
    StorageUnavailable,
    Busy,
    ProtectedRoom,
    RoomOccupied,
    RoomHasChildren,
    InvalidParent,
    IdentityInUse,
    RoleLimit,
    BanLimit,
    UnknownBan,
    SharedStaffAddress,
    ResponseTooLarge,
    UnknownMessage,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GroupCommand {
    RememberOwner {
        enabled: bool,
    },
    List,
    Save {
        id: Option<u32>,
        name: String,
        rights: GroupRights,
    },
    Delete {
        group: u32,
    },
    Assign {
        group: u32,
        member: u64,
        enabled: bool,
    },
    Remove {
        group: u32,
        grant: u32,
    },
    Issue {
        group: u32,
    },
    Revoke {
        key: u32,
    },
    Redeem {
        token: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum GroupRights {
    Custom {
        create: bool,
        delete_messages: bool,
        move_members: bool,
        kick: bool,
        mute: bool,
    },
    Server {
        create: bool,
        moderate: bool,
    },
    Channel {
        room: u32,
        enter: bool,
        speak: bool,
        inherit: bool,
    },
}

#[derive(Clone, Deserialize, Serialize)]
pub struct GroupView {
    pub id: u32,
    pub name: String,
    pub rights: GroupRights,
    pub members: Vec<(u32, String, Option<u64>)>,
    pub keys: Vec<u32>,
}

#[derive(Default, Deserialize, Serialize)]
pub struct GroupPanel {
    #[serde(default)]
    pub owner_bound: bool,
    #[serde(default)]
    pub can_bind: bool,
    pub groups: Vec<GroupView>,
    pub issued: Option<String>,
}

pub type Reply = Result<Snapshot, Error>;

pub fn encode(value: &impl Serialize) -> io::Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(io::Error::other)
}

pub fn decode<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> io::Result<T> {
    serde_json::from_slice(bytes).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v5_role_requests_and_replies_keep_their_json_shape() {
        let json = br#"{"action":"grant","member":21,"privilege":"moderate","enabled":true}"#;
        let request = decode::<Request>(json).unwrap();
        assert!(matches!(
            request,
            Request::Grant {
                member: 21,
                privilege: Privilege::Moderate,
                enabled: true,
            }
        ));
        assert_eq!(encode(&request).unwrap(), json);
        assert_eq!(
            encode(&Reply::Err(Error::EntryRestricted)).unwrap(),
            br#"{"Err":"entry_restricted"}"#,
        );
        let reply = br#"{"Ok":{"current_room":3,"member_id":17,"role":"room_manager_moderator","voice_epoch":9,"rooms":[]}}"#;
        let Ok(snapshot) = decode::<Reply>(reply).unwrap() else {
            panic!("expected a room snapshot");
        };
        assert!(snapshot.role == Role::RoomManagerModerator);
        assert_eq!(encode(&Reply::Ok(snapshot)).unwrap(), reply);
    }
}
