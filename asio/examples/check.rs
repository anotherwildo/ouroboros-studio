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
        // the sample driver has a sine on odd inputs and a louder saw on even ones: the third round
        // listens to input 2 alone
        let setup = ouroboros_asio::Setup { block: 0, first_input: (round == 3) as usize, inputs: if round == 3 { 1 } else { 16 }, first_output: 0, outputs: 16 };
        let peaks = Arc::new(Mutex::new(vec![0.0f32; if round == 3 { 1 } else { d.info.inputs }]));
        let (b, p) = (blocks.clone(), peaks.clone());
        let r = d
            .start(setup, Box::new(move |i, o, n| {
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
        if name.starts_with("ASIO Sample") && round == 3 && peaks.lock().unwrap()[0] < 0.9 {
            fail("that isn't input 2");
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
