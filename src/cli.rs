//! photon-cli — command-line client for the running Photon, with a window or without (docs/headless-cli.md).
//! Every command is one complete VSF document out and one back over Photon's control socket; this binary holds no state and no keys.
//! `PHOTON_DATA_DIR` picks which Photon (the same variable the app uses), exactly as it does for a second identity.
//! It ships inside the app's own binary (owner, 2026-12-31: "Deploy should include the CLI, absolutely, just off by default at each machine"): the binary started under the name `photon-cli`, or with `cli` as its first word, is this and nothing else (`dispatch`). So it is signed, installed and updated as the app is, with no second file to keep in step; the installers add the `photon-cli` name as a link.
//! Off by default: every command but `status` is refused until device remote control is switched on at that machine's own glass (Security page).

use crate::storage::record::Rec;
use crate::ui::photon_app::headless_api::{build_ask, build_request, parse_reply, verb, Ask, CONTACT_SECTION, PLACE_SECTION, ROW_SECTION};
use crate::ui::photon_app::view_api as view;
use std::time::Duration;

/// Seconds a command waits for Photon's answer.
const WAIT: u64 = 1 << 3;

fn usage() -> ! {
    eprintln!(
        "usage: photon-cli <command>\n  status                      is Photon up, attested, how many contacts\n  contacts                    list contacts (index, name, key exchange, online, unread)\n  conversations               every conversation, pairs and groups (index, name, people, unread, newest photon)\n  messages <conversation> [count] [when]\n                              the photons of one conversation: the newest 16, or the newest [count], or all in a time range\n  photons [count] [when]      the same across every conversation, in time order\n  files [<conversation>] [count] [when]\n                              only the rows that are files; for one conversation each is numbered, 0 the newest\n  save <conversation> [n] [--as wav|vsf]\n                              save file n of that conversation (0, the newest, when not given) to Downloads;\n                              a wave recording is exported as WAV, or as VSF with --as vsf\n  read <conversation>         mark a conversation read\n  [when] is one of:  --today   --yesterday   --hours N (the last N hours)\n                     --days N (from the start of the day N days back; 0 is today)\n                     --days N --to-days M (up to the start of the day M days back; --yesterday is --days 1 --to-days 0)\n  send <conversation> <text...>   send a photon\n  send <conversation> --file <path> [text...]\n                              send a file as it is, and the words after it if there are any\n  view                        what the window shows: the screen, its size, the scale, the open pane's scroll\n  show list | show conversation <conversation> | show settings <page>\n                              open that screen in the window\n  scale <ratio>               zoom the window's contents: 1 is the natural size (0.125 to 3)\n  window <w> <h> [<x> <y>]    size the window in pixels, and place its corner when x and y are given\n  scroll <pixels> | top | end scroll the open pane to that offset\n  frame [hits]                the window as just drawn (or which element owns each pixel), a VSF image on standard output\n  stop                        stop a Photon that has no window (keeps the attested session; the vault is untouched)\n  devices                     the devices of your fleet, as the running Photon knows them\n  on <device> offers          what that device lets a sibling ask of it\n  on <device> log             its log, whole, on standard output (redirect it; photonlog reads it)\n  on <device> run <command>   run a command in its shell; the output comes back when the command ends\n  on <device> reset           end its shell and whatever runs in it\n  on <device> restart         restart Photon there (a ferros device restarts itself)\n  on <device> console|facts|screen|sources   what a ferros device says of itself, each a VSF document on standard output\n  on <device> stow <capsule>  hand a ferros device a kist's capsule; done once its stower has stowed it\n  --fresh                     with on: drop the session with that device and open another (a request whose answer never came)\nEverything but status needs remote control on (Photon, Security page); on <device> run and reset also need that device's remote shell on (the same page, there). Attesting and adding a contact are done in Photon's window, never here: no command takes a handle.\n<conversation> is its index in `conversations` (a pair's index is its contact's) or its exact name; <device> is its name, the start of its name, or the start of its key. Every command is answered by the running Photon, with a window or without; devices and on need remote control on at both ends. PHOTON_DATA_DIR selects the Photon."
    );
    std::process::exit(2)
}

