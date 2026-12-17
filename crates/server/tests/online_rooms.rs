#![cfg(feature = "online")]

use club_voice_protocol::{
    media::{GroupRoute, HEADER, Header, MAX_DATAGRAM},
    online::{
        self, ALPN,
        rooms::{self, Error, Privilege, Reply, Request, Role, RoomAccess, VoicePresence},
    },
};
use club_voice_server::online::OnlineHost;
use quinn::{Connection, Endpoint, crypto::rustls::QuicClientConfig};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::time::timeout;

const ROOM: &str = "room-acceptance-password";
const OWNER: &str = "owner-acceptance-password";
const LOCK: &str = "private-room-password";
const UPDATED_LOCK: &str = "updated-private-room-password";
const BORIS_IDENTITY: &str = "b9bda432dba8920914f02dc414fd07a6d74ffa936f41c66e42dd1a345eef069a";
const WAIT: Duration = Duration::from_secs(3);

#[tokio::test]
async fn groups_survive_restart_and_keys_are_single_use() {
    use rooms::{GroupCommand as G, GroupRights as Rights};
    let generated = rcgen::generate_simple_self_signed(vec!["voice.test".into()]).unwrap();
    let cert = generated.cert.der().to_vec();
    let dir = tempfile::tempdir().unwrap();
    let start = || {
        OnlineHost::bind_with_room_directory(
            "127.0.0.1:0".parse().unwrap(),
            cert.clone(),
            generated.signing_key.serialize_der(),
            ROOM.into(),
            Some(OWNER.into()),
            dir.path().to_path_buf(),
        )
        .unwrap()
    };
    let endpoint = client_endpoint(cert.clone());
    let (control, worker) = run_host(start());
    let address = control.address().unwrap();
    let (owner, _) = join(&endpoint, address, "Owner").await;
    let (guest, member) = join(&endpoint, address, "Guest").await;
    let _owner_updates = watch_chat(&owner);
    let _guest_updates = watch_chat(&guest);
    let auth = || Request::AuthenticateOwner {
        credential: OWNER.into(),
    };
    let identify = || Request::Identify {
        credential: BORIS_IDENTITY.into(),
    };
    request(&owner, auth()).await.unwrap();
    request(&guest, identify()).await.unwrap();
    let group = |command| Request::Groups { command };
    let owner_profile = || Request::Identify {
        credential: "aa".repeat(32),
    };
    request(&owner, owner_profile()).await.unwrap();
    let bind = |enabled| group(G::RememberOwner { enabled });
    assert!(matches!(
        request(&guest, bind(true)).await,
        Err(Error::PermissionDenied)
    ));
    assert!(
        request(&owner, bind(true))
            .await
            .unwrap()
            .groups
            .unwrap()
            .owner_bound
    );
    let create = || {
        group(G::Save {
            id: None,
            name: "Staff".into(),
            rights: Rights::Server {
                create: false,
                moderate: true,
            },
        })
    };
    assert!(matches!(
        request(&guest, create()).await,
        Err(Error::PermissionDenied)
    ));
    let staff = request(&owner, create())
        .await
        .unwrap()
        .groups
        .unwrap()
        .groups[0]
        .id;
    let issue = || group(G::Issue { group: staff });
    let token = request(&owner, issue())
        .await
        .unwrap()
        .groups
        .unwrap()
        .issued
        .unwrap();
    let redeem = || {
        group(G::Redeem {
            token: token.clone(),
        })
    };
    assert!(request(&guest, redeem()).await.unwrap().role == Role::Moderator);
    assert!(
        !std::fs::read_to_string(dir.path().join("role-grants.json"))
            .unwrap()
            .contains(&token[7..])
    );
    // Give the owner's request bucket time to refill before the room operations.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let create_room = |name: &str, parent| Request::Create {
        name: name.into(),
        parent,
        password: String::new(),
        access: RoomAccess {
            manager_entry: true,
            manager_voice: true,
        },
    };
    let parent = request(&owner, create_room("Alpha", None))
        .await
        .unwrap()
        .rooms
        .into_iter()
        .find(|r| r.name == "Alpha")
        .unwrap()
        .id;
    let child = request(&owner, create_room("Beta", Some(parent)))
        .await
        .unwrap()
        .rooms
        .into_iter()
        .find(|r| r.name == "Beta")
        .unwrap()
        .id;
    let enter = || Request::Join {
        room: child,
        password: String::new(),
    };
    assert!(matches!(
        request(&guest, enter()).await,
        Err(Error::EntryRestricted)
    ));
    let channel = request(
        &owner,
        group(G::Save {
            id: None,
            name: "Speakers".into(),
            rights: Rights::Channel {
                room: parent,
                enter: true,
                speak: true,
                inherit: true,
            },
        }),
    )
    .await
    .unwrap()
    .groups
    .unwrap()
    .groups[1]
        .id;
    request(
        &owner,
        group(G::Assign {
            group: channel,
            member,
            enabled: true,
        }),
    )
    .await
    .unwrap();
    let joined = request(&guest, enter()).await.unwrap();
    assert!(
        joined
            .rooms
            .iter()
            .find(|r| r.id == child)
            .unwrap()
            .access
            .can_speak(joined.role)
    );
    stop_host(control, worker).await;

    let (control, worker) = run_host(start());
    let address = control.address().unwrap();
    let (owner, _) = join(&endpoint, address, "Owner").await;
    let (guest, _) = join(&endpoint, address, "New nickname").await;
    let _owner_updates = watch_chat(&owner);
    let _guest_updates = watch_chat(&guest);
    assert!(request(&owner, owner_profile()).await.unwrap().role == Role::Owner);
    let panel = request(&owner, group(G::List))
        .await
        .unwrap()
        .groups
        .unwrap();
    assert!(panel.groups[0].keys.is_empty());
    assert!(panel.groups[0].members[0].2.is_none());
    assert!(request(&guest, identify()).await.unwrap().role == Role::Moderator);
    assert!(matches!(
        request(&guest, redeem()).await,
        Err(Error::PermissionDenied)
    ));
    assert!(request(&guest, enter()).await.is_ok());
    request(
        &owner,
        group(G::Remove {
            group: staff,
            grant: panel.groups[0].members[0].0,
        }),
    )
    .await
    .unwrap();
    assert!(request(&guest, Request::List).await.unwrap().role == Role::Member);
    request(&owner, group(G::Delete { group: channel }))
        .await
        .unwrap();
    assert!(
        request(&guest, Request::List)
            .await
            .unwrap()
            .rooms
            .iter()
            .find(|r| r.id == child)
            .unwrap()
            .access
            .manager_entry
    );
    request(&owner, bind(false)).await.unwrap();
    assert!(request(&owner, Request::List).await.unwrap().role == Role::Member);
    assert!(matches!(
        request(&owner, bind(true)).await,
        Err(Error::PermissionDenied)
    ));
    stop_host(control, worker).await;
}

fn run_host(host: OnlineHost) -> (Arc<OnlineHost>, tokio::task::JoinHandle<()>) {
    let control = Arc::new(host);
    let worker = control.clone();
    (control, tokio::spawn(async move { worker.serve().await }))
}

async fn stop_host(control: Arc<OnlineHost>, worker: tokio::task::JoinHandle<()>) {
    timeout(WAIT, async {
        tokio::join!(control.shutdown(), worker).1.unwrap();
    })
    .await
    .unwrap();
}

