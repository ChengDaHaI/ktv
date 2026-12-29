mod common;
use common::*;
use ktv_dsp::reverb::Reverb;
use ktv_dsp::{Detail, EQ_BANDS, Engine, Params, Scope, Spectrum, main_bands, presets, spectrum};

fn tail(x: &[f32], secs: f32) -> &[f32] {
    &x[x.len() - (secs * SR) as usize..]
}

#[test]
fn neutral_settings_leave_the_voice_alone() {
    let x = sine(1000.0, 0.25, 1.0);
    let (l, r) = run(&mut Engine::new(SR, neutral()), &x);
    let gain = rms_db(tail(&l, 0.5)) - rms_db(tail(&x, 0.5));
    assert!(gain.abs() < 0.1, "gain {gain} dB");
    assert_eq!(l, r);
}

#[test]
fn eq_bands_hit_their_gain() {
    for band in 0..EQ_BANDS {
        let mut p = neutral();
        p.sound.eq[band].db = 6.0;
        // Shelves only reach full gain beyond their corner.
        let hz = [40.0, 250.0, 500.0, 1000.0, 2000.0, 3500.0, 6000.0, 18_000.0][band];
        let x = sine(hz, 0.1, 1.0);
        let flat = rms_db(tail(&run(&mut Engine::new(SR, neutral()), &x).0, 0.5));
        let boosted = rms_db(tail(&run(&mut Engine::new(SR, p), &x).0, 0.5));
        let gain = boosted - flat;
        assert!((gain - 6.0).abs() < 0.8, "band {band}: {gain} dB");
    }
}

#[test]
fn a_bell_goes_where_it_is_put_and_keeps_its_width() {
    let gain = |octaves: f32, hz: f32| {
        let mut p = neutral();
        (p.sound.eq[2].hz, p.sound.eq[2].db, p.sound.eq[2].octaves) = (3000.0, -12.0, octaves);
        let bands = Engine::eq_coefs(SR, &p.sound.eq);
        let heard = rms_db(tail(&run(&mut Engine::new(SR, p), &sine(hz, 0.1, 1.0)).0, 0.5));
        let flat = rms_db(tail(&run(&mut Engine::new(SR, neutral()), &sine(hz, 0.1, 1.0)).0, 0.5));
        let drawn: f32 = bands.iter().map(|b| b.response_db(SR, hz)).sum();
        assert!((heard - flat - drawn).abs() < 0.2, "{hz} Hz: {} dB, but the graph says {drawn}", heard - flat);
        heard - flat
    };
    for octaves in [0.3, 1.5] {
        let depth = gain(octaves, 3000.0);
        assert!((depth + 12.0).abs() < 0.3, "{octaves} octaves: {depth} dB in the middle");
    }
    let (narrow, wide) = (gain(0.3, 2000.0), gain(1.5, 2000.0));
    assert!(narrow > -1.0 && wide < -7.0, "at 2 kHz: narrow {narrow} dB, wide {wide} dB");
}

#[test]
fn the_spectrum_shows_the_voice_after_the_eq() {
    for detail in [Detail::NORMAL, Detail::FINE] {
        shows_the_voice_after_the_eq(detail);
    }
}

fn shown_at(levels: &[f32], hz: f32) -> f32 {
    let gap = |i: &usize| (spectrum::hz_at(*i as f32 / (levels.len() - 1) as f32) - hz).abs();
    levels[(0..levels.len()).min_by(|a, b| gap(a).total_cmp(&gap(b))).unwrap()]
}

#[test]
fn the_fine_spectrum_tells_close_notes_apart() {
    let dip = |detail: Detail| {
        let (scope, mut spectrum) = (Scope::default(), Spectrum::new(SR, detail));
        for (a, b) in sine(100.0, 0.1, 0.5).iter().zip(sine(130.0, 0.1, 0.5)) {
            scope.push(a + b);
        }
        (0..60).for_each(|_| spectrum.update(&scope, 0.016));
        let at = |hz| shown_at(spectrum.levels(), hz);
        at(100.0).min(at(130.0)) - at(115.0)
    };
    let (normal, fine) = (dip(Detail::NORMAL), dip(Detail::FINE));
    assert!(fine > 20.0 && fine > normal + 15.0, "dips by {fine} dB, and by {normal} dB without the detail");
}

