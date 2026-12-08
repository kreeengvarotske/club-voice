use club_voice_server::online::OnlineHost;
use std::{
    collections::BTreeSet,
    env, fs,
    future::Future,
    io::{self, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};
#[path = "online_host/discovery.rs"]
mod discovery;
#[path = "online_host/setup.rs"]
mod setup;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct HostedFiles {
    certificate: Vec<u8>,
    key: Vec<u8>,
    password: String,
    owner: Option<String>,
    rooms: PathBuf,
}

#[derive(Clone)]
struct TlsFiles {
    certificate: PathBuf,
    key: PathBuf,
    bundle: Option<PathBuf>,
}

impl TlsFiles {
    fn new(certificate: &str, key: &str) -> Self {
        Self {
            certificate: certificate.into(),
            key: key.into(),
            bundle: env::var_os("CLUB_VOICE_TLS_BUNDLE_FILE").map(PathBuf::from),
        }
    }

    fn read(&self) -> io::Result<(Vec<u8>, Vec<u8>)> {
        fn read(path: &Path, description: &str) -> io::Result<Vec<u8>> {
            fs::read(path).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("Cannot read {description} at {}: {error}", path.display()),
                )
            })
        }
        if let Some(path) = &self.bundle {
            let bundle = read(path, "TLS bundle")?;
            Ok((bundle.clone(), bundle))
        } else {
            Ok((
                read(&self.certificate, "certificate")?,
                read(&self.key, "private key")?,
            ))
        }
    }
}

fn hosted_files(tls: &TlsFiles, interactive: bool) -> Result<HostedFiles> {
    fn secret(path: &Path, description: &str) -> io::Result<String> {
        setup::read_secret(path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("Cannot read {description} at {}: {error}", path.display()),
            )
        })
    }
    let password =
        setup::admission_password(|| match env::var_os("CLUB_VOICE_SERVER_PASSWORD_FILE") {
            Some(path) => Ok(secret(Path::new(&path), "server password file")?),
            None if interactive => Ok(club_voice_protocol::online::prompt_password()?),
            None => Err(
                "Set CLUB_VOICE_SERVER_PASSWORD_FILE or CLUB_VOICE_OPEN_JOIN=1 for --check-config."
                    .into(),
            ),
        })?;
    let owner = env::var_os("CLUB_VOICE_OWNER_PASSWORD_FILE")
        .map(|path| secret(Path::new(&path), "owner password file"))
        .transpose()?;
    let rooms = env::var_os("CLUB_VOICE_ROOMS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| tls.key.with_extension("rooms"));
    let (certificate, key) = tls.read()?;
    Ok(HostedFiles {
        certificate,
        key,
        password,
        owner,
        rooms,
    })
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let history_rooms = history_configuration()?;
    if let [mode, address, certificate, key] = args.as_slice()
        && mode == "--check-config"
    {
        let address: SocketAddr = address.parse()?;
        let files = hosted_files(&TlsFiles::new(certificate, key), false)?;
        OnlineHost::check_configuration(
            files.certificate,
            files.key,
            files.password,
            files.owner,
            files.rooms,
        )?;
        println!(
            "PASS: Club Voice configuration is valid for {address}. No UDP listener was opened."
        );
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let desktop = args.as_slice() == ["--setup-desktop"];
        let signal = (!desktop).then(shutdown_signal).transpose()?;
        let shutdown = async move {
            if let Some(signal) = signal {
                signal.await;
            } else {
                let (closed, wait) = tokio::sync::oneshot::channel();
                std::thread::spawn(move || {
                    let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
                    let _ = closed.send(());
                });
                let _ = wait.await;
            }
        };
        let mut discovery_prefix = None;
        let mut tls_files = None;
        let host = match args.as_slice() {
            [mode] if mode == "--setup" => setup::host(None, None)?,
            [mode] if mode == "--setup-desktop" => setup::host(Some("127.0.0.1:40772"), None)?,
            [mode, address] if mode == "--setup" => setup::host(Some(address), None)?,
            [mode, address, secondary] if mode == "--setup" => setup::host(Some(address), Some(secondary))?,
            [mode, ip] if mode == "--setup-local" => setup::host_local(ip)?,
            [mode, ip, prefix] if mode == "--setup-local" => {
                let prefix: u8 = prefix.parse()?;
                if !(1..=32).contains(&prefix) {
                    return Err("Invalid IPv4 prefix length".into());
                }
                discovery_prefix = (prefix < 31).then_some(prefix);
                setup::host_local(ip)?
            }
            [address, certificate, key] => {
                let address = address.parse()?;
                let tls = TlsFiles::new(certificate, key);
                let files = hosted_files(&tls, true)?;
                tls_files = Some(tls);
                OnlineHost::bind_with_room_directory(address, files.certificate, files.key, files.password, files.owner, files.rooms)?
            }
            _ => return Err("Usage: online_host --setup [ADDRESS:PORT [SECONDARY_ADDRESS:PORT]], online_host --setup-local PRIVATE_IP, or online_host [--check-config] ADDRESS:PORT CERTIFICATE PRIVATE_KEY (PEM or DER)".into()),
        };
        let host = if desktop || env::var("CLUB_VOICE_TEMPORARY_ROOMS").as_deref() == Ok("1")
            || args.first().is_some_and(|mode| mode == "--setup-local")
        {
            host.with_temporary_rooms()
        } else {
            host
        };
        let host = match history_rooms { Some(rooms) => host.restrict_chat_history(rooms), None => host };
        let reload = tls_reload(&host, tls_files)?;
        let address = host.address()?;
        println!("Online voice listening on {address} (QUIC/UDP)");
        io::stdout().flush()?;
        let serve = async {
            if let (Some(prefix), SocketAddr::V4(voice)) = (discovery_prefix, address) {
                tokio::select! {
                    () = host.serve() => {}
                    result = discovery::serve(voice, prefix) => {
                        if let Err(error) = result {
                            eprintln!("LAN discovery is unavailable: {error}. Players can enter {address} manually.");
                        }
                        host.serve().await;
                    }
                }
            } else {
                host.serve().await;
            }
        };
        tokio::pin!(serve);
        tokio::select! {
            () = &mut serve => {}
            () = reload => {}
            () = shutdown => {
                println!("Stopping Club Voice server");
                if tokio::time::timeout(Duration::from_secs(3), async {
                    tokio::join!(host.shutdown(), &mut serve);
                }).await.is_err() {
                    eprintln!("Shutdown deadline reached; closing remaining connections");
                }
            }
        }
        Ok(())
    })
}