async fn join(endpoint: &Endpoint, address: SocketAddr, name: &str) -> (Connection, u64) {
    let (connection, result) = admission(endpoint, address, name, ROOM).await;
    (connection, online::admission_stream(&result).unwrap())
}

async fn admission(
    endpoint: &Endpoint,
    address: SocketAddr,
    name: &str,
    password: &str,
) -> (Connection, Vec<u8>) {
    let connection = timeout(WAIT, endpoint.connect(address, "voice.test").unwrap())
        .await
        .unwrap()
        .unwrap();
    let (mut send, mut receive) = connection.open_bi().await.unwrap();
    send.write_all(format!("{name}\0{password}").as_bytes())
        .await
        .unwrap();
    send.finish().unwrap();
    let result = timeout(WAIT, receive.read_to_end(12))
        .await
        .unwrap()
        .unwrap();
    (connection, result)
}

async fn request(connection: &Connection, request: Request) -> Reply {
    timeout(WAIT, async {
        let (mut send, mut receive) = connection.open_bi().await.unwrap();
        send.write_all(&rooms::encode(&request).unwrap())
            .await
            .unwrap();
        send.finish().unwrap();
        rooms::decode(&receive.read_to_end(rooms::REPLY_LIMIT).await.unwrap()).unwrap()
    })
    .await
    .unwrap()
}

fn media(connection: &Connection, stream: u64) {
    let mut packet = [0; MAX_DATAGRAM];
    Header {
        stream,
        frame_ms: 20,
        sequence: 0,
        sent_us: 0,
    }
    .write(&mut packet);
    packet[HEADER] = 1;
    connection
        .send_datagram(packet[..HEADER + 1].to_vec().into())
        .unwrap();
}

async fn received_epoch(connection: &Connection) -> u64 {
    let packet = timeout(WAIT, connection.read_datagram())
        .await
        .unwrap()
        .unwrap();
    GroupRoute::parse(&packet).unwrap().0.epoch
}

#[tokio::test]
async fn server_voice_restrictions_control_media_and_are_audited() {
    let generated = rcgen::generate_simple_self_signed(vec!["voice.test".into()]).unwrap();
    let cert = generated.cert.der().to_vec();
    let directory = tempfile::tempdir().unwrap();
    let host = OnlineHost::bind_with_room_directory(
        "127.0.0.1:0".parse().unwrap(),
        cert.clone(),
        generated.signing_key.serialize_der(),
        ROOM.into(),
        Some(OWNER.into()),
        directory.path().to_owned(),
    )
    .unwrap();
    let address = host.address().unwrap();
    let (control, worker) = run_host(host);
    let endpoint = client_endpoint(cert);
    let (owner, owner_id) = join(&endpoint, address, "Owner").await;
    let (speaker, speaker_id) = join(&endpoint, address, "Speaker").await;
    let authenticate = Request::AuthenticateOwner {
        credential: OWNER.into(),
    };
    assert!(
        request(&owner, authenticate)
            .await
            .unwrap()
            .server_voice_supported
    );
    let restriction = |member, mic_muted, deafened| Request::SetServerVoice {
        member,
        mic_muted,
        deafened,
    };
    assert!(matches!(
        request(&speaker, restriction(owner_id, true, true)).await,
        Err(Error::PermissionDenied)
    ));
    assert!(matches!(
        request(&owner, restriction(owner_id, true, false)).await,
        Err(Error::PermissionDenied)
    ));

    media(&speaker, speaker_id);
    received_epoch(&owner).await;
    let snapshot = request(&owner, restriction(speaker_id, true, false))
        .await
        .unwrap();
    let mic_muted = VoicePresence {
        mic_muted: true,
        deafened: false,
    };
    assert_eq!(
        snapshot
            .rooms
            .iter()
            .flat_map(|room| &room.members)
            .find(|person| person.id == speaker_id)
            .unwrap()
            .server_voice,
        Some(mic_muted)
    );
    let local_open = VoicePresence {
        mic_muted: false,
        deafened: false,
    };
    let snapshot = request(
        &speaker,
        Request::SetVoicePresence {
            presence: local_open,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        snapshot
            .rooms
            .iter()
            .flat_map(|room| &room.members)
            .find(|person| person.id == speaker_id)
            .unwrap()
            .voice_presence,
        Some(mic_muted)
    );
    let no_voice = Duration::from_millis(200);
    media(&speaker, speaker_id);
    assert!(timeout(no_voice, owner.read_datagram()).await.is_err());
    media(&owner, owner_id);
    received_epoch(&speaker).await;

    assert!(
        request(&owner, restriction(speaker_id, false, true))
            .await
            .is_ok()
    );
    media(&owner, owner_id);
    assert!(timeout(no_voice, speaker.read_datagram()).await.is_err());
    media(&speaker, speaker_id);
    assert!(timeout(no_voice, owner.read_datagram()).await.is_err());

    assert!(
        request(&owner, restriction(speaker_id, false, false))
            .await
            .is_ok()
    );
    assert!(
        request(&owner, restriction(speaker_id, false, false))
            .await
            .is_ok()
    );
    media(&owner, owner_id);
    received_epoch(&speaker).await;
    media(&speaker, speaker_id);
    received_epoch(&owner).await;

    stop_host(control, worker).await;
    let log = std::fs::read_to_string(directory.path().join("moderation.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 3);
    assert!(
        log.lines()
            .all(|line| line.contains("\"action\":\"set_server_voice\""))
    );
}

async fn chat_message(connection: &Connection) -> Vec<u8> {
    loop {
        let mut stream = connection.accept_uni().await.unwrap();
        let message = stream.read_to_end(512).await.unwrap();
        if message != online::ROOMS_CHANGED {
            return message;
        }
    }
}

fn client_endpoint(cert: Vec<u8>) -> Endpoint {
    client_endpoint_on(cert, "127.0.0.1:0")
}

fn client_endpoint_on(cert: Vec<u8>, address: &str) -> Endpoint {
    let mut roots = quinn::rustls::RootCertStore::empty();
    roots.add(cert.into()).unwrap();
    let mut tls = quinn::rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).unwrap()));
    config.transport_config(online::transport());
    let mut endpoint = Endpoint::client(address.parse().unwrap()).unwrap();
    endpoint.set_default_client_config(config);
    endpoint
}

