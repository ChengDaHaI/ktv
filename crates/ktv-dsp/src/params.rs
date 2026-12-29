//! Everything the user can adjust, and the built-in presets.

use serde::{Deserialize, Deserializer, Serialize};
use std::ops::RangeInclusive;

pub const MIC_COUNT: usize = 2;
/// Bands of the voice EQ. The outer two are shelves, which move everything
/// below or above them. The others are bells.
pub const EQ_BANDS: usize = 8;
/// The bands that the presets use. The rest start out flat.
pub const EQ_MAIN: [usize; 5] = [0, 1, 3, 5, 7];
const EQ_START_HZ: [f32; EQ_BANDS] = [100.0, 250.0, 500.0, 1000.0, 2000.0, 3500.0, 6000.0, 10_000.0];
const EQ_START_OCTAVES: f32 = 1.5;

/// How far each control goes.
pub mod limits {
    use std::ops::RangeInclusive as Range;

    /// Anything shown in percent, apart from the echo's repeats.
    pub const LEVEL: Range<f32> = 0.0..=1.0;
    pub const MIC_GAIN_DB: Range<f32> = -24.0..=24.0;
    pub const MASTER_DB: Range<f32> = -40.0..=12.0;
    pub const SHIFT_HZ: Range<f32> = 0.0..=8.0;
    pub const LOW_CUT_HZ: Range<f32> = 40.0..=300.0;
    pub const GATE_DB: Range<f32> = -70.0..=-20.0;
    pub const EQ_HZ: Range<f32> = 50.0..=16_000.0;
    pub const EQ_DB: Range<f32> = -12.0..=12.0;
    pub const EQ_OCTAVES: Range<f32> = 0.2..=4.0;
    pub const ECHO_TIME_MS: Range<f32> = 40.0..=800.0;
    pub const ECHO_REPEAT: Range<f32> = 0.0..=0.85;
    pub const ECHO_TONE_HZ: Range<f32> = 1000.0..=12_000.0;
    pub const REVERB_TIME_S: Range<f32> = 0.3..=6.0;
    pub const REVERB_PRE_MS: Range<f32> = 0.0..=120.0;
    pub const REVERB_TONE_HZ: Range<f32> = 1500.0..=14_000.0;
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    pub hz: f32,
    pub db: f32,
    /// How wide the bell is. Shelves ignore it.
    pub octaves: f32,
}

pub type VoiceEq = [EqBand; EQ_BANDS];

/// An EQ with gains for the main bands only.
pub fn main_bands(db: [f32; EQ_MAIN.len()]) -> VoiceEq {
    let mut eq = EQ_START_HZ.map(|hz| EqBand { hz, db: 0.0, octaves: EQ_START_OCTAVES });
    for (band, db) in EQ_MAIN.into_iter().zip(db) {
        eq[band].db = db;
    }
    eq
}

/// Version 0.1.0 saved only the gains of the main bands.
fn read_eq<'de, D: Deserializer<'de>>(from: D) -> Result<VoiceEq, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Bands(VoiceEq),
        Gains([f32; EQ_MAIN.len()]),
    }
    Ok(match Saved::deserialize(from)? {
        Saved::Bands(eq) => eq,
        Saved::Gains(db) => main_bands(db),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Listening {
    /// The mics can hear the output, so the feedback guard runs.
    Speakers,
    /// No feedback path, so the voice skips the guard.
    Headphones,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MicParams {
    pub on: bool,
    pub gain_db: f32,
}

impl Default for MicParams {
    fn default() -> Self {
        Self { on: true, gain_db: 0.0 }
    }
}

/// Settings tied to the room and the gear. Presets leave these alone.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Setup {
    pub mics: [MicParams; MIC_COUNT],
    pub listening: Listening,
    pub auto_notch: bool,
    /// Upward shift that delays howl, in hertz. 0 is off.
    pub shift_hz: f32,
    pub master_db: f32,
    /// Key of the song for auto-tune: 0 is C, 11 is B. `None` allows every note.
    pub key: Option<u8>,
    pub minor: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            mics: [MicParams::default(), MicParams { on: false, gain_db: 0.0 }],
            listening: Listening::Speakers,
            auto_notch: true,
            shift_hz: 3.0,
            master_db: -6.0,
            key: None,
            minor: false,
        }
    }
}

/// The vocal sound. A preset is one of these.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sound {
    pub low_cut_hz: f32,
    pub gate: bool,
    pub gate_db: f32,
    /// Auto-tune strength from 0 (off) to 1 (robotic).
    pub tune: f32,
    /// 0 to 1.
    pub compress: f32,
    #[serde(alias = "eq_db", deserialize_with = "read_eq")]
    pub eq: VoiceEq,
    /// Levels run from 0 to 1.
    pub voice: f32,
    pub echo: f32,
    pub echo_time_ms: f32,
    /// How much of each repeat feeds the next, 0 to 0.9.
    pub echo_repeat: f32,
    pub echo_tone_hz: f32,
    pub reverb: f32,
    pub reverb_time_s: f32,
    pub reverb_pre_ms: f32,
    pub reverb_tone_hz: f32,
}

