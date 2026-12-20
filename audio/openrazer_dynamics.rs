//! Small, allocation-free stereo dynamics processor for Equalizer APO.
//! Build: rustc --edition 2021 --crate-type cdylib -C opt-level=3
//!        -C panic=abort audio/openrazer_dynamics.rs -o OpenRazerDynamics2.dll
//!
//! The VST2 binary-interface layout and opcode numbers are public ABI facts,
//! documented by the MIT-licensed https://github.com/RustAudio/vst-rs.
//! The signal processing below is original and uses no SDK or runtime libraries.

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

mod noise_suppression;
use noise_suppression::NoiseSuppressor;

const PARAMETER_NAMES: [&[u8]; 4] = [b"Level", b"Gate", b"Thresh", b"Noise"];
const TARGET_RMS: f32 = 0.1; // -20 dBFS RMS
const SILENCE_RMS: f32 = 0.001_778_28; // -55 dBFS RMS
const MAX_GAIN: f32 = 3.981_072; // +12 dB
const MIN_GAIN: f32 = 0.251_188_64; // -12 dB
const PEAK_LIMIT: f32 = 0.98;

#[derive(Clone, Copy)]
struct Controls {
    level: f32,
    gate: bool,
    threshold: f32,
}

struct Dynamics {
    rate: f32,
    power: f32,
    peak: f32,
    gain: f32,
    desired_gain: f32,
    gate_gain: f32,
    gate_open: bool,
    gate_hold: u32,
    until_update: u32,
    power_attack: f32,
    power_release: f32,
    peak_release: f32,
    gain_attack: f32,
    gain_release: f32,
    gate_attack: f32,
    gate_release: f32,
}

fn coefficient(rate: f32, seconds: f32) -> f32 {
    1.0 - (-1.0 / (rate * seconds)).exp()
}

fn smooth(value: f32, target: f32, alpha: f32) -> f32 {
    let result = value + alpha * (target - value);
    if result.abs() < 1e-20 {
        0.0
    } else {
        result
    }
}

impl Dynamics {
    fn new(rate: f32) -> Self {
        Self {
            rate,
            power: 0.0,
            peak: 0.0,
            gain: 1.0,
            desired_gain: 1.0,
            gate_gain: 0.0,
            gate_open: false,
            gate_hold: 0,
            until_update: 0,
            power_attack: coefficient(rate, 0.08),
            power_release: coefficient(rate, 0.50),
            peak_release: coefficient(rate, 0.045),
            gain_attack: coefficient(rate, 0.05),
            gain_release: coefficient(rate, 0.50),
            gate_attack: coefficient(rate, 0.003),
            gate_release: coefficient(rate, 0.080),
        }
    }

