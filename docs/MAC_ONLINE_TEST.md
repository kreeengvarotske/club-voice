# Club Voice on macOS

Extract the matching source ZIP and open Terminal in the extracted `club-voice-source` folder. Place the Windows host's public `club-voice.der` beside `Cargo.toml`. The host provides the server address and sends the server password separately.

On the first run, use Rust 1.99 or newer, CMake and the Xcode Command Line Tools. If the tools are already installed, proceed directly to the launcher. Build on the Mac you will use for the test.

```sh
cd ~/Downloads/club-voice-source
bash tools/join_macos_online.sh --text HOST_IP:40772
```

Use the host's LAN address on the same network. For a test across separate networks, use the public UDP endpoint or connect both devices to the same VPN and use the Windows VPN address once the operator confirms the server is listening there.

```sh
bash tools/join_macos_online.sh --text WINDOWS_VPN_IP:40773
```

Enter a display name and the server password. Wait for `READY`, then use `/say hello` to test the chat. Type `quit` and run the same command with `--voice` to test speech. Confirm microphone use only when ready to speak, and grant Terminal microphone access if macOS requests it. Say a phrase in each direction. Type `mute`, `unmute`, `deafen`, `undeafen` or `quit` as needed.

If a device fails, run `bash tools/join_macos_online.sh --check-devices` and share the displayed formats and exact error. Keep the server password out of reports. Run `bash tools/join_macos_online.sh --tone-peer` on the Mac and the operator's synthetic peer on Windows together to test the media path without a microphone.
