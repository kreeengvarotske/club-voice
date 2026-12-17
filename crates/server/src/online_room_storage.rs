//! One immutable, atomically published record per custom room.
use crate::{online_audit, online_chat_history};
use club_voice_protocol::online::{rooms, valid_invite, valid_name};
use ring::{
    digest, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use rooms::{Privilege, RoomAccess};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read, Write},
    num::NonZeroU32,
    path::PathBuf,
};

const VERSION: u32 = 1;
const PASSWORD_ROUNDS: NonZeroU32 = NonZeroU32::new(600_000).unwrap();
const MAX_RECORD_BYTES: u64 = 4096;
const MAX_ROLE_FILE_BYTES: u64 = 512 * 1024;
pub(crate) const ROLE_LIMIT: usize = 256;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RoleGrants {
    #[serde(default)]
    pub groups: crate::online_rooms::groups::Directory,
    pub managers: BTreeSet<Identity>,
    pub moderators: BTreeSet<Identity>,
}

fn role_prefix(privilege: Privilege) -> &'static str {
    match privilege {
        Privilege::ManageRooms => "manager",
        Privilege::Moderate => "moderator",
    }
}

pub(crate) type Identity = [u8; 32];

pub(crate) fn identity(credential: &str) -> Option<Identity> {
    let secret = from_hex(credential)?;
    digest::digest(&digest::SHA256, &secret)
        .as_ref()
        .try_into()
        .ok()
}

