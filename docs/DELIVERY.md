# Delivery milestones

This is a delivery order, not a claim that features are implemented or a promise of completion dates.

| Stage | Deliverable | Completion evidence | Status |
| --- | --- | --- | --- |
| 0 | Separate product boundary and LAN-first requirements | Independent repository and explicit scope/settings/noise/measurement contract | Recorded |
| 1 | Technical plan and bounded spikes | Select and verify Windows UI, device I/O, codec, suppression, transport and persistence; define capacity/budgets and licensing | Next |
| 2 | Local server and connected clients | Two clients join real rooms, exchange a thin text/control path, reconnect and respect limits; avoid expanding chat before voice | Planned |
| 3 | First live voice path | Intentional device capture/playback, room transport, mute/deafen/PTT and clean shutdown on two clients | Planned |
| 4 | Voice quality and focused settings | Noise suppression, microphone test, device changes and validated optional processing; synthetic and permitted real-audio evidence | Planned |
| 5 | Club deployment experience | Host/start/stop UI, discovery, direct-address fallback, password admission, actionable network errors, offline portable packages | Planned |
| 6 | Internet connectivity and operator deployment | Same server on a reachable remote host, invitations/saved servers, secure admission/control/media, abuse limits and two-network voice/text/reconnect checks | QUIC voice pilot verified on loopback. Remote acceptance and remaining features pending. |
| 7 | SDK integration and comparison | Same application behavior with and without SDK, reasonable baseline, owned-process resource/latency receipts | Planned |
| 8 | Club and internet pilots, then release | Two club PCs plus independent-network clients, non-developer LAN setup, voice usability/game-impact checks, packaging/security/licenses and reproducible results | Planned |

Implement coherent vertical slices and verify each before expanding scope. Automated codec/network tests do not establish microphone quality or a two-PC deployment. A human/device acceptance check remains necessary.

The shared-runtime release is already published. Do not move its tags or mix this product's release status with the SDK's. The separate public repository is https://github.com/kreeengvarotske/club-voice . Application binaries/releases remain pending implementation and qualification.
