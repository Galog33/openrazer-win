//! Adaptive spectral noise reduction. The algorithm uses minimum-statistics
//! tracking of smoothed spectral power and spectral subtraction with a gain
//! floor. See the references in docs/blackshark-2020-audio.md.
//!
//! The square-root Hann analysis/synthesis pair and 50% overlap reconstruct
//! unmodified audio after exactly one window. Buffers are allocated once at
//! instance creation; neither processing nor resetting allocates.

const MAX_FFT: usize = 8192;
const MAX_BINS: usize = MAX_FFT / 2 + 1;
const POWER_FLOOR: f32 = 1e-12;
const GAIN_FLOOR: f32 = 0.12;

#[derive(Clone, Copy, Default)]
struct Complex {
    re: f32,
    im: f32,
}

impl Complex {
    fn power(self) -> f32 {
        self.re * self.re + self.im * self.im
    }

    fn scale(&mut self, gain: f32) {
        self.re *= gain;
        self.im *= gain;
    }
}

#[derive(Clone, Copy)]
struct Bin {
    smoothed: f32,
    minimum: f32,
    previous_minimum: f32,
    older_minimum: f32,
    noise: f32,
    gain: f32,
}

impl Default for Bin {
    fn default() -> Self {
        Self {
            smoothed: 0.0,
            minimum: f32::INFINITY,
            previous_minimum: f32::INFINITY,
            older_minimum: f32::INFINITY,
            noise: 0.0,
            gain: 1.0,
        }
    }
}

pub fn window_size(rate: f32) -> usize {
    // About 21 ms at the common rates (44.1/48/96/192 kHz).
    ((rate * 1024.0 / 48_000.0).round() as usize)
        .next_power_of_two()
        .clamp(128, MAX_FFT)
}

fn fft(data: &mut [Complex], reversed: &[usize], twiddles: &[Complex], inverse: bool) {
    let size = data.len();
    for (index, reversed_index) in reversed.iter().copied().enumerate() {
        if index < reversed_index {
            data.swap(index, reversed_index);
        }
    }
    let mut width = 2;
    while width <= size {
        let half = width / 2;
        let stride = size / width;
        for start in (0..size).step_by(width) {
            for offset in 0..half {
                let even = data[start + offset];
                let odd = data[start + offset + half];
                let w = twiddles[offset * stride];
                let im = if inverse { -w.im } else { w.im };
                let re = odd.re * w.re - odd.im * im;
                let im = odd.re * im + odd.im * w.re;
                data[start + offset] = Complex {
                    re: even.re + re,
                    im: even.im + im,
                };
                data[start + offset + half] = Complex {
                    re: even.re - re,
                    im: even.im - im,
                };
            }
        }
        width *= 2;
    }
    if inverse {
        let scale = 1.0 / size as f32;
        for value in data {
            value.scale(scale);
        }
    }
}

pub struct NoiseSuppressor {
    size: usize,
    hop: usize,
    cursor: usize,
    until_frame: usize,
    frames: usize,
    minimum_frames: usize,
    speech_confidence: f32,
    window: Vec<f32>,
    reversed: Vec<usize>,
    twiddles: Vec<Complex>,
    input: [Vec<f32>; 2],
    output: [Vec<f32>; 2],
    spectrum: [Vec<Complex>; 2],
    bins: Vec<Bin>,
    gains: Vec<f32>,
}

impl NoiseSuppressor {
    pub fn new(rate: f32) -> Self {
        let mut filter = Self {
            size: 0,
            hop: 0,
            cursor: 0,
            until_frame: 0,
            frames: 0,
            minimum_frames: 0,
            speech_confidence: 0.0,
            window: vec![0.0; MAX_FFT],
            reversed: vec![0; MAX_FFT],
            twiddles: vec![Complex::default(); MAX_FFT / 2],
            input: std::array::from_fn(|_| vec![0.0; MAX_FFT]),
            output: std::array::from_fn(|_| vec![0.0; MAX_FFT]),
            spectrum: std::array::from_fn(|_| vec![Complex::default(); MAX_FFT]),
            bins: vec![Bin::default(); MAX_BINS],
            gains: vec![1.0; MAX_BINS],
        };
        filter.reset(rate);
        filter
    }

