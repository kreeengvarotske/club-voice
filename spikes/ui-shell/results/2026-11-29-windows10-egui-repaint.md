# egui repaint diagnostics, Windows 10 (2026-11-29)

Build: commit 6d3250c, `cv-shell-egui.exe` built on the test PC with
`cargo build --release -p cv-shell-egui` (egui/eframe 0.37.0), SHA-256
EC25B9A56545C0AD25CDBC576F09F0399344615FC020F7558D965190F1864793.
Machine: Windows 10 Home 22H2, build 19045.7846 (same PC as
2026-11-28-windows10.md). Script: `tools/diag-egui-repaint.ps1`, 30 s per
mode, window minimized about 3 s after start in the minimized mode.

| Run | Input during run | Idle frames | Minimized frames | Frames between t=1 s and t=34 s |
| --- | --- | --- | --- | --- |
| 1 | mouse moved over the window | 985 | 47 | only right after input |
| 2 | nobody touched mouse or keyboard | 8 | 6 | none in either mode |

Run 2 frames are the start-up frames (first frame, theme, focus) and the
`--exit-after` close at t=35 s. No frame was logged after `ShowWindow(6)`.

In run 1 every burst of frames starts with `PointerMoved`/`MouseMoved` or
`WindowFocused`, followed by one or two egui follow-up passes
(`context.rs:579`). After the last input the window stays silent until the
exit timer (idle 21.7 s to 35 s, minimized 1.6 s to 35 s).

The shell's own cause, `main.rs` `request_repaint_after(limit - elapsed)`,
is the `--exit-after` timer. It is registered each frame but fires only at
the exit time.

Conclusion: the egui shell has no idle or minimized repaint loop on this
machine; frames follow input only. The 2026-11-28 counts (75 idle,
141 minimized per 60 s) were taken on build fef13bd and may include input
or window events during that run; that was not logged, so it is not proven.
R4 has to be checked again in the real client with network and voice,
where snapshot pushes and speaking indicators will request repaints.