fn shows_the_voice_after_the_eq(detail: Detail) {
    let (scope, mut p) = (Scope::default(), neutral());
    p.sound.eq[3].db = 6.0;
    let mut engine = Engine::new(SR, p);
    engine.show_on(scope.clone());
    let mut spectrum = Spectrum::new(SR, detail);
    let mut watch = |engine: &mut Engine, x: &[f32]| {
        for block in x.chunks(800) {
            run(engine, block);
            spectrum.update(&scope, 800.0 / SR);
        }
        spectrum.levels().to_vec()
    };
    // -20 dB in, plus the 6 dB boost.
    let levels = watch(&mut engine, &sine(1000.0, 0.1, 1.0));
    let tone = shown_at(&levels, 1000.0);
    assert!((tone + 14.0).abs() < 1.5, "1 kHz shows as {tone} dB");
    for hz in [100.0, 500.0, 2000.0, 8000.0] {
        assert!(shown_at(&levels, hz) < -80.0, "{hz} Hz shows as {} dB", shown_at(&levels, hz));
    }
    let quiet = watch(&mut engine, &vec![0.0; 2 * SR as usize]);
    assert!(quiet.iter().all(|db| *db < -110.0), "silence still shows");
}

#[test]
fn low_cut_removes_rumble_and_keeps_voice() {
    let mut p = neutral();
    p.sound.low_cut_hz = 100.0;
    let gain = |hz| {
        let x = sine(hz, 0.25, 1.0);
        rms_db(tail(&run(&mut Engine::new(SR, p), &x).0, 0.5)) - rms_db(&x)
    };
    let (rumble, voice) = (gain(40.0), gain(220.0));
    assert!(rumble < -28.0, "40 Hz only down to {rumble} dB");
    assert!(voice > -0.5, "220 Hz lost {voice} dB");
}

#[test]
fn gate_closes_on_room_noise_and_opens_for_voice() {
    let mut p = neutral();
    p.sound.gate = true;
    p.sound.gate_db = -45.0;
    let mut noise = Noise(3);
    let quiet: Vec<f32> = (0..SR as usize).map(|_| noise.next() * 0.002).collect();
    let mut engine = Engine::new(SR, p);
    let (out, _) = run(&mut engine, &quiet);
    let drop = rms_db(tail(&out, 0.3)) - rms_db(tail(&quiet, 0.3));
    assert!(drop < -30.0, "noise only fell {drop} dB");
    let voice = vowel(220.0, 30.0, [700.0, 1200.0, 2600.0], 0.25, 0.5);
    let (out, _) = run(&mut engine, &voice);
    let loss = rms_db(tail(&out, 0.3)) - rms_db(tail(&voice, 0.3));
    assert!(loss.abs() < 0.5, "voice changed by {loss} dB");
}

#[test]
fn compressor_narrows_the_gap_between_loud_and_quiet() {
    let mut p = neutral();
    p.sound.compress = 0.6;
    let level = |amp| rms_db(tail(&run(&mut Engine::new(SR, p), &sine(440.0, amp, 1.0)).0, 0.4));
    let gap = level(0.7) - level(0.07);
    assert!((5.0..14.0).contains(&gap), "20 dB gap became {gap} dB");
}

#[test]
fn echo_repeats_at_the_set_time_and_fades() {
    let mut p = neutral();
    p.sound.voice = 0.0;
    p.sound.echo = 1.0;
    p.sound.echo_time_ms = 200.0;
    p.sound.echo_repeat = 0.5;
    let mut engine = Engine::new(SR, p);
    // Let the delay time and levels settle before the click.
    run(&mut engine, &vec![0.0; SR as usize * 2]);
    let mut x = vec![0.0; SR as usize];
    x[0] = 0.8;
    let (l, _) = run(&mut engine, &x);
    let peak_in = |from_ms: f32, to_ms: f32| {
        let (a, b) = ((from_ms * 48.0) as usize, (to_ms * 48.0) as usize);
        let (i, v) = l[a..b].iter().enumerate().max_by(|p, q| p.1.abs().total_cmp(&q.1.abs())).unwrap();
        ((a + i) as f32 / 48.0, v.abs())
    };
    let (t1, a1) = peak_in(10.0, 300.0);
    let (t2, a2) = peak_in(300.0, 500.0);
    assert!((t1 - 200.0).abs() < 1.0, "first repeat at {t1} ms");
    assert!((t2 - 400.0).abs() < 1.5, "second repeat at {t2} ms");
    assert!(a2 < a1 * 0.6 && a2 > a1 * 0.2, "repeats went {a1} -> {a2}");
}

/// Seconds to fall 60 dB, from the slope between -5 and -35 dB of the energy decay.
fn measured_decay(time_s: f32) -> f32 {
    let mut reverb = Reverb::new(SR);
    reverb.set(time_s, 0.0, 20_000.0);
    for _ in 0..SR as usize {
        reverb.process(0.0);
    }
    let n = (SR * time_s * 1.2) as usize;
    let mut energy: Vec<f64> =
        (0..n).map(|i| (reverb.process(if i == 0 { 1.0 } else { 0.0 }).0 as f64).powi(2)).collect();
    for i in (0..n - 1).rev() {
        energy[i] += energy[i + 1];
    }
    let at = |db: f64| energy.iter().position(|e| 10.0 * (e / energy[0]).log10() < db).unwrap() as f32 / SR;
    (at(-35.0) - at(-5.0)) * 2.0
}

