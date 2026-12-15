//! The last server you got into, kept in `Club Voice/egui-last-login.json`
//! under the user data directory and filled into the start screen on the
//! next launch.
//!
//! Written only after a connection succeeds, so a failed attempt never
//! replaces details that worked. The server password is never stored.

use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LastLogin {
    pub address: String,
    pub name: String,
    /// Optional display name for the server.
    pub server_name: String,
    /// Certificate or invitation file for a private server.
    pub certificate_path: String,
    pub pinned_certificate: Option<Vec<u8>>,
}

impl LastLogin {
    pub fn from_json(v: &Value) -> Option<Self> {
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        let login = Self {
            address: text("address"),
            name: text("name"),
            server_name: text("server_name"),
            certificate_path: text("certificate_path"),
            pinned_certificate: v["pinned_certificate"]
                .as_str()
                .and_then(|s| data_encoding::BASE64URL_NOPAD.decode(s.as_bytes()).ok()),
        };
        (!login.address.is_empty() || !login.certificate_path.is_empty()).then_some(login)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "address": self.address,
            "name": self.name,
            "server_name": self.server_name,
            "certificate_path": self.certificate_path,
            "pinned_certificate": self.pinned_certificate.as_deref().map(|cert| data_encoding::BASE64URL_NOPAD.encode(cert)),
        })
    }

    pub fn load() -> Option<Self> {
        let bytes = fs::read(path()?).ok()?;
        Self::from_json(&serde_json::from_slice(&bytes).ok()?)
    }

    pub fn forget() {
        if let Some(path) = path() {
            let _ = fs::remove_file(path.with_extension("json.tmp"));
            let _ = fs::remove_file(path);
        }
    }

    /// Best effort, through a temporary file so a crash mid-write keeps the
    /// previous details.
    pub fn save(&self) {
        let Some(path) = path() else { return };
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if fs::write(
            &tmp,
            serde_json::to_vec_pretty(&self.to_json()).unwrap_or_default(),
        )
        .is_ok()
        {
            let _ = fs::rename(tmp, path);
        }
    }
}

fn path() -> Option<PathBuf> {
    if std::env::var_os("CV_NO_SETTINGS").is_some() {
        return None;
    }
    crate::net::data_directory().map(|d| d.join("Club Voice").join("egui-last-login.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_has_no_password_field() {
        let login = LastLogin {
            address: "192.168.1.20:40772".into(),
            name: "Maxim".into(),
            server_name: "Dorm".into(),
            certificate_path: "C:\\club-voice.der".into(),
            pinned_certificate: Some(vec![1, 2, 3]),
        };
        let v = login.to_json();
        assert!(v.get("password").is_none());
        assert_eq!(LastLogin::from_json(&v), Some(login));
    }

    #[test]
    fn empty_or_broken_files_give_nothing() {
        assert_eq!(LastLogin::from_json(&json!(null)), None);
        assert_eq!(LastLogin::from_json(&json!({"name": "only a name"})), None);
    }
}
