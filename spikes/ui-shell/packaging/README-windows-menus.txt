Club Voice - test interface with menus (egui), Windows x64
Source: branch BRANCH_PLACEHOLDER, commit SHA_PLACEHOLDER, spikes/ui-shell

What this is
  The Club Voice main window with its menus, built with egui. The demo
  shows FAKE data only and talks to a fake server inside the program.
  No network, no audio, the microphone is never opened. Nothing is installed.

How to run
  1. Unzip anywhere.
  2. Double-click cv-shell-egui.exe.
     Windows SmartScreen may warn because the file is unsigned:
     "More info" -> "Run anyway".
  3. The app starts empty, with no rooms and no people. Connecting to a
     real server is not in this build yet. To look around, pick a role
     under "See the demo as" and press "Open demo".
  To leave the demo: server name at the top -> "Exit demo".

What to try
  - Click or right-click a participant: volume for you, "Don't hear",
    and (as moderator or owner) Move to room and Disconnect.
  - Right-click a room or press its "..." button: Join, Join as listener,
    room management for managers and the owner.
  - Double-click a room to join it. Briefing and Team B ask for a password:
    club-voice-demo. Try a wrong one first. Team B is full on purpose.
  - Click the server name at the top: copy invite, saved servers,
    disconnect and reconnect.
  - Devices in the bottom bar: microphone, output, push to talk or voice
    activity. The device lists are fake.
  - Leave room takes you to the Lobby.
  Greyed items say why they are unavailable. Things marked
  "Not in this test build yet" are planned.

What we want to hear back
  Which menu items are unclear or in the wrong place, any wording that
  confuses, anything that looks broken, your Windows version and screen
  scale (100%, 125%...).
