# Online voice pilot

The Windows desktop client can join a voice room of up to 16 participants on a reachable Club Voice host. Windows has been exercised locally. Use matching builds on the host and all clients. This release uses QUIC ALPN `club-voice-online/5`.

For client development, see the [v5 room and role contract](ROOM_PROTOCOL_V5.md).

## Quick Windows acceptance

Open the client and enter the server address, nickname and server password. If you connect by IP to a server using the launcher-generated certificate, the client can show a verification code on the first connection. Compare that SHA-256 code with the one in the host launcher before continuing. A `.cvjoin` invitation from the operator fills in the address and certificate in one step. Hosted servers with a system-trusted certificate are verified automatically.

After a successful connection, the desktop client restores the last address, nickname and private certificate on the next launch. Select **Remember password** on Windows to store the password in Windows Credential Manager. Microphone access is selected per call.

Use **Bookmarks → Add current server…** while connected to name and save that server. The **Bookmarks** menu fills the connect form when you select a saved server. **Manage bookmarks…** renames or removes saved entries. The client keeps separate connection details and private certificate pins for each saved address and port.

Click a server, room or participant in the tree to show details. Double-click a room to join, or right-click to see actions available to your role. The server row also has **Expand all** and **Collapse all**. In the same voice room, select a participant to adjust their local volume. Moderators can open the move and remove dialog from the participant menu.

The center panel switches between the current room chat and local session activity. Use **Details** to show or hide the right panel with room, server, or participant details and the current room roster. Voice controls stay below the room tree. **Settings** has separate **Capture** and **Playback** sections. On Windows, **Ctrl+S** opens the connect form and **Ctrl+D** disconnects.

1. Extract the release ZIP on the host. Run `Start-Online.cmd` and enter the Windows host's reachable IP and UDP port. For a VPN trial, enter its VPN IP, for example `100.64.0.12:40772`. For a same-PC trial, enter `127.0.0.1:40772`. The launcher keeps the selected bind for that run and reuses the same server profile on subsequent starts.
2. On first start the launcher creates `club-voice-server-data/profile`. For a LAN or Tailscale IPv4 address, the launcher prints the path to its `.cvjoin` file. Send the other tester `club-voice-desktop.exe` and that invitation. Send the password from `server-password.txt` separately. Keep `server-key.der`, `owner-password.txt`, and the `rooms` directory on the host. The invitation contains only the server address and public certificate. Testers using Tailscale also need access to the host through Tailscale.
3. On both PCs open `club-voice-desktop.exe` and drop the `.cvjoin` file on the join screen. If the launcher did not print an invitation, enter the reachable address and import `club-voice.der` from the server profile using the certificate name `club-voice.test`. Choose different display names and enter the server password. Connect, exchange messages in both directions, then turn on the microphone from the lower-left panel and verify live speech, mute, deafen and participant volume. If either direction is silent, open **Audio diagnostics** on both clients and capture the reports while each person speaks.
4. In **Room management**, authenticate as owner and create a locked room with a subroom. Verify both passwords, then restrict speaking in the subroom and confirm an ordinary participant can hear, receive and send chat, and sees **Listen only**. Grant the other tester **Can create rooms** and verify they can speak and create rooms. From **Participants**, move them to another room and verify room isolation, then remove them from the server.
5. Restart the host, reconnect both clients, and verify the room and manager permission remain. The owner can revoke the permission for a currently connected participant. For a remote VPN test put the two PCs on different physical networks. A direct internet test needs a reachable UDP listener without the VPN. Record which path was used along with the build and OS versions.

## Start a local game server

Open **Start-Local.cmd** from the Windows package. It selects an active Ethernet or Wi-Fi adapter's private IPv4 address and uses UDP 40772 if available. If that port is occupied, it chooses a free port and prints the actual join address. If more than one private address is available, choose the adapter connected to the players' network. If no address is listed, **Start-Online.cmd** accepts a bind address manually.