#[tokio::test]
async fn certificate_reload_rotates_both_listeners_and_keeps_active_voice() {
    let original = rcgen::generate_simple_self_signed(vec!["voice.test".into()]).unwrap();
    let renewed = rcgen::generate_simple_self_signed(vec!["voice.test".into()]).unwrap();
    let cert = |cert: &rcgen::CertifiedKey<rcgen::KeyPair>| cert.cert.der().to_vec();
    let directory = tempfile::tempdir().unwrap();
    let host = OnlineHost::bind_with_room_directory_on(
        "127.0.0.1:0".parse().unwrap(),
        Some("127.0.0.2:0".parse().unwrap()),
        cert(&original),
        original.signing_key.serialize_der(),
        ROOM.into(),
        None,
        directory.path().to_owned(),
    )
    .unwrap();
    let primary = host.address().unwrap();
    let secondary = host.secondary_address().unwrap().unwrap();
    let (control, worker) = run_host(host);
    let original_client = client_endpoint(cert(&original));
    let (first, first_id) = join(&original_client, primary, "Primary").await;
    let (second, second_id) = join(&original_client, secondary, "Secondary").await;
    media(&first, first_id);
    received_epoch(&second).await;

    control
        .reload_tls(cert(&renewed), renewed.signing_key.serialize_der())
        .unwrap();
    let fresh_old_client = client_endpoint(cert(&original));
    let renewed_client = client_endpoint(cert(&renewed));
    for (i, address) in [primary, secondary].into_iter().enumerate() {
        let error = timeout(
            WAIT,
            fresh_old_client.connect(address, "voice.test").unwrap(),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(matches!(error, quinn::ConnectionError::TransportError(_)));
        let (new, _) = join(&renewed_client, address, &format!("Renewed {i}")).await;
        assert!(request(&new, Request::List).await.is_ok());
    }

    assert!(
        control
            .reload_tls(cert(&renewed), original.signing_key.serialize_der())
            .is_err()
    );
    let (new, _) = join(&renewed_client, secondary, "After invalid reload").await;
    assert!(request(&new, Request::List).await.is_ok());
    media(&second, second_id);
    received_epoch(&first).await;
    media(&first, first_id);
    received_epoch(&second).await;
    stop_host(control, worker).await;
}

#[tokio::test]
async fn restricted_room_rosters_do_not_reveal_names_or_voice_state() {
    let generated = rcgen::generate_simple_self_signed(vec!["voice.test".into()]).unwrap();
    let cert = generated.cert.der().to_vec();
    let host = OnlineHost::bind_with_owner(
        "127.0.0.1:0".parse().unwrap(),
        cert.clone(),
        generated.signing_key.serialize_der(),
        ROOM.into(),
        Some(OWNER.into()),
    )
    .unwrap();
    let address = host.address().unwrap();
    let (control, worker) = run_host(host);
    let endpoint = client_endpoint(cert);
    let (owner, owner_id) = join(&endpoint, address, "Owner").await;
    let (guest, guest_id) = join(&endpoint, address, "Guest").await;
    let (listener, listener_id) = join(&endpoint, address, "Listener").await;
    assert!(
        request(
            &owner,
            Request::AuthenticateOwner {
                credential: OWNER.into()
            }
        )
        .await
        .is_ok()
    );
    let create = |name: &str, password: &str, manager_entry| Request::Create {
        name: name.into(),
        password: password.into(),
        parent: None,
        access: RoomAccess {
            manager_entry,
            manager_voice: false,
        },
    };
    let snapshot = request(&owner, create("Staff", "", true)).await.unwrap();
    let staff = snapshot
        .rooms
        .iter()
        .find(|room| room.name == "Staff")
        .unwrap()
        .id;
    let snapshot = request(&owner, create("Locked", LOCK, false))
        .await
        .unwrap();
    let locked = snapshot
        .rooms
        .iter()
        .find(|room| room.name == "Locked")
        .unwrap()
        .id;
    let enter = |room, password: &str| Request::Join {
        room,
        password: password.into(),
    };
    assert!(request(&owner, enter(staff, "")).await.is_ok());
    assert!(
        request(
            &owner,
            Request::SetVoicePresence {
                presence: VoicePresence {
                    mic_muted: true,
                    deafened: false
                }
            }
        )
        .await
        .is_ok()
    );
    assert!(request(&guest, enter(locked, LOCK)).await.is_ok());
    let snapshot = request(&listener, Request::List).await.unwrap();
    for id in [staff, locked] {
        assert!(
            snapshot
                .rooms
                .iter()
                .find(|room| room.id == id)
                .unwrap()
                .members
                .is_empty()
        );
    }

    let snapshot = request(&listener, enter(locked, LOCK)).await.unwrap();
    assert!(
        snapshot
            .rooms
            .iter()
            .find(|room| room.id == locked)
            .unwrap()
            .members
            .iter()
            .any(|person| person.id == guest_id)
    );
    let snapshot = request(&owner, Request::List).await.unwrap();
    assert!(
        snapshot
            .rooms
            .iter()
            .find(|room| room.id == locked)
            .unwrap()
            .members
            .iter()
            .any(|person| person.id == listener_id)
    );
    assert!(
        snapshot
            .rooms
            .iter()
            .find(|room| room.id == staff)
            .unwrap()
            .members
            .iter()
            .any(|person| person.id == owner_id && person.voice_presence.is_some())
    );

    assert!(request(&listener, enter(0, "")).await.is_ok());
    let snapshot = request(&listener, Request::List).await.unwrap();
    assert!(
        snapshot
            .rooms
            .iter()
            .find(|room| room.id == locked)
            .unwrap()
            .members
            .is_empty()
    );
    stop_host(control, worker).await;
}

#[tokio::test]
async fn address_bans_disconnect_sessions_survive_restart_and_can_be_removed() {
    let generated = rcgen::generate_simple_self_signed(vec!["voice.test".into()]).unwrap();
    let cert = generated.cert.der().to_vec();
    let directory = tempfile::tempdir().unwrap();
    let start = || {
        let host = OnlineHost::bind_with_room_directory(
            "127.0.0.1:0".parse().unwrap(),
            cert.clone(),
            generated.signing_key.serialize_der(),
            ROOM.into(),
            Some(OWNER.into()),
            directory.path().to_owned(),
        )
        .unwrap();
        let address = host.address().unwrap();
        let (control, worker) = run_host(host);
        (address, control, worker)
    };
    let staff_endpoint = client_endpoint(cert.clone());
    let guest_endpoint = client_endpoint_on(cert.clone(), "127.0.0.2:0");
    let (address, control, worker) = start();
    let (owner, owner_id) = join(&staff_endpoint, address, "Owner").await;
    let (guest, guest_id) = join(&guest_endpoint, address, "Guest").await;
    let (other, _) = join(&guest_endpoint, address, "Same address").await;
    let (_shared, shared_staff_ip) = join(&staff_endpoint, address, "Shares owner's IP").await;
    let auth = || Request::AuthenticateOwner {
        credential: OWNER.into(),
    };
    assert!(request(&owner, auth()).await.unwrap().server_bans_supported);
    let ban = |member| Request::Ban {
        member,
        duration_secs: Some(600),
        reason: "Test ban".into(),
    };
    let list = || Request::ListBans { after: None };
    assert!(matches!(
        request(&guest, ban(owner_id)).await,
        Err(Error::PermissionDenied)
    ));
    assert!(matches!(
        request(&guest, list()).await,
        Err(Error::PermissionDenied)
    ));
    assert!(matches!(
        request(&owner, ban(shared_staff_ip)).await,
        Err(Error::SharedStaffAddress)
    ));
    assert!(request(&owner, ban(guest_id)).await.is_ok());
    timeout(WAIT, guest.closed()).await.unwrap();
    timeout(WAIT, other.closed()).await.unwrap();
    let (_, reply) = admission(&guest_endpoint, address, "New name", ROOM).await;
    assert_eq!(reply, b"BANNED");
    let page = request(&owner, list()).await.unwrap().bans.unwrap();
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.entries[0].reason, "Test ban");
    assert!(page.entries[0].expires_at_unix_secs.is_some());
    let ban_id = page.entries[0].id;
    let ordinary = request(&owner, Request::List).await.unwrap();
    assert!(ordinary.bans.is_none());
    stop_host(control, worker).await;

    let (address, control, worker) = start();
    let (_, reply) = admission(&guest_endpoint, address, "New name after restart", ROOM).await;
    assert_eq!(reply, b"BANNED");
    let (owner, _) = join(&staff_endpoint, address, "Owner").await;
    assert!(request(&owner, auth()).await.is_ok());
    assert!(
        request(&owner, Request::Unban { ban: ban_id })
            .await
            .is_ok()
    );
    assert!(
        request(&owner, list())
            .await
            .unwrap()
            .bans
            .unwrap()
            .entries
            .is_empty()
    );
    let (guest, guest_id) = join(&guest_endpoint, address, "Back").await;
    assert!(request(&guest, Request::List).await.is_ok());
    assert!(
        request(
            &owner,
            Request::Ban {
                member: guest_id,
                duration_secs: None,
                reason: "Permanent test".into()
            }
        )
        .await
        .is_ok()
    );
    let page = request(&owner, list()).await.unwrap().bans.unwrap();
    assert!(page.entries[0].expires_at_unix_secs.is_none());
    assert!(page.entries[0].id > ban_id);
    stop_host(control, worker).await;
    let audit = std::fs::read_to_string(directory.path().join("moderation.jsonl")).unwrap();
    assert_eq!(audit.matches("\"action\":\"ban\"").count(), 2);
    assert_eq!(audit.matches("\"action\":\"unban\"").count(), 1);
    assert!(!audit.contains("127.0.0.2"));
}

