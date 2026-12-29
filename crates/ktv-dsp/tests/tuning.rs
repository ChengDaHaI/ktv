mod common;
use common::*;
use ktv_dsp::tune::Tuner;
use std::f64::consts::TAU;

const AH: [f32; 3] = [700.0, 1200.0, 2600.0];
const EE: [f32; 3] = [300.0, 2300.0, 3000.0];
const OO: [f32; 3] = [320.0, 800.0, 2300.0];

fn hz(note: f32) -> f32 {
    440.0 * 2f32.powf((note - 69.0) / 12.0)
}

fn cents(a: f32, b: f32) -> f32 {
    1200.0 * (a / b).log2()
}

/// Frequency of the tone nearest `near`, from how far its phase turns in 5 ms.
fn measure_hz(x: &[f32], near: f32, window: usize) -> f32 {
    const STEP: usize = 240;
    let phase = |from: usize| {
        let (mut re, mut im) = (0.0, 0.0);
        for i in 0..window {
            let w = 0.5 - 0.5 * (TAU * i as f64 / window as f64).cos();
            let (s, c) = (TAU * near as f64 * (from + i) as f64 / SR as f64).sin_cos();
            re += x[from + i] as f64 * w * c;
            im -= x[from + i] as f64 * w * s;
        }
        f64::atan2(im, re)
    };
    let turn = (phase(STEP) - phase(0) + TAU / 2.0).rem_euclid(TAU) - TAU / 2.0;
    near + (turn / TAU * SR as f64 / STEP as f64) as f32
}

fn tune(x: &[f32], strength: f32, key: Option<u8>, minor: bool) -> Vec<f32> {
    let mut tuner = Tuner::new(SR);
    tuner.set(strength, key, minor);
    x.iter().map(|v| tuner.process(*v)).collect()
}

/// Sings off-key at many pitches and checks where the full-strength result lands.
fn check_vowel(name: &str, formants: [f32; 3]) {
    let (mut worst, mut worst_grit, mut sung_grit) = (0.0f32, -200.0f32, -200.0f32);
    for note in (43..=79).step_by(3) {
        for off in [-45.0, -20.0, 0.0, 30.0, 45.0] {
            let sung = hz(note as f32 + off / 100.0);
            let input = breathy_vowel(sung, 0.0, formants, 0.3, 1.2, 0.0);
            let out = tune(&input, 1.0, None, false);
            let end = &out[out.len() - 48_000 / 2..];
            let miss = cents(measure_hz(end, hz(note as f32), 9600), hz(note as f32));
            assert!(miss.abs() < 6.0, "'{name}' note {note} sung {off:+} cents landed {miss:+.1} cents off");
            worst = worst.max(miss.abs());

            // The largest corrections splice most often, so they are the roughest.
            if off.abs() == 45.0 {
                worst_grit = worst_grit.max(grit_db(end, hz(note as f32)));
                sung_grit = sung_grit.max(grit_db(&input[input.len() - end.len()..], sung));
            }
        }
    }
    println!(
        "'{name}': worst miss {worst:.1} cents, worst grit {worst_grit:.0} dB (already in the voice: {sung_grit:.0} dB)"
    );
    assert!(worst_grit < -35.0, "'{name}' grit at {worst_grit} dB");
}

/// Everything that is not a harmonic, against the whole signal. This is the roughness shifting adds.
fn grit_db(x: &[f32], near: f32) -> f32 {
    let f0 = measure_hz(x, near, 14_400);
    // Weighted like the tones it is compared with, or the ends of the clip would count as grit.
    let (mut energy, mut weight) = (0.0, 0.0);
    for (i, v) in x.iter().enumerate() {
        let w = (0.5 - 0.5 * (TAU * i as f64 / x.len() as f64).cos()).powi(2);
        energy += (*v as f64).powi(2) * w;
        weight += w;
    }
    let total = 2.0 * energy / weight;
    let tonal: f64 = (1..=(12_000.0 / f0) as usize).map(|h| 10f64.powf(tone_db(x, f0 * h as f32) as f64 / 10.0)).sum();
    (10.0 * ((total - tonal).max(1e-12) / total).log10()) as f32
}

