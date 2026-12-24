//! The transport under `lattice msg/query/subscribe` on macOS, and under the tour's and the
//! settings window's messages (`control.rs`): a Unix socket in the per-user temporary folder
//! (`$TMPDIR`, which only the user can open). Each message is a frame: kind (u32), length
//! (u32), then that many bytes, little-endian. What's in requests, replies and events is
//! `crate::ipc`'s, as on Windows.
//!
//! lattice reads each connection on a thread of its own; requests for the WM thread are
//! posted to it. Replies and events can be written from several threads at once, so each
//! connection's writes take turns behind a lock.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use crate::ipc::{Inbox, KIND_EVENT, KIND_REPLY, KIND_REQUEST, MAX_REQUEST, Received, Waited};

/// Who a reply or event goes to: a connection, numbered from 1.
pub type Peer = isize;

/// The other kinds of message on the socket (`crate::ipc`'s are requests, replies, events):
/// the tour and the settings window talking to lattice (`control.rs`). Each has an 8-byte
/// little-endian argument and, except reload and quit, an 8-byte answer sent as a reply.
pub(super) const KIND_TOUR_STATUS: usize = 0x4C54_5453; // "LTTS"
pub(super) const KIND_TOUR_RECT: usize = 0x4C54_5452; // "LTTR"
pub(super) const KIND_RELOAD: usize = 0x4C54_524C; // "LTRL"
pub(super) const KIND_QUIT: usize = 0x4C54_5154; // "LTQT"
pub(super) const KIND_APPLY: usize = 0x4C54_4150; // "LTAP"
pub(super) const KIND_HOLD_KEYS: usize = 0x4C54_484B; // "LTHK"
pub(super) const KIND_HAND_OVER: usize = 0x4C54_484F; // "LTHO"

/// Replies, events and answers bigger than this are refused as garbage.
const MAX_FRAME: usize = 64 * 1024 * 1024;

pub(super) fn socket_path() -> PathBuf {
    std::env::temp_dir().join("lattice.sock")
}

pub(super) fn write_frame(w: &mut impl Write, kind: usize, bytes: &[u8]) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(8 + bytes.len());
    buf.extend_from_slice(&(kind as u32).to_le_bytes());
    buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    buf.extend_from_slice(bytes);
    w.write_all(&buf)?;
    w.flush()
}

/// One frame; None at the end of the stream, or when the frame is bigger than `max`.
pub(super) fn read_frame(r: &mut impl Read, max: usize) -> Option<(usize, Vec<u8>)> {
    let mut head = [0u8; 8];
    r.read_exact(&mut head).ok()?;
    let kind = u32::from_le_bytes(head[..4].try_into().ok()?) as usize;
    let len = u32::from_le_bytes(head[4..].try_into().ok()?) as usize;
    if len > max {
        return None;
    }
    let mut bytes = vec![0u8; len];
    r.read_exact(&mut bytes).ok()?;
    Some((kind, bytes))
}

// ---------------------------------------------------------------------------------------------
// lattice's side

static NEXT_PEER: AtomicIsize = AtomicIsize::new(1);
static PEERS: LazyLock<Mutex<HashMap<Peer, Arc<Mutex<UnixStream>>>>> = LazyLock::new(Default::default);

fn peer(p: Peer) -> Option<Arc<Mutex<UnixStream>>> {
    PEERS.lock().unwrap_or_else(|e| e.into_inner()).get(&p).cloned()
}

fn drop_peer(p: Peer) {
    PEERS.lock().unwrap_or_else(|e| e.into_inner()).remove(&p);
}

/// Sends `bytes` to `to`; false if it's gone, or didn't read them within `timeout`.
pub fn send(to: Peer, kind: usize, bytes: &[u8], timeout: Duration) -> bool {
    let Some(stream) = peer(to) else { return false };
    let mut s = stream.lock().unwrap_or_else(|e| e.into_inner());
    let _ = s.set_write_timeout(Some(timeout.max(Duration::from_millis(1))));
    let ok = write_frame(&mut *s, kind, bytes).is_ok();
    drop(s);
    if !ok {
        drop_peer(to);
    }
    ok
}

