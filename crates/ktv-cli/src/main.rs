use ktv_audio::{Config, Session};
use ktv_dsp::util::gain_to_db;
use ktv_dsp::{Engine, Params, Sound, presets};
use std::error::Error;
use std::time::{Duration, Instant};

const USAGE: &str = "\
ktv-cli devices                          list microphones and speakers
ktv-cli presets                          list the built-in sounds
ktv-cli render IN.wav OUT.wav [PRESET]   apply effects to a recording
ktv-cli live [SECONDS] [--silent]        run live and print levels (--silent plays nothing)
ktv-cli bench                            measure how much processor time the effects need";

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["devices"] => {
            let devices = ktv_audio::devices()?;
            for (title, list) in [("Microphones", devices.inputs), ("Speakers", devices.outputs)] {
                println!("{title}");
                for d in list {
                    println!("  {}{}", d.name, if d.is_default { "  (default)" } else { "" });
                }
            }
        }
        ["presets"] => presets().iter().for_each(|(name, _)| println!("{name}")),
        ["render", input, output] => render(input, output, presets()[0].0)?,
        ["render", input, output, preset] => render(input, output, preset)?,
        ["live", ref rest @ ..] => {
            let silent = rest.contains(&"--silent");
            let seconds = rest.iter().find_map(|a| a.parse().ok()).unwrap_or(30.0);
            live(seconds, silent)?;
        }
        ["bench"] => bench()?,
        _ => println!("{USAGE}"),
    }
    Ok(())
}

fn find_preset(name: &str) -> Result<Sound, String> {
    let found = presets().into_iter().find(|(n, _)| n.eq_ignore_ascii_case(name));
    found.map(|(_, sound)| sound).ok_or_else(|| format!("No preset called '{name}'. Try 'ktv-cli presets'."))
}

fn render(input: &str, output: &str, preset: &str) -> Result<(), Box<dyn Error>> {
    let mut reader = hound::WavReader::open(input)?;
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader.samples::<i32>().map(|s| s.map(|v| v as f32 * scale)).collect::<Result<_, _>>()?
        }
    };
    // A recording has no feedback loop, and a stereo file is one voice, not two mics.
    let mut params = Params { sound: find_preset(preset)?, ..Params::default() };
    params.setup.listening = ktv_dsp::Listening::Headphones;
    params.setup.master_db = 0.0;
    let channels = spec.channels as usize;
    let mut mono: Vec<f32> = samples.chunks_exact(channels).map(|f| f.iter().sum::<f32>() / channels as f32).collect();
    // Room for the last echo to fade.
    mono.resize(mono.len() + 4 * spec.sample_rate as usize, 0.0);

    let mut out = vec![0.0; mono.len() * 2];
    Engine::new(spec.sample_rate as f32, params).process(&mono, 1, &mut out);

    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: spec.sample_rate,
        bits_per_sample: 24,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(output, spec)?;
    for v in out {
        writer.write_sample((v * 8_388_607.0) as i32)?;
    }
    writer.finalize()?;
    println!("Wrote {output} with the '{preset}' sound.");
    Ok(())
}

fn live(seconds: f32, silent: bool) -> Result<(), String> {
    let session = Session::start(Config::default(), Params::default(), silent)?;
    let s = &session.stream;
    println!("{} -> {}", s.input, s.output);
    println!(
        "{} Hz, {} mic channels, periods {} in / {} out{}",
        s.sample_rate,
        s.input_channels,
        s.input_period,
        s.output_period,
        if silent { ", silent" } else { "" }
    );
    let end = Instant::now() + Duration::from_secs_f32(seconds);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(1000));
        if let Some(reason) = session.failure() {
            return Err(reason);
        }
        let status = session.status();
        println!(
            "mic 1 {:6.1} dB | mic 2 {:6.1} dB | out {:6.1} dB | buffered {:4.1} ms | load {:4.1}% | gaps {}",
            gain_to_db(status.meters.mics[0].peak),
            gain_to_db(status.meters.mics[1].peak),
            gain_to_db(status.meters.out_peak[0]),
            status.buffered_ms,
            status.load * 100.0,
            status.glitches
        );
    }
    Ok(())
}

fn bench() -> Result<(), String> {
    const RATE: usize = 48_000;
    const BLOCK: usize = 336;
    // The heaviest preset, since it also has to follow the pitch.
    let mut params = Params { sound: find_preset("Auto-Tune")?, ..Params::default() };
    params.setup.mics[1].on = true;
    let mut engine = Engine::new(RATE as f32, params);
    let input: Vec<f32> = (0..BLOCK * 2).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
    let mut output = vec![0.0; BLOCK * 2];
    let mut times: Vec<Duration> = (0..20 * RATE / BLOCK)
        .map(|i| {
            // Half singing, half silence, because decaying tails can be slow to compute.
            let quiet = vec![0.0; BLOCK * 2];
            let block = if i * BLOCK < 10 * RATE { &input } else { &quiet };
            let start = Instant::now();
            engine.process(block, 2, &mut output);
            start.elapsed()
        })
        .collect();
    let budget = BLOCK as f64 / RATE as f64;
    let mean = times.iter().sum::<Duration>().as_secs_f64() / times.len() as f64;
    times.sort();
    let slow = times[times.len() * 999 / 1000].as_secs_f64();
    println!("Two mics, all effects, {:.1} ms blocks", budget * 1000.0);
    println!(
        "average {:.1}% of the time available, slowest 0.1% of blocks {:.1}%",
        mean / budget * 100.0,
        slow / budget * 100.0
    );
    Ok(())
}
