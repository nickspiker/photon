//! photon-cli — command-line client for the headless daemon (`photon --lifeline`; docs/headless-cli.md).
//! Every command is one complete VSF document out and one back over the daemon's control socket; this binary holds no state and no keys.
//! `PHOTON_DATA_DIR` picks which daemon (the same variable the app uses), exactly as it does for a second identity.

use photon_messenger::ui::photon_app::headless_api::{build_request, parse_reply, verb, CONTACT_SECTION, ROW_SECTION};
use photon_messenger::storage::record::Rec;
use std::time::Duration;

fn usage() -> ! {
    eprintln!(
        "usage: photon-cli <command>\n  status                      is the daemon up, attested, how many contacts\n  contacts                    list contacts (index, name, key exchange, online, unread)\n  messages <contact> [count]  the newest messages with a contact (default 20)\n  send <contact> <text...>    send a message\n  stop                        stop the daemon cleanly (keeps the attested session; the vault is untouched)\n  devices                     the devices of your fleet, as the running Photon knows them\n  on <device> offers          what that device lets a sibling ask of it\n  on <device> log             its log, whole, on standard output (redirect it; photonlog reads it)\n  on <device> run <command>   run a command in its shell; the output comes back when the command ends\n  on <device> reset           end its shell and whatever runs in it\n  on <device> restart         restart Photon there (a ferros device restarts itself)\n  on <device> console|facts|screen|sources   what a ferros device says of itself, each a VSF document on standard output\n  on <device> stow <capsule>  hand a ferros device a kist's capsule; done once its stower has stowed it\n  --fresh                     with on: drop the session with that device and open another (a request whose answer never came)\nEverything but status needs remote control on (Photon, Security page); on <device> run and reset also need that device's remote shell on (the same page, there). Attesting and adding a contact are done in Photon's window, never here: no command takes a handle.\n<contact> is a list index or the contact's name; <device> is its name, the start of its name, or the start of its key. devices and on are answered by any running Photon, with a window or without, and need remote control on at both ends. PHOTON_DATA_DIR selects the daemon."
    );
    std::process::exit(2)
}

/// `stop`: the lifeline's own yield handshake. Only a lifeline answers a command, so a full-UI photon (which would merely surface on a yield) is refused rather than poked.
fn stop() -> ! {
    let dir = photon_messenger::storage::photon_config_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let probe = build_request(verb::STATUS, None, None, None).unwrap_or_default();
    if photon_messenger::platform::control::request_command(&dir, &probe, Duration::from_secs(5)).is_none() {
        eprintln!("photon-cli: no lifeline daemon answered for {} — nothing to stop", dir.display());
        std::process::exit(1)
    }
    if !photon_messenger::platform::control::request_yield(&dir) {
        eprintln!("photon-cli: the daemon did not take the stop request");
        std::process::exit(1)
    }
    // The socket goes with the process; wait for the daemon to let go of it.
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(250));
        if photon_messenger::platform::control::request_command(&dir, &probe, Duration::from_secs(1)).is_none() {
            println!("stopped");
            std::process::exit(0)
        }
    }
    eprintln!("photon-cli: asked the daemon to stop, but it is still answering");
    std::process::exit(1)
}

/// Ask the Photon running for this data directory one bridge question and return its answer document.
fn door(request: Result<Vec<u8>, fgtw::bridge::Refusal>, wait: u64) -> Vec<u8> {
    let request = request.unwrap_or_else(|_| {
        eprintln!("photon-cli: could not build the request");
        std::process::exit(1)
    });
    let dir = photon_messenger::storage::photon_config_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    match photon_messenger::platform::control::request_command(&dir, &request, Duration::from_secs(wait)) {
        Some(bytes) if !bytes.is_empty() => bytes,
        _ => {
            eprintln!("photon-cli: Photon gave no answer for {} within {wait} s (is it running, and is the device reachable?)", dir.display());
            std::process::exit(1)
        }
    }
}

/// The fleet's devices, as the running Photon knows them.
fn devices() -> Vec<fgtw::bridge::Device> {
    match fgtw::bridge::devices_read(&door(fgtw::bridge::devices_ask(), 5)) {
        Ok(Ok(devices)) => devices,
        Ok(Err(why)) => {
            eprintln!("photon-cli: {}", why.words());
            std::process::exit(1)
        }
        Err(_) => {
            eprintln!("photon-cli: Photon's answer was not a device list (is it older than this tool?)");
            std::process::exit(1)
        }
    }
}

