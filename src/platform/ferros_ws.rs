//! A WebSocket client over the ip server's client TCP (ferros_http.rs's connection), plain `ws://`: ferros has no TLS, and fgtw.org takes the upgrade on port 80 as it takes it on 443 (tried 2026-12-13 with a throwaway device key: 101, then the hub's signed challenge).
//! Built for one user, the relay's receive pipe (network/status.rs): one long-lived socket, read on a thread of its own, every wait a call the ip server holds until something comes.
//! What rides it is what rides the pipe anywhere: the seed's signed challenge, our signed answer, and whole signed relay envelopes, each verified by its reader; the frames themselves are readable on the path (owner, 2026-12-13: "Totally fine with metadata going over http").

use super::ferros_http::{resolve, Conn};

const OP_CONTINUATION: u8 = 0;
const OP_TEXT: u8 = 1;
const OP_BINARY: u8 = 2;
const OP_CLOSE: u8 = 8;
const OP_PING: u8 = 9;
const OP_PONG: u8 = 10;

/// How long the upgrade's answer may take (the HTTP client's own stall deadline).
const UPGRADE_WAIT_S: u8 = 1 << 4;

/// What a wait on the socket came to.
pub enum Heard {
    /// A whole message, its fragments joined.
    Message(Vec<u8>),
    /// The far end answered a ping or sent one (answered here): alive, nothing to read.
    Alive,
    /// The wait ran out with nothing.
    Quiet,
    /// The far end closed.
    Closed,
}

/// One open WebSocket.
pub struct Socket {
    conn: Conn,
    /// Bytes taken off the connection and not yet read as frames.
    inbox: Vec<u8>,
    /// A message's fragments so far.
    partial: Vec<u8>,
    /// The connection's state at the last receive, so a receive that brings nothing new is told from one that brings a change of state.
    state: u8,
    /// The most a message may be; a frame or a message past it ends the socket.
    most: usize,
}

impl Socket {
    /// Open `ws://{host}:{port}{path}`: the connection, the upgrade request, and its answer read thru the head's end. `most` bounds every message taken.
    pub fn open(host: &str, port: u16, path: &str, most: usize) -> Result<Socket, String> {
        use base64::Engine;
        let (family, address) = resolve(host)?;
        let conn = Conn::open(family, address, port)?;
        let mut nonce = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut nonce);
        let key = base64::engine::general_purpose::STANDARD.encode(nonce);
        let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n");
        conn.send_all(request.as_bytes())?;
        let mut socket = Socket { conn, inbox: Vec::new(), partial: Vec::new(), state: 1, most };
        loop {
            let before = socket.inbox.len();
            let state = socket.conn.recv(UPGRADE_WAIT_S, &mut socket.inbox)?;
            if let Some(end) = find(&socket.inbox, b"\r\n\r\n") {
                let head = std::str::from_utf8(&socket.inbox[..end]).map_err(|_| "the upgrade's answer is not text".to_string())?;
                let status = head.split("\r\n").next().unwrap_or("");
                // The answer must be the switch itself; a page, a redirect or a refusal is told by its own first line.
                // The Sec-WebSocket-Accept hash is not checked: it is SHA-1, which this codebase does not carry, and it guards only against a server that is no WebSocket server answering by accident; the pipe's first frame must then be the seed's signed challenge, which no such server makes.
                if !status.starts_with("HTTP/1.1 101") {
                    return Err(format!("the server did not switch to a WebSocket ({status})"));
                }
                socket.inbox.drain(..end + 4);
                socket.state = state;
                return Ok(socket);
            }
            // WHY the cap: the head is the network's, any length; one past 16 KiB is no upgrade answer.
            if socket.inbox.len() > 1 << 14 {
                return Err("the upgrade's answer has no end".to_string());
            }
            match state {
                3 => return Err("the server closed before it answered the upgrade".to_string()),
                4 => return Err("the connection failed (reset, or unanswered)".to_string()),
                5 => return Err("the connection is gone".to_string()),
                _ => {}
            }
            if socket.inbox.len() == before {
                // The same state with nothing new: the wait ran out. A new state with nothing yet (it opened): wait again.
                if state == socket.state {
                    return Err("the server went silent before it answered the upgrade".to_string());
                }
                socket.state = state;
            }
        }
    }

    /// The next thing the socket says, waiting at most `wait_s` seconds for it. A ping is answered here.
    pub fn hear(&mut self, wait_s: u8) -> Result<Heard, String> {
        loop {
            while let Some((fin, op, payload)) = self.take_frame()? {
                match op {
                    OP_PING => {
                        self.write(OP_PONG, &payload)?;
                        return Ok(Heard::Alive);
                    }
                    OP_PONG => return Ok(Heard::Alive),
                    OP_CLOSE => return Ok(Heard::Closed),
                    OP_CONTINUATION | OP_TEXT | OP_BINARY => {
                        if op != OP_CONTINUATION {
                            self.partial.clear();
                        }
                        // WHY: the fragments' sum is the far end's word; a message past the limit is refused before it is grown into.
                        if self.partial.len() + payload.len() > self.most {
                            return Err("a message larger than the pipe carries".to_string());
                        }
                        self.partial.extend_from_slice(&payload);
                        if fin {
                            return Ok(Heard::Message(std::mem::take(&mut self.partial)));
                        }
                    }
                    _ => return Err("a frame of no kind a WebSocket has".to_string()),
                }
            }
            let before = self.inbox.len();
            let state = self.conn.recv(wait_s, &mut self.inbox)?;
            if self.inbox.len() != before {
                self.state = state;
                continue;
            }
            match state {
                3 => return Ok(Heard::Closed),
                4 => return Err("the connection failed (reset, or unanswered)".to_string()),
                5 => return Err("the connection is gone".to_string()),
                _ => {}
            }
            if state == self.state {
                return Ok(Heard::Quiet);
            }
            self.state = state;
        }
    }

    /// One whole binary message.
    pub fn send_binary(&mut self, data: &[u8]) -> Result<(), String> {
        self.write(OP_BINARY, data)
    }

    /// A ping, which a live far end answers.
    pub fn ping(&mut self) -> Result<(), String> {
        self.write(OP_PING, &[])
    }

    /// One frame off the front of the inbox when a whole one is there (ws_frame.rs): (final fragment, kind, payload).
    fn take_frame(&mut self) -> Result<Option<(bool, u8, Vec<u8>)>, String> {
        let Some((fin, op, payload, took)) = super::ws_frame::take(&self.inbox, self.most)? else {
            return Ok(None);
        };
        self.inbox.drain(..took);
        Ok(Some((fin, op, payload)))
    }

    /// One final frame of kind `op`, masked as every frame from a client is.
    fn write(&mut self, op: u8, payload: &[u8]) -> Result<(), String> {
        let mut mask = [0u8; 4];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut mask);
        self.conn.send_all(&super::ws_frame::make(op, payload, mask))
    }
}

/// Where `needle` first sits in `hay`.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}
