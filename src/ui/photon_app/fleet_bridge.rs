//! THE FLEET'S BRIDGE, as Photon carries it (fgtw BRIDGE.md; owner, 2026-12-27: "it needs built so you can use it").
//!
//! One device of the fleet works another: the operator asks for a verb of the one list (`fgtw::bridge::VERBS`), the host does it and answers.
//! Everything that decides anything is fgtw's: the session, the 256-bit request, the seal. This file is the embedding BRIDGE.md section 5 describes:
//! - **The carrier.** Each of the bridge's documents rides one `fleet_bridge` frame to a sibling, over whatever path the sibling has (direct, a PT transfer, the relay).
//! - **The host.** What this device does for each verb it offers, behind device remote control (Security page, off on a new device), and for the shell verbs the remote shell switch beside it.
//! - **The local door.** A program on this computer (photon-cli) names a device and a verb on the control socket, and this Photon, which holds the attest, is the operator for it.
//!
//! The older bridge (bridge.rs) rides a sibling's conversation rows and stays as it is until it moves onto this one.

use fgtw::bridge::{self, BlobWay, Carries, Why};

/// The most sealed bytes one blob may be, either way. A log is a few megabytes; this is the ceiling a peer's claim is held to before a byte is kept.
const BLOB_MOST: usize = 1 << 26;

/// The most output of one shell command the host carries back; what a command writes past it is dropped and the answer says so.
#[cfg(all(unix, not(target_os = "android")))]
const SHELL_OUT_MOST: usize = 1 << 22;

/// How many ticks a restart waits for its answer to leave when no direct transfer reports it gone (a host reached only thru the relay hears no such edge).
const RESTART_TICKS: u64 = 1 << 7;

/// The verbs this device does, by name; each is a line of fgtw's list.
#[cfg(all(unix, not(target_os = "android")))]
const DOES: [&str; 5] = ["offers", "log", "restart", "shell.run", "shell.reset"];
#[cfg(not(all(unix, not(target_os = "android"))))]
const DOES: [&str; 3] = ["offers", "log", "restart"];

/// The host's table: what this device offers a sibling while device remote control is on.
/// The shell verbs are lines of it only while the remote shell's own switch is on (BRIDGE.md section 8): with it off they name nothing, as any verb a host does not hold.
fn table(shell: bool) -> Vec<bridge::Verb> {
    DOES.iter().filter(|name| shell || !name.starts_with("shell.")).filter_map(|name| bridge::verb(name).copied()).collect()
}

/// A worker's finished verb: which session asked, the request it answers, and the answer blob (`None`: it ran and did not succeed).
type Finished = (u64, bridge::Hit, Option<Vec<u8>>);

/// One session this device hosts: a sibling working it.
struct Hosted {
    operator: [u8; 32],
    /// Which session this is, so a worker's answer for a session since replaced goes nowhere.
    serial: u64,
    host: bridge::Host,
    /// The hash of the hello that opened this session and the welcome that answered it: the carrier sends one frame down two paths, so the same hello arrives twice.
    hello: [u8; 32],
    welcome: Vec<u8>,
    /// A request taken whose argument is not whole yet.
    waiting: Option<bridge::Hit>,
    /// The argument being put back together, by its request's count.
    argument: Option<(u64, bridge::Incoming)>,
    #[cfg(all(unix, not(target_os = "android")))]
    shell: Option<Shell>,
}

/// One persistent shell for one hosted session: the same `bash` the conversation bridge runs, on a thread of its own.
#[cfg(all(unix, not(target_os = "android")))]
struct Shell {
    jobs: std::sync::mpsc::Sender<(bridge::Hit, String)>,
    pid: std::sync::Arc<std::sync::atomic::AtomicI32>,
}

/// A session dropped ends what it was running: the shell and everything under it are killed when its session goes (a new hello from the same sibling, a reset, the switch turned off, the attest ending).
#[cfg(all(unix, not(target_os = "android")))]
impl Drop for Shell {
    fn drop(&mut self) {
        let pid = self.pid.load(std::sync::atomic::Ordering::Relaxed);
        if pid > 0 {
            for p in super::bridge::bridge_child_tree(pid).into_iter().chain([pid]) {
                // SAFETY: kill takes a process id and a signal number and touches no memory of ours.
                unsafe { libc::kill(p, libc::SIGKILL) };
            }
        }
    }
}

/// One request a program on this computer is waiting on.
#[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
struct Job {
    verb: bridge::Verb,
    argument: Option<Vec<u8>>,
    stream: std::os::unix::net::UnixStream,
    /// The request's count, once asked.
    count: u64,
    /// The answer blob being put back together.
    incoming: Option<bridge::Incoming>,
    /// The answer's value, once the answer has arrived and names a blob still crossing.
    answered: Option<[u8; 32]>,
}

#[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
enum Stage {
    /// The hello is out; the welcome has not come.
    Opening(Option<bridge::Opening>),
    Open(bridge::Operator),
}

/// One session this device operates: it working a sibling.
#[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
struct Operated {
    host: [u8; 32],
    stage: Stage,
    /// Which carrier the host answered the hello on: `Some(true)` as the documents are (a ferros device), `Some(false)` in Photon's envelope. The hello goes out both ways; the welcome says which one the host reads.
    plain: Option<bool>,
    /// Where the unwrapped hello went: an unwrapped document is taken for this session only from one of these.
    addrs: Vec<std::net::SocketAddr>,
    /// The one request in flight.
    job: Option<Job>,
    /// The requests behind it, oldest first.
    queue: std::collections::VecDeque<Job>,
}

