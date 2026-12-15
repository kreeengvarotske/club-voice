use crate::online_room_storage::Identity;
use club_voice_protocol::online::{
    CHAT_HISTORY_BYTES, CHAT_HISTORY_LIMIT, ChatLine, rooms, valid_chat, valid_name,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Longest journal record: name and text with every byte escaped, plus the
/// author and field names.
const MAX_RECORD_BYTES: usize = 4096;

/// One journal record. A deleted message is replaced by
/// `{"deleted":true}` padded with spaces, so every record keeps its byte
/// offset, which is the message ID clients see.
#[derive(Default, Deserialize, Serialize)]
struct Record {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    sender: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    text: String,
    #[serde(default)]
    unix_ms: u64,
    /// Hex SHA-256 identity of the sender, when they had one. Never sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    author: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    deleted: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

fn author_hex(identity: &Identity) -> String {
    identity.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Who may remove a message, decided by the caller from the author.
pub(crate) enum DeleteError {
    Unknown,
    Denied,
    Io(io::Error),
}

impl From<io::Error> for DeleteError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub(crate) struct History {
    directory: PathBuf,
    io: Mutex<()>,
}

impl History {
    pub fn new(state: &Path) -> Self {
        Self {
            directory: state.join("chat"),
            io: Mutex::new(()),
        }
    }

    fn file(&self, room: u32) -> PathBuf {
        self.directory.join(format!("room-{room}.json"))
    }

    fn journal(&self, room: u32) -> PathBuf {
        self.directory.join(format!("room-{room}.jsonl"))
    }

    /// The last visible messages, oldest first. `reader` marks their own.
    pub fn read(&self, room: u32, reader: Option<&Identity>) -> io::Result<Vec<ChatLine>> {
        let _read = self.io.lock().unwrap();
        let mut file = match File::open(self.journal(room)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return self.read_legacy(room),
            Err(error) => return Err(error),
        };
        let (offset, bytes) = tail(&mut file)?;
        let end = committed_end(&bytes);
        let start = if offset == 0 {
            0
        } else {
            bytes
                .iter()
                .position(|&byte| byte == b'\n')
                .map_or(end, |i| i + 1)
        };
        if start >= end {
            return Ok(Vec::new());
        }
        let reader = reader.map(author_hex);
        let mut lines = Vec::new();
        let mut line_end = end - 1;
        for line in bytes[start..end - 1].rsplit(|&byte| byte == b'\n') {
            let line_start = line_end - line.len();
            line_end = line_start.saturating_sub(1);
            let record: Record = rooms::decode(line)?;
            if record.deleted {
                continue;
            }
            if !valid_name(&record.sender) || !valid_chat(&record.text) {
                return Err(invalid_history());
            }
            lines.push(ChatLine {
                own: reader.is_some() && record.author == reader,
                id: Some(offset + line_start as u64),
                sender: record.sender,
                text: record.text,
                unix_ms: record.unix_ms,
            });
            if lines.len() == CHAT_HISTORY_LIMIT {
                break;
            }
        }
        lines.reverse();
        Ok(lines)
    }

    /// Replaces one message in the journal. `allow` sees the
    /// author's identity (None for messages saved without one).
    pub fn delete(
        &self,
        room: u32,
        message: u64,
        allow: impl FnOnce(Option<&Identity>) -> bool,
    ) -> Result<(), DeleteError> {
        let _write = self.io.lock().unwrap();
        let path = self.journal(room);
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(DeleteError::Unknown);
            }
            Err(error) => return Err(error.into()),
        };
        let length = file.metadata()?.len();
        if message >= length {
            return Err(DeleteError::Unknown);
        }
        // An ID must be the first byte of a record.
        let before = message.saturating_sub(1);
        file.seek(SeekFrom::Start(before))?;
        let mut bytes = Vec::new();
        (&mut file)
            .take(MAX_RECORD_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        let record = if message == 0 {
            &bytes[..]
        } else if bytes.first() == Some(&b'\n') {
            &bytes[1..]
        } else {
            return Err(DeleteError::Unknown);
        };
        let Some(len) = record.iter().position(|&byte| byte == b'\n') else {
            return Err(DeleteError::Unknown);
        };
        let Ok(found) = rooms::decode::<Record>(&record[..len]) else {
            return Err(DeleteError::Unknown);
        };
        if found.deleted {
            return Err(DeleteError::Unknown);
        }
        let author = found.author.as_deref().and_then(from_hex);
        if !allow(author.as_ref()) {
            return Err(DeleteError::Denied);
        }
        let mut tombstone = rooms::encode(&Record {
            deleted: true,
            ..Record::default()
        })?;
        if tombstone.len() > len {
            return Err(DeleteError::Unknown);
        }
        tombstone.resize(len, b' ');
        // A failed write must leave the entire original journal readable.
        // Copy straight to a sibling file so journal size does not affect memory.
        file.rewind()?;
        let mut replacement = tempfile::NamedTempFile::new_in(&self.directory)?;
        replacement
            .as_file()
            .set_permissions(file.metadata()?.permissions())?;
        let copied = io::copy(&mut (&mut file).take(message), &mut replacement)?;
        if copied != message {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        }
        replacement.write_all(&tombstone)?;
        file.seek(SeekFrom::Start(message + len as u64))?;
        io::copy(&mut file, &mut replacement)?;
        drop(file);
        replacement.as_file().sync_all()?;
        replacement.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    fn read_legacy(&self, room: u32) -> io::Result<Vec<ChatLine>> {
        let file = match File::open(self.file(room)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(CHAT_HISTORY_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > CHAT_HISTORY_BYTES {
            return Err(invalid_history());
        }
        let lines: Vec<ChatLine> = rooms::decode(&bytes)?;
        if lines.len() > CHAT_HISTORY_LIMIT
            || lines
                .iter()
                .any(|line| !valid_name(&line.sender) || !valid_chat(&line.text))
        {
            return Err(invalid_history());
        }
        Ok(lines)
    }

    pub fn append(
        &self,
        room: u32,
        line: ChatLine,
        author: Option<&Identity>,
        still_exists: impl FnOnce() -> bool,
    ) -> io::Result<()> {
        let author = author.map(author_hex);
        let _write = self.io.lock().unwrap();
        if !still_exists() {
            return Ok(());
        }
        let mut directory = fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut directory, 0o700);
        directory.create(&self.directory)?;
        let path = self.journal(room);
        let mut file = match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut pending = tempfile::NamedTempFile::new_in(&self.directory)?;
                for previous in self.read_legacy(room)? {
                    append_line(&mut pending, previous, None)?;
                }
                append_line(&mut pending, line, author)?;
                pending.as_file().sync_all()?;
                pending.persist(path)?;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        // Ignore a partial final record left by an interrupted write.
        let (offset, bytes) = tail(&mut file)?;
        let end = committed_end(&bytes);
        if end != bytes.len() {
            if offset > 0 && end == 0 {
                return Err(invalid_history());
            }
            file.set_len(offset + end as u64)?;
        }
        file.seek(SeekFrom::Start(offset + end as u64))?;
        append_line(&mut file, line, author)?;
        file.sync_data()
    }

    pub fn clear(&self, room: u32) -> io::Result<()> {
        let _write = self.io.lock().unwrap();
        let legacy = self.file(room);
        let journal = self.journal(room);
        let has_legacy = legacy.try_exists()?;
        let has_journal = journal.try_exists()?;
        if !has_legacy && !has_journal {
            return Ok(());
        }
        let root = self.directory.join("archived");
        fs::create_dir_all(&root)?;
        let archive = tempfile::Builder::new()
            .prefix(&format!("room-{room}-"))
            .tempdir_in(root)?
            .keep();
        if has_legacy {
            fs::rename(legacy, archive.join("legacy.json"))?;
        }
        if has_journal {
            fs::rename(journal, archive.join("history.jsonl"))?;
        }
        Ok(())
    }
}

fn append_line(file: &mut impl Write, line: ChatLine, author: Option<String>) -> io::Result<()> {
    let mut bytes = rooms::encode(&Record {
        sender: line.sender,
        text: line.text,
        unix_ms: line.unix_ms,
        author,
        deleted: false,
    })?;
    bytes.push(b'\n');
    file.write_all(&bytes)
}

fn tail(file: &mut File) -> io::Result<(u64, Vec<u8>)> {
    let offset = file
        .metadata()?
        .len()
        .saturating_sub(CHAT_HISTORY_BYTES as u64);
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(CHAT_HISTORY_BYTES as u64)
        .read_to_end(&mut bytes)?;
    Ok((offset, bytes))
}

fn committed_end(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |i| i + 1)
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

fn invalid_history() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid room chat history")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_the_old_history_and_preserves_every_record_beyond_the_visible_tail() {
        let directory = tempfile::tempdir().unwrap();
        let history = History::new(directory.path());
        fs::create_dir(&history.directory).unwrap();
        let line = |unix_ms| ChatLine {
            sender: "Player".into(),
            text: "\\".repeat(512),
            unix_ms,
            id: None,
            own: false,
        };
        fs::write(history.file(3), rooms::encode(&[line(0)]).unwrap()).unwrap();
        assert_eq!(history.read(3, None).unwrap()[0].unix_ms, 0);
        for index in 1..=(CHAT_HISTORY_LIMIT * 2) {
            history
                .append(3, line(index as u64), None, || true)
                .unwrap();
        }
        let path = history.journal(3);
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{torn journal record")
            .unwrap();
        history.append(3, line(1000), None, || true).unwrap();
        let archive = fs::read_to_string(path).unwrap();
        assert_eq!(archive.lines().count(), CHAT_HISTORY_LIMIT * 2 + 2);
        assert_eq!(
            rooms::decode::<ChatLine>(archive.lines().next().unwrap().as_bytes())
                .unwrap()
                .unix_ms,
            0
        );
        let lines = history.read(3, None).unwrap();
        assert_eq!(lines.len(), CHAT_HISTORY_LIMIT);
        assert_eq!(lines.last().unwrap().unix_ms, 1000);
        assert!(history.read(4, None).unwrap().is_empty());
        history.clear(3).unwrap();
        assert!(history.read(3, None).unwrap().is_empty());
        let archived = fs::read_dir(history.directory.join("archived"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .join("history.jsonl");
        assert_eq!(fs::read_to_string(archived).unwrap(), archive);
    }

    #[test]
    fn deleting_overwrites_the_text_keeps_ids_and_checks_the_author() {
        let directory = tempfile::tempdir().unwrap();
        let history = History::new(directory.path());
        let (alice, bob) = ([1; 32], [2; 32]);
        let line = |text: &str| ChatLine {
            sender: "Player".into(),
            text: text.into(),
            unix_ms: 7,
            id: None,
            own: false,
        };
        history
            .append(5, line("first"), Some(&alice), || true)
            .unwrap();
        history
            .append(5, line("secret words"), Some(&alice), || true)
            .unwrap();
        history
            .append(5, line("third"), Some(&bob), || true)
            .unwrap();
        history.append(5, line("old"), None, || true).unwrap();
        let lines = history.read(5, Some(&alice)).unwrap();
        let ids: Vec<u64> = lines.iter().map(|l| l.id.unwrap()).collect();
        assert_eq!(ids[0], 0);
        assert_eq!(
            lines.iter().map(|l| l.own).collect::<Vec<_>>(),
            [true, true, false, false]
        );
        assert!(history.read(5, None).unwrap().iter().all(|l| !l.own));

        // Not a record start, past the end, and refused by the caller.
        assert!(matches!(
            history.delete(5, ids[1] + 1, |_| true),
            Err(DeleteError::Unknown)
        ));
        assert!(matches!(
            history.delete(5, 1 << 40, |_| true),
            Err(DeleteError::Unknown)
        ));
        assert!(matches!(
            history.delete(9, 0, |_| true),
            Err(DeleteError::Unknown)
        ));
        let mut seen = None;
        assert!(matches!(
            history.delete(5, ids[1], |author| {
                seen = author.copied();
                false
            }),
            Err(DeleteError::Denied)
        ));
        assert_eq!(seen, Some(alice));
        let mut legacy_author = Some([0; 32]);
        assert!(matches!(
            history.delete(5, ids[3], |author| {
                legacy_author = author.copied();
                false
            }),
            Err(DeleteError::Denied)
        ));
        assert_eq!(legacy_author, None);

        let before = fs::metadata(history.journal(5)).unwrap().len();
        assert!(history.delete(5, ids[1], |_| true).is_ok());
        assert!(matches!(
            history.delete(5, ids[1], |_| true),
            Err(DeleteError::Unknown)
        ));
        assert_eq!(fs::metadata(history.journal(5)).unwrap().len(), before);
        assert!(
            !fs::read_to_string(history.journal(5))
                .unwrap()
                .contains("secret")
        );
        let after = history.read(5, Some(&bob)).unwrap();
        assert_eq!(
            after
                .iter()
                .map(|l| (l.id.unwrap(), l.text.as_str(), l.own))
                .collect::<Vec<_>>(),
            [
                (ids[0], "first", false),
                (ids[2], "third", true),
                (ids[3], "old", false)
            ]
        );
        // New messages still append after the overwritten record.
        history
            .append(5, line("fourth"), Some(&bob), || true)
            .unwrap();
        assert_eq!(
            history.read(5, None).unwrap().last().unwrap().text,
            "fourth"
        );
    }
}