#[cfg(unix)]
fn tls_reload(
    host: &OnlineHost,
    files: Option<TlsFiles>,
) -> io::Result<impl Future<Output = ()> + '_> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut hangup = files
        .as_ref()
        .map(|_| signal(SignalKind::hangup()))
        .transpose()?;
    Ok(async move {
        if let (Some(files), Some(hangup)) = (files, hangup.as_mut()) {
            while hangup.recv().await.is_some() {
                let files = files.clone();
                let result = async {
                    let (certificate, key) =
                        tokio::task::spawn_blocking(move || files.read()).await??;
                    host.reload_tls(certificate, key)
                }
                .await;
                match result {
                    Ok(()) => eprintln!("Reloaded Club Voice TLS certificate"),
                    Err(error) => eprintln!(
                        "Could not reload Club Voice TLS; keeping current certificate: {error}"
                    ),
                }
            }
        }
        std::future::pending::<()>().await;
    })
}

#[cfg(not(unix))]
fn tls_reload(
    _host: &OnlineHost,
    _files: Option<TlsFiles>,
) -> io::Result<impl Future<Output = ()>> {
    Ok(std::future::pending())
}

fn history_configuration() -> Result<Option<BTreeSet<u32>>> {
    if env::var("CLUB_VOICE_CHAT_HISTORY").as_deref() == Ok("0") {
        return Ok(Some(BTreeSet::new()));
    }
    let Some(value) = env::var_os("CLUB_VOICE_CHAT_HISTORY_ROOMS") else {
        return Ok(None);
    };
    let text = value
        .to_str()
        .ok_or("CLUB_VOICE_CHAT_HISTORY_ROOMS must contain room IDs.")?;
    let rooms: BTreeSet<_> = text
        .split(',')
        .map(|id| id.trim().parse::<u32>())
        .collect::<std::result::Result<_, _>>()
        .map_err(
            |_| "CLUB_VOICE_CHAT_HISTORY_ROOMS must contain comma-separated numeric room IDs.",
        )?;
    Ok(Some(rooms))
}

#[cfg(unix)]
fn shutdown_signal() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
    })
}

#[cfg(windows)]
fn shutdown_signal() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::windows::{ctrl_break, ctrl_c};
    let mut interrupt = ctrl_c()?;
    let mut break_signal = ctrl_break()?;
    Ok(async move {
        tokio::select! { _ = interrupt.recv() => {}, _ = break_signal.recv() => {} }
    })
}