The launcher prints the path to its `.cvjoin` file. Share it with the players alongside the server password, sent separately. The file contains only the current address and public TLS certificate. In the desktop client, drop the file onto the join screen to fill those fields. Players still enter their own display name and the password. The microphone starts off and can be enabled from the lower-left panel after connecting. Re-share the invitation if the server's address or port changes.

The local launcher prints the join address and the paths to the public certificate and server password. Guests on the same IPv4 subnet can select **Find LAN servers** and choose the address printed by the host. Discovery uses UDP 40770 and fills in the join address and TLS name. It does not transfer passwords or trust certificates. Import the public DER provided by the host under **Private server certificate**, enter the server password, and join. If discovery is blocked, enter the address and `club-voice.test` manually. Local profiles are stored in `club-voice-local-data`, separate from the usual host profile. Keep the launcher running during the game. The launcher does not change firewall rules.

## Set up a shared club PC

Create a shortcut for each station with its own positive seat number. The preset fills in the address, certificate and shared player password. The screen shows the assigned name, for example **Machine 12**. The player selects **Connect** and can enable their microphone after joining. The client skips persistent identity in club seat mode, so a returning seat starts as a guest.

```text
club-voice-desktop.exe --club-seat 192.168.1.25:40772 club-voice.test club-voice.der 12 server-password.txt
```

Use the club's join address and absolute paths to the files when configuring Windows shortcuts. Copy only the public certificate and the shared player password to the seats. Keep the owner's password and the TLS private key on the host. Players start in Lobby unless the shortcut includes an optional unlocked room ID after the password file. For example, append `1` for **Team A** or `2` for **Team B**. The client joins the assigned room with the microphone off. If the room is missing, locked, full, or inaccessible to the guest, the client shows an error and leaves.

## Build

```sh
cargo build --release --locked --workspace --examples --features online,media-smoke
```

The examples are in `target/release/examples`. Add `.exe` to the executable names on Windows. Building the headset client requires the Opus build prerequisites described in [the team handoff](TEAM_HANDOFF.md).

Build the native Windows client with `cargo build --release --locked -p club-voice-client --bin club-voice-desktop --features desktop`. Launch `target/release/club-voice-desktop.exe`. Enter the same connection details used by the command-line client. The desktop client starts playback when you connect and leaves the microphone off. Use **Mic off** in the lower-left panel to start your microphone and **Mic on** to turn it off. **Deafen** controls incoming voice independently. Open **Audio** to adjust output volume, or **Settings** to select devices for the next connection. Select a participant in the right pane to adjust their volume independently. The roster refreshes when membership changes.

During a call, open **Audio diagnostics** on both PCs to check the active device names, microphone and remote peaks, and sent, decoded and rendered frames. Reset the peaks, have each person speak in turn, and use **Copy report** on both clients. Peak metering runs only while the diagnostics window is open. The report contains counts and levels, with no recording or room password.

In **Settings → Capture**, choose **Open mic**, **Voice activity**, or **Push to talk · F8**. Every mode still requires turning on the microphone after joining. Voice activity has an adjustable threshold and keeps a short tail when the level drops. Push to talk works while the Club Voice window has focus. Before connecting, **Test microphone** shows the input level for up to 15 seconds. The test ends when you leave Capture settings or start connecting, and sends no audio to the server.

## Host a room

Use a machine whose UDP port is reachable from both client networks, such as a VPS. The following example uses UDP 40772 and the certificate name `voice.example.net`. The operator chooses the actual hostname, bind address and port. Clients connect to the reachable IP address and separately verify the certificate name.