#[test]
fn full_strength_lands_on_the_note_ah() {
    check_vowel("ah", AH);
}

#[test]
fn full_strength_lands_on_the_note_ee() {
    check_vowel("ee", EE);
}

#[test]
fn full_strength_lands_on_the_note_oo() {
    check_vowel("oo", OO);
}

#[test]
fn a_key_only_allows_its_own_notes() {
    // C sharp, a little sharp, is nearer to D than to C.
    let sung = vowel(hz(61.1), 0.0, AH, 0.3, 1.0);
    for (key, minor, lands) in
        [(Some(0), false, 62.0), (Some(1), false, 61.0), (Some(9), true, 62.0), (None, false, 61.0)]
    {
        let out = tune(&sung, 1.0, key, minor);
        let miss = cents(measure_hz(&out[24_000..], hz(lands), 9600), hz(lands));
        assert!(miss.abs() < 6.0, "key {key:?} minor {minor}: {miss} cents from note {lands}");
    }
}

/// How far the pitch swings, in cents, across 40 ms windows.
fn swing(x: &[f32], near: f32) -> f32 {
    let at: Vec<f32> =
        (24_000..x.len() - 2400).step_by(480).map(|i| cents(measure_hz(&x[i..], near, 1920), near)).collect();
    at.iter().copied().fold(f32::MIN, f32::max) - at.iter().copied().fold(f32::MAX, f32::min)
}

#[test]
fn strength_goes_from_keeping_vibrato_to_flattening_it() {
    let sung = vowel(hz(64.0), 45.0, AH, 0.3, 1.5);
    let near = hz(64.0);
    let natural = swing(&sung, near);
    let [gentle, half, full] = [0.25, 0.5, 1.0].map(|s| swing(&tune(&sung, s, None, false), near));
    println!("vibrato swing in cents: sung {natural:.0}, 25% {gentle:.0}, 50% {half:.0}, 100% {full:.0}");
    assert!(gentle > natural * 0.7, "gentle left {gentle} of {natural}");
    assert!(full < natural * 0.35, "full left {full} of {natural}");
    assert!(gentle > half && half > full);
}

#[test]
fn off_changes_nothing_at_all() {
    let sung = vowel(200.0, 30.0, AH, 0.3, 0.5);
    assert_eq!(tune(&sung, 0.0, None, false), sung);
}

#[test]
fn breath_and_consonants_pass_through_at_the_same_level() {
    let mut noise = Noise(5);
    let hiss: Vec<f32> = (0..SR as usize).map(|_| noise.next() * 0.1).collect();
    let out = tune(&hiss, 1.0, None, false);
    let change = rms_db(&out[9600..]) - rms_db(&hiss[9600..]);
    assert!(change.abs() < 1.5, "level changed by {change} dB");
}

#[test]
fn words_start_on_time() {
    // The start of each syllable shows how late the voice comes out.
    for note in [45.0, 57.0, 69.0] {
        let mut x = vec![0.0; 4800];
        x.extend(vowel(hz(note + 0.4), 0.0, AH, 0.3, 0.5));
        let out = tune(&x, 1.0, None, false);
        let start = |s: &[f32]| s.iter().position(|v| v.abs() > 0.02).unwrap() as f32 / 48.0;
        let delay = start(&out) - start(&x);
        println!("note {note}: {delay:.1} ms");
        assert!((0.0..8.0).contains(&delay), "{delay} ms");
    }
}

#[test]
fn moving_between_notes_never_clicks() {
    let mut sung = vec![];
    for note in [57.3, 60.4, 62.7, 55.2, 64.0] {
        sung.extend(vowel(hz(note), 20.0, OO, 0.3, 0.3));
        sung.extend(vec![0.0; 2400]);
    }
    let out = tune(&sung, 1.0, Some(0), false);
    let step = |x: &[f32]| x.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0, f32::max);
    let (before, after) = (step(&sung), step(&out));
    assert!(after < before * 1.6, "sharpest corner went from {before} to {after}");
}
