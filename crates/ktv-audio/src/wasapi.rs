//! Windows backend.
//!
//! Uses shared mode, so music from other apps keeps playing on the same device,
//! with the shortest period the driver offers.

use crate::cushion::{Cushion, stretch};
use crate::{Config, Device, Devices, Shared, Stream};
use ktv_dsp::Engine;
use std::sync::atomic::Ordering::Relaxed;
use wasapi::{
    AudioClient, AudioClientProperties, DeviceEnumerator, Direction, SampleType, StreamMode, StreamOption, TimingMode,
    WasapiError, WaveFormat,
};

const SAMPLE: usize = size_of::<f32>();
const WAIT_MS: u32 = 500;
/// Give up when the mic has sent nothing for this many waits.
const MAX_WAITS: u32 = 6;

type Res<T> = Result<T, WasapiError>;

pub fn devices() -> Result<Devices, String> {
    init()?;
    let list = |direction| -> Res<Vec<Device>> {
        let enumerator = DeviceEnumerator::new()?;
        let default = enumerator.get_default_device(direction).and_then(|d| d.get_id()).unwrap_or_default();
        let mut found = vec![];
        for device in &enumerator.get_device_collection(direction)? {
            let device = device?;
            let id = device.get_id()?;
            found.push(Device { name: device.get_friendlyname()?, is_default: id == default, id });
        }
        Ok(found)
    };
    let find = |direction| list(direction).map_err(|e| format!("Could not list audio devices: {e}"));
    Ok(Devices { inputs: find(Direction::Capture)?, outputs: find(Direction::Render)? })
}

fn init() -> Result<(), String> {
    windows_core::init_mta().map_err(|e| format!("Windows audio did not start: {e}"))
}

struct Open {
    client: AudioClient,
    name: String,
    format: WaveFormat,
    period: u32,
}

fn float_format(rate: u32, channels: u16) -> WaveFormat {
    WaveFormat::new(32, 32, SampleType::Float, rate as usize, channels as usize, None)
}

/// Opens a device at its lowest latency. `rate` asks for a sample rate other than the device's own.
fn open(id: Option<&str>, direction: Direction, rate: Option<u32>) -> Res<Open> {
    let enumerator = DeviceEnumerator::new()?;
    let device = match id {
        Some(id) => enumerator.get_device(id)?,
        None => enumerator.get_default_device(direction)?,
    };
    let name = device.get_friendlyname()?;
    let new_client = |raw: bool| -> Res<AudioClient> {
        let mut client = device.get_iaudioclient()?;
        if raw {
            // Skips Windows voice clean-up, which would mangle singing and add delay.
            client.set_properties(AudioClientProperties::new().set_option(StreamOption::Raw))?;
        }
        Ok(client)
    };
    let fresh = || new_client(true).or_else(|_| new_client(false));

    let format = fresh()?.get_mixformat()?;
    let native = format.get_samplespersec();
    let is_float = matches!(format.get_subformat(), Ok(SampleType::Float)) && format.get_bitspersample() == 32;
    if is_float && rate.is_none_or(|r| r == native) {
        let client = fresh()?;
        let shortest = client.get_shared_mode_engine_period(&format).map(|p| p.min);
        // Another app may have fixed the period already. Then only that one works.
        let current = client.get_current_shared_mode_engine_period().map(|(_, period)| period);
        for period in [shortest, current].into_iter().flatten() {
            let mut client = fresh()?;
            if client.initialize_shared_audio_stream(&format, TimingMode::Events, period).is_ok() {
                return Ok(Open { client, name, format, period });
            }
        }
    }
    // Older drivers, or a sample rate that Windows has to convert.
    let format = float_format(rate.unwrap_or(native), format.get_nchannels());
    let mut client = fresh()?;
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 };
    client.initialize_client(&format, direction, mode, None)?;
    let (period_hns, _) = client.get_device_period()?;
    let period = (period_hns * format.get_samplespersec() as i64 / 10_000_000) as u32;
    Ok(Open { client, name, format, period })
}

/// Asks Windows to run this thread ahead of ordinary work.
fn raise_priority() {
    let task: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
    let mut index = 0;
    // SAFETY: `task` is a null-terminated UTF-16 string and `index` outlives the call.
    unsafe { windows_sys::Win32::System::Threading::AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut index) };
}

pub fn run(config: &Config, shared: &Shared, announce: impl FnOnce(Stream)) -> Result<(), String> {
    init()?;
    let output = open(config.output.as_deref(), Direction::Render, None)
        .map_err(|e| format!("Could not open the speaker output: {e}"))?;
    let rate = output.format.get_samplespersec();
    let input = open(config.input.as_deref(), Direction::Capture, Some(rate))
        .map_err(|e| format!("Could not open the microphone: {e}"))?;
    stream(&input, &output, shared, announce).map_err(|e| format!("Audio stopped: {e}"))
}

