//! A transfer contains one server credential. The server key is authenticated
//! so importing under another server cannot disclose the original credential.
use super::{credential_path, hosted_key, read_certificate, server_key, validate};
use crate::i18n::tr;
use club_voice_protocol::online::discovery::LOCAL_CERTIFICATE_NAME;
use data_encoding::BASE64URL_NOPAD;
use eframe::egui;
use ring::{
    aead, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use std::{fs, io, num::NonZeroU32, path::Path};

const INVALID: &str = "Check the transfer password, code and server.";
const STORAGE: &str = "Could not read or save the profile.";
const PREFIX: &str = "cvprofile1-";

#[derive(Default)]
pub struct Transfer {
    password: String,
    code: String,
    replace: bool,
    status: String,
}

fn selected(address: &str, path: &str, pinned: Option<&[u8]>) -> Result<String, String> {
    let address = address.trim();
    if !path.trim().is_empty() {
        let (certificate, endpoint) = read_certificate(Path::new(path.trim()))?;
        if !address.is_empty() && endpoint.is_some_and(|e| e != address) {
            return Err(tr(
                "The invitation is for another address. Drop it again or remove the file.",
            )
            .into());
        }
        return Ok(server_key(LOCAL_CERTIFICATE_NAME, &certificate));
    }
    if let Some(cert) = pinned {
        return Ok(server_key(LOCAL_CERTIFICATE_NAME, cert));
    }
    let target = address
        .parse()
        .map_err(|_| tr("Enter the server address"))?;
    Ok(hosted_key(&target))
}

fn key(password: &str, salt: &[u8]) -> aead::LessSafeKey {
    let mut bytes = [0; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(600_000).unwrap(),
        salt,
        password.as_bytes(),
        &mut bytes,
    );
    aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &bytes).unwrap())
}

fn seal(server: &str, password: &str, credential: String) -> Result<String, &'static str> {
    let mut header = [0; 28];
    SystemRandom::new().fill(&mut header).map_err(|_| STORAGE)?;
    let mut payload = validate(credential).map_err(|_| STORAGE)?.into_bytes();
    let nonce = aead::Nonce::try_assume_unique_for_key(&header[16..]).unwrap();
    key(password, &header[..16])
        .seal_in_place_append_tag(nonce, aead::Aad::from(server.as_bytes()), &mut payload)
        .map_err(|_| STORAGE)?;
    let bytes = [&header[..], &payload].concat();
    Ok(format!("{PREFIX}{}", BASE64URL_NOPAD.encode(&bytes)))
}

fn open(server: &str, password: &str, code: &str) -> Result<String, &'static str> {
    let encoded = code.trim().strip_prefix(PREFIX).ok_or(INVALID)?;
    // salt + nonce + 64 ASCII hex digits + authentication tag
    if encoded.len() != BASE64URL_NOPAD.encode_len(16 + 12 + 64 + 16) {
        return Err(INVALID);
    }
    let mut bytes = BASE64URL_NOPAD
        .decode(encoded.as_bytes())
        .map_err(|_| INVALID)?;
    let (header, payload) = bytes.split_at_mut(28);
    let nonce = aead::Nonce::try_assume_unique_for_key(&header[16..]).unwrap();
    let plain = key(password, &header[..16])
        .open_in_place(nonce, aead::Aad::from(server.as_bytes()), payload)
        .map_err(|_| INVALID)?;
    validate(String::from_utf8(plain.to_vec()).map_err(|_| INVALID)?).map_err(|_| INVALID)
}

fn save(path: &Path, value: &str, replace: bool) -> Result<(), &'static str> {
    let temp = super::staged_key(path, value).map_err(|_| STORAGE)?;
    if replace {
        temp.persist(path).map_err(|_| STORAGE)?;
    } else if let Err(e) = temp.persist_noclobber(path) {
        if e.error.kind() == io::ErrorKind::AlreadyExists {
            if fs::read_to_string(path).is_ok_and(|s| s == value) {
                return Ok(());
            }
            return Err("Confirm replacement or export your current profile first.");
        }
        return Err(STORAGE);
    }
    Ok(())
}

