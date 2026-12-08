use club_voice_protocol::online::{discovery::LOCAL_CERTIFICATE_NAME, invite::LocalInvite};
use club_voice_server::online::OnlineHost;
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    env,
    fmt::Write as _,
    fs,
    io::{self, Write as _},
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(super) fn host(address: Option<&str>, secondary: Option<&str>) -> Result<OnlineHost> {
    let mut answer = String::new();
    let address: SocketAddr = if let Some(address) = address {
        address.parse()?
    } else {
        print!("Host IP and UDP port (for a local test: 127.0.0.1:40772): ");
        io::stdout().flush()?;
        io::stdin().read_line(&mut answer)?;
        answer.trim().parse()?
    };
    let secondary = secondary.map(str::parse::<SocketAddr>).transpose()?;
    for bind in std::iter::once(address).chain(secondary) {
        if bind.ip().is_unspecified() || bind.ip().is_multicast() || bind.port() == 0 {
            return Err("Enter a specific host or VPN IP address and a nonzero UDP port".into());
        }
    }
    if secondary == Some(address) {
        return Err("Enter two distinct addresses for LAN and remote access".into());
    }
    start(address, secondary)
}

pub(super) fn host_local(ip: &str) -> Result<OnlineHost> {
    let ip: Ipv4Addr = ip.parse()?;
    if !ip.is_private() {
        return Err("The local launcher requires a private IPv4 address.".into());
    }
    let address = SocketAddr::from((ip, club_voice_protocol::online::DEFAULT_PORT));
    match start(address, None) {
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::AddrInUse) =>
        {
            start(SocketAddr::from((ip, 0)), None)
        }
        result => result,
    }
}

fn start(address: SocketAddr, secondary: Option<SocketAddr>) -> Result<OnlineHost> {
    let base = env::var_os("CLUB_VOICE_SERVER_DIR")
        .map_or_else(|| PathBuf::from("club-voice-server-data"), PathBuf::from);
    fs::create_dir_all(&base)?;
    let base = fs::canonicalize(base)?;
    let profile = base.join("profile");
    if !profile.try_exists()? {
        initialize(&base, &profile)?;
    }
    let certificate_path = profile.join("club-voice.der");
    let password_path = profile.join("server-password.txt");
    let owner_path = profile.join("owner-password.txt");
    let certificate = fs::read(&certificate_path)?;
    let host = OnlineHost::bind_with_room_directory_on(
        address,
        secondary,
        certificate.clone(),
        fs::read(profile.join("server-key.der"))?,
        admission_password(|| read_secret(&password_path).map_err(Into::into))?,
        Some(read_secret(&owner_path)?),
        profile.join("rooms"),
    )?;
    let bound = host.address()?;
    let secondary = host.secondary_address()?;
    println!("Server address: {bound}");
    if let Some(secondary) = secondary {
        println!("Secondary server address: {secondary}");
    }
    println!("Certificate name: {LOCAL_CERTIFICATE_NAME}");
    print!("Server verification code (SHA-256): ");
    for byte in ring::digest::digest(&ring::digest::SHA256, &certificate).as_ref() {
        print!("{byte:02x}");
    }
    println!();
    println!("Client certificate file: {}", certificate_path.display());
    if open_admission() {
        println!("Server admission: open (no server password)");
    } else {
        println!("Server password file: {}", password_path.display());
    }
    println!(
        "Owner password file (keep on the host): {}",
        owner_path.display()
    );
    for (label, listener) in [
        ("Club Voice", Some(bound)),
        ("Club Voice secondary", secondary),
    ] {
        if let Some(SocketAddr::V4(listener)) = listener
            && LocalInvite::supports_address(listener)
        {
            let path = base.join(format!("{label}-{}.cvjoin", listener.port()));
            match write_invite(&path, LocalInvite::new(listener, certificate.clone())) {
                Ok(()) => println!("Join invitation for {listener}: {}", path.display()),
                Err(error) => eprintln!("Could not write the invitation for {listener}: {error}"),
            }
        }
    }
    Ok(host)
}

fn write_invite(path: &Path, invite: io::Result<LocalInvite>) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Invalid invitation path"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    invite?.write(&mut temporary)?;
    temporary.persist(path)?;
    Ok(())
}

fn initialize(base: &Path, profile: &Path) -> Result<()> {
    let pending = tempfile::TempDir::new_in(base)?;
    let mut params = rcgen::CertificateParams::new(vec![LOCAL_CERTIFICATE_NAME.into()])?;
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::minutes(10);
    params.not_after = now + time::Duration::days(90);
    let key = rcgen::KeyPair::generate()?;
    let cert = params.self_signed(&key)?;
    fs::write(pending.path().join("club-voice.der"), cert.der())?;
    fs::write(pending.path().join("server-key.der"), key.serialize_der())?;
    fs::write(pending.path().join("server-password.txt"), password()?)?;
    fs::write(pending.path().join("owner-password.txt"), password()?)?;
    fs::rename(pending.path(), profile)?;
    Ok(())
}

pub(super) fn read_secret(path: &Path) -> io::Result<String> {
    Ok(fs::read_to_string(path)?
        .trim_end_matches(['\r', '\n'])
        .to_owned())
}

fn open_admission() -> bool {
    env::var("CLUB_VOICE_OPEN_JOIN").as_deref() == Ok("1")
}

pub(super) fn admission_password(read: impl FnOnce() -> Result<String>) -> Result<String> {
    if open_admission() {
        return Ok(String::new());
    }
    let password = read()?;
    if password.is_empty() {
        return Err(
            "Empty server password. Set CLUB_VOICE_OPEN_JOIN=1 to allow open admission.".into(),
        );
    }
    Ok(password)
}

fn password() -> io::Result<String> {
    let mut bytes = [0; 24];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("Could not generate a server password"))?;
    let mut text = String::with_capacity(48);
    for byte in bytes {
        let _ = write!(&mut text, "{byte:02x}");
    }
    Ok(text)
}
