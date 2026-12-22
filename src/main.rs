//! `ouroboros-studio`: the studio engine and its web UI.
//!
//!   ouroboros-studio                 run on PipeWire/JACK, UI on port 7878
//!   ouroboros-studio --demo          no audio device; a built-in player strums into the rooms
//!   ouroboros-studio --backend native   CoreAudio/CoreMIDI (the default on macOS), or ALSA on Linux
//!   ouroboros-studio --open          also open the studio in the browser (what the menu entry does)
//!   ouroboros-studio render BOARD IN.wav OUT.wav   run a saved board preset over a file

use ouroboros_studio::backend;
use ouroboros_studio::board::Engine;
use ouroboros_studio::studio::Studio;
use ouroboros_studio::web;
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;

fn home(args: &[String]) -> PathBuf {
    if let Some(i) = args.iter().position(|a| a == "--home") {
        if let Some(p) = args.get(i + 1) {
            return PathBuf::from(p);
        }
    }
    if let Ok(p) = std::env::var("OUROBOROS_STUDIO_HOME") {
        return PathBuf::from(p);
    }
    ouroboros_pedals::preset::library()
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s.as_str()) == Some("render") {
        if let Err(e) = render(&args) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    let home = home(&args);
    let port: u16 = arg(&args, "--port").and_then(|p| p.parse().ok()).unwrap_or(7878);
    let bind = arg(&args, "--bind").unwrap_or_else(|| "0.0.0.0".into());
    let demo = args.iter().any(|a| a == "--demo");
    // JACK/PipeWire where it's built in (Linux), otherwise the native backend
    let native = arg(&args, "--backend").map(|b| b == "native").unwrap_or(!cfg!(feature = "jack"));
    let autoconnect = !args.iter().any(|a| a == "--no-autoconnect");

    #[cfg(feature = "jack")]
    let _running;
    let _native;
    let studio = if demo {
        let sr = 48000.0;
        let (engine, remote) = Engine::new(sr, backend::MAX_BLOCK);
        let mut st = Studio::new(sr, backend::MAX_BLOCK, home, remote, true);
        st.set_backend("demo");
        backend::start_demo(engine, sr);
        st
    } else if native {
        let sr = backend::native::sample_rate().unwrap_or_else(|e| {
            eprintln!("{e}\nStart with --demo to try the studio without audio.");
            std::process::exit(2);
        });
        let (engine, remote) = Engine::new(sr, backend::MAX_BLOCK);
        let mut st = Studio::new(sr, backend::MAX_BLOCK, home, remote, true);
        st.set_backend("native");
        let r = backend::native::start(engine, st.router.clone()).unwrap_or_else(|e| {
            eprintln!("Couldn't start the audio: {e}");
            std::process::exit(2);
        });
        eprintln!("{}", r.info);
        st.io = r.io;
        _native = r;
        st
    } else {
        #[cfg(feature = "jack")]
        {
            let client = match backend::jack_io::open("Ouroboros Studio") {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("{e}\nStart with --demo to try the studio without audio.");
                    std::process::exit(2);
                }
            };
            let sr = client.sample_rate() as f32;
            let block = client.buffer_size() as usize;
            let (engine, remote) = Engine::new(sr, backend::MAX_BLOCK);
            let mut st = Studio::new(sr, backend::MAX_BLOCK, home, remote, true);
            st.set_backend("jack");
            _running = backend::jack_io::start(client, engine, autoconnect, st.router.clone()).unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(2);
            });
            eprintln!("Audio: {sr} Hz, {block} frames, {} inputs, {} outputs", _running.io.0, _running.io.1);
            st.io = _running.io;
            st
        }
        #[cfg(not(feature = "jack"))]
        {
            eprintln!("Built without JACK; use --demo");
            std::process::exit(2);
        }
    };
    let _ = autoconnect;
    if args.iter().any(|a| a == "--open") {
        open_browser(port);
    }
    let shared = Arc::new(Mutex::new(studio));
    if let Err(e) = web::serve(shared, port, &bind).await {
        eprintln!("Couldn't start the web UI on port {port}: {e}");
        if args.iter().any(|a| a == "--open") {
            // Most likely the studio is already running: let the browser open it
            std::thread::sleep(std::time::Duration::from_millis(600));
        }
        std::process::exit(3);
    }
}

/// Opens the web UI in the default browser once the server is up. If the
/// studio is already running, its port is taken and this one exits, but the
/// browser still opens the running studio.
fn open_browser(port: u16) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        let url = format!("http://localhost:{port}");
        let cmd = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        if let Err(e) = std::process::Command::new(cmd).arg(&url).spawn() {
            eprintln!("Open {url} in your browser ({cmd}: {e})");
        }
    });
}

/// render BOARD IN.wav OUT.wav [--home DIR]
fn render(args: &[String]) -> Result<(), String> {
    let board = args.get(2).ok_or("render BOARD IN.wav OUT.wav")?;
    let inp = args.get(3).ok_or("render BOARD IN.wav OUT.wav")?;
    let out = args.get(4).ok_or("render BOARD IN.wav OUT.wav")?;
    let mut rd = hound::WavReader::open(inp).map_err(|e| e.to_string())?;
    let spec = rd.spec();
    let sr = spec.sample_rate as f32;
    let ch = spec.channels as usize;
    let data: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => rd.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let s = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            rd.samples::<i32>().filter_map(Result::ok).map(|v| v as f32 * s).collect()
        }
    };
    let left: Vec<f32> = data.iter().step_by(ch).copied().collect();
    let block = 256;
    let (mut engine, remote) = Engine::new(sr, block);
    let mut st = Studio::new(sr, block, home(args), remote, false);
    let guitar = st.s.rooms[0].id;
    // only the first room, holding the preset
    let others: Vec<u32> = st.s.rooms.iter().skip(1).map(|r| r.id).collect();
    for id in others {
        st.action(&serde_json::json!({"type": "remove_room", "room": id}))?;
    }
    st.load_board(guitar, board)?;
    let mut w = hound::WavWriter::create(out, hound::WavSpec { channels: 2, sample_rate: spec.sample_rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float }).map_err(|e| e.to_string())?;
    let mut l = vec![0.0; block];
    let mut r = vec![0.0; block];
    let tail = (sr * 3.0) as usize;
    let mut padded = left;
    padded.resize(padded.len() + tail, 0.0);
    for chunk in padded.chunks(block) {
        let n = chunk.len();
        engine.process(&[chunk], &mut l[..n], &mut r[..n], std::iter::empty(), std::ptr::null_mut());
        st.poll();
        for i in 0..n {
            w.write_sample(l[i]).map_err(|e| e.to_string())?;
            w.write_sample(r[i]).map_err(|e| e.to_string())?;
        }
    }
    w.finalize().map_err(|e| e.to_string())?;
    eprintln!("Wrote {out}");
    Ok(())
}