/// `stop`: the lifeline's own yield handshake. `status` says whether the Photon that answered has a window; one that does would merely surface on a yield, so it is refused rather than poked.
fn stop() -> ! {
    let dir = crate::storage::photon_config_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let probe = build_request(verb::STATUS, None, None, None).unwrap_or_default();
    let Some(answer) = crate::platform::control::request_command(&dir, &probe, Duration::from_secs(WAIT)) else {
        eprintln!("photon-cli: no Photon answered for {} — nothing to stop", dir.display());
        std::process::exit(1)
    };
    if !parse_reply(&answer).is_ok_and(|r| r.headless) {
        eprintln!("photon-cli: the Photon running for {} has a window — quit it there; stop is for one without", dir.display());
        std::process::exit(1)
    }
    if !crate::platform::control::request_yield(&dir) {
        eprintln!("photon-cli: the daemon did not take the stop request");
        std::process::exit(1)
    }
    // The socket goes with the process; wait for the daemon to let go of it.
    for _ in 0..1 << 5 {
        std::thread::sleep(Duration::from_millis(1 << 8));
        if crate::platform::control::request_command(&dir, &probe, Duration::from_secs(1)).is_none() {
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
    let dir = crate::storage::photon_config_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    match crate::platform::control::request_command(&dir, &request, Duration::from_secs(wait)) {
        Some(bytes) if !bytes.is_empty() => bytes,
        _ => {
            eprintln!("photon-cli: Photon gave no answer for {} within {wait} s (is it running, and is the device reachable?)", dir.display());
            std::process::exit(1)
        }
    }
}

/// The fleet's devices, as the running Photon knows them.
fn devices() -> Vec<fgtw::bridge::Device> {
    match fgtw::bridge::devices_read(&door(fgtw::bridge::devices_ask(), WAIT)) {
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

/// The app's binary started as the command line: under the name `photon-cli` (the link the installers make), or with `cli` as its first word (`photon cli status`, which every install has).
/// Called first thing in `main`, before logging, the instance lock or anything else of Photon's starts; it returns only when this start is not the command line.
pub fn dispatch() {
    let mut args = std::env::args();
    let named = args.next().is_some_and(|a| std::path::Path::new(&a).file_stem().is_some_and(|s| s == "photon-cli"));
    let mut rest: Vec<String> = args.collect();
    if !named {
        if rest.first().is_none_or(|a| a != "cli") {
            return;
        }
        rest.remove(0);
    }
    run(rest);
    std::process::exit(0)
}

/// Run one command (the words after the program's name) and print its answer. A refusal or a failure exits the process with its status; a command that worked returns.
pub fn run(args: Vec<String>) {
    // A reader that closes the pipe early (`| head`) ends this process quietly, as it does any command-line tool: Rust starts with the signal ignored, and a print to the closed pipe then panics (found 2026-12-31).
    // SAFETY: `signal` with the default disposition takes no pointer of ours; it runs before any other thread of this process exists.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    if args.len() == 1 && args[0] == "stop" {
        stop();
    }
    if args.first().is_some_and(|a| a == "devices" || a == "on") {
        bridge(&args.iter().map(String::as_str).collect::<Vec<_>>());
    }
    // Flags first, wherever they sit; what is left is the command and its words.
    let mut since: Option<i64> = None;
    let mut until: Option<i64> = None;
    let mut file: Option<String> = None;
    let mut format: Option<u64> = None;
    let mut words: Vec<&str> = Vec::new();
    let mut it = args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        match a {
            "--today" => since = Some(day_start(0)),
            "--yesterday" => {
                since = Some(day_start(1));
                until = Some(day_start(0));
            }
            // WHY the limit: the number is typed at a terminal and is multiplied into oscillations; 2^12 days is eleven years.
            flag @ ("--days" | "--to-days") => match it.next().and_then(|n| n.parse::<u64>().ok()) {
                Some(n) if n <= 1 << 12 => {
                    if flag == "--days" {
                        since = Some(day_start(n))
                    } else {
                        until = Some(day_start(n))
                    }
                }
                _ => usage(),
            },
            "--hours" => match it.next().and_then(|n| n.parse::<u64>().ok()) {
                // WHY the limit: the number is typed at a terminal and is multiplied into oscillations; past 2^16 hours (seven years) the product nears what an i64 holds.
                Some(n) if n <= 1 << 16 => since = Some(vsf::eagle_time_oscillations() - (n * 3600 * vsf::OSCILLATIONS_PER_SECOND) as i64),
                _ => usage(),
            },
            // The path is made whole here: Photon reads the file, and its directory is not this one.
            "--file" => match it.next().map(std::fs::canonicalize) {
                Some(Ok(path)) => file = Some(path.to_string_lossy().into_owned()),
                Some(Err(e)) => {
                    eprintln!("photon-cli: that file could not be found ({e})");
                    std::process::exit(1)
                }
                None => usage(),
            },
            // The export flavour by its extension, sent as its place in the list the window's two pills come from.
            "--as" => match it.next().and_then(|e| crate::wave::export::ExportFormat::ALL.iter().position(|f| f.ext().eq_ignore_ascii_case(e))) {
                Some(at) => format = Some(at as u64),
                None => usage(),
            },
            other => words.push(other),
        }
    }
    // Whether the rows come from every conversation, so each line names its own.
    let every = matches!(words.as_slice(), ["photons", ..] | ["files"] | ["files", _]) && !matches!(words.as_slice(), ["files", w] if w.parse::<u64>().is_err());
    // `files <conversation>` numbers its rows for `save`, 0 the newest.
    let numbered = words.first() == Some(&"files") && !every;
    if matches!(words.as_slice(), ["save", ..]) && since.is_none() && until.is_none() && file.is_none() {
        save(&words, format);
    }
    if format.is_some() {
        usage();
    }
    let (request, wait) = match words.as_slice() {
        ["status"] if since.is_none() && until.is_none() => (build_request(verb::STATUS, None, None, None), WAIT),
        ["contacts"] if since.is_none() && until.is_none() => (build_request(verb::CONTACTS, None, None, None), WAIT),
        ["conversations"] if since.is_none() && until.is_none() => (build_request(verb::CONVERSATIONS, None, None, None), WAIT),
        ["messages", to] => (build_ask(verb::MESSAGES, Ask { since, until, ..place(to) }), WAIT),
        ["messages", to, n] => match n.parse::<u64>() {
            Ok(n) => (build_ask(verb::MESSAGES, Ask { count: Some(n), since, until, ..place(to) }), WAIT),
            Err(_) => usage(),
        },
        ["files"] => (build_ask(verb::MESSAGES, Ask { since, until, files: true, ..Ask::default() }), WAIT),
        ["files", w] => match w.parse::<u64>() {
            // One word after `files` that is all digits is a count across every conversation; anything else names a conversation.
            Ok(n) => (build_ask(verb::MESSAGES, Ask { count: Some(n), since, until, files: true, ..Ask::default() }), WAIT),
            Err(_) => (build_ask(verb::MESSAGES, Ask { since, until, files: true, ..place(w) }), WAIT),
        },
        ["files", to, n] => match n.parse::<u64>() {
            Ok(n) => (build_ask(verb::MESSAGES, Ask { count: Some(n), since, until, files: true, ..place(to) }), WAIT),
            Err(_) => usage(),
        },
        ["read", to] if since.is_none() && until.is_none() => (build_ask(verb::READ, place(to)), WAIT),
        ["view"] => (build_ask(verb::VIEW, Ask::default()), WAIT),
        ["show", "list"] => (build_ask(verb::SHOW, Ask { screen: Some(view::screen::LIST), ..Ask::default() }), WAIT),
        ["show", "conversation", to] => (build_ask(verb::SHOW, Ask { screen: Some(view::screen::CONVERSATION), ..place(to) }), WAIT),
        ["show", "settings", page] => match view::page_number(page) {
            Some(n) => (build_ask(verb::SHOW, Ask { screen: Some(view::screen::SETTINGS), page: Some(n), ..Ask::default() }), WAIT),
            None => {
                eprintln!("photon-cli: no settings page is called that; the pages are: {}", view::page_words());
                std::process::exit(2)
            }
        },
        // A ratio typed at the terminal (1 is the natural size), sent as 1024ths: Photon says what range it takes.
        ["scale", ratio] => match ratio.parse::<f32>() {
            Ok(r) if r.is_finite() && r > 0. => (build_ask(verb::SCALE, Ask { scale: Some((r * view::SCALE_ONE as f32) as u64), ..Ask::default() }), WAIT),
            _ => usage(),
        },
        ["window", w, h] => match (w.parse::<u64>(), h.parse::<u64>()) {
            (Ok(w), Ok(h)) => (build_ask(verb::WINDOW, Ask { width: Some(w), height: Some(h), ..Ask::default() }), WAIT),
            _ => usage(),
        },
        ["window", w, h, x, y] => match (w.parse::<u64>(), h.parse::<u64>(), x.parse::<i32>(), y.parse::<i32>()) {
            (Ok(w), Ok(h), Ok(x), Ok(y)) => (build_ask(verb::WINDOW, Ask { width: Some(w), height: Some(h), x: Some(x), y: Some(y), ..Ask::default() }), WAIT),
            _ => usage(),
        },
        ["scroll", "top"] => (build_ask(verb::SCROLL, Ask { offset: Some(0), ..Ask::default() }), WAIT),
        ["scroll", "end"] => (build_ask(verb::SCROLL, Ask { edge: true, ..Ask::default() }), WAIT),
        ["scroll", px] => match px.parse::<u64>() {
            Ok(px) => (build_ask(verb::SCROLL, Ask { offset: Some(px), ..Ask::default() }), WAIT),
            Err(_) => usage(),
        },
        ["frame"] => frame(view::layer::FRAME),
        ["frame", "hits"] => frame(view::layer::HITS),
        ["photons"] => (build_ask(verb::MESSAGES, Ask { since, until, ..Ask::default() }), WAIT),
        ["photons", n] => match n.parse::<u64>() {
            Ok(n) => (build_ask(verb::MESSAGES, Ask { count: Some(n), since, until, ..Ask::default() }), WAIT),
            Err(_) => usage(),
        },
        ["send", to, text @ ..] if (!text.is_empty() || file.is_some()) && since.is_none() && until.is_none() => (build_ask(verb::SEND, Ask { text: (!text.is_empty()).then(|| text.join(" ")).as_deref(), file: file.as_deref(), ..place(to) }), 30),
        _ if file.is_some() => usage(),
        _ => usage(),
    };
    let request = request.unwrap_or_else(|e| {
        eprintln!("photon-cli: could not build the request: {e}");
        std::process::exit(1)
    });
    let dir = crate::storage::photon_config_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let Some(bytes) = crate::platform::control::request_command(&dir, &request, Duration::from_secs(wait)) else {
        eprintln!("photon-cli: no Photon answered for {}\n  is Photon running? (one older than this tool answers only as photon --lifeline)", dir.display());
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
    let rows = reply.items.iter().filter(|i| i.name == ROW_SECTION).count();
    let mut seen = 0;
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
                    plain(r.text("name").unwrap_or_default().trim()),
                    clutch,
                    if r.uint("online") == Some(1) { "online" } else { "offline" },
                    if r.uint("sibling") == Some(1) { "  (your device)" } else { "" },
                    match r.uint("unread") {
                        Some(n) if n > 0 => format!("  {n} unread"),
                        _ => String::new(),
                    }
                );
            }
            PLACE_SECTION => {
                let kind = if r.uint("sibling") == Some(1) {
                    // The start of the device's key, as `devices` shows it: what tells two machines of one name apart.
                    match r.key32("device") {
                        Some(key) => format!("your device {}", hex(&key[..4])),
                        None => "your device".to_string(),
                    }
                } else if r.uint("group") == Some(1) {
                    format!("group of {}", r.uint("people").unwrap_or(0) + 1)
                } else {
                    "pair".to_string()
                };
                println!(
                    "{:>3}  {:<24} {:<20} {}{}",
                    r.uint("index").unwrap_or(0),
                    plain(r.text("name").unwrap_or_default().trim()),
                    kind,
                    r.osc("last").map_or("nothing yet".to_string(), when),
                    match r.uint("unread") {
                        Some(n) if n > 0 => format!("  {n} unread"),
                        _ => String::new(),
                    }
                );
            }
            ROW_SECTION => {
                let out = r.uint("out") == Some(1);
                let who = if out { "me".to_string() } else { plain(&r.text("author").unwrap_or_default()) };
                let mark = if out && r.uint("delivered") == Some(1) { " ✓" } else { "" };
                let place = if every { format!("[{}] ", plain(&r.text("conv").unwrap_or_default())) } else { String::new() };
                let mut said = lines(&r.text("text").unwrap_or_default());
                // A file row has no words of its own: say what it is, by its kind, its name where it travels with one, its pixels where it has them, and its size.
                if let Some(size) = r.uint("size") {
                    let name = plain(&r.text("file").unwrap_or_default());
                    let pixels = match (r.uint("width"), r.uint("height")) {
                        (Some(w), Some(h)) => format!(", {w} by {h}"),
                        _ => String::new(),
                    };
                    // Role 2 is a kept wave recording (types/row_control.rs AttachRole): it has no kind of its own to sniff.
                    let what = if r.uint("role") == Some(2) { "wave recording" } else { kind_word(r.uint("kind")) };
                    said = format!("({}{}{}{pixels}, {size} bytes)", what, if name.is_empty() { "" } else { " " }, name);
                }
                // A wave's card: how long it ran, or how it ended when nobody spoke.
                if let Some(secs) = r.uint("wave") {
                    let what = if r.uint("beam") == Some(1) { "beam" } else { "wave" };
                    said = match r.uint("outcome") {
                        Some(1) => format!("(missed {what})"),
                        Some(2) => format!("({what}, busy)"),
                        Some(3) => format!("({what}, declined)"),
                        Some(6) => format!("({what}, dismissed)"),
                        Some(5) => format!("({what}, {} min {} s, dropped)", secs / 60, secs % 60),
                        _ => format!("({what}, {} min {} s)", secs / 60, secs % 60),
                    };
                }
                // Rows answer oldest first; `save` counts from the newest.
                seen += 1;
                let number = if numbered { format!("{:>3}  ", rows - seen) } else { String::new() };
                println!("{number}{}  {place}{who}{mark}: {said}", r.osc("time").map_or(String::new(), when));
            }
            _ => {}
        }
    }
}