impl Transfer {
    pub fn show(&mut self, ui: &mut egui::Ui, address: &str, path: &str, pinned: Option<&[u8]>) {
        ui.collapsing(tr("Transfer my profile"), |ui| {
            ui.label(tr("Use the same server address or invitation on both computers. Keep the code and password private."));
            ui.add(egui::TextEdit::singleline(&mut self.password).password(true).char_limit(256)
                .hint_text(tr("Transfer password (12+ characters)")).desired_width(f32::INFINITY));
            let export = ui.button(tr("Copy profile code")).clicked();
            if ui.add(egui::TextEdit::singleline(&mut self.code).char_limit(256)
                .hint_text(tr("Paste the encrypted code here")).desired_width(f32::INFINITY)).changed() {
                self.replace = false;
                self.status.clear();
            }
            if !self.code.is_empty() {
                ui.checkbox(&mut self.replace, tr("Replace the saved profile for this server"));
            }
            let import = ui.add_enabled(!self.code.is_empty(), egui::Button::new(tr("Import profile"))).clicked();
            if export || import {
                self.status = match selected(address, path, pinned) {
                    Err(message) => message,
                    Ok(server) => match self.apply(ui.ctx(), &server, export) {
                        Ok(message) => {
                            self.password.clear();
                            self.code.clear();
                            tr(message).to_owned()
                        }
                        Err(message) => tr(message).to_owned(),
                    },
                };
                self.replace = false;
            }
            if !self.status.is_empty() {
                ui.label(&self.status);
            }
        });
    }

    fn apply(
        &self,
        ctx: &egui::Context,
        server: &str,
        export: bool,
    ) -> Result<&'static str, &'static str> {
        if self.password.trim().chars().count() < 12 {
            return Err("Choose a transfer password with at least 12 characters.");
        }
        let path = credential_path(server).map_err(|_| STORAGE)?;
        if export {
            let value = fs::read_to_string(path).map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    "Connect to this server once before exporting."
                } else {
                    STORAGE
                }
            })?;
            ctx.copy_text(seal(server, &self.password, value)?);
            Ok("Profile code copied. Use it with this password on your other computer.")
        } else {
            let value = open(server, &self.password, &self.code)?;
            save(&path, &value, self.replace)?;
            Ok("Profile imported. Disconnect on the other computer before joining.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "starts an embedded host and writes a profile for its fresh certificate"]
    fn transfer_restores_admin_after_restart_and_rename() {
        use crate::local_server::{LocalServer, Reach};
        use crate::net::{
            AssignableRole, Request, Tag,
            tests::{join_local, reply},
        };
        let dir = tempfile::tempdir().unwrap();
        let start = || LocalServer::start_in(Reach::ThisPc, dir.path().to_owned()).unwrap();
        let mut host = start();
        let server = selected(
            &host.info.address.to_string(),
            "",
            Some(&host.info.certificate),
        )
        .unwrap();
        let (owner, _) = join_local(&host.info, "Olga");
        assert!(owner.control(
            Tag::Owner,
            Request::AuthenticateOwner {
                credential: host.info.owner_password.clone()
            }
        ));
        reply(&owner, &Tag::Owner);
        // Simulate a second PC while the owner holds the default profile.
        let (guest, snap) = join_local(&host.info, "Guest");
        let secret = "ae".repeat(32);
        assert!(guest.control(
            Tag::Refresh,
            Request::Identify {
                credential: secret.clone()
            }
        ));
        reply(&guest, &Tag::Refresh);
        let tag = Tag::SetRole {
            name: "Guest".into(),
        };
        assert!(owner.control(
            tag.clone(),
            Request::SetRole {
                member: snap.member_id,
                role: AssignableRole::Admin
            }
        ));
        reply(&owner, &tag);
        drop((guest, owner));
        host.stop();
        let password = "test transfer password";
        let transfer = Transfer {
            code: seal(&server, password, secret).unwrap(),
            password: password.into(),
            replace: true,
            ..Default::default()
        };
        transfer
            .apply(&egui::Context::default(), &server, false)
            .unwrap();
        let host = start();
        let (_guest, snap) = join_local(&host.info, "Renamed");
        assert_eq!(snap.role, cv_ui_model::Role::RoomManagerModerator);
    }

    #[test]
    fn encrypted_transfer_is_server_bound_and_preserves_existing_profile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.key");
        let value = "ab".repeat(32);
        let password = "test transfer password";
        let code = seal("server", password, value.clone()).unwrap();
        assert!(!code.contains(&value));
        assert!(open("other", password, &code).is_err());
        assert!(open("server", "wrong password", &code).is_err());
        assert!(open("server", password, &code[..40]).is_err());
        let restored = open("server", password, &code).unwrap();
        assert_eq!(restored, value);
        save(&path, &restored, false).unwrap();
        save(&path, &restored, false).unwrap();
        let other = "cd".repeat(32);
        assert!(save(&path, &other, false).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), value);
        save(&path, &other, true).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), other);
    }
}