fn from_hex(text: &str) -> Option<Identity> {
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut bytes = [0; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

#[cfg(test)]
fn hex(bytes: &Identity) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(64);
    for byte in bytes {
        let _ = write!(&mut text, "{byte:02x}");
    }
    text
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct PasswordHash {
    salt: [u8; 16],
    hash: [u8; 32],
}

impl PasswordHash {
    pub fn new(password: &str) -> io::Result<Self> {
        let mut salt = [0; 16];
        SystemRandom::new()
            .fill(&mut salt)
            .map_err(|_| io::Error::other("could not generate room password salt"))?;
        let mut hash = [0; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            PASSWORD_ROUNDS,
            &salt,
            password.as_bytes(),
            &mut hash,
        );
        Ok(Self { salt, hash })
    }

    pub fn matches(&self, password: &str) -> bool {
        valid_invite(password)
            && pbkdf2::verify(
                pbkdf2::PBKDF2_HMAC_SHA256,
                PASSWORD_ROUNDS,
                &self.salt,
                password.as_bytes(),
                &self.hash,
            )
            .is_ok()
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    version: u32,
    pub id: u32,
    pub name: String,
    pub password: Option<PasswordHash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    #[serde(default, skip_serializing_if = "open_access")]
    pub access: RoomAccess,
}

fn open_access(access: &RoomAccess) -> bool {
    access.is_open()
}

impl Record {
    pub fn new(
        id: u32,
        name: String,
        password: String,
        parent: Option<u32>,
        access: RoomAccess,
    ) -> io::Result<Self> {
        let password = (!password.is_empty())
            .then(|| PasswordHash::new(&password))
            .transpose()?;
        Ok(Self {
            version: VERSION,
            id,
            name,
            password,
            parent,
            access,
        })
    }

    pub fn edit(
        id: u32,
        name: String,
        existing: Option<PasswordHash>,
        password: Option<String>,
        parent: Option<u32>,
        access: RoomAccess,
    ) -> io::Result<Self> {
        match password {
            Some(password) => Self::new(id, name, password, parent, access),
            None => Ok(Self {
                version: VERSION,
                id,
                name,
                password: existing,
                parent,
                access,
            }),
        }
    }
}

pub(crate) struct Store {
    directory: PathBuf,
    pub audit: online_audit::Log,
    pub chat: online_chat_history::History,
    _lease: Option<File>,
}

impl Store {
    pub fn directory(&self) -> &std::path::Path {
        &self.directory
    }

    pub fn open(directory: PathBuf, exclusive: bool) -> io::Result<Self> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&directory)?;
        let lease = if exclusive {
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(directory.join("server.lock"))?;
            match file.try_lock() {
                Ok(()) => Some(file),
                Err(fs::TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        format!("Another Club Voice server is using {}", directory.display()),
                    ));
                }
                Err(fs::TryLockError::Error(error)) => return Err(error),
            }
        } else {
            None
        };
        let audit = online_audit::Log::new(&directory);
        let chat = online_chat_history::History::new(&directory);
        Ok(Self {
            directory,
            audit,
            chat,
            _lease: lease,
        })
    }

    pub fn check_writable(&self) -> io::Result<()> {
        let mut probe = tempfile::NamedTempFile::new_in(&self.directory)?;
        probe.write_all(b"club-voice")?;
        probe.as_file().sync_all()?;
        probe.close()
    }

    pub fn load(&self, first_id: u32, limit: usize) -> io::Result<Vec<Record>> {
        let mut rooms = Vec::new();
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let filename = entry.file_name();
            let Some(id) = filename
                .to_str()
                .and_then(|name| name.strip_prefix("room-"))
                .and_then(|name| name.strip_suffix(".json"))
            else {
                continue;
            };
            let id = id.parse::<u32>().map_err(|_| invalid_record())?;
            if rooms.len() == limit
                || id < first_id
                || id == u32::MAX
                || !entry.file_type()?.is_file()
            {
                return Err(invalid_record());
            }
            let mut bytes = Vec::new();
            File::open(entry.path())?
                .take(MAX_RECORD_BYTES + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_RECORD_BYTES {
                return Err(invalid_record());
            }
            let room: Record = rooms::decode(&bytes)?;
            if room.version != VERSION
                || room.id != id
                || !valid_name(&room.name)
                || room.name.trim() != room.name
            {
                return Err(invalid_record());
            }
            rooms.push(room);
        }
        rooms.sort_unstable_by_key(|room| room.id);
        if rooms.windows(2).any(|pair| pair[0].id == pair[1].id) {
            return Err(invalid_record());
        }
        Ok(rooms)
    }

    pub fn save(&self, room: &Record) -> io::Result<()> {
        self.write_room(room, false)
    }

    pub fn replace(&self, room: &Record) -> io::Result<()> {
        self.write_room(room, true)
    }

    fn write_room(&self, room: &Record, replace: bool) -> io::Result<()> {
        let mut temporary = tempfile::NamedTempFile::new_in(&self.directory)?;
        temporary.write_all(&rooms::encode(room)?)?;
        temporary.as_file().sync_all()?;
        let path = self.directory.join(format!("room-{}.json", room.id));
        if replace {
            temporary.persist(path)?;
        } else {
            temporary.persist_noclobber(path)?;
        }
        Ok(())
    }

    pub fn delete(&self, id: u32) -> io::Result<()> {
        fs::remove_file(self.directory.join(format!("room-{id}.json")))
    }

    fn load_legacy_grants(&self, privilege: Privilege) -> io::Result<BTreeSet<Identity>> {
        let prefix = format!("{}-", role_prefix(privilege));
        let mut grants = BTreeSet::new();
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(filename) = name
                .to_str()
                .and_then(|name| name.strip_prefix(&prefix))
                .and_then(|name| name.strip_suffix(".role"))
            else {
                continue;
            };
            let identity = from_hex(filename).ok_or_else(invalid_record)?;
            if !entry.file_type()?.is_file()
                || grants.len() >= ROLE_LIMIT
                || !grants.insert(identity)
            {
                return Err(invalid_record());
            }
        }
        Ok(grants)
    }

    pub fn load_roles(&self) -> io::Result<RoleGrants> {
        let file = match File::open(self.directory.join("role-grants.json")) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(RoleGrants {
                    groups: Default::default(),
                    managers: self.load_legacy_grants(Privilege::ManageRooms)?,
                    moderators: self.load_legacy_grants(Privilege::Moderate)?,
                });
            }
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(MAX_ROLE_FILE_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_ROLE_FILE_BYTES {
            return Err(invalid_record());
        }
        let grants: RoleGrants = rooms::decode(&bytes)?;
        if grants.managers.len() > ROLE_LIMIT || grants.moderators.len() > ROLE_LIMIT {
            return Err(invalid_record());
        }
        Ok(grants)
    }

    pub fn save_roles(&self, grants: &RoleGrants) -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
        let bytes = rooms::encode(grants)?;
        if bytes.len() as u64 > MAX_ROLE_FILE_BYTES {
            return Err(invalid_record());
        }
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        file.persist(self.directory.join("role-grants.json"))?;
        Ok(())
    }
}

fn invalid_record() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid saved room configuration",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_roles_atomically_replace_legacy_grants() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path().to_path_buf(), true).unwrap();
        let first = [1; 32];
        let second = [2; 32];
        fs::write(
            root.path().join(format!("manager-{}.role", hex(&first))),
            [],
        )
        .unwrap();
        let mut grants = store.load_roles().unwrap();
        assert_eq!(grants.managers, BTreeSet::from([first]));
        grants.moderators.insert(first);
        grants.moderators.insert(second);
        store.save_roles(&grants).unwrap();
        grants.managers.clear();
        grants.moderators.remove(&first);
        store.save_roles(&grants).unwrap();
        drop(store);
        let reopened = Store::open(root.path().to_path_buf(), true).unwrap();
        let grants = reopened.load_roles().unwrap();
        assert!(grants.managers.is_empty());
        assert_eq!(grants.moderators, BTreeSet::from([second]));
    }
}
