//! Desktop system notifications — the "ding while you're not looking" analog of Android's `notify_new_message`.
//! Fired POST-DECRYPT from the UI receive path, so the banner carries the sender's display name and the message text BY DESIGN — hiding content on the lock screen is the OS notification daemon's job, not ours. The pre-decrypt RX worker carries nothing because it no longer notifies (probes and sibling fleet-sync frames used to over-ding from there).
//! Zero-dependency by shelling to each platform's stock notifier (`notify-send` / `osascript` / PowerShell's WinRT toast) — the processes are fire-and-forget and their absence (minimal server installs) degrades to silence, never an error.
//! Gated on the window being HIDDEN or UNFOCUSED — a notification about the conversation you're looking at is noise. The two flags live here as atomics because historically the decision point (the status RX worker) was not the UI thread that owns the truth, and any thread may still call in.

use std::sync::atomic::{AtomicBool, Ordering};

/// Window visibility as the UI thread last reported it (`false` after a resident-close hide or a `--background` start). Fail-visible default: until the app reports otherwise we assume someone's looking and stay quiet.
static WINDOW_VISIBLE: AtomicBool = AtomicBool::new(true);
/// OS keyboard-focus state, same reporting discipline.
static WINDOW_FOCUSED: AtomicBool = AtomicBool::new(true);

pub fn set_window_visible(visible: bool) {
    WINDOW_VISIBLE.store(visible, Ordering::Relaxed);
}

pub fn set_window_focused(focused: bool) {
    WINDOW_FOCUSED.store(focused, Ordering::Relaxed);
}

/// True when the window is both visible AND focused — someone is plausibly looking at the app. The unread-count gate reads this alongside "is this conversation the active view" so a message landing behind a hidden or unfocused window still marks unread.
pub fn window_attended() -> bool {
    WINDOW_VISIBLE.load(Ordering::Relaxed) && WINDOW_FOCUSED.load(Ordering::Relaxed)
}

/// Fleet-attention mirror (2026-08-18): true when THIS device holds the fleet's newest human input — or nobody does (bootstrap default, matching the fail-visible discipline above). The UI thread owns `fleet_attention` and mirrors every mutation here so the notify gate can read it from any thread. A focused-but-abandoned window (human demonstrably at another device) must still banner.
static ATTENTION_OURS: AtomicBool = AtomicBool::new(true);

pub fn set_attention_ours(ours: bool) {
    ATTENTION_OURS.store(ours, Ordering::Relaxed);
}

/// The last message identity we notified for, mirroring the Android dedupe: a dozing peer's retransmits redeliver the SAME logical message many times, and each would otherwise re-ding. Keyed on the message's chain-derived hash pointer, unique per logical message.
static LAST_NOTIFIED: std::sync::Mutex<[u8; 32]> = std::sync::Mutex::new([0u8; 32]);

/// The UI's wake handle, so a CLICKED notification can surface the window (the same ShowWindow the tray sends). Set once when the event loop hands the app its proxy.
static WAKE: std::sync::OnceLock<std::sync::Arc<dyn fluor::host::WakeSender<crate::ui::PhotonEvent>>> = std::sync::OnceLock::new();

/// The conversation the last clicked notification named, taken by the app's tick.
static PENDING_OPEN: std::sync::Mutex<Option<[u8; 32]>> = std::sync::Mutex::new(None);

/// A clicked departure-request notification asked for the Fleet page, taken by the app's tick.
static PENDING_OPEN_FLEET: AtomicBool = AtomicBool::new(false);

/// What a click on a notification opens.
#[allow(dead_code)] // read only where the notifier reports a click (Linux)
#[derive(Clone, Copy)]
enum OnClick {
    /// The window just comes up.
    Window,
    Conversation([u8; 32]),
    /// The Fleet page, where a departure request's Approve and Deny are.
    Fleet,
}

pub fn set_wake(proxy: std::sync::Arc<dyn fluor::host::WakeSender<crate::ui::PhotonEvent>>) {
    if WAKE.set(proxy).is_err() {
        crate::log("NOTIFY: the wake handle was already set — the first one stays");
    }
    // The delegate seat is taken at launch, so a click that itself started Photon is delivered here.
    #[cfg(target_os = "macos")]
    {
        // SAFETY: no arguments; the shim guards its own one-time setup.
        let ours = unsafe { photon_notify_init() } == 1;
        crate::logf!("NOTIFY: alerts go out {}", if ours { "as Photon, clicks come back here" } else { "thru the stock notifier (not running from an app bundle)" });
    }
}