#[tokio::test]
async fn open_admission_keeps_temporary_room_passwords_and_does_not_persist_them() {
    let cert = rcgen::generate_simple_self_signed(vec!["voice.test".into()]).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let endpoint = client_endpoint(cert.cert.der().to_vec());
    let host = OnlineHost::bind_with_room_directory(
        "127.0.0.1:0".parse().unwrap(),
        cert.cert.der().to_vec(),
        cert.signing_key.serialize_der(),
        String::new(),
        None,
        directory.path().to_owned(),
    )
    .unwrap()
    .with_temporary_rooms();
    let address = host.address().unwrap();
    let (host_control, host) = run_host(host);
    let (first, accepted) = admission(&endpoint, address, "Machine 1", "").await;
    let first_id = online::admission_stream(&accepted).unwrap();
    let (second, accepted) = admission(&endpoint, address, "Machine 2", "").await;
    assert!(online::admission_stream(&accepted).is_some());
    let Ok(snapshot) = request(
        &first,
        Request::CreateTemporary {
            name: "Scrim".into(),
            password: LOCK.into(),
        },
    )
    .await
    else {
        panic!("ordinary member could not create a temporary room");
    };
    assert!(snapshot.temporary_rooms_enabled);
    let room = snapshot.current_room;
    assert!(
        snapshot
            .rooms
            .iter()
            .any(|item| item.id == room && item.temporary && item.locked)
    );
    assert!(matches!(
        request(
            &second,
            Request::Join {
                room,
                password: String::new()
            }
        )
        .await,
        Err(Error::WrongPassword)
    ));
    assert!(matches!(
        request(&second, Request::Join { room, password: LOCK.into() }).await,
        Ok(snapshot) if snapshot.current_room == room
    ));
    media(&first, first_id);
    received_epoch(&second).await;
    assert!(
        std::fs::read_dir(directory.path())
            .unwrap()
            .all(|entry| entry.unwrap().file_name() == "server.lock")
    );
    stop_host(host_control, host).await;
}

#[tokio::test]
async fn five_clients_share_one_room_across_two_listeners() {
    let generated = rcgen::generate_simple_self_signed(vec!["voice.test".into()]).unwrap();
    let cert = generated.cert.der().to_vec();
    let directory = tempfile::tempdir().unwrap();
    let host = OnlineHost::bind_with_room_directory_on(
        "127.0.0.1:0".parse().unwrap(),
        Some("127.0.0.2:0".parse().unwrap()),
        cert.clone(),
        generated.signing_key.serialize_der(),
        ROOM.into(),
        Some(OWNER.into()),
        directory.path().to_owned(),
    )
    .unwrap();
    let local = host.address().unwrap();
    let remote = host.secondary_address().unwrap().unwrap();
    let (host_control, host) = run_host(host);
    let endpoint = client_endpoint(cert);
    let mut players = Vec::new();
    for (i, address) in [local, local, remote, remote, remote]
        .into_iter()
        .enumerate()
    {
        players.push(join(&endpoint, address, &format!("Player {i}")).await);
    }
    assert!(matches!(
        request(&players[4].0, Request::List).await,
        Ok(snapshot) if snapshot.rooms.iter().any(|room| room.id == 0 && room.members.len() == 5)
    ));
    let (first, first_stream) = &players[0];
    let (_, second_stream) = &players[1];
    let update = Request::SetVoicePresence {
        presence: VoicePresence {
            mic_muted: false,
            deafened: true,
        },
    };
    assert!(request(first, update).await.is_ok());
    let snapshot = request(&players[1].0, Request::List).await.unwrap();
    assert!(snapshot.voice_presence_supported);
    let members = &snapshot
        .rooms
        .iter()
        .find(|room| room.id == 0)
        .unwrap()
        .members;
    assert_eq!(
        members
            .iter()
            .find(|member| member.id == *first_stream)
            .unwrap()
            .voice_presence,
        Some(VoicePresence {
            mic_muted: true,
            deafened: true
        })
    );
    assert!(
        members
            .iter()
            .find(|member| member.id == *second_stream)
            .unwrap()
            .voice_presence
            .is_none()
    );
    for (speaker, speaker_id) in &players {
        media(speaker, *speaker_id);
        for (listener, listener_id) in &players {
            if listener_id == speaker_id {
                continue;
            }
            let packet = timeout(WAIT, listener.read_datagram())
                .await
                .unwrap()
                .unwrap();
            let (_, header, _) = GroupRoute::parse(&packet).unwrap();
            assert_eq!(header.stream, *speaker_id);
        }
    }
    let (speaker, _) = &players[0];
    online::send_chat(speaker, b"One room").await.unwrap();
    assert_eq!(
        timeout(WAIT, chat_message(&players[4].0)).await.unwrap(),
        b"Player 0\0One room"
    );
    stop_host(host_control, host).await;
}