    fn frame(
        &mut self,
        left: f32,
        right: f32,
        controls: &Controls,
        allow_boost: bool,
    ) -> (f32, f32) {
        // The stereo-linked detector avoids changing the balance and also
        // works when APO supplies a silent second channel for a mono mic.
        let left = if left.is_finite() { left } else { 0.0 };
        let right = if right.is_finite() { right } else { 0.0 };
        let peak = left.abs().max(right.abs()).min(16.0);
        let mut gate = 1.0;
        if controls.gate {
            self.peak = peak.max(smooth(self.peak, 0.0, self.peak_release));
            if self.peak >= controls.threshold {
                self.gate_open = true;
                self.gate_hold = (self.rate * 0.060) as u32;
            } else if self.peak < controls.threshold * 0.707_946 {
                // Three dB of hysteresis and a short hold prevent chatter.
                self.gate_hold = self.gate_hold.saturating_sub(1);
                if self.gate_hold == 0 {
                    self.gate_open = false;
                }
            }
            self.gate_gain = smooth(
                self.gate_gain,
                if self.gate_open { 1.0 } else { 0.0 },
                if self.gate_open {
                    self.gate_attack
                } else {
                    self.gate_release
                },
            );
            gate = self.gate_gain;
        } else {
            self.gate_gain = 1.0;
            self.gate_open = false;
            self.gate_hold = 0;
            self.peak = 0.0;
        }
        let left = left * gate;
        let right = right * gate;
        if controls.level == 0.0 {
            self.power = 0.0;
            self.gain = 1.0;
            self.desired_gain = 1.0;
            self.until_update = 0;
            return (left, right);
        }
        let power = (peak * gate).powi(2);
        self.power = smooth(
            self.power,
            power,
            if power > self.power {
                self.power_attack
            } else {
                self.power_release
            },
        );
        if self.until_update == 0 {
            let rms = self.power.sqrt();
            self.desired_gain = if rms < SILENCE_RMS || (controls.gate && !self.gate_open) {
                1.0
            } else {
                (TARGET_RMS / rms)
                    .clamp(MIN_GAIN, MAX_GAIN)
                    .powf(controls.level)
            };
            if !allow_boost {
                self.desired_gain = self.desired_gain.min(1.0);
            }
            // A 64-sample control interval makes the expensive gain math
            // independent of the host's variable block size.
            self.until_update = 64;
        }
        self.until_update -= 1;
        self.gain = smooth(
            self.gain,
            self.desired_gain,
            if self.desired_gain < self.gain {
                self.gain_attack
            } else {
                self.gain_release
            },
        );
        // Sample-peak guard without lookahead or added audio latency.
        let safe_gain = self
            .gain
            .min(PEAK_LIMIT / (left.abs().max(right.abs()).max(1e-12)));
        (left * safe_gain, right * safe_gain)
    }
}

// Minimal VST2 ABI. Only replacing-mode float processing is advertised.
type Dispatcher = unsafe extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;
type Process = unsafe extern "C" fn(*mut AEffect, *const *const f32, *const *mut f32, i32);
type SetParameter = unsafe extern "C" fn(*mut AEffect, i32, f32);
type GetParameter = unsafe extern "C" fn(*mut AEffect, i32) -> f32;
type ProcessDouble = unsafe extern "C" fn(*mut AEffect, *const *const f64, *const *mut f64, i32);

#[repr(C)]
pub struct AEffect {
    magic: i32,
    dispatcher: Dispatcher,
    process: Option<Process>,
    set_parameter: SetParameter,
    get_parameter: GetParameter,
    programs: i32,
    parameters: i32,
    inputs: i32,
    outputs: i32,
    flags: i32,
    reserved1: isize,
    reserved2: isize,
    latency: i32,
    real_qualities: i32,
    offline_qualities: i32,
    io_ratio: f32,
    object: *mut c_void,
    user: *mut c_void,
    unique_id: i32,
    version: i32,
    process_replacing: Process,
    process_double_replacing: Option<ProcessDouble>,
    future: [u8; 56],
}

struct Instance {
    parameter: [AtomicU32; 4],
    rate: AtomicU32,
    reset: AtomicBool,
    // The host serializes audio callbacks per instance. Control callbacks
    // use atomics exclusively and never take ownership of the audio state.
    dsp: UnsafeCell<AudioProcessor>,
}

struct AudioProcessor {
    dynamics: Dynamics,
    noise: NoiseSuppressor,
    noise_active: bool,
}

impl AudioProcessor {
    fn new(rate: f32) -> Self {
        Self {
            dynamics: Dynamics::new(rate),
            noise: NoiseSuppressor::new(rate),
            noise_active: false,
        }
    }

    fn reset(&mut self, rate: f32, noise_active: bool) {
        self.dynamics = Dynamics::new(rate);
        self.noise.reset(rate);
        self.noise_active = noise_active;
    }