fn answer(to: Peer, value: u64) {
    send(to, KIND_REPLY, &value.to_le_bytes(), Duration::from_secs(1));
}

fn arg(bytes: &[u8]) -> u64 {
    bytes.get(..8).and_then(|b| b.try_into().ok()).map_or(0, u64::from_le_bytes)
}

/// Reads one connection's frames until it closes.
fn serve_peer(id: Peer, mut reader: UnixStream) {
    while let Some((kind, bytes)) = read_frame(&mut reader, MAX_REQUEST) {
        match kind {
            KIND_REQUEST => match crate::ipc::received(id, &bytes) {
                Received::Queue(req) => super::hooks::post(super::hooks::Incoming::Ipc(req)),
                Received::Handled | Received::NotOurs => {}
            },
            // Atomics only: answered here, not on the WM thread.
            KIND_TOUR_STATUS => answer(id, crate::shared::tour_status(arg(&bytes) != 0)),
            KIND_TOUR_RECT => answer(id, crate::shared::tour_rect(arg(&bytes) as usize)),
            KIND_HOLD_KEYS => crate::shared::hold_keys(arg(&bytes) != 0),
            KIND_RELOAD => crate::shared::send_command(crate::config::Command::Reload),
            // The clean way out, as closing the control window is on Windows.
            KIND_QUIT => crate::shared::send_command(crate::config::Command::Quit),
            KIND_APPLY => crate::shared::send_command(crate::config::Command::Apply),
            KIND_HAND_OVER => crate::shared::send_command(crate::config::Command::HandOver),
            other => log::warn!("ipc: unknown message kind {other:#x}"),
        }
    }
    drop_peer(id);
}

/// Listens on the socket, a thread per connection. A socket file left by a lattice that died
/// is replaced (only one lattice runs: `process::single_instance`).
pub(super) fn serve() {
    let path = socket_path();
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            log::error!("ipc: can't listen on {}: {e}; lattice msg, query and subscribe won't reach it", path.display());
            return;
        }
    };
    let spawned = std::thread::Builder::new().name("lattice-ipc".into()).spawn(move || {
        for conn in listener.incoming() {
            let Ok(stream) = conn else { continue };
            let Ok(writer) = stream.try_clone() else { continue };
            let id = NEXT_PEER.fetch_add(1, Ordering::Relaxed);
            PEERS.lock().unwrap_or_else(|e| e.into_inner()).insert(id, Arc::new(Mutex::new(writer)));
            let _ = std::thread::Builder::new().name("lattice-ipc-peer".into()).spawn(move || serve_peer(id, stream));
        }
    });
    if let Err(e) = spawned {
        log::error!("ipc: {e}");
    }
}

/// Removes the socket file, so clients don't find a lattice that's gone.
pub(super) fn stop() {
    let _ = std::fs::remove_file(socket_path());
}

// ---------------------------------------------------------------------------------------------
// The CLI's side

/// The connection to lattice. A thread reads what lattice sends into a channel, so waiting
/// with a timeout never leaves half a frame read.
pub struct Client {
    stream: Mutex<UnixStream>,
    incoming: Receiver<(usize, Vec<u8>)>,
    inbox: Mutex<Inbox>,
}