#[tokio::test]
async fn online_rooms_check_roles_passwords_isolation_and_restart() {
    let generated = rcgen::generate_simple_self_signed(vec!["voice.test".into()]).unwrap();
    let cert = generated.cert.der().to_vec();
    let directory = tempfile::tempdir().unwrap();
    let key = generated.signing_key.serialize_der();
    let host = OnlineHost::bind_with_room_directory(
        "127.0.0.1:0".parse().unwrap(),
        cert.clone(),
        key.clone(),
        ROOM.into(),
        Some(OWNER.into()),
        directory.path().to_owned(),
    )
    .unwrap();
    let address = host.address().unwrap();
    let (host_control, host) = run_host(host);

    let endpoint = client_endpoint(cert.clone());
    let (alice, alice_id) = join(&endpoint, address, "Alice").await;
    let (boris, boris_id) = join(&endpoint, address, "Boris").await;
    assert!(
        request(
            &boris,
            Request::Identify {
                credential: BORIS_IDENTITY.into()
            }
        )
        .await
        .is_ok()
    );
    assert!(matches!(
        request(
            &alice,
            Request::Identify {
                credential: BORIS_IDENTITY.into()
            }
        )
        .await,
        Err(Error::IdentityInUse)
    ));

    assert!(matches!(
        request(
            &boris,
            Request::Create {
                name: "Private".into(),
                password: LOCK.into(),
                parent: None,
                access: RoomAccess::default(),
            }
        )
        .await,
        Err(Error::PermissionDenied)
    ));
    assert!(matches!(
        request(
            &boris,
            Request::AuthenticateOwner {
                credential: ROOM.into()
            }
        )
        .await,
        Err(Error::PermissionDenied)
    ));
    assert!(
        matches!(request(&alice, Request::AuthenticateOwner { credential: OWNER.into() }).await, Ok(snapshot) if snapshot.role == Role::Owner)
    );
    assert!(
        request(
            &alice,
            Request::Grant {
                member: boris_id,
                privilege: Privilege::ManageRooms,
                enabled: true
            }
        )
        .await
        .is_ok()
    );
    let Ok(snapshot) = request(
        &boris,
        Request::Create {
            name: "Private".into(),
            password: LOCK.into(),
            parent: None,
            access: RoomAccess::default(),
        },
    )
    .await
    else {
        panic!("manager could not create a private room");
    };
    let private = snapshot
        .rooms
        .iter()
        .find(|room| room.name == "Private" && room.locked)
        .unwrap()
        .id;
    assert!(
        !String::from_utf8(rooms::encode(&snapshot).unwrap())
            .unwrap()
            .contains(LOCK)
    );

    media(&alice, alice_id);
    let lobby_epoch = received_epoch(&boris).await;
    assert!(matches!(
        request(
            &boris,
            Request::Join {
                room: private,
                password: ROOM.into()
            }
        )
        .await,
        Err(Error::WrongPassword)
    ));
    assert!(
        matches!(request(&boris, Request::Join { room: private, password: LOCK.into() }).await, Ok(snapshot) if snapshot.current_room == private)
    );
    media(&alice, alice_id);
    online::send_chat(&alice, b"Lobby only").await.unwrap();
    assert!(
        timeout(Duration::from_millis(180), boris.read_datagram())
            .await
            .is_err()
    );
    assert!(
        timeout(Duration::from_millis(180), chat_message(&boris))
            .await
            .is_err()
    );

    assert!(
        request(
            &alice,
            Request::Join {
                room: private,
                password: LOCK.into()
            }
        )
        .await
        .is_ok()
    );
    media(&alice, alice_id);
    assert!(received_epoch(&boris).await > lobby_epoch);
    online::send_chat(&alice, b"Same room").await.unwrap();
    assert_eq!(
        timeout(WAIT, chat_message(&boris)).await.unwrap(),
        b"Alice\0Same room"
    );
    assert!(
        request(
            &alice,
            Request::Grant {
                member: boris_id,
                privilege: Privilege::ManageRooms,
                enabled: false
            }
        )
        .await
        .is_ok()
    );
    assert!(matches!(
        request(
            &boris,
            Request::Create {
                name: "Another".into(),
                password: String::new(),
                parent: None,
                access: RoomAccess::default(),
            }
        )
        .await,
        Err(Error::PermissionDenied)
    ));
    assert!(
        request(
            &alice,
            Request::Grant {
                member: boris_id,
                privilege: Privilege::ManageRooms,
                enabled: true
            }
        )
        .await
        .is_ok()
    );
    stop_host(host_control, host).await;
    let disk =
        std::fs::read_to_string(directory.path().join(format!("room-{private}.json"))).unwrap();
    assert!(!disk.contains(LOCK));
    assert!(!disk.contains(OWNER));
    assert!(!disk.contains(ROOM));
    assert!(!disk.contains("\"parent\""));
    assert!(!disk.contains("\"access\""));

    let restored = tempfile::tempdir().unwrap();
    for entry in std::fs::read_dir(directory.path()).unwrap() {
        let entry = entry.unwrap();
        let destination = restored.path().join(entry.file_name());
        if entry.file_name() == "chat" {
            std::fs::create_dir(&destination).unwrap();
            for message_file in std::fs::read_dir(entry.path()).unwrap() {
                let message_file = message_file.unwrap();
                std::fs::copy(
                    message_file.path(),
                    destination.join(message_file.file_name()),
                )
                .unwrap();
            }
        } else if entry.file_name() != "server.lock" {
            std::fs::copy(entry.path(), destination).unwrap();
        }
    }

    let restarted = OnlineHost::bind_with_room_directory(
        "127.0.0.1:0".parse().unwrap(),
        cert.clone(),
        key.clone(),
        ROOM.into(),
        Some(OWNER.into()),
        restored.path().to_owned(),
    )
    .unwrap();
    let address = restarted.address().unwrap();
    let (restarted_control, restarted) = run_host(restarted);
    let (rejoined, rejoin_id) = join(&endpoint, address, "Changed display name").await;
    assert!(matches!(request(&rejoined, Request::List).await,
        Ok(snapshot) if snapshot.role == Role::Member && snapshot.rooms.iter().any(|room| room.id == private && room.locked && room.name == "Private")));
    assert!(
        matches!(request(&rejoined, Request::Identify { credential: BORIS_IDENTITY.into() }).await, Ok(snapshot) if snapshot.role == Role::RoomManager)
    );
    let (owner, _) = join(&endpoint, address, "Owner").await;
    assert!(
        request(
            &owner,
            Request::AuthenticateOwner {
                credential: OWNER.into()
            }
        )
        .await
        .is_ok()
    );
    assert!(matches!(
        request(
            &rejoined,
            Request::Edit {
                room: private,
                name: "Forbidden".into(),
                password: None,
                parent: None,
                access: RoomAccess::default(),
            }
        )
        .await,
        Err(Error::PermissionDenied)
    ));
    assert!(
        request(
            &owner,
            Request::Edit {
                room: private,
                name: "Renamed".into(),
                password: Some(UPDATED_LOCK.into()),
                parent: None,
                access: RoomAccess::default(),
            }
        )
        .await
        .is_ok()
    );
    assert!(matches!(
        request(
            &rejoined,
            Request::Join {
                room: private,
                password: LOCK.into()
            }
        )
        .await,
        Err(Error::WrongPassword)
    ));
    assert!(
        matches!(request(&rejoined, Request::Join { room: private, password: UPDATED_LOCK.into() }).await,
        Ok(snapshot) if snapshot.current_room == private)
    );
    assert!(matches!(
        request(&owner, Request::Delete { room: private }).await,
        Err(Error::RoomOccupied)
    ));
    assert!(
        request(
            &rejoined,
            Request::Join {
                room: 0,
                password: String::new()
            }
        )
        .await
        .is_ok()
    );
    assert!(
        request(&owner, Request::Delete { room: private })
            .await
            .is_ok()
    );
    assert!(
        request(
            &owner,
            Request::Grant {
                member: rejoin_id,
                privilege: Privilege::ManageRooms,
                enabled: false
            }
        )
        .await
        .is_ok()
    );
    stop_host(restarted_control, restarted).await;

    let final_host = OnlineHost::bind_with_room_directory(
        "127.0.0.1:0".parse().unwrap(),
        cert,
        key,
        ROOM.into(),
        Some(OWNER.into()),
        restored.path().to_owned(),
    )
    .unwrap();
    let address = final_host.address().unwrap();
    let (final_host_control, final_host) = run_host(final_host);
    let (latest, _) = join(&endpoint, address, "Boris").await;
    assert!(
        matches!(request(&latest, Request::Identify { credential: BORIS_IDENTITY.into() }).await,
        Ok(snapshot) if snapshot.role == Role::Member && snapshot.rooms.iter().all(|room| room.id != private))
    );
    stop_host(final_host_control, final_host).await;
}

