//! Second-launch handoff — the control channel a fresh `photon-messenger` invocation uses to tell the RESIDENT instance "show yourself" instead of dying with an "already running" error.
//! One verb, one direction: `show\n`. No state crosses; the resident side reacts by surfacing its window (`PhotonEvent::ShowWindow` → `EventResponse::ShowWindow`). Anything richer belongs in the app protocol, not here.
//! Transport per platform: a Unix domain socket at the dir-keyed runtime path (`storage::runtime_artifact`; created ONLY after the flock single-instance guard is won, so a stale path can be unlinked safely), and on Windows the single-instance TcpListener itself doubles as the channel (it already exists, it's already dir-keyed, and any same-user process that could connect could equally just launch the app — "show the window" needs no authentication).
//! OPEN (security audit UPW-018, Windows half): the loopback port is reachable by every local user of the machine, not only ours, so a `yield` from another account can make a headless lifeline exit; a per-run secret needs a same-user place to share it (a new runtime artifact = an owner decision, Rule -1) or a peer-session check thru the TCP table, so it waits on Nick.

use std::io::{Read, Write};

/// The listener the resident instance accepts handoffs on, parked here by `main` (which owns lock acquisition) until the app spawns the accept thread once it has an event proxy to forward to.
enum ControlListener {
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixListener),
    Tcp(std::net::TcpListener),
}

static LISTENER: std::sync::Mutex<Option<ControlListener>> = std::sync::Mutex::new(None);

#[cfg(unix)]
fn socket_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    // The name is fgtw's rule, the one a bridge on this computer finds the socket by.
    fgtw::bridge::socket_at(&crate::storage::runtime_dir(), data_dir)
}

/// Resident side, unix: bind the control socket. Call ONLY while holding the single-instance flock — that guarantee is what makes unlinking a leftover socket path safe (the previous owner is dead; the kernel freed its flock).
#[cfg(unix)]
pub fn install_unix_listener(data_dir: &std::path::Path) {
    let path = socket_path(data_dir);
    if let Some(parent) = path.parent() {
        crate::log_err!(std::fs::create_dir_all(parent), "CONTROL: socket directory create {}", parent.display());
    }
    // A leftover socket from a dead owner is unlinked; no leftover (NotFound) is the common case and says nothing.
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => crate::logf!("CONTROL: leftover socket {} remove failed: {}", path.display(), e),
        _ => {}
    }
    match std::os::unix::net::UnixListener::bind(&path) {
        Ok(l) => {
            *LISTENER.lock().unwrap() = Some(ControlListener::Unix(l));
            *BOUND.lock().unwrap() = Some(path);
        }
        Err(e) => crate::logf!(
            "CONTROL: bind {} failed: {} (second-launch handoff disabled)",
            path.display(),
            e
        ),
    }
}

/// Resident side, windows: adopt a clone of the single-instance TcpListener as the control channel.
pub fn install_tcp_listener(listener: std::net::TcpListener) {
    *LISTENER.lock().unwrap() = Some(ControlListener::Tcp(listener));
}

/// Resident side: start the accept loop, forwarding each `show` to the UI thread via the wake proxy. Called once from `set_event_proxy`; a no-op if `main` never parked a listener (handoff disabled, nothing to serve).
/// The CURRENT wake target — swappable so a re-registered proxy (the embedded lifeline replacing a dead winit loop's, docs/headless-lifeline.md) re-aims the long-lived accept thread instead of it poking a corpse.
static CURRENT_PROXY: std::sync::Mutex<
    Option<std::sync::Arc<dyn fluor::host::WakeSender<crate::ui::PhotonEvent>>>,
> = std::sync::Mutex::new(None);

/// A command document waiting for the pump, with the connection its reply goes back on (docs/headless-cli.md). The accept thread only reads and queues; the pump thread — the one that owns `PhotonApp` — executes and writes the reply.
#[cfg(unix)]
pub struct PendingCommand {
    pub request: Vec<u8>,
    pub stream: std::os::unix::net::UnixStream,
}

#[cfg(unix)]
static COMMANDS: std::sync::Mutex<std::collections::VecDeque<PendingCommand>> = std::sync::Mutex::new(std::collections::VecDeque::new());

/// Set by the headless pump (and only it): this process has no window.
/// Every Photon drains the command queue since 2026-12-30 (`drain_core_channels`); the flag is what `status` reports so `photon-cli stop` stops a lifeline and never a Photon someone is looking at.
static HEADLESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A bridge's request for a signed hello (fgtw `bridge_sign`), with the connection its answer goes back on.
/// Kept apart from [`COMMANDS`]: every Photon answers these, with a window or without, so they are queued whether or not a headless pump is serving the CLI's verbs.
#[cfg(unix)]
static SIGNS: std::sync::Mutex<std::collections::VecDeque<PendingCommand>> = std::sync::Mutex::new(std::collections::VecDeque::new());

