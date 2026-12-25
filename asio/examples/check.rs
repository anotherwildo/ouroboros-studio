//! Lists the ASIO drivers, and tries one:
//!
//!     cargo run -p ouroboros-asio --example check -- "ASIO Sample"

use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn main() {
    let all = ouroboros_asio::drivers();
    println!("drivers: {all:?}");
    let Some(name) = std::env::args().nth(1) else { return };
    // opened, closed and opened again, as when its settings change
    for round in 1..=3 {
        let mut d = ouroboros_asio::Driver::open(&name).unwrap_or_else(|e| fail(&e));
        println!("{:?}", d.info);
        let blocks = Arc::new(AtomicUsize::new(0));
        let peaks = Arc::new(Mutex::new(vec![0.0f32; d.info.inputs]));
        let (b, p) = (blocks.clone(), peaks.clone());
        let r = d
            .start(0, 16, 16, Box::new(move |i, o, n| {
                b.fetch_add(1, Relaxed);
                assert!(i.iter().chain(o.iter()).all(|c| c.len() == n));
                for (p, c) in p.lock().unwrap().iter_mut().zip(i) {
                    *p = c.iter().fold(*p, |a, x| a.max(x.abs()));
                }
                // what comes in goes out
                for (o, i) in o.iter_mut().zip(i) {
                    o.copy_from_slice(i);
                }
            }))
            .unwrap_or_else(|e| fail(&e));
        std::thread::sleep(Duration::from_secs(1));
        println!("round {round}: {r:?}, {} blocks, input levels {:?}, restart {}", blocks.load(Relaxed), peaks.lock().unwrap(), d.needs_restart());
        if blocks.load(Relaxed) < 10 {
            fail("it isn't running");
        }
        drop(d);
        let n = blocks.load(Relaxed);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(n, blocks.load(Relaxed), "it goes on after it's closed");
    }
    println!("all good");
}

fn fail(e: &str) -> ! {
    println!("failed: {e}");
    std::process::exit(1)
}
