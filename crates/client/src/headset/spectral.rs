use realfft::{ComplexToReal, RealFftPlanner, RealToComplex, num_complex::Complex32};
use std::sync::Arc;

const HOP: usize = 480;
const SIZE: usize = HOP * 2;
const BINS: usize = HOP + 1;

// Overlap sine windows by 50%. The squared windows sum to unity.
pub(super) struct Suppressor {
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<Complex32>,
    window: Vec<f32>,
    previous: Vec<f32>,
    overlap: Vec<f32>,
    noise: Vec<f32>,
    gain: Vec<f32>,
    frames: u32,
}

impl Suppressor {
    pub(super) fn new() -> Self {
        let mut planner = RealFftPlanner::new();
        let forward = planner.plan_fft_forward(SIZE);
        let inverse = planner.plan_fft_inverse(SIZE);
        let len = forward.get_scratch_len().max(inverse.get_scratch_len());
        Self {
            forward,
            inverse,
            scratch: vec![Complex32::default(); len],
            window: (0..SIZE)
                .map(|i| (std::f32::consts::PI * (i as f32 + 0.5) / SIZE as f32).sin())
                .collect(),
            previous: vec![0.; HOP],
            overlap: vec![0.; HOP],
            noise: vec![0.; BINS],
            gain: vec![1.; BINS],
            frames: 0,
        }
    }

    pub(super) fn process(&mut self, pcm: &mut [i16]) -> f32 {
        let mut input_power = 0.;
        let mut output_power = 0.;
        for block in pcm.chunks_exact_mut(HOP) {
            let mut time = [0.; SIZE];
            for i in 0..HOP {
                time[i] = self.previous[i] * self.window[i];
                self.previous[i] = f32::from(block[i]);
                time[i + HOP] = self.previous[i] * self.window[i + HOP];
            }
            let mut bins = [Complex32::default(); BINS];
            self.forward
                .process_with_scratch(&mut time, &mut bins, &mut self.scratch)
                .unwrap();
            let powers = bins.map(|x| x.norm_sqr());
            // Use the broadband floor to avoid learning a voiced first syllable as noise.
            let mut sorted = powers;
            let floor = *sorted.select_nth_unstable_by(BINS / 2, f32::total_cmp).1 * 1.44;
            for (i, bin) in bins.iter_mut().enumerate() {
                let power = powers[i];
                let noise = &mut self.noise[i];
                if self.frames == 0 {
                    *noise = floor * 2.;
                }
                let rate = if power < *noise { 0.08 } else { 0.018 };
                *noise += rate * (power.min(5. * (*noise + floor + 1.)) - *noise);
                let estimate = (1.7 * *noise).max(floor * 0.75);
                let signal = (power - estimate).max(0.);
                let target = if i < 2 {
                    0.
                } else {
                    (signal / (signal + 2. * estimate + 1.)).max(0.10)
                };
                let gain = &mut self.gain[i];
                *gain += (target - *gain) * if target > *gain { 0.85 } else { 0.32 };
                *bin *= *gain;
                input_power += power;
                output_power += bin.norm_sqr();
            }
            self.frames = self.frames.saturating_add(1);
            self.inverse
                .process_with_scratch(&mut bins, &mut time, &mut self.scratch)
                .unwrap();
            for i in 0..HOP {
                block[i] = (self.overlap[i] + time[i] * self.window[i] / SIZE as f32) as i16;
                self.overlap[i] = time[i + HOP] * self.window[i + HOP] / SIZE as f32;
            }
        }
        1. - (output_power / (input_power + 1.)).sqrt()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quiet_onset_after_silence_survives() {
        let mut filter = Suppressor::new();
        filter.process(&mut [0; SIZE]);
        let mut signal: [i16; SIZE] = std::array::from_fn(|i| {
            (220. * (i as f32 * std::f32::consts::TAU / 160.).sin()) as i16
        });
        let reference = signal;
        filter.process(&mut signal);
        let energy = |slice: &[i16]| slice.iter().map(|&s| f32::from(s).powi(2)).sum::<f32>();
        assert!(energy(&signal[HOP..]) > 0.6 * energy(&reference[..HOP]));
    }
}
