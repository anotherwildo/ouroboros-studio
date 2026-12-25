//! The driver chosen in one of the suite's own apps (the looper, the Pedalboard…): what the
//! app's window shows and its audio thread uses. Plugins never turn it on, so a DAW's audio
//! is left alone.

use crate::{Info, Running, Setup};
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// an ASIO driver; empty for Windows' own audio
    pub driver: String,
    /// 0 for the size set in the driver's own settings
    pub block: usize,
    /// the first input, counted from 0, and one (heard on both sides) or two
    pub input: (usize, usize),
    /// the first of the two outputs
    pub output: usize,
}

impl Default for Choice {
    fn default() -> Self {
        Self { driver: String::new(), block: 0, input: (0, 2), output: 0 }
    }
}

impl Choice {
    /// For an app that takes up to `inputs` and gives `outputs`.
    pub fn setup(&self, inputs: usize, outputs: usize) -> Setup {
        Setup { block: self.block, first_input: self.input.0, inputs: self.input.1.min(inputs), first_output: self.output, outputs }
    }

    fn parse(text: &str) -> Self {
        let mut lines = text.lines().map(str::trim);
        let driver = lines.next().unwrap_or("").to_string();
        let mut number = || lines.next().and_then(|l| l.parse().ok());
        let block = number().unwrap_or(0);
        let first = number().unwrap_or(0);
        let n = number().unwrap_or(2).clamp(1, 2);
        Self { driver, block, input: (first.min(255), n), output: number().unwrap_or(0).min(255) }
    }

    fn text(&self) -> String {
        format!("{}\n{}\n{}\n{}\n{}\n", self.driver, self.block, self.input.0, self.input.1, self.output)
    }
}

#[derive(Clone, Debug, Default)]
pub struct View {
    pub choice: Choice,
    pub drivers: Vec<String>,
    /// the ASIO driver that's running
    pub running: Option<(Info, Running)>,
    /// how many inputs the app takes
    pub takes: usize,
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
    takes: usize,
    /// which of the interface's inputs the app's own are: the first, and how many
    own: (usize, usize),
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
    Choice::parse(&std::fs::read_to_string(file).unwrap_or_default())
}

// ------------------------------------------------------------- the window

/// What to show; None in a plugin, or when the app uses another kind of audio (JACK).
pub fn view() -> Option<View> {
    let v = with(|a| a.live.then(|| View { choice: a.choice.clone(), drivers: vec![], running: a.running.clone(), takes: a.takes, problem: a.problem.clone() }))?;
    Some(View { drivers: crate::drivers(), ..v })
}

pub fn choose(choice: Choice) {
    with(|a| {
        if let Some(f) = &a.file {
            if let Some(d) = f.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            if let Err(e) = std::fs::write(f, choice.text()) {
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

/// `take_choice`, for an app that takes up to `inputs` and gives `outputs`.
pub fn take_setup(inputs: usize, outputs: usize) -> Setup {
    with(|a| a.takes = inputs);
    take_choice().setup(inputs, outputs)
}

/// `take_choice`, for an app on the interface `info` that takes up to `inputs` of its own and, if
/// `all` isn't 0, the interface's first `all` inputs too, just as they are. Gives what to start
/// the driver with, and where the app's own inputs are in what that delivers: the first, and
/// how many.
pub fn take_setup_all(info: &Info, inputs: usize, all: usize, outputs: usize) -> (Setup, (usize, usize)) {
    let mut s = take_setup(inputs, outputs);
    if s.first_input + s.inputs > info.inputs {
        (s.first_input, s.inputs) = (0, s.inputs.min(info.inputs));
    }
    let own = (s.first_input, s.inputs);
    with(|a| a.own = own);
    if all == 0 {
        return (s, (0, own.1));
    }
    (Setup { first_input: 0, inputs: all.min(info.inputs).max(own.0 + own.1), ..s }, own)
}

/// The names of the running interface's inputs, and which of them the app's own are: the first,
/// and how many. None when it isn't on an ASIO driver.
pub fn inputs() -> Option<(Vec<String>, (usize, usize))> {
    with(|a| {
        let (info, _) = a.running.as_ref()?;
        Some(((0..info.inputs).map(|i| info.input_names.get(i).cloned().unwrap_or_default()).collect(), a.own))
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
        choose(Choice { driver: "x".into(), ..Default::default() }); // in a plugin: nothing
        let f = std::env::temp_dir().join(format!("ob-asio-{}/audio.txt", std::process::id()));
        enable(f.clone());
        assert!(view().is_none(), "nothing's listening yet");
        assert_eq!(take_choice(), Choice::default());
        let c = Choice { driver: "Focusrite USB ASIO".into(), block: 64, input: (3, 1), output: 2 };
        assert_eq!(c.setup(2, 2), Setup { block: 64, first_input: 3, inputs: 1, first_output: 2, outputs: 2 });
        // files from before there were inputs to choose
        assert_eq!(Choice::parse("X\n128\n"), Choice { driver: "X".into(), block: 128, ..Default::default() });
        choose(c.clone());
        // input 4 alone; an app that takes them all gets the first 16 as well
        let big = Info { inputs: 20, ..Default::default() };
        assert_eq!(take_setup_all(&big, 2, 0, 2), (c.setup(2, 2), (0, 1)));
        assert_eq!(take_setup_all(&big, 2, 16, 2), (Setup { first_input: 0, inputs: 16, ..c.setup(2, 2) }, (3, 1)));
        assert_eq!(take_setup_all(&big, 2, 2, 2).0.inputs, 4);
        // a smaller interface than last time
        assert_eq!(take_setup_all(&Info { inputs: 2, ..big.clone() }, 2, 16, 2), (Setup { first_input: 0, inputs: 2, ..c.setup(2, 2) }, (0, 1)));
        assert!(inputs().is_none());
        take_setup_all(&big, 2, 16, 2);
        report(Some((big, Running::default())), String::new());
        assert_eq!(inputs(), Some((vec![String::new(); 20], (3, 1))));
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
