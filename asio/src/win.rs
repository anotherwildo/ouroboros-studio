//! The Windows side: the registry, the driver's COM interface and its thread.

use crate::sample::Format;
use crate::{Info, Process, Running, Setup};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::System::Com::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// ---------------------------------------------------------------- interface
// iasiodrv.h and asio.h. `long` is 32 bits on Windows.

type This = *mut Object;

#[repr(C)]
struct Object {
    vt: *const Table,
}

#[repr(C)]
struct Table {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(This) -> u32,
    init: unsafe extern "system" fn(This, *mut c_void) -> i32,
    driver_name: usize,
    driver_version: usize,
    error_message: unsafe extern "system" fn(This, *mut u8),
    start: unsafe extern "system" fn(This) -> i32,
    stop: unsafe extern "system" fn(This) -> i32,
    channels: unsafe extern "system" fn(This, *mut i32, *mut i32) -> i32,
    latencies: unsafe extern "system" fn(This, *mut i32, *mut i32) -> i32,
    buffer_size: unsafe extern "system" fn(This, *mut i32, *mut i32, *mut i32, *mut i32) -> i32,
    can_sample_rate: unsafe extern "system" fn(This, f64) -> i32,
    sample_rate: unsafe extern "system" fn(This, *mut f64) -> i32,
    set_sample_rate: unsafe extern "system" fn(This, f64) -> i32,
    clock_sources: usize,
    set_clock_source: usize,
    sample_position: usize,
    channel_info: unsafe extern "system" fn(This, *mut ChannelInfo) -> i32,
    create_buffers: unsafe extern "system" fn(This, *mut BufferInfo, i32, i32, *const Callbacks) -> i32,
    dispose_buffers: unsafe extern "system" fn(This) -> i32,
    control_panel: unsafe extern "system" fn(This) -> i32,
    future: usize,
    output_ready: unsafe extern "system" fn(This) -> i32,
}

#[repr(C)]
struct ChannelInfo {
    channel: i32,
    is_input: i32,
    is_active: i32,
    group: i32,
    format: i32,
    name: [u8; 32],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct BufferInfo {
    is_input: i32,
    channel: i32,
    halves: [*mut u8; 2],
}

#[repr(C)]
struct Callbacks {
    buffer_switch: unsafe extern "C" fn(i32, i32),
    rate_changed: unsafe extern "C" fn(f64),
    message: unsafe extern "C" fn(i32, i32, *mut c_void, *mut f64) -> i32,
    buffer_switch_time: unsafe extern "C" fn(*mut c_void, i32, i32) -> *mut c_void,
}

const OK: i32 = 0;

fn why(code: i32) -> String {
    match code {
        -1000 => "the interface isn't connected".into(),
        -999 => "the interface reported a fault".into(),
        -998 => "it refused the settings".into(),
        -997 => "it's in use by another program, or in the wrong mode".into(),
        -995 => "it has no clock (check its sample rate and clock source)".into(),
        -994 => "it's out of memory".into(),
        c => format!("error {c}"),
    }
}

// ----------------------------------------------------------------- registry

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn text(w: &[u16]) -> String {
    String::from_utf16_lossy(&w[..w.iter().position(|c| *c == 0).unwrap_or(w.len())])
}

/// Each driver's name and class id, from HKEY_LOCAL_MACHINE\SOFTWARE\ASIO.
pub fn drivers() -> Vec<(String, GUID)> {
    let mut found = vec![];
    unsafe {
        let mut root: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide("SOFTWARE\\ASIO").as_ptr(), 0, KEY_READ, &mut root) != 0 {
            return found;
        }
        for i in 0.. {
            let mut name = [0u16; 256];
            let mut n = name.len() as u32;
            if RegEnumKeyExW(root, i, name.as_mut_ptr(), &mut n, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) != 0 {
                break;
            }
            let read = |value: &str| {
                let mut b = [0u16; 256];
                let mut bytes = (b.len() * 2 - 2) as u32;
                let r = RegGetValueW(root, name.as_ptr(), wide(value).as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), b.as_mut_ptr().cast(), &mut bytes);
                (r == 0).then(|| text(&b)).filter(|s| !s.trim().is_empty())
            };
            let Some(id) = read("CLSID") else { continue };
            let mut guid: GUID = std::mem::zeroed();
            if CLSIDFromString(wide(id.trim()).as_ptr(), &mut guid) == 0 {
                found.push((read("Description").unwrap_or_else(|| text(&name)), guid));
            }
        }
        RegCloseKey(root);
    }
    found.sort_by_key(|(n, _)| n.to_lowercase());
    found
}

