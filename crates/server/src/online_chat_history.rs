use club_voice_protocol::online::{
    CHAT_HISTORY_BYTES, CHAT_HISTORY_LIMIT, ChatLine, rooms, valid_chat, valid_name,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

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

    pub fn read(&self, room: u32) -> io::Result<Vec<ChatLine>> {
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
        let mut lines = Vec::new();
        for line in bytes[start..end - 1]
            .rsplit(|&byte| byte == b'\n')
            .take(CHAT_HISTORY_LIMIT)
        {
            let line: ChatLine = rooms::decode(line)?;
            if !valid_name(&line.sender) || !valid_chat(&line.text) {
                return Err(invalid_history());
            }
            lines.push(line);
        }
        lines.reverse();
        Ok(lines)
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
        still_exists: impl FnOnce() -> bool,
    ) -> io::Result<()> {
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
                    append_line(&mut pending, &previous)?;
                }
                append_line(&mut pending, &line)?;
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
        append_line(&mut file, &line)?;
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

fn append_line(file: &mut impl Write, line: &ChatLine) -> io::Result<()> {
    let mut bytes = rooms::encode(line)?;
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
        };
        fs::write(history.file(3), rooms::encode(&[line(0)]).unwrap()).unwrap();
        assert_eq!(history.read(3).unwrap()[0].unix_ms, 0);
        for index in 1..=(CHAT_HISTORY_LIMIT * 2) {
            history.append(3, line(index as u64), || true).unwrap();
        }
        let path = history.journal(3);
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{torn journal record")
            .unwrap();
        history.append(3, line(1000), || true).unwrap();
        let archive = fs::read_to_string(path).unwrap();
        assert_eq!(archive.lines().count(), CHAT_HISTORY_LIMIT * 2 + 2);
        assert_eq!(
            rooms::decode::<ChatLine>(archive.lines().next().unwrap().as_bytes())
                .unwrap()
                .unix_ms,
            0
        );
        let lines = history.read(3).unwrap();
        assert_eq!(lines.len(), CHAT_HISTORY_LIMIT);
        assert_eq!(lines.last().unwrap().unix_ms, 1000);
        assert!(history.read(4).unwrap().is_empty());
        history.clear(3).unwrap();
        assert!(history.read(3).unwrap().is_empty());
        let archived = fs::read_dir(history.directory.join("archived"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .join("history.jsonl");
        assert_eq!(fs::read_to_string(archived).unwrap(), archive);
    }
}
