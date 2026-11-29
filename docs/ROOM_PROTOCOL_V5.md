# Club Voice v5 client contract

## Transport and lifecycle

- Use QUIC over UDP with ALPN `club-voice-online/5`. The default port is 40772. Verify the server certificate before sending the server password.
- On the first bidirectional stream, send UTF-8 display name, one NUL byte, and the UTF-8 server password, then finish writing. A successful response is ASCII `CV2A` followed by a nonzero big-endian `u64` session ID. Admission errors are `DENIED`, `FULL`, and `INVALID`.
- After admission, send one UTF-8 JSON request per new bidirectional stream, finish writing, then read the JSON reply to its end. Request and reply limits are 1,536 and 12,288 bytes. Keep one room request in flight. The server may reset streams when the request rate is exceeded.
- The server sends `\x00rooms-changed` on its unidirectional stream when state changes. Fetch `list` on receipt. Coalesce pending refreshes and apply successful snapshots atomically. Keep the prior snapshot on errors and show a useful error. A membership notification can arrive before a mutating request's reply.
- In Rust the reusable entry points are `OnlineConnection::start_rooms`, `OnlineConnection::start_chat`, `Request`, and `Reply`. Keep rendering and interaction on the UI thread. The shared transport workers own I/O and audio.

## Requests

| `action` | Fields | Behavior |
| --- | --- | --- |
| `list` | none | Returns a fresh snapshot. |
| `identify` | `credential` | 64 hex characters from a locally generated, per-server secret. Send after admission to restore persistent roles. |
| `authenticate_owner` | `credential` | Validates the separate owner password for this session. |
| `join` | `room`, `password` | Send an empty password for an unlocked room. Changes only the requesting session's room. |
| `create` | `name`, `password`, `parent`, `access` | Owner or room manager. Use `null` for a root room and an empty password for an unlocked room. |
| `create_temporary` | `name`, `password` | Available when the snapshot has `temporary_rooms_enabled: true`. Creates a root room and moves the requesting player into it. |
| `edit` | `room`, `name`, `password`, `parent`, `access` | Owner only. `password: null` preserves the password, `""` clears it. `parent: null` moves the room to the root. |
| `delete` | `room` | Owner only. The room must be custom, empty and without subrooms. |
| `grant` | `member`, `privilege`, `enabled` | Owner only. Privileges `manage_rooms` and `moderate` are independent. |
| `move` | `member`, `room` | Owner or authorized moderator. The target must be allowed to enter the room by role. |
| `kick` | `member` | Owner or authorized moderator. Disconnects the session. A participant with valid credentials can reconnect. |

Room IDs and parent IDs are `u32`. Session/member IDs and voice epochs are `u64`. Names are at most 48 UTF-8 bytes. Passwords are 16–128 UTF-8 bytes when set. Use actual JSON booleans for `enabled`, `manager_entry`, and `manager_voice`.

## Reply and mock data

A successful reply uses the JSON form below. A failed request returns, for example, `{"Err":"entry_restricted"}`.

```json
{
  "Ok": {
    "current_room": 3,
    "member_id": 17,
    "role": "member",
    "voice_epoch": 9,
    "rooms": [
      {"id":0,"name":"Lobby","parent":null,"access":{"manager_entry":false,"manager_voice":false},"locked":false,"members":[]},
      {"id":1,"name":"Team A","parent":null,"access":{"manager_entry":false,"manager_voice":false},"locked":false,"members":[]},
      {"id":2,"name":"Team B","parent":null,"access":{"manager_entry":false,"manager_voice":false},"locked":false,"members":[]},
      {"id":3,"name":"Briefing","parent":1,"access":{"manager_entry":false,"manager_voice":true},"locked":true,"members":[
        {"id":17,"name":"Alex","role":"member"},
        {"id":21,"name":"Sam","role":"room_manager_moderator"}
      ]}
    ]
  }
}
```

- Build the tree by `parent`, use IDs as keys, and highlight `current_room`. Display names can repeat. Put occupants under their rooms. Lobby is room 0. The snapshot carries membership and role, while speaking and local mute indicators are separate client state.
- Roles are `member`, `room_manager`, `moderator`, `room_manager_moderator`, and `owner`. Room managers can create rooms. Moderators can move or disconnect ordinary members. Owners can moderate any non-owner. Use the server response as authority after each operation.
- Temporary rooms carry `temporary: true`. Missing `temporary` or `temporary_rooms_enabled` fields mean false. These optional fields preserve compatibility with existing v5 room replies.
- If a snapshot advertises `room_chat_submission: true`, send a room message on a bidirectional stream as `CVS1`, followed by the big-endian `u32` room ID and UTF-8 message. The server replies with JSON `"accepted"`, `"history_unavailable"`, `"room_unavailable"`, or `"invalid_message"`. `"history_unavailable"` means the server accepted the live message but could not save it. A server that omits the capability uses the legacy chat stream.
- `manager_entry` restricts entry and access to live audio, chat and history to room managers and owners. If an occupant loses that access, they can select another room. `manager_voice` separately restricts who can speak. An ordinary member in a voice-restricted room can still listen and chat. A locked room needs its own password. Passwords and identity credentials never appear in snapshots.
- A changed `current_room` resets room-local chat state and participant controls. Pass `voice_epoch` to the existing group audio path so it can reject stale routes.
- Recoverable errors include `wrong_password`, `entry_restricted`, `room_full`, `missing_room`, `permission_denied`, `busy`, `room_has_children`, and `invalid_parent`. Use explicit feedback for room and permission failures.

## Integration smoke test

Run this on a machine with the v5 source snapshot. It exercises the actual transport, room roster, persistent roles, restart, and permissions without a microphone.

```sh
cargo test --release --locked -p club-voice-server --features online --test online_rooms
```