    pub fn reset(&mut self, rate: f32) {
        let size = window_size(rate);
        self.size = size;
        self.hop = size / 2;
        self.cursor = 0;
        self.until_frame = self.hop;
        self.frames = 0;
        self.speech_confidence = 0.0;
        // Three overlapping minima blocks cover roughly 0.6–0.9 seconds.
        // This permits adaptation to changes while retaining speech pauses.
        self.minimum_frames = ((rate * 0.30) / self.hop as f32).round().max(1.0) as usize;
        let bits = size.trailing_zeros();
        for index in 0..size {
            self.window[index] = (std::f32::consts::PI * index as f32 / size as f32).sin();
            self.reversed[index] = index.reverse_bits() >> (usize::BITS - bits);
        }
        for index in 0..self.hop {
            let angle = -std::f32::consts::TAU * index as f32 / size as f32;
            let (im, re) = angle.sin_cos();
            self.twiddles[index] = Complex { re, im };
        }
        for channel in 0..2 {
            self.input[channel][..size].fill(0.0);
            self.output[channel][..size].fill(0.0);
            self.spectrum[channel][..size].fill(Complex::default());
        }
        self.bins[..=self.hop].fill(Bin::default());
        self.gains[..=self.hop].fill(1.0);
    }

    pub fn frame(&mut self, left: f32, right: f32, strength: f32) -> (f32, f32) {
        let position = self.cursor;
        let result = (self.output[0][position], self.output[1][position]);
        for (channel, sample) in [left, right].into_iter().enumerate() {
            // A malformed upstream buffer must not contaminate the noise
            // estimate. A generous bound also prevents overflow in the FFT.
            self.input[channel][position] = if sample.is_finite() {
                sample.clamp(-16.0, 16.0)
            } else {
                0.0
            };
            self.output[channel][position] = 0.0;
        }
        self.cursor = (position + 1) % self.size;
        self.until_frame -= 1;
        if self.until_frame == 0 {
            self.process_window(strength);
            self.until_frame = self.hop;
        }
        result
    }

    pub fn speech_present(&self) -> bool {
        // Avoid boosting the residual noise while learning the environment.
        // A speech-dominated spectrum has substantially more power than
        // the estimated noise floor.
        self.frames > 2 * self.minimum_frames && self.speech_confidence > 0.5
    }