/// `save <conversation> [n]`: find file n of that conversation (0 the newest), then ask Photon to save that one row, named by its stamp and direction so a file that arrives in between cannot shift which one is saved.
fn save(words: &[&str], format: Option<u64>) -> ! {
    let (to, n) = match words {
        ["save", to] => (*to, 0u64),
        ["save", to, n] => match n.parse::<u64>() {
            Ok(n) => (*to, n),
            Err(_) => usage(),
        },
        _ => usage(),
    };
    let dir = crate::storage::photon_config_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let ask = |request: Result<Vec<u8>, String>, wait: u64| {
        let request = request.unwrap_or_else(|e| {
            eprintln!("photon-cli: could not build the request: {e}");
            std::process::exit(1)
        });
        let Some(bytes) = crate::platform::control::request_command(&dir, &request, Duration::from_secs(wait)) else {
            eprintln!("photon-cli: no Photon answered for {}", dir.display());
            std::process::exit(1)
        };
        match parse_reply(&bytes) {
            Ok(r) if r.ok => r,
            Ok(r) => {
                eprintln!("photon-cli: {}", plain(&r.msg));
                std::process::exit(1)
            }
            Err(e) => {
                eprintln!("photon-cli: {e}");
                std::process::exit(1)
            }
        }
    };
    // The newest n + 1 file rows, oldest first: the first of them is file n.
    let listing = ask(build_ask(verb::MESSAGES, Ask { count: Some(n + 1), files: true, ..place(to) }), WAIT);
    let rows: Vec<_> = listing.items.iter().filter(|i| i.name == ROW_SECTION).collect();
    // WHY the comparison: n is typed at the terminal and the conversation may hold fewer files.
    if (rows.len() as u64) < n + 1 {
        eprintln!("photon-cli: that conversation has {} file(s); there is no file {n} (see: photon-cli files {to})", rows.len());
        std::process::exit(1)
    }
    let row = Rec(rows[0]);
    let Some(stamp) = row.osc("time") else {
        eprintln!("photon-cli: Photon's answer named no row");
        std::process::exit(1)
    };
    // An export decodes the whole recording; a long wave takes a while.
    let done = ask(build_ask(verb::SAVE, Ask { row: Some(stamp), out: Some(row.uint("out") == Some(1)), format, ..place(to) }), 1 << 10);
    println!("{}", plain(&done.msg));
    std::process::exit(0)
}

