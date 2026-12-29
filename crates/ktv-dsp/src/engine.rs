//! Ties the effects together into the full signal path.

use crate::biquad::{Biquad, Coefs};
use crate::dynamics::{Compressor, Gate, Limiter};
use crate::echo::Echo;
use crate::howl::{HowlGuard, MAX_NOTCHES};
use crate::params::{EQ_BANDS, Listening, MIC_COUNT, Params, VoiceEq};
use crate::reverb::Reverb;
use crate::shifter::FrequencyShifter;
use crate::spectrum::Scope;
use crate::tune::{Note, Tuner};
use crate::util::{Smoother, db_to_gain, gain_to_db, one_pole};

/// Filter settings and notch depths update once per this many samples.
const TICK: usize = 32;
const CEILING_DB: f32 = -1.0;
/// Share of the echo that also goes to the reverb, so repeats sit in the same room.
const ECHO_TO_REVERB: f32 = 0.3;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MicMeters {
    /// Highest input sample since the last read, before any processing.
    pub peak: f32,
    pub gate_open: bool,
    pub reduction_db: f32,
    /// What auto-tune hears and where it is moving it. `None` between notes or when off.
    pub note: Option<Note>,
    /// Frequency in hertz and depth in dB. Unused slots are (0, 0).
    pub notches: [(f32, f32); MAX_NOTCHES],
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Meters {
    pub mics: [MicMeters; MIC_COUNT],
    pub out_peak: [f32; 2],
    pub limiter_db: f32,
}

struct MicStrip {
    gain: Smoother,
    low_cut: [Biquad; 2],
    howl: HowlGuard,
    gate: Gate,
    tuner: Tuner,
    comp: Compressor,
    eq: [Biquad; EQ_BANDS],
    peak: f32,
}

impl MicStrip {
    fn new(sr: f32) -> Self {
        Self {
            gain: Smoother::new(0.0, 15.0, sr),
            low_cut: [Biquad::new(Coefs::IDENTITY); 2],
            howl: HowlGuard::new(sr),
            gate: Gate::new(sr),
            tuner: Tuner::new(sr),
            comp: Compressor::new(sr),
            eq: [Biquad::new(Coefs::IDENTITY); EQ_BANDS],
            peak: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.peak = self.peak.max(x.abs());
        let x = x * self.gain.step();
        let x = self.low_cut.iter_mut().fold(x, |x, f| f.process(x));
        let x = self.gate.process(self.howl.process(x));
        let x = self.comp.process(self.tuner.process(x));
        self.eq.iter_mut().fold(x, |x, f| f.process(x))
    }
}

pub struct Engine {
    sr: f32,
    params: Params,
    silent: bool,
    mics: [MicStrip; MIC_COUNT],
    low_cut_hz: f32,
    eq: VoiceEq,
    glide: f32,
    until_tick: usize,
    shifter: FrequencyShifter,
    echo: Echo,
    reverb: Reverb,
    voice: Smoother,
    echo_level: Smoother,
    reverb_level: Smoother,
    master: Smoother,
    limiter: Limiter,
    out_peak: [f32; 2],
    limiter_low: f32,
    scope: Scope,
}

impl Engine {
    pub fn new(sample_rate: f32, params: Params) -> Self {
        let sr = sample_rate;
        let level = || Smoother::new(0.0, 20.0, sr);
        let mut engine = Self {
            sr,
            params,
            silent: false,
            mics: std::array::from_fn(|_| MicStrip::new(sr)),
            low_cut_hz: params.sound.low_cut_hz,
            eq: params.sound.eq,
            glide: one_pole(30.0, sr / TICK as f32),
            until_tick: 0,
            shifter: FrequencyShifter::new(sr),
            echo: Echo::new(sr),
            reverb: Reverb::new(sr),
            voice: level(),
            echo_level: level(),
            reverb_level: level(),
            // Starts at zero, so opening the audio device fades in.
            master: level(),
            limiter: Limiter::new(CEILING_DB, sr),
            out_peak: [0.0; 2],
            limiter_low: 1.0,
            scope: Scope::default(),
        };
        engine.apply();
        engine.update_filters();
        engine
    }

    /// Sends the voice to `scope`, so that another thread can draw it.
    pub fn show_on(&mut self, scope: Scope) {
        self.scope = scope;
    }

    pub fn set_params(&mut self, params: Params) {
        if params != self.params {
            self.params = params;
            self.apply();
        }
    }

    /// Fades the output to silence (or back) without touching the settings.
    pub fn set_silent(&mut self, silent: bool) {
        self.silent = silent;
        self.apply();
    }

    fn apply(&mut self) {
        let Params { setup, sound, bypass } = self.params;
        let speakers = setup.listening == Listening::Speakers;
        for (strip, mic) in self.mics.iter_mut().zip(setup.mics) {
            strip.gain.set(if mic.on { db_to_gain(mic.gain_db) } else { 0.0 });
            strip.gate.set(sound.gate && !bypass, sound.gate_db);
            strip.tuner.set(if bypass { 0.0 } else { sound.tune }, setup.key, setup.minor);
            strip.comp.set(if bypass { 0.0 } else { sound.compress });
            strip.howl.set_enabled(speakers && setup.auto_notch);
        }
        self.shifter.set(if speakers { setup.shift_hz } else { 0.0 });
        self.echo.set(sound.echo_time_ms, sound.echo_repeat, sound.echo_tone_hz);
        self.reverb.set(sound.reverb_time_s, sound.reverb_pre_ms, sound.reverb_tone_hz);
        // Squaring makes a level control feel even along its travel.
        let wet = |v: f32| if bypass { 0.0 } else { v * v };
        self.voice.set(if bypass { 1.0 } else { sound.voice * sound.voice });
        self.echo_level.set(wet(sound.echo));
        self.reverb_level.set(wet(sound.reverb));
        self.master.set(if self.silent { 0.0 } else { db_to_gain(setup.master_db) });
    }

    fn update_filters(&mut self) {
        let sound = &self.params.sound;
        self.low_cut_hz += (sound.low_cut_hz - self.low_cut_hz) * self.glide;
        for (now, set) in self.eq.iter_mut().zip(sound.eq) {
            let db = if self.params.bypass { 0.0 } else { set.db };
            now.hz += (set.hz - now.hz) * self.glide;
            now.db += (db - now.db) * self.glide;
            now.octaves += (set.octaves - now.octaves) * self.glide;
        }
        // Two sections with these Q values make a fourth-order Butterworth filter.
        let low_cut = [0.541, 1.307].map(|q| Coefs::high_pass(self.sr, self.low_cut_hz, q));
        let eq = Self::eq_coefs(self.sr, &self.eq);
        for strip in &mut self.mics {
            strip.low_cut.iter_mut().zip(low_cut).for_each(|(f, c)| f.coefs = c);
            strip.eq.iter_mut().zip(eq).for_each(|(f, c)| f.coefs = c);
            strip.howl.tick(TICK as f32 / self.sr);
        }
    }

    pub fn eq_coefs(sr: f32, eq: &VoiceEq) -> [Coefs; EQ_BANDS] {
        const LAST: usize = EQ_BANDS - 1;
        std::array::from_fn(|i| match (i, eq[i]) {
            (0, band) => Coefs::low_shelf(sr, band.hz, band.db),
            (LAST, band) => Coefs::high_shelf(sr, band.hz, band.db),
            (_, band) => {
                let q = 0.5 / (std::f32::consts::LN_2 * 0.5 * band.octaves.clamp(0.05, 8.0)).sinh();
                Coefs::peak(sr, band.hz, q, band.db)
            }
        })
    }

    /// Reads interleaved `input` and writes interleaved stereo to `output`.
    /// Input channel 1 is mic 1 and channel 2 is mic 2. Further channels are ignored.
    pub fn process(&mut self, input: &[f32], channels: usize, output: &mut [f32]) {
        debug_assert_eq!(input.len() / channels, output.len() / 2);
        let used = channels.min(MIC_COUNT);
        for (frame, out) in input.chunks_exact(channels).zip(output.as_chunks_mut::<2>().0) {
            if self.until_tick == 0 {
                self.until_tick = TICK;
                self.update_filters();
            }
            self.until_tick -= 1;

            let mut voice = 0.0;
            for (strip, x) in self.mics.iter_mut().zip(&frame[..used]) {
                voice += strip.process(*x);
            }
            self.scope.push(voice);
            let voice = self.shifter.process(voice);

            let (echo_l, echo_r) = self.echo.process(voice);
            let echo_level = self.echo_level.step();
            let send = voice + (echo_l + echo_r) * 0.5 * echo_level * ECHO_TO_REVERB;
            let (rev_l, rev_r) = self.reverb.process(send);
            let reverb_level = self.reverb_level.step();
            let dry = voice * self.voice.step();
            let master = self.master.step();
            let (l, r) = self.limiter.process(
                (dry + echo_l * echo_level + rev_l * reverb_level) * master,
                (dry + echo_r * echo_level + rev_r * reverb_level) * master,
            );
            self.limiter_low = self.limiter_low.min(self.limiter.gain());
            self.out_peak = [self.out_peak[0].max(l.abs()), self.out_peak[1].max(r.abs())];
            *out = [l, r];
        }
        if output.iter().any(|v| !v.is_finite()) {
            // Never send garbage to the speakers. Start again from a clean state.
            output.fill(0.0);
            let (silent, scope) = (self.silent, self.scope.clone());
            *self = Self::new(self.sr, self.params);
            self.show_on(scope);
            self.set_silent(silent);
        }
    }

    /// Current levels. Peaks cover the time since the previous call.
    pub fn meters(&mut self) -> Meters {
        let meters = Meters {
            mics: std::array::from_fn(|i| {
                let strip = &mut self.mics[i];
                MicMeters {
                    peak: std::mem::take(&mut strip.peak),
                    gate_open: strip.gate.is_open(),
                    reduction_db: strip.comp.reduction_db(),
                    note: strip.tuner.note(),
                    notches: strip.howl.active(),
                }
            }),
            out_peak: std::mem::take(&mut self.out_peak),
            limiter_db: gain_to_db(self.limiter_low),
        };
        self.limiter_low = 1.0;
        meters
    }
}