Generate a short-lived self-signed certificate and a private key with OpenSSL. Replace `voice.example.net` with the name you will give clients.

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30 -subj /CN=voice.example.net -addext subjectAltName=DNS:voice.example.net -addext basicConstraints=critical,CA:FALSE -outform DER -out voice.der -keyout voice-key.pem
openssl pkcs8 -topk8 -nocrypt -in voice-key.pem -outform DER -out voice-key.der
```

Keep both private-key files on the server and restrict their file permissions. Share `voice.der` with invited callers through a trusted channel, along with the reachable `IP:port`, certificate name and a strong, randomly generated server password. The server prompts for the same 16–128 byte password at every startup and holds it for that server process. Restart with a new password to revoke the previous one and disconnect existing sessions. Replace the certificate on both sides before it expires.

```text
online_host 0.0.0.0:40772 voice.der voice-key.der
```

Once the server prints `Online voice listening on ...`, confirm the operator's network permits incoming UDP on the chosen port. For a local-only trial, bind `127.0.0.1:40772`.

### Hosted TLS and unattended startup

On a VPS the server accepts a PEM certificate chain in leaf-to-intermediate order and its PEM private key. The explicit certificate command also accepts the existing DER files. Set `CLUB_VOICE_SERVER_PASSWORD_FILE` for unattended startup. The owner password remains a separate optional file. Run under a dedicated user with read access to the certificate and secret files and write access to the rooms directory.

```sh
export CLUB_VOICE_SERVER_PASSWORD_FILE=/etc/club-voice/server-password.txt
export CLUB_VOICE_OWNER_PASSWORD_FILE=/etc/club-voice/owner-password.txt
export CLUB_VOICE_ROOMS_DIR=/var/lib/club-voice/rooms
online_host 0.0.0.0:40772 /etc/club-voice/fullchain.pem /etc/club-voice/privkey.pem
```

Replace those paths with paths readable by the service account. Point the chosen hostname at the host and allow the configured UDP port.

Before restarting, run the same command with `--check-config` before the bind address and with the same password-file and room-directory environment. It verifies the password rules, certificate and private-key pairing, saved room tree and grants, and write access to the state directory. It can run while another instance serves the same profile. The check does not open a UDP listener or establish public reachability. It can create the configured state directory if it is missing.

On Unix, send `SIGHUP` to an `online_host` process started with explicit TLS files to reload the certificate for new connections. Established voice and chat sessions keep their negotiated encryption keys. A reload that fails to read or validate the key and certificate pair leaves the active TLS configuration in place. Check the service log for `Reloaded Club Voice TLS certificate` or the corresponding error.

For automated renewal, set `CLUB_VOICE_TLS_BUNDLE_FILE` to a PEM file containing the full certificate chain followed by the private key. This file is used at startup, in `--check-config` and on reload. Give the service read access to that one file. Keep its private key accessible only to the operator and the service. In the renewal hook, prepare a replacement file with the same ownership and permissions in the same directory, validate the candidate, atomically rename it over the bundle, then signal the running service. Check the certificate name and dates as part of the renewal hook.

Only one server process can write a state directory at a time. Use a separate `CLUB_VOICE_ROOMS_DIR` for each independent server. The `server.lock` file may remain after shutdown; the operating system releases the lock when its owner exits.

### Public test with open admission

Point a DNS name at the VPS, install a system-trusted certificate for that name, and allow inbound UDP 40772 on the host and provider firewall. Build the `online_host` example with `--features online` as below. On the host, use a dedicated writable state directory and enable open admission explicitly:

```sh
export CLUB_VOICE_OPEN_JOIN=1
export CLUB_VOICE_OWNER_PASSWORD_FILE=/etc/club-voice/owner-password.txt
export CLUB_VOICE_ROOMS_DIR=/var/lib/club-voice/rooms
online_host --check-config 0.0.0.0:40772 /etc/club-voice/fullchain.pem /etc/club-voice/privkey.pem
online_host 0.0.0.0:40772 /etc/club-voice/fullchain.pem /etc/club-voice/privkey.pem
```

Players use the DNS name and a nickname. They leave the server password field blank in a client that supports open admission. Protected rooms still have their own passwords and entry permissions. The owner password stays on the host.

The supplied systemd service defaults to password-protected admission. To run it in open mode, add an override with `Environment=CLUB_VOICE_OPEN_JOIN=1`, clear the inherited `LoadCredential=` list, and re-add the owner password, certificate and private key entries. A private test can also use `CLUB_VOICE_OPEN_JOIN=1` with `--setup` and its `.cvjoin` file.

For a certificate trusted by the player's operating system, enter the server hostname, display name and server password in the desktop client. The client uses UDP port 40772 when the address omits a port, or accepts an explicit `hostname:port`. It verifies the server certificate against system trust and checks the hostname entered by the player. For a private certificate, open **Private server certificate** and provide the DER file. Set a certificate name override when the address differs from the certificate name.

### Install as a Linux service

On a VPS with systemd, build the server from the source package with Rust and a C compiler for Rustls's cryptography backend. The server build uses neither a GUI nor audio libraries.

```sh
cargo build --release --locked -p club-voice-server --features online --example online_host
sudo install -m 0755 target/release/examples/online_host /usr/local/bin/club-voice-host
sudo install -d -m 0700 /etc/club-voice
sudo sh -c 'umask 077
  test -e /etc/club-voice/server-password.txt || openssl rand -hex 24 > /etc/club-voice/server-password.txt
  test -e /etc/club-voice/owner-password.txt || openssl rand -hex 24 > /etc/club-voice/owner-password.txt'