/// The root helper's request for the grants of the rows now running (fgtw `bridge_root_ask`), with the connection its answer goes back on.
#[cfg(unix)]
static ROOTS: std::sync::Mutex<std::collections::VecDeque<PendingCommand>> = std::sync::Mutex::new(std::collections::VecDeque::new());

/// A program on this computer asking the attest's holder to work a sibling, or which devices the fleet has (fgtw `bridge_do`, `bridge_devices`), with the connection its answer goes back on.
/// Answered by every Photon, with a window or without, like [`SIGNS`]; the answer to a `bridge_do` may be a while coming, so its connection is held until the host has answered.
#[cfg(unix)]
static DOORS: std::sync::Mutex<std::collections::VecDeque<PendingCommand>> = std::sync::Mutex::new(std::collections::VecDeque::new());

/// Every bridge request queued since the last call, oldest first.
#[cfg(unix)]
pub fn take_doors() -> Vec<PendingCommand> {
    DOORS.lock().unwrap().drain(..).collect()
}

/// Every root request queued since the last call, oldest first.
#[cfg(unix)]
pub fn take_roots() -> Vec<PendingCommand> {
    ROOTS.lock().unwrap().drain(..).collect()
}

/// Where this process bound its control socket: what a bridge shell hands the root helper so it can ask.
#[cfg(unix)]
static BOUND: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

/// The bound control socket's path, once there is one.
#[cfg(unix)]
pub fn bound_socket() -> Option<std::path::PathBuf> {
    BOUND.lock().unwrap().clone()
}

/// Every hello request queued since the last call, oldest first.
#[cfg(unix)]
pub fn take_signs() -> Vec<PendingCommand> {
    SIGNS.lock().unwrap().drain(..).collect()
}

/// The connection of one command whose answer comes later (a wave export decodes on its own thread): held here until the work reports, then answered and closed.
#[cfg(unix)]
static HELD_REPLY: std::sync::Mutex<Option<std::os::unix::net::UnixStream>> = std::sync::Mutex::new(None);

/// Hold a command's connection for its later answer. One at a time: the caller refuses a second while one is held (`reply_held`).
#[cfg(unix)]
pub fn hold_reply(stream: std::os::unix::net::UnixStream) {
    *HELD_REPLY.lock().unwrap() = Some(stream);
}

/// Is a command waiting on its later answer?
#[cfg(unix)]
pub fn reply_held() -> bool {
    HELD_REPLY.lock().unwrap().is_some()
}

/// The held connection, taken to be answered.
#[cfg(unix)]
pub fn take_held_reply() -> Option<std::os::unix::net::UnixStream> {
    HELD_REPLY.lock().unwrap().take()
}

/// The headless pump announces itself.
pub fn serve_commands() {
    HEADLESS.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Is this process the headless pump?
pub fn is_headless() -> bool {
    HEADLESS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Everything queued since the last call, oldest first.
#[cfg(unix)]
pub fn take_commands() -> Vec<PendingCommand> {
    COMMANDS.lock().unwrap().drain(..).collect()
}

/// The user id of the process at the other end of a control connection, asked of the kernel (never of the peer). `None` = the kernel would not say.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_uid(s: &std::os::unix::net::UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred` is a live `ucred` and `len` its exact size; the kernel writes at most `len` bytes and the descriptor is this stream's own for the whole call.
    let rc = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, &mut cred as *mut libc::ucred as *mut libc::c_void, &mut len) };
    (rc == 0 && len as usize == std::mem::size_of::<libc::ucred>()).then_some(cred.uid)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn peer_uid(s: &std::os::unix::net::UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let (mut uid, mut gid): (libc::uid_t, libc::gid_t) = (0, 0);
    // SAFETY: both out-pointers are live locals and the descriptor is this stream's own for the whole call.
    let rc = unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) };
    (rc == 0).then_some(uid)
}

/// THE CONTROL SOCKET ANSWERS ITS OWN USER ONLY (security audit UPW-018, and the gate docs/headless-cli.md's verbs wait on): the connection's far end is the user this process runs as, by the kernel's word.
/// The socket's directory is already private to that user; this holds when the directory is not (a shared temp fallback, a loosened mode, a descriptor handed across users).
#[cfg(unix)]
fn peer_is_us(s: &std::os::unix::net::UnixStream) -> bool {
    // SAFETY: `geteuid` takes nothing, changes nothing and cannot fail.
    let ours = unsafe { libc::geteuid() };
    match peer_uid(s) {
        Some(uid) if uid == ours => true,
        Some(uid) => {
            crate::logf!("CONTROL: refused a connection from user {} (this process is user {})", uid, ours);
            false
        }
        None => {
            crate::log("CONTROL: refused a connection whose user the kernel would not name");
            false
        }
    }
}