    fn frame(&mut self, left: f32, right: f32, controls: &Controls, strength: f32) -> (f32, f32) {
        // Reduce the estimated noise floor before gating and normalization,
        // so the leveler does not amplify the original noise.
        let (left, right) = if strength > 0.0 {
            self.noise.frame(left, right, strength)
        } else {
            (left, right)
        };
        let allow_boost = strength == 0.0 || self.noise.speech_present();
        let (left, right) = self.dynamics.frame(left, right, controls, allow_boost);
        if strength > 0.0 {
            // Spectral filtering can slightly increase instantaneous peaks
            // even while reducing energy, so protect the output independently
            // of whether level normalization is enabled.
            let gain = (PEAK_LIMIT / left.abs().max(right.abs()).max(1e-12)).min(1.0);
            (left * gain, right * gain)
        } else {
            (left, right)
        }
    }
}

impl Instance {
    fn new() -> Self {
        Self {
            parameter: [
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0.5_f32.to_bits()),
                AtomicU32::new(0),
            ],
            rate: AtomicU32::new(48_000_f32.to_bits()),
            reset: AtomicBool::new(true),
            dsp: UnsafeCell::new(AudioProcessor::new(48_000.0)),
        }
    }

    fn parameter(&self, index: usize) -> f32 {
        self.parameter
            .get(index)
            .map_or(0.0, |p| f32::from_bits(p.load(Ordering::Relaxed)))
    }
}

unsafe fn instance<'a>(effect: *mut AEffect) -> Option<&'a Instance> {
    effect
        .as_ref()
        .and_then(|effect| (effect.object as *const Instance).as_ref())
}

unsafe fn write_string(destination: *mut c_void, bytes: &[u8]) -> isize {
    if destination.is_null() {
        return 0;
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), destination.cast::<u8>(), bytes.len());
    *destination.cast::<u8>().add(bytes.len()) = 0;
    1
}

unsafe extern "C" fn dispatch(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    value: isize,
    data: *mut c_void,
    option: f32,
) -> isize {
    match opcode {
        0 => 1, // open
        1 => {
            // close; the host has stopped processing
            if !effect.is_null() {
                let effect = Box::from_raw(effect);
                drop(Box::from_raw(effect.object.cast::<Instance>()));
            }
            1
        }
        5 => write_string(data, b"Default"),
        6 => write_string(data, if index == 2 { b"dBFS" } else { b"%" }),
        7 => {
            // short parameter display, without allocating audio-thread memory
            let Some(state) = instance(effect) else {
                return 0;
            };
            let number = if index == 2 {
                (-60.0 + 40.0 * state.parameter(2)).round() as i32
            } else {
                (state.parameter(index as usize) * 100.0).round() as i32
            };
            let mut bytes = [0_u8; 4];
            let abs = number.unsigned_abs();
            let mut offset = 0;
            if number < 0 {
                bytes[0] = b'-';
                offset = 1;
            }
            if abs >= 100 {
                bytes[offset] = b'0' + (abs / 100) as u8;
                offset += 1;
            }
            if abs >= 10 {
                bytes[offset] = b'0' + ((abs / 10) % 10) as u8;
                offset += 1;
            }
            bytes[offset] = b'0' + (abs % 10) as u8;
            write_string(data, &bytes[..=offset])
        }
        8 => PARAMETER_NAMES
            .get(index as usize)
            .map_or(0, |name| write_string(data, name)),
        10 => {
            // sample rate
            if let Some(state) = instance(effect) {
                if option.is_finite() && (8_000.0..=384_000.0).contains(&option) {
                    state.rate.store(option.to_bits(), Ordering::Relaxed);
                    state.reset.store(true, Ordering::Release);
                }
            }
            1
        }
        11 => 1, // no block-size-dependent allocations
        12 => {
            // resume/suspend
            if value != 0 {
                if let Some(state) = instance(effect) {
                    state.reset.store(true, Ordering::Release);
                    // APO configures the parameters before resuming the effect.
                    // Disabling noise processing keeps the original zero-delay path.
                    (*effect).latency = if state.parameter(3) > 0.0 {
                        noise_suppression::window_size(f32::from_bits(
                            state.rate.load(Ordering::Relaxed),
                        )) as i32
                    } else {
                        0
                    };
                }
            }
            1
        }
        26 => isize::from((0..4).contains(&index)), // automatable
        35 => 1,                                    // effect category
        45 | 48 => write_string(data, b"OpenRazer Dynamics"),
        47 => write_string(data, b"OpenRazer"),
        49 => 2000,
        58 => 2400,   // interface version
        71 | 72 => 1, // start/stop process
        _ => 0,
    }
}

