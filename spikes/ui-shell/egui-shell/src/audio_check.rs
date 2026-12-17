//! Headphone and echo checks from the devices menu.
//!
//! Each check runs on its own audio streams, so it works beside a call and
//! does not touch the voice engine. The headphone check plays a short tone
//! in the left ear, then the right, then both. The echo check records a few
//! seconds from the microphone and plays them back, so you hear yourself as
//! others will.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use eframe::egui;

type Result<T> = std::result::Result<T, String>;

/// How long the echo check records.
pub const ECHO_SECONDS: f32 = 3.0;
/// Tone loudness at 100% output volume: about -16 dBFS, clearly audible
/// without being harsh in a headset.
const TONE_LEVEL: f32 = 0.16;
const TONE_SECONDS: f32 = 0.7;
const GAP_SECONDS: f32 = 0.25;
const FADE_SECONDS: f32 = 0.015;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Headphones,
    Echo,
}

/// What a check is doing right now, for the label under its button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Phase {
    Starting = 0,
    Left = 1,
    Right = 2,
    Both = 3,
    Recording = 4,
    PlayingBack = 5,
    Done = 6,
}

impl Phase {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Phase::Left,
            2 => Phase::Right,
            3 => Phase::Both,
            4 => Phase::Recording,
            5 => Phase::PlayingBack,
            6 => Phase::Done,
            _ => Phase::Starting,
        }
    }
}

pub struct AudioCheck {
    kind: Kind,
    stop: Arc<AtomicBool>,
    phase: Arc<AtomicU8>,
    /// RMS of the latest microphone buffer, 0 to 32768 (echo only).
    rms: Arc<AtomicU64>,
    error: Arc<Mutex<Option<String>>>,
}