/// Connects to the socket, with a thread forwarding every frame that arrives.
pub(super) fn connect() -> Result<(UnixStream, Receiver<(usize, Vec<u8>)>), String> {
    let stream = UnixStream::connect(socket_path()).map_err(|_| "lattice isn't running".to_string())?;
    let mut reader = stream.try_clone().map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("lattice-ipc-client".into())
        .spawn(move || {
            while let Some(frame) = read_frame(&mut reader, MAX_FRAME) {
                if tx.send(frame).is_err() {
                    break;
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok((stream, rx))
}

impl Client {
    pub fn connect() -> Result<Client, String> {
        let (stream, incoming) = connect()?;
        Ok(Client { stream: Mutex::new(stream), incoming, inbox: Mutex::new(Default::default()) })
    }

    /// Sends one request; Ok once it's written (the answer comes later, as a reply).
    pub fn send(&self, bytes: &[u8]) -> Result<(), String> {
        let mut s = self.stream.lock().unwrap_or_else(|e| e.into_inner());
        let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
        write_frame(&mut *s, KIND_REQUEST, bytes).map_err(|e| format!("lattice isn't responding ({e})"))
    }

    /// Waits until `take` finds what it wants, the time is up, or lattice exits.
    pub fn wait<T>(&self, timeout: Option<Duration>, mut take: impl FnMut(&mut Inbox) -> Option<T>) -> Waited<T> {
        let start = Instant::now();
        let mut inbox = self.inbox.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(v) = take(&mut inbox) {
                return Waited::Got(v);
            }
            let got = match timeout {
                Some(t) => {
                    let rest = t.saturating_sub(start.elapsed());
                    if rest.is_zero() {
                        return Waited::TimedOut;
                    }
                    self.incoming.recv_timeout(rest)
                }
                None => self.incoming.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match got {
                Ok((kind, bytes)) if matches!(kind, KIND_REPLY | KIND_EVENT) => inbox.push_back((kind, bytes)),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return Waited::TimedOut,
                Err(RecvTimeoutError::Disconnected) => return Waited::Gone,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, KIND_REQUEST, b"{\"v\":1}").unwrap();
        write_frame(&mut buf, KIND_EVENT, b"").unwrap();
        assert_eq!(&buf[..8], &[0x51, 0x52, 0x54, 0x4C, 7, 0, 0, 0]);
        let mut r = &buf[..];
        assert_eq!(read_frame(&mut r, 100), Some((KIND_REQUEST, b"{\"v\":1}".to_vec())));
        assert_eq!(read_frame(&mut r, 100), Some((KIND_EVENT, Vec::new())));
        assert_eq!(read_frame(&mut r, 100), None);
    }

    #[test]
    fn oversized_and_truncated_frames_end_the_stream() {
        let mut buf = Vec::new();
        write_frame(&mut buf, KIND_REQUEST, &[0u8; 32]).unwrap();
        assert_eq!(read_frame(&mut &buf[..], 31), None);
        assert_eq!(read_frame(&mut &buf[..20], 100), None);
    }

    #[test]
    fn arguments() {
        assert_eq!(arg(&7u64.to_le_bytes()), 7);
        assert_eq!(arg(&[1, 2]), 0);
    }

    /// A client and a stand-in server over a real socket pair: requests are framed, replies
    /// reach `wait`, and a closed server reads as gone.
    #[test]
    fn client_waits_for_replies() {
        let (server, client_end) = UnixStream::pair().unwrap();
        let mut reader = client_end.try_clone().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            while let Some(f) = read_frame(&mut reader, MAX_FRAME) {
                if tx.send(f).is_err() {
                    break;
                }
            }
        });
        let client = Client { stream: Mutex::new(client_end), incoming: rx, inbox: Mutex::new(Default::default()) };
        client.send(b"hello").unwrap();
        let mut s = server.try_clone().unwrap();
        assert_eq!(read_frame(&mut s, 100), Some((KIND_REQUEST, b"hello".to_vec())));
        write_frame(&mut s, KIND_EVENT, b"e").unwrap();
        write_frame(&mut s, KIND_REPLY, b"r").unwrap();
        let got = client.wait(Some(Duration::from_secs(2)), |q| {
            let at = q.iter().position(|(k, _)| *k == KIND_REPLY)?;
            q.remove(at).map(|(_, b)| b)
        });
        assert!(matches!(got, Waited::Got(b) if b == b"r"));
        // The event stayed in the inbox.
        assert!(matches!(client.wait(Some(Duration::from_millis(10)), |q| q.pop_front()), Waited::Got((KIND_EVENT, _))));
        assert!(matches!(client.wait(Some(Duration::from_millis(20)), |q| q.pop_front()), Waited::TimedOut));
        drop(s);
        drop(server);
        assert!(matches!(client.wait(Some(Duration::from_secs(2)), |q| q.pop_front()), Waited::Gone));
    }
}
