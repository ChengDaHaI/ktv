//! Closes the loop: speaker output goes through a simulated room back into the mic.
mod common;
use common::*;
use ktv_dsp::{Engine, Listening, Params};

/// Speaker-to-mic path: a direct arrival, then dense decaying reflections.
struct Room {
    taps: Vec<(usize, f32)>,
}

impl Room {
    fn new(seed: u32) -> Self {
        let mut noise = Noise(seed);
        let mut taps = vec![(300, 1.0)];
        for _ in 0..300 {
            let at = 400 + ((noise.next() * 0.5 + 0.5) * 9000.0) as usize;
            // 60 dB of decay in 0.4 s.
            taps.push((at, 0.35 * noise.next() * 10f32.powf(-3.0 * at as f32 / (0.4 * SR))));
        }
        Self { taps }
    }
}

/// Sings nothing: a short burst of noise starts the loop, then it is left alone.
/// Returns the mic signal.
fn simulate(room: &Room, loop_gain_db: f32, params: Params, secs: f32) -> Vec<f32> {
    let gain = 10f32.powf(loop_gain_db / 20.0);
    let mut engine = Engine::new(SR, params);
    let blocks = (secs * SR) as usize / BLOCK;
    // Output reaches the air two device periods after the mic heard the input.
    let latency = BLOCK * 2;
    let mut speaker = vec![0.0f32; blocks * BLOCK];
    let mut mic = vec![0.0f32; blocks * BLOCK];
    let mut noise = Noise(99);
    let (mut lp, mut hp) = (0.0f32, 0.0f32);
    let mut out = vec![0.0; BLOCK * 2];
    for b in 0..blocks {
        let block = b * BLOCK..(b + 1) * BLOCK;
        for i in block.clone() {
            let heard: f32 =
                room.taps.iter().filter_map(|(d, g)| i.checked_sub(d + latency).map(|j| speaker[j] * g)).sum();
            // Speakers and mics both roll off at the ends of the spectrum.
            lp += (heard * gain - lp) * 0.55;
            hp += (lp - hp) * 0.013;
            let burst = if i < SR as usize / 4 { noise.next() * 0.02 } else { 0.0 };
            mic[i] = (lp - hp + burst + noise.next() * 1e-5).clamp(-1.0, 1.0);
        }
        engine.process(&mic[block.clone()], 1, &mut out);
        for (s, o) in speaker[block].iter_mut().zip(out.iter().step_by(2)) {
            *s = *o;
        }
    }
    mic
}

fn guard(auto_notch: bool, shift_hz: f32) -> Params {
    let mut p = neutral();
    p.sound.low_cut_hz = 100.0;
    p.setup.listening = Listening::Speakers;
    p.setup.auto_notch = auto_notch;
    p.setup.shift_hz = shift_hz;
    p
}

/// Highest loop gain, in dB, where the room is quiet again at the end.
fn stable_gain(room: &Room, params: Params) -> f32 {
    let (mut low, mut high) = (-30.0f32, 20.0f32);
    while high - low > 0.25 {
        let mid = (low + high) * 0.5;
        let mic = simulate(room, mid, params, 6.0);
        let quiet = rms_db(&mic[mic.len() - SR as usize..]) < -45.0;
        if quiet { low = mid } else { high = mid }
    }
    low
}

fn check_room(seed: u32) {
    let room = Room::new(seed);
    let [off, notch, shift, both] = std::thread::scope(|s| {
        [guard(false, 0.0), guard(true, 0.0), guard(false, 3.0), guard(true, 3.0)]
            .map(|p| {
                s.spawn({
                    let room = &room;
                    move || stable_gain(room, p)
                })
            })
            .map(|h| h.join().unwrap())
    });
    println!(
        "room {seed}: extra gain before howl: notches {:+.1} dB, shift {:+.1} dB, both {:+.1} dB",
        notch - off,
        shift - off,
        both - off
    );
    assert!(notch - off > 2.0, "notches gained only {} dB", notch - off);
    assert!(both - off > 3.0, "full guard gained only {} dB", both - off);
}

#[test]
fn guard_adds_gain_before_howl_room_1() {
    check_room(1234);
}

#[test]
fn guard_adds_gain_before_howl_room_2() {
    check_room(98765);
}

#[test]
fn guard_adds_gain_before_howl_room_3() {
    check_room(424242);
}

/// Runs a voice through with the guard on and returns the most notches seen at once.
fn notches_on(voice: &[f32]) -> usize {
    let mut engine = Engine::new(SR, guard(true, 0.0));
    let mut out = vec![0.0; BLOCK * 2];
    let mut most = 0;
    for block in voice.as_chunks::<BLOCK>().0 {
        engine.process(block, 1, &mut out);
        most = most.max(engine.meters().mics[0].notches.iter().filter(|n| n.0 > 0.0).count());
    }
    most
}

/// Every semitone over three octaves, held dead straight and with vibrato.
fn check_vowel(name: &str, formants: [f32; 3]) {
    let mut wrong = vec![];
    for semitone in 0..36 {
        let f0 = 98.0 * 2f32.powf(semitone as f32 / 12.0);
        for vibrato in [0.0, 40.0] {
            if notches_on(&vowel(f0, vibrato, formants, 0.3, 1.2)) > 0 {
                wrong.push((f0.round(), vibrato));
            }
        }
    }
    assert!(wrong.is_empty(), "'{name}' set notches at (Hz, vibrato cents): {wrong:?}");
}

#[test]
fn guard_ignores_singing_ah() {
    check_vowel("ah", [700.0, 1200.0, 2600.0]);
}

#[test]
fn guard_ignores_singing_ee() {
    check_vowel("ee", [300.0, 2300.0, 3000.0]);
}

#[test]
fn guard_ignores_singing_oo() {
    check_vowel("oo", [320.0, 800.0, 2300.0]);
}

#[test]
fn guard_catches_a_steady_tone_quickly() {
    let mut engine = Engine::new(SR, guard(true, 0.0));
    let tone = sine(2350.0, 0.2, 1.5);
    let mut out = vec![0.0; BLOCK * 2];
    let mut caught = None;
    for (i, block) in tone.as_chunks::<BLOCK>().0.iter().enumerate() {
        engine.process(block, 1, &mut out);
        let hit = engine.meters().mics[0].notches.iter().find(|n| n.0 > 0.0).copied();
        if let (None, Some((hz, _))) = (caught, hit) {
            caught = Some(((i * BLOCK) as f32 / 48.0, hz));
        }
    }
    let (ms, hz) = caught.expect("never caught");
    println!("caught after {ms:.0} ms at {hz:.1} Hz");
    assert!(ms < 250.0, "took {ms} ms");
    assert!((hz - 2350.0).abs() < 3.0, "notch at {hz} Hz");
    let left = rms_db(&out);
    assert!(left < -35.0, "tone still at {left} dB");
}

#[test]
fn shifter_moves_pitch_up_by_the_set_amount() {
    let (l, _) = run(&mut Engine::new(SR, guard(false, 5.0)), &sine(1000.0, 0.25, 3.0));
    let end = &l[l.len() - 96_000..];
    let (up, stay, down) = (tone_db(end, 1005.0), tone_db(end, 1000.0), tone_db(end, 995.0));
    println!("+5 Hz {up:.1} dB, original {stay:.1} dB, -5 Hz {down:.1} dB");
    assert!((up + 12.0).abs() < 0.5, "shifted tone at {up} dB");
    assert!(stay < up - 35.0 && down < up - 35.0, "leakage: {stay} dB and {down} dB");
}
