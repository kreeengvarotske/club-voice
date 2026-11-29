use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    env,
    fmt::Write as _,
    fs,
    io::{self, Write},
    path::PathBuf,
};

pub(super) fn server_key(name: &str, certificate: &[u8]) -> String {
    let mut context = digest::Context::new(&digest::SHA256);
    context.update(name.as_bytes());
    context.update(&[0]);
    context.update(certificate);
    hex(context.finish().as_ref())
}

pub(super) fn credential(server: &str) -> io::Result<String> {
    let root = data_directory()
        .ok_or_else(|| io::Error::other("No application data directory for the server identity"))?;
    let directory = root.join("Club Voice").join("identities");
    fs::create_dir_all(&directory)?;
    let path = directory.join(format!("{server}.key"));
    match fs::read_to_string(&path) {
        Ok(existing) => return validate(existing),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut random = [0; 32];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| io::Error::other("Could not generate a server identity"))?;
    let credential = hex(&random);
    let mut pending = tempfile::NamedTempFile::new_in(&directory)?;
    pending.write_all(credential.as_bytes())?;
    pending.as_file().sync_all()?;
    match pending.persist_noclobber(&path) {
        Ok(_) => Ok(credential),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            validate(fs::read_to_string(path)?)
        }
        Err(error) => Err(error.error),
    }
}

pub(super) fn data_directory() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    return env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    return env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    env::var_os("XDG_DATA_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
}

fn validate(existing: String) -> io::Result<String> {
    if existing.len() == 64 && existing.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(existing)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid saved server identity",
        ))
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut text, "{byte:02x}");
    }
    text
}