```

Install the hostname's certificate chain at `/etc/club-voice/fullchain.pem` and its key at `/etc/club-voice/privkey.pem`. Keep both passwords on the server and share the server password only with intended players. The supplied unit listens on IPv4 UDP 40772. Set the DNS A record to the VPS address and allow inbound UDP 40772 at the VPS and provider firewall.

```sh
sudo install -m 0644 tools/club-voice.service /etc/systemd/system/club-voice.service
sudo systemd-analyze verify /etc/systemd/system/club-voice.service
sudo systemctl daemon-reload
sudo systemctl enable --now club-voice
sudo journalctl -u club-voice -n 20 --no-pager
```

Look for `Online voice listening on 0.0.0.0:40772`. Back up `/etc/club-voice` and `/var/lib/club-voice` together while the service is stopped. Protect the backup because it contains credentials. Restore both directories on the replacement host, reinstall the service and verify a known room and role after restart. The supplied unit uses `LoadCredential=`, whose copies are refreshed on restart. To use live renewal, configure the separate readable bundle described above and signal the main process with `systemctl kill --kill-whom=main --signal=HUP club-voice.service`.

The service runs the configuration check before starting, starts at boot when enabled, and retries after a process failure. A normal stop closes active QUIC connections before exiting. After restart, players can reconnect at the same address and return to the saved rooms. Hosting or network outages still interrupt active calls.

### Final player acceptance

1. On each Windows PC, run **Check-Online.cmd** and enter the public hostname and server password. The check reads default device formats without capturing audio. It verifies TLS, admission, the room list, QUIC datagrams, departure and rejoin.
2. From two different networks, open **club-voice-desktop.exe**, use the same hostname with different display names, and enable the microphone. Exchange one message and speak in both directions. Check mute, deafen and individual volume, then have one person leave and rejoin.
3. If a direction is silent, copy **Audio diagnostics** from both clients while the affected speaker talks. Retain the check output and the server's recent log lines alongside the report.

### Intermittent replies

Set `CLUB_VOICE_EXTENDED_CHECK=1` in the test process environment and run
`headset_player --check-hosted HOST:PORT` or `Check-Online.cmd`. The client sends
20 short PINGs on entry and 20 on rejoin without opening the microphone.
A partial series still permits the rejoin check and returns a nonzero exit
status at the end. The default quick check still stops after one reply per session.
The same variable enables both extended series in `online_smoke.py`.

Compare PONG counts on two networks. QUIC RTT is a transport estimate, not
mouth-to-ear latency. QUIC loss counters cover outgoing packets on the reporting
side, including control traffic. Missing PONGs alone cannot establish the direction
of loss or the proportion of missing speech. Compare against the server's
`voice_diag` counters for the test session when available.

### One room for LAN and remote players

Run the host on a machine in the local players' network. Give it a second listener on an address reachable by the remote players, such as its VPN address. Specify both addresses explicitly. For example, from the extracted Windows package:

```powershell
.\online_host.exe --setup 192.168.1.25:40772 100.64.0.12:40772
```

Replace the example IPs with addresses assigned to the host. Local players use the LAN address. Remote players use the VPN address, or a public address forwarded by the operator to a reachable listener. Everyone uses the same server certificate, certificate name and password. Both listeners share the same lobby, rooms and connection limits. Traffic between the two local players stays inside their network when they connect over the LAN. This setup also works when a remote listener is unavailable, as long as the host can bind both addresses at startup and the LAN listener remains reachable.

For a mixed-network acceptance run, join two players through the LAN listener and three through the remote listener. Verify all four incoming voices per player, room chat across both listeners and no duplicate audio. Compare the local pair with an all-remote-host baseline. Record p50 and p95 end-to-end audio delay with an acoustic loopback or synchronized capture, plus packet loss and audible gaps. Client arrival-to-render timing measures playback only and excludes the network segment.

When every player uses a VPS, voice between two players in the same LAN still traverses the VPS. For the hosted product, evaluate an optional LAN media relay that the site operator pairs once. It connects to the VPS outbound and routes local voice without changing the public address or the room players join. Keep the VPS authoritative for membership and speaking permission. Authenticate the relay and verify LAN reachability, suppress duplicate delivery, and fall back to the VPS on local loss of reachability. Validate that leaving, switching rooms, or losing speaking permission stops delivery on both routes before enabling this mode.

## Join a room

For a hosted server with a trusted certificate:

```text
headset_player --join-hosted voice.example.net --voice
```

For a private deployment with a manually trusted certificate:

```text
headset_player --join-online 203.0.113.20:40772 voice.example.net voice.der --voice
```

For a local invitation, use `headset_player --join-invite "Club Voice-40772.cvjoin" --voice`.

Replace the example IP and certificate name with the operator's values. Enter your display name and server password, then confirm microphone use. The terminal supports `mute`, `unmute`, `deafen`, `undeafen` and `quit`. Type `/say MESSAGE` to send text to the other caller. Use `--text` instead of `--voice` to join without opening audio devices. Re-run the command to rejoin after a lost connection.

The same command with `--tone-peer` exchanges generated audio and opens no microphone. Start both tone peers together. The default run is three seconds. Set `CLUB_VOICE_PROBE_SECONDS` to extend the first peer's run when starting the second manually.

## How it works

1. Quinn opens a QUIC connection over UDP. Rustls verifies the server certificate against the supplied trust file and checks the configured name. The client sends the password only after a successful TLS handshake.
2. The encrypted reliable admission stream returns a fresh voice session ID. The relay accepts up to 32 simultaneous connections across the server, subject to the 16-person limit in each room. It verifies the sender's session ID on each voice packet, caps concurrent handshakes and discards nonconforming packets. The server also limits the handshake start rate and the incoming packet rate per connection.
3. The headset path encodes microphone audio into 20 ms Opus frames. QUIC datagrams carry those frames without retransmitting lost audio. The server relays each frame to the other participants in the sender's room. Each client decodes speakers independently, applies local participant volume and limits the mixed signal when speakers overlap. Bounded playback queues discard stale audio and handle isolated loss.
4. Heartbeats keep an idle room active. An acknowledged `quit` releases the seat immediately. A connection that stops sending datagrams expires after 15 seconds. A new connection and successful admission give the returning client a new session ID.
5. Text uses reliable, encrypted QUIC streams on the same connection. The server forwards each message with the admitted sender's name to the other participants in the room. A message can contain up to 512 UTF-8 bytes. Persistent servers retain the chat journal for each eligible room. The desktop client can read the latest messages from the **History** tab after entering the room.

## Rooms and permissions

Use the current server and desktop client together. A new connection enters **Lobby**. The sidebar shows rooms, nested subrooms, and their current participants. A locked room has its own password. Room passwords and permissions are configured independently for each room. Voice and chat travel only between participants in the same room.

To enable owner actions when starting `online_host` manually, set `CLUB_VOICE_OWNER_PASSWORD_FILE` to a local file containing a randomly generated owner password of 16–128 bytes. Use a different credential for server admission. Keep the owner file with the host. The owner can authenticate in **Room management** and independently grant or revoke **Can create rooms** and **Moderator**. Moderators can move or disconnect ordinary members. Owners can also act on managers and moderators. Forced moves still enforce the participant's role-based entry permissions. A removed participant can rejoin with valid credentials.

The owner can edit, move or delete empty custom rooms without subrooms. Built-in rooms are protected. Restrict entry or speaking independently to managers and owners. Entry restrictions apply when entering a room. Speaking restrictions apply to participants already in the room.

**Temporary rooms.** The local launcher enables them. For other hosts set `CLUB_VOICE_TEMPORARY_ROOMS=1` before starting the server. An admitted player can create a temporary room with an optional password and joins it immediately. Each session can create one active temporary room. The server allows up to eight within the overall room limit. They are root rooms and are kept in memory. After the last participant leaves, the server closes the room after five minutes. Rejoining before the deadline clears the countdown.

The desktop client stores a generated per-server identity in the current OS user's application data. Persistent servers remember manager and moderator grants for that identity, independent of the display name. Keep the room directory when migrating. A hosted identity is tied to the hostname and port. A private-server identity is tied to its certificate and certificate name. Command-line participants without an identity retain a grant for their current connection.

The host saves custom rooms beside the private key in a directory ending in `.rooms`. For example, `voice-key.der` uses `voice-key.rooms`. Set `CLUB_VOICE_ROOMS_DIR` to choose a different persistent directory. Use a writable directory dedicated to this server instance and back it up with the server configuration. Room records contain salted PBKDF2-HMAC-SHA256 verifiers for locked rooms. The host loads and validates the records at startup, and reports a failure if a room creation cannot be saved.

### Moderation audit

Persistent hosts write successful staff moves, removals and changes to moderation or room-management permissions to `moderation.jsonl` in the rooms directory. Each line records the time, server process, acting and affected sessions and their display names and roles. Moves also include the destination room. Session IDs are scoped to a server process. The log omits passwords, identity credentials, chat and audio. Denied requests and moves to the participant's current room produce no entries.

### Chat history

The server appends every message in an eligible room to `chat/room-<id>.jsonl` under the rooms directory, separate from the moderation log. Each entry stores the server-verified sender, text and UTC time in Unix milliseconds. Existing `room-<id>.json` histories are read and migrated into the journal on the next message. The v5 history reply still returns up to 32 recent messages of the current room, including messages sent before the player joined. The player must meet the room's entry permissions. Temporary rooms and hosts without persistent storage do not retain messages. Removing a permanent room moves its files to `chat/archived`, outside player access. Include the journal files in backups and allow for their growth.

Set `CLUB_VOICE_CHAT_HISTORY_ROOMS=0,3` to record and serve history only for room IDs 0 and 3. Leave the variable unset to enable history for all permanent rooms, or set `CLUB_VOICE_CHAT_HISTORY=0` to disable both recording and retrieval. Changing these settings does not erase old files. For a systemd deployment, add the environment variables in a service override and restart. The server operator can read the files and must keep the state directory and its backups private.

The current log rotates at 1 MiB and retains one previous segment as `moderation.previous.jsonl`. Keep the rooms directory accessible only to the host operator. An audit write failure appears in the server log. It does not roll back an already applied moderation action.

Custom roles, bans, and offline role administration remain outside this pilot. Networks that block UDP cannot connect to this endpoint.

## Verify

After building, run `python crates/server/tests/online_smoke.py` for certificate and server-name rejection, password rejection, generated duplex audio, Unicode text in both directions, clean departure, rejoin and server loss. Run `python crates/server/tests/online_capacity.py` to verify that all 16 participants render all 15 remote streams and that the next join is rejected. Add `--windows-resources` to sample process CPU and working sets on Windows. Both tests run over loopback. Pass `--openssl PATH` if OpenSSL is outside `PATH`.

For remote acceptance, have two participants connect to the same host from independent networks. Record synthetic tone results, then verify live speech both ways, mute/deafen, departure, rejoin and server restart. Report the OS, build revision and network used. The synthetic loopback latency excludes network distance and physical headset delay. The remote tone peer reports arrival-to-render timing, which excludes the network leg.