impl Default for Sound {
    fn default() -> Self {
        presets()[0].1
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    pub setup: Setup,
    pub sound: Sound,
    /// Plain voice for comparison. The low cut, feedback guard and limiter stay on.
    #[serde(skip)]
    pub bypass: bool,
}

impl Params {
    /// Brings every value within reach of its control, for settings from a file.
    pub fn limited(mut self) -> Self {
        fn keep(value: &mut f32, range: RangeInclusive<f32>) {
            *value = value.clamp(*range.start(), *range.end());
        }
        let Self { setup, sound, .. } = &mut self;
        setup.mics.iter_mut().for_each(|mic| keep(&mut mic.gain_db, limits::MIC_GAIN_DB));
        keep(&mut setup.shift_hz, limits::SHIFT_HZ);
        keep(&mut setup.master_db, limits::MASTER_DB);
        setup.key = setup.key.map(|key| key % 12);
        for band in &mut sound.eq {
            keep(&mut band.hz, limits::EQ_HZ);
            keep(&mut band.db, limits::EQ_DB);
            keep(&mut band.octaves, limits::EQ_OCTAVES);
        }
        for level in [&mut sound.tune, &mut sound.compress, &mut sound.voice, &mut sound.echo, &mut sound.reverb] {
            keep(level, limits::LEVEL);
        }
        keep(&mut sound.low_cut_hz, limits::LOW_CUT_HZ);
        keep(&mut sound.gate_db, limits::GATE_DB);
        keep(&mut sound.echo_time_ms, limits::ECHO_TIME_MS);
        keep(&mut sound.echo_repeat, limits::ECHO_REPEAT);
        keep(&mut sound.echo_tone_hz, limits::ECHO_TONE_HZ);
        keep(&mut sound.reverb_time_s, limits::REVERB_TIME_S);
        keep(&mut sound.reverb_pre_ms, limits::REVERB_PRE_MS);
        keep(&mut sound.reverb_tone_hz, limits::REVERB_TONE_HZ);
        self
    }
}

/// Built-in sounds. The first is the default.
pub fn presets() -> [(&'static str, Sound); 8] {
    let classic = Sound {
        low_cut_hz: 100.0,
        gate: true,
        gate_db: -50.0,
        tune: 0.0,
        compress: 0.45,
        eq: main_bands([0.0, -2.0, 0.0, 2.0, 2.0]),
        voice: 1.0,
        echo: 0.45,
        echo_time_ms: 210.0,
        echo_repeat: 0.42,
        echo_tone_hz: 4500.0,
        reverb: 0.45,
        reverb_time_s: 1.8,
        reverb_pre_ms: 25.0,
        reverb_tone_hz: 6000.0,
    };
    [
        ("KTV Classic", classic),
        (
            "Ballad",
            Sound {
                compress: 0.5,
                eq: main_bands([0.0, -2.5, -1.0, 2.0, 3.5]),
                echo: 0.4,
                echo_time_ms: 340.0,
                echo_repeat: 0.35,
                echo_tone_hz: 3500.0,
                reverb: 0.6,
                reverb_time_s: 2.8,
                reverb_pre_ms: 40.0,
                ..classic
            },
        ),
        (
            "Pop",
            Sound {
                low_cut_hz: 120.0,
                compress: 0.6,
                eq: main_bands([-1.0, -3.0, 0.0, 3.0, 4.0]),
                echo: 0.32,
                echo_time_ms: 160.0,
                echo_repeat: 0.25,
                echo_tone_hz: 6000.0,
                reverb: 0.38,
                reverb_time_s: 1.3,
                reverb_pre_ms: 15.0,
                reverb_tone_hz: 8000.0,
                ..classic
            },
        ),
        (
            "Rock",
            Sound {
                low_cut_hz: 120.0,
                compress: 0.75,
                eq: main_bands([0.0, 0.0, 1.5, 4.0, 1.0]),
                echo: 0.42,
                echo_time_ms: 110.0,
                echo_repeat: 0.15,
                echo_tone_hz: 5000.0,
                reverb: 0.3,
                reverb_time_s: 0.9,
                reverb_pre_ms: 5.0,
                ..classic
            },
        ),
        (
            "Concert Hall",
            Sound {
                echo: 0.3,
                echo_time_ms: 280.0,
                echo_repeat: 0.3,
                reverb: 0.72,
                reverb_time_s: 3.8,
                reverb_pre_ms: 55.0,
                reverb_tone_hz: 5000.0,
                ..classic
            },
        ),
        (
            "Auto-Tune",
            Sound {
                low_cut_hz: 120.0,
                tune: 1.0,
                compress: 0.65,
                eq: main_bands([-1.0, -3.0, 0.0, 3.0, 4.0]),
                echo: 0.35,
                echo_time_ms: 250.0,
                echo_repeat: 0.3,
                echo_tone_hz: 6000.0,
                reverb: 0.4,
                reverb_time_s: 1.6,
                reverb_tone_hz: 8000.0,
                ..classic
            },
        ),
        (
            "Host / Speech",
            Sound {
                low_cut_hz: 130.0,
                compress: 0.6,
                eq: main_bands([-2.0, -2.0, 0.0, 3.0, 1.0]),
                echo: 0.0,
                reverb: 0.15,
                reverb_time_s: 0.6,
                reverb_pre_ms: 0.0,
                ..classic
            },
        ),
        (
            "Natural",
            Sound {
                compress: 0.25,
                eq: main_bands([0.0; 5]),
                echo: 0.0,
                reverb: 0.3,
                reverb_time_s: 1.0,
                reverb_pre_ms: 10.0,
                ..classic
            },
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_leave_every_built_in_sound_alone() {
        for (name, sound) in presets() {
            let params = Params { sound, ..Default::default() };
            assert_eq!(params.limited(), params, "{name}");
        }
    }
}
