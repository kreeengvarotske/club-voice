use club_voice_protocol::online::{
    CHAT_HISTORY_BYTES, CHAT_HISTORY_LIMIT, ChatLine, rooms, valid_chat, valid_name,
};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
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

    pub fn read(&self, room: u32) -> io::Result<Vec<ChatLine>> {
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
        let mut lines = self.read(room)?;
        if lines.len() == CHAT_HISTORY_LIMIT {
            lines.remove(0);
        }
        lines.push(line);
        let mut directory = fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut directory, 0o700);
        directory.create(&self.directory)?;
        let mut pending = tempfile::NamedTempFile::new_in(&self.directory)?;
        pending.write_all(&rooms::encode(&lines)?)?;
        pending.as_file().sync_all()?;
        pending.persist(self.file(room))?;
        Ok(())
    }

    pub fn clear(&self, room: u32) -> io::Result<()> {
        let _write = self.io.lock().unwrap();
        match fs::remove_file(self.file(room)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

fn invalid_history() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid room chat history")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_only_a_bounded_tail_for_each_room() {
        let directory = tempfile::tempdir().unwrap();
        let history = History::new(directory.path());
        for index in 0..=CHAT_HISTORY_LIMIT {
            history
                .append(
                    3,
                    ChatLine {
                        sender: "Player".into(),
                        text: "\\".repeat(512),
                        unix_ms: index as u64,
                    },
                    || true,
                )
                .unwrap();
        }
        let lines = history.read(3).unwrap();
        assert_eq!(lines.len(), CHAT_HISTORY_LIMIT);
        assert_eq!(lines[0].unix_ms, 1);
        assert!(history.read(4).unwrap().is_empty());
        history.clear(3).unwrap();
        assert!(history.read(3).unwrap().is_empty());
    }
}
