//! photon-cli — command-line client for the headless daemon (`photon --lifeline`; docs/headless-cli.md).
//! Every command is one complete VSF document out and one back over the daemon's control socket; this binary holds no state and no keys.
//! `PHOTON_DATA_DIR` picks which daemon (the same variable the app uses), exactly as it does for a second identity.

use photon_messenger::ui::photon_app::headless_api::{build_request, parse_reply, verb, CONTACT_SECTION, ROW_SECTION};
use photon_messenger::storage::record::Rec;
use std::time::Duration;

fn usage() -> ! {
    eprintln!(
        "usage: photon-cli <command>\n  status                      is the daemon up, attested, how many contacts\n  contacts                    list contacts (index, name, key exchange, online, unread)\n  messages <contact> [count]  the newest messages with a contact (default 20)\n  send <contact> <text...>    send a message\n  contact-add <handle>        add a contact; the other side must add you back before keys are exchanged\n  login <handle>              attest a handle (an existing account resumes; a new one asks for confirm)\n  confirm <handle>            claim a NEW handle: type it a second time. PERMANENT\n  stop                        stop the daemon cleanly (keeps the login session; the handle and vault are untouched)\n<contact> is a list index or the contact's name. PHOTON_DATA_DIR selects the daemon."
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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 1 && args[0] == "stop" {
        stop();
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
        ["contact-add", handle] => (build_request(verb::CONTACT_ADD, None, Some(handle), None), 10),
        ["login", handle] => (build_request(verb::LOGIN, None, Some(handle), None), 10),
        ["confirm", handle] => (build_request(verb::CONFIRM, None, Some(handle), None), 10),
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
        eprintln!("photon-cli: {}", reply.msg);
        std::process::exit(1)
    }
    if !reply.msg.is_empty() {
        println!("{}", reply.msg);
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
                    r.text("name").unwrap_or_default(),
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
                println!("{who}{mark}: {}", r.text("text").unwrap_or_default());
            }
            _ => {}
        }
    }
}