/// One-shot take of the conversation a notification click asked to open.
pub fn take_open_conversation() -> Option<[u8; 32]> {
    PENDING_OPEN.lock().ok().and_then(|mut g| g.take())
}

/// One-shot take of a departure-request notification's click: true = open the Fleet page.
pub fn take_open_fleet() -> bool {
    PENDING_OPEN_FLEET.swap(false, Ordering::Relaxed)
}

/// A notification was CLICKED: remember what it named and bring the window up; the tick opens it.
#[allow(dead_code)] // reached only from the platforms whose notifier reports a click (Linux)
fn clicked(target: OnClick) {
    match target {
        OnClick::Window => {}
        OnClick::Conversation(id) => {
            if let Ok(mut g) = PENDING_OPEN.lock() {
                *g = Some(id);
            }
        }
        OnClick::Fleet => PENDING_OPEN_FLEET.store(true, Ordering::Relaxed),
    }
    crate::log("NOTIFY: desktop alert clicked — surfacing the window");
    if let Some(w) = WAKE.get() {
        crate::log_err!(w.send(crate::ui::PhotonEvent::ShowWindow), "NOTIFY: waking the UI to show the window");
    }
}

/// Fire the platform notification for a decrypted message — title = the sender's display name, body = the message text — if anyone could actually be missing it (window hidden or unfocused) and this message hasn't already dinged. Callable from any thread.
/// `conversation`: what a click opens, where the platform's notifier reports clicks (`None` = the window just comes up).
pub fn notify_new_message(msg_hp: &[u8; 32], sender: &str, text: &str, conversation: Option<[u8; 32]>) {
    // Every outcome logs (Nick's MacBook 2026-10-20: nothing in the log could say whether an alert was ever posted).
    if window_attended() && ATTENTION_OURS.load(Ordering::Relaxed) {
        crate::log("NOTIFY: desktop alert suppressed — the window is attended");
        return;
    }
    {
        let mut last = LAST_NOTIFIED.lock().unwrap();
        if *last == *msg_hp {
            crate::log("NOTIFY: desktop alert suppressed — this photon already alerted");
            return;
        }
        *last = *msg_hp;
    }
    crate::log("NOTIFY: desktop alert posted");
    post(sender, text, conversation.map_or(OnClick::Window, OnClick::Conversation));
}

/// A fleet device asks to leave the fleet (owner, 2026-11-10): the person is asked on every fleet device, and a click opens the Fleet page with the request's Approve and Deny ready. Gated like a message: an attended window has the in-app toast and the page. The app calls this once per request (`salt`, for the log): a resend of the pending request does not reach here.
pub fn notify_fleet_request(salt: &[u8; 32], title: &str, body: &str) {
    if window_attended() && ATTENTION_OURS.load(Ordering::Relaxed) {
        crate::log("NOTIFY: departure request alert suppressed: the window is attended");
        return;
    }
    crate::logf!("NOTIFY: departure request {} alert posted", hex::encode(&salt[..4]));
    post(title, body, OnClick::Fleet);
}