/// `frame`: the window as Photon just drew it (or its hit map), written to this command's output as the complete VSF file Photon answered with.
/// It goes to a file or a pipe, never to a terminal: the bytes are pixels.
fn frame(layer: u64) -> ! {
    if std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        eprintln!("photon-cli: frame writes a VSF image to its output; send it somewhere: photon-cli frame > window.vsf");
        std::process::exit(2)
    }
    let request = build_ask(verb::FRAME, Ask { layer: Some(layer), ..Ask::default() }).unwrap_or_else(|e| {
        eprintln!("photon-cli: could not build the request: {e}");
        std::process::exit(1)
    });
    let dir = crate::storage::photon_config_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    // The answer comes with the next frame drawn: a window that is hidden draws none, and this gives up.
    let Some(bytes) = crate::platform::control::request_command(&dir, &request, Duration::from_secs(1 << 3)) else {
        eprintln!("photon-cli: no frame came from the Photon running for {} (is its window showing?)", dir.display());
        std::process::exit(1)
    };
    match parse_reply(&bytes) {
        Ok(r) if r.ok => {}
        Ok(r) => {
            eprintln!("photon-cli: {}", plain(&r.msg));
            std::process::exit(1)
        }
        Err(e) => {
            eprintln!("photon-cli: {e}");
            std::process::exit(1)
        }
    }
    if let Err(e) = std::io::Write::write_all(&mut std::io::stdout().lock(), &bytes) {
        eprintln!("photon-cli: the frame could not be written ({e})");
        std::process::exit(1)
    }
    std::process::exit(0)
}