pub(super) struct FleetBridge {
    hosting: Vec<Hosted>,
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
    operating: Vec<Operated>,
    serial: u64,
    finished_tx: std::sync::mpsc::Sender<Finished>,
    finished_rx: std::sync::mpsc::Receiver<Finished>,
    /// A sibling asked this device to restart: the tick it asked at. The restart waits for the answer to leave.
    restart: Option<u64>,
}

impl Default for FleetBridge {
    fn default() -> Self {
        let (finished_tx, finished_rx) = std::sync::mpsc::channel();
        Self {
            hosting: Vec::new(),
            #[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
            operating: Vec::new(),
            serial: 0,
            finished_tx,
            finished_rx,
            restart: None,
        }
    }
}

/// Write one answer to a waiting program and let its connection go.
#[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
fn reply(mut stream: std::os::unix::net::UnixStream, how: bridge::Did, value: &[u8; 32], blob: Option<&[u8]>) {
    // An answer that cannot be built is a bug in fgtw's codec; the program reads the closed connection as no answer.
    let answer = bridge::did(how, value, blob).unwrap_or_default();
    crate::log_err!(std::io::Write::write_all(&mut stream, &answer), "FLEET BRIDGE: the answer to the local program");
}

impl super::app_core::Core {
    /// The handle proof of the person attested here now, or `None`.
    fn fb_attested(&self) -> Option<[u8; 32]> {
        self.session.as_ref().filter(|_| self.phase == super::app_core::Phase::Attested).map(|s| s.handle_proof)
    }

    /// End every shell a sibling has open on this device: the remote shell, or remote control, was switched off.
    pub(super) fn fb_end_shells(&mut self) {
        #[cfg(all(unix, not(target_os = "android")))]
        for h in self.fleet_bridge.hosting.iter_mut() {
            if h.shell.take().is_some() {
                crate::logf!("FLEET BRIDGE: the shell {} had open here is ended (switched off)", crate::fp(&h.operator));
            }
        }
    }

    /// The siblings that have a shell running here now.
    #[cfg(all(unix, not(target_os = "android")))]
    pub(super) fn fb_shell_operators(&self) -> Vec<[u8; 32]> {
        self.fleet_bridge.hosting.iter().filter(|h| h.shell.as_ref().is_some_and(|s| s.pid.load(std::sync::atomic::Ordering::Relaxed) > 0)).map(|h| h.operator).collect()
    }

    /// A device of this fleet by the name the person gave it, for a line a person reads.
    pub(super) fn fb_device_name(&self, device: &[u8; 32]) -> String {
        match self.session.as_ref() {
            Some(session) => super::machine_name(device, &session.identity_seed, self.fleet_settings.as_ref()),
            None => crate::fp(device).to_string(),
        }
    }

    fn fb_is_sibling(&self, device: &[u8; 32]) -> bool {
        self.contacts.iter().any(|c| c.is_sibling && c.device_key() == Some(*device))
    }

    /// THE CARRIER: these documents, in this order, to this sibling. Each is wrapped and signed on the seal worker (a blob is many pieces), which also keeps the order across calls.
    fn fb_send(&self, device: [u8; 32], docs: Vec<Vec<u8>>) {
        let Some(c) = self.contacts.iter().find(|c| c.is_sibling && c.device_key() == Some(device)) else {
            return;
        };
        let (Some(kp), Some(checker)) = (self.device_keypair.as_ref(), self.status_checker.as_ref()) else {
            return;
        };
        let relay_to = super::relay_unless_direct_trusted(c, crate::network::udp::get_local_ip());
        let (peer_addr, alt_addr) = c.race_addrs().unwrap_or((crate::network::status::RELAY_ADDR, None));
        let (pk, sk) = (*kp.public.as_bytes(), *kp.secret.as_bytes());
        let dispatch = checker.history_dispatch();
        super::queue_job(&self.seal_job_tx, move || {
            for doc in docs {
                match crate::network::fgtw::protocol::build_fleet_bridge_vsf(&doc, &pk, &sk) {
                    Ok(vsf_bytes) => {
                        crate::log_err!(dispatch.send(crate::network::status::HistorySendRequest { peer_addr, alt_addr, recipient_pubkey: device, vsf_bytes, relay_to: relay_to.clone(), tag: None }), "a fleet bridge document to the network dispatch");
                    }
                    Err(e) => crate::logf!("FLEET BRIDGE: frame build failed: {}", e),
                }
            }
        });
    }

    /// THE SECOND CARRIER (fgtw BRIDGE.md section 5a): the same documents as they are, in no envelope, to the sibling's direct address. It is how a ferros device takes them: its identity service answers on the device's port and keys the session on the sender's address.
    /// Returns the addresses the documents went to, which is where the answers come back from; empty when the sibling has no direct address here, and then nothing was sent (a ferros device has no relay).
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
    fn fb_send_plain(&self, device: [u8; 32], docs: Vec<Vec<u8>>) -> Vec<std::net::SocketAddr> {
        let Some(c) = self.contacts.iter().find(|c| c.is_sibling && c.device_key() == Some(device)) else {
            return Vec::new();
        };
        let (Some((peer_addr, alt_addr)), Some(checker)) = (c.race_addrs(), self.status_checker.as_ref()) else {
            return Vec::new();
        };
        for vsf_bytes in docs {
            checker.send_history(crate::network::status::HistorySendRequest { peer_addr, alt_addr, recipient_pubkey: device, vsf_bytes, relay_to: Vec::new(), tag: None });
        }
        [Some(peer_addr), alt_addr].into_iter().flatten().collect()
    }