/// A command document is a COMPLETE VSF file (its `RÅ<` magic); the legacy `show`/`yield` handoff words never start with it.
/// The cap is what one request may make this process hold: 2^26, because a `bridge_do` carries its verb's argument whole (a kist's capsule for `stow` is tens of megabytes) and the bridge's own ceiling for one blob is the same (fleet_bridge.rs BLOB_MOST). It was 2^20 until 2026-12-27; only this user's own processes reach the socket (`peer_is_us`).
#[cfg(unix)]
const COMMAND_MAX: u64 = 1 << 26;

pub fn spawn_accept_thread(
    proxy: std::sync::Arc<dyn fluor::host::WakeSender<crate::ui::PhotonEvent>>,
) {
    // Refresh FIRST: on a second registration the listener is already taken and we return below, but the running thread must still start waking the NEW loop.
    *CURRENT_PROXY.lock().unwrap() = Some(proxy);
    let Some(listener) = LISTENER.lock().unwrap().take() else {
        return;
    };
    std::thread::spawn(move || {
        let handle = |buf: &[u8]| {
            let Some(proxy) = CURRENT_PROXY.lock().unwrap().clone() else {
                return;
            };
            let proxy = &proxy;
            if buf.starts_with(b"show") {
                crate::log("CONTROL: show requested by a second launch — surfacing the window");
                crate::log_err!(proxy.send(crate::ui::PhotonEvent::ShowWindow), "CONTROL: waking the UI to show the window");
            } else if buf.starts_with(b"yield") {
                // A full-UI launch wants the lock (docs/headless-lifeline.md). The LIFELINE pump exits on this event; a full-UI instance just surfaces (its on_user_event maps Yield → ShowWindow behavior) and keeps the lock — the requester's re-acquire then fails and it falls back to the show path.
                crate::log("CONTROL: yield requested by a full-UI launch");
                crate::log_err!(proxy.send(crate::ui::PhotonEvent::Yield), "CONTROL: waking the UI to yield");
            }
        };
        match listener {
            #[cfg(unix)]
            ControlListener::Unix(l) => {
                for stream in l.incoming() {
                    let Ok(mut s) = stream else { continue };
                    if !peer_is_us(&s) {
                        continue;
                    }
                    // The same read deadline the TCP branch has (security audit UPW-018): a local connector that opens the socket and sends nothing would otherwise park this accept thread forever, and the second-launch show/yield handoff with it.
                    if !crate::log_err!(s.set_read_timeout(Some(std::time::Duration::from_millis(500))), "CONTROL: read deadline set") {
                        continue;
                    }
                    // The handoff words are tiny and a command document is bigger: read to EOF under a hard cap (clients half-close after writing), then dispatch on the first bytes.
                    let mut buf = Vec::new();
                    crate::log_err!(std::io::Read::take(&mut s, COMMAND_MAX).read_to_end(&mut buf), "CONTROL: read request");
                    if buf.starts_with("R\u{c5}<".as_bytes()) {
                        if fgtw::bridge::sign_asked(&buf).is_ok() {
                            crate::log_err!(s.set_write_timeout(Some(std::time::Duration::from_secs(5))), "CONTROL: write deadline set");
                            SIGNS.lock().unwrap().push_back(PendingCommand { request: buf, stream: s });
                            // Any variant is a pure wake: the core's edges answer the request on the thread that owns the app.
                            if let Some(proxy) = CURRENT_PROXY.lock().unwrap().clone() {
                                crate::log_err!(proxy.send(crate::ui::PhotonEvent::NetworkUpdate), "CONTROL: waking the core for a hello request");
                            }
                            continue;
                        }
                        if fgtw::bridge::devices_asked(&buf) || fgtw::bridge::do_asked(&buf).is_ok() {
                            crate::log_err!(s.set_write_timeout(Some(std::time::Duration::from_secs(5))), "CONTROL: write deadline set");
                            DOORS.lock().unwrap().push_back(PendingCommand { request: buf, stream: s });
                            if let Some(proxy) = CURRENT_PROXY.lock().unwrap().clone() {
                                crate::log_err!(proxy.send(crate::ui::PhotonEvent::NetworkUpdate), "CONTROL: waking the core for a bridge request");
                            }
                            continue;
                        }
                        if fgtw::bridge::root_asked(&buf) {
                            crate::log_err!(s.set_write_timeout(Some(std::time::Duration::from_secs(5))), "CONTROL: write deadline set");
                            ROOTS.lock().unwrap().push_back(PendingCommand { request: buf, stream: s });
                            if let Some(proxy) = CURRENT_PROXY.lock().unwrap().clone() {
                                crate::log_err!(proxy.send(crate::ui::PhotonEvent::NetworkUpdate), "CONTROL: waking the core for a root request");
                            }
                            continue;
                        }
                        crate::log_err!(s.set_write_timeout(Some(std::time::Duration::from_secs(5))), "CONTROL: write deadline set");
                        COMMANDS.lock().unwrap().push_back(PendingCommand { request: buf, stream: s });
                        // Any variant is a pure wake: the draw tick and the headless pump both drain the queue.
                        if let Some(proxy) = CURRENT_PROXY.lock().unwrap().clone() {
                            crate::log_err!(proxy.send(crate::ui::PhotonEvent::NetworkUpdate), "CONTROL: waking the core for a command");
                        }
                        continue;
                    }
                    handle(&buf);
                }
            }
            ControlListener::Tcp(l) => {
                for stream in l.incoming() {
                    let Ok(mut s) = stream else { continue };
                    // Loopback-only by bind; a brief read deadline so a port-scanner's half-open connect can't wedge the accept loop.
                    // Without the deadline that wedge is possible, so a connection that refuses one is dropped unread.
                    if !crate::log_err!(s.set_read_timeout(Some(std::time::Duration::from_millis(500))), "CONTROL: read deadline set") {
                        continue;
                    }
                    let mut buf = [0u8; 16];
                    let n = s.read(&mut buf).unwrap_or(0);
                    handle(&buf[..n]);
                }
            }
        }
    });
}

