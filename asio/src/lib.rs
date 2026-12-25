//! A small ASIO host. ASIO is Steinberg's driver interface for Windows: most audio
//! interfaces come with a driver for it, and it has much less delay than Windows' own audio.
//!
//! An ASIO driver is a COM object listed in the registry. Listing them doesn't load any;
//! opening one gives it a thread of its own, which it needs for its windows and messages.
//! Input and output arrive together in one callback, on one clock.
//!
//! ASIO is a trademark and software of Steinberg Media Technologies GmbH. The interface
//! follows the ASIO SDK 2.3.4, used under the GPLv3; no SDK is needed to build this.
//! On other systems there are no drivers.

pub mod app;
#[cfg(feature = "menu")]
pub mod menu;
mod sample;
#[cfg(windows)]
mod win;

/// Called for each block: the inputs, the outputs to fill, and how many frames.
pub type Process = Box<dyn FnMut(&[Vec<f32>], &mut [Vec<f32>], usize) + Send>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub name: String,
    pub inputs: usize,
    pub outputs: usize,
    /// what the driver calls them ("Analogue 1")
    pub input_names: Vec<String>,
    pub output_names: Vec<String>,
    pub sample_rate: f64,
    /// the block sizes it takes, in frames
    pub blocks: Vec<usize>,
    /// the block size set in the driver's own settings
    pub block: usize,
}

/// What to start: which of the interface's inputs and outputs, counted from 0.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Setup {
    /// 0 is the size set in the driver's own settings
    pub block: usize,
    pub first_input: usize,
    pub inputs: usize,
    pub first_output: usize,
    pub outputs: usize,
}

impl Setup {
    /// What the interface has of it. Ones it doesn't have become the first ones.
    #[cfg(any(windows, test))]
    fn fit(self, inputs: usize, outputs: usize) -> Self {
        let fit = |first: usize, n: usize, has: usize| if first + n <= has { (first, n) } else { (0, n.min(has)) };
        let (first_input, i) = fit(self.first_input, self.inputs, inputs);
        let (first_output, o) = fit(self.first_output, self.outputs, outputs);
        Self { block: self.block, first_input, inputs: i, first_output, outputs: o }
    }
}

/// How it's running.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Running {
    pub block: usize,
    /// what the driver says, in frames: from the socket to the callback and back out
    pub input_delay: usize,
    pub output_delay: usize,
}

/// The names of the installed ASIO drivers. Loads none of them.
pub fn drivers() -> Vec<String> {
    #[cfg(windows)]
    {
        win::drivers().into_iter().map(|(n, _)| n).collect()
    }
    #[cfg(not(windows))]
    {
        vec![]
    }
}

/// The open driver's settings changed (its block size or sample rate, say), so it has
/// to be opened again.
pub fn needs_restart() -> bool {
    #[cfg(windows)]
    {
        win::needs_restart()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// An open driver. One at a time; dropping it stops it.
pub struct Driver {
    pub info: Info,
    #[cfg(windows)]
    thread: win::Thread,
}

impl Driver {
    pub fn open(name: &str) -> Result<Self, String> {
        #[cfg(windows)]
        {
            let (thread, info) = win::Thread::open(name)?;
            Ok(Self { info, thread })
        }
        #[cfg(not(windows))]
        {
            Err(format!("{name}: ASIO is only on Windows"))
        }
    }

    /// Start the audio.
    pub fn start(&mut self, setup: Setup, process: Process) -> Result<Running, String> {
        #[cfg(windows)]
        {
            self.thread.start(setup.fit(self.info.inputs, self.info.outputs), process)
        }
        #[cfg(not(windows))]
        {
            let _ = (setup, process);
            Err("ASIO is only on Windows".into())
        }
    }

    /// Open the driver's own settings window.
    pub fn settings(&self) {
        #[cfg(windows)]
        self.thread.settings();
    }

    /// See [`needs_restart`].
    pub fn needs_restart(&self) -> bool {
        needs_restart()
    }
}

/// The block sizes a driver takes, from its answer to getBufferSize.
#[cfg(any(windows, test))]
fn blocks(min: i32, max: i32, preferred: i32, step: i32) -> Vec<usize> {
    let (min, max) = (min.max(1), max.max(min).max(1));
    let mut v: Vec<i32> = (4..=13).map(|p| 1 << p).filter(|s| (min..=max).contains(s) && (step <= 0 || (s - min) % step == 0)).collect();
    if step == 0 || min == max {
        // only the one it's set to
        v.clear();
    }
    v.push(preferred);
    v.sort_unstable();
    v.dedup();
    v.into_iter().filter(|s| *s > 0).map(|s| s as usize).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_sizes() {
        // powers of two (-1), a fixed size, and steps of 32
        assert_eq!(blocks(64, 1024, 256, -1), [64, 128, 256, 512, 1024]);
        assert_eq!(blocks(256, 256, 256, 0), [256]);
        assert_eq!(blocks(32, 256, 96, 32), [32, 64, 96, 128, 256]);
        assert_eq!(blocks(48, 2048, 480, 48), [480]);
    }

    #[test]
    fn inputs_the_interface_has() {
        let s = |first_input, inputs, first_output| Setup { block: 0, first_input, inputs, first_output, outputs: 2 };
        assert_eq!(s(2, 2, 2).fit(8, 4), s(2, 2, 2));
        assert_eq!(s(7, 1, 0).fit(8, 2), s(7, 1, 0));
        // a smaller interface than last time
        assert_eq!(s(6, 2, 4).fit(2, 2), s(0, 2, 0));
        assert_eq!(s(0, 2, 0).fit(1, 2), s(0, 1, 0));
        assert_eq!(s(0, 16, 0).fit(4, 2), s(0, 4, 0));
    }
}
