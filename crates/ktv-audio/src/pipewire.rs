//! Linux backend.
//!
//! PipeWire mixes the sound of all apps, so music from other apps keeps playing on
//! the same device. The mic and the speakers are two streams in one group. PipeWire
//! runs a group in step and corrects for clocks that drift apart, so the voice comes
//! in, passes the engine and goes out again within one cycle.

use crate::{Config, Device, Devices, Shared, Stream};
use ktv_dsp::Engine;
use pipewire::core::CoreRc;
use pipewire::loop_::Timeout;
use pipewire::main_loop::MainLoopRc;
use pipewire::metadata::Metadata;
use pipewire::properties::{PropertiesBox, properties};
use pipewire::spa::param::ParamType;
use pipewire::spa::param::audio::{AudioFormat, AudioInfoRaw, MAX_CHANNELS};
use pipewire::spa::pod::{Object, Pod, Value, serialize::PodSerializer};
use pipewire::spa::sys::{SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR};
use pipewire::spa::utils::{Direction, SpaTypes};
use pipewire::stream::{Stream as PipeStream, StreamFlags, StreamRc, StreamState, Time};
use pipewire::{keys, types::ObjectType};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const SAMPLE: usize = size_of::<f32>();
const STEREO: usize = 2 * SAMPLE;
/// The cycle to ask for. Half of this left gaps while the processor was busy.
/// PipeWire picks another one if the device or another app needs it.
const LATENCY: &str = "256/48000";
/// Most frames worked on at once. Longer blocks are split.
const LONGEST: usize = 8192;
/// Frames that may stay behind after a cycle. PipeWire hands out slightly uneven
/// blocks when it has to convert the sample rate.
const SLACK: usize = 32;
const WAIT: Duration = Duration::from_millis(50);
/// Give up when there was no answer, or no sound, for this long.
const PATIENCE: Duration = Duration::from_secs(3);

type Res<T> = Result<T, pipewire::Error>;

pub fn devices() -> Result<Devices, String> {
    let (main_loop, core) = connect()?;
    list(&main_loop, &core)
}

fn connect() -> Result<(MainLoopRc, CoreRc), String> {
    pipewire::init();
    let open = || -> Res<_> {
        let main_loop = MainLoopRc::new(None)?;
        let core = pipewire::context::ContextRc::new(&main_loop, None)?.connect_rc(None)?;
        Ok((main_loop, core))
    };
    open().map_err(|e| format!("Could not reach PipeWire, which KTV needs for sound on Linux: {e}"))
}

/// Handles events until `done` says so. Returns false if that took too long.
fn wait_until(main_loop: &MainLoopRc, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() > PATIENCE {
            return false;
        }
        main_loop.loop_().iterate(Timeout::Finite(WAIT));
    }
    true
}