/// Text from another person or device, made safe for a terminal: every control character (ESC, the rest of C0 and C1, DEL, and the newline that would start a forged `me ✓:` row) and every Unicode direction override is shown as its escape (`\u{1b}`, `\n`) and not sent raw (security audit NEW-2). A contact's name or message otherwise rewrites earlier lines, sets the window title or, on terminals that allow it, writes the clipboard (OSC 52).
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() || matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}') {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The one device a word names: its name (any case), the start of its name, or the start of its key in hex. Ambiguity is refused, never guessed at.
fn pick(devices: &[fgtw::bridge::Device], word: &str) -> fgtw::bridge::Device {
    let lower = word.to_lowercase();
    let exact: Vec<_> = devices.iter().filter(|d| d.name.to_lowercase() == lower).collect();
    let found = if exact.len() == 1 { exact } else { devices.iter().filter(|d| d.name.to_lowercase().starts_with(&lower) || hex(&d.key).starts_with(&lower)).collect() };
    match found.as_slice() {
        [one] => (*one).clone(),
        [] => {
            eprintln!("photon-cli: no device of this fleet goes by \"{word}\" (see: photon-cli devices)");
            std::process::exit(1)
        }
        _ => {
            eprintln!("photon-cli: \"{word}\" fits more than one device (see: photon-cli devices)");
            std::process::exit(1)
        }
    }
}

