//! The studio as an app on Windows and macOS: an icon by the clock (or in the
//! menu bar) and the page in your browser. Opening the app again just opens the
//! page of the one that's running.
//!
//! Only this computer can reach it, until you tick "Use it from my phone or
//! tablet" in the icon's menu.

use crate::{arg, browse, demo_studio};
use ouroboros_studio::{native, web};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const NAME: &str = "Ouroboros Studio";

/// Print to the terminal it was started from, if it was (Windows gives an app none).
#[cfg(windows)]
pub fn use_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process: u32) -> i32;
        fn GetStdHandle(which: u32) -> isize;
    }
    const PARENT: u32 = u32::MAX;
    const STDERR: u32 = -12i32 as u32;
    unsafe {
        // leave it alone if the output goes to a file
        if matches!(GetStdHandle(STDERR), 0 | -1) {
            AttachConsole(PARENT);
        }
    }
}

/// Lets the installer see the studio is open, so it asks you to quit it first.
#[cfg(windows)]
fn mark_running() {
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(security: *const u8, owner: i32, name: *const u16) -> isize;
    }
    // AppMutex in packaging/windows/Studio.iss
    let name: Vec<u16> = "OuroborosStudioIsOpen\0".encode_utf16().collect();
    unsafe {
        CreateMutexW(std::ptr::null(), 0, name.as_ptr());
    }
}

enum Ev {
    /// the page is up (or why it isn't)
    Ready(Result<(), String>),
    Open,
    Lan,
    Quit,
    /// the address for phones and tablets
    Address(Option<String>),
}

/// Whether the studio is what's on this port.
fn is_studio(port: u16) -> bool {
    let ask = || -> std::io::Result<String> {
        let mut s = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_millis(500))?;
        s.set_read_timeout(Some(Duration::from_secs(2)))?;
        s.write_all(b"GET /api/hello HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
        let mut t = String::new();
        s.take(4096).read_to_string(&mut t)?;
        Ok(t)
    };
    ask().is_ok_and(|t| t.ends_with(web::HELLO))
}

/// This computer's address on the network, if it's on one.
fn lan_ip() -> Option<Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    // nothing is sent: this only picks the way out
    s.connect("192.0.2.1:9").ok()?;
    match s.local_addr().ok()? {
        SocketAddr::V4(a) if !a.ip().is_loopback() && !a.ip().is_unspecified() => Some(*a.ip()),
        _ => None,
    }
}

fn lan_file(home: &Path) -> PathBuf {
    home.join("share-on-network")
}

