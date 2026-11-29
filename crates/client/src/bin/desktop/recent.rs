use super::{JoinForm, ServerAddress, identity};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct RecentServer {
    pub address: String,
    pub name: String,
    pub certificate_name: String,
    pub certificate: Option<Vec<u8>>,
    #[serde(default)]
    pub remember_password: bool,
}

impl RecentServer {
    fn path() -> Option<PathBuf> {
        Some(identity::data_directory()?.join("Club Voice/recent-server.json"))
    }

    pub fn load() -> Option<Self> {
        serde_json::from_slice(&fs::read(Self::path()?).ok()?).ok()
    }

    pub fn into_form(self) -> JoinForm {
        let password = if self.remember_password {
            self.read_password().unwrap_or_default()
        } else {
            String::new()
        };
        JoinForm {
            address: self.address,
            name: self.name,
            server_name: self.certificate_name,
            invitation_certificate: self.certificate,
            password,
            remember_password: self.remember_password && cfg!(windows),
            ..JoinForm::default()
        }
    }

    pub fn save(&mut self, password: &str) -> io::Result<()> {
        let path = Self::path().ok_or_else(|| io::Error::other("No application data directory"))?;
        #[cfg(windows)]
        if let Ok(entry) = self.password_entry() {
            if self.remember_password {
                self.remember_password = entry.set_password(password).is_ok();
            } else {
                let _ = entry.delete_credential();
            }
        } else {
            self.remember_password = false;
        }
        #[cfg(not(windows))]
        {
            let _ = password;
            self.remember_password = false;
        }
        write_json(&path, self)
    }

    fn read_password(&self) -> Option<String> {
        #[cfg(windows)]
        return self.password_entry().ok()?.get_password().ok();
        #[cfg(not(windows))]
        None
    }

    #[cfg(windows)]
    fn password_entry(&self) -> keyring::Result<keyring::Entry> {
        let endpoint = format!("{}\0{}", self.address, self.certificate_name);
        let key = identity::server_key(&endpoint, self.certificate.as_deref().unwrap_or_default());
        keyring::Entry::new("Club Voice server", &key)
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Bookmark {
    pub title: String,
    pub server: RecentServer,
}

pub(super) struct Bookmarks(PathBuf);

impl Bookmarks {
    pub fn for_user() -> Option<Self> {
        Some(Self(
            identity::data_directory()?.join("Club Voice/bookmarks"),
        ))
    }

    pub fn list(&self) -> Vec<Bookmark> {
        let Ok(files) = fs::read_dir(&self.0) else {
            return Vec::new();
        };
        let mut bookmarks: Vec<Bookmark> = files
            .filter_map(Result::ok)
            .filter(|file| {
                file.path()
                    .extension()
                    .is_some_and(|extension| extension == "json")
            })
            .filter_map(|file| serde_json::from_slice(&fs::read(file.path()).ok()?).ok())
            .filter(|bookmark: &Bookmark| Self::key(&bookmark.server.address).is_ok())
            .collect();
        bookmarks.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| a.server.address.cmp(&b.server.address))
        });
        bookmarks
    }

    pub fn store(&self, bookmark: &Bookmark) -> io::Result<()> {
        let _lock = self.lock()?;
        write_json(&self.path(&bookmark.server.address)?, bookmark)
    }

    pub fn refresh(&self, server: &RecentServer) -> io::Result<()> {
        if !self.0.is_dir() {
            return Ok(());
        }
        let _lock = self.lock()?;
        let path = self.path(&server.address)?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let mut bookmark: Bookmark = serde_json::from_slice(&bytes)?;
        bookmark.server = server.clone();
        write_json(&path, &bookmark)
    }

    pub fn remove(&self, address: &str) -> io::Result<()> {
        let _lock = self.lock()?;
        match fs::remove_file(self.path(address)?) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    fn lock(&self) -> io::Result<fs::File> {
        fs::create_dir_all(&self.0)?;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.0.join("bookmarks.lock"))?;
        file.lock()?;
        Ok(file)
    }

    fn path(&self, address: &str) -> io::Result<PathBuf> {
        Ok(self.0.join(format!("{}.json", Self::key(address)?)))
    }

    fn key(address: &str) -> io::Result<String> {
        let address: ServerAddress = address.parse()?;
        let endpoint = format!("{}\0{}", address.host(), address.port());
        Ok(identity::server_key("bookmark", endpoint.as_bytes()))
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("Invalid application data path"))?;
    fs::create_dir_all(directory)?;
    let mut pending = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(pending.as_file_mut(), value)?;
    pending.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(address: &str, name: &str) -> RecentServer {
        RecentServer {
            address: address.into(),
            name: name.into(),
            certificate_name: "club-voice.test".into(),
            certificate: Some(vec![7]),
            remember_password: false,
        }
    }

    #[test]
    fn bookmarks_survive_reload_and_refresh_only_the_matching_endpoint() {
        let directory = tempfile::tempdir().unwrap();
        let store = Bookmarks(directory.path().into());
        for (title, address) in [("First", "voice.test"), ("Second", "voice.test:40773")] {
            store
                .store(&Bookmark {
                    title: title.into(),
                    server: server(address, "Original"),
                })
                .unwrap();
        }
        store
            .refresh(&server("VOICE.TEST:40772", "Changed"))
            .unwrap();
        let bookmarks = Bookmarks(directory.path().into()).list();
        assert_eq!(bookmarks.len(), 2);
        assert_eq!(bookmarks[0].title, "First");
        assert_eq!(bookmarks[0].server.clone().into_form().name, "Changed");
        assert_eq!(bookmarks[1].server.name, "Original");
        store.remove("voice.test:40772").unwrap();
        assert_eq!(store.list().len(), 1);
    }
}
