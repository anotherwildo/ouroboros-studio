//! The driver chosen in one of the suite's own apps (the looper, the Pedalboard…): what the
//! app's window shows and its audio thread uses. Plugins never turn it on, so a DAW's audio
//! is left alone.

use crate::{Info, Running};
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    /// an ASIO driver; empty for Windows' own audio
    pub driver: String,
    /// 0 for the size set in the driver's own settings
    pub block: usize,
}

#[derive(Clone, Debug, Default)]
pub struct View {
    pub choice: Choice,
    pub drivers: Vec<String>,
    /// the ASIO driver that's running
    pub running: Option<(Info, Running)>,
    /// why it isn't what you chose, if it isn't
    pub problem: String,
}

#[derive(Default)]
struct App {
    file: Option<PathBuf>,
    /// the audio thread is there, and changes over when asked
    live: bool,
    choice: Choice,
    changed: bool,
    settings: bool,
    running: Option<(Info, Running)>,
    problem: String,
}

static APP: Mutex<Option<App>> = Mutex::new(None);

fn with<T: Default>(f: impl FnOnce(&mut App) -> T) -> T {
    APP.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(f).unwrap_or_default()
}

/// Call this first, in an app on Windows: the choice is kept in this file.
pub fn enable(file: PathBuf) {
    let choice = read(&file);
    // the test builds switch drivers in a running app by writing this file
    if std::env::var_os("OUROBOROS_AUDIO_TEST").is_some() {
        let file = file.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let now = read(&file);
            if with(|a| a.choice != now) {
                choose(now);
            }
        });
    }
    *APP.lock().unwrap_or_else(|e| e.into_inner()) = Some(App { file: Some(file), choice, ..Default::default() });
}

fn read(file: &std::path::Path) -> Choice {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let mut lines = text.lines();
    Choice { driver: lines.next().unwrap_or("").trim().to_string(), block: lines.next().and_then(|l| l.trim().parse().ok()).unwrap_or(0) }
}

// ------------------------------------------------------------- the window

/// What to show; None in a plugin, or when the app uses another kind of audio (JACK).
pub fn view() -> Option<View> {
    let v = with(|a| a.live.then(|| View { choice: a.choice.clone(), drivers: vec![], running: a.running.clone(), problem: a.problem.clone() }))?;
    Some(View { drivers: crate::drivers(), ..v })
}

pub fn choose(choice: Choice) {
    with(|a| {
        if let Some(f) = &a.file {
            if let Some(d) = f.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            if let Err(e) = std::fs::write(f, format!("{}\n{}\n", choice.driver, choice.block)) {
                eprintln!("Couldn't save the audio driver: {e}");
            }
        }
        a.choice = choice;
        a.changed = true;
    })
}

/// Open the driver's own settings window.
pub fn open_settings() {
    with(|a| a.settings = true)
}

// ------------------------------------------------------- the audio thread

/// The choice to start with, and from now on it's told about changes.
pub fn take_choice() -> Choice {
    with(|a| {
        a.live = true;
        a.changed = false;
        a.choice.clone()
    })
}

/// Another driver was chosen: stop, and start again with `take_choice`.
pub fn changed() -> bool {
    with(|a| a.changed)
}

pub fn take_settings() -> bool {
    with(|a| std::mem::take(&mut a.settings))
}

/// What's running now, and what went wrong with what was chosen.
pub fn report(running: Option<(Info, Running)>, problem: String) {
    with(|a| {
        a.running = running;
        a.problem = problem;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_is_kept_and_passed_on() {
        assert!(view().is_none() && !changed());
        choose(Choice { driver: "x".into(), block: 1 }); // in a plugin: nothing
        let f = std::env::temp_dir().join(format!("ob-asio-{}/audio.txt", std::process::id()));
        enable(f.clone());
        assert!(view().is_none(), "nothing's listening yet");
        assert_eq!(take_choice(), Choice::default());
        let c = Choice { driver: "Focusrite USB ASIO".into(), block: 64 };
        choose(c.clone());
        assert!(changed());
        assert_eq!(take_choice(), c);
        assert!(!changed());
        report(None, "gone".into());
        assert_eq!(view().unwrap().problem, "gone");
        enable(f.clone());
        assert_eq!(take_choice(), c, "kept for next time");
        let _ = std::fs::remove_dir_all(f.parent().unwrap());
    }
}
