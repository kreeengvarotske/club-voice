use club_voice_protocol::online::{
    rooms::{self, BanPage, BanSummary, Error},
    valid_name,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read, Write},
    net::IpAddr,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_BANS: usize = 128;
const MAX_FILE_BYTES: u64 = 128 * 1024;
const PAGE_SIZE: usize = 8;
const MAX_REASON_BYTES: usize = 160;
const MAX_DURATION_SECS: u32 = 365 * 24 * 60 * 60;

#[derive(Clone, Deserialize, Serialize)]
struct Record {
    address: IpAddr,
    summary: BanSummary,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Bans {
    next_id: u32,
    entries: Vec<Record>,
}

impl Default for Bans {
    fn default() -> Self {
        Self {
            next_id: 1,
            entries: Vec::new(),
        }
    }
}

impl Bans {
    pub fn load(directory: &Path) -> io::Result<Self> {
        let file = match File::open(path(directory)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(invalid_file());
        }
        let bans: Self = rooms::decode(&bytes)?;
        let mut addresses = BTreeSet::new();
        let mut previous = 0;
        if bans.next_id == 0 || bans.entries.len() > MAX_BANS {
            return Err(invalid_file());
        }
        for record in &bans.entries {
            let summary = &record.summary;
            if summary.id <= previous
                || summary.id >= bans.next_id
                || !valid_name(&summary.name)
                || !valid_reason(&summary.reason)
                || record.address != record.address.to_canonical()
                || !addresses.insert(record.address)
            {
                return Err(invalid_file());
            }
            previous = summary.id;
        }
        Ok(bans)
    }

    pub fn save(&self, directory: &Path) -> io::Result<()> {
        let mut pending = tempfile::NamedTempFile::new_in(directory)?;
        let bytes = rooms::encode(self)?;
        pending.write_all(&bytes)?;
        pending.as_file().sync_all()?;
        pending
            .persist(path(directory))
            .map_err(|error| error.error)?;
        Ok(())
    }

    pub fn is_blocked(&self, address: IpAddr) -> bool {
        let now = unix_now();
        self.entries
            .iter()
            .any(|entry| entry.address == address.to_canonical() && active(&entry.summary, now))
    }

    pub fn add(
        &mut self,
        address: IpAddr,
        name: String,
        duration_secs: Option<u32>,
        reason: String,
    ) -> Result<BanSummary, Error> {
        let reason = reason.trim().to_owned();
        if !valid_reason(&reason) || duration_secs.is_some_and(|s| s == 0 || s > MAX_DURATION_SECS)
        {
            return Err(Error::InvalidRequest);
        }
        let now = unix_now();
        let address = address.to_canonical();
        self.entries
            .retain(|entry| entry.address != address && active(&entry.summary, now));
        if self.entries.len() == MAX_BANS {
            return Err(Error::BanLimit);
        }
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or(Error::BanLimit)?;
        let summary = BanSummary {
            id,
            name,
            reason,
            expires_at_unix_secs: duration_secs.map(|duration| now + u64::from(duration)),
        };
        self.entries.push(Record {
            address,
            summary: summary.clone(),
        });
        Ok(summary)
    }

    pub fn remove(&mut self, id: u32) -> Result<BanSummary, Error> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.summary.id == id)
            .ok_or(Error::UnknownBan)?;
        Ok(self.entries.remove(index).summary)
    }

    pub fn page(&self, after: Option<u32>) -> BanPage {
        let now = unix_now();
        let mut matches = self
            .entries
            .iter()
            .map(|entry| &entry.summary)
            .filter(|entry| entry.id > after.unwrap_or_default() && active(entry, now));
        let entries: Vec<_> = matches.by_ref().take(PAGE_SIZE).cloned().collect();
        let next_after = if matches.next().is_some() {
            entries.last().map(|entry| entry.id)
        } else {
            None
        };
        BanPage {
            entries,
            next_after,
        }
    }
}

fn active(entry: &BanSummary, now: u64) -> bool {
    entry
        .expires_at_unix_secs
        .is_none_or(|expires| expires > now)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn valid_reason(reason: &str) -> bool {
    !reason.trim().is_empty()
        && reason.len() <= MAX_REASON_BYTES
        && !reason.chars().any(char::is_control)
}

fn path(directory: &Path) -> PathBuf {
    directory.join("bans.json")
}

fn invalid_file() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid saved ban list")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_and_pages_exclude_inactive_records() {
        let mut bans = Bans::default();
        let expired: IpAddr = "192.0.2.1".parse().unwrap();
        bans.add(expired, "Expired".into(), Some(60), "Test".into())
            .unwrap();
        bans.entries[0].summary.expires_at_unix_secs = Some(unix_now());
        assert!(!bans.is_blocked(expired));
        for last in 2..=10 {
            bans.add(
                IpAddr::from([192, 0, 2, last]),
                "Guest".into(),
                None,
                "Test".into(),
            )
            .unwrap();
        }
        let directory = tempfile::tempdir().unwrap();
        bans.save(directory.path()).unwrap();
        let bans = Bans::load(directory.path()).unwrap();
        let first = bans.page(None);
        assert_eq!(first.entries.len(), 8);
        let next = bans.page(first.next_after);
        assert_eq!(next.entries.len(), 1);
        assert!(next.next_after.is_none());
    }
}
