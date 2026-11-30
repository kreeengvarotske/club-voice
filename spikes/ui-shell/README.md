# Native UI shell spike

Status: spike for the Club Voice desktop client, Windows first. Three toolkits
render the same main window from the same fake data so they can be compared on
equal terms before one is chosen (TECHNICAL_PLAN, gate 1). No networking, no
audio, no microphone access.

| Crate | Toolkit | Model |
| --- | --- | --- |
| `model` | none | v5 snapshot types, tree flattening, permissions, local state |
| `egui-shell` | egui/eframe 0.37 (glow) | immediate mode |
| `slint-shell` | Slint 1.19 | declarative, retained |
| `iced-shell` | iced 0.14 | Elm-style, retained |

The window follows the layout agreed in Issue #1: room tree on the left with
occupants under their rooms, room title and chat in the center, a call bar at
the bottom, and a per-participant popover with volume, local mute and
moderation actions when the viewer's role allows them.

Fake data is `fixtures/club-demo.json`, a v5 `list` reply that extends the
contract example in `fixtures/v5-contract-example.json`. The viewer is a
moderator in Team A. Cyrillic names exercise font fallback.

## Running

```
cv-shell-egui.exe  [--scenario idle|speaking] [--exit-after SECONDS]
cv-shell-slint.exe [--scenario idle|speaking] [--exit-after SECONDS]
cv-shell-iced.exe  [--scenario idle|speaking] [--exit-after SECONDS]
```

- `idle` (default): nothing changes after the first frame.
- `speaking`: speaking rings change every 250 ms.
- `--exit-after`: closes the window and prints one JSON line with the frame
  count (egui: `ui` calls, Slint: rendered frames, iced: `view` rebuilds) and
  the time to the first frame. Redirect stdout to capture it.

Things to try: collapse and expand rooms, click a participant to open the
popover, change volume, mute locally, send a chat line, toggle mic and sound.
In the Slint and iced shells, Saved servers, Devices, Move, Disconnect and
Leave are placeholders.

## Real server (egui shell, v5)

The egui shell is the main desktop client. It connects with the server
team's `club-voice-client` crate, pinned to `codex/v5-team-handoff` at
c56ce1d (`desktop` feature), in `egui-shell/src/net.rs`:

- Sign-in: address, name, server password (16 to 128 characters, or empty when the server allows open join), and for a
  private server its `club-voice.der` or a `.cvjoin` invitation (type the
  path or drop the file on the window). The certificate name is
  `club-voice.test`. TLS checks the certificate before the password goes out
  on the admission stream. The password stays in memory for Reconnect only.
- Identity: the same per-server key file as the server team's client
  (`Club Voice/identities/<sha256>.key` under the user data directory), sent
  with `identify`. If it is refused, the client asks for the plain list.
- Rooms: one reply per request, matched to what asked for it; `rooms-changed`
  triggers one `list` at a time, plus one more if a change arrives meanwhile.
- Chat: with `room_chat_submission` each line is bound to its room and the
  draft stays until the server answers `accepted`. A new room loads its saved
  history. Older servers use the broadcast path. No private messages: v5 has
  none, so that menu item is greyed with the reason.
- Voice: `run_online_desktop_audio` with `voice_epoch`. The mic opens only
  when you press Mic. Push to talk is F8 while the window is focused; voice
  activity sends speech above -45 dBFS (`set_activation_threshold`) while the mic is on. Sound off (headphones button) deafens and turns the mic off until sound is back on. Mic and sound buttons are painted icons; per-person volume
  (0 to 100%) and "Don't hear" go to the voice engine.
- Network and audio run on worker threads; the window only reads events.

Live scenario test against a local server (`online_host --setup
127.0.0.1:40772` from the same snapshot):

```
CV_TEST_CERT=.../profile/club-voice.der \
CV_TEST_PASSWORD_FILE=.../profile/server-password.txt \
CV_TEST_OWNER_FILE=.../profile/owner-password.txt \
cargo test -p cv-shell-egui live_server -- --ignored
```

It covers a wrong server password, sign-in to the Lobby, Team A chat in both
directions with the acknowledgement, a move to Team B with the rooms kept
apart, a locked room (wrong then right password), mute and deafen, and leave
and reconnect with the history still there. Building on Linux needs the ALSA
headers (`libasound2-dev`); libopus builds with CMake.

## Menus (egui shell)

egui was chosen for the current client (2026-11-29), menus included. The egui
shell implements the menu mockups against `MockServer`, an in-process stand-in
for the v5 server in `model` that applies the contract's permission rules and
returns its error codes. Nothing leaves the process.

```
cv-shell-egui.exe [--demo] [--role member|moderator|manager|owner]   # default role: moderator
```

