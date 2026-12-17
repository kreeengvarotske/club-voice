//! Developer-only, two-seat loopback headset probe. Input/output at 48 kHz.
use club_voice_protocol::media::{
    HEADER, Header, MAX_DATAGRAM, MAX_PAYLOAD, ONLINE_MAX_OPUS_BYTES, ROOM_VOICE_LIMIT,
};
#[path = "headset/group.rs"]
mod group;
use cpal::{
    FromSample, Sample, SampleFormat, SizedSample, StreamConfig, SupportedStreamConfig,
    SupportedStreamConfigRange,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use opus_roundtrip_spike::{Config, FrameDecoder, FrameEncoder};
use std::{
    env,
    error::Error,
    io::{self, Write},
    net::{Ipv4Addr, SocketAddrV4, UdpSocket},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
const N: usize = 960;
const MAX_AGE: Duration = Duration::from_millis(80);
const HEARTBEAT: Duration = Duration::from_secs(5);
const RECEIVE_POLL: Duration = Duration::from_millis(100);
const PLAYBACK_BATCHES: usize = 2;
const ACTIVATION_HOLD_FRAMES: u8 = 8;
type Frame = (Instant, [i16; N]);
type PlaybackFrame = (u64, Frame);

struct PlaybackBatch {
    first: PlaybackFrame,
    second: Option<PlaybackFrame>,
}

impl PlaybackBatch {
    fn one(stream: u64, frame: Frame) -> Self {
        Self {
            first: (stream, frame),
            second: None,
        }
    }

    fn recovered(stream: u64, concealed: Frame, current: Frame) -> Self {
        Self {
            first: (stream, concealed),
            second: Some((stream, current)),
        }
    }
}

#[derive(Default)]
struct State {
    running: AtomicBool,
    muted: AtomicBool,
    activation_floor: AtomicU64,
    microphone_gain_delta: AtomicI64,
    noise_suppression: AtomicBool,
    auto_gain: AtomicBool,
    mute_epoch: AtomicU64,
    deafened: AtomicBool,
    peer_attenuation: AtomicU64,
    meter_enabled: AtomicBool,
    microphone_peak: AtomicU64,
    microphone_mean_square: AtomicU64,
    received_peak: AtomicU64,
    dropped_capture: AtomicU64,
    dropped_playback: AtomicU64,
    playback_queue_full: AtomicU64,
    underrun_samples: AtomicU64,
    concealed: AtomicU64,
    plc_rendered_samples: AtomicU64,
    sent: AtomicU64,
    received: AtomicU64,
    rendered_real_frames: AtomicU64,
    device_xruns: AtomicU64,
    remote_stream: AtomicU64,
    group_epoch: AtomicU64,
    participant_levels: [AtomicU64; ROOM_VOICE_LIMIT],
    remote_speech: std::sync::Mutex<[Option<RemoteSpeech>; ROOM_VOICE_LIMIT]>,
    streams_heard: AtomicU64,
}

#[derive(Clone, Copy)]
struct RemoteSpeech {
    member: u64,
    epoch: u64,
    at: Instant,
}

impl State {
    fn participant_level(&self, member: u64) -> i32 {
        self.participant_levels
            .iter()
            .find_map(|setting| {
                let entry = setting.load(Relaxed);
                (entry >> 8 == member).then_some((entry & 0xff) as i32)
            })
            .unwrap_or(100)
    }

    fn participant_gain(&self, member: u64) -> i32 {
        self.participant_level(member) * (100 - self.peer_attenuation.load(Relaxed) as i32) / 100
    }
}

fn config(
    formats: impl Iterator<Item = SupportedStreamConfigRange>,
) -> Result<SupportedStreamConfig> {
    formats
        .filter(|f| {
            f.channels() > 0
                && matches!(
                    f.sample_format(),
                    SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
                )
        })
        .filter_map(|f| f.try_with_sample_rate(48_000))
        .min_by_key(|f| f.sample_format() != SampleFormat::F32)
        .ok_or_else(|| "device needs a 48 kHz f32, i16 or u16 shared-mode format".into())
}

fn capture<T: Sample>(channels: usize, tx: SyncSender<Frame>, state: Arc<State>) -> impl FnMut(&[T])
where
    f32: FromSample<T>,
{
    let mut frame = [0; N];
    let mut pos = 0;
    let mut activation_hold = 0;
    let mut was_muted = false;
    move |mut samples| {
        let muted = state.muted.load(Relaxed);
        let metering = state.meter_enabled.load(Relaxed);
        if muted != was_muted {
            pos = 0;
            activation_hold = 0;
            was_muted = muted;
        }
        if muted && !metering {
            return;
        }
        let gain = (100 + state.microphone_gain_delta.load(Relaxed)) as f32 / 100.0;
        while samples.len() >= channels {
            let count = (N - pos).min(samples.len() / channels);
            let (block, remaining) = samples.split_at(count * channels);
            let output = &mut frame[pos..pos + count];
            if channels == 1 {
                for (target, sample) in output.iter_mut().zip(block) {
                    *target = (sample.to_sample::<f32>() * gain * 32767.0) as i16;
                }
            } else {
                for (target, sample) in output.iter_mut().zip(block.chunks_exact(channels)) {
                    let mono = sample
                        .iter()
                        .map(|sample| sample.to_sample::<f32>())
                        .sum::<f32>();
                    *target = (mono / channels as f32 * gain * 32767.0) as i16;
                }
            }
            pos += count;
            samples = remaining;
            if pos == N {
                update_peak(&state, &state.microphone_peak, &frame);
                let floor = state.activation_floor.load(Relaxed);
                let energy = if floor != 0 || metering {
                    frame
                        .iter()
                        .map(|&sample| u64::from(i32::from(sample).unsigned_abs().pow(2)))
                        .sum::<u64>()
                } else {
                    0
                };
                if metering {
                    state
                        .microphone_mean_square
                        .fetch_max(energy / N as u64, Relaxed);
                }
                let active = if muted {
                    false
                } else if floor == 0 {
                    activation_hold = 0;
                    true
                } else {
                    if energy >= floor * floor * N as u64 {
                        activation_hold = ACTIVATION_HOLD_FRAMES;
                        true
                    } else if activation_hold > 0 {
                        activation_hold -= 1;
                        true
                    } else {
                        false
                    }
                };
                if active
                    && !state.muted.load(Relaxed)
                    && tx.try_send((Instant::now(), frame)).is_err()
                {
                    state.dropped_capture.fetch_add(1, Relaxed);
                }
                pos = 0;
            }
        }
    }
}

fn update_peak(state: &State, meter: &AtomicU64, frame: &[i16]) {
    if state.meter_enabled.load(Relaxed)
        && let Some(peak) = frame
            .iter()
            .map(|sample| u64::from(sample.unsigned_abs()))
            .max()
    {
        meter.fetch_max(peak, Relaxed);
    }
}

#[cfg(test)]
fn playback<T: Sample + FromSample<i16>>(
    channels: usize,
    rx: Receiver<PlaybackBatch>,
    state: Arc<State>,
) -> impl FnMut(&mut [T]) {
    playback_with_observer(channels, rx, state, |_| {})
}

fn playback_with_observer<T: Sample + FromSample<i16>>(
    channels: usize,
    rx: Receiver<PlaybackBatch>,
    state: Arc<State>,
    mut on_real_frame: impl FnMut(Duration),
) -> impl FnMut(&mut [T]) {
    let mut current = None;
    let mut pending = None;
    let mut pos = 0;
    let mut silent_samples = 0;
    move |samples| {
        let now = Instant::now();
        let active = state.remote_stream.load(Relaxed);
        let gain = 100 - state.peer_attenuation.load(Relaxed) as i32;
        if state.deafened.load(Relaxed) {
            samples.fill(T::EQUILIBRIUM);
            current = None;
            pending = None;
            silent_samples = 0;
            while rx.try_recv().is_ok() {}
            return;
        }
        let aligned_len = samples.len() - samples.len() % channels;
        let (mut output, remainder) = samples.split_at_mut(aligned_len);
        remainder.fill(T::EQUILIBRIUM);
        while !output.is_empty() {
            while current.as_ref().is_none_or(|(id, (at, _)): &(u64, Frame)| {
                *id < active || now.saturating_duration_since(*at) > MAX_AGE
            }) {
                if current.take().is_some() {
                    state.dropped_playback.fetch_add(1, Relaxed);
                }
                current = pending.take().or_else(|| {
                    rx.try_recv().ok().map(|batch| {
                        pending = batch.second;
                        batch.first
                    })
                });
                pos = 0;
                if current.is_none() {
                    // Count mono sample periods, independent of output channel count.
                    let missing = output.len() / channels;
                    silent_samples = (silent_samples + missing.min(N)).min(N);
                    state.underrun_samples.fetch_add(missing as u64, Relaxed);
                    output.fill(T::EQUILIBRIUM);
                    return;
                }
            }
            if pos == 0 && pending.is_some() {
                // Those output periods already passed as silence during the gap.
                pos = std::mem::take(&mut silent_samples);
                if pos == N {
                    current = None;
                    continue;
                }
            }
            silent_samples = 0;
            let (_, (at, pcm)) = current.as_ref().unwrap();
            // A pending second frame marks the first one as synthetic PLC.
            if pos == 0 && pending.is_none() {
                on_real_frame(now.saturating_duration_since(*at));
            }
            let count = (N - pos).min(output.len() / channels);
            if pending.is_some() {
                state.plc_rendered_samples.fetch_add(count as u64, Relaxed);
            }
            let (block, rest) = output.split_at_mut(count * channels);
            for (channels_out, sample) in
                block.chunks_exact_mut(channels).zip(&pcm[pos..pos + count])
            {
                let sample = if gain == 100 {
                    *sample
                } else {
                    (i32::from(*sample) * gain / 100) as i16
                };
                channels_out.fill(T::from_sample(sample));
            }
            output = rest;
            pos += count;
            if pos == N {
                current = None;
            }
        }
    }
}

trait VoiceTransport: Sync {
    fn send(&self, packet: &[u8]) -> io::Result<usize>;
    fn receive(&self, packet: &mut [u8]) -> io::Result<usize>;
    fn prepare_receive(&self) -> io::Result<()>;
    fn same_host_clock(&self) -> io::Result<bool>;
    fn group_voice(&self) -> bool {
        false
    }
}

impl VoiceTransport for UdpSocket {
    fn send(&self, packet: &[u8]) -> io::Result<usize> {
        UdpSocket::send(self, packet)
    }

    fn receive(&self, packet: &mut [u8]) -> io::Result<usize> {
        self.recv(packet)
    }

    fn prepare_receive(&self) -> io::Result<()> {
        self.set_read_timeout(Some(RECEIVE_POLL))
    }

    fn same_host_clock(&self) -> io::Result<bool> {
        Ok(self.peer_addr()?.ip().is_loopback())
    }
}

#[cfg(feature = "online")]
impl VoiceTransport for crate::online::OnlineConnection {
    fn group_voice(&self) -> bool {
        true
    }
    fn send(&self, packet: &[u8]) -> io::Result<usize> {
        Self::send(self, packet)
    }

    fn receive(&self, packet: &mut [u8]) -> io::Result<usize> {
        Self::receive(self, packet)
    }

    fn prepare_receive(&self) -> io::Result<()> {
        Ok(())
    }

    fn same_host_clock(&self) -> io::Result<bool> {
        Ok(Self::same_host_clock(self))
    }
}

#[derive(Default)]
struct SpeechProcessor {
    filter: Option<Box<nnnoiseless::DenoiseState<'static>>>,
    attenuation: f32,
    gain: Option<f32>,
    last_frame: Option<Instant>,
    epoch: u64,
}

impl SpeechProcessor {
    fn process(&mut self, pcm: &mut [i16; N], state: &State, at: Instant) {
        let epoch = state.mute_epoch.load(Relaxed);
        if self.epoch != epoch
            || self
                .last_frame
                .is_some_and(|last| at.saturating_duration_since(last) > MAX_AGE)
        {
            self.filter = None;
            self.attenuation = 0.0;
            self.gain = None;
        }
        self.epoch = epoch;
        self.last_frame = Some(at);
        if state.noise_suppression.load(Relaxed) {
            let filter = self
                .filter
                .get_or_insert_with(nnnoiseless::DenoiseState::new);
            const BLOCK: usize = nnnoiseless::DenoiseState::FRAME_SIZE;
            for samples in pcm.chunks_exact_mut(BLOCK) {
                let input: [f32; BLOCK] = std::array::from_fn(|i| f32::from(samples[i]));
                let mut output = [0.0; BLOCK];
                let speech = filter.process_frame(&mut output, &input);
                // Open quickly for speech, fade down over pauses. Keep some room
                // tone to avoid chopping soft consonants at the word boundaries.
                let openness = ((speech - 0.18) / 0.42).clamp(0.0, 1.0);
                let target = 0.85 * (1.0 - openness);
                let speed = if target < self.attenuation {
                    0.95
                } else {
                    0.10
                };
                let step = (target - self.attenuation) * speed / BLOCK as f32;
                for (dest, sample) in samples.iter_mut().zip(output) {
                    self.attenuation += step;
                    *dest = (sample * (1.0 - self.attenuation)) as i16;
                }
            }
        } else {
            self.filter = None;
            self.attenuation = 0.0;
        }
        if state.auto_gain.load(Relaxed) {
            let gain = self.gain.get_or_insert(1.0);
            let peak = pcm.iter().map(|x| x.unsigned_abs()).max().unwrap_or(0) as f32;
            // Do not amplify silence. Attenuate peaks immediately and recover gradually.
            let target = if peak < 600.0 || self.attenuation > 0.35 {
                1.0
            } else {
                (16_000.0 / peak).min(2.0)
            };
            *gain += (target - *gain) * if target < *gain { 0.35 } else { 0.025 };
            *gain = gain.min(31_000.0 / peak.max(1.0));
            for sample in pcm {
                *sample = (f32::from(*sample) * *gain) as i16;
            }
        } else {
            self.gain = None;
        }
    }
}

/// Apply the same voice processing to a local 48 kHz mono microphone check.
pub fn process_voice_preview(samples: &mut [f32], denoise: bool, auto_gain: bool) {
    let state = State::default();
    state.noise_suppression.store(denoise, Relaxed);
    state.auto_gain.store(auto_gain, Relaxed);
    let mut processor = SpeechProcessor::default();
    let now = Instant::now();
    for block in samples.chunks_mut(N) {
        let mut frame = [0; N];
        for (src, dst) in block.iter().zip(&mut frame) {
            *dst = (src * 32767.0) as i16;
        }
        processor.process(&mut frame, &state, now);
        for (src, dst) in frame.iter().zip(block) {
            *dst = f32::from(*src) / 32767.0;
        }
    }
}

fn transmit(
    socket: &impl VoiceTransport,
    rx: Receiver<Frame>,
    state: &State,
    stream: u64,
) -> Result<()> {
    let mut encoder = FrameEncoder::new(&Config::default())?;
    let mut packet = [0; MAX_DATAGRAM];
    let max_payload = if socket.group_voice() {
        ONLINE_MAX_OPUS_BYTES
    } else {
        MAX_PAYLOAD
    };
    let mut seq = 0u32;
    let mut processor = SpeechProcessor::default();
    let mut heartbeat = Instant::now();
    while state.running.load(Relaxed) {
        let elapsed = heartbeat.elapsed();
        let wait = if elapsed >= HEARTBEAT {
            socket.send(&club_voice_protocol::media::SessionCommand::Ping.packet(stream))?;
            heartbeat = Instant::now();
            HEARTBEAT
        } else {
            HEARTBEAT - elapsed
        };
        match rx.recv_timeout(wait) {
            Ok(_) if !state.running.load(Relaxed) => break,
            Ok((at, mut pcm)) if at.elapsed() <= MAX_AGE && !state.muted.load(Relaxed) => {
                processor.process(&mut pcm, state, at);
                if state.muted.load(Relaxed)
                    || processor.epoch != state.mute_epoch.load(Relaxed)
                    || at.elapsed() > MAX_AGE
                {
                    state.dropped_capture.fetch_add(1, Relaxed);
                    continue;
                }
                let payload = &mut packet[HEADER..HEADER + max_payload];
                let size = encoder.encode(&pcm, payload)?;
                let sent_us = SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros() as u64;
                Header {
                    stream,
                    frame_ms: 20,
                    sequence: seq,
                    sent_us,
                }
                .write(&mut packet);
                if socket.send(&packet[..HEADER + size])? > 0 {
                    state.sent.fetch_add(1, Relaxed);
                }
                seq = seq.wrapping_add(1);
            }
            Ok(_) => {
                state.dropped_capture.fetch_add(1, Relaxed);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    Ok(())
}

fn receive_with_observer(
    socket: &impl VoiceTransport,
    tx: SyncSender<PlaybackBatch>,
    state: &State,
    mut probe_drop_sequence: Option<u32>,
    mut on_received_frame: impl FnMut(Duration),
) -> Result<()> {
    let mut decoder = FrameDecoder::new(&Config::default())?;
    let same_host_clock = socket.same_host_clock()?;
    let mut packet = [0; MAX_DATAGRAM + 1];
    let mut frame = [0; N];
    let mut concealed = [0; N];
    let mut active = 0;
    let mut last_sequence = 0;
    let mut server_seen = Instant::now();
    while state.running.load(Relaxed) {
        if server_seen.elapsed() >= HEARTBEAT * 3 {
            return Err("voice server stopped responding; reconnect".into());
        }
        let len = match socket.receive(&mut packet) {
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        if &packet[..len] == b"PONG" {
            server_seen = Instant::now();
            continue;
        }
        if &packet[..len] == b"JOIN_REQUIRED" {
            return Err("server session expired; reconnect".into());
        }
        let Some((header, payload)) = Header::parse(&packet[..len]) else {
            continue;
        };
        server_seen = Instant::now();
        if header.frame_ms != 20 || state.deafened.load(Relaxed) {
            continue;
        }
        if probe_drop_sequence == Some(header.sequence) {
            probe_drop_sequence = None;
            continue;
        }
        let age = if same_host_clock {
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros();
            let Some(age) = now
                .checked_sub(header.sent_us.into())
                .filter(|age| *age <= MAX_AGE.as_micros())
            else {
                state.dropped_playback.fetch_add(1, Relaxed);
                continue;
            };
            Some(Duration::from_micros(age as u64))
        } else {
            None
        };
        let at = Instant::now() - age.unwrap_or_default();
        if header.stream == 0 {
            state.dropped_playback.fetch_add(1, Relaxed);
            continue;
        }
        let new_stream = header.stream > active;
        let distance = if new_stream {
            1
        } else if header.stream == active {
            let Some(distance) = forward_distance(header.sequence, last_sequence) else {
                state.dropped_playback.fetch_add(1, Relaxed);
                continue;
            };
            distance
        } else {
            state.dropped_playback.fetch_add(1, Relaxed);
            continue;
        };
        if new_stream {
            decoder.reset()?;
        }
        let recovered =
            match decode_after_gap(&mut decoder, distance, payload, &mut frame, &mut concealed) {
                Ok(recovered) => recovered,
                Err(_) => {
                    state.dropped_playback.fetch_add(1, Relaxed);
                    continue;
                }
            };
        if new_stream {
            active = header.stream;
            state.remote_stream.store(active, Relaxed);
            state.streams_heard.fetch_add(1, Relaxed);
        }
        update_peak(state, &state.received_peak, &frame);
        let batch = if recovered {
            state.concealed.fetch_add(1, Relaxed);
            let concealed_at = at.checked_sub(Duration::from_millis(20)).unwrap_or(at);
            PlaybackBatch::recovered(header.stream, (concealed_at, concealed), (at, frame))
        } else {
            PlaybackBatch::one(header.stream, (at, frame))
        };
        if let Err(error) = tx.try_send(batch) {
            if matches!(error, mpsc::TrySendError::Full(_)) {
                state.playback_queue_full.fetch_add(1, Relaxed);
            }
            state.dropped_playback.fetch_add(1, Relaxed);
        }
        if let Some(age) = age {
            on_received_frame(age);
        }
        state.received.fetch_add(1, Relaxed);
        last_sequence = header.sequence;
    }
    Ok(())
}

fn forward_distance(sequence: u32, previous: u32) -> Option<u32> {
    let distance = sequence.wrapping_sub(previous);
    matches!(distance, 1..=0x7fff_ffff).then_some(distance)
}

fn decode_after_gap(
    decoder: &mut FrameDecoder,
    distance: u32,
    payload: &[u8],
    current: &mut [i16; N],
    concealed: &mut [i16; N],
) -> Result<bool> {
    let recovered = distance == 2;
    if recovered {
        decoder.decode(None, concealed)?;
    } else if distance > 2 {
        decoder.reset()?;
    }
    if let Err(error) = decoder.decode(Some(payload), current) {
        decoder.reset()?;
        return Err(error.into());
    }
    Ok(recovered)
}

pub fn run_cli() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    #[cfg(feature = "online")]
    if args.first().is_some_and(|mode| mode == "--check-hosted") {
        return match &args[1..] {
            [] => check_hosted(&prompt("Server address")?),
            [address] => check_hosted(address),
            _ => Err("Usage: headset_player --check-hosted [HOST[:PORT]]".into()),
        };
    }
    #[cfg(feature = "online")]
    if let [mode, address, server_name, certificate, operation] = args.as_slice()
        && mode == "--join-online"
    {
        return join_online(address, Some((server_name, certificate)), operation);
    }
    #[cfg(feature = "online")]
    if let [mode, address, operation] = args.as_slice()
        && mode == "--join-hosted"
    {
        return join_online(address, None, operation);
    }
    #[cfg(feature = "online")]
    if let [mode, path, operation] = args.as_slice()
        && mode == "--join-invite"
    {
        use club_voice_protocol::online::{discovery::LOCAL_CERTIFICATE_NAME, invite::LocalInvite};
        let (address, certificate) = LocalInvite::read(std::fs::File::open(path)?)?.into_parts();
        return run_join_online(operation, |name, password| {
            crate::online::OnlineConnection::join(
                address.into(),
                LOCAL_CERTIFICATE_NAME,
                certificate,
                name,
                password,
            )
        });
    }
    if args == ["--check-devices"] {
        return check_devices();
    }
    if args == ["--check-lan"] {
        return check_lan();
    }
    if args == ["--join-lan"] || args == ["--join-lan", "--tone-peer"] {
        return join_lan(args.len() == 2);
    }
    let [address, name, consent] = args.as_slice() else {
        return Err("Usage: headset_player --check-devices or headset_player 127.0.0.1:PORT NAME --enable-microphone".into());
    };
    let address: SocketAddrV4 = address.parse()?;
    if !address.ip().is_loopback()
        || !matches!(consent.as_str(), "--enable-microphone" | "--tone-peer")
        || name.trim().is_empty()
        || name.len() > 48
        || name.contains('\0')
    {
        return Err("expected loopback, a display name and --enable-microphone".into());
    }
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.connect(address)?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    let stream = crate::join_loopback_voice(&socket, name)?;
    let result = if consent == "--tone-peer" {
        tone_peer(&socket, stream)
    } else {
        session(&socket, stream)
    };
    let _ = socket.send(&club_voice_protocol::media::SessionCommand::Leave.packet(stream));
    result
}

#[cfg(feature = "online")]
fn check_hosted(address: &str) -> Result<()> {
    use crate::online::OnlineConnection;

    let address = address.parse()?;
    let password = club_voice_protocol::online::prompt_password()?;
    let mut previous = None;
    let extended = env::var_os("CLUB_VOICE_EXTENDED_CHECK").is_some_and(|v| v == "1");
    let mut incomplete = false;
    for stage in ["initial join", "rejoin"] {
        let (socket, id) = OnlineConnection::join_hosted(&address, "Club Voice check", &password)
            .map_err(|error| format!("{stage}: {error}"))?;
        if previous == Some(id) {
            return Err("Rejoin did not start a new session.".into());
        }
        let result = check_online_session(&socket, id, extended);
        let stats = socket.transport_stats();
        println!(
            "{stage}: QUIC RTT {:?}, datagrams sent {}, received {}, packets declared lost {}",
            stats.path.rtt,
            stats.frame_tx.datagram,
            stats.frame_rx.datagram,
            stats.path.lost_packets
        );
        let departure = leave_online(&socket, id);
        let complete = result.map_err(|error| format!("{stage}: {error}"))?;
        departure.map_err(|error| format!("{stage}: {error}"))?;
        if complete {
            println!("PASS: {stage}, room list, UDP reply and clean departure");
        } else {
            incomplete = true;
            println!(
                "WARNING: {stage} and departure succeeded, some voice-path replies were missing"
            );
        }
        previous = Some(id);
    }
    if incomplete {
        return Err(
            "Incomplete voice-path probe series. Compare results on another network.".into(),
        );
    }
    println!("PASS: hosted network check complete");
    Ok(())
}

#[cfg(feature = "online")]
fn check_online_session(
    socket: &crate::online::OnlineConnection,
    id: u64,
    extended: bool,
) -> Result<bool> {
    let snapshot = socket
        .list_rooms()?
        .map_err(|_| "The server rejected the room list request.")?;
    if snapshot.member_id != id
        || !snapshot.rooms.iter().any(|room| {
            room.id == snapshot.current_room && room.members.iter().any(|member| member.id == id)
        })
    {
        return Err("The server did not list this session in its room.".into());
    }
    let ping = club_voice_protocol::media::SessionCommand::Ping.packet(id);
    // PONG carries no sequence number. Count responses across the entire
    // window instead of attributing a delayed reply to the next probe.
    let count = if extended { 20 } else { 2 };
    let deadline = Instant::now() + Duration::from_secs(if extended { 10 } else { 2 });
    let mut packet = [0; MAX_DATAGRAM + 1];
    let mut replies = 0;
    for i in 0..count {
        if Instant::now() >= deadline {
            return Err("Voice-path probe timed out before all probes could be sent.".into());
        }
        socket.send(&ping)?;
        let wait = if extended && i + 1 < count {
            Duration::from_millis(250)
        } else {
            Duration::from_secs(1)
        };
        let end = (Instant::now() + wait).min(deadline);
        while Instant::now() < end {
            match socket.receive(&mut packet) {
                Ok(n) if &packet[..n] == b"PONG" => {
                    if !extended {
                        return Ok(true);
                    }
                    replies += 1;
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::TimedOut => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    if !extended {
        return Err("The server did not answer the voice-path UDP probe.".into());
    }
    println!("Voice path: {replies}/{count} PONG replies");
    Ok(replies == count)
}

#[cfg(feature = "online")]
fn join_online(address: &str, private: Option<(&str, &str)>, operation: &str) -> Result<()> {
    use crate::online::OnlineConnection;
    let address = address.parse()?;
    run_join_online(operation, |name, password| match private {
        Some((server_name, certificate)) => OnlineConnection::join_private(
            &address,
            server_name,
            std::fs::read(certificate)?,
            name,
            password,
        ),
        None => OnlineConnection::join_hosted(&address, name, password),
    })
}

#[cfg(feature = "online")]
fn run_join_online(
    operation: &str,
    join: impl FnOnce(&str, &str) -> Result<(crate::online::OnlineConnection, u64)>,
) -> Result<()> {
    if !matches!(operation, "--voice" | "--text" | "--tone-peer") {
        return Err("Expected --voice, --text or --tone-peer".into());
    }
    let name = prompt("Display name")?;
    let password = club_voice_protocol::online::prompt_password()?;
    if operation == "--voice" && !prompt("Enable microphone? [y/N]")?.eq_ignore_ascii_case("y") {
        return Ok(());
    }
    let (socket, stream) = join(&name, &password)?;
    let result = match operation {
        "--tone-peer" => tone_peer(&socket, stream),
        "--text" => text_session(&socket, stream),
        _ => {
            println!("Online text: type /say MESSAGE and press Enter.");
            session_with_commands(&socket, stream, chat_commands(&socket))
        }
    };
    result.and_then(|()| leave_online(&socket, stream)).map_err(|error| {
        if error.downcast_ref::<io::Error>().is_some_and(|error| {
            error.kind() == io::ErrorKind::ConnectionAborted
        }) {
            format!("Online voice connection lost: {error}. Run the join command again to reconnect.").into()
        } else {
            error
        }
    })
}

#[cfg(feature = "online")]
fn chat_commands(
    socket: &crate::online::OnlineConnection,
) -> impl FnMut(&str) -> bool + Send + 'static {
    use crate::online::ChatEvent;
    let (outgoing, mut events) = socket.start_chat();
    thread::spawn(move || {
        while let Some(event) = events.blocking_recv() {
            match event {
                ChatEvent::Message { sender, text } => println!("[{sender}] {text}"),
                ChatEvent::SendFailed => eprintln!("Could not send the message."),
                ChatEvent::RoomsChanged | ChatEvent::ChatChanged => {}
            }
        }
    });
    move |command| {
        let Some(text) = command.strip_prefix("/say ") else {
            return false;
        };
        if !club_voice_protocol::online::valid_chat(text) {
            eprintln!("Enter a message of up to 512 UTF-8 bytes without control characters.");
        } else if outgoing.try_send(text.to_owned()).is_err() {
            eprintln!("The chat is busy or disconnected. Try sending again.");
        }
        true
    }
}

#[cfg(feature = "online")]
fn text_session(socket: &crate::online::OnlineConnection, stream: u64) -> Result<()> {
    let (done, stopped) = mpsc::sync_channel(1);
    let mut command = chat_commands(socket);
    println!("READY: text only. Type /say MESSAGE or quit.");
    thread::spawn(move || {
        for line in io::stdin().lines() {
            match line.as_deref() {
                Ok("quit") | Err(_) => break,
                Ok(line) if command(line) => {}
                Ok(_) => eprintln!("Expected /say MESSAGE or quit"),
            }
        }
        let _ = done.try_send(());
    });
    keep_online_room(socket, stream, || {
        !matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty))
    })
}

#[cfg(feature = "online")]
pub fn keep_online_room(
    socket: &crate::online::OnlineConnection,
    stream: u64,
    should_stop: impl Fn() -> bool,
) -> Result<()> {
    let ping = club_voice_protocol::media::SessionCommand::Ping.packet(stream);
    let mut packet = [0; MAX_DATAGRAM + 1];
    let mut next_ping = Instant::now();
    let mut server_seen = next_ping;
    while !should_stop() {
        if server_seen.elapsed() >= HEARTBEAT * 3 {
            return Err("online server stopped responding; reconnect".into());
        }
        if Instant::now() >= next_ping {
            socket.send(&ping)?;
            next_ping = Instant::now() + HEARTBEAT;
        }
        match socket.receive(&mut packet) {
            Ok(n) if &packet[..n] == b"PONG" => server_seen = Instant::now(),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(feature = "online")]
pub fn leave_online(socket: &crate::online::OnlineConnection, stream: u64) -> Result<()> {
    let leave = club_voice_protocol::media::SessionCommand::Leave.packet(stream);
    let end = Instant::now() + Duration::from_secs(1);
    let mut packet = [0; MAX_DATAGRAM + 1];
    socket.send(&leave)?;
    while Instant::now() < end {
        match socket.receive(&mut packet) {
            Ok(n) if &packet[..n] == b"LEFT" => return Ok(()),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                socket.send(&leave)?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err("online server did not acknowledge departure".into())
}

fn prompt(label: &str) -> io::Result<String> {
    print!("{label}: ");
    io::stdout().flush()?;
    let mut answer = String::new();
    if io::stdin().read_line(&mut answer)? == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "input closed"));
    }
    Ok(answer.trim().to_owned())
}

fn prompt_lan_address() -> Result<SocketAddrV4> {
    let port = club_voice_protocol::LAN_PORT;
    let input = prompt(&format!(
        "Server address (IPv4 or IPv4:port, default {port})"
    ))?;
    Ok(club_voice_protocol::parse_lan_address(&input)?)
}

fn connect_lan(address: SocketAddrV4) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect(address)?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    Ok(socket)
}

fn join_lan(tone: bool) -> Result<()> {
    let address = prompt_lan_address()?;
    let name = prompt("Display name")?;
    let password = prompt("Room password")?;
    if !tone && !prompt("Enable microphone? [y/N]")?.eq_ignore_ascii_case("y") {
        return Ok(());
    }
    let socket = connect_lan(address)?;
    let stream = crate::join_lan_voice(&socket, &name, &password)?;
    let result = if tone {
        tone_peer(&socket, stream)
    } else {
        session(&socket, stream)
    };
    let _ = socket.send(&club_voice_protocol::media::SessionCommand::Leave.packet(stream));
    result.map_err(|e| {
        if e.downcast_ref::<io::Error>().is_some_and(|e| {
            matches!(e.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionRefused)
        }) {
            format!("Lost connection to voice server at {address}. Restart or check the server, then rejoin.").into()
        } else {
            e
        }
    })
}

fn check_lan() -> Result<()> {
    let address = prompt_lan_address()?;
    let password = prompt("Room password")?;
    let devices = check_devices();
    match &devices {
        Ok(()) => println!("PASS: device formats"),
        Err(e) => eprintln!("FAIL: device formats: {e}"),
    }

    let socket = connect_lan(address)?;
    let wrong_password = if password == "invalid-check-password" {
        "another-invalid-password"
    } else {
        "invalid-check-password"
    };
    match crate::join_lan_voice(&socket, "LAN check", wrong_password) {
        Err(e) if e.to_string() == "join failed: DENIED" => {
            println!("PASS: wrong password rejected")
        }
        Err(e) => return Err(format!("password rejection check failed: {e}").into()),
        Ok(stream) => {
            let _ = socket.send(&club_voice_protocol::media::SessionCommand::Leave.packet(stream));
            return Err("server accepted a wrong password".into());
        }
    }

    let mut previous = None;
    for step in ["initial connection", "rejoin"] {
        let stream = crate::join_lan_voice(&socket, "LAN check", &password)?;
        if previous == Some(stream) {
            return Err("rejoin did not start a new voice session".into());
        }
        let audio = tone_peer(&socket, stream);
        let left = leave_lan_confirmed(&socket, stream);
        audio?;
        left?;
        println!("PASS: {step}, synthetic audio received and leave acknowledged");
        previous = Some(stream);
    }
    devices?;
    println!("PASS: LAN check complete");
    Ok(())
}

fn leave_lan_confirmed(socket: &UdpSocket, stream: u64) -> Result<()> {
    socket.send(&club_voice_protocol::media::SessionCommand::Leave.packet(stream))?;
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut packet = [0; MAX_DATAGRAM + 1];
    while Instant::now() < deadline {
        match socket.recv(&mut packet) {
            Ok(size) if &packet[..size] == b"LEFT" => {
                socket.set_read_timeout(Some(Duration::from_secs(2)))?;
                return Ok(());
            }
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err("server did not confirm departure".into())
}

fn endpoint(host: &cpal::Host, input: bool) -> Result<cpal::Device> {
    resolve_endpoint(host, input, None)
}

fn resolve_endpoint(
    host: &cpal::Host,
    input: bool,
    selected: Option<&str>,
) -> Result<cpal::Device> {
    if let Some(selected) = selected {
        let device = if let Some((_, text)) = selected.rsplit_once("  [id=")
            && let Some(text) = text.strip_suffix(']')
        {
            host.device_by_id(&text.parse::<cpal::DeviceId>()?)
        } else if input {
            host.input_devices()?
                .find(|device| device.to_string() == selected)
        } else {
            host.output_devices()?
                .find(|device| device.to_string() == selected)
        };
        return device
            .filter(|device| {
                if input {
                    device.supports_input()
                } else {
                    device.supports_output()
                }
            })
            .ok_or_else(|| "selected audio device is unavailable".into());
    }
    let variable = if input {
        "CLUB_VOICE_INPUT_ID"
    } else {
        "CLUB_VOICE_OUTPUT_ID"
    };
    match env::var(variable) {
        Ok(value) => {
            let id = value.parse::<cpal::DeviceId>()?;
            let device = host
                .device_by_id(&id)
                .ok_or_else(|| format!("selected endpoint in {variable} is unavailable"))?;
            if (input && !device.supports_input()) || (!input && !device.supports_output()) {
                return Err(
                    format!("selected endpoint in {variable} has the wrong direction").into(),
                );
            }
            Ok(device)
        }
        Err(env::VarError::NotPresent) => {
            let default = if input {
                host.default_input_device()
            } else {
                host.default_output_device()
            };
            default.ok_or_else(|| format!("no default endpoint for {variable}").into())
        }
        Err(e) => Err(e.into()),
    }
}

fn check_devices() -> Result<()> {
    let host = cpal::default_host();
    for (label, input) in [("Input", true), ("Output", false)] {
        let device = endpoint(&host, input)?;
        let selected = if input {
            config(device.supported_input_configs()?)
        } else {
            config(device.supported_output_configs()?)
        }
        .map_err(|error| format!("{label} {device}: {error}"))?;
        println!(
            "{label}: {device}, {} Hz, {} channel(s), {:?}",
            selected.sample_rate(),
            selected.channels(),
            selected.sample_format()
        );
    }
    Ok(())
}

fn build_capture<T: SizedSample + 'static>(
    device: &cpal::Device,
    config: StreamConfig,
    tx: SyncSender<Frame>,
    state: Arc<State>,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let mut record = capture::<T>(config.channels.into(), tx, state);
    Ok(device.build_input_stream(
        config,
        move |samples, _| record(samples),
        on_error,
        Some(Duration::from_secs(2)),
    )?)
}

fn build_playback<T: SizedSample + FromSample<i16> + 'static>(
    device: &cpal::Device,
    config: StreamConfig,
    rx: PlaybackInput,
    state: Arc<State>,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream> {
    let counters = state.clone();
    let mut render = playback_render::<T>(config.channels.into(), rx, state, move |_| {
        counters.rendered_real_frames.fetch_add(1, Relaxed);
    });
    Ok(device.build_output_stream(
        config,
        move |samples, _| render(samples),
        on_error,
        Some(Duration::from_secs(2)),
    )?)
}

// Keep the mixer and its queues for the entire call. Each physical output
// stream consumes the same mono mix, with its own device channel count.
type DesktopRender = Arc<Mutex<OutputRender<'static, i16>>>;

fn open_desktop_output(
    host: &cpal::Host,
    selected: Option<&str>,
    render: DesktopRender,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<(String, cpal::Stream)> {
    let device = resolve_endpoint(host, false, selected)?;
    let standard = || -> Result<SupportedStreamConfig> {
        let format = device.default_output_config()?;
        if format.channels() == 0
            || !(8_000..=384_000).contains(&format.sample_rate())
            || !matches!(
                format.sample_format(),
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
            )
        {
            return Err("unsupported default playback format".into());
        }
        Ok(format)
    };
    let at_48_khz = || config(device.supported_output_configs()?);
    let config = if cfg!(target_os = "macos") {
        standard().or_else(|_| at_48_khz())?
    } else {
        at_48_khz().or_else(|_| standard())?
    };
    let stream_config = config.config();
    let channels = usize::from(stream_config.channels);
    let rate = stream_config.sample_rate;
    let stream = match config.sample_format() {
        SampleFormat::F32 => device.build_output_stream(
            stream_config,
            desktop_output::<f32>(channels, rate, render),
            on_error,
            Some(Duration::from_secs(2)),
        ),
        SampleFormat::I16 => device.build_output_stream(
            stream_config,
            desktop_output::<i16>(channels, rate, render),
            on_error,
            Some(Duration::from_secs(2)),
        ),
        SampleFormat::U16 => device.build_output_stream(
            stream_config,
            desktop_output::<u16>(channels, rate, render),
            on_error,
            Some(Duration::from_secs(2)),
        ),
        _ => return Err("unsupported playback sample format".into()),
    }?;
    stream.play()?;
    Ok((device.to_string(), stream))
}

fn desktop_output<T: SizedSample + FromSample<i16>>(
    channels: usize,
    rate: u32,
    render: DesktopRender,
) -> impl FnMut(&mut [T], &cpal::OutputCallbackInfo) + Send {
    let mut scratch = [0; N];
    let mut resampler = (rate != 48_000).then(|| OutputResampler::new(rate));
    move |samples, _| {
        let Ok(mut render) = render.try_lock() else {
            samples.fill(T::EQUILIBRIUM);
            return;
        };
        let aligned = samples.len() - samples.len() % channels;
        let (samples, tail) = samples.split_at_mut(aligned);
        tail.fill(T::EQUILIBRIUM);
        for block in samples.chunks_mut(N * channels) {
            let mono = &mut scratch[..block.len() / channels];
            if let Some(resampler) = &mut resampler {
                resampler.fill(mono, &mut *render);
            } else {
                render(mono);
            }
            for (frame, sample) in block.chunks_exact_mut(channels).zip(mono) {
                frame.fill(T::from_sample(*sample));
            }
        }
    }
}

// Opus and the mixer run at 48 kHz. Keep integer phase across output callbacks
// and allocate the input buffer when opening the device, off the audio thread.
struct OutputResampler {
    rate: usize,
    phase: usize,
    advance: usize,
    previous: i16,
    current: i16,
    source: Vec<i16>,
}

impl OutputResampler {
    fn new(rate: u32) -> Self {
        let rate = rate as usize;
        Self {
            rate,
            phase: 0,
            advance: 1,
            previous: 0,
            current: 0,
            source: vec![0; (N * 48_000).div_ceil(rate) + 1],
        }
    }

    fn fill(&mut self, out: &mut [i16], mut read: impl FnMut(&mut [i16])) {
        if out.is_empty() {
            return;
        }
        let count = self.advance + (self.phase + (out.len() - 1) * 48_000) / self.rate;
        let source = &mut self.source[..count];
        if !source.is_empty() {
            read(source);
        }
        let mut input = source.iter();
        for sample in out {
            for _ in 0..self.advance {
                self.previous = self.current;
                self.current = *input.next().expect("resampler input count");
            }
            let weight = self.phase as f32 / self.rate as f32;
            let previous = f32::from(self.previous);
            *sample = (previous + (f32::from(self.current) - previous) * weight) as i16;
            let next = self.phase + 48_000;
            self.advance = next / self.rate;
            self.phase = next % self.rate;
        }
    }
}

enum PlaybackInput {
    Single(Receiver<PlaybackBatch>),
    Group(Box<group::Output>),
}
enum PlaybackIngress {
    Single(SyncSender<PlaybackBatch>),
    Group(Box<group::Ingress>),
}

fn playback_queues(socket: &impl VoiceTransport) -> (PlaybackIngress, PlaybackInput) {
    if socket.group_voice() {
        let (tx, rx) = group::queues();
        (
            PlaybackIngress::Group(Box::new(tx)),
            PlaybackInput::Group(Box::new(rx)),
        )
    } else {
        let (tx, rx) = mpsc::sync_channel(PLAYBACK_BATCHES);
        (PlaybackIngress::Single(tx), PlaybackInput::Single(rx))
    }
}

type OutputRender<'a, T> = Box<dyn FnMut(&mut [T]) + Send + 'a>;

fn playback_render<'a, T: Sample + FromSample<i16> + 'a>(
    channels: usize,
    input: PlaybackInput,
    state: Arc<State>,
    on_render: impl FnMut(Duration) + Send + 'a,
) -> OutputRender<'a, T> {
    match input {
        PlaybackInput::Single(rx) => {
            Box::new(playback_with_observer(channels, rx, state, on_render))
        }
        PlaybackInput::Group(rx) => Box::new(group::mixer(channels, *rx, state, on_render)),
    }
}

fn receive_playback(
    socket: &impl VoiceTransport,
    ingress: PlaybackIngress,
    state: &State,
    drop_sequence: Option<u32>,
    observe: impl FnMut(Duration),
) -> Result<()> {
    match ingress {
        PlaybackIngress::Single(tx) => {
            receive_with_observer(socket, tx, state, drop_sequence, observe)
        }
        PlaybackIngress::Group(tx) => group::receive(socket, *tx, state, drop_sequence, observe),
    }
}

/// WASAPI reports a discontinuity and continues delivering audio buffers.
pub fn is_recoverable_stream_error(error: &cpal::Error) -> bool {
    cfg!(windows) && error.kind() == cpal::ErrorKind::Xrun
}

fn audio_error_handler(
    state: Arc<State>,
    mut on_failure: impl FnMut(cpal::Error),
) -> impl FnMut(cpal::Error) {
    move |error| {
        if is_recoverable_stream_error(&error) {
            state.device_xruns.fetch_add(1, Relaxed);
        } else {
            on_failure(error);
        }
    }
}

fn session(socket: &impl VoiceTransport, stream: u64) -> Result<()> {
    session_with_commands(socket, stream, |_| false)
}

fn session_with_commands(
    socket: &impl VoiceTransport,
    stream: u64,
    mut command: impl FnMut(&str) -> bool + Send + 'static,
) -> Result<()> {
    let (controls, done) = VoiceControls::new();
    run_voice(
        socket,
        stream,
        controls,
        done,
        [None, None],
        |controls, input, output| {
            let input = input.expect("CLI starts with capture enabled");
            println!(
                "Microphone live: {input}. Playback: {output}. Type mute, unmute, deafen, undeafen or quit and press Enter."
            );
            thread::spawn(move || {
                for line in io::stdin().lines() {
                    match line.as_deref() {
                        Ok("mute") => controls.set_muted(true),
                        Ok("unmute") => controls.set_muted(false),
                        Ok("deafen") => controls.set_deafened(true),
                        Ok("undeafen") => controls.set_deafened(false),
                        Ok("quit") | Err(_) => break,
                        Ok(line) if command(line) => {}
                        _ => eprintln!("Expected mute, unmute, deafen, undeafen or quit"),
                    }
                }
                controls.stop();
            });
        },
        None::<fn(DesktopAudioEvent)>,
    )
}

#[derive(Clone)]
pub struct VoiceControls {
    state: Arc<State>,
    commands: SyncSender<VoiceCommand>,
}

pub enum VoiceCommand {
    Finish(Result<()>),
    Microphone(bool),
    SelectDevices {
        input: Option<String>,
        output: Option<String>,
        mic_on: bool,
    },
    PlaybackFailed(u64, cpal::Error),
    CaptureFailed(u64, cpal::Error),
}

pub enum DesktopAudioEvent {
    Playback(String),
    PlaybackFailed(String),
    Microphone(std::result::Result<Option<String>, String>),
}

pub struct VoiceDiagnostics {
    pub sent: u64,
    pub decoded: u64,
    pub rendered: u64,
    pub microphone_peak: u64,
    pub received_peak: u64,
    pub capture_drops: u64,
    pub playback_queue_full: u64,
    pub device_xruns: u64,
}

impl VoiceControls {
    pub fn new() -> (Self, Receiver<VoiceCommand>) {
        let (commands, done) = mpsc::sync_channel(8);
        (
            Self {
                state: Arc::new(State::default()),
                commands,
            },
            done,
        )
    }

    pub fn stop(&self) {
        self.set_muted(true);
        let _ = self.commands.try_send(VoiceCommand::Finish(Ok(())));
    }

    pub fn set_microphone(&self, enabled: bool) -> bool {
        self.commands
            .try_send(VoiceCommand::Microphone(enabled))
            .is_ok()
    }

    pub fn select_devices(
        &self,
        input: Option<String>,
        output: Option<String>,
        mic_on: bool,
    ) -> bool {
        self.commands
            .try_send(VoiceCommand::SelectDevices {
                input,
                output,
                mic_on,
            })
            .is_ok()
    }

    pub fn set_muted(&self, muted: bool) {
        if self.state.muted.swap(muted, Relaxed) != muted {
            self.state.mute_epoch.fetch_add(1, Relaxed);
        }
    }

    pub fn is_muted(&self) -> bool {
        self.state.muted.load(Relaxed)
    }

    pub fn set_activation_threshold(&self, decibels: Option<i32>) {
        let floor = decibels.map_or(0, |db| {
            (32_768.0 * 10f64.powf(f64::from(db.clamp(-60, -15)) / 20.0)).round() as u64
        });
        self.state.activation_floor.store(floor, Relaxed);
    }

    pub fn set_processing(&self, denoise: bool, auto_gain: bool) {
        self.state.noise_suppression.store(denoise, Relaxed);
        self.state.auto_gain.store(auto_gain, Relaxed);
    }

    pub fn set_microphone_gain(&self, percent: u8) {
        self.state
            .microphone_gain_delta
            .store(i64::from(percent.min(200)) - 100, Relaxed);
    }

    pub fn set_deafened(&self, deafened: bool) {
        self.state.deafened.store(deafened, Relaxed);
    }

    pub fn set_peer_volume(&self, percent: u8) {
        self.state
            .peer_attenuation
            .store(u64::from(100 - percent.min(100)), Relaxed);
    }

    pub fn participant_volume(&self, member: u64) -> u8 {
        self.state.participant_level(member) as u8
    }

    pub fn set_participant_volume(&self, member: u64, percent: u8) {
        if member == 0 || member > u64::MAX >> 8 {
            return;
        }
        let slots = &self.state.participant_levels;
        let target = slots
            .iter()
            .find(|slot| slot.load(Relaxed) >> 8 == member)
            .or_else(|| slots.iter().find(|slot| slot.load(Relaxed) == 0))
            .unwrap_or(&slots[member as usize % slots.len()]);
        target.store((member << 8) | u64::from(percent.min(200)), Relaxed);
    }

    /// Replace the volume settings for the members in the current room.
    pub fn set_room_participant_volumes(&self, volumes: impl IntoIterator<Item = (u64, u8)>) {
        let mut entries = volumes.into_iter().filter_map(|(member, percent)| {
            (member != 0 && member <= u64::MAX >> 8 && percent != 100)
                .then_some((member << 8) | u64::from(percent.min(200)))
        });
        for slot in &self.state.participant_levels {
            slot.store(entries.next().unwrap_or(0), Relaxed);
        }
    }

    pub fn advance_room_epoch(&self, epoch: u64) {
        self.state.group_epoch.fetch_max(epoch, Relaxed);
    }

    pub fn set_metering(&self, enabled: bool) {
        self.state.meter_enabled.store(enabled, Relaxed);
    }

    pub fn take_microphone_rms(&self) -> u64 {
        self.state.microphone_mean_square.swap(0, Relaxed).isqrt()
    }

    pub fn reset_peaks(&self) {
        self.state.microphone_peak.store(0, Relaxed);
        self.state.received_peak.store(0, Relaxed);
    }

    /// Members whose voice frames arrived recently for the displayed room.
    pub fn speaking_members(&self, epoch: u64) -> [Option<u64>; ROOM_VOICE_LIMIT] {
        let speech = self.state.remote_speech.lock().unwrap();
        let now = Instant::now();
        speech.map(|entry| {
            entry
                .filter(|item| {
                    item.epoch == epoch && now.duration_since(item.at) < Duration::from_millis(450)
                })
                .map(|item| item.member)
        })
    }

    pub fn diagnostics(&self) -> VoiceDiagnostics {
        let state = &self.state;
        VoiceDiagnostics {
            sent: state.sent.load(Relaxed),
            decoded: state.received.load(Relaxed),
            rendered: state.rendered_real_frames.load(Relaxed),
            microphone_peak: state.microphone_peak.load(Relaxed),
            received_peak: state.received_peak.load(Relaxed),
            capture_drops: state.dropped_capture.load(Relaxed),
            playback_queue_full: state.playback_queue_full.load(Relaxed),
            device_xruns: state.device_xruns.load(Relaxed),
        }
    }
}

#[cfg(feature = "online")]
pub fn run_online_voice(
    socket: &crate::online::OnlineConnection,
    stream: u64,
    controls: VoiceControls,
    done: Receiver<VoiceCommand>,
    devices: [Option<&str>; 2],
    on_start: impl FnOnce(String, String),
) -> Result<()> {
    run_voice(
        socket,
        stream,
        controls,
        done,
        devices,
        |_, input, output| {
            on_start(
                input
                    .expect("voice starts with capture enabled")
                    .to_string(),
                output.to_string(),
            );
        },
        None::<fn(DesktopAudioEvent)>,
    )
}

#[cfg(feature = "online")]
pub fn run_online_desktop_audio(
    socket: &crate::online::OnlineConnection,
    stream: u64,
    controls: VoiceControls,
    done: Receiver<VoiceCommand>,
    devices: [Option<&str>; 2],
    on_audio: impl FnMut(DesktopAudioEvent),
) -> Result<()> {
    controls.set_muted(true);
    run_voice(
        socket,
        stream,
        controls,
        done,
        devices,
        |_, _, _| {},
        Some(on_audio),
    )
}

fn open_capture(
    input: &cpal::Device,
    tx: SyncSender<Frame>,
    state: Arc<State>,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream> {
    let config = config(input.supported_input_configs()?)?;
    match config.sample_format() {
        SampleFormat::F32 => build_capture::<f32>(input, config.config(), tx, state, on_error),
        SampleFormat::I16 => build_capture::<i16>(input, config.config(), tx, state, on_error),
        SampleFormat::U16 => build_capture::<u16>(input, config.config(), tx, state, on_error),
        _ => Err("unsupported capture sample format".into()),
    }
}

#[cfg(feature = "desktop")]
pub fn test_microphone(
    device: Option<&str>,
    stop: &AtomicBool,
    report: impl FnMut(u64),
) -> Result<()> {
    test_microphone_meter(
        device,
        stop,
        |state| state.microphone_peak.swap(0, Relaxed),
        report,
    )
}

/// Report the highest frame RMS in each meter interval, using the same
/// measurement as voice activation.
#[cfg(feature = "desktop")]
pub fn test_microphone_rms(
    device: Option<&str>,
    stop: &AtomicBool,
    report: impl FnMut(u64),
) -> Result<()> {
    test_microphone_meter(
        device,
        stop,
        |state| state.microphone_mean_square.swap(0, Relaxed).isqrt(),
        report,
    )
}

#[cfg(feature = "desktop")]
fn test_microphone_meter(
    device: Option<&str>,
    stop: &AtomicBool,
    read_level: impl Fn(&State) -> u64,
    mut report: impl FnMut(u64),
) -> Result<()> {
    if stop.load(Relaxed) {
        return Ok(());
    }
    let input = resolve_endpoint(&cpal::default_host(), true, device)?;
    let state = Arc::new(State::default());
    state.meter_enabled.store(true, Relaxed);
    let (frames, unused_audio) = mpsc::sync_channel(1);
    let (failed, errors) = mpsc::sync_channel(1);
    let capture = open_capture(
        &input,
        frames,
        state.clone(),
        audio_error_handler(state.clone(), move |error| {
            let _ = failed.try_send(error);
        }),
    )?;
    if stop.load(Relaxed) {
        return Ok(());
    }
    capture.play()?;
    let end = Instant::now() + Duration::from_secs(15);
    while !stop.load(Relaxed) && Instant::now() < end {
        match errors.recv_timeout(Duration::from_millis(100)) {
            Ok(error) => return Err(error.into()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        let _ = unused_audio.try_recv();
        report(read_level(&state));
    }
    drop(capture);
    Ok(())
}

fn run_voice(
    socket: &impl VoiceTransport,
    stream: u64,
    controls: VoiceControls,
    done: Receiver<VoiceCommand>,
    [input_device, output_device]: [Option<&str>; 2],
    on_start: impl FnOnce(VoiceControls, Option<&cpal::Device>, &cpal::Device),
    mut on_audio: Option<impl FnMut(DesktopAudioEvent)>,
) -> Result<()> {
    let host = cpal::default_host();
    let desktop = on_audio.is_some();
    let input = (!desktop)
        .then(|| resolve_endpoint(&host, true, input_device))
        .transpose()?;
    let state = controls.state.clone();
    let (cap_tx, cap_rx) = mpsc::sync_channel(2);
    let (play_tx, play_rx) = playback_queues(socket);
    let commands = controls.commands.clone();
    let on_error = || {
        let commands = commands.clone();
        audio_error_handler(state.clone(), move |error| {
            let _ = commands.try_send(VoiceCommand::Finish(Err(error.into())));
        })
    };
    let mut microphone = input
        .as_ref()
        .map(|input| open_capture(input, cap_tx.clone(), state.clone(), on_error()))
        .transpose()?;
    let mut output_name = output_device.map(str::to_owned);
    let mut input_name = input_device.map(str::to_owned);
    let (desktop_render, fixed_output) = if desktop {
        let counters = state.clone();
        let render = playback_render(1, play_rx, state.clone(), move |_| {
            counters.rendered_real_frames.fetch_add(1, Relaxed);
        });
        (Some(Arc::new(Mutex::new(render))), None)
    } else {
        let device = resolve_endpoint(&host, false, output_device)?;
        let config = config(device.supported_output_configs()?)?;
        let stream = match config.sample_format() {
            SampleFormat::F32 => {
                build_playback::<f32>(&device, config.config(), play_rx, state.clone(), on_error())
            }
            SampleFormat::I16 => {
                build_playback::<i16>(&device, config.config(), play_rx, state.clone(), on_error())
            }
            SampleFormat::U16 => {
                build_playback::<u16>(&device, config.config(), play_rx, state.clone(), on_error())
            }
            _ => return Err("unsupported playback sample format".into()),
        }?;
        stream.play()?;
        (None, Some((device, stream)))
    };
    let mut headphones = None;
    let open_output =
        |selected: Option<&str>, generation: u64, notify: &mut dyn FnMut(DesktopAudioEvent)| {
            let tx = commands.clone();
            let mut reported = false;
            let on_error = audio_error_handler(state.clone(), move |error| {
                if !reported {
                    reported = tx
                        .try_send(VoiceCommand::PlaybackFailed(generation, error))
                        .is_ok();
                }
            });
            let result = open_desktop_output(
                &host,
                selected,
                desktop_render
                    .as_ref()
                    .expect("desktop output renderer")
                    .clone(),
                on_error,
            );
            match result {
                Ok((device, stream)) => {
                    notify(DesktopAudioEvent::Playback(device));
                    Some(stream)
                }
                Err(error) => {
                    notify(DesktopAudioEvent::PlaybackFailed(error.to_string()));
                    None
                }
            }
        };
    let mut generation = 0;
    let mut open_input = |selected: Option<&str>, cap_tx: &SyncSender<Frame>| {
        generation += 1;
        let current = generation;
        let commands = commands.clone();
        let result = (|| -> Result<(String, cpal::Stream)> {
            let device = resolve_endpoint(&host, true, selected)?;
            let mut reported = false;
            let on_error = audio_error_handler(state.clone(), move |error| {
                if !reported {
                    reported = commands
                        .try_send(VoiceCommand::CaptureFailed(current, error))
                        .is_ok();
                }
            });
            let capture = open_capture(&device, cap_tx.clone(), state.clone(), on_error)?;
            capture.play()?;
            Ok((device.to_string(), capture))
        })();
        (current, result)
    };
    socket.prepare_receive()?;
    if let Some(microphone) = &microphone {
        microphone.play()?;
    }
    let mut playback_generation = 0;
    if let Some(notify) = &mut on_audio {
        headphones = open_output(output_name.as_deref(), playback_generation, notify);
    }
    state.running.store(true, Relaxed);
    if let Some((device, _)) = &fixed_output {
        on_start(controls, input.as_ref(), device);
    }
    let result = thread::scope(|scope| {
        scope.spawn(|| {
            let _ = commands.try_send(VoiceCommand::Finish(transmit(
                socket, cap_rx, &state, stream,
            )));
        });
        scope.spawn(|| {
            let _ = commands.try_send(VoiceCommand::Finish(receive_playback(
                socket,
                play_tx,
                &state,
                None,
                |_| {},
            )));
        });
        let mut capture_generation = 0;
        let result = loop {
            let command = match done.recv() {
                Ok(VoiceCommand::Finish(result)) => break result,
                Err(error) => break Err(error.into()),
                Ok(command) => command,
            };
            let Some(notify) = &mut on_audio else {
                continue;
            };
            let microphone_enabled = match command {
                VoiceCommand::Microphone(enabled) => enabled,
                VoiceCommand::SelectDevices {
                    input,
                    output,
                    mic_on,
                } => {
                    if output != output_name || headphones.is_none() {
                        output_name = output;
                        playback_generation += 1;
                        drop(headphones.take());
                        headphones =
                            open_output(output_name.as_deref(), playback_generation, notify);
                    }
                    if input == input_name {
                        continue;
                    }
                    input_name = input;
                    if !mic_on && microphone.is_none() {
                        continue;
                    }
                    mic_on
                }
                VoiceCommand::CaptureFailed(current, error)
                    if capture_generation == current && microphone.is_some() =>
                {
                    state.muted.store(true, Relaxed);
                    microphone = None;
                    notify(DesktopAudioEvent::Microphone(Err(error.to_string())));
                    continue;
                }
                VoiceCommand::PlaybackFailed(current, error)
                    if playback_generation == current && headphones.is_some() =>
                {
                    headphones = None;
                    notify(DesktopAudioEvent::PlaybackFailed(error.to_string()));
                    continue;
                }
                _ => continue,
            };
            state.muted.store(true, Relaxed);
            drop(microphone.take());
            let result = if microphone_enabled {
                let (current, result) = open_input(input_name.as_deref(), &cap_tx);
                capture_generation = current;
                result
                    .map(|(device, capture)| {
                        microphone = Some(capture);
                        Some(device)
                    })
                    .map_err(|error| error.to_string())
            } else {
                Ok(None)
            };
            notify(DesktopAudioEvent::Microphone(result));
        };
        state.running.store(false, Relaxed);
        // Closing the capture channel wakes the sender even while muted.
        drop(microphone);
        drop(cap_tx);
        result
    });
    drop(headphones);
    println!(
        "sent={} decoded={} rendered_real_frames={} capture_drops={} playback_drops={} concealed={} plc_rendered_samples={} playback_queue_full={} underrun_samples={} device_xruns={}",
        state.sent.load(Relaxed),
        state.received.load(Relaxed),
        state.rendered_real_frames.load(Relaxed),
        state.dropped_capture.load(Relaxed),
        state.dropped_playback.load(Relaxed),
        state.concealed.load(Relaxed),
        state.plc_rendered_samples.load(Relaxed),
        state.playback_queue_full.load(Relaxed),
        state.underrun_samples.load(Relaxed),
        state.device_xruns.load(Relaxed)
    );
    result
}

const PROBE_PERIOD: Duration = Duration::from_millis(20);

struct ProbeLatency([u32; MAX_AGE.as_millis() as usize + 1]);

impl ProbeLatency {
    fn new() -> Self {
        Self([0; MAX_AGE.as_millis() as usize + 1])
    }

    fn record(&mut self, age: Duration) {
        let bucket = age.as_nanos().div_ceil(1_000_000) as usize;
        self.0[bucket] += 1;
    }

    fn p95(&self) -> Option<(u32, usize)> {
        let frames: u32 = self.0.iter().sum();
        if frames == 0 {
            return None;
        }
        let rank = (frames * 95).div_ceil(100);
        let mut cumulative = 0;
        let bucket = self.0.iter().position(|count| {
            cumulative += count;
            cumulative >= rank
        })?;
        Some((frames, bucket))
    }
}

fn next_probe_tick(due: Instant, now: Instant) -> (Instant, u64) {
    let missed = now.saturating_duration_since(due).as_millis() / PROBE_PERIOD.as_millis();
    if missed > 0 {
        (now + PROBE_PERIOD, missed as u64)
    } else {
        (due + PROBE_PERIOD, 0)
    }
}

// Runs the same PCM adapters and both network workers using generated samples.
fn tone_peer(socket: &impl VoiceTransport, stream: u64) -> Result<()> {
    let seconds = env::var("CLUB_VOICE_PROBE_SECONDS")
        .unwrap_or_else(|_| "3".to_owned())
        .parse::<u64>()?;
    if !(3..=300).contains(&seconds) {
        return Err("probe duration must be 3..300 seconds".into());
    }
    let state = Arc::new(State::default());
    let probe_drop_sequence = env::var("CLUB_VOICE_PROBE_DROP_SEQUENCE")
        .ok()
        .map(|value| value.parse::<u32>())
        .transpose()?;
    let (cap_tx, cap_rx) = mpsc::sync_channel(2);
    let (play_tx, play_rx) = playback_queues(socket);
    let mut record = capture(1, cap_tx, state.clone());
    let mut received_ages = ProbeLatency::new();
    let mut rendered_ages = ProbeLatency::new();
    let mut render = playback_render(2, play_rx, state.clone(), |age| {
        rendered_ages.record(age);
    });
    let input: [f32; N] =
        std::array::from_fn(|i| (std::f32::consts::TAU * 500.0 * i as f32 / 48000.0).sin() * 0.15);
    let mut output = [0.0f32; N * 2];
    socket.prepare_receive()?;
    state.running.store(true, Relaxed);
    println!("READY");
    let mut audible = 0;
    let mut probe_missed_ticks = 0;
    thread::scope(|scope| -> Result<()> {
        let sender = scope.spawn(|| transmit(socket, cap_rx, &state, stream));
        let receiver = scope.spawn(|| {
            receive_playback(socket, play_tx, &state, probe_drop_sequence, |age| {
                received_ages.record(age);
            })
        });
        let mut due = Instant::now();
        let end = due + Duration::from_secs(seconds);
        loop {
            let now = Instant::now();
            if now >= end || receiver.is_finished() || sender.is_finished() {
                break;
            }
            if now < due {
                thread::sleep(due.min(end).duration_since(now));
                continue;
            }
            let (next, missed) = next_probe_tick(due, now);
            due = next;
            probe_missed_ticks += missed;
            record(&input);
            render(&mut output);
            if output.iter().any(|s| s.abs() > 0.02) {
                audible += 1;
            }
        }
        state.running.store(false, Relaxed);
        drop(record);
        sender.join().expect("sender panicked")?;
        receiver.join().expect("receiver panicked")?;
        Ok(())
    })?;
    println!(
        "sent={} decoded={} concealed={} audible_blocks={} streams_heard={} probe_missed_ticks={probe_missed_ticks} plc_rendered_samples={} playback_queue_full={} underrun_samples={}",
        state.sent.load(Relaxed),
        state.received.load(Relaxed),
        state.concealed.load(Relaxed),
        audible,
        state.streams_heard.load(Relaxed),
        state.plc_rendered_samples.load(Relaxed),
        state.playback_queue_full.load(Relaxed),
        state.underrun_samples.load(Relaxed)
    );
    if audible < 50 {
        return Err("expected at least one second of received signal".into());
    }
    drop(render);
    let (frames, render_p95) = rendered_ages.p95().ok_or("no real frames rendered")?;
    if !socket.same_host_clock()? {
        println!("rendered_real_frames={frames} arrival_to_render_p95_ms={render_p95}");
        return Ok(());
    }
    let (_, receive_p95) = received_ages.p95().ok_or("no real frames received")?;
    println!(
        "rendered_real_frames={frames} send_to_render_p95_ms={render_p95} send_to_receive_p95_ms={receive_p95}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use opus_roundtrip_spike::MAX_OPUS_PACKET;

    #[test]
    fn speaking_indicators_only_include_recent_frames_from_the_current_room() {
        let (controls, _) = VoiceControls::new();
        let now = Instant::now();
        let mut speech = controls.state.remote_speech.lock().unwrap();
        speech[0] = Some(RemoteSpeech {
            member: 1,
            epoch: 11,
            at: now,
        });
        speech[1] = Some(RemoteSpeech {
            member: 2,
            epoch: 10,
            at: now,
        });
        speech[2] = Some(RemoteSpeech {
            member: 3,
            epoch: 11,
            at: now - Duration::from_secs(2),
        });
        speech[3] = Some(RemoteSpeech {
            member: 4,
            epoch: 11,
            at: now,
        });
        drop(speech);
        assert_eq!(
            controls
                .speaking_members(11)
                .into_iter()
                .flatten()
                .collect::<Vec<_>>(),
            vec![1, 4]
        );
    }

    #[test]
    fn voice_activity_opens_for_speech_and_keeps_a_short_tail() {
        let (controls, _done) = VoiceControls::new();
        controls.set_activation_threshold(Some(-40));
        let (sender, receiver) = mpsc::sync_channel(1);
        let mut record = capture::<f32>(1, sender, controls.state.clone());
        let silence = [0.001; N];
        let speech = [0.10; N];
        record(&silence);
        assert!(receiver.try_recv().is_err());

        record(&speech);
        assert!(receiver.try_recv().is_ok());
        for _ in 0..ACTIVATION_HOLD_FRAMES {
            record(&silence);
            assert!(receiver.try_recv().is_ok());
        }
        record(&silence);
        assert!(receiver.try_recv().is_err());

        record(&speech);
        assert!(receiver.try_recv().is_ok());
        controls.set_muted(true);
        record(&speech);
        assert!(receiver.try_recv().is_err());
        controls.set_muted(false);
        record(&silence);
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn muted_microphone_can_be_metered_without_sending_or_carrying_samples() {
        let (controls, _) = VoiceControls::new();
        controls.set_metering(true);
        controls.set_muted(true);
        let (tx, rx) = mpsc::sync_channel(2);
        let mut capture = capture::<f32>(1, tx, controls.state.clone());
        capture(&[0.4; N]);
        capture(&[0.8; N / 2]);
        assert!(controls.take_microphone_rms() > 0);
        assert!(rx.try_recv().is_err());
        controls.set_muted(false);
        capture(&[0.0; N / 2]);
        assert!(rx.try_recv().is_err());
        capture(&[0.0; N / 2]);
        assert_eq!(rx.try_recv().unwrap().1, [0; N]);
    }

    #[cfg(windows)]
    #[test]
    fn wasapi_discontinuity_counts_without_stopping_but_device_loss_stops() {
        let state = Arc::new(State::default());
        let (tx, rx) = mpsc::sync_channel(1);
        let mut on_error =
            audio_error_handler(state.clone(), move |error| tx.try_send(error).unwrap());
        on_error(cpal::ErrorKind::Xrun.into());
        assert_eq!(state.device_xruns.load(Relaxed), 1);
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        on_error(cpal::ErrorKind::DeviceNotAvailable.into());
        assert_eq!(
            rx.try_recv().unwrap().kind(),
            cpal::ErrorKind::DeviceNotAvailable
        );
    }

    #[test]
    fn selects_integer_fallback_at_48_khz_and_prefers_float() {
        let format = |rate, sample_format| {
            SupportedStreamConfigRange::new(
                2,
                rate,
                rate,
                cpal::SupportedBufferSize::Unknown,
                sample_format,
            )
        };
        let integer = format(48_000, SampleFormat::I16);
        let float_44 = format(44_100, SampleFormat::F32);
        assert_eq!(
            config([float_44, integer].into_iter())
                .unwrap()
                .sample_format(),
            SampleFormat::I16
        );
        let float_48 = format(48_000, SampleFormat::F32);
        assert_eq!(
            config([integer, float_48].into_iter())
                .unwrap()
                .sample_format(),
            SampleFormat::F32
        );
        assert!(config([float_44].into_iter()).is_err());
    }

    #[test]
    fn integer_callbacks_convert_pcm_and_emit_unsigned_silence() {
        let state = Arc::new(State::default());
        let (tx, rx) = mpsc::sync_channel(1);
        let mut record = capture::<i16>(2, tx, state.clone());
        let stereo: [i16; 2 * N] = std::array::from_fn(|i| if i % 2 == 0 { 16384 } else { 0 });
        record(&stereo);
        let frame = rx.try_recv().unwrap();
        assert!(frame.1.iter().all(|&sample| sample == 8191));

        let (tx, rx) = mpsc::sync_channel(1);
        tx.try_send(PlaybackBatch::one(1, frame)).unwrap();
        let mut render = playback::<u16>(2, rx, state.clone());
        let mut out = [0; 2 * N + 3];
        render(&mut out);
        assert!(out[..2 * N].iter().all(|&sample| sample == 40959));
        assert_eq!(out[2 * N..], [32768; 3]);
        state.deafened.store(true, Relaxed);
        render(&mut out);
        assert!(out.iter().all(|&sample| sample == 32768));
    }

    #[test]
    fn probe_latency_rounds_up_and_uses_the_nearest_rank() {
        let mut latency = ProbeLatency::new();
        assert_eq!(latency.p95(), None);
        for _ in 0..19 {
            latency.record(Duration::from_micros(1));
        }
        latency.record(MAX_AGE);
        assert_eq!(latency.p95(), Some((20, 1)));
    }
    #[test]
    fn processing_preserves_studio_audio_and_attenuates_stationary_noise() {
        let state = State::default();
        let mut processor = SpeechProcessor::default();
        let mut seed = 42u32;
        let mut noise = || -> [i16; N] {
            std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 21) as i16 - 1024
            })
        };
        let mut pcm = noise();
        let original = pcm;
        let now = Instant::now();
        processor.process(&mut pcm, &state, now);
        assert_eq!(pcm, original);
        state.noise_suppression.store(true, Relaxed);
        let energy = |data: &[i16]| data.iter().map(|&x| i64::from(x).pow(2)).sum::<i64>();
        let (mut before, mut after) = (0, 0);
        for i in 0..100 {
            pcm = noise();
            let raw = energy(&pcm);
            processor.process(&mut pcm, &state, now + Duration::from_millis(i * 20));
            if i >= 20 {
                before += raw;
                after += energy(&pcm);
            }
        }
        let ratio = after as f64 / before as f64;
        eprintln!("Stationary noise power ratio: {ratio:.4}");
        assert!(ratio < 0.5);
        state.noise_suppression.store(false, Relaxed);
        state.auto_gain.store(true, Relaxed);
        pcm.fill(32767);
        processor.process(&mut pcm, &state, now);
        assert!(pcm.iter().all(|&x| x > 0 && x <= 31000));
    }

    #[test]
    fn idle_sender_heartbeats_and_stops_when_capture_closes() {
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        server.set_read_timeout(Some(HEARTBEAT * 2)).unwrap();
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        socket.connect(server.local_addr().unwrap()).unwrap();
        let state = State::default();
        state.running.store(true, Relaxed);
        state.muted.store(true, Relaxed);
        thread::scope(|scope| {
            let (capture, frames) = mpsc::sync_channel(2);
            let (finished, done) = mpsc::channel();
            let (socket, state) = (&socket, &state);
            scope.spawn(move || {
                finished.send(transmit(socket, frames, state, 1)).unwrap();
            });
            let mut packet = [0; 32];
            let (len, _) = server.recv_from(&mut packet).unwrap();
            assert_eq!(
                &packet[..len],
                &club_voice_protocol::media::SessionCommand::Ping.packet(1)
            );
            drop(capture);
            done.recv_timeout(Duration::from_secs(1)).unwrap().unwrap();
        });
    }

    #[test]
    fn probe_skips_elapsed_ticks_after_a_scheduler_stall() {
        let due = Instant::now();
        let slightly_late = due + Duration::from_millis(3);
        assert_eq!(next_probe_tick(due, slightly_late), (due + PROBE_PERIOD, 0));
        let stalled = due + Duration::from_millis(65);
        assert_eq!(next_probe_tick(due, stalled), (stalled + PROBE_PERIOD, 3));
    }

    #[test]
    fn sequence_distance_accepts_loss_and_wraparound() {
        assert_eq!(forward_distance(0, u32::MAX), Some(1));
        assert_eq!(forward_distance(6, 3), Some(3));
        assert_eq!(forward_distance(3, 3), None);
        assert_eq!(forward_distance(u32::MAX, 0), None);
    }

    #[test]
    fn decoder_conceals_one_loss_and_resets_after_a_burst() {
        let cfg = Config::default();
        let mut encoder = FrameEncoder::new(&cfg).unwrap();
        let mut decoder = FrameDecoder::new(&cfg).unwrap();
        let input = [4000; N];
        let mut payload = [0; MAX_OPUS_PACKET];
        let mut current = [0; N];
        let mut concealed = [0; N];
        let size = encoder.encode(&input, &mut payload).unwrap();
        decoder
            .decode(Some(&payload[..size]), &mut current)
            .unwrap();
        encoder.encode(&input, &mut payload).unwrap();
        let size = encoder.encode(&input, &mut payload).unwrap();
        assert!(
            decode_after_gap(
                &mut decoder,
                2,
                &payload[..size],
                &mut current,
                &mut concealed
            )
            .unwrap()
        );
        assert!(concealed.iter().any(|sample| *sample != 0));
        assert!(
            !decode_after_gap(
                &mut decoder,
                4,
                &payload[..size],
                &mut current,
                &mut concealed
            )
            .unwrap()
        );
    }

    #[test]
    fn recovered_audio_is_queued_atomically_and_in_order() {
        let state = Arc::new(State::default());
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(PlaybackBatch::recovered(
            1,
            (Instant::now(), [8192; N]),
            (Instant::now(), [16384; N]),
        ))
        .unwrap();
        let mut observed = 0;
        let mut render = playback_with_observer(1, rx, state, |_| observed += 1);
        let mut output = [0.0; N * 2];
        let (start, rest) = output.split_at_mut(N + 1);
        render(start);
        render(rest);
        drop(render);
        assert_eq!(observed, 1);
        assert!(output[..N].iter().all(|sample| *sample == 0.25));
        assert!(output[N..].iter().all(|sample| *sample == 0.5));

        let (tx, _rx) = mpsc::sync_channel(1);
        tx.send(PlaybackBatch::one(1, (Instant::now(), [0; N])))
            .unwrap();
        let error = tx
            .try_send(PlaybackBatch::recovered(
                1,
                (Instant::now(), [8192; N]),
                (Instant::now(), [16384; N]),
            ))
            .unwrap_err();
        let mpsc::TrySendError::Full(batch) = error else {
            panic!("recovery batch unexpectedly disconnected");
        };
        assert!(batch.second.is_some());
    }

    #[test]
    fn concealment_only_fills_the_part_of_the_gap_not_already_rendered() {
        for silence in [N / 2, N] {
            let state = Arc::new(State::default());
            let (tx, rx) = mpsc::sync_channel(PLAYBACK_BATCHES);
            let mut render = playback(1, rx, state.clone());
            let mut gap = [1.0; N];
            render(&mut gap[..silence]);
            assert!(gap[..silence].iter().all(|sample| *sample == 0.0));

            tx.try_send(PlaybackBatch::recovered(
                1,
                (Instant::now(), [8192; N]),
                (Instant::now(), [16384; N]),
            ))
            .unwrap();
            let mut output = [0.0; 2 * N];
            render(&mut output[..2 * N - silence]);
            assert!(output[..N - silence].iter().all(|sample| *sample == 0.25));
            assert!(
                output[N - silence..2 * N - silence]
                    .iter()
                    .all(|sample| *sample == 0.5)
            );
            assert_eq!(state.underrun_samples.load(Relaxed), silence as u64);
            assert_eq!(
                state.plc_rendered_samples.load(Relaxed),
                (N - silence) as u64
            );
        }
    }

    #[test]
    fn replacement_discards_partial_and_queued_audio_from_previous_peer() {
        let state = Arc::new(State::default());
        let (tx, rx) = mpsc::sync_channel(2);
        let mut render = playback(1, rx, state.clone());
        let mut sample = [0.0];
        state.remote_stream.store(1, Relaxed);
        tx.send(PlaybackBatch::one(1, (Instant::now(), [16384; N])))
            .unwrap();
        render(&mut sample);
        assert_eq!(sample, [0.5]);
        tx.send(PlaybackBatch::one(1, (Instant::now(), [16384; N])))
            .unwrap();
        state.remote_stream.store(2, Relaxed);
        tx.send(PlaybackBatch::one(2, (Instant::now(), [-16384; N])))
            .unwrap();
        render(&mut sample);
        assert_eq!(sample, [-0.5]);
        assert_eq!(state.dropped_playback.load(Relaxed), 2);
    }

    #[test]
    fn diagnostic_peak_keeps_the_loudest_sample_only_when_enabled() {
        let (controls, _done) = VoiceControls::new();
        let state = &controls.state;
        update_peak(state, &state.microphone_peak, &[0, i16::MIN, 100]);
        assert_eq!(controls.diagnostics().microphone_peak, 0);
        controls.set_metering(true);
        update_peak(state, &state.microphone_peak, &[0, i16::MIN, 100]);
        update_peak(state, &state.microphone_peak, &[0, 12]);
        assert_eq!(controls.diagnostics().microphone_peak, 32768);
        controls.reset_peaks();
        assert_eq!(controls.diagnostics().microphone_peak, 0);
    }

    #[test]
    fn participant_volume_changes_samples_already_queued_for_playback() {
        let (controls, _done) = VoiceControls::new();
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(PlaybackBatch::one(1, (Instant::now(), [16384; N])))
            .unwrap();
        let mut render = playback(2, rx, controls.state.clone());
        let mut output = [0.0; 2];
        controls.set_peer_volume(50);
        render(&mut output);
        assert_eq!(output, [0.25, 0.25]);
        controls.set_peer_volume(0);
        render(&mut output);
        assert_eq!(output, [0.0, 0.0]);
        controls.set_peer_volume(100);
        render(&mut output);
        assert_eq!(output, [0.5, 0.5]);
    }

    #[test]
    fn stereo_callback_spans_frames_and_pads_underrun_with_silence() {
        let state = Arc::new(State::default());
        let (tx, rx) = mpsc::sync_channel(PLAYBACK_BATCHES);
        tx.try_send(PlaybackBatch::one(1, (Instant::now(), [16384; N])))
            .unwrap();
        tx.try_send(PlaybackBatch::one(1, (Instant::now(), [-16384; N])))
            .unwrap();
        let mut render = playback(2, rx, state.clone());
        let mut first = [1.0; 2 * (N + 3) + 1];
        render(&mut first);
        assert!(first[..2 * N].iter().all(|v| *v == 0.5));
        assert!(first[2 * N..2 * (N + 3)].iter().all(|v| *v == -0.5));
        assert_eq!(first[2 * (N + 3)], 0.0);
        let mut rest = [1.0; 2 * N];
        render(&mut rest);
        assert!(rest[..2 * (N - 3)].iter().all(|v| *v == -0.5));
        assert!(rest[2 * (N - 3)..].iter().all(|v| *v == 0.0));
        assert_eq!(state.underrun_samples.load(Relaxed), 3);
        state.deafened.store(true, Relaxed);
        render(&mut rest);
        assert_eq!(state.underrun_samples.load(Relaxed), 3);
    }
    #[test]
    fn mono_capture_preserves_frames_across_callback_boundaries() {
        let state = Arc::new(State::default());
        let (tx, rx) = mpsc::sync_channel(2);
        let mut record = capture(1, tx, state);
        record(&[0.5; N / 2]);
        assert!(rx.try_recv().is_err());
        record(&[-0.5; N + N / 2]);
        let (_, first) = rx.try_recv().unwrap();
        let (_, second) = rx.try_recv().unwrap();
        assert!(first[..N / 2].iter().all(|&sample| sample == 16383));
        assert!(first[N / 2..].iter().all(|&sample| sample == -16383));
        assert!(second.iter().all(|&sample| sample == -16383));
    }

    #[test]
    fn mute_discards_partial_frame_before_resuming() {
        let state = Arc::new(State::default());
        let (tx, rx) = mpsc::sync_channel(2);
        let mut record = capture(2, tx, state.clone());
        record(&[1.0; N]);
        state.muted.store(true, Relaxed);
        record(&[1.0; N]);
        state.muted.store(false, Relaxed);
        record(&[-0.5; N]);
        assert!(rx.try_recv().is_err());
        record(&[-0.5; N]);
        assert!(rx.try_recv().unwrap().1.iter().all(|v| *v == -16383));
    }
    #[test]
    fn desktop_resampling_preserves_timing_across_callbacks() {
        for rate in [8_000, 44_100, 96_000, 384_000] {
            let render = |sizes: &[usize]| {
                let mut resampler = OutputResampler::new(rate);
                let mut consumed = 0;
                let mut output = Vec::new();
                for &size in sizes {
                    let mut block = vec![0; size];
                    resampler.fill(&mut block, |source| {
                        for sample in source {
                            *sample = consumed as i16 % 300;
                            consumed += 1;
                        }
                    });
                    output.extend(block);
                }
                (output, consumed)
            };
            let whole = render(&[960]);
            assert_eq!(whole, render(&[1, 0, 187, 512, 259, 1]));
            assert_eq!(whole.1, 1 + 959 * 48_000 / rate as usize);
        }
    }

    #[test]
    fn playback_expires_old_frames_and_deafen_discards_remainder() {
        let state = Arc::new(State::default());
        let (tx, rx) = mpsc::sync_channel(2);
        tx.send(PlaybackBatch::one(
            0,
            (Instant::now() - Duration::from_secs(1), [-1000; N]),
        ))
        .unwrap();
        tx.send(PlaybackBatch::one(0, (Instant::now(), [16384; N])))
            .unwrap();
        let mut render = playback(2, rx, state.clone());
        let mut pair = [0.0; 2];
        render(&mut pair);
        assert_eq!(pair, [0.5; 2]);
        assert_eq!(state.dropped_playback.load(Relaxed), 1);
        state.deafened.store(true, Relaxed);
        render(&mut pair);
        assert_eq!(pair, [0.0; 2]);
        state.deafened.store(false, Relaxed);
        render(&mut pair);
        assert_eq!(pair, [0.0; 2]);
    }
}