// ---------------------------------------------------------------- callbacks
// The driver's callbacks carry no pointer of ours, so what's running is global.
// That's why there's one driver at a time.

struct Channel {
    halves: [*mut u8; 2],
    format: Format,
}

struct Stream {
    driver: This,
    block: usize,
    ins: Vec<Channel>,
    outs: Vec<Channel>,
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
    process: Process,
    /// the driver can send a block out as soon as it's ready
    says_ready: bool,
}

static STREAM: AtomicPtr<Stream> = AtomicPtr::new(std::ptr::null_mut());
static INSIDE: AtomicUsize = AtomicUsize::new(0);
static RESTART: AtomicBool = AtomicBool::new(false);
static RATE: AtomicU64 = AtomicU64::new(0);

pub fn needs_restart() -> bool {
    RESTART.load(Relaxed)
}

unsafe extern "C" fn buffer_switch(half: i32, _direct: i32) {
    // `stop` waits for this to be 0 before it takes the stream away
    if INSIDE.fetch_add(1, SeqCst) == 0 {
        if let Some(s) = STREAM.load(SeqCst).as_mut() {
            let (half, n) = ((half & 1) as usize, s.block);
            for (c, x) in s.ins.iter().zip(&mut s.input) {
                c.format.read(std::slice::from_raw_parts(c.halves[half], n * c.format.bytes()), x);
            }
            for x in &mut s.output {
                x.fill(0.0);
            }
            (s.process)(&s.input, &mut s.output, n);
            for (c, x) in s.outs.iter().zip(&s.output) {
                c.format.write(x, std::slice::from_raw_parts_mut(c.halves[half], n * c.format.bytes()));
            }
            if s.says_ready {
                ((*(*s.driver).vt).output_ready)(s.driver);
            }
        }
    }
    INSIDE.fetch_sub(1, SeqCst);
}

unsafe extern "C" fn buffer_switch_time(time: *mut c_void, half: i32, direct: i32) -> *mut c_void {
    buffer_switch(half, direct);
    time
}

unsafe extern "C" fn rate_changed(rate: f64) {
    if rate > 0.0 && rate != f64::from_bits(RATE.load(Relaxed)) {
        RESTART.store(true, Relaxed);
    }
}

unsafe extern "C" fn message(selector: i32, value: i32, _message: *mut c_void, _opt: *mut f64) -> i32 {
    match selector {
        // which of these do we know?
        1 => matches!(value, 1 | 2 | 3 | 5 | 6) as i32,
        // the version of ASIO
        2 => 2,
        // its settings changed: it has to be closed and opened again, but not from in here
        3 => {
            RESTART.store(true, Relaxed);
            1
        }
        // it lost some audio; its delay changed
        5 | 6 => 1,
        _ => 0,
    }
}

static CALLBACKS: Callbacks = Callbacks { buffer_switch, rate_changed, message, buffer_switch_time };

// ------------------------------------------------------------------- thread

enum Ask {
    Start { setup: Setup, process: Process, reply: mpsc::Sender<Result<Running, String>> },
    Settings,
    Close,
}

pub struct Thread {
    tx: mpsc::Sender<Ask>,
    /// in a Mutex so a `Driver` can be shared between threads
    done: std::sync::Mutex<mpsc::Receiver<()>>,
}

/// A driver is another company's code, and can hang: don't hang with it.
const PATIENCE: Duration = Duration::from_secs(10);