    /// One document of the bridge from a device whose envelope verified. Only a sibling's is read.
    pub(super) fn on_fleet_bridge(&mut self, doc: Vec<u8>, from: [u8; 32]) {
        if !self.fb_is_sibling(&from) {
            crate::logf!("FLEET BRIDGE: a document from {}, which is not a device of this fleet here, dropped", crate::fp(&from));
            return;
        }
        match bridge::carries(&doc) {
            Some(Carries::Hello) => self.fb_hello(&doc, from),
            Some(Carries::Ask) => self.fb_ask(&doc, from),
            Some(Carries::Blob) => match bridge::blob_piece(&doc) {
                Some(piece) if piece.way == BlobWay::Argument => self.fb_argument(piece, from),
                Some(_) => self.fb_operator_doc(&doc, from, false),
                None => {}
            },
            Some(Carries::Welcome | Carries::Answer | Carries::Refused) => self.fb_operator_doc(&doc, from, false),
            None => crate::logf!("FLEET BRIDGE: {} sent a document that is none of the bridge's, dropped", crate::fp(&from)),
        }
    }

    // ── The host ──

    fn fb_refuse(&self, to: [u8; 32], why: Why) {
        crate::logf!("FLEET BRIDGE: refused {}: {}", crate::fp(&to), why.words());
        if let Ok(doc) = bridge::refused(why) {
            self.fb_send(to, vec![doc]);
        }
    }

    /// A sibling's hello: the session opens when someone is attested here, device remote control is on, and fgtw's checks pass against the chain and the fan-out this device holds itself.
    fn fb_hello(&mut self, hello: &[u8], from: [u8; 32]) {
        use crate::network::fgtw::fleet;
        let (Some(hp), Some(kp)) = (self.fb_attested(), self.device_keypair.clone()) else {
            return self.fb_refuse(from, Why::NobodyHere);
        };
        if !self.bridge_shell {
            return self.fb_refuse(from, Why::RemoteOff);
        }
        // THE SAME HELLO AGAIN is answered with the same welcome and opens nothing new.
        // Field 2027-01-01, Leviathan to the owner's MacBook: the hello went by the relay and by the direct path, the second copy replaced the session the first had opened, the operator took the first welcome, and every request was then asked under keys the host no longer held, so no answer ever came.
        let hello_hash = *blake3::hash(hello).as_bytes();
        if let Some(h) = self.fleet_bridge.hosting.iter().find(|h| h.operator == from && h.hello == hello_hash) {
            crate::logf!("FLEET BRIDGE: the same hello from {} again (a second path): the welcome is sent again, the session stands", crate::fp(&from));
            return self.fb_send(from, vec![h.welcome.clone()]);
        }
        // The epoch bundle comes from the fleet key this device holds itself: a host that holds the key needs nobody's document to know which bundle only a holder signs under.
        // Until 2027-01-01 this read the held fan-out thru `verified_fanout`, which takes the document its rotator signed; what a Photon holds is the bare blob, so the check failed on "Invalid VSF magic" and every hello between two Photons was refused as a bad signature (the first run between two devices, the owner's MacBook).
        let (Some(chain), Some(fleet_key)) = (fleet::held_chain(&hp), self.fleet_key_ram.lock().ok().and_then(|g| *g)) else {
            crate::logf!("FLEET BRIDGE: a hello from {} cannot be checked: this device holds no chain or no fleet key in memory", crate::fp(&from));
            return self.fb_refuse(from, Why::Chain);
        };
        // An operator signs under the bundle a new header names, or under the Falcon one when it read a header from before the lattice move: the key derives both, and a holder of the key is what either proves.
        let signer = fleet::signer_for(&kp);
        let moved = fgtw::pq::epoch_bundle(&fleet_key).public();
        let welcomed = match bridge::welcome(&signer, &chain, &moved, hello) {
            Err(bridge::Refusal::LockedOut) => bridge::welcome(&signer, &chain, &fgtw::pq::epoch_bundle_on(&fleet_key, !fgtw::pq::LATTICE_MOVE).public(), hello),
            other => other,
        };
        match welcomed {
            // The hello proved a device; the envelope named one. They are the same device or the frame was not this operator's to send.
            Ok((host, operator, welcome)) if operator == from => {
                // A new hello replaces the session this sibling had, and ends what that one was running.
                self.fleet_bridge.hosting.retain(|h| h.operator != from);
                self.fleet_bridge.serial += 1;
                let serial = self.fleet_bridge.serial;
                self.fleet_bridge.hosting.push(Hosted {
                    operator,
                    serial,
                    host,
                    hello: hello_hash,
                    welcome: welcome.clone(),
                    waiting: None,
                    argument: None,
                    #[cfg(all(unix, not(target_os = "android")))]
                    shell: None,
                });
                crate::logf!("FLEET BRIDGE: session open, {} works this device", crate::fp(&from));
                self.fb_send(from, vec![welcome]);
            }
            Ok((_, operator, _)) => {
                crate::logf!("FLEET BRIDGE: the hello proves device {} and came from {}: not the same device", crate::fp(&operator), crate::fp(&from));
                self.fb_refuse(from, Why::BadSignature)
            }
            Err(r) => {
                // Which check refused, in the log: the word sent back does not say.
                crate::logf!("FLEET BRIDGE: the hello from {} did not check ({}); the chain held here names that device with scheme mask {}", crate::fp(&from), Why::of(r).words(), chain.declared_mask(&from));
                self.fb_refuse(from, Why::of(r))
            }
        }
    }

