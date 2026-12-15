# Club Voice v5 client contract

## Transport and lifecycle

- Use QUIC over UDP with ALPN `club-voice-online/5`. The default port is 40772. Verify the server certificate before sending the server password.
- On the first bidirectional stream, send UTF-8 display name, one NUL byte, and the UTF-8 server password, then finish writing. A successful response is ASCII `CV2A` followed by a nonzero big-endian `u64` session ID. Admission errors are `DENIED`, `FULL`, `INVALID`, and `BANNED`.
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
| `set_role` | `member`, `role` | `role` is `user`, `moderator` or `admin`. The owner sets any role for anyone but the owner. An admin, as in Discord, manages the roles below their own: they can make another user or moderator a `user` or `moderator`, but cannot grant `admin`, change another admin or change themselves. Available when the snapshot has `role_selection_supported: true`. |
| `move` | `member`, `room` | Owner or authorized moderator. The target must be allowed to enter the room by role. |
| `kick` | `member` | Owner or authorized moderator. Disconnects the session. A participant with valid credentials can reconnect. |
| `set_server_voice` | `member`, `mic_muted`, `deafened` | Owner or authorized moderator. Replaces both voice restrictions for the member's current session. |
| `ban` | `member`, `duration_secs`, `reason` | Owner or authorized moderator. Blocks the active member's exact IP address and disconnects active sessions using it. |
| `list_bans` | `after` | Owner or moderator. Returns a page of active bans. Pass `null` to start or the previous response's `next_after` value to continue. |
| `unban` | `ban` | Owner or moderator. Removes the ban by its list ID. |
| `delete_message` | `room`, `message` | Removes one saved message from the requester's current room. The author (same identity) may delete their own message; the owner, admins and moderators may delete any. Available when the snapshot has `chat_deletion_supported: true`. Errors: `unknown_message` (already deleted or not an ID), `permission_denied`, `storage_unavailable`. |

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
- Rooms remain in the tree when their roster is private. The server hides other occupants when the viewer's role cannot enter. For a password-protected room, only admitted occupants and moderation staff whose role allows entry see its roster. An empty `members` array can therefore mean either empty or private.
- Roles are `member`, `room_manager`, `moderator`, `room_manager_moderator`, and `owner`. Room managers can create rooms. Moderators can move or disconnect ordinary members. Owners can moderate any non-owner. Use the server response as authority after each operation.
- Temporary rooms carry `temporary: true`. Missing `temporary` or `temporary_rooms_enabled` fields mean false. These optional fields preserve compatibility with existing v5 room replies.
- Show server voice controls when `server_voice_supported` is true. Send both booleans in `set_server_voice`, for example `{"action":"set_server_voice","member":21,"mic_muted":true,"deafened":false}`. Server mute stops outgoing voice. Server deafen stops voice in both directions. Each flag is independent, so lifting deafen leaves the explicit mute flag in effect when it is true. Text chat is unaffected.
- The member's optional `server_voice` object shows those two server-imposed flags. A missing object means both are false. The existing `voice_presence` reports the effective status, including local toggles and server restrictions. Local toggles cannot lift a server restriction. The flags follow the session between rooms and are cleared on disconnect. The server notifies clients and records each change in the moderation audit log when room storage is configured.
- Show ban controls when `server_bans_supported` is true and the current role allows moderation. For a permanent ban send `"duration_secs":null`. Temporary bans support 1 to 31,536,000 seconds. The reason is required and limited to 160 UTF-8 bytes. Explain in the ban confirmation that other people using the same IP, including a shared VPN exit or home connection, will be affected.
- `list_bans` adds `"bans":{"entries":[{"id":1,"name":"Sam","reason":"Repeated disruption","expires_at_unix_secs":null}],"next_after":null}` to its reply. The time is a Unix timestamp in seconds, or `null` for a permanent ban. List entries and audit events omit the IP address. Treat `shared_staff_address` as a refusal to ban an address currently shared with the actor or a member they cannot moderate. Also handle `ban_limit`, `unknown_ban`, and `storage_unavailable`.
- Ban records survive a server restart and expire automatically. They apply at admission to the exact network address seen by the server, including when a user changes their nickname. A changed public IP is a different address. Treat `BANNED` as a terminal admission error for the address and show a useful message.
- Treat ban pages as an administrative response and keep the current room tree when reading them. The server may omit the roster from a ban reply when the roster and page together would exceed the reply limit. For a regular snapshot near the limit it may omit the separate `server_voice` flags and the capability bit while retaining the effective `voice_presence`. A `response_too_large` error means the client should keep its prior snapshot.
- With `chat_deletion_supported: true`, history lines carry `id` (stable within the room) and `own: true` for the reader's own messages. After a deletion the server sends `\x00chat-changed` to readers in the room. Fetch history again to see the deletion. Live messages carry no ID, so fetch history when an ID is needed. The server replaces the journal atomically, removing the message text from the active history file and keeping other IDs stable. Deleting someone else's message is recorded in the moderation log without its text. Messages in temporary rooms are not saved and cannot be deleted.
- Back up the room data directory with the server stopped before upgrading to a server that supports chat deletion. Older servers cannot read a room journal after a message is removed. To roll back, stop the new server and restore the pre-upgrade data directory before launching the old binary. Restoring that snapshot also rolls back room and chat changes made since the backup, including deletions.
- If a snapshot advertises `room_chat_submission: true`, send a room message on a bidirectional stream as `CVS1`, followed by the big-endian `u32` room ID and UTF-8 message. The server replies with JSON `"accepted"`, `"history_unavailable"`, `"room_unavailable"`, or `"invalid_message"`. `"history_unavailable"` means the server accepted the live message but could not save it. A server that omits the capability uses the legacy chat stream.
- `manager_entry` restricts entry and access to live audio, chat and history to room managers and owners. If an occupant loses that access, they can select another room. `manager_voice` separately restricts who can speak. An ordinary member in a voice-restricted room can still listen and chat. A locked room needs its own password. Passwords and identity credentials never appear in snapshots.
- A changed `current_room` resets room-local chat state and participant controls. Pass `voice_epoch` to the existing group audio path so it can reject stale routes.
- Recoverable errors include `wrong_password`, `entry_restricted`, `room_full`, `missing_room`, `permission_denied`, `busy`, `room_has_children`, and `invalid_parent`. Use explicit feedback for room and permission failures.

## Integration smoke test

Run this on a machine with the v5 source snapshot. It exercises the actual transport, room roster, persistent roles, restart, and permissions without a microphone.

```sh
cargo test --release --locked -p club-voice-server --features online --test online_rooms
```
