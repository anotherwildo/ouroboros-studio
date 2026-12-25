//! `ouroboros-studio`: the studio engine and its web UI.
//!
//!   ouroboros-studio                 run on PipeWire/JACK, UI on port 7878
//!   ouroboros-studio --demo          no audio device; a built-in player strums into the rooms
//!   ouroboros-studio --backend native   WASAPI, CoreAudio or ALSA (the default on Windows and macOS)
//!   ouroboros-studio --open          also open the studio in the browser (what the menu entry does)
//!
//! On Windows and macOS it's an app: an icon by the clock or in the menu bar, and the studio
//! opens in the browser. --no-tray runs it like on Linux.
//!   ouroboros-studio render BOARD IN.wav OUT.wav   run a saved board preset over a file

// no console window behind the app on Windows
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, target_os = "macos"))]
mod desktop;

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

const HELP: &str = "Ouroboros Studio: a looper-first studio you play from the browser

  --port 7878        where the page is
  --bind 0.0.0.0     which network addresses can open it (127.0.0.1: only this computer)
  --home DIR         where the library, presets and session are
  --open             open the page in the browser
  --backend native   this system's own audio (on Linux, ALSA instead of PipeWire/JACK)
  --no-autoconnect   leave the JACK connections alone
  --no-tray          no icon by the clock or in the menu bar (Windows and macOS)
  --demo             no audio device: a built-in player strums into the rooms
  render BOARD IN.wav OUT.wav   run a saved board preset over a file";

fn main() {
    #[cfg(windows)]
    desktop::use_console();
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return;
    }
    if args.iter().any(|a| a == "--version") {
        println!("Ouroboros Studio {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("render") {
        if let Err(e) = render(&args) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    let home = home(&args);
    #[cfg(any(windows, target_os = "macos"))]
    if !args.iter().any(|a| a == "--no-tray") {
        desktop::run(&args, home);
    }
    let port: u16 = arg(&args, "--port").and_then(|p| p.parse().ok()).unwrap_or(7878);
    let bind = arg(&args, "--bind").unwrap_or_else(|| "0.0.0.0".into());
    let demo = args.iter().any(|a| a == "--demo");
    // JACK/PipeWire where it's built in (Linux), otherwise the native backend
    let native = arg(&args, "--backend").map(|b| b == "native").unwrap_or(!cfg!(feature = "jack"));
    let autoconnect = !args.iter().any(|a| a == "--no-autoconnect");

    #[cfg(feature = "jack")]
    let _running;
    let shared = if demo {
        demo_studio(home)
    } else if native {
        ouroboros_studio::native::launch(home)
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
            Arc::new(Mutex::new(st))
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
    let rt = tokio::runtime::Runtime::new().expect("the web server's runtime");
    if let Err(e) = rt.block_on(web::serve(shared, port, &bind)) {
        eprintln!("Couldn't start the web UI on port {port}: {e}");
        if args.iter().any(|a| a == "--open") {
            // Most likely the studio is already running: let the browser open it
            std::thread::sleep(std::time::Duration::from_millis(600));
        }
        std::process::exit(3);
    }
}

/// The studio with nobody but the built-in player.
fn demo_studio(home: PathBuf) -> web::Shared {
    let sr = 48000.0;
    let (engine, remote) = Engine::new(sr, backend::MAX_BLOCK);
    let mut st = Studio::new(sr, backend::MAX_BLOCK, home, remote, true);
    st.set_backend("demo");
    backend::start_demo(engine, sr);
    Arc::new(Mutex::new(st))
}

/// Opens the web UI in the default browser once the server is up. If the
/// studio is already running, its port is taken and this one exits, but the
/// browser still opens the running studio.
fn open_browser(port: u16) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        browse(&format!("http://localhost:{port}"));
    });
}

fn browse(url: &str) {
    let mut c = if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    } else {
        let mut c = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" });
        c.arg(url);
        c
    };
    match c.spawn() {
        // reap it when it's done
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => eprintln!("Open {url} in your browser ({e})"),
    }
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
