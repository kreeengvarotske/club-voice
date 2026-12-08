//! One bounded decoder/playout lane per remote seat. Only PCM is mixed.
use super::{
    Config, Frame, FrameDecoder, HEARTBEAT, MAX_AGE, N, PLAYBACK_BATCHES, Result, State,
    VoiceTransport, decode_after_gap, forward_distance, update_peak,
};
use club_voice_protocol::media::{GroupRoute, MAX_GROUP_DATAGRAM, ROOM_VOICE_LIMIT};
use cpal::{FromSample, Sample};
use std::{
    io::ErrorKind,
    sync::{
        Arc,
        atomic::Ordering::Relaxed,
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(super) struct Batch {
    epoch: u64,
    member: u64,
    concealed: Option<Frame>,
    real: Frame,
}

pub(super) type Ingress = [SyncSender<Batch>; ROOM_VOICE_LIMIT];
pub(super) type Output = [Receiver<Batch>; ROOM_VOICE_LIMIT];

pub(super) fn queues() -> (Ingress, Output) {
    let (send, receive): (Vec<_>, Vec<_>) = (0..ROOM_VOICE_LIMIT)
        .map(|_| mpsc::sync_channel(PLAYBACK_BATCHES))
        .unzip();
    (
        send.try_into().ok().unwrap(),
        receive.try_into().ok().unwrap(),
    )
}

struct Source {
    member: u64,
    decoder: FrameDecoder,
    last_sequence: Option<u32>,
}

pub(super) fn receive(
    socket: &impl VoiceTransport,
    lanes: Ingress,
    state: &State,
    mut drop_sequence: Option<u32>,
    mut on_received: impl FnMut(Duration),
) -> Result<()> {
    let mut sources: [Option<Source>; ROOM_VOICE_LIMIT] = std::array::from_fn(|_| None);
    let mut known_members = Vec::with_capacity(ROOM_VOICE_LIMIT);
    let mut server_seen = Instant::now();
    let mut packet = [0; MAX_GROUP_DATAGRAM + 1];
    let same_host = socket.same_host_clock()?;
    while state.running.load(Relaxed) {
        if server_seen.elapsed() >= HEARTBEAT * 3 {
            return Err("voice server stopped responding; reconnect".into());
        }
        let count = match socket.receive(&mut packet) {
            Ok(count) => count,
            Err(error) if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let packet = &packet[..count];
        if packet == b"PONG" {
            server_seen = Instant::now();
            continue;
        }
        if packet == b"JOIN_REQUIRED" {
            return Err("server session expired; reconnect".into());
        }
        let Some((route, header, payload)) = GroupRoute::parse(packet) else {
            continue;
        };
        if header.frame_ms != 20 {
            continue;
        }
        server_seen = Instant::now();
        if state.group_epoch.fetch_max(route.epoch, Relaxed) > route.epoch
            || state.deafened.load(Relaxed)
        {
            continue;
        }
        if drop_sequence == Some(header.sequence) {
            drop_sequence = None;
            continue;
        }
        let age = if same_host {
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros();
            let Some(age) = now
                .checked_sub(header.sent_us.into())
                .filter(|age| *age <= MAX_AGE.as_micros())
            else {
                state.dropped_playback.fetch_add(1, Relaxed);
                continue;
            };
            Duration::from_micros(age as u64)
        } else {
            Duration::ZERO
        };
        let source = &mut sources[route.slot];
        if source
            .as_ref()
            .is_none_or(|old| old.member != header.stream)
        {
            *source = Some(Source {
                member: header.stream,
                decoder: FrameDecoder::new(&Config::default())?,
                last_sequence: None,
            });
        }
        let source = source.as_mut().unwrap();
        let distance = if let Some(previous) = source.last_sequence {
            let Some(distance) = forward_distance(header.sequence, previous) else {
                continue;
            };
            distance
        } else {
            1
        };
        let mut real = [0; N];
        let mut concealed = [0; N];
        let Ok(recovered) = decode_after_gap(
            &mut source.decoder,
            distance,
            payload,
            &mut real,
            &mut concealed,
        ) else {
            continue;
        };
        source.last_sequence = Some(header.sequence);
        if !known_members.contains(&header.stream) {
            state.streams_heard.fetch_add(1, Relaxed);
            if known_members.len() == ROOM_VOICE_LIMIT {
                known_members.remove(0);
            }
            known_members.push(header.stream);
        }
        update_peak(state, &state.received_peak, &real);
        let at = Instant::now() - age;
        let batch = Batch {
            epoch: route.epoch,
            member: header.stream,
            concealed: recovered.then(|| {
                (
                    at.checked_sub(Duration::from_millis(20)).unwrap_or(at),
                    concealed,
                )
            }),
            real: (at, real),
        };
        if recovered {
            state.concealed.fetch_add(1, Relaxed);
        }
        if let Err(error) = lanes[route.slot].try_send(batch) {
            if matches!(error, mpsc::TrySendError::Full(_)) {
                state.playback_queue_full.fetch_add(1, Relaxed);
            }
            state.dropped_playback.fetch_add(1, Relaxed);
        }
        if same_host {
            on_received(age);
        }
        state.received.fetch_add(1, Relaxed);
    }
    Ok(())
}

struct Lane {
    frames: Receiver<Batch>,
    current: Option<Batch>,
    position: usize,
    silence: usize,
}

impl Lane {
    fn mix(
        &mut self,
        mixed: &mut [i32],
        now: Instant,
        epoch: u64,
        state: &State,
        on_real: &mut impl FnMut(Duration),
    ) -> usize {
        let mut filled = 0;
        while filled < mixed.len() {
            if self
                .current
                .as_ref()
                .is_some_and(|batch| batch.epoch != epoch)
            {
                self.current = None;
                self.silence = 0;
            }
            if self.current.is_none() {
                let Ok(batch) = self.frames.try_recv() else {
                    self.silence = (self.silence + mixed.len() - filled).min(N);
                    break;
                };
                if batch.epoch != epoch {
                    continue;
                }
                self.position = if batch.concealed.is_some() {
                    self.silence
                } else {
                    0
                };
                self.silence = 0;
                self.current = Some(batch);
            }
            let batch = self.current.as_mut().unwrap();
            let concealed = batch.concealed.is_some();
            let frame = batch.concealed.as_ref().unwrap_or(&batch.real);
            let age = now.saturating_duration_since(frame.0);
            if age > MAX_AGE || self.position == N {
                if age > MAX_AGE {
                    state.dropped_playback.fetch_add(1, Relaxed);
                }
                if concealed {
                    batch.concealed = None;
                    self.position = 0;
                } else {
                    self.current = None;
                }
                continue;
            }
            if self.position == 0 && !concealed {
                on_real(age);
            }
            let count = (N - self.position).min(mixed.len() - filled);
            let gain = state.participant_gain(batch.member);
            if gain == 100 {
                for (sample, target) in frame.1[self.position..self.position + count]
                    .iter()
                    .zip(&mut mixed[filled..filled + count])
                {
                    *target += i32::from(*sample);
                }
            } else if gain != 0 {
                for (sample, target) in frame.1[self.position..self.position + count]
                    .iter()
                    .zip(&mut mixed[filled..filled + count])
                {
                    *target += i32::from(*sample) * gain / 100;
                }
            }
            if concealed {
                state.plc_rendered_samples.fetch_add(count as u64, Relaxed);
            }
            self.position += count;
            filled += count;
        }
        filled
    }
}

pub(super) fn mixer<T: Sample + FromSample<i16>>(
    channels: usize,
    receive: Output,
    state: Arc<State>,
    mut on_real: impl FnMut(Duration),
) -> impl FnMut(&mut [T]) {
    let mut lanes = receive.map(|frames| Lane {
        frames,
        current: None,
        position: 0,
        silence: 0,
    });
    let mut scratch = [0; N];
    move |output| {
        if state.deafened.load(Relaxed) {
            for lane in &mut lanes {
                lane.current = None;
                lane.silence = 0;
                while lane.frames.try_recv().is_ok() {}
            }
            output.fill(T::EQUILIBRIUM);
            return;
        }
        let now = Instant::now();
        let epoch = state.group_epoch.load(Relaxed);
        let len = output.len() - output.len() % channels;
        let (output, rest) = output.split_at_mut(len);
        rest.fill(T::EQUILIBRIUM);
        for out in output.chunks_mut(N * channels) {
            let mixed = &mut scratch[..out.len() / channels];
            mixed.fill(0);
            let filled = lanes
                .iter_mut()
                .map(|lane| lane.mix(mixed, now, epoch, &state, &mut on_real))
                .max()
                .unwrap_or(0);
            state
                .underrun_samples
                .fetch_add((mixed.len() - filled) as u64, Relaxed);
            let peak = mixed[..filled]
                .iter()
                .map(|sample| sample.abs())
                .max()
                .unwrap_or(0);
            // Preserve the waveform when several loud voices overlap, without reducing quiet groups.
            let ceiling = i32::from(i16::MAX);
            for (&sample, destinations) in mixed.iter().zip(out.chunks_exact_mut(channels)) {
                let sample = if peak > ceiling {
                    (i64::from(sample) * i64::from(ceiling) / i64::from(peak)) as i16
                } else {
                    sample as i16
                };
                destinations.fill(T::from_sample(sample));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::headset::VoiceControls;

    #[test]
    fn participant_volume_goes_to_200_percent_without_wrapping() {
        let (controls, _) = VoiceControls::new();
        controls.set_participant_volume(11, 250);
        assert_eq!(controls.participant_volume(11), 200);
        let (send, output) = queues();
        let write = |sample| {
            send[0]
                .send(Batch {
                    epoch: 0,
                    member: 11,
                    concealed: None,
                    real: (Instant::now(), [sample; N]),
                })
                .ok()
                .unwrap();
        };
        write(8000);
        let mut render = mixer::<i16>(1, output, controls.state.clone(), |_| {});
        let mut out = [0i16; N];
        render(&mut out);
        assert!(out.iter().all(|&s| s == 16000), "doubled: {}", out[0]);
        write(30000);
        render(&mut out);
        assert!(
            out.iter().all(|&s| s == i16::MAX),
            "clipped, not wrapped: {}",
            out[0]
        );
    }

    #[test]
    fn independent_levels_mix_and_old_rooms_are_discarded() {
        let (controls, _) = VoiceControls::new();
        controls.advance_room_epoch(1);
        controls.set_participant_volume(11, 50);
        let (send, output) = queues();
        let write = |slot: usize, epoch, member, sample| {
            send[slot]
                .send(Batch {
                    epoch,
                    member,
                    concealed: None,
                    real: (Instant::now(), [sample; N]),
                })
                .ok()
                .unwrap();
        };
        write(0, 1, 11, 1000);
        write(1, 1, 12, 2000);
        let mut mixed = mixer::<i16>(1, output, controls.state.clone(), |_| {});
        let mut samples = [0; N];
        mixed(&mut samples);
        assert!(samples.iter().all(|&sample| sample == 2500));

        controls.set_peer_volume(0);
        write(0, 1, 11, 1000);
        write(1, 1, 12, 2000);
        mixed(&mut samples);
        assert!(samples.iter().all(|&sample| sample == 0));

        controls.set_peer_volume(100);
        write(0, 1, 11, 1000);
        controls.advance_room_epoch(2);
        write(1, 2, 13, 3000);
        mixed(&mut samples);
        assert!(samples.iter().all(|&sample| sample == 3000));
    }

    #[test]
    fn peak_limiting_preserves_relative_sample_levels() {
        let (controls, _) = VoiceControls::new();
        controls.advance_room_epoch(1);
        let (send, output) = queues();
        for (slot, sender) in send.iter().take(ROOM_VOICE_LIMIT - 1).enumerate() {
            let mut samples = [i16::MAX; N];
            samples[1] = 16_384;
            sender
                .send(Batch {
                    epoch: 1,
                    member: slot as u64 + 1,
                    concealed: None,
                    real: (Instant::now(), samples),
                })
                .ok()
                .unwrap();
        }
        let mut mix = mixer(1, output, controls.state.clone(), |_| {});
        let mut rendered = [0i16; N];
        mix(&mut rendered);
        assert_eq!(rendered[..2], [32767, 16384]);
    }
}