fn list(main_loop: &MainLoopRc, core: &CoreRc) -> Result<Devices, String> {
    let failed = |e| format!("Could not list audio devices: {e}");
    let found = Rc::new(RefCell::new(Devices::default()));
    let defaults = Rc::new(RefCell::new([const { None::<String> }; 2]));
    // Kept until the end, because dropping it would stop the answers.
    let metadata = Rc::new(RefCell::new(None));

    let registry = core.get_registry_rc().map_err(failed)?;
    let weak = registry.downgrade();
    let _globals = registry
        .add_listener_local()
        .global({
            let (found, defaults, metadata) = (found.clone(), defaults.clone(), metadata.clone());
            move |global| {
                let Some(props) = global.props else { return };
                if global.type_ == ObjectType::Node {
                    let Some(id) = props.get(*keys::NODE_NAME) else { return };
                    let name = props.get(*keys::NODE_DESCRIPTION).or(props.get(*keys::NODE_NICK)).unwrap_or(id);
                    let device = Device { id: id.into(), name: name.into(), is_default: false };
                    let mut found = found.borrow_mut();
                    let class = props.get(*keys::MEDIA_CLASS).unwrap_or_default();
                    // The class may go on, as in "Audio/Source/Virtual".
                    let mut class = class.split('/');
                    match (class.next(), class.next()) {
                        (Some("Audio"), Some("Source")) => found.inputs.push(device),
                        (Some("Audio"), Some("Sink")) => found.outputs.push(device),
                        (Some("Audio"), Some("Duplex")) => {
                            found.inputs.push(device.clone());
                            found.outputs.push(device);
                        }
                        _ => {}
                    }
                } else if global.type_ == ObjectType::Metadata && props.get("metadata.name") == Some("default") {
                    let Some(Ok(object)) = weak.upgrade().map(|registry| registry.bind::<Metadata, _>(global)) else {
                        return;
                    };
                    let defaults = defaults.clone();
                    let listener = object
                        .add_listener_local()
                        .property(move |_, key, _, value| {
                            let place = match key {
                                Some("default.audio.source") => 0,
                                Some("default.audio.sink") => 1,
                                _ => return 0,
                            };
                            defaults.borrow_mut()[place] = value.and_then(device_in);
                            0
                        })
                        .register();
                    // The listener first, so that it is also dropped first.
                    *metadata.borrow_mut() = Some((listener, object));
                }
            }
        })
        .register();
    // The first round brings the devices, and the second one says which are the defaults.
    for _ in 0..2 {
        round_trip(main_loop, core)?;
    }

    let mut found = found.take();
    let [input, output] = defaults.take();
    for (list, default) in [(&mut found.inputs, input), (&mut found.outputs, output)] {
        for device in list {
            device.is_default = default.as_ref() == Some(&device.id);
        }
    }
    Ok(found)
}

/// Reads the device id out of `{"name":"..."}`.
fn device_in(value: &str) -> Option<String> {
    Some(serde_json::from_str::<serde_json::Value>(value).ok()?.get("name")?.as_str()?.into())
}

/// Waits until PipeWire has answered all requests so far.
fn round_trip(main_loop: &MainLoopRc, core: &CoreRc) -> Result<(), String> {
    let asked = core.sync(0).map_err(|e| format!("Could not list audio devices: {e}"))?;
    let answered = Rc::new(Cell::new(false));
    let _listener = core
        .add_listener_local()
        .done({
            let answered = answered.clone();
            move |id, seq| answered.set(answered.get() || (id == pipewire::core::PW_ID_CORE && seq == asked))
        })
        .register();
    if wait_until(main_loop, || answered.get()) { Ok(()) } else { Err("PipeWire did not answer.".into()) }
}

/// Finds the chosen device, or the default one if none is chosen.
fn find(list: &[Device], id: Option<&str>) -> Result<Device, String> {
    let found = match id {
        Some(id) => list.iter().find(|d| d.id == id).ok_or("It is not connected."),
        None => list.iter().find(|d| d.is_default).or(list.first()).ok_or("There is none."),
    };
    found.cloned().map_err(Into::into)
}

/// Settings for a stream that shows up as KTV in the system's sound settings.
fn describe(id: Option<&str>) -> PropertiesBox {
    let group = format!("ktv-{}", std::process::id());
    let mut props = properties! {
        *keys::MEDIA_TYPE => "Audio",
        *keys::MEDIA_ROLE => "Production",
        *keys::NODE_NAME => "KTV",
        *keys::NODE_GROUP => group.as_str(),
        *keys::NODE_LINK_GROUP => group.as_str(),
        *keys::NODE_LATENCY => LATENCY,
    };
    if let Some(id) = id {
        // Another device than the chosen one could be a surprise, so stop instead.
        props.insert(*keys::TARGET_OBJECT, id);
        props.insert("node.dont-fallback", "true");
        props.insert(*keys::NODE_DONT_RECONNECT, "true");
    }
    props
}

fn open(stream: &StreamRc, direction: Direction, format: AudioInfoRaw, flags: StreamFlags) -> Res<()> {
    let object = Value::Object(Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: format.into(),
    });
    let bytes = PodSerializer::serialize(std::io::Cursor::new(vec![]), &object).expect("fits in memory").0.into_inner();
    let mut params = [Pod::from_bytes(&bytes).expect("is a whole object")];
    let flags = flags | StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS;
    stream.connect(direction, None, flags, &mut params)
}