async fn history(connection: &Connection, room: u32) -> online::HistoryReply {
    timeout(WAIT, async {
        let (mut send, mut receive) = connection.open_bi().await.unwrap();
        send.write_all(&online::history_request(room))
            .await
            .unwrap();
        send.finish().unwrap();
        rooms::decode(
            &receive
                .read_to_end(online::CHAT_HISTORY_BYTES)
                .await
                .unwrap(),
        )
        .unwrap()
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn history_is_room_scoped_and_survives_server_restart() {
    let generated = rcgen::generate_simple_self_signed(vec!["voice.test".into()]).unwrap();
    let cert = generated.cert.der().to_vec();
    let key = generated.signing_key.serialize_der();
    let directory = tempfile::tempdir().unwrap();
    let bind = || {
        OnlineHost::bind_with_room_directory(
            "127.0.0.1:0".parse().unwrap(),
            cert.clone(),
            key.clone(),
            ROOM.into(),
            Some(OWNER.into()),
            directory.path().to_path_buf(),
        )
        .unwrap()
        .restrict_chat_history(std::collections::BTreeSet::from([3]))
    };
    let host = bind();
    let address = host.address().unwrap();
    let (control, worker) = run_host(host);
    let endpoint = client_endpoint(cert.clone());
    let (owner, _) = join(&endpoint, address, "Owner").await;
    let (guest, _) = join(&endpoint, address, "Guest").await;
    request(
        &owner,
        Request::AuthenticateOwner {
            credential: OWNER.into(),
        },
    )
    .await
    .unwrap();
    let created = request(
        &owner,
        Request::Create {
            name: "History private".into(),
            password: LOCK.into(),
            parent: None,
            access: RoomAccess::default(),
        },
    )
    .await
    .unwrap();
    let room = created
        .rooms
        .iter()
        .find(|room| room.name == "History private")
        .unwrap()
        .id;
    assert_eq!(room, 3);
    assert!(created.room_chat_submission);
    assert!(matches!(
        history(&guest, room).await,
        Err(online::HistoryError::NotInRoom)
    ));
    assert!(matches!(
        history(&guest, 0).await,
        Err(online::HistoryError::Unavailable)
    ));
    request(
        &owner,
        Request::Join {
            room,
            password: LOCK.into(),
        },
    )
    .await
    .unwrap();
    let (peer, _) = join(&endpoint, address, "Room peer").await;
    request(
        &peer,
        Request::Join {
            room,
            password: LOCK.into(),
        },
    )
    .await
    .unwrap();
    let sent = timeout(WAIT, async {
        let (mut send, mut receive) = owner.open_bi().await.unwrap();
        send.write_all(&online::chat_submission(
            room,
            "Сохраняем только в своей комнате",
        ))
        .await
        .unwrap();
        send.finish().unwrap();
        let payload = receive.read_to_end(128).await.unwrap();
        rooms::decode::<online::ChatSubmitReply>(&payload).unwrap()
    })
    .await
    .unwrap();
    assert_eq!(sent, online::ChatSubmitReply::Accepted);
    let delivered = timeout(WAIT, chat_message(&peer)).await.unwrap();
    assert_eq!(
        delivered,
        "Owner\0Сохраняем только в своей комнате".as_bytes()
    );
    let lines = history(&peer, room).await.unwrap();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].sender, "Owner");
    assert_eq!(lines[0].text, "Сохраняем только в своей комнате");
    assert!(lines[0].unix_ms > 0);
    assert!(matches!(
        history(&guest, room).await,
        Err(online::HistoryError::NotInRoom)
    ));
    assert!(!directory.path().join("moderation.jsonl").exists());
    assert!(directory.path().join("chat/room-3.jsonl").is_file());
    stop_host(control, worker).await;

    let host = bind();
    let address = host.address().unwrap();
    let (control, worker) = run_host(host);
    let (reader, _) = join(&endpoint, address, "Reader").await;
    assert!(matches!(
        history(&reader, room).await,
        Err(online::HistoryError::NotInRoom)
    ));
    request(
        &reader,
        Request::Join {
            room,
            password: LOCK.into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(history(&reader, room).await.unwrap()[0].text, lines[0].text);
    request(
        &reader,
        Request::Join {
            room: 0,
            password: String::new(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        history(&reader, room).await,
        Err(online::HistoryError::NotInRoom)
    ));
    request(
        &reader,
        Request::AuthenticateOwner {
            credential: OWNER.into(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        history(&reader, room).await,
        Err(online::HistoryError::NotInRoom)
    ));
    request(&reader, Request::Delete { room }).await.unwrap();
    assert!(!directory.path().join("chat/room-3.jsonl").exists());
    stop_host(control, worker).await;
}

#[tokio::test]
async fn preflight_reads_live_storage_and_refuses_invalid_configuration() {
    let generated = rcgen::generate_simple_self_signed(vec!["voice.test".into()]).unwrap();
    let other = rcgen::generate_simple_self_signed(vec!["other.test".into()]).unwrap();
    let cert = generated.cert.der().to_vec();
    let key = generated.signing_key.serialize_der();
    let directory = tempfile::tempdir().unwrap();
    let bind = || {
        OnlineHost::bind_with_room_directory(
            "127.0.0.1:0".parse().unwrap(),
            cert.clone(),
            key.clone(),
            ROOM.into(),
            Some(OWNER.into()),
            directory.path().to_path_buf(),
        )
    };
    let check = |key: Vec<u8>, owner: &str| {
        OnlineHost::check_configuration(
            cert.clone(),
            key,
            ROOM.into(),
            Some(owner.into()),
            directory.path().to_path_buf(),
        )
    };
    let first = bind().unwrap();
    assert!(check(key.clone(), OWNER).is_ok());
    assert!(check(other.signing_key.serialize_der(), OWNER).is_err());
    assert!(check(key.clone(), ROOM).is_err());
    let second = bind()
        .err()
        .expect("second server must not share the storage");
    assert_eq!(
        second.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    first.shutdown().await;
    drop(first);
    assert!(bind().is_ok());
    std::fs::write(directory.path().join("room-3.json"), b"invalid").unwrap();
    assert!(check(key, OWNER).is_err());
}

#[tokio::test]
async fn online_room_tree_access_and_moderation() {
    let generated = rcgen::generate_simple_self_signed(vec!["voice.test".into()]).unwrap();
    let cert = generated.cert.der().to_vec();
    let key = generated.signing_key.serialize_der();
    let directory = tempfile::tempdir().unwrap();
    let bind = || {
        OnlineHost::bind_with_room_directory(
            "127.0.0.1:0".parse().unwrap(),
            cert.clone(),
            key.clone(),
            ROOM.into(),
            Some(OWNER.into()),
            directory.path().to_owned(),
        )
        .unwrap()
    };
    let host = bind();
    let address = host.address().unwrap();
    let (host_control, host) = run_host(host);
    let endpoint = client_endpoint(cert.clone());
    let (owner, _) = join(&endpoint, address, "Owner").await;
    let authenticate = || Request::AuthenticateOwner {
        credential: OWNER.into(),
    };
    assert!(request(&owner, authenticate()).await.is_ok());

    let parent_access = RoomAccess {
        manager_entry: true,
        manager_voice: false,
    };
    let child_access = RoomAccess {
        manager_entry: false,
        manager_voice: true,
    };
    let create = |name: &str, parent, access| Request::Create {
        name: name.into(),
        password: String::new(),
        parent,
        access,
    };
    let Ok(snapshot) = request(&owner, create("Staff", None, parent_access)).await else {
        panic!("parent room was not created");
    };
    let parent = snapshot
        .rooms
        .iter()
        .find(|room| room.name == "Staff")
        .unwrap()
        .id;
    assert!(matches!(
        request(&owner, create("Orphan", Some(u32::MAX), child_access)).await,
        Err(Error::InvalidParent)
    ));
    let Ok(snapshot) = request(&owner, create("Briefing", Some(parent), child_access)).await else {
        panic!("child room was not created");
    };
    let child = snapshot
        .rooms
        .iter()
        .find(|room| room.name == "Briefing")
        .unwrap();
    assert_eq!(child.parent, Some(parent));
    let child = child.id;
    assert!(matches!(
        request(
            &owner,
            Request::Edit {
                room: parent,
                name: "Staff".into(),
                password: None,
                parent: Some(child),
                access: parent_access,
            }
        )
        .await,
        Err(Error::InvalidParent)
    ));
    assert!(matches!(
        request(&owner, Request::Delete { room: parent }).await,
        Err(Error::RoomHasChildren)
    ));
    let identify = || Request::Identify {
        credential: BORIS_IDENTITY.into(),
    };
    let moderator_grant = |member, enabled| Request::Grant {
        member,
        privilege: Privilege::Moderate,
        enabled,
    };
    let (moderator, moderator_id) = join(&endpoint, address, "Moderator").await;
    assert!(request(&moderator, identify()).await.is_ok());
    assert!(
        request(&owner, moderator_grant(moderator_id, true))
            .await
            .is_ok()
    );
    stop_host(host_control, host).await;

    let host = bind();
    let address = host.address().unwrap();
    let (host_control, host) = run_host(host);
    let (owner, owner_id) = join(&endpoint, address, "Owner").await;
    let (listener, listener_id) = join(&endpoint, address, "Listener").await;
    let (moderator, moderator_id) = join(&endpoint, address, "Different name").await;
    assert!(request(&owner, authenticate()).await.is_ok());
    assert!(matches!(
        request(&moderator, identify()).await,
        Ok(snapshot) if snapshot.role == Role::Moderator
    ));
    assert!(matches!(
        request(&moderator, create("Forbidden", None, child_access)).await,
        Err(Error::PermissionDenied)
    ));
    let enter = |room| Request::Join {
        room,
        password: String::new(),
    };
    assert!(matches!(
        request(&listener, enter(parent)).await,
        Err(Error::EntryRestricted)
    ));
    assert!(matches!(
        request(&listener, enter(child)).await,
        Ok(snapshot) if snapshot.current_room == child && snapshot.rooms.iter()
            .any(|room| room.id == child && room.parent == Some(parent) && room.access.manager_voice)
    ));
    assert!(request(&owner, enter(child)).await.is_ok());
    media(&owner, owner_id);
    received_epoch(&listener).await;
    media(&listener, listener_id);
    online::send_chat(&listener, b"Text still works")
        .await
        .unwrap();
    assert!(
        timeout(Duration::from_millis(180), owner.read_datagram())
            .await
            .is_err()
    );
    assert_eq!(
        timeout(WAIT, chat_message(&owner)).await.unwrap(),
        b"Listener\0Text still works"
    );

    let kick = |member| Request::Kick { member };
    let move_to = |member, room| Request::Move { member, room };
    assert!(matches!(
        request(&moderator, moderator_grant(listener_id, true)).await,
        Err(Error::PermissionDenied)
    ));
    assert!(matches!(
        request(&moderator, kick(owner_id)).await,
        Err(Error::PermissionDenied)
    ));
    assert!(matches!(
        request(&listener, kick(owner_id)).await,
        Err(Error::PermissionDenied)
    ));
    assert!(matches!(
        request(&listener, move_to(owner_id, 0)).await,
        Err(Error::PermissionDenied)
    ));
    assert!(matches!(
        request(&owner, move_to(listener_id, parent)).await,
        Err(Error::EntryRestricted)
    ));
    assert!(request(&moderator, move_to(listener_id, 0)).await.is_ok());
    assert!(request(&moderator, move_to(listener_id, 0)).await.is_ok());
    assert!(
        matches!(request(&listener, Request::List).await, Ok(snapshot) if snapshot.current_room == 0)
    );
    assert!(matches!(
        request(&moderator, kick(listener_id)).await,
        Ok(snapshot) if snapshot.rooms.iter().flat_map(|room| &room.members).all(|member| member.id != listener_id)
    ));
    assert!(matches!(
        timeout(WAIT, listener.closed()).await.unwrap(),
        quinn::ConnectionError::ApplicationClosed(reason)
            if reason.reason.as_ref() == b"Removed by server staff"
    ));
    let (_new_listener, new_listener_id) = join(&endpoint, address, "Listener").await;
    assert!(
        request(&owner, moderator_grant(moderator_id, false))
            .await
            .is_ok()
    );
    assert!(matches!(
        request(&moderator, kick(new_listener_id)).await,
        Err(Error::PermissionDenied)
    ));
    let log = std::fs::read_to_string(directory.path().join("moderation.jsonl")).unwrap();
    let entries: Vec<_> = log.lines().collect();
    assert_eq!(entries.len(), 4);
    assert!(entries[0].contains("\"action\":\"grant\"") && entries[0].contains("\"enabled\":true"));
    assert!(entries[1].contains("\"action\":\"move\"") && entries[1].contains("\"destination\":0"));
    assert!(entries[1].contains("\"name\":\"Different name\""));
    assert!(
        entries[2].contains("\"action\":\"kick\"") && entries[2].contains("\"name\":\"Listener\"")
    );
    assert!(
        entries[3].contains("\"action\":\"grant\"") && entries[3].contains("\"enabled\":false")
    );
    for secret in [ROOM, OWNER, BORIS_IDENTITY, "Text still works"] {
        assert!(!log.contains(secret));
    }
    stop_host(host_control, host).await;
}

async fn submit(connection: &Connection, room: u32, text: &str) {
    let reply = timeout(WAIT, async {
        let (mut send, mut receive) = connection.open_bi().await.unwrap();
        send.write_all(&online::chat_submission(room, text))
            .await
            .unwrap();
        send.finish().unwrap();
        rooms::decode::<online::ChatSubmitReply>(&receive.read_to_end(128).await.unwrap()).unwrap()
    })
    .await
    .unwrap();
    assert_eq!(reply, online::ChatSubmitReply::Accepted);
}

/// Reads every notification like a real client and reports chat changes.
fn watch_chat(connection: &Connection) -> tokio::sync::mpsc::UnboundedReceiver<()> {
    let (changed, receiver) = tokio::sync::mpsc::unbounded_channel();
    let connection = connection.clone();
    tokio::spawn(async move {
        while let Ok(mut stream) = connection.accept_uni().await {
            if stream.read_to_end(1024).await.ok().as_deref() == Some(online::CHAT_CHANGED)
                && changed.send(()).is_err()
            {
                break;
            }
        }
    });
    receiver
}

async fn chat_changed(changes: &mut tokio::sync::mpsc::UnboundedReceiver<()>) {
    timeout(WAIT, changes.recv()).await.unwrap().unwrap();
}

#[tokio::test]
async fn authors_and_moderators_delete_messages_and_admins_assign_lower_roles() {
    use rooms::AssignableRole;
    let generated = rcgen::generate_simple_self_signed(vec!["voice.test".into()]).unwrap();
    let cert = generated.cert.der().to_vec();
    let key = generated.signing_key.serialize_der();
    let directory = tempfile::tempdir().unwrap();
    let host = OnlineHost::bind_with_room_directory(
        "127.0.0.1:0".parse().unwrap(),
        cert.clone(),
        key,
        ROOM.into(),
        Some(OWNER.into()),
        directory.path().to_path_buf(),
    )
    .unwrap();
    let address = host.address().unwrap();
    let (control, worker) = run_host(host);
    let endpoint = client_endpoint(cert);
    let mut people = Vec::new();
    for (name, key) in [("Owner", "10"), ("Alice", "11"), ("Bob", "12"), ("Carol", "13"), ("Dave", "14")] {
        let (connection, id) = join(&endpoint, address, name).await;
        request(&connection, Request::Identify { credential: key.repeat(32) })
            .await
            .unwrap();
        people.push((connection, id));
    }
    let mut changes: Vec<_> = people.iter().map(|(c, _)| watch_chat(c)).collect();
    let [(owner, _), (alice, _), (bob, bob_id), (carol, carol_id), (dave, dave_id)] =
        people.try_into().ok().unwrap();
    let snapshot = request(&owner, Request::AuthenticateOwner { credential: OWNER.into() })
        .await
        .unwrap();
    assert!(snapshot.chat_deletion_supported);
    assert_eq!(snapshot.current_room, 0);

    // Roles: the owner makes Dave an admin; Dave manages the roles below his.
    let set = |member, role| Request::SetRole { member, role };
    request(&owner, set(dave_id, AssignableRole::Admin)).await.unwrap();
    let carol_mod = request(&dave, set(carol_id, AssignableRole::Moderator)).await.unwrap();
    let role_of = |snapshot: &rooms::Snapshot, id| {
        snapshot.rooms.iter().flat_map(|r| &r.members).find(|m| m.id == id).unwrap().role
    };
    assert!(role_of(&carol_mod, carol_id) == Role::Moderator);
    assert!(matches!(
        request(&dave, set(bob_id, AssignableRole::Admin)).await,
        Err(Error::PermissionDenied)
    ));
    assert!(matches!(
        request(&dave, set(dave_id, AssignableRole::User)).await,
        Err(Error::PermissionDenied)
    ));
    assert!(matches!(
        request(&carol, set(bob_id, AssignableRole::Moderator)).await,
        Err(Error::PermissionDenied)
    ));
    request(&owner, set(dave_id, AssignableRole::User)).await.unwrap();
    assert!(matches!(
        request(&dave, set(bob_id, AssignableRole::User)).await,
        Err(Error::PermissionDenied)
    ));

    submit(&alice, 0, "from Alice").await;
    submit(&bob, 0, "from Bob").await;
    let lines = history(&alice, 0).await.unwrap();
    assert_eq!(
        lines.iter().map(|l| (l.text.as_str(), l.own)).collect::<Vec<_>>(),
        [("from Alice", true), ("from Bob", false)]
    );
    let (alice_line, bob_line) = (lines[0].id.unwrap(), lines[1].id.unwrap());
    let delete = |message| Request::DeleteMessage { room: 0, message };

    // Members delete only their own messages; nobody outside the room can.
    assert!(matches!(request(&alice, delete(bob_line)).await, Err(Error::PermissionDenied)));
    request(&dave, Request::Join { room: 1, password: String::new() }).await.unwrap();
    assert!(matches!(request(&dave, delete(alice_line)).await, Err(Error::PermissionDenied)));
    request(&alice, delete(alice_line)).await.unwrap();
    chat_changed(&mut changes[2]).await;
    assert_eq!(
        history(&bob, 0).await.unwrap().iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
        ["from Bob"]
    );
    assert!(matches!(request(&alice, delete(alice_line)).await, Err(Error::UnknownMessage)));
    // A moderator deletes anyone's message, and it is written to the audit log.
    request(&carol, delete(bob_line)).await.unwrap();
    chat_changed(&mut changes[1]).await;
    // Dave left the room, so he is not told about it.
    assert!(changes[4].try_recv().is_err());
    assert!(history(&owner, 0).await.unwrap().is_empty());
    let audit = std::fs::read_to_string(directory.path().join("moderation.jsonl")).unwrap_or_default();
    let audit = if audit.is_empty() {
        std::fs::read_dir(directory.path())
            .unwrap()
            .filter_map(|e| std::fs::read_to_string(e.unwrap().path()).ok())
            .find(|text| text.contains("delete_message"))
            .unwrap_or_default()
    } else {
        audit
    };
    assert!(audit.contains("\"action\":\"delete_message\""), "{audit}");
    let journal = std::fs::read_dir(directory.path().join("chat"))
        .unwrap()
        .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap_or_default())
        .collect::<String>();
    assert!(!journal.contains("from Alice") && !journal.contains("from Bob"));
    // Granting chat cleanup alone must never permit a kick, server mute or ban.
    use rooms::{GroupCommand as G, GroupRights as Rights};
    let op = |command| Request::Groups { command };
    let save = |id, delete_messages| {
        op(G::Save {
            id,
            name: "Chat helpers".into(),
            rights: Rights::Custom {
                create: false,
                delete_messages,
                move_members: false,
                kick: false,
                mute: false,
            },
        })
    };
    let group = request(&owner, save(None, true))
        .await
        .unwrap()
        .groups
        .unwrap()
        .groups[0]
        .id;
    request(
        &owner,
        op(G::Assign {
            group,
            member: bob_id,
            enabled: true,
        }),
    )
    .await
    .unwrap();
    let snap = request(&bob, Request::List).await.unwrap();
    assert!(snap.role == Role::Member);
    assert_eq!(snap.extra_rights.unwrap(), ["delete_messages"]);
    let target = request(&alice, Request::List).await.unwrap().member_id;
    for denied in [
        Request::Kick { member: target },
        Request::Move {
            member: target,
            room: 1,
        },
        Request::SetServerVoice {
            member: target,
            mic_muted: true,
            deafened: false,
        },
        Request::Ban {
            member: target,
            duration_secs: None,
            reason: String::new(),
        },
    ] {
        assert!(matches!(
            request(&bob, denied).await,
            Err(Error::PermissionDenied)
        ));
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    submit(&alice, 0, "cleanup").await;
    let message = history(&bob, 0).await.unwrap()[0].id.unwrap();
    request(&bob, delete(message)).await.unwrap();
    request(&owner, save(Some(group), false)).await.unwrap();
    submit(&alice, 0, "protected").await;
    let message = history(&bob, 0).await.unwrap()[0].id.unwrap();
    assert!(matches!(
        request(&bob, delete(message)).await,
        Err(Error::PermissionDenied)
    ));
    drop((owner, alice, bob, carol, dave));
    stop_host(control, worker).await;
}