/// Serve this computer always, and the network while `lan` says so.
async fn serve(shared: web::Shared, listener: std::net::TcpListener, port: u16, mut lan: tokio::sync::watch::Receiver<bool>, ui: EventLoopProxy<Ev>) -> std::io::Result<()> {
    let app = web::app(shared);
    listener.set_nonblocking(true)?;
    let local = tokio::net::TcpListener::from_std(listener)?;
    let app2 = app.clone();
    tokio::spawn(async move {
        let mut at: Option<(Ipv4Addr, tokio::task::JoinHandle<()>)> = None;
        loop {
            let want = if *lan.borrow_and_update() { lan_ip() } else { None };
            if at.as_ref().map(|(ip, _)| *ip) != want {
                if let Some((_, t)) = at.take() {
                    t.abort();
                }
                if let Some(ip) = want {
                    if let Ok(l) = tokio::net::TcpListener::bind((ip, port)).await {
                        let app = app2.clone();
                        at = Some((ip, tokio::spawn(async move {
                            let _ = axum::serve(l, app).await;
                        })));
                    }
                }
                let _ = ui.send_event(Ev::Address(at.as_ref().map(|(ip, _)| format!("http://{ip}:{port}"))));
            }
            // turned on or off, or another network
            tokio::select! {
                r = lan.changed() => if r.is_err() { return },
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
        }
    });
    axum::serve(local, app).await
}

struct Tray {
    _icon: TrayIcon,
    address: MenuItem,
}

fn tray(lan: bool) -> Result<(Tray, CheckMenuItem), String> {
    let e = |e: &dyn std::fmt::Display| e.to_string();
    let menu = Menu::new();
    let open = MenuItem::with_id("open", format!("Open {NAME}"), true, None);
    let share = CheckMenuItem::with_id("lan", "Use it from my phone or tablet", true, lan, None);
    let address = MenuItem::with_id("address", "Only this computer can open it", false, None);
    let quit = MenuItem::with_id("quit", format!("Quit {NAME}"), true, None);
    menu.append_items(&[&open, &PredefinedMenuItem::separator(), &share, &address, &PredefinedMenuItem::separator(), &quit]).map_err(|x| e(&x))?;

    let mut r = png::Decoder::new(&include_bytes!("../data/ouroboros-studio-tray.png")[..]).read_info().map_err(|x| e(&x))?;
    let mut px = vec![0; r.output_buffer_size()];
    let info = r.next_frame(&mut px).map_err(|x| e(&x))?;
    px.truncate(info.buffer_size());
    let icon = Icon::from_rgba(px, info.width, info.height).map_err(|x| e(&x))?;
    let icon = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(NAME)
        .with_icon(icon)
        // on Windows a click opens the studio and a right click the menu
        .with_menu_on_left_click(cfg!(target_os = "macos"))
        .build()
        .map_err(|x| e(&x))?;
    Ok((Tray { _icon: icon, address }, share))
}

pub fn run(args: &[String], home: PathBuf) -> ! {
    let asked: Option<u16> = arg(args, "--port").and_then(|p| p.parse().ok());
    let quiet = args.iter().any(|a| a == "--no-open");
    let ports: Vec<u16> = asked.map(|p| vec![p]).unwrap_or_else(|| (7878..7888).collect());
    // the first port that's free, unless the studio is already open on one before it
    let mut found = None;
    for p in ports {
        match std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, p)) {
            Ok(l) => {
                found = Some((l, p));
                break;
            }
            Err(_) if is_studio(p) => {
                eprintln!("{NAME} is already open");
                if !quiet {
                    browse(&format!("http://localhost:{p}"));
                }
                std::process::exit(0);
            }
            Err(e) => eprintln!("Port {p}: {e}"),
        }
    }
    let Some((listener, port)) = found else {
        eprintln!("Another program is using the studio's port. Start it with --port and another number.");
        std::process::exit(3);
    };
    let url = format!("http://localhost:{port}");
    #[cfg(windows)]
    mark_running();

    #[allow(unused_mut)]
    let mut events = EventLoopBuilder::<Ev>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        // lives in the menu bar, not the Dock
        events.set_activation_policy(ActivationPolicy::Accessory);
    }

    let mut lan = lan_file(&home).exists();
    let (lan_tx, lan_rx) = tokio::sync::watch::channel(lan);
    let (studio_tx, studio_rx) = mpsc::channel::<web::Shared>();
    let demo = args.iter().any(|a| a == "--demo");
    let (ui, at) = (events.create_proxy(), home.clone());
    std::thread::spawn(move || {
        let shared = if demo { demo_studio(at) } else { native::launch(at) };
        let _ = studio_tx.send(shared.clone());
        let r = tokio::runtime::Runtime::new().and_then(|rt| {
            let _ = ui.send_event(Ev::Ready(Ok(())));
            rt.block_on(serve(shared, listener, port, lan_rx, ui.clone()))
        });
        if let Err(e) = r {
            let _ = ui.send_event(Ev::Ready(Err(e.to_string())));
        }
    });

    let ui = events.create_proxy();
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        let _ = match e.id().0.as_str() {
            "open" => ui.send_event(Ev::Open),
            "lan" => ui.send_event(Ev::Lan),
            "quit" => ui.send_event(Ev::Quit),
            _ => Ok(()),
        };
    })));
    let ui = events.create_proxy();
    TrayIconEvent::set_event_handler(Some(Arc::new(move |e: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            if cfg!(windows) {
                let _ = ui.send_event(Ev::Open);
            }
        }
    })));

    let mut icon = None;
    let mut ready = false;
    events.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            // macOS only takes an icon once the app is running
            Event::NewEvents(StartCause::Init) => match tray(lan) {
                Ok(t) => {
                    eprintln!("The icon is there");
                    icon = Some(t);
                }
                Err(e) => eprintln!("Couldn't add the icon: {e}"),
            },
            Event::UserEvent(Ev::Ready(Ok(()))) => {
                ready = true;
                eprintln!("{NAME} is at {url}");
                if !quiet {
                    browse(&url);
                }
            }
            Event::UserEvent(Ev::Ready(Err(e))) => {
                eprintln!("The page stopped: {e}");
                std::process::exit(3);
            }
            // clicking the app again while it runs, on a Mac
            Event::UserEvent(Ev::Open) | Event::Reopen { .. } => {
                if ready {
                    browse(&url);
                }
            }
            Event::UserEvent(Ev::Lan) => {
                lan = !lan;
                let f = lan_file(&home);
                let _ = if lan { std::fs::write(&f, "") } else { std::fs::remove_file(&f) };
                if let Some((_, share)) = &icon {
                    share.set_checked(lan);
                }
                let _ = lan_tx.send(lan);
            }
            Event::UserEvent(Ev::Address(a)) => {
                if let Some((t, _)) = &icon {
                    t.address.set_text(match a {
                        Some(a) => format!("On the same Wi-Fi, open {a}"),
                        None if lan => "This computer isn't on a network".into(),
                        None => "Only this computer can open it".into(),
                    });
                }
            }
            Event::UserEvent(Ev::Quit) => {
                icon = None; // so it doesn't stay by the clock
                // end what's being recorded, and let it be written
                if let Ok(s) = studio_rx.try_recv() {
                    s.lock().stop_loops();
                    std::thread::sleep(Duration::from_millis(250));
                    let until = Instant::now() + Duration::from_secs(5);
                    while Instant::now() < until && !s.lock().loops_saved() {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                std::process::exit(0);
            }
            _ => {}
        }
    })
}