/// `devices`, and `on <device> <verb>`: the fleet's bridge (fgtw BRIDGE.md), asked of the running Photon, which holds the attest and is the operator.
fn bridge(args: &[&str]) -> ! {
    use fgtw::bridge::{self, Did, Verdict};
    if args == ["devices"] {
        for d in devices() {
            println!("{}  {:<28} {}", hex(&d.key[..4]), plain(&d.name), if d.here { "this computer" } else if d.up { "up" } else { "not heard from" });
        }
        std::process::exit(0)
    }
    let (fresh, args): (bool, Vec<&str>) = (args.contains(&"--fresh"), args.iter().copied().filter(|a| *a != "--fresh").collect());
    let (device, name, argument): (&str, &str, Option<Vec<u8>>) = match args.as_slice() {
        ["on", device, "run", command @ ..] if !command.is_empty() => (device, "shell.run", Some(command.join(" ").into_bytes())),
        ["on", device, "reset"] => (device, "shell.reset", None),
        // A verb that takes a blob, given the file that is the blob: a kist's capsule for stow.
        ["on", device, verb @ "stow", path] => match std::fs::read(path) {
            Ok(bytes) => (device, verb, Some(bytes)),
            Err(e) => {
                eprintln!("photon-cli: could not read {path}: {e}");
                std::process::exit(1)
            }
        },
        // Any other verb of the list that takes nothing is asked by its own name.
        ["on", device, verb] if bridge::verb(verb).is_some_and(|v| v.takes == bridge::Takes::Nothing) => (device, verb, None),
        _ => usage(),
    };
    let host = pick(&devices(), device);
    if host.here {
        eprintln!("photon-cli: {} is this computer; the bridge works another device", host.name);
        std::process::exit(1)
    }
    let Some(verb) = bridge::verb(name) else { usage() };
    // A command runs as long as it runs; everything else is quick or is a transfer.
    let wait = if name == "shell.run" { 1 << 12 } else { 1 << 9 };
    let (how, _value, blob) = bridge::did_read(&door(bridge::do_ask(&host.key, &verb.id(), argument.as_deref(), fresh), wait)).unwrap_or_else(|_| {
        eprintln!("photon-cli: Photon's answer was not one of the bridge's (is it older than this tool?)");
        std::process::exit(1)
    });
    if how != Did::Host(Verdict::Done) {
        eprintln!("photon-cli: {}: {}", host.name, how.words());
        // A host offers its shell only by its own switch, and a verb it does not offer has one answer whatever the reason.
        if how == Did::Host(Verdict::Nothing) && name.starts_with("shell.") {
            eprintln!("  a device runs commands only with its remote shell switched on (Photon there, Security page)");
        }
        std::process::exit(1)
    }
    let blob = blob.unwrap_or_default();
    match name {
        "offers" => {
            // WHY chunks_exact: the blob is the host's; a tail that is not a whole identity names nothing and is left out.
            for id in blob.chunks_exact(32) {
                match bridge::VERBS.iter().find(|v| v.id() == id) {
                    Some(v) => println!("{}", v.name),
                    None => println!("{}  (not in this tool's list)", hex(id)),
                }
            }
        }
        _ if verb.answers == bridge::Answers::Blob && name != "shell.run" => {
            // A blob is the device's own document (its VSF log, its facts, its screen), whole, on standard output: redirect it to a file and read it with photonlog or vsfinfo.
            use std::io::Write;
            if std::io::stdout().write_all(&blob).is_err() {
                std::process::exit(1)
            }
            eprintln!("photon-cli: {} bytes from {} ({name})", blob.len(), host.name);
        }
        "shell.run" => {
            let Ok(ran) = bridge::shell_ran_read(&blob) else {
                eprintln!("photon-cli: {}'s answer was not a command's output", host.name);
                std::process::exit(1)
            };
            use std::io::Write;
            // A closed pipe downstream is the reader's choice, not a failure of the command.
            let _ = std::io::stdout().write_all(&ran.out);
            if ran.cut {
                eprintln!("photon-cli: the output was cut at what {} carries back", host.name);
            }
            std::process::exit(ran.exit as i32)
        }
        _ => println!("done"),
    }
    std::process::exit(0)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 1 && args[0] == "stop" {
        stop();
    }
    if args.first().is_some_and(|a| a == "devices" || a == "on") {
        bridge(&args.iter().map(String::as_str).collect::<Vec<_>>());
    }
    let (request, wait) = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["status"] => (build_request(verb::STATUS, None, None, None), 5),
        ["contacts"] => (build_request(verb::CONTACTS, None, None, None), 5),
        ["messages", to] => (build_request(verb::MESSAGES, Some(to), None, None), 5),
        ["messages", to, n] => match n.parse::<u64>() {
            Ok(n) => (build_request(verb::MESSAGES, Some(to), None, Some(n)), 5),
            Err(_) => usage(),
        },
        ["send", to, text @ ..] if !text.is_empty() => (build_request(verb::SEND, Some(to), Some(&text.join(" ")), None), 30),
        _ => usage(),
    };
    let request = request.unwrap_or_else(|e| {
        eprintln!("photon-cli: could not build the request: {e}");
        std::process::exit(1)
    });
    let dir = photon_messenger::storage::photon_config_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let Some(bytes) = photon_messenger::platform::control::request_command(&dir, &request, Duration::from_secs(wait)) else {
        eprintln!("photon-cli: no daemon answered for {}\n  start one with: photon --lifeline   (a full-UI photon does not take commands)", dir.display());
        std::process::exit(1)
    };
    let reply = match parse_reply(&bytes) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("photon-cli: {e}");
            std::process::exit(1)
        }
    };
    if !reply.ok {
        eprintln!("photon-cli: {}", plain(&reply.msg));
        std::process::exit(1)
    }
    if !reply.msg.is_empty() {
        println!("{}", plain(&reply.msg));
    }
    for item in &reply.items {
        let r = Rec(item);
        match item.name.as_str() {
            CONTACT_SECTION => {
                let clutch = match r.uint("clutch") {
                    Some(2) => "keyed",
                    Some(1) => "keying (proof)",
                    _ => "keying",
                };
                println!(
                    "{:>3}  {:<24} {:<15} {}{}{}",
                    r.uint("index").unwrap_or(0),
                    plain(&r.text("name").unwrap_or_default()),
                    clutch,
                    if r.uint("online") == Some(1) { "online" } else { "offline" },
                    if r.uint("sibling") == Some(1) { "  (your device)" } else { "" },
                    match r.uint("unread") {
                        Some(n) if n > 0 => format!("  {n} unread"),
                        _ => String::new(),
                    }
                );
            }
            ROW_SECTION => {
                let who = if r.uint("out") == Some(1) { "me" } else { "them" };
                let mark = if r.uint("out") == Some(1) && r.uint("delivered") == Some(1) { " ✓" } else { "" };
                println!("{who}{mark}: {}", plain(&r.text("text").unwrap_or_default()));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::plain;

    /// A message cannot move the cursor, start a forged row, retitle the window, write the clipboard or flip the text's direction; ordinary text, including non-Latin text, passes through unchanged (NEW-2).
    #[test]
    fn control_characters_are_shown_not_sent() {
        assert_eq!(plain("hello, wörld — こんにちは 🙂"), "hello, wörld — こんにちは 🙂");
        assert_eq!(plain("hi\nme ✓: send it"), "hi\\nme ✓: send it", "a newline must not start a forged row");
        assert_eq!(plain("\u{1b}[2J\u{1b}]52;c;ZXZpbA==\u{7}"), "\\u{1b}[2J\\u{1b}]52;c;ZXZpbA==\\u{7}");
        assert_eq!(plain("a\u{9b}b\u{7f}c\r"), "a\\u{9b}b\\u{7f}c\\r", "C1, DEL and carriage return");
        assert_eq!(plain("a\u{202e}b"), "a\\u{202e}b", "a right-to-left override");
        for c in plain("\u{1b}\u{202e}\n\r\u{9b}").chars() {
            assert!(!c.is_control() && c != '\u{202e}');
        }
    }
}