#[test]
fn reverb_decays_in_the_set_time() {
    for set in [0.8, 1.8, 3.8] {
        let got = measured_decay(set);
        assert!((got / set - 1.0).abs() < 0.15, "set {set} s, measured {got} s");
    }
}

#[test]
fn reverb_loudness_is_steady_across_times() {
    let mut noise = Noise(11);
    let x: Vec<f32> = (0..SR as usize * 6).map(|_| noise.next() * 0.2).collect();
    let mut levels = vec![];
    for time in [0.6, 1.8, 3.8] {
        let mut reverb = Reverb::new(SR);
        reverb.set(time, 20.0, 6000.0);
        let wet: Vec<f32> = x.iter().map(|v| reverb.process(*v).0).collect();
        levels.push(rms_db(tail(&wet, 2.0)) - rms_db(&x));
    }
    println!("wet level against dry: {levels:?} dB");
    let spread = levels.iter().fold(f32::MIN, |a, b| a.max(*b)) - levels.iter().fold(f32::MAX, |a, b| a.min(*b));
    assert!(spread < 3.0, "levels {levels:?}");
    assert!(levels.iter().all(|l| (-9.0..3.0).contains(l)), "levels {levels:?}");
}

#[test]
fn every_preset_stays_under_the_ceiling_when_shouted_into() {
    let ceiling = 10f32.powf(-1.0 / 20.0) + 1e-4;
    let shout = vowel(300.0, 40.0, [800.0, 1300.0, 2700.0], 1.0, 2.0);
    for (name, sound) in presets() {
        let mut p = Params { sound, ..Params::default() };
        p.setup.master_db = 12.0;
        p.setup.mics[0].gain_db = 12.0;
        let (l, r) = run(&mut Engine::new(SR, p), &shout);
        let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak <= ceiling, "{name} peaked at {peak}");
        assert!(rms_db(&l) > -20.0, "{name} came out at {} dB", rms_db(&l));
    }
}

#[test]
fn turning_a_control_does_not_click() {
    let x = sine(200.0, 0.2, 1.0);
    let mut engine = Engine::new(SR, neutral());
    run(&mut engine, &x);
    let mut p = neutral();
    p.setup.master_db = -12.0;
    p.setup.shift_hz = 3.0;
    p.sound.eq = main_bands([6.0, -6.0, 6.0, -6.0, 6.0]);
    // Moving a band sideways or reshaping it must be as smooth as turning it up.
    p.sound.eq[1].hz = 600.0;
    p.sound.eq[3].octaves = 0.3;
    p.sound.low_cut_hz = 150.0;
    engine.set_params(p);
    let (l, _) = run(&mut engine, &x);
    let step = l.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    // The steepest slope of the sine itself, plus the 6 dB boost.
    let natural = 0.2 * std::f32::consts::TAU * 200.0 / SR * 2.0;
    assert!(step < natural * 1.3, "jump of {step}, sine moves {natural}");
}

#[test]
fn recovers_from_a_broken_input_sample() {
    let mut engine = Engine::new(SR, Params::default());
    // A voice, since the guard would rightly notch a pure tone.
    let voice = vowel(220.0, 30.0, [700.0, 1200.0, 2600.0], 0.3, 0.5);
    let mut x = voice.clone();
    x[5000] = f32::NAN;
    let (l, r) = run(&mut engine, &x);
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    let after = run(&mut engine, &voice).0;
    assert!(rms_db(tail(&after, 0.2)) > -30.0, "engine stayed silent");
}

#[test]
fn second_mic_is_mixed_in_only_when_on() {
    let mut p = neutral();
    p.setup.mics[0].on = false;
    let x: Vec<f32> = sine(500.0, 0.25, 0.5).iter().flat_map(|v| [0.0, *v]).collect();
    let level = |p| {
        let mut engine = Engine::new(SR, p);
        let mut out = vec![0.0; x.len()];
        for (i, o) in x.chunks(BLOCK * 2).zip(out.chunks_mut(BLOCK * 2)) {
            engine.process(i, 2, o);
        }
        rms_db(&out[out.len() / 2..])
    };
    assert!(level(p) < -100.0);
    p.setup.mics[1].on = true;
    assert!((level(p) - rms_db(&sine(500.0, 0.25, 0.5))).abs() < 0.2);
}
