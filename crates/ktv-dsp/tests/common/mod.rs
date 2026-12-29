#![allow(dead_code)]
use ktv_dsp::{Engine, Listening, Params, Sound, main_bands, presets};
use std::f32::consts::TAU;

pub const SR: f32 = 48_000.0;
/// The period the Volt 2 runs at in low-latency shared mode.
pub const BLOCK: usize = 336;

/// Repeatable noise between -1 and 1.
pub struct Noise(pub u32);

impl Noise {
    pub fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

pub fn sine(hz: f32, amp: f32, secs: f32) -> Vec<f32> {
    (0..(secs * SR) as usize)
        .map(|i| amp * (std::f64::consts::TAU * hz as f64 * i as f64 / SR as f64).sin() as f32)
        .collect()
}

/// A sung vowel: harmonics shaped by three formants, with optional vibrato.
pub fn vowel(f0: f32, vibrato_cents: f32, formants: [f32; 3], amp: f32, secs: f32) -> Vec<f32> {
    breathy_vowel(f0, vibrato_cents, formants, amp, secs, 0.003)
}

pub fn breathy_vowel(f0: f32, vibrato_cents: f32, formants: [f32; 3], amp: f32, secs: f32, breath: f32) -> Vec<f32> {
    let mut phase = 0.0f32;
    let mut noise = Noise(7);
    let raw: Vec<f32> = (0..(secs * SR) as usize)
        .map(|i| {
            let t = i as f32 / SR;
            let f = f0 * 2f32.powf(vibrato_cents / 1200.0 * (TAU * 5.5 * t).sin());
            phase = (phase + f / SR).fract();
            let count = (9000.0 / f0) as usize;
            let tone: f32 = (1..=count)
                .map(|h| {
                    let hz = h as f32 * f0;
                    let shape: f32 =
                        formants.iter().zip([1.0, 0.6, 0.3]).map(|(c, a)| a / (1.0 + ((hz - c) / 90.0).powi(2))).sum();
                    (shape + 0.02) / (h as f32).sqrt() * (TAU * phase * h as f32).sin()
                })
                .sum();
            tone + breath * noise.next()
        })
        .collect();
    let peak = raw.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    raw.iter().map(|v| v * amp / peak).collect()
}

pub fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

pub fn rms_db(x: &[f32]) -> f32 {
    20.0 * rms(x).max(1e-9).log10()
}

/// Level of one frequency in `x`, where a full-scale sine reads 0 dB.
pub fn tone_db(x: &[f32], hz: f32) -> f32 {
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, v) in x.iter().enumerate() {
        let window = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / x.len() as f64).cos();
        let (s, c) = (std::f64::consts::TAU * hz as f64 * i as f64 / SR as f64).sin_cos();
        re += *v as f64 * window * c;
        im += *v as f64 * window * s;
    }
    (20.0 * ((re * re + im * im).sqrt() * 4.0 / x.len() as f64).max(1e-9).log10()) as f32
}

/// Every effect off, unity gain, headphones.
pub fn neutral() -> Params {
    let sound = Sound {
        low_cut_hz: 20.0,
        gate: false,
        compress: 0.0,
        eq: main_bands([0.0; 5]),
        voice: 1.0,
        echo: 0.0,
        reverb: 0.0,
        ..presets()[0].1
    };
    let mut p = Params { sound, ..Params::default() };
    p.setup.listening = Listening::Headphones;
    p.setup.master_db = 0.0;
    p
}

/// Runs mono mic 1 audio through the engine in device-sized blocks. Returns (left, right).
pub fn run(engine: &mut Engine, mono: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (Vec::with_capacity(mono.len()), Vec::with_capacity(mono.len()));
    for block in mono.chunks(BLOCK) {
        let mut out = vec![0.0; block.len() * 2];
        engine.process(block, 1, &mut out);
        l.extend(out.iter().step_by(2));
        r.extend(out.iter().skip(1).step_by(2));
    }
    (l, r)
}