    /// A request: it names a row of this device's table at this session's count, or it names nothing.
    fn fb_ask(&mut self, ask: &[u8], from: [u8; 32]) {
        let Some(i) = self.fleet_bridge.hosting.iter().position(|h| h.operator == from) else {
            return self.fb_refuse(from, Why::NoSession);
        };
        // The switch is read at every request, so turning it off ends a session that was open.
        if !self.bridge_shell || self.fb_attested().is_none() {
            self.fleet_bridge.hosting.remove(i);
            return self.fb_refuse(from, if self.bridge_shell { Why::NobodyHere } else { Why::RemoteOff });
        }
        // The request just taken, arriving again by the carrier's second path, is answered with nothing at all: its answer is already on its way.
        // Field 2027-01-01, Leviathan to the owner's MacBook: the second copy was answered as a miss, the miss reached the operator before the real answer, the program was told "no such verb", and the session then asked every request one count behind.
        if self.fleet_bridge.hosting[i].host.repeated(ask) {
            crate::logf!("FLEET BRIDGE: the request just taken from {} again (a second path): nothing answered twice", crate::fp(&from));
            return;
        }
        match self.fleet_bridge.hosting[i].host.take(&table(self.remote_shell), ask) {
            Err(miss) => {
                crate::logf!("FLEET BRIDGE: a request from {} names nothing in this session at its count: answered as nothing", crate::fp(&from));
                self.fb_send(from, vec![miss])
            }
            Ok(hit) if hit.argument.is_some() => {
                self.fleet_bridge.hosting[i].waiting = Some(hit);
                self.fb_try_argument(from);
            }
            Ok(hit) => self.fb_run(from, hit, None),
        }
    }

    /// One piece of a request's argument. The pieces and the request arrive in either order.
    fn fb_argument(&mut self, piece: bridge::Piece, from: [u8; 32]) {
        let Some(h) = self.fleet_bridge.hosting.iter_mut().find(|h| h.operator == from) else {
            return;
        };
        if h.argument.as_ref().is_none_or(|(count, _)| *count != piece.count) {
            h.argument = Some((piece.count, bridge::Incoming::new(piece.count, BlobWay::Argument, BLOB_MOST)));
        }
        if let Some((_, incoming)) = h.argument.as_mut() {
            incoming.take(piece);
        }
        self.fb_try_argument(from);
    }

    /// Run the waiting request once its argument is whole and opens to the name the request gave it.
    fn fb_try_argument(&mut self, from: [u8; 32]) {
        let Some(h) = self.fleet_bridge.hosting.iter_mut().find(|h| h.operator == from) else {
            return;
        };
        let (Some(hit), Some((count, incoming))) = (h.waiting, h.argument.as_ref()) else {
            return;
        };
        if *count != hit.count {
            return;
        }
        let Some(sealed) = incoming.whole() else {
            return;
        };
        let opened = h.host.open_argument(&hit, &sealed);
        h.waiting = None;
        h.argument = None;
        let serial = h.serial;
        match opened {
            Some(bytes) => self.fb_run(from, hit, Some(bytes)),
            None => self.fb_finish((serial, hit, None)),
        }
    }

    /// Do one verb. A quick one is answered here; a slow one goes to a worker, whose result `drain_fleet_bridge` answers.
    fn fb_run(&mut self, from: [u8; 32], hit: bridge::Hit, argument: Option<Vec<u8>>) {
        let Some(serial) = self.fleet_bridge.hosting.iter().find(|h| h.operator == from).map(|h| h.serial) else {
            return;
        };
        let offered = table(self.remote_shell);
        let Some(verb) = offered.iter().find(|v| v.id() == hit.verb) else {
            return;
        };
        // ON THE RECORD (BRIDGE.md section 8, rule 9): the verb and which machine asked.
        crate::logf!("FLEET BRIDGE: {} asks for {}", crate::fp(&from), verb.name);
        match verb.name {
            "offers" => self.fb_finish((serial, hit, Some(bridge::offers(&offered)))),
            "log" => {
                let (tx, wake) = (self.fleet_bridge.finished_tx.clone(), self.event_proxy.clone());
                // The snapshot flushes and reads the log file: off this thread.
                super::queue_job(&self.seal_job_tx, move || {
                    crate::log_err!(tx.send((serial, hit, crate::snapshot_log_bytes())), "the log to the fleet bridge");
                    super::bridge::bridge_wake(&wake);
                });
            }
            "restart" => {
                self.fb_answer_done(from, &hit);
                self.fleet_bridge.restart = Some(self.tick_serial);
            }
            #[cfg(all(unix, not(target_os = "android")))]
            "shell.run" => {
                let Some(command) = argument.and_then(|a| String::from_utf8(a).ok()) else {
                    return self.fb_finish((serial, hit, None));
                };
                let (tx, wake) = (self.fleet_bridge.finished_tx.clone(), self.event_proxy.clone());
                let Some(h) = self.fleet_bridge.hosting.iter_mut().find(|h| h.operator == from) else {
                    return;
                };
                // A shell's command is on the record whole: the verb's name alone says nothing of what was done.
                crate::logf!("FLEET BRIDGE: {} runs: {}", crate::fp(&from), command);
                let fresh = h.shell.is_none();
                let shell = h.shell.get_or_insert_with(|| spawn_shell(serial, from, tx, wake));
                crate::log_err!(shell.jobs.send((hit, command)), "a command to the fleet bridge's shell");
                // THE GLASS SHOWS IT: the first command of a shell says whose it is.
                if fresh {
                    let name = self.fb_device_name(&from);
                    self.say(crate::ui::lang::tr(fgtw::text::Msg::SecShellOpen(&name)).into_owned());
                }
            }
            #[cfg(all(unix, not(target_os = "android")))]
            "shell.reset" => {
                if let Some(h) = self.fleet_bridge.hosting.iter_mut().find(|h| h.operator == from) {
                    h.shell = None;
                }
                self.fb_answer_done(from, &hit);
            }
            _ => {
                let _ = argument;
                self.fb_finish((serial, hit, None));
            }
        }
    }