    fn process_window(&mut self, strength: f32) {
        let size = self.size;
        for channel in 0..2 {
            let spectrum = &mut self.spectrum[channel][..size];
            for (index, value) in spectrum.iter_mut().enumerate() {
                *value = Complex {
                    re: self.input[channel][(self.cursor + index) % size] * self.window[index],
                    im: 0.0,
                };
            }
            fft(
                spectrum,
                &self.reversed[..size],
                &self.twiddles[..self.hop],
                false,
            );
        }
        self.frames = self.frames.saturating_add(1);
        let roll_minimum = self.frames % self.minimum_frames == 0;
        // Begin gently rather than treating the first syllable as an already
        // learned noise profile. Strength ramps in over the first block.
        let warmup = (self.frames as f32 / self.minimum_frames as f32).min(1.0);
        let mut total_power = 0.0;
        let mut speech_power = 0.0;
        for bin in 0..=self.hop {
            let power = self.spectrum[0][bin]
                .power()
                .max(self.spectrum[1][bin].power());
            let state = &mut self.bins[bin];
            if self.frames <= 2 {
                state.smoothed = power;
                state.noise = power * 0.25;
            } else {
                state.smoothed += 0.15 * (power - state.smoothed);
            }
            state.minimum = state.minimum.min(state.smoothed);
            // Compensate for the downward bias of spectral minima; rises are
            // deliberately slower than falls to avoid learning speech peaks.
            let minimum = state
                .minimum
                .min(state.previous_minimum)
                .min(state.older_minimum);
            let target_noise = (minimum * 1.8).max(POWER_FLOOR);
            let rate = if target_noise < state.noise {
                0.12
            } else {
                0.015
            };
            state.noise += rate * (target_noise - state.noise);
            total_power += state.smoothed;
            speech_power += (state.smoothed - 2.0 * state.noise).max(0.0);
            let observed = state.smoothed.max(power * 0.65).max(POWER_FLOOR);
            let target_gain = (1.0 - 1.7 * state.noise / observed)
                .max(GAIN_FLOOR * GAIN_FLOOR)
                .sqrt();
            // Let speech onsets reopen bands rapidly and reduce noise more
            // slowly to avoid flutter and isolated spectral holes.
            let rate = if target_gain > state.gain { 0.65 } else { 0.20 };
            state.gain += rate * (target_gain - state.gain);
            if roll_minimum {
                state.older_minimum = state.previous_minimum;
                state.previous_minimum = state.minimum;
                state.minimum = f32::INFINITY;
            }
        }
        let confidence = speech_power / total_power.max(POWER_FLOOR);
        self.speech_confidence += 0.25 * (confidence - self.speech_confidence);
        for bin in 0..=self.hop {
            let left = self.bins[bin.saturating_sub(1)].gain;
            let center = self.bins[bin].gain;
            let right = self.bins[(bin + 1).min(self.hop)].gain;
            // Smooth across adjacent bins and interpolate with the dry signal
            // in the spectral domain. At zero strength the mask is unity.
            let gain = 0.15 * left + 0.70 * center + 0.15 * right;
            self.gains[bin] = 1.0 - strength * warmup * (1.0 - gain);
        }
        for channel in 0..2 {
            let spectrum = &mut self.spectrum[channel][..size];
            for (index, value) in spectrum.iter_mut().enumerate() {
                // Symmetric real-spectrum gains retain the original phase.
                value.scale(self.gains[index.min(size - index)]);
            }
            fft(
                spectrum,
                &self.reversed[..size],
                &self.twiddles[..self.hop],
                true,
            );
            for (index, value) in spectrum.iter().enumerate() {
                self.output[channel][(self.cursor + index) % size] += value.re * self.window[index];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        ((*seed >> 8) as f32 / 16_777_216.0 - 0.5) * 2.0
    }

    #[test]
    fn unity_mask_reconstructs_both_channels_after_one_window() {
        for rate in [8_000.0, 44_100.0, 48_000.0, 96_000.0, 192_000.0, 384_000.0] {
            let mut processor = NoiseSuppressor::new(rate);
            let size = window_size(rate);
            let mut seed = 42;
            let samples: Vec<_> = (0..size * 8).map(|_| noise(&mut seed) * 0.25).collect();
            for (index, &sample) in samples.iter().enumerate() {
                let (left, right) = processor.frame(sample, sample * -0.5, 0.0);
                let expected = if index < size {
                    0.0
                } else {
                    samples[index - size]
                };
                assert!((left - expected).abs() < 1e-5, "rate {rate} sample {index}");
                assert!((right + expected * 0.5).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn stationary_noise_is_reduced_and_strength_is_monotonic() {
        let mut energies = [0.0; 3];
        let rate = 48_000.0;
        for (index, strength) in [0.0, 0.5, 1.0].into_iter().enumerate() {
            let mut processor = NoiseSuppressor::new(rate);
            let mut seed = 19;
            for sample in 0..rate as usize * 4 {
                let input = noise(&mut seed) * 0.035
                    + 0.02 * (std::f32::consts::TAU * 120.0 * sample as f32 / rate).sin();
                let (output, _) = processor.frame(input, 0.0, strength);
                if sample >= rate as usize * 3 {
                    energies[index] += output * output;
                }
            }
        }
        assert!(energies[1] < energies[0] * 0.70);
        assert!(energies[2] < energies[1] * 0.65);
        assert!(10.0 * (energies[2] / energies[0]).log10() < -6.0);
    }

    #[test]
    fn estimator_adapts_when_the_background_gets_louder() {
        let rate = 48_000.0;
        let mut processor = NoiseSuppressor::new(rate);
        let mut seed = 56;
        let mut before = 0.0;
        let mut after = 0.0;
        for sample in 0..rate as usize * 7 {
            let amplitude = if sample < rate as usize * 3 {
                0.01
            } else {
                0.05
            };
            let input = noise(&mut seed) * amplitude;
            let (output, _) = processor.frame(input, 0.0, 1.0);
            if sample >= rate as usize * 6 {
                before += input * input;
                after += output * output;
            }
        }
        assert!(10.0 * (after / before).log10() < -6.0);
    }

    #[test]
    fn reset_releases_previous_audio_and_nonfinite_samples_are_safe() {
        let mut processor = NoiseSuppressor::new(48_000.0);
        for _ in 0..2048 {
            processor.frame(0.2, f32::NAN, 1.0);
        }
        processor.reset(44_100.0);
        for _ in 0..4096 {
            let (left, right) = processor.frame(0.0, f32::INFINITY, 1.0);
            assert_eq!(left, 0.0);
            assert_eq!(right, 0.0);
        }
    }
}