fn stream(input: &Open, output: &Open, shared: &Shared, announce: impl FnOnce(Stream)) -> Res<()> {
    let rate = output.format.get_samplespersec();
    let in_channels = input.format.get_nchannels() as usize;
    let out_channels = output.format.get_nchannels() as usize;
    let capacity = output.client.get_buffer_size()? as usize;
    let max_block = input.client.get_buffer_size()? as usize;
    let period = output.period as usize;

    let capture = input.client.get_audiocaptureclient()?;
    let render = output.client.get_audiorenderclient()?;
    let mic_ready = input.client.set_get_eventhandle()?;
    // Windows insists on this event too, although only the mic one is waited for.
    let _speaker_ready = output.client.set_get_eventhandle()?;

    let params = shared.params.lock().map(|p| *p).unwrap_or_default();
    let mut engine = Engine::new(rate as f32, params);
    let mut cushion = Cushion::new(period, capacity, rate as usize);
    // Everything the loop touches is allocated here, since allocating can stall.
    let longest = max_block + capacity;
    let mut in_bytes = vec![0u8; max_block * in_channels * SAMPLE];
    let mut in_samples = vec![0f32; max_block * in_channels];
    let mut stereo = vec![0f32; max_block * 2];
    let mut stretched = vec![0f32; longest * 2];
    let mut out_bytes = vec![0u8; longest * out_channels * SAMPLE];

    announce(Stream {
        input: input.name.clone(),
        output: output.name.clone(),
        sample_rate: rate,
        input_channels: in_channels,
        input_period: input.period,
        output_period: output.period,
    });

    raise_priority();
    let head_start = (period * 2).min(capacity);
    render.write_to_device(&out_bytes[..head_start * out_channels * SAMPLE], None)?;
    output.client.start_stream()?;
    input.client.start_stream()?;

    let mut waits = 0;
    let mut blocks = 0u64;
    while !shared.stop.load(Relaxed) {
        match mic_ready.wait_for_event(WAIT_MS) {
            Ok(()) => waits = 0,
            Err(WasapiError::EventTimeout) => {
                waits += 1;
                if waits >= MAX_WAITS {
                    return Err(WasapiError::EventTimeout);
                }
                continue;
            }
            Err(e) => return Err(e),
        }
        while capture.get_next_packet_size()?.unwrap_or(0) > 0 {
            let (frames, info) = capture.read_from_device(&mut in_bytes)?;
            let frames = frames as usize;
            if frames == 0 {
                break;
            }
            blocks += 1;
            // Start-up is always a little uneven, so only count gaps after that.
            let settled = blocks > 50;
            if info.flags.data_discontinuity && settled {
                shared.glitches.fetch_add(1, Relaxed);
            }
            let samples = &mut in_samples[..frames * in_channels];
            for (s, b) in samples.iter_mut().zip(in_bytes.as_chunks::<SAMPLE>().0) {
                *s = f32::from_le_bytes(*b);
            }
            let block = &mut stereo[..frames * 2];
            shared.process(&mut engine, samples, in_channels, block, rate as f32);

            let mut queued = output.client.get_current_padding()? as usize;
            let mut gap = 0;
            if queued == 0 {
                gap = cushion.ran_dry();
                if settled {
                    shared.glitches.fetch_add(1, Relaxed);
                }
            }
            let nudge = cushion.next(queued + gap, frames);
            let wanted = frames.saturating_add_signed(nudge).max(1);
            stretch(block, &mut stretched[..wanted * 2]);

            let total = (gap + wanted).min(capacity - queued);
            let out_frame = out_channels * SAMPLE;
            for (i, frame) in out_bytes[..total * out_frame].chunks_exact_mut(out_frame).enumerate() {
                frame.fill(0);
                if let Some(i) = i.checked_sub(gap) {
                    let (l, r) = (stretched[i * 2], stretched[i * 2 + 1]);
                    if out_channels == 1 {
                        frame.copy_from_slice(&((l + r) * 0.5).to_le_bytes());
                    } else {
                        frame[..SAMPLE].copy_from_slice(&l.to_le_bytes());
                        frame[SAMPLE..SAMPLE * 2].copy_from_slice(&r.to_le_bytes());
                    }
                }
            }
            render.write_to_device(&out_bytes[..total * out_frame], None)?;
            queued += total;

            // One mic period to collect the block, then whatever is ahead of it in the queue.
            let ms = (input.period as usize + queued) as f32 * 1000.0 / rate as f32;
            let shown = f32::from_bits(shared.buffered_ms.load(Relaxed));
            let shown = if shown == 0.0 { ms } else { shown + (ms - shown) * 0.02 };
            shared.buffered_ms.store(shown.to_bits(), Relaxed);
        }
    }
    input.client.stop_stream()?;
    output.client.stop_stream()
}