    /// Answer a verb that answers nothing: done.
    fn fb_answer_done(&self, from: [u8; 32], hit: &bridge::Hit) {
        if let Some(h) = self.fleet_bridge.hosting.iter().find(|h| h.operator == from) {
            self.fb_send(from, vec![h.host.answer(hit, bridge::Verdict::Done, &[0u8; 32])]);
        }
    }

    /// Answer a verb with its blob (the pieces, then the answer that names them), or with `failed`.
    fn fb_finish(&self, (serial, hit, blob): Finished) {
        let Some(h) = self.fleet_bridge.hosting.iter().find(|h| h.serial == serial) else {
            return;
        };
        let failed = || vec![h.host.answer(&hit, bridge::Verdict::Failed, &[0u8; 32])];
        let docs = match blob.and_then(|b| h.host.answer_blob(&hit, &b)) {
            Some((sealed, answer)) => match bridge::blob_pieces(hit.count, BlobWay::Answer, &sealed) {
                Ok(mut pieces) => {
                    pieces.push(answer);
                    pieces
                }
                Err(_) => failed(),
            },
            None => failed(),
        };
        self.fb_send(h.operator, docs);
    }

    /// The edge a restart waits for: a transfer of ours has left.
    pub(super) fn fleet_bridge_sent(&mut self) {
        if self.fleet_bridge.restart.take().is_some() {
            self.fb_restart();
        }
    }

    fn fb_restart(&mut self) {
        crate::log("FLEET BRIDGE: restarting, as a sibling asked");
        // The same road an applied update takes: the draw tick flushes what is owed to disk and runs this program again in place.
        self.update_reexec = std::env::current_exe().ok();
        self.mark_dirty();
    }

    /// Every tick: answer what the workers finished, fire a restart whose answer had no edge to wait on, and end every session when the attest ends (BRIDGE.md, the embedding's duty at a lock).
    pub(super) fn drain_fleet_bridge(&mut self) {
        while let Ok(done) = self.fleet_bridge.finished_rx.try_recv() {
            self.fb_finish(done);
        }
        if self.fleet_bridge.restart.is_some_and(|asked| self.tick_serial - asked > RESTART_TICKS) {
            self.fleet_bridge.restart = None;
            self.fb_restart();
        }
        if self.fb_attested().is_none() {
            if !self.fleet_bridge.hosting.is_empty() {
                crate::log("FLEET BRIDGE: nobody is attested here now, every hosted session is dropped");
                self.fleet_bridge.hosting.clear();
            }
            #[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
            for op in std::mem::take(&mut self.fleet_bridge.operating) {
                for job in op.job.into_iter().chain(op.queue) {
                    reply(job.stream, bridge::Did::NobodyAttested, &[0u8; 32], None);
                }
            }
        }
    }
}

/// The shell's thread for one hosted session: it owns the `bash`, runs one command at a time, and hands back everything the command wrote.
#[cfg(all(unix, not(target_os = "android")))]
fn spawn_shell(serial: u64, operator: [u8; 32], finished: std::sync::mpsc::Sender<Finished>, wake: Option<std::sync::Arc<dyn fluor::host::WakeSender<crate::ui::PhotonEvent>>>) -> Shell {
    let (jobs, rx) = std::sync::mpsc::channel::<(bridge::Hit, String)>();
    let pid = std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0));
    let pid_thread = pid.clone();
    let spawned = std::thread::Builder::new().name("fleet-bridge-shell".into()).spawn(move || {
        let mut shell: Option<super::bridge::BridgeShell> = None;
        while let Ok((hit, command)) = rx.recv() {
            if shell.is_none() {
                match super::bridge::BridgeShell::spawn() {
                    Ok(s) => {
                        pid_thread.store(s.pid(), std::sync::atomic::Ordering::Relaxed);
                        shell = Some(s);
                    }
                    Err(e) => crate::logf!("FLEET BRIDGE: the shell did not start: {}", e),
                }
            }
            let blob = shell.as_mut().and_then(|sh| {
                let (mut out, mut cut) = (Vec::new(), false);
                let ran = sh.run_streaming(&command, |delta| {
                    if out.len() + delta.len() > SHELL_OUT_MOST {
                        cut = true;
                    } else {
                        out.extend_from_slice(delta.as_bytes());
                    }
                });
                // The shell's status is 0 to 255; a status the shell did not report reads as 255.
                ran.ok().and_then(|(exit, cwd, _)| {
                    crate::logf!("FLEET BRIDGE: the command from {} ended with status {}", crate::fp(&operator), exit);
                    bridge::shell_ran(&bridge::ShellRan { exit: exit as u8, cwd, out, cut }).ok()
                })
            });
            // A command that ended with no status ended because the shell did (a reset, or it exited): the next command starts another.
            if blob.is_none() {
                shell = None;
                pid_thread.store(0, std::sync::atomic::Ordering::Relaxed);
            }
            crate::log_err!(finished.send((serial, hit, blob)), "a command's output to the fleet bridge");
            super::bridge::bridge_wake(&wake);
        }
    });
    crate::log_err!(spawned, "FLEET BRIDGE: the shell's thread");
    Shell { jobs, pid }
}

