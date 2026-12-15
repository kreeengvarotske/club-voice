use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;
use std::time::Duration;

use device_query::{DeviceQuery, DeviceState, Keycode};
use eframe::egui;

use super::{Bind, BindSlot};

#[derive(Clone, Copy)]
pub struct Chord {
    key: Keycode,
    modifiers: u8,
}

impl Chord {
    pub fn from_bind(bind: Bind) -> Option<Self> {
        let name = bind.key.name();
        let key = match name {
            "Backslash" | "Pipe" => Keycode::BackSlash,
            "Period" => Keycode::Dot,
            "Quote" => Keycode::Apostrophe,
            "Equals" | "Plus" => Keycode::Equal,
            "Backtick" => Keycode::Grave,
            "Colon" => Keycode::Semicolon,
            "OpenBracket" | "OpenCurlyBracket" => Keycode::LeftBracket,
            "CloseBracket" | "CloseCurlyBracket" => Keycode::RightBracket,
            "Questionmark" => Keycode::Slash,
            "Exclamationmark" => Keycode::Key1,
            digit if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() => {
                Keycode::from_str(&format!("Key{digit}")).ok()?
            }
            _ => Keycode::from_str(name).ok()?,
        };
        Some(Self {
            key,
            modifiers: mod_bits(
                bind.mods.ctrl || bind.mods.command,
                bind.mods.alt,
                bind.mods.shift,
            ),
        })
    }

    fn down(self, pressed: &[Keycode], modifiers: u8) -> bool {
        self.modifiers == modifiers && pressed.contains(&self.key)
    }
}

fn mod_bits(ctrl: bool, alt: bool, shift: bool) -> u8 {
    u8::from(ctrl) | (u8::from(alt) << 1) | (u8::from(shift) << 2)
}

fn pressed_bindings(bindings: &[Option<Chord>; BindSlot::ALL.len()], keys: &[Keycode]) -> u8 {
    use Keycode::*;
    let either = |left, right| keys.contains(&left) || keys.contains(&right);
    if either(LMeta, RMeta) {
        return 0;
    }
    let modifiers = mod_bits(
        either(LControl, RControl),
        either(LAlt, RAlt),
        either(LShift, RShift),
    );
    bindings.iter().enumerate().fold(0, |mask, (index, chord)| {
        mask | (u8::from(chord.is_some_and(|chord| chord.down(keys, modifiers))) << index)
    })
}

fn new_presses(
    bindings: &[Option<Chord>; BindSlot::ALL.len()],
    down: u8,
    previous: &[Keycode],
) -> u8 {
    bindings.iter().enumerate().fold(0, |mask, (index, chord)| {
        let bit = 1 << index;
        if down & bit != 0 && chord.is_some_and(|chord| !previous.contains(&chord.key)) {
            mask | bit
        } else {
            mask
        }
    })
}

pub struct BackgroundKeys {
    stop: Arc<AtomicBool>,
    held: Arc<AtomicU8>,
    presses: Receiver<BindSlot>,
}

// Keep separate presses in order, even when the minimized window wakes
// only once for multiple key transitions. PTT uses the latest held state.
fn queue_presses(tx: &SyncSender<BindSlot>, fresh: u8) {
    for slot in BindSlot::ALL {
        if slot != BindSlot::PushToTalk && fresh & (1 << slot as u8) != 0 {
            let _ = tx.try_send(slot);
        }
    }
}

impl BackgroundKeys {
    #[cfg(test)]
    pub fn from_presses(slots: &[BindSlot]) -> Self {
        let (tx, presses) = mpsc::sync_channel(slots.len());
        for &slot in slots {
            tx.try_send(slot).unwrap();
        }
        Self {
            stop: Arc::default(),
            held: Arc::default(),
            presses,
        }
    }

    pub fn start(
        ctx: egui::Context,
        bindings: [Option<Bind>; BindSlot::ALL.len()],
    ) -> Option<Self> {
        let bindings = bindings.map(|bind| bind.and_then(Chord::from_bind));
        if bindings.iter().all(Option::is_none) {
            return None;
        }
        let (presses, receive) = mpsc::sync_channel(64);
        let worker = Self {
            stop: Arc::default(),
            held: Arc::default(),
            presses: receive,
        };
        let stop = worker.stop.clone();
        let held = worker.held.clone();
        thread::Builder::new()
            .name("cv-background-keys".into())
            .spawn(move || {
                let device = DeviceState::new();
                // A key already held when the window loses focus is not a new
                // toggle press. Push-to-talk still uses that key's held state.
                let mut previous = device.get_keys();
                let mut last = pressed_bindings(&bindings, &previous);
                held.store(last, Relaxed);
                if last != 0 {
                    ctx.request_repaint();
                }
                while !stop.load(Relaxed) {
                    thread::sleep(Duration::from_millis(8));
                    let current = device.get_keys();
                    let next = pressed_bindings(&bindings, &current);
                    let fresh = new_presses(&bindings, next, &previous);
                    previous = current;
                    if next != last || fresh != 0 {
                        held.store(next, Relaxed);
                        queue_presses(&presses, fresh);
                        last = next;
                        ctx.request_repaint();
                    }
                }
            })
            .ok()?;
        Some(worker)
    }

    pub fn held(&self, slot: BindSlot) -> bool {
        self.held.load(Relaxed) & (1 << slot as u8) != 0
    }

    pub fn next_press(&self) -> Option<BindSlot> {
        self.presses.try_recv().ok()
    }
}

impl Drop for BackgroundKeys {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Keycode::*;
    use egui::Key;

    #[test]
    fn minimized_window_preserves_repeated_taps_and_order() {
        let (tx, rx) = mpsc::sync_channel(8);
        let bindings = BindSlot::ALL.map(|slot| Chord::from_bind(slot.default_bind()));
        for keys in [
            &[LControl, Down][..],
            &[RControl, Down],
            &[LControl, Up],
            &[F10],
            &[F10],
            &[F8],
        ] {
            queue_presses(
                &tx,
                new_presses(&bindings, pressed_bindings(&bindings, keys), &[]),
            );
        }
        use BindSlot::*;
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [VolumeDown, VolumeDown, VolumeUp, Deafen, Deafen]
        );
    }

    #[test]
    fn background_bindings_require_exact_modifiers() {
        let bindings = [
            Chord::from_bind(Bind::plain(Key::F8)),
            Chord::from_bind(Bind::ctrl(Key::ArrowUp)),
            None,
            None,
            None,
        ];
        assert_eq!(pressed_bindings(&bindings, &[F8]), 1);
        assert_eq!(pressed_bindings(&bindings, &[Up, RControl]), 2);
        assert_eq!(pressed_bindings(&bindings, &[Up]), 0);
        assert_eq!(pressed_bindings(&bindings, &[F8, LShift]), 0);
        assert_eq!(pressed_bindings(&bindings, &[F8, LMeta]), 0);
        assert_eq!(new_presses(&bindings, 1, &[F8, LShift]), 0);
        assert_eq!(new_presses(&bindings, 2, &[RControl]), 2);
    }
}