/// Both streams' work. It runs on PipeWire's audio thread, first the mic's part and then
/// the speakers', so neither ever waits for the lock.
struct Voice {
    shared: Arc<Shared>,
    engine: Engine,
    rate: u32,
    channels: usize,
    mic: Vec<f32>,
    stereo: Vec<f32>,
    /// Finished sound on its way to the speakers.
    ready: VecDeque<f32>,
    cycles: u32,
    /// Where the clock should be when the next cycle starts.
    next_tick: Option<u64>,
    mic_delay: f32,
}

impl Voice {
    fn new(shared: Arc<Shared>, rate: u32, channels: usize) -> Self {
        Self {
            engine: shared.engine(rate as f32),
            shared,
            rate,
            channels,
            // Everything the audio thread touches is allocated here, since allocating can stall.
            mic: vec![0.0; LONGEST * channels],
            stereo: vec![0.0; LONGEST * 2],
            ready: VecDeque::with_capacity(LONGEST * 4),
            cycles: 0,
            next_tick: None,
            mic_delay: 0.0,
        }
    }

    fn count_glitch(&self) {
        // Start-up is always a little uneven, so only count gaps after that.
        if self.cycles > 50 {
            self.shared.glitches.fetch_add(1, Relaxed);
        }
    }

    /// Takes sound from the mic and runs the effects on it.
    fn listen(&mut self, mic: &PipeStream) {
        let mut frames = 0;
        while let Some(mut buffer) = mic.dequeue_buffer() {
            let Some(data) = buffer.datas_mut().first_mut() else { continue };
            let (start, size) = (data.chunk().offset() as usize, data.chunk().size() as usize);
            if let Some(bytes) = data.data().and_then(|all| all.get(start..start + size)) {
                frames += self.sing(bytes);
            }
        }
        if let Ok(time) = mic.time() {
            self.mic_delay = delay_ms(&time);
            // The clock jumps ahead when a cycle had to be skipped.
            if self.next_tick.is_some_and(|next| time.ticks() > next + SLACK as u64) {
                self.count_glitch();
            }
            let ticks = frames as u64 * time.rate().denom as u64 / self.rate as u64;
            self.next_tick = Some(time.ticks() + ticks);
        }
    }

    /// Returns the number of frames.
    fn sing(&mut self, bytes: &[u8]) -> usize {
        for bytes in bytes.chunks(self.mic.len() * SAMPLE) {
            let frames = bytes.len() / (self.channels * SAMPLE);
            if frames == 0 {
                break;
            }
            let mic = &mut self.mic[..frames * self.channels];
            for (s, b) in mic.iter_mut().zip(bytes.as_chunks::<SAMPLE>().0) {
                *s = f32::from_le_bytes(*b);
            }
            let stereo = &mut self.stereo[..frames * 2];
            self.shared.process(&mut self.engine, mic, self.channels, stereo, self.rate as f32);
            if self.ready.len() + stereo.len() > self.ready.capacity() {
                // Nobody is listening. Growing the queue would allocate.
                self.ready.clear();
            }
            self.ready.extend(&*stereo);
        }
        bytes.len() / (self.channels * SAMPLE)
    }

    /// Hands finished sound to the speakers. Returns the number of frames.
    fn play(&mut self, speaker: &PipeStream) -> Option<usize> {
        let mut buffer = speaker.dequeue_buffer()?;
        let wanted = buffer.requested() as usize;
        let data = buffer.datas_mut().first_mut()?;
        let bytes = data.data()?;
        let room = bytes.len() / STEREO;
        let frames = if wanted == 0 { room } else { wanted.min(room) };
        self.fill(&mut bytes[..frames * STEREO]);
        let chunk = data.chunk_mut();
        *chunk.offset_mut() = 0;
        *chunk.stride_mut() = STEREO as i32;
        *chunk.size_mut() = (frames * STEREO) as u32;
        if let Ok(time) = speaker.time() {
            self.show_delay(&time);
        }
        Some(frames)
    }