#[cfg(test)]
mod table_tests {
    /// The shell verbs are lines of the host's table only while the remote shell's own switch is on; the other verbs are there either way (fgtw BRIDGE.md section 8).
    #[test]
    fn the_shell_is_offered_only_by_its_own_switch() {
        let (off, on) = (super::table(false), super::table(true));
        assert!(off.iter().all(|v| !v.name.starts_with("shell.")), "no shell verb with the switch off");
        assert!(off.iter().any(|v| v.name == "log") && off.iter().any(|v| v.name == "offers") && off.iter().any(|v| v.name == "restart"));
        assert!(on.len() >= off.len() && off.iter().all(|v| on.iter().any(|o| o.id() == v.id())), "the switch only adds");
        #[cfg(all(unix, not(target_os = "android")))]
        assert!(on.iter().any(|v| v.name == "shell.run") && on.iter().any(|v| v.name == "shell.reset"));
    }
}

// ── The operator, and the local door ──

#[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
impl super::app_core::Core {
    /// Answer every request a program on this computer queued on the control socket: which devices the fleet has, or a verb to ask of one.
    pub(super) fn answer_fleet_bridge_doors(&mut self) {
        for ask in crate::platform::control::take_doors() {
            if bridge::devices_asked(&ask.request) {
                let mut stream = ask.stream;
                let answer = self.fb_devices();
                crate::log_err!(std::io::Write::write_all(&mut stream, &answer), "FLEET BRIDGE: the device list to the local program");
            } else if let Ok(asked) = bridge::do_asked(&ask.request) {
                self.fb_door(asked, ask.stream);
            }
        }
    }

    /// The two gates every local request passes: someone is attested here, and device remote control is on here.
    fn fb_gate(&self) -> Result<[u8; 32], bridge::Did> {
        let hp = self.fb_attested().ok_or(bridge::Did::NobodyAttested)?;
        if !self.bridge_shell {
            return Err(bridge::Did::RemoteOff);
        }
        Ok(hp)
    }

    /// The fleet's devices as this one knows them: itself, then its siblings, each by the name the Fleet page gives it.
    fn fb_devices(&self) -> Vec<u8> {
        let done = bridge::Did::Host(bridge::Verdict::Done);
        let listed = match (self.fb_gate(), self.session.as_ref(), self.device_keypair.as_ref()) {
            (Ok(_), Some(session), Some(kp)) => {
                let name = |pk: &[u8; 32]| super::machine_name(pk, &session.identity_seed, self.fleet_settings.as_ref());
                let me = *kp.public.as_bytes();
                let mut devices = vec![bridge::Device { key: me, name: name(&me), here: true, up: true }];
                devices.extend(self.contacts.iter().filter(|c| c.is_sibling).filter_map(|c| c.device_key().map(|key| bridge::Device { key, name: name(&key), here: false, up: c.is_online })));
                bridge::devices_answer(done, &devices)
            }
            (Err(why), _, _) => bridge::devices_answer(why, &[]),
            _ => bridge::devices_answer(bridge::Did::NobodyAttested, &[]),
        };
        listed.unwrap_or_default()
    }