#[cfg(target_os = "linux")]
fn post(title: &str, body: &str, on_click: OnClick) {
    // CLICKABLE: `--action` + `--wait` keep notify-send running until the notification closes and print the chosen action, so a click opens its conversation. It runs on its own thread; a libnotify too old for actions exits at once with nothing printed, and the plain fire-and-forget form posts instead.
    let (title, body) = (title.to_string(), body.to_string());
    std::thread::spawn(move || {
        let waited = std::process::Command::new("notify-send")
            .args(["--app-name=Photon", "--action=default=Open", "--wait", &title, &body])
            .stderr(std::process::Stdio::null())
            .output();
        match waited {
            Ok(out) if out.status.success() => {
                if String::from_utf8_lossy(&out.stdout).trim() == "default" {
                    clicked(on_click);
                }
            }
            Ok(_) => {
                // The Child handle drops on the spot, which detaches the notifier rather than waiting on it.
                crate::log_err!(
                    std::process::Command::new("notify-send").args(["--app-name=Photon", "--", &title, &body]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn(),
                    "NOTIFY: notify-send launch"
                );
            }
            Err(e) => crate::logf!("NOTIFY: the system notifier failed to launch: {}", e),
        }
    });
}

#[cfg(target_os = "macos")]
extern "C" {
    /// Takes the notification centre's delegate seat (macos/photon_notify.m); 1 when alerts go out as Photon.
    fn photon_notify_init() -> std::ffi::c_int;
    /// Posts one alert as Photon; `id` points at 32 bytes. 0 when the caller falls back.
    fn photon_notify_post(title: *const std::ffi::c_char, body: *const std::ffi::c_char, kind: u8, id: *const u8) -> std::ffi::c_int;
}

/// The click, from the notification centre's delegate (macos/photon_notify.m): `kind` and the 32 bytes at `id` are what `post` put in the alert.
#[cfg(target_os = "macos")]
#[no_mangle]
extern "C" fn photon_notify_clicked(kind: u8, id: *const u8) {
    // SAFETY: the shim calls this only with a pointer to 32 readable bytes (an NSData whose length it checked, or its own 32-byte array).
    let id: [u8; 32] = unsafe { std::ptr::read_unaligned(id as *const [u8; 32]) };
    clicked(match kind {
        1 => OnClick::Conversation(id),
        2 => OnClick::Fleet,
        _ => OnClick::Window,
    });
}

#[cfg(target_os = "macos")]
fn post(title: &str, body: &str, on_click: OnClick) {
    // AS PHOTON (owner, 2026-12-26: a click on an alert opened Script Editor): the app bundle posts thru the notification centre, the alert carries Photon's icon, and a click comes back to `photon_notify_clicked` naming what to open.
    // A NUL inside the text would end the C string early; the alert then shows the text up to it.
    let c = |s: &str| std::ffi::CString::new(s.split('\0').next().unwrap_or_default()).unwrap_or_default();
    let (kind, id) = match on_click {
        OnClick::Window => (0u8, [0u8; 32]),
        OnClick::Conversation(id) => (1u8, id),
        OnClick::Fleet => (2u8, [0u8; 32]),
    };
    let (ct, cb) = (c(title), c(body));
    // SAFETY: both strings are NUL-terminated and outlive the call, and `id` is 32 bytes.
    if unsafe { photon_notify_post(ct.as_ptr(), cb.as_ptr(), kind, id.as_ptr()) } == 1 {
        return;
    }
    // Run outside an app bundle (a bare binary): the stock notifier, attributed to Script Editor, with no click.
    // Title/body are now real sender/message text interpolated into an AppleScript string literal, so backslashes and quotes MUST be escaped or a message containing them breaks (or injects into) the script.
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let (title, body) = (esc(title), esc(body));
    let script = format!("display notification \"{body}\" with title \"{title}\"");
    // The Child handle drops on the spot, which detaches the notifier rather than waiting on it.
    crate::log_err!(
        std::process::Command::new("osascript").args(["-e", &script]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn(),
        "NOTIFY: the system notifier launch"
    );
}

#[cfg(target_os = "windows")]
fn post(title: &str, body: &str, _on_click: OnClick) {
    // WinRT toast via PowerShell — attribution rides PowerShell's AppUserModelID until we register our own (needs a Start-menu shortcut with an AUMID; packaging-time work). -WindowStyle Hidden keeps the transient console from flashing.
    // NO MESSAGE TEXT IN THE SCRIPT (security audit UPW-001, a zero-click command run): the title and body are a sender's name and words, and PowerShell reads U+2018–U+201B as quotes too, so no escaping of a literal is safe. The script is a constant; the text rides two environment variables the script reads as data.
    const PS: &str = "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null; \
         $x = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
         $t = $x.GetElementsByTagName('text'); \
         $t.Item(0).AppendChild($x.CreateTextNode($env:PHOTON_TOAST_TITLE)) | Out-Null; \
         $t.Item(1).AppendChild($x.CreateTextNode($env:PHOTON_TOAST_BODY)) | Out-Null; \
         [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Microsoft.Windows.PowerShell').Show([Windows.UI.Notifications.ToastNotification]::new($x))";
    // The Child handle drops on the spot, which detaches the notifier rather than waiting on it.
    crate::log_err!(
        crate::platform::quiet("powershell").args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", PS]).env("PHOTON_TOAST_TITLE", title).env("PHOTON_TOAST_BODY", body).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn(),
        "NOTIFY: the system notifier launch"
    );
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn post(_title: &str, _body: &str, _on_click: OnClick) {}