impl Thread {
    pub fn open(name: &str) -> Result<(Self, Info), String> {
        let (_, id) = drivers().into_iter().find(|(n, _)| n == name).ok_or("it isn't installed")?;
        let (tx, rx) = mpsc::channel();
        let (up_tx, up_rx) = mpsc::channel();
        let (done_tx, done) = mpsc::channel();
        let name = name.to_string();
        std::thread::Builder::new()
            .name("asio-driver".into())
            .spawn(move || {
                unsafe {
                    let com = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
                    match Loaded::new(&id, name) {
                        Ok((d, info)) => {
                            // nobody's waiting any more: close it again
                            if up_tx.send(Ok(info)).is_ok() {
                                d.serve(rx);
                            }
                        }
                        Err(e) => {
                            let _ = up_tx.send(Err(e));
                        }
                    }
                    if com >= 0 {
                        CoUninitialize();
                    }
                }
                let _ = done_tx.send(());
            })
            .map_err(|e| e.to_string())?;
        let info = up_rx.recv_timeout(PATIENCE).map_err(|_| "it doesn't answer".to_string())??;
        Ok((Self { tx, done: std::sync::Mutex::new(done) }, info))
    }

    pub fn start(&self, setup: Setup, process: Process) -> Result<Running, String> {
        let (reply, answer) = mpsc::channel();
        self.tx.send(Ask::Start { setup, process, reply }).map_err(|_| "it has closed")?;
        answer.recv_timeout(PATIENCE).map_err(|_| "it doesn't answer".to_string())?
    }

    pub fn settings(&self) {
        let _ = self.tx.send(Ask::Settings);
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        let _ = self.tx.send(Ask::Close);
        if self.done.get_mut().is_ok_and(|d| d.recv_timeout(PATIENCE).is_err()) {
            eprintln!("The ASIO driver didn't close");
        }
    }
}

struct Loaded {
    it: This,
    buffers: bool,
}

impl Loaded {
    unsafe fn vt(&self) -> &Table {
        &*(*self.it).vt
    }

    unsafe fn new(id: &GUID, name: String) -> Result<(Self, Info), String> {
        let mut p: *mut c_void = std::ptr::null_mut();
        // ASIO drivers use their class id as their interface id too
        let hr: HRESULT = CoCreateInstance(id, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, id, &mut p);
        if hr < 0 || p.is_null() {
            return Err(format!("its driver can't be loaded (0x{hr:08x})"));
        }
        let d = Self { it: p.cast(), buffers: false };
        if (d.vt().init)(d.it, GetDesktopWindow().cast()) == 0 {
            let mut t = [0u8; 256];
            (d.vt().error_message)(d.it, t.as_mut_ptr());
            let t = String::from_utf8_lossy(&t[..t.iter().position(|c| *c == 0).unwrap_or(0)]).trim().to_string();
            return Err(if t.is_empty() { "the interface isn't connected, or another program has it".into() } else { t });
        }
        let (mut i, mut o) = (0, 0);
        match (d.vt().channels)(d.it, &mut i, &mut o) {
            OK if o > 0 => {}
            OK => return Err("it has no outputs".into()),
            e => return Err(why(e)),
        }
        let mut rate = 0.0;
        if (d.vt().sample_rate)(d.it, &mut rate) != OK || !(8000.0..=384000.0).contains(&rate) {
            // some have none until they're told
            rate = [48000.0, 44100.0].into_iter().find(|r| (d.vt().can_sample_rate)(d.it, *r) == OK && (d.vt().set_sample_rate)(d.it, *r) == OK).ok_or_else(|| why(-995))?;
        }
        let (mut min, mut max, mut pref, mut step) = (0, 0, 0, 0);
        match (d.vt().buffer_size)(d.it, &mut min, &mut max, &mut pref, &mut step) {
            OK if pref > 0 => {}
            OK => return Err("it gave no block size".into()),
            e => return Err(why(e)),
        }
        let names = |is_input: i32, n: i32| -> Vec<String> {
            (0..n.min(64))
                .map(|channel| {
                    let mut i = ChannelInfo { channel, is_input, is_active: 0, group: 0, format: 0, name: [0; 32] };
                    if (d.vt().channel_info)(d.it, &mut i) != OK {
                        return String::new();
                    }
                    let end = i.name.iter().position(|c| *c == 0).unwrap_or(i.name.len());
                    String::from_utf8_lossy(&i.name[..end]).trim().to_string()
                })
                .collect()
        };
        let (input_names, output_names) = (names(1, i), names(0, o));
        let info = Info { name, input_names, output_names, inputs: i.max(0) as usize, outputs: o as usize, sample_rate: rate, blocks: crate::blocks(min, max, pref, step), block: pref as usize };
        RATE.store(rate.to_bits(), Relaxed);
        Ok((d, info))
    }