unsafe extern "C" fn set_parameter(effect: *mut AEffect, index: i32, value: f32) {
    if let Some(state) = instance(effect) {
        if let Some(parameter) = state.parameter.get(index as usize) {
            if value.is_finite() {
                parameter.store(value.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            }
        }
    }
}

unsafe extern "C" fn get_parameter(effect: *mut AEffect, index: i32) -> f32 {
    instance(effect).map_or(0.0, |state| state.parameter(index as usize))
}

unsafe extern "C" fn process(
    effect: *mut AEffect,
    input: *const *const f32,
    output: *const *mut f32,
    frames: i32,
) {
    let Some(state) = instance(effect) else {
        return;
    };
    if frames <= 0 || input.is_null() || output.is_null() {
        return;
    }
    let (left_in, right_in, left_out, right_out) = (*input, *input.add(1), *output, *output.add(1));
    if left_in.is_null() || right_in.is_null() || left_out.is_null() || right_out.is_null() {
        return;
    }
    let dsp = &mut *state.dsp.get();
    let noise_strength = state.parameter(3);
    if state.reset.swap(false, Ordering::AcqRel) || dsp.noise_active != (noise_strength > 0.0) {
        dsp.reset(
            f32::from_bits(state.rate.load(Ordering::Relaxed)),
            noise_strength > 0.0,
        );
    }
    let controls = Controls {
        level: state.parameter(0),
        gate: state.parameter(1) >= 0.5,
        threshold: 10_f32.powf((-60.0 + 40.0 * state.parameter(2)) / 20.0),
    };
    for frame in 0..frames as usize {
        // Read both channels before writing in case the host processes in place.
        let (left, right) = dsp.frame(
            *left_in.add(frame),
            *right_in.add(frame),
            &controls,
            noise_strength,
        );
        *left_out.add(frame) = left;
        *right_out.add(frame) = right;
    }
}

#[no_mangle]
pub extern "C" fn VSTPluginMain(_host: Option<Dispatcher>) -> *mut AEffect {
    let state = Box::into_raw(Box::new(Instance::new()));
    Box::into_raw(Box::new(AEffect {
        magic: i32::from_be_bytes(*b"VstP"),
        dispatcher: dispatch,
        process: None,
        set_parameter,
        get_parameter,
        programs: 1,
        parameters: 4,
        inputs: 2,
        outputs: 2,
        flags: 1 << 4,
        reserved1: 0,
        reserved2: 0,
        latency: 0,
        real_qualities: 0,
        offline_qualities: 0,
        io_ratio: 1.0,
        object: state.cast(),
        user: ptr::null_mut(),
        unique_id: i32::from_be_bytes(*b"ORD2"),
        version: 2000,
        process_replacing: process,
        process_double_replacing: None,
        future: [0; 56],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(dsp: &mut Dynamics, controls: Controls, amplitude: f32, seconds: usize) -> f32 {
        let rate = dsp.rate as usize;
        let mut sum = 0.0;
        for i in 0..rate * seconds {
            let sample = amplitude * (std::f32::consts::TAU * 1000.0 * i as f32 / dsp.rate).sin();
            let (left, right) = dsp.frame(sample, sample * 0.5, &controls, true);
            assert!((right - left * 0.5).abs() < 1e-6);
            if i >= rate * (seconds - 1) {
                sum += left * left;
            }
        }
        (sum / rate as f32).sqrt()
    }

    #[test]
    fn normalization_reduces_loud_quiet_difference() {
        for rate in [44_100.0, 48_000.0, 96_000.0] {
            let mut dsp = Dynamics::new(rate);
            let control = Controls {
                level: 1.0,
                gate: false,
                threshold: 0.01,
            };
            let quiet = rms(&mut dsp, control, 0.06, 6);
            let loud = rms(&mut dsp, control, 0.4, 6);
            assert!(quiet > 0.075 && quiet < 0.13, "{quiet}");
            assert!(loud > 0.075 && loud < 0.13, "{loud}");
            assert!((quiet - loud).abs() < 0.03);
        }
    }

    #[test]
    fn silence_and_peaks_remain_safe() {
        let mut dsp = Dynamics::new(48_000.0);
        let control = Controls {
            level: 1.0,
            gate: false,
            threshold: 0.01,
        };
        assert!(rms(&mut dsp, control, 0.0001, 4) < 0.0001);
        assert!(rms(&mut dsp, control, 0.04, 4) > 0.05);
        for input in [1.0, 4.0, -4.0, f32::NAN, f32::INFINITY] {
            let (l, r) = dsp.frame(input, input, &control, true);
            assert!(l.is_finite() && r.is_finite() && l.abs() <= 0.981 && r.abs() <= 0.981);
        }
    }

    #[test]
    fn gate_closes_below_threshold_and_opens_for_voice() {
        let mut dsp = Dynamics::new(48_000.0);
        let control = Controls {
            level: 0.0,
            gate: true,
            threshold: 0.01,
        };
        assert!(rms(&mut dsp, control, 0.003, 2) < 0.00001);
        assert!(rms(&mut dsp, control, 0.12, 2) > 0.08);
        assert!(rms(&mut dsp, control, 0.003, 3) < 0.00001);
    }

    #[test]
    fn disabled_processor_is_transparent() {
        let mut dsp = Dynamics::new(48_000.0);
        let control = Controls {
            level: 0.0,
            gate: false,
            threshold: 0.01,
        };
        assert_eq!(dsp.frame(0.5, -0.75, &control, true), (0.5, -0.75));
    }

    #[test]
    fn normalization_does_not_restore_suppressed_background_noise() {
        let rate = 48_000.0;
        let mut noise_only = AudioProcessor::new(rate);
        let mut leveled = AudioProcessor::new(rate);
        let separate = Controls {
            level: 0.0,
            gate: false,
            threshold: 0.01,
        };
        let combined = Controls {
            level: 1.0,
            ..separate
        };
        let mut seed = 42_u32;
        let mut noise_energy = 0.0;
        let mut leveled_energy = 0.0;
        for i in 0..rate as usize * 5 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let sample = ((seed >> 8) as f32 / 16_777_216.0 - 0.5) * 0.06
                + 0.018 * (std::f32::consts::TAU * 120.0 * i as f32 / rate).sin();
            let (n, _) = noise_only.frame(sample, 0.0, &separate, 1.0);
            let (l, _) = leveled.frame(sample, 0.0, &combined, 1.0);
            if i >= rate as usize * 4 {
                noise_energy += n * n;
                leveled_energy += l * l;
            }
        }
        assert!(
            leveled_energy <= noise_energy * 1.2,
            "{leveled_energy} > {noise_energy}"
        );
        let mut noise_energy = 0.0;
        let mut leveled_energy = 0.0;
        let mut phase = 0.0;
        for i in 0..rate as usize * 3 {
            // A changing harmonic signal models voiced speech; a stationary
            // sine wave is itself a noise source the estimator should learn.
            let time = i as f32 / rate;
            let frequency = 140.0 + 25.0 * (std::f32::consts::TAU * 1.3 * time).sin();
            phase += std::f32::consts::TAU * frequency / rate;
            let voice =
                0.04 * phase.sin() + 0.025 * (3.0 * phase).sin() + 0.02 * (7.0 * phase).sin();
            let (n, _) = noise_only.frame(voice, 0.0, &separate, 1.0);
            let (l, _) = leveled.frame(voice, 0.0, &combined, 1.0);
            if i >= rate as usize * 2 {
                noise_energy += n * n;
                leveled_energy += l * l;
            }
        }
        assert!(
            leveled_energy > noise_energy * 1.25,
            "{leveled_energy} <= {noise_energy}"
        );
    }
}
