Club Voice - desktop client (egui), Windows x64
Source: branch BRANCH_PLACEHOLDER, commit SHA_PLACEHOLDER, spikes/ui-shell

What this is
  The Club Voice desktop client. It connects to a real Club Voice v5
  server (rooms, room chat with history, voice), or opens a demo club with
  fake people and a fake server inside the program. Nothing is installed.

How to run
  1. Unzip anywhere.
  2. Double-click cv-shell-egui.exe.
     Windows SmartScreen may warn because the file is unsigned:
     "More info" -> "Run anyway".
  3. To connect to a server, fill in:
       Server address    for example 192.168.1.20:40772
       Your name         how others see you
       Server password   from the server owner (16 to 128 characters);
                         leave empty if the server is open to everyone
     Under "More connection options":
       Certificate or invitation
                         for a private server: drop club-voice.der or a
                         .cvjoin file on the window (or type its path).
     The app checks the server's certificate before it sends the password.
  4. Or pick a role under "See the demo as" and press "Open demo".

On a real server
  - Double-click a room to join it. Locked rooms ask for their password.
  - The microphone stays off until you press the microphone button in the
    bottom bar (a red slash means off).
    Push to talk: hold F8 while the Club Voice window is focused. Voice
    activity (Devices -> How you talk) sends when you speak above a
    set level (-45 dB) while the mic is on.
  - The headphones button switches what you hear on and off. Sound off
    also turns your microphone off; sound on brings it back.
  - Click a person: their volume for you, "Don't hear".
  - Server address at the top -> Disconnect. Reconnect comes back to the
    same server.
  - Private messages are not in the v5 server yet, so that item is greyed.
  - Chat times are shown in UTC.
  The microphone and output can be picked under Devices; the choice is
  used the next time you connect.

Rooms, chat and keys
  - Room arrows open and close a room. Your chat lines are on the right.
  - "+ Temporary room" (when the server allows it) makes a room that
    closes after 5 minutes with nobody in it. The server owner enables
    them with CLUB_VOICE_TEMPORARY_ROOMS=1.
  - Room menu -> "Copy invite to this room" copies a club-voice:// link.
    Paste it into "Server address" to land in that room after sign-in.
  - Mouse back/forward buttons switch between chats you visited.
  - Keys: F8 push to talk, F9 mute, Ctrl+Up / Ctrl+Down volume.
    Change them in Settings.

Settings (top bar)
  - Interface size 67% to 200%: pick a size, check the preview, press Save.
  - Message text size is separate.
  - Theme: Dark or Light. Chat background pattern can be turned off.
  - Settings are saved in %LOCALAPPDATA%\Club Voice\egui-settings.json
    (no passwords or keys).

What we want to hear back
  Whether sign-in, rooms, chat and voice work for you, anything that
  looks broken or confusing, your Windows version and screen scale.
  Please do not send passwords or key files in reports.