    /// One verb asked of one sibling: queued on the session with that device, which is opened first if there is none.
    fn fb_door(&mut self, asked: bridge::DoAsked, stream: std::os::unix::net::UnixStream) {
        let zero = [0u8; 32];
        let hp = match self.fb_gate() {
            Ok(hp) => hp,
            Err(why) => return reply(stream, why, &zero, None),
        };
        if !self.fb_is_sibling(&asked.host) {
            return reply(stream, bridge::Did::NotADevice, &zero, None);
        }
        // A verb is asked for in its own shape only: with an argument exactly when it takes one.
        let Some(verb) = bridge::VERBS.iter().find(|v| v.id() == asked.verb).copied().filter(|v| (v.takes == bridge::Takes::Blob) == asked.argument.is_some()) else {
            return reply(stream, bridge::Did::NoSuchVerb, &zero, None);
        };
        if asked.fresh {
            self.fb_drop_operated(&asked.host, bridge::Did::Broken);
        }
        if !self.fleet_bridge.operating.iter().any(|o| o.host == asked.host) {
            use crate::network::fgtw::fleet;
            // Everything a hello is made from is read out of RAM: this runs on the thread that draws.
            let held = (self.device_keypair.clone(), self.fleet_key_ram.lock().ok().and_then(|g| *g), fleet::held_chain(&hp));
            let (Some(kp), Some(fleet_key), Some(chain)) = held else {
                return reply(stream, bridge::Did::Unheld, &zero, None);
            };
            // The hello carries the chain and the fan-out when this device holds the fan-out: a ferros host with nobody at it holds neither and reads them from the hello (BRIDGE.md, a host that holds nothing).
            let made = match fleet::held_fanout(&hp) {
                Some((_, fanout)) => bridge::hello_carrying(&fleet::signer_for(&kp), &fleet_key, &chain, &asked.host, &fanout),
                None => bridge::hello(&fleet::signer_for(&kp), &fleet_key, &chain, &asked.host),
            };
            match made {
                Ok((opening, hello)) => {
                    // One hello, both carriers: a Photon reads the enveloped one and a ferros device the bare one, and neither reads the other's.
                    // The enveloped one goes without the chain and the fan-out: a Photon that can answer holds its own, and carrying them cost a third of a megabyte beside the bare copy on the same path (the first run against a ferros phone, 2026-12-27: 27 s for the hello).
                    self.fb_send(asked.host, vec![bridge::hello_uncarried(&hello).unwrap_or_else(|_| hello.clone())]);
                    let addrs = self.fb_send_plain(asked.host, vec![hello]);
                    crate::logf!("FLEET BRIDGE: opening a session with {} (the hello went in the envelope{})", crate::fp(&asked.host), if addrs.is_empty() { "" } else { " and bare to its address" });
                    self.fleet_bridge.operating.push(Operated { host: asked.host, stage: Stage::Opening(Some(opening)), plain: None, addrs, job: None, queue: std::collections::VecDeque::new() });
                }
                Err(_) => return reply(stream, bridge::Did::Unheld, &zero, None),
            }
        }
        if let Some(op) = self.fleet_bridge.operating.iter_mut().find(|o| o.host == asked.host) {
            op.queue.push_back(Job { verb, argument: asked.argument, stream, count: 0, incoming: None, answered: None });
        }
        self.fb_next(&asked.host);
    }

    /// Drop the session with `host`, telling every program waiting on it how it ended.
    fn fb_drop_operated(&mut self, host: &[u8; 32], how: bridge::Did) {
        let Some(i) = self.fleet_bridge.operating.iter().position(|o| o.host == *host) else {
            return;
        };
        let op = self.fleet_bridge.operating.remove(i);
        for job in op.job.into_iter().chain(op.queue) {
            reply(job.stream, how, &[0u8; 32], None);
        }
    }

    /// Ask the next queued request, when the session is open and none is in flight.
    fn fb_next(&mut self, host: &[u8; 32]) {
        let Some(op) = self.fleet_bridge.operating.iter_mut().find(|o| o.host == *host) else {
            return;
        };
        let Stage::Open(operator) = &op.stage else {
            return;
        };
        while op.job.is_none() {
            let Some(mut job) = op.queue.pop_front() else {
                return;
            };
            let Some(asked) = operator.ask(&job.verb, job.argument.as_deref()) else {
                reply(job.stream, bridge::Did::NoSuchVerb, &[0u8; 32], None);
                continue;
            };
            // The argument's pieces first, then the request that names it.
            let mut docs = match asked.argument.as_deref().map(|sealed| bridge::blob_pieces(asked.count, BlobWay::Argument, sealed)) {
                Some(Ok(pieces)) => pieces,
                Some(Err(_)) => {
                    reply(job.stream, bridge::Did::NoSuchVerb, &[0u8; 32], None);
                    continue;
                }
                None => Vec::new(),
            };
            docs.push(asked.request);
            job.count = asked.count;
            job.incoming = Some(bridge::Incoming::new(asked.count, BlobWay::Answer, BLOB_MOST));
            job.argument = None;
            crate::logf!("FLEET BRIDGE: asking {} for {}", crate::fp(host), job.verb.name);
            op.job = Some(job);
            let (host, plain) = (*host, op.plain == Some(true));
            if plain {
                self.fb_send_plain(host, docs);
            } else {
                self.fb_send(host, docs);
            }
            return;
        }
    }

    /// An unwrapped document from an address: taken only for a session whose bare hello went to that address, as that session's host.
    pub(super) fn on_fleet_bridge_plain(&mut self, doc: Vec<u8>, from: std::net::SocketAddr) {
        // The socket hears IPv4 as IPv4-mapped IPv6, so the two forms of one address are compared as one.
        let same = |a: &std::net::SocketAddr| a.port() == from.port() && a.ip().to_canonical() == from.ip().to_canonical();
        if let Some(host) = self.fleet_bridge.operating.iter().find(|o| o.addrs.iter().any(same)).map(|o| o.host) {
            self.fb_operator_doc(&doc, host, true);
        }
    }

