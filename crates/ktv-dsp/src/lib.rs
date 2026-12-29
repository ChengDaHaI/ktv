//! Karaoke vocal effects engine.
//!
//! Signal path:
//!
//! ```text
//! mic 1 ─ trim ─ low cut ─ howl notches ─ gate ─ auto-tune ─ compressor ─ EQ ─┐
//! mic 2 ─ (same) ─────────────────────────────────────────────────────────────┴─ frequency shift ─┬─ dry ────┐
//!                                                                                                 ├─ echo ───┼─ master ─ limiter ─ out
//!                                                                                                 └─ reverb ─┘
//! ```
//!
//! Nothing here allocates or blocks after [`Engine::new`], so
//! [`Engine::process`] is safe to call from a real-time audio thread.

pub mod biquad;
pub mod dynamics;
pub mod echo;
pub mod engine;
pub mod howl;
pub mod params;
pub mod reverb;
pub mod shifter;
pub mod spectrum;
pub mod tune;
pub mod util;

pub use engine::{Engine, Meters};
pub use params::{
    EQ_BANDS, EQ_MAIN, EqBand, Listening, MIC_COUNT, MicParams, Params, Setup, Sound, VoiceEq, limits, main_bands,
    presets,
};
pub use spectrum::{Detail, Scope, Spectrum};