/// Full-UI-launch side of the lifeline handoff: ask whoever holds the lock to yield it. `true` = delivered; the caller then retries the lock (a lifeline exits and frees it; a full-UI resident keeps it and surfaces instead).
pub fn request_yield(data_dir: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        let path = socket_path(data_dir);
        if let Ok(mut s) = std::os::unix::net::UnixStream::connect(&path) {
            return s.write_all(b"yield\n").is_ok();
        }
        false
    }
    #[cfg(not(unix))]
    {
        let h = blake3::hash(data_dir.to_string_lossy().as_bytes());
        let port = 20000 + (u16::from_le_bytes([h.as_bytes()[0], h.as_bytes()[1]]) % 20000);
        if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            return s.write_all(b"yield\n").is_ok();
        }
        false
    }
}

/// Second-launch side: ask the resident instance to surface. `true` = delivered (the caller should exit 0 quietly); `false` = nobody answered (stale lock? different failure — caller falls back to the old already-running error).
pub fn request_show(data_dir: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        let path = socket_path(data_dir);
        if let Ok(mut s) = std::os::unix::net::UnixStream::connect(&path) {
            return s.write_all(b"show\n").is_ok();
        }
        false
    }
    #[cfg(not(unix))]
    {
        // Mirror of storage::acquire_single_instance's dir-keyed port derivation.
        let h = blake3::hash(data_dir.to_string_lossy().as_bytes());
        let port = 20000 + (u16::from_le_bytes([h.as_bytes()[0], h.as_bytes()[1]]) % 20000);
        if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            return s.write_all(b"show\n").is_ok();
        }
        false
    }
}

/// CLI side (docs/headless-cli.md): send one command document to the Photon running for `data_dir` and return its reply document. `None` = nobody answered.
#[cfg(unix)]
pub fn request_command(data_dir: &std::path::Path, request: &[u8], wait: std::time::Duration) -> Option<Vec<u8>> {
    let mut s = std::os::unix::net::UnixStream::connect(socket_path(data_dir)).ok()?;
    s.set_read_timeout(Some(wait)).ok()?;
    s.set_write_timeout(Some(std::time::Duration::from_secs(5))).ok()?;
    s.write_all(request).ok()?;
    // Half-close: the daemon reads to EOF.
    s.shutdown(std::net::Shutdown::Write).ok()?;
    let mut reply = Vec::new();
    s.read_to_end(&mut reply).ok()?;
    if reply.is_empty() {
        None
    } else {
        Some(reply)
    }
}

/// Windows has no command socket yet (the control channel there is the loopback TCP handoff, which carries only `show` and `yield`): nobody answers, and photon-cli says so.
#[cfg(not(unix))]
pub fn request_command(_data_dir: &std::path::Path, _request: &[u8], _wait: std::time::Duration) -> Option<Vec<u8>> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn a_connection_from_this_process_is_its_own_user() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        // SAFETY: `geteuid` takes nothing, changes nothing and cannot fail.
        let ours = unsafe { libc::geteuid() };
        assert_eq!(super::peer_uid(&a), Some(ours));
        assert!(super::peer_is_us(&b));
    }

    /// The shared rule names the file this build's lock is keyed by, so a resident of the build before and a second launch of this one still meet.
    #[test]
    fn the_shared_rule_names_the_path_the_lock_is_keyed_by() {
        let dir = std::path::Path::new("/home/someone/.config/photon");
        assert_eq!(super::socket_path(dir), crate::storage::runtime_artifact(dir, "sock"));
    }
}
