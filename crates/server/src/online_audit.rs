//! Bounded server-side audit history for successful moderation actions.
use club_voice_protocol::online::rooms::{self, BanSummary, Privilege, Role};
use serde::Serialize;
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_LOG_BYTES: u64 = 1024 * 1024;

#[derive(Serialize)]
pub(crate) struct Member {
    pub id: u64,
    pub name: String,
    pub role: Role,
    pub room: u32,
}

#[derive(Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum Action {
    Groups {
        operation: String,
        group: Option<u32>,
    },
    Move {
        destination: u32,
    },
    Kick,
    SetServerVoice {
        mic_muted: bool,
        deafened: bool,
    },
    Ban {
        ban: BanSummary,
    },
    Unban {
        ban: BanSummary,
    },
    Grant {
        privilege: Privilege,
        enabled: bool,
    },
    SetRole {
        role: club_voice_protocol::online::rooms::AssignableRole,
    },
    /// Someone else's message; the text is not kept.
    DeleteMessage {
        room: u32,
        message: u64,
    },
}

#[derive(Serialize)]
pub(crate) struct Entry {
    unix_ms: u64,
    server_pid: u32,
    pub actor: Member,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Member>,
    #[serde(flatten)]
    action: Action,
}

impl Entry {
    pub fn new(actor: Member, target: Member, action: Action) -> Self {
        Self::with_target(actor, Some(target), action)
    }

    pub fn with_target(actor: Member, target: Option<Member>, action: Action) -> Self {
        Self {
            unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .try_into()
                .unwrap_or(u64::MAX),
            server_pid: std::process::id(),
            actor,
            target,
            action,
        }
    }
}

pub(crate) struct Log {
    current: PathBuf,
    previous: PathBuf,
    write: Mutex<()>,
}

impl Log {
    pub fn new(directory: &Path) -> Self {
        Self {
            current: directory.join("moderation.jsonl"),
            previous: directory.join("moderation.previous.jsonl"),
            write: Mutex::new(()),
        }
    }

    pub fn record(&self, entry: &Entry) {
        if let Err(error) = self.append(entry) {
            eprintln!("Could not write moderation audit log: {error}");
        }
    }

    fn append(&self, entry: &Entry) -> io::Result<()> {
        let mut line = rooms::encode(entry)?;
        line.push(b'\n');
        let _write = self.write.lock().unwrap();
        match fs::metadata(&self.current) {
            Ok(metadata) if metadata.len().saturating_add(line.len() as u64) > MAX_LOG_BYTES => {
                fs::rename(&self.current, &self.previous)?;
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&self.current)?;
        file.write_all(&line)?;
        file.sync_data()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_current_and_previous_segment() {
        let directory = tempfile::tempdir().unwrap();
        let log = Log::new(directory.path());
        fs::write(&log.previous, b"old segment").unwrap();
        fs::File::create(&log.current)
            .unwrap()
            .set_len(MAX_LOG_BYTES)
            .unwrap();
        let entry = Entry::new(
            Member {
                id: 1,
                name: "Owner".into(),
                role: Role::Owner,
                room: 0,
            },
            Member {
                id: 2,
                name: "Player".into(),
                role: Role::Member,
                room: 0,
            },
            Action::Kick,
        );
        log.append(&entry).unwrap();
        let current = fs::read_to_string(&log.current).unwrap();
        assert_eq!(current.lines().count(), 1);
        assert!(current.contains("\"action\":\"kick\""));
        assert_eq!(fs::metadata(&log.previous).unwrap().len(), MAX_LOG_BYTES);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }
}