    /// A document only an operator receives, from `from`, on the carrier `plain` names. The welcome settles which carrier the session uses; after it, a document on the other carrier is not this session's.
    fn fb_operator_doc(&mut self, doc: &[u8], from: [u8; 32], plain: bool) {
        let Some(carrier) = self.fleet_bridge.operating.iter().find(|o| o.host == from).map(|o| o.plain) else {
            return;
        };
        if carrier.is_some_and(|c| c != plain) {
            return;
        }
        match bridge::carries(doc) {
            Some(Carries::Welcome) => self.fb_welcome(doc, from, plain),
            Some(Carries::Refused) => self.fb_refused(doc, from),
            Some(Carries::Answer) => self.fb_answer(doc, from),
            Some(Carries::Blob) => {
                if let Some(piece) = bridge::blob_piece(doc).filter(|p| p.way == BlobWay::Answer) {
                    self.fb_answer_piece(piece, from);
                }
            }
            _ => {}
        }
    }

    /// The host's welcome: the session is open when the host is a current, unlocked member of the chain this device holds and signed this session.
    fn fb_welcome(&mut self, welcome: &[u8], from: [u8; 32], plain: bool) {
        let Some(hp) = self.fb_attested() else {
            return;
        };
        let Some(op) = self.fleet_bridge.operating.iter_mut().find(|o| o.host == from) else {
            return;
        };
        let Stage::Opening(opening) = &mut op.stage else {
            return;
        };
        let (Some(opening), Some(chain)) = (opening.take(), crate::network::fgtw::fleet::held_chain(&hp)) else {
            return self.fb_drop_operated(&from, bridge::Did::Unheld);
        };
        match opening.finish(&chain, welcome) {
            Ok(operator) => {
                op.stage = Stage::Open(operator);
                op.plain = Some(plain);
                crate::logf!("FLEET BRIDGE: session open, this device works {} ({})", crate::fp(&from), if plain { "bare documents to its address" } else { "in the envelope" });
                self.fb_next(&from);
            }
            Err(r) => {
                crate::logf!("FLEET BRIDGE: the welcome from {} did not check: {}", crate::fp(&from), Why::of(r).words());
                self.fb_drop_operated(&from, bridge::Did::Refused(Why::of(r)));
            }
        }
    }

    /// The host said why it opens no session or takes no request: every program waiting on that device is told, and the session is dropped.
    fn fb_refused(&mut self, refusal: &[u8], from: [u8; 32]) {
        if let Some(why) = bridge::refused_why(refusal) {
            crate::logf!("FLEET BRIDGE: {} refused: {}", crate::fp(&from), why.words());
            self.fb_drop_operated(&from, bridge::Did::Refused(why));
        }
    }

    /// The answer to the request in flight. One that names a blob waits for the blob; anything else is the whole answer.
    fn fb_answer(&mut self, answer: &[u8], from: [u8; 32]) {
        let Some(op) = self.fleet_bridge.operating.iter_mut().find(|o| o.host == from) else {
            return;
        };
        let (Stage::Open(operator), Some(job)) = (&mut op.stage, op.job.as_mut()) else {
            return;
        };
        // Noise (another session's answer, a wrong count) changes nothing.
        let Some((verdict, value)) = operator.answered(answer) else {
            crate::logf!("FLEET BRIDGE: an answer from {} is not this session's at this count: dropped, the request still waits", crate::fp(&from));
            return;
        };
        if verdict == bridge::Verdict::Done && job.verb.answers == bridge::Answers::Blob {
            job.answered = Some(value);
            return self.fb_try_answer(from);
        }
        if let Some(job) = op.job.take() {
            reply(job.stream, bridge::Did::Host(verdict), &value, None);
        }
        self.fb_next(&from);
    }

    /// One piece of the answer blob. The pieces and the answer arrive in either order.
    fn fb_answer_piece(&mut self, piece: bridge::Piece, from: [u8; 32]) {
        if let Some(incoming) = self.fleet_bridge.operating.iter_mut().find(|o| o.host == from).and_then(|o| o.job.as_mut()).and_then(|j| j.incoming.as_mut()) {
            incoming.take(piece);
        }
        self.fb_try_answer(from);
    }

    /// Hand the waiting program its answer once the blob is whole and opens to the name the answer gave it. A blob that does not open breaks the session: it is dropped, never repaired.
    fn fb_try_answer(&mut self, from: [u8; 32]) {
        let Some(op) = self.fleet_bridge.operating.iter_mut().find(|o| o.host == from) else {
            return;
        };
        let (Stage::Open(operator), Some(job)) = (&op.stage, op.job.as_ref()) else {
            return;
        };
        let (Some(value), Some(sealed)) = (job.answered, job.incoming.as_ref().and_then(|i| i.whole())) else {
            return;
        };
        let opened = operator.open_answer(job.count, &value, &sealed);
        let Some(job) = op.job.take() else {
            return;
        };
        match opened {
            Some(blob) => {
                reply(job.stream, bridge::Did::Host(bridge::Verdict::Done), &value, Some(&blob));
                self.fb_next(&from);
            }
            None => {
                reply(job.stream, bridge::Did::Broken, &[0u8; 32], None);
                self.fb_drop_operated(&from, bridge::Did::Broken);
            }
        }
    }
}

/// Where the operator's side is not built (Android, ferros, Windows: no local door to ask from), the documents only an operator receives are dropped.
#[cfg(not(all(unix, not(any(target_os = "android", target_os = "ferros")))))]
impl super::app_core::Core {
    fn fb_operator_doc(&mut self, _doc: &[u8], _from: [u8; 32], _plain: bool) {}
    pub(super) fn on_fleet_bridge_plain(&mut self, _doc: Vec<u8>, _from: std::net::SocketAddr) {}
}