/// A conversation as typed at the terminal: all digits is its index in the list, anything else is its name.
/// The index travels as a typed number; the name field carries a name only.
fn place(word: &str) -> Ask<'_> {
    match word.parse::<u64>() {
        Ok(index) => Ask { index: Some(index), ..Ask::default() },
        Err(_) => Ask { to: Some(word), ..Ask::default() },
    }
}

/// The start of the local day `back` days ago (0 = today) on this computer's clock, in Eagle-time oscillations: now, less the seconds this local day has run, less `back` whole days.
/// Across a day the clocks change it is off by that hour.
fn day_start(back: u64) -> i64 {
    use chrono::Timelike;
    let run = chrono::Local::now().num_seconds_from_midnight() as u64 + back * 86_400;
    vsf::eagle_time_oscillations() - (run * vsf::OSCILLATIONS_PER_SECOND) as i64
}

/// A photon's words for a terminal, line breaks kept: each line is made safe on its own (`plain`), and every line after the first is indented.
/// A real row starts at the margin with its date, so words a contact put after a line break can never pass for a row of their own (the forged row NEW-2 names).
fn lines(text: &str) -> String {
    text.trim_end_matches('\n').split('\n').map(plain).collect::<Vec<_>>().join("\n      ")
}

/// What a file is, in a word, from the kind its row carries (types/attach_kind.rs).
fn kind_word(kind: Option<u64>) -> &'static str {
    match kind {
        Some(1) => "picture",
        Some(2) => "raw picture",
        Some(3) => "video",
        Some(4) => "sound",
        Some(5) => "text file",
        Some(6) => "code file",
        Some(7) => "archive",
        Some(8) => "program",
        Some(9) => "document",
        _ => "file",
    }
}

/// A stamp as this computer's wall clock shows it, with the clock's offset so the line says which zone it is in. Display only.
fn when(osc: i64) -> String {
    crate::local_datetime(osc).map_or(String::new(), |t| t.format("%Y-%m-%d %H:%M%:z").to_string())
}

#[cfg(test)]
mod tests {
    use super::{lines, plain};

    /// Line breaks are kept for reading, and what follows one is indented so it cannot pass for a row.
    #[test]
    fn a_line_break_is_kept_and_what_follows_is_indented() {
        assert_eq!(lines("one\ntwo\n"), "one\n      two");
        let forged = lines("hi\n2026-12-31 07:00-08:00  me ✓: send it");
        assert!(forged.lines().skip(1).all(|l| l.starts_with("      ")), "no later line starts at the margin");
        assert_eq!(lines("a\u{1b}[2J\nb\r"), "a\\u{1b}[2J\n      b\\r", "every other control character is still shown, not sent");
    }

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