impl AudioCheck {
    /// Starts a check on a worker thread. `volume` is the app's output
    /// volume in percent, so the check sounds like a call would.
    pub fn start(
        kind: Kind,
        mic: Option<String>,
        output: Option<String>,
        volume: u8,
        mic_volume: u8,
        processing: (bool, bool),
        previous_capture: Option<thread::JoinHandle<()>>,
        ctx: egui::Context,
    ) -> Self {
        let check = Self {
            kind,
            stop: Arc::default(),
            phase: Arc::default(),
            rms: Arc::default(),
            error: Arc::default(),
        };
        let (stop, phase, rms, error) = (
            check.stop.clone(),
            check.phase.clone(),
            check.rms.clone(),
            check.error.clone(),
        );
        thread::spawn(move || {
            if let Some(worker) = previous_capture {
                let _ = worker.join();
            }
            if stop.load(Relaxed) {
                return;
            }
            let gain = f32::from(volume.min(100)) / 100.0;
            let mic_gain = f32::from(mic_volume) / 100.0;
            let result = match kind {
                Kind::Headphones => play_tones(output.as_deref(), gain, &stop, &phase, &ctx),
                Kind::Echo => echo(
                    mic.as_deref(),
                    output.as_deref(),
                    (gain, mic_gain),
                    processing,
                    &stop,
                    &phase,
                    &rms,
                    &ctx,
                ),
            };
            if let Err(e) = result {
                *error.lock().unwrap_or_else(|p| p.into_inner()) = Some(e);
            }
            phase.store(Phase::Done as u8, Relaxed);
            ctx.request_repaint();
        });
        check
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn phase(&self) -> Phase {
        Phase::from_u8(self.phase.load(Relaxed))
    }

    pub fn finished(&self) -> bool {
        self.phase() == Phase::Done
    }

    pub fn rms(&self) -> u64 {
        self.rms.load(Relaxed)
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

impl Drop for AudioCheck {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

#[derive(Clone, Copy)]
pub enum Cue {
    Connected,
    Disconnected,
    RoomJoined,
    SomeoneJoined,
    MicOn,
    MicOff,
    SoundOn,
    SoundOff,
}

impl Cue {
    fn frequencies(self) -> [f32; 2] {
        match self {
            Self::Connected => [511.0, 763.0],
            Self::Disconnected => [763.0, 511.0],
            Self::RoomJoined => [587.0, 880.0],
            Self::SomeoneJoined => [698.0, 784.0],
            Self::MicOn => [440.0, 587.0],
            Self::MicOff => [587.0, 440.0],
            Self::SoundOn => [330.0, 659.0],
            Self::SoundOff => [659.0, 330.0],
        }
    }
}

pub struct ConnectionSound(Arc<AtomicBool>);

impl ConnectionSound {
    pub fn play(output: Option<String>, volume: u8, cue: Cue) -> Option<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let running = stop.clone();
        thread::Builder::new()
            .name("cv-connection-sound".into())
            .spawn(move || {
                let _ = play(output.as_deref(), &running, move |rate| {
                    let mut index = 0;
                    Box::new(move || {
                        let sample = cue_sample(index, rate, cue)?;
                        index += 1;
                        let level = sample * TONE_LEVEL * f32::from(volume) / 100.0;
                        Some([level; 2])
                    })
                });
            })
            .ok()?;
        Some(Self(stop))
    }
}

impl Drop for ConnectionSound {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

fn cue_sample(index: u32, rate: u32, cue: Cue) -> Option<f32> {
    let time = index as f32 / rate as f32;
    let (offset, duration, note) = if time < 0.085 {
        (time, 0.085, 0)
    } else if time < 0.11 {
        return Some(0.0);
    } else if time < 0.24 {
        (time - 0.11, 0.13, 1)
    } else {
        return None;
    };
    let envelope = (offset / 0.012).min(1.0) * ((duration - offset) / 0.022).clamp(0.0, 1.0);
    let frequency = cue.frequencies()[note];
    Some((std::f32::consts::TAU * frequency * offset).sin() * envelope)
}

// ---- sound sources ------------------------------------------------------

/// Left, right, then both ears, with short gaps. Pure, so it is tested
/// without a sound card.
pub struct ToneSequence {
    rate: f32,
    n: u64,
    tone: u64,
    gap: u64,
    gain: f32,
}

impl ToneSequence {
    pub fn new(rate: u32, gain: f32) -> Self {
        let rate = rate.max(1) as f32;
        Self {
            rate,
            n: 0,
            tone: (TONE_SECONDS * rate) as u64,
            gap: (GAP_SECONDS * rate) as u64,
            gain: gain.clamp(0.0, 1.0),
        }
    }

    pub fn len(&self) -> u64 {
        3 * self.tone + 2 * self.gap
    }

    /// The next stereo frame and the part it belongs to; `None` at the end.
    pub fn next_frame(&mut self) -> Option<([f32; 2], Phase)> {
        let n = self.n;
        if n >= self.len() {
            return None;
        }
        self.n += 1;
        let slot = self.tone + self.gap;
        let (part, at) = ((n / slot) as u8, n % slot);
        let phase = Phase::from_u8(part + 1);
        if at >= self.tone {
            return Some(([0.0; 2], phase));
        }
        let t = at as f32 / self.rate;
        let fade_len = FADE_SECONDS * self.rate;
        let fade = (at as f32 / fade_len)
            .min((self.tone - at) as f32 / fade_len)
            .min(1.0);
        let level = TONE_LEVEL * self.gain * fade;
        let tau = std::f32::consts::TAU;
        let s = match phase {
            // Two notes for "both", so it is easy to tell apart.
            Phase::Both => level * 0.5 * ((tau * 523.25 * t).sin() + (tau * 659.25 * t).sin()),
            _ => level * (tau * 523.25 * t).sin(),
        };
        let frame = match phase {
            Phase::Left => [s, 0.0],
            Phase::Right => [0.0, s],
            _ => [s, s],
        };
        Some((frame, phase))
    }
}

/// Mic volume on a recording, clipped like the voice engine clips.
pub fn apply_gain(samples: &mut [f32], gain: f32) {
    for s in samples {
        *s = (*s * gain).clamp(-1.0, 1.0);
    }
}

/// Linear resampling of a mono recording to the output rate.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if input.is_empty() || from == 0 || to == 0 {
        return Vec::new();
    }
    if from == to {
        return input.to_vec();
    }
    let step = f64::from(from) / f64::from(to);
    let len = ((input.len() as f64) / step).floor() as usize;
    (0..len)
        .map(|i| {
            let x = i as f64 * step;
            let j = x as usize;
            let frac = (x - j as f64) as f32;
            let a = input[j.min(input.len() - 1)];
            let b = input[(j + 1).min(input.len() - 1)];
            a + (b - a) * frac
        })
        .collect()
}

/// Writes a stereo frame into a device frame: left and right go to the
/// first two channels; a mono device gets the mix; extra channels stay quiet.
pub fn write_frame<T: Sample + FromSample<f32>>(out: &mut [T], [l, r]: [f32; 2]) {
    match out.len() {
        0 => {}
        1 => out[0] = T::from_sample((l + r) * 0.5),
        _ => {
            out[0] = T::from_sample(l);
            out[1] = T::from_sample(r);
            for x in &mut out[2..] {
                *x = T::EQUILIBRIUM;
            }
        }
    }
}

// ---- devices ------------------------------------------------------------

/// Finds a device the same way the v5 voice engine does: a menu entry with
/// `  [id=...]`, a plain name, or the system default.
fn device(input: bool, selected: Option<&str>) -> Result<cpal::Device> {
    let host = cpal::default_host();
    let err = |e: cpal::Error| e.to_string();
    let found = match selected {
        Some(sel) => {
            if let Some((_, text)) = sel.rsplit_once("  [id=")
                && let Some(text) = text.strip_suffix(']')
            {
                let id = text.parse::<cpal::DeviceId>().map_err(|e| e.to_string())?;
                host.device_by_id(&id)
            } else if input {
                host.input_devices()
                    .map_err(err)?
                    .find(|d| d.to_string() == sel)
            } else {
                host.output_devices()
                    .map_err(err)?
                    .find(|d| d.to_string() == sel)
            }
        }
        None if input => host.default_input_device(),
        None => host.default_output_device(),
    };
    found.ok_or_else(|| "the selected audio device is unavailable".to_string())
}

/// Plays `source` until it ends or `stop` is set.
fn play(
    output: Option<&str>,
    stop: &AtomicBool,
    make: impl FnOnce(u32) -> Box<dyn FnMut() -> Option<[f32; 2]> + Send>,
) -> Result<()> {
    let dev = device(false, output)?;
    let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
    let source = make(cfg.sample_rate());
    let ended = Arc::new(AtomicBool::new(false));
    let (fail_tx, fail_rx) = mpsc::sync_channel::<String>(1);
    macro_rules! build {
        ($t:ty) => {
            build_output::<$t>(&dev, &cfg, source, ended.clone(), fail_tx)
        };
    }
    let stream = match cfg.sample_format() {
        SampleFormat::F32 => build!(f32),
        SampleFormat::I16 => build!(i16),
        SampleFormat::U16 => build!(u16),
        SampleFormat::I32 => build!(i32),
        f => return Err(format!("unsupported output format {f}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(8);
    while !ended.load(Relaxed) && !stop.load(Relaxed) {
        if Instant::now() >= deadline {
            return Err("audio output did not finish in time".into());
        }
        if let Ok(e) = fail_rx.recv_timeout(Duration::from_millis(20)) {
            return Err(e);
        }
    }
    if !stop.load(Relaxed) {
        // Let the device play out what is already queued.
        if let Ok(error) = fail_rx.recv_timeout(Duration::from_millis(200)) {
            return Err(error);
        }
    }
    Ok(())
}

fn report_audio_error(fail: &mpsc::SyncSender<String>, error: cpal::Error) {
    if !club_voice_client::headset::is_recoverable_stream_error(&error) {
        let _ = fail.try_send(error.to_string());
    }
}

fn build_output<T: SizedSample + FromSample<f32>>(
    dev: &cpal::Device,
    cfg: &cpal::SupportedStreamConfig,
    mut source: Box<dyn FnMut() -> Option<[f32; 2]> + Send>,
    ended: Arc<AtomicBool>,
    fail: mpsc::SyncSender<String>,
) -> Result<cpal::Stream> {
    let channels = usize::from(cfg.channels()).max(1);
    dev.build_output_stream::<T, _, _>(
        cfg.config(),
        move |data: &mut [T], _| {
            for frame in data.chunks_mut(channels) {
                match source() {
                    Some(f) => write_frame(frame, f),
                    None => {
                        ended.store(true, Relaxed);
                        frame.fill(T::EQUILIBRIUM);
                    }
                }
            }
        },
        move |error| report_audio_error(&fail, error),
        None,
    )
    .map_err(|e| e.to_string())
}

fn play_tones(
    output: Option<&str>,
    gain: f32,
    stop: &AtomicBool,
    phase: &Arc<AtomicU8>,
    ctx: &egui::Context,
) -> Result<()> {
    let phase = phase.clone();
    let ctx = ctx.clone();
    play(output, stop, move |rate| {
        let mut tones = ToneSequence::new(rate, gain);
        Box::new(move || {
            let (frame, p) = tones.next_frame()?;
            if phase.swap(p as u8, Relaxed) != p as u8 {
                ctx.request_repaint();
            }
            Some(frame)
        })
    })
}

fn echo(
    mic: Option<&str>,
    output: Option<&str>,
    (gain, mic_gain): (f32, f32),
    (denoise, auto_gain): (bool, bool),
    stop: &AtomicBool,
    phase: &AtomicU8,
    rms: &Arc<AtomicU64>,
    ctx: &egui::Context,
) -> Result<()> {
    phase.store(Phase::Recording as u8, Relaxed);
    ctx.request_repaint();
    let (mut recording, rate) = record(mic, stop, rms, ctx)?;
    apply_gain(&mut recording, mic_gain);
    rms.store(0, Relaxed);
    if stop.load(Relaxed) {
        return Ok(());
    }
    let rate = if denoise || auto_gain {
        recording = resample(&recording, rate, 48_000);
        club_voice_client::headset::process_voice_preview(&mut recording, denoise, auto_gain);
        48_000
    } else {
        rate
    };
    phase.store(Phase::PlayingBack as u8, Relaxed);
    ctx.request_repaint();
    play(output, stop, move |out_rate| {
        let mut samples = resample(&recording, rate, out_rate).into_iter();
        Box::new(move || samples.next().map(|s| [s * gain; 2]))
    })
}

/// Records `ECHO_SECONDS` of mono audio; returns the samples and their rate.
fn record(
    mic: Option<&str>,
    stop: &AtomicBool,
    rms: &Arc<AtomicU64>,
    ctx: &egui::Context,
) -> Result<(Vec<f32>, u32)> {
    let dev = device(true, mic)?;
    let cfg = dev.default_input_config().map_err(|e| e.to_string())?;
    let rate = cfg.sample_rate();
    let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(256);
    let (fail_tx, fail_rx) = mpsc::sync_channel::<String>(1);
    macro_rules! build {
        ($t:ty) => {
            build_input::<$t>(&dev, &cfg, tx, rms.clone(), fail_tx)
        };
    }
    let stream = match cfg.sample_format() {
        SampleFormat::F32 => build!(f32),
        SampleFormat::I16 => build!(i16),
        SampleFormat::U16 => build!(u16),
        SampleFormat::I32 => build!(i32),
        f => return Err(format!("unsupported microphone format {f}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    let want = (ECHO_SECONDS * rate as f32) as usize;
    let mut out = Vec::with_capacity(want);
    let end = Instant::now() + Duration::from_secs_f32(ECHO_SECONDS + 2.0);
    while out.len() < want && !stop.load(Relaxed) && Instant::now() < end {
        if let Ok(e) = fail_rx.try_recv() {
            return Err(e);
        }
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(50)) {
            out.extend(chunk);
            ctx.request_repaint();
        }
    }
    drop(stream);
    if !stop.load(Relaxed) {
        if let Ok(error) = fail_rx.try_recv() {
            return Err(error);
        }
        if out.is_empty() {
            return Err("the microphone sent no sound".to_string());
        }
    }
    out.truncate(want);
    Ok((out, rate))
}

fn build_input<T: SizedSample>(
    dev: &cpal::Device,
    cfg: &cpal::SupportedStreamConfig,
    tx: mpsc::SyncSender<Vec<f32>>,
    rms: Arc<AtomicU64>,
    fail: mpsc::SyncSender<String>,
) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let channels = usize::from(cfg.channels()).max(1);
    dev.build_input_stream::<T, _, _>(
        cfg.config(),
        move |data: &[T], _| {
            let mono: Vec<f32> = data
                .chunks(channels)
                .map(|f| f.iter().map(|&s| f32::from_sample(s)).sum::<f32>() / f.len() as f32)
                .collect();
            let energy: f32 = mono.iter().map(|sample| sample * sample).sum();
            let level = (energy / mono.len().max(1) as f32).sqrt().min(1.0);
            rms.store((level * 32_768.0) as u64, Relaxed);
            let _ = tx.try_send(mono);
        },
        move |error| report_audio_error(&fail, error),
        None,
    )
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hardware check. Both the recording and playback stay on this PC.
    #[test]
    #[ignore]
    fn echo_uses_current_windows_audio_devices() {
        let settings = crate::settings::Settings::load();
        let devices = club_voice_client::devices::enumerate().unwrap();
        let mic = crate::selected_endpoint(
            &settings.mic_device,
            &devices.inputs,
            &devices.default_input,
        );
        let output = crate::selected_endpoint(
            &settings.output_device,
            &devices.outputs,
            &devices.default_output,
        );
        let context = egui::Context::default();
        let stop = AtomicBool::new(false);
        let phase = AtomicU8::new(0);
        let rms = Arc::new(AtomicU64::new(0));
        let result = echo(
            mic.as_deref(),
            output.as_deref(),
            (0.25, 1.0),
            (true, true),
            &stop,
            &phase,
            &rms,
            &context,
        );
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(Phase::from_u8(phase.load(Relaxed)), Phase::PlayingBack);
        let output_name = device(false, output.as_deref()).unwrap().to_string();
        eprintln!("Microphone recording and playback completed on {output_name}");
    }

    #[cfg(windows)]
    #[test]
    fn wasapi_discontinuity_does_not_cancel_checks() {
        let (send, receive) = mpsc::sync_channel(1);
        report_audio_error(&send, cpal::ErrorKind::Xrun.into());
        assert!(receive.try_recv().is_err());
        let lost: cpal::Error = cpal::ErrorKind::DeviceNotAvailable.into();
        let explanation = lost.to_string();
        report_audio_error(&send, lost);
        assert_eq!(receive.try_recv().unwrap(), explanation);
    }

    #[test]
    fn tones_go_left_then_right_then_both() {
        let mut t = ToneSequence::new(48_000, 1.0);
        let len = t.len();
        let mut seen = Vec::new();
        let (mut left_only, mut right_only, mut both) = (0.0f32, 0.0f32, 0.0f32);
        let mut count = 0;
        while let Some(([l, r], p)) = t.next_frame() {
            count += 1;
            if seen.last() != Some(&p) {
                seen.push(p);
            }
            match p {
                Phase::Left => {
                    assert_eq!(r, 0.0);
                    left_only = left_only.max(l.abs());
                }
                Phase::Right => {
                    assert_eq!(l, 0.0);
                    right_only = right_only.max(r.abs());
                }
                Phase::Both => {
                    assert_eq!(l, r);
                    both = both.max(l.abs());
                }
                _ => panic!("unexpected phase {p:?}"),
            }
            assert!(l.abs() <= TONE_LEVEL && r.abs() <= TONE_LEVEL);
        }
        assert_eq!(count, len);
        assert_eq!(seen, [Phase::Left, Phase::Right, Phase::Both]);
        assert!(left_only > 0.1 && right_only > 0.1 && both > 0.1);
        assert!(t.next_frame().is_none());
    }

    #[test]
    fn tones_fade_in_and_follow_volume() {
        let mut t = ToneSequence::new(48_000, 1.0);
        let ([first, _], _) = t.next_frame().unwrap();
        assert_eq!(first, 0.0, "starts silent, no click");
        let mut quiet = ToneSequence::new(48_000, 0.0);
        while let Some((f, _)) = quiet.next_frame() {
            assert_eq!(f, [0.0, 0.0]);
        }
    }

    #[test]
    fn mic_gain_scales_and_clips() {
        let mut s = [0.1, -0.3, 0.8];
        apply_gain(&mut s, 2.0);
        assert_eq!(s, [0.2, -0.6, 1.0]);
        apply_gain(&mut s, 0.0);
        assert_eq!(s, [0.0, -0.0, 0.0]);
    }

    #[test]
    fn resample_keeps_duration() {
        let one_second: Vec<f32> = (0..44_100).map(|i| (i as f32 * 0.01).sin()).collect();
        let out = resample(&one_second, 44_100, 48_000);
        assert!((out.len() as i64 - 48_000).abs() <= 1);
        assert_eq!(resample(&one_second, 48_000, 48_000).len(), 44_100);
        assert!(resample(&[], 48_000, 44_100).is_empty());
        assert!(out.iter().all(|s| s.abs() <= 1.0));
    }

    #[test]
    fn frames_map_to_device_channels() {
        let mut mono = [0.0f32];
        write_frame(&mut mono, [0.4, 0.0]);
        assert_eq!(mono, [0.2]);
        let mut surround = [9.0f32; 6];
        write_frame(&mut surround, [0.4, -0.4]);
        assert_eq!(surround, [0.4, -0.4, 0.0, 0.0, 0.0, 0.0]);
        let mut ints = [0i16; 2];
        write_frame(&mut ints, [0.5, 0.0]);
        assert!(ints[0] > 16_000 && ints[1] == 0);
    }
}

#[cfg(test)]
#[test]
fn connection_sounds_have_distinct_cues_and_fade_to_silence() {
    let rate = 48_000;
    assert_eq!(cue_sample(0, rate, Cue::Connected), Some(0.0));
    assert_ne!(
        cue_sample(200, rate, Cue::Connected),
        cue_sample(200, rate, Cue::Disconnected)
    );
    assert_eq!(cue_sample(4800, rate, Cue::Connected), Some(0.0));
    assert_eq!(cue_sample(11520, rate, Cue::Connected), None);
    assert_eq!(cue_sample(11520, rate, Cue::Disconnected), None);
}
