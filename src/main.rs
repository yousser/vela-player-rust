//! Vela Player (Rust): a fan rewrite of the Vela Player media player.
//! Playback uses libVLC, the interface uses Slint.

mod config;
mod library;
mod vlc;

slint::include_modules!();

use std::path::Path;
use std::time::{Duration, Instant};

/// Headless checks used by CI. `--selftest` starts libVLC and prints its version.
/// `--selftest <file>` also plays the file for about two seconds with dummy outputs.
fn selftest(file: Option<&str>) -> i32 {
    let args = ["--intf=dummy", "--no-video-title-show", "--vout=dummy", "--aout=dummy", "--no-osd"];
    let inst = match vlc::Instance::new(&args) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("selftest: {e}");
            return 2;
        }
    };
    println!("libVLC {}", vlc::Instance::version());
    let Some(file) = file else {
        return 0;
    };
    let mut player = match vlc::Player::new(&inst, 50) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("selftest: {e}");
            return 3;
        }
    };
    if let Err(e) = player.open(&inst, Path::new(file)) {
        eprintln!("selftest: {e}");
        return 4;
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(100));
        if player.state() == vlc::STATE_ERROR {
            eprintln!("selftest: playback error");
            return 5;
        }
    }
    println!("played about {} ms, state {}", player.time_ms(), player.state());
    0
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--selftest") {
        std::process::exit(selftest(args.get(2).map(String::as_str)));
    }
    let ui = MainWindow::new()?;
    ui.run()?;
    Ok(())
}
