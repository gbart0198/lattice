//! Other lattice processes (the tour, the settings window) talking to the running lattice,
//! over the same socket as `lattice msg` (`ipc.rs`), with message kinds of their own.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::Mutex;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use super::ipc::{self, KIND_APPLY, KIND_HAND_OVER, KIND_HOLD_KEYS, KIND_QUIT, KIND_RELOAD, KIND_TOUR_RECT, KIND_TOUR_STATUS};
use crate::ipc::KIND_REPLY;

/// The running lattice, as another process reaches it.
pub struct Lattice {
    stream: Mutex<UnixStream>,
    answers: Mutex<Receiver<(usize, Vec<u8>)>>,
}

/// The running lattice, if there is one.
pub fn find() -> Option<Lattice> {
    let (stream, answers) = ipc::connect().ok()?;
    Some(Lattice { stream: Mutex::new(stream), answers: Mutex::new(answers) })
}

impl Lattice {
    fn tell(&self, kind: usize, arg: u64) -> bool {
        let mut s = self.stream.lock().unwrap_or_else(|e| e.into_inner());
        let _ = s.set_write_timeout(Some(Duration::from_millis(250)));
        ipc::write_frame(&mut *s, kind, &arg.to_le_bytes()).and_then(|_| s.flush()).is_ok()
    }

    /// One question; None when it doesn't answer in time.
    fn ask(&self, kind: usize, arg: u64) -> Option<u64> {
        let answers = self.answers.lock().unwrap_or_else(|e| e.into_inner());
        // An answer that came too late for the last question.
        while answers.try_recv().is_ok() {}
        if !self.tell(kind, arg) {
            return None;
        }
        match answers.recv_timeout(Duration::from_millis(250)).ok()? {
            (KIND_REPLY, b) => b.get(..8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes),
            _ => None,
        }
    }

    /// The tour checks in (`running`) or says it ended; `shared::TourStatus::pack`ed.
    pub fn tour_status(&self, running: bool) -> Option<u64> {
        self.ask(KIND_TOUR_STATUS, running as u64)
    }

    /// Where `shared::Anchor` number `anchor` is, `shared::pack_rect`ed (0: nowhere).
    pub fn tour_rect(&self, anchor: usize) -> Option<u64> {
        self.ask(KIND_TOUR_RECT, anchor as u64)
    }

    /// Asks it to read config.toml again; false if the message couldn't be sent.
    pub fn reload(&self) -> bool {
        self.tell(KIND_RELOAD, 0)
    }

    /// Has its keybinds pass keys on for a moment (`true`, said again to go on), or not any more.
    pub fn hold_keys(&self, hold: bool) {
        self.tell(KIND_HOLD_KEYS, hold as u64);
    }

    /// `reload` after the settings window saved: workspaces keep their own layouts.
    pub fn apply(&self) -> bool {
        self.tell(KIND_APPLY, 0)
    }

    /// Asks it to quit for one about to start in its place: windows on hidden workspaces stay
    /// where they are, so nothing flies back on screen only to be put away again.
    pub fn hand_over(&self) {
        self.tell(KIND_HAND_OVER, 0);
    }

    /// Asks it to quit the clean way (every hidden window shown again).
    pub fn quit(&self) {
        self.tell(KIND_QUIT, 0);
    }
}