The egui shell starts empty: no rooms and nobody in them, with a start
screen that connects to a real v5 server or offers **Open demo** with a
role picker. The demo fills the window with the made-up club;
**Exit demo** in the server menu returns to the empty start state.
`--demo` skips the start screen; `tools/measure.ps1` and
`tools/diag-egui-repaint.ps1` pass it so every run measures the same
window. The Slint and iced shells accept and ignore it.

- Participant menu (click or right-click a name): volume for you only with
  Reset to 100%, "Don't hear NAME", and for moderators Move to room and
  Disconnect from server, with a confirmation.
- Room menu (right-click a room or its `...` button; double-click joins):
  Join, Join as listener, and for room managers a Manage room section.
  Delete room is owner-only and asks first.
- Password dialog for locked rooms with Show/Hide and an inline error. The
  demo password is `club-voice-demo`; Team B is full (limit 5) to show
  `room_full`.
- Server menu (the server button in the top bar): copy invite, saved servers,
  disconnect and reconnect.
- Devices popover (call bar): microphone and output lists, talk mode and key.
  Device lists are fake and audio buttons are disabled.
- Errors appear as toasts in plain language (`model::error_text`).

Rules the menus follow: an item the viewer cannot use stays visible but
greyed, with the reason under it; destructive actions come last, in red, and
ask first; Enter never confirms a destructive dialog.

Not in the v5 contract, so client-side only for now: "Join as listener" (no
listener flag; the client keeps the mic off) and the Team B member limit
(the snapshot carries no limits, so the UI learns about them from
`room_full`).

## Rooms, chat, keys and settings (egui shell)

- Top bar: optional server name plus the address. The start form has a
  "Server name (optional)" field.
- Rooms start open. The boxed arrow flips and the list slides open or closed
  in 0.1 s. Badges that do not fit fold into "+N" with a hover list.
- Chat is grouped into blocks. Your lines are on the right, others' on the
  left, and a thin line separates blocks. A block ends when the author
  changes or more than three minutes pass (`model::chat_breaks`).
- Temporary rooms: "+ Temporary room" at the end of the tree when the
  server allows them. It uses v5 `create_temporary` with a name and an
  optional password. The v5 server enables them only with
  `CLUB_VOICE_TEMPORARY_ROOMS=1`. It hard-codes the 5 minute idle close
  (`TEMPORARY_IDLE`) and a limit of 8, allows one per session, and keeps no
  history. The demo follows the same rules.
- Invites: "Copy invite to this room" puts
  `club-voice://HOST:PORT/room/ID` on the clipboard. Pasting it into the
  address field joins that room after sign-in. "Invite to your room" on a
  person works in the demo only. v5 has no member-to-member invite request;
  its only invitation is the `.cvjoin` file (address and certificate).
- Mouse back/forward buttons move through the chats you visited (room chat
  and private tabs), like browser tabs.
- Keys (Settings or Devices): push to talk (F8), mute (F9), volume up and down
  (Ctrl+Up / Ctrl+Down). Click a key to rebind it: Esc cancels and Backspace
  clears. Keys work while the window is focused.
- Settings (top bar): Interface size 67% to 200% in a dialog with a live
  preview. It applies only on Save. Larger sizes raise the minimum window size
  and grow the window if needed. Message text size (11 to 24) is separate.
  Every setting has a short hover hint.
- Theme: Dark or Light (Settings, Appearance), applied at once. Colours come
  from one palette per theme (`pal()` in the egui shell).
- Chat background: a faint, fixed pattern behind the chat (on by default, can
  be turned off). Messages sit in framed bubbles that cover it; the first
  bubble of a block carries the author and time.
- Settings are kept in `Club Voice/egui-settings.json` under the user data
  directory, with no passwords or keys. `CV_NO_SETTINGS=1` turns this off.

## Building

```
cargo test -p cv-ui-model
cargo build --release --workspace                                  # native
cargo build --release --workspace --target x86_64-pc-windows-gnu   # from Linux, needs mingw-w64
```

This is a standalone workspace; it does not touch the product workspace. The
release Windows binaries import only system DLLs (checked with
`x86_64-w64-mingw32-objdump -p`).

## Findings so far

- Slint's generated code carries `#[allow(unsafe_code)]`, which a crate-level
  `unsafe_code = "forbid"` rejects (E0453). The Slint shell uses `deny`. If
  Slint is chosen, the UI crate needs `deny`, or the product's `forbid` has to
  be relaxed for that crate only.
- egui's default fonts have no arrow, lock or dot glyphs; the egui shell paints
  them or uses text. Slint and iced picked them up from system fonts on Linux.
- Release binary sizes, Windows GNU target, stripped, thin LTO: egui 6.2 MB,
  iced 9.6 MB, Slint 13.9 MB.
- Measurements of memory, CPU, idle redraws and minimized behavior on Windows
  are pending.