    /// Answer the app, and give the driver the message loop its windows need.
    unsafe fn serve(mut self, rx: mpsc::Receiver<Ask>) {
        loop {
            match rx.try_recv() {
                Ok(Ask::Start { setup, process, reply }) => {
                    let _ = reply.send(self.start(setup, process));
                }
                Ok(Ask::Settings) => {
                    (self.vt().control_panel)(self.it);
                }
                Ok(Ask::Close) | Err(mpsc::TryRecvError::Disconnected) => return,
                Err(mpsc::TryRecvError::Empty) => {
                    MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 30, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                }
            }
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }

    unsafe fn start(&mut self, setup: Setup, process: Process) -> Result<Running, String> {
        self.stop();
        let Setup { block, first_input, inputs, first_output, outputs } = setup;
        let mut b: Vec<BufferInfo> = (first_input..first_input + inputs)
            .map(|c| (1, c))
            .chain((first_output..first_output + outputs).map(|c| (0, c)))
            .map(|(is_input, c)| BufferInfo { is_input, channel: c as i32, halves: [std::ptr::null_mut(); 2] })
            .collect();
        let mut formats = vec![];
        for x in &b {
            let mut i = ChannelInfo { channel: x.channel, is_input: x.is_input, is_active: 0, group: 0, format: 0, name: [0; 32] };
            match (self.vt().channel_info)(self.it, &mut i) {
                OK => {}
                e => return Err(why(e)),
            }
            formats.push(Format::from_code(i.format).ok_or_else(|| format!("its sample format ({}) isn't supported", i.format))?);
        }
        // ask again: the size can have been changed in the driver's settings
        let (mut min, mut max, mut pref, mut step) = (0, 0, 0, 0);
        (self.vt().buffer_size)(self.it, &mut min, &mut max, &mut pref, &mut step);
        let mut n = if block > 0 { block as i32 } else { pref };
        RESTART.store(false, Relaxed);
        let mut r = (self.vt().create_buffers)(self.it, b.as_mut_ptr(), b.len() as i32, n, &CALLBACKS);
        if r != OK && n != pref {
            n = pref;
            r = (self.vt().create_buffers)(self.it, b.as_mut_ptr(), b.len() as i32, n, &CALLBACKS);
        }
        if r != OK {
            return Err(why(r));
        }
        self.buffers = true;
        let n = n as usize;
        let mut ch: Vec<Channel> = b.iter().zip(&formats).map(|(b, f)| Channel { halves: b.halves, format: *f }).collect();
        if ch.iter().any(|c| c.halves.iter().any(|h| h.is_null())) {
            self.stop();
            return Err("it gave no buffers".into());
        }
        let outs = ch.split_off(inputs);
        for c in &outs {
            for h in c.halves {
                std::ptr::write_bytes(h, 0, n * c.format.bytes());
            }
        }
        let (mut i, mut o) = (0, 0);
        (self.vt().latencies)(self.it, &mut i, &mut o);
        let s = Box::new(Stream {
            driver: self.it,
            block: n,
            input: vec![vec![0.0; n]; inputs],
            output: vec![vec![0.0; n]; outputs],
            ins: ch,
            outs,
            process,
            says_ready: (self.vt().output_ready)(self.it) == OK,
        });
        STREAM.store(Box::into_raw(s), SeqCst);
        match (self.vt().start)(self.it) {
            OK => Ok(Running { block: n, input_delay: i.max(0) as usize, output_delay: o.max(0) as usize }),
            e => {
                self.stop();
                Err(why(e))
            }
        }
    }

    unsafe fn stop(&mut self) {
        let s = STREAM.load(SeqCst);
        if !s.is_null() {
            (self.vt().stop)(self.it);
            STREAM.store(std::ptr::null_mut(), SeqCst);
            // the last callback may still be running
            let until = Instant::now() + Duration::from_secs(2);
            while INSIDE.load(SeqCst) != 0 && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            if INSIDE.load(SeqCst) == 0 {
                drop(Box::from_raw(s));
            }
        }
        if std::mem::take(&mut self.buffers) {
            (self.vt().dispose_buffers)(self.it);
        }
    }
}

impl Drop for Loaded {
    fn drop(&mut self) {
        unsafe {
            self.stop();
            (self.vt().release)(self.it);
        }
    }
}