    fn fill(&mut self, bytes: &mut [u8]) {
        let wanted = bytes.len() / SAMPLE;
        if self.ready.len() > wanted + SLACK * 2 {
            // The speakers missed a cycle. Playing the rest late would add delay for good.
            self.ready.drain(..self.ready.len() - wanted);
            self.count_glitch();
        }
        let gap = wanted.saturating_sub(self.ready.len());
        if gap > 0 {
            self.count_glitch();
        }
        let (silence, sound) = bytes.split_at_mut(gap * SAMPLE);
        silence.fill(0);
        for (b, s) in sound.as_chunks_mut::<SAMPLE>().0.iter_mut().zip(self.ready.drain(..wanted - gap)) {
            *b = s.to_le_bytes();
        }
        self.cycles = self.cycles.saturating_add(1);
    }

    fn show_delay(&self, time: &Time) {
        let ms = self.mic_delay + delay_ms(time) + self.ready.len() as f32 * 500.0 / self.rate as f32;
        let shown = f32::from_bits(self.shared.buffered_ms.load(Relaxed));
        let shown = if shown == 0.0 { ms } else { shown + (ms - shown) * 0.02 };
        self.shared.buffered_ms.store(shown.to_bits(), Relaxed);
    }
}

/// Time between a stream and its device.
fn delay_ms(time: &Time) -> f32 {
    let rate = time.rate();
    time.delay().max(0) as f32 * 1000.0 * rate.num as f32 / rate.denom.max(1) as f32
}

fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn run(config: &Config, shared: &Arc<Shared>, announce: impl FnOnce(Stream)) -> Result<(), String> {
    let (main_loop, core) = connect()?;
    let found = list(&main_loop, &core)?;
    let no_mic = |e: &dyn std::fmt::Display| format!("Could not open the microphone: {e}");
    let no_speaker = |e: &dyn std::fmt::Display| format!("Could not open the speaker output: {e}");
    let input = find(&found.inputs, config.input.as_deref()).map_err(|e| no_mic(&e))?;
    let output = find(&found.outputs, config.output.as_deref()).map_err(|e| no_speaker(&e))?;

    let mic = StreamRc::new(core.clone(), "Microphone", describe(config.input.as_deref())).map_err(|e| no_mic(&e))?;
    let speaker =
        StreamRc::new(core.clone(), "Voice", describe(config.output.as_deref())).map_err(|e| no_speaker(&e))?;

    let voice = Arc::new(Mutex::new(None::<Voice>));
    // Cycles played so far, and the length of the latest one.
    let progress = Arc::new((AtomicU32::new(0), AtomicU32::new(0)));
    // The mic runs first, and waking the speakers before they are open would crash.
    let speaker_open = Arc::new(AtomicBool::new(false));
    // The rate and the number of channels that PipeWire settled on.
    let agreed = Rc::new(Cell::new(None::<(u32, usize)>));
    let failure = Rc::new(RefCell::new(None::<String>));
    let fail = |stream: &'static str| {
        let failure = failure.clone();
        move |old: StreamState, new: StreamState| {
            let reason = match new {
                // The device is the stream's target, so without one it was unplugged.
                StreamState::Error(reason) if !reason.contains("target") => reason,
                StreamState::Unconnected if old == StreamState::Unconnected => return,
                StreamState::Error(_) | StreamState::Unconnected => "It was disconnected.".into(),
                _ => return,
            };
            failure.borrow_mut().get_or_insert(format!("{stream} stopped: {reason}"));
        }
    };

    let mic_failed = fail("The microphone");
    let mic_listener = mic
        .add_local_listener::<()>()
        .state_changed(move |_, _, old, new| mic_failed(old, new))
        .param_changed({
            let (voice, agreed, shared) = (voice.clone(), agreed.clone(), shared.clone());
            move |_, _, id, param| {
                let mut format = AudioInfoRaw::new();
                let is_format = id == ParamType::Format.as_raw();
                if is_format && param.is_some_and(|p| format.parse(p).is_ok()) && format.channels() > 0 {
                    let (rate, channels) = (format.rate(), format.channels() as usize);
                    agreed.set(Some((rate, channels)));
                    let new = Voice::new(shared.clone(), rate, channels);
                    let old = lock(&voice).replace(new);
                    drop(old);
                }
            }
        })
        .process({
            let (voice, speaker, speaker_open) = (voice.clone(), speaker.clone(), speaker_open.clone());
            move |mic, _| {
                if let Some(voice) = &mut *lock(&voice) {
                    voice.listen(mic);
                }
                // Even without new sound, because the speakers wait for this.
                if speaker_open.load(Acquire) {
                    _ = speaker.trigger_process();
                }
            }
        })
        .register()
        .map_err(|e| no_mic(&e))?;

    let speaker_failed = fail("The speaker output");
    let speaker_listener = speaker
        .add_local_listener::<()>()
        .state_changed(move |_, _, old, new| speaker_failed(old, new))
        .process({
            let (voice, progress) = (voice.clone(), progress.clone());
            move |speaker, _| {
                if let Some(voice) = &mut *lock(&voice)
                    && let Some(frames) = voice.play(speaker)
                {
                    progress.1.store(frames as u32, Relaxed);
                    progress.0.fetch_add(1, Relaxed);
                }
            }
        })
        .register()
        .map_err(|e| no_speaker(&e))?;

    let work = || -> Result<(), String> {
        let failed = || failure.borrow_mut().take();
        // Without a rate and channels, PipeWire offers the device's own.
        let mut format = AudioInfoRaw::new();
        format.set_format(AudioFormat::F32LE);
        open(&mic, Direction::Input, format, StreamFlags::empty()).map_err(|e| no_mic(&e))?;
        wait_until(&main_loop, || agreed.get().is_some() || failure.borrow().is_some());
        if let Some(reason) = failed() {
            return Err(reason);
        }
        let Some((rate, channels)) = agreed.get() else {
            return Err(no_mic(&"It did not respond."));
        };

        format.set_rate(rate);
        format.set_channels(2);
        let mut sides = [0; MAX_CHANNELS];
        sides[..2].copy_from_slice(&[SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR]);
        format.set_position(sides);
        open(&speaker, Direction::Output, format, StreamFlags::TRIGGER).map_err(|e| no_speaker(&e))?;
        speaker_open.store(true, Release);

        let mut announce = Some(announce);
        let (mut seen, mut since) = (0, Instant::now());
        while !shared.stop.load(Relaxed) {
            main_loop.loop_().iterate(Timeout::Finite(WAIT));
            if let Some(reason) = failed() {
                return Err(reason);
            }
            if agreed.get().is_some_and(|(new, _)| new != rate) {
                return Err("Audio stopped: the sample rate changed.".into());
            }
            let now = progress.0.load(Relaxed);
            if now != seen {
                (seen, since) = (now, Instant::now());
                if let Some(announce) = announce.take() {
                    let period = progress.1.load(Relaxed);
                    announce(Stream {
                        input: input.name.clone(),
                        output: output.name.clone(),
                        sample_rate: rate,
                        input_channels: channels,
                        input_period: period,
                        output_period: period,
                    });
                }
            } else if since.elapsed() > PATIENCE {
                return Err("Audio stopped: no sound came from the microphone.".into());
            }
        }
        Ok(())
    };
    let result = work();
    // The mic first, because it wakes the speakers. This takes both off the audio thread,
    // so nothing below can be in use there.
    _ = mic.disconnect();
    _ = speaker.disconnect();
    drop((mic_listener, speaker_listener));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_devices_are_read_from_what_pipewire_says() {
        assert_eq!(device_in(r#"{"name":"alsa_input.usb-Mic"}"#).as_deref(), Some("alsa_input.usb-Mic"));
        for odd in ["", "{}", "null", r#"{"name":7}"#, "alsa_input.usb-Mic"] {
            assert_eq!(device_in(odd), None);
        }
    }

    #[test]
    fn a_chosen_device_must_be_there_and_the_default_comes_first_otherwise() {
        let device = |id: &str, is_default| Device { id: id.into(), name: id.into(), is_default };
        let list = [device("a", false), device("b", true)];
        assert_eq!(find(&list, Some("a")).unwrap().id, "a");
        assert_eq!(find(&list, None).unwrap().id, "b");
        assert_eq!(find(&list[..1], None).unwrap().id, "a");
        assert!(find(&list, Some("gone")).is_err());
        assert!(find(&[], None).is_err());
    }
}
