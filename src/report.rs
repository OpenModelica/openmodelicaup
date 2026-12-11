//! Where the commands say what they do: stderr on the command line, the
//! window of `gui`.

use std::io::IsTerminal;

pub trait Report: Sync {
    fn note(&self, text: &str);
    /// `received` of `total` bytes are downloaded; `done` comes last.
    fn progress(&self, received: u64, total: u64, done: bool);
}

pub struct Stderr;

impl Report for Stderr {
    fn note(&self, text: &str) {
        eprintln!("{text}");
    }

    fn progress(&self, received: u64, total: u64, done: bool) {
        if !std::io::stderr().is_terminal() {
            return;
        }
        let mb = |n: u64| n as f64 / 1e6;
        eprint!("\r{:.1} of {:.1} MB", mb(received), mb(total));
        if done {
            eprintln!();
        }
    }
}
