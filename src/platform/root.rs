//! ROOT FOR REMOTE COMMANDS (owner, 2026-12-17: "check the box, it then asks the system, you type it in and grant it and it sticks forever. then you can sudo whatever you want remote").
//! The person grants it once, with the computer's own administrator prompt, and that installs three things owned by root: a copy of this program as the helper, the helper's pin, and one sudoers line that lets this user run the helper with no password.
//! The helper gives root to a command only when a device of the pinned fleet signed a grant for this host (fgtw `bridge::root_take`), so the sudoers line by itself gives nothing to any other program this user runs.
//! A bridge shell finds the helper as `sudo`, first on its PATH: the copy run as the user hands itself to the real sudo, and the copy run as root asks the resident Photon for the grants of the rows now running.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Everything this feature installs lives in this one directory, owned by root.
#[cfg(target_os = "linux")]
const DIR: &str = "/usr/local/libexec/photon-root";
#[cfg(target_os = "macos")]
const DIR: &str = "/Library/PrivilegedHelperTools/photon-root";
/// The line that lets the granting user run the helper as root with no password.
const SUDOERS: &str = "/etc/sudoers.d/photon-root";
/// The system's own sudo, by its full path: the helper is itself named `sudo` on a bridge shell's PATH.
const SUDO: &str = "/usr/bin/sudo";
/// The name the control socket's path rides to the helper under.
pub const SOCK_ENV: &str = "PHOTON_ROOT_SOCK";
/// The most the helper reads of an answer.
const ANSWER_MAX: u64 = 1 << 20;

fn helper() -> PathBuf {
    Path::new(DIR).join("photon-root")
}
fn held_path() -> PathBuf {
    Path::new(DIR).join("held.vsf")
}
/// The directory a bridge shell puts first on its PATH: it holds one name, `sudo`.
pub fn shell_dir() -> PathBuf {
    Path::new(DIR).join("bin")
}

fn euid() -> u32 {
    // SAFETY: `geteuid` takes nothing, changes nothing and cannot fail.
    unsafe { libc::geteuid() }
}

/// FIRST THING IN `main`, before the log opens: the installed copy is never Photon, and the install verb is never Photon either.
/// Returns only in an ordinary Photon.
pub fn dispatch() {
    let Ok(exe) = std::env::current_exe().and_then(std::fs::canonicalize) else {
        return;
    };
    // The installed copy is known by where it is, which only root can make true; the name it was started under is the caller's word.
    if std::fs::canonicalize(helper()).is_ok_and(|h| h == exe) {
        std::process::exit(installed_main());
    }
    let args: Vec<OsString> = std::env::args_os().collect();
    // WHY `.get`: the arguments are whatever the starter typed, any count.
    if args.get(1).is_some_and(|a| a == "--root-install") {
        let code = match (args.get(2).and_then(|a| a.to_str()), args.get(3).and_then(|a| a.to_str())) {
            (Some(held), Some(uid)) => match install(held, uid) {
                Ok(()) => 0,
                Err(why) => {
                    eprintln!("photon: root was not installed: {}", why);
                    1
                }
            },
            _ => 2,
        };
        std::process::exit(code);
    }
}

/// The installed copy, started as `sudo` by a bridge shell (the user's id) or by the real sudo (root).
fn installed_main() -> i32 {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if euid() != 0 {
        // As the user: outside a bridge shell this is the real sudo and nothing more; inside one, the real sudo runs this copy as root with no password.
        let err = match std::env::var_os(SOCK_ENV) {
            Some(sock) => Command::new(SUDO).arg("-n").arg(helper()).arg(sock).args(&args).exec(),
            None => Command::new(SUDO).args(&args).exec(),
        };
        eprintln!("photon-root: {}: {}", SUDO, err);
        return 126;
    }
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        eprintln!("photon-root: nothing to run");
        return 2;
    };
    // Giving root up needs no grant: it takes privilege away and gives none.
    if first == "--remove" {
        return remove();
    }
    let command: Vec<OsString> = args.collect();
    if command.is_empty() {
        eprintln!("photon-root: nothing to run");
        return 2;
    }
    match take_grant(Path::new(&first)) {
        Ok(()) => {
            // The real sudo, now asked by root: its options, its environment rules and its own log line all hold for the command.
            let err = Command::new(SUDO).args(&command).exec();
            eprintln!("photon-root: {}: {}", SUDO, err);
            126
        }
        Err(why) => {
            eprintln!("photon-root: no root for this command: {}", why);
            1
        }
    }
}

/// Ask the resident Photon at `sock` for the grants of the rows now running, and take the first that holds.
/// Nothing the socket says is trusted: the chain must be the pinned fleet's and the grant signed by one of its unlocked devices for this host.
fn take_grant(sock: &Path) -> Result<(), String> {
    use fgtw::bridge::{self, RootHeld};
    let held = std::fs::read(held_path()).map_err(|e| format!("the pin could not be read: {}", e))?;
    let held = RootHeld::from_vsf_bytes(&held).map_err(|_| "the pin is not readable".to_string())?;
    // The control socket answers its own user only, so the helper connects as the user sudo says called it, then is root again.
    let uid: u32 = std::env::var("SUDO_UID").ok().and_then(|u| u.parse().ok()).ok_or("sudo did not say who called")?;
    // SAFETY: `seteuid` changes only this process's effective id; both results are checked.
    if unsafe { libc::seteuid(uid) } != 0 {
        return Err("could not act as the calling user".to_string());
    }
    let stream = std::os::unix::net::UnixStream::connect(sock);
    // SAFETY: as above; a helper that could not become root again must not go on.
    assert!(unsafe { libc::seteuid(0) } == 0, "photon-root could not return to root");
    let mut stream = stream.map_err(|_| "Photon is not running for this user".to_string())?;
    let wait = Some(std::time::Duration::from_secs(1 << 1));
    stream.set_read_timeout(wait).and_then(|_| stream.set_write_timeout(wait)).map_err(|e| e.to_string())?;
    let ask = bridge::root_ask().map_err(|_| "the request could not be built".to_string())?;
    stream.write_all(&ask).and_then(|_| stream.shutdown(std::net::Shutdown::Write)).map_err(|e| e.to_string())?;
    let mut answer = Vec::new();
    // WHY the cap: the answer is another process's bytes, read by root; a megabyte holds any chain and every running row's grant.
    stream.take(ANSWER_MAX).read_to_end(&mut answer).map_err(|e| e.to_string())?;
    if answer.is_empty() {
        return Err("root for remote commands is off in Photon, or nobody is attested".to_string());
    }
    let (chain, grants) = bridge::root_answered(&answer).map_err(|_| "Photon's answer is not readable".to_string())?;
    if grants.is_empty() {
        return Err("the row running now carries no grant (the device that sent it signs one when the command says sudo)".to_string());
    }
    let now = vsf::eagle_time_oscillations();
    let mut last = String::new();
    for grant in &grants {
        match bridge::root_take(&held, &chain, grant, now) {
            Ok((_, next)) => {
                let bytes = next.to_vsf_bytes().map_err(|_| "the pin could not be rebuilt".to_string())?;
                write_root_file(&held_path(), &bytes, 0o600).map_err(|e| format!("the pin could not be kept: {}", e))?;
                return Ok(());
            }
            Err(why) => last = format!("{:?}", why),
        }
    }
    Err(format!("no grant held: {}", last))
}

/// Write `bytes` beside `path` and rename over it, so a reader sees the old file or the new one.
fn write_root_file(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    let tmp = path.with_extension("new");
    // A leftover from a killed write is in the way of `create_new`; none is the common case.
    match std::fs::remove_file(&tmp) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
    f.write_all(bytes)?;
    // The mode again, past the umask.
    f.set_permissions(std::fs::Permissions::from_mode(mode))?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// THE INSTALL, run as root by the computer's own administrator prompt (`pkexec`, or macOS's dialog).
/// `held_hex` is the pin (an fgtw `RootHeld` document) and `uid_text` the granting user, both as text because a command line carries nothing else.
fn install(held_hex: &str, uid_text: &str) -> Result<(), String> {
    if euid() != 0 {
        return Err("not run as root".to_string());
    }
    let held = hex::decode(held_hex).map_err(|_| "the pin is not hex".to_string())?;
    fgtw::bridge::RootHeld::from_vsf_bytes(&held).map_err(|_| "the pin is not readable".to_string())?;
    let uid: u32 = uid_text.parse().map_err(|_| "the user id is not a number".to_string())?;
    let dir = Path::new(DIR);
    std::fs::create_dir_all(shell_dir()).map_err(|e| format!("{}: {}", DIR, e))?;
    // WHY every directory above is checked: the sudoers line names the helper by path, so anyone who can rename a directory on that path can put their own program there and have root with no password.
    let real = std::fs::canonicalize(dir).map_err(|e| e.to_string())?;
    for above in real.ancestors() {
        let m = std::fs::metadata(above).map_err(|e| format!("{}: {}", above.display(), e))?;
        if m.uid() != 0 || m.mode() & 0o022 != 0 {
            return Err(format!("{} is not root's alone to change", above.display()));
        }
    }
    for d in [dir.to_path_buf(), shell_dir()] {
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let program = std::fs::read(&exe).map_err(|e| format!("{}: {}", exe.display(), e))?;
    write_root_file(&helper(), &program, 0o755).map_err(|e| format!("the helper: {}", e))?;
    let link = shell_dir().join("sudo");
    match std::fs::remove_file(&link) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
        _ => {}
    }
    std::os::unix::fs::symlink(helper(), &link).map_err(|e| e.to_string())?;
    write_root_file(&held_path(), &held, 0o600).map_err(|e| format!("the pin: {}", e))?;
    // The rule is checked by visudo under a name sudo skips (it reads no file with a dot in its name), then renamed into place: a broken file in that directory locks sudo for everyone.
    let line = format!("#{} ALL=(root) NOPASSWD: {}\n", uid, helper().display());
    let staged = Path::new(SUDOERS).with_extension("new");
    write_root_file(&staged, line.as_bytes(), 0o440).map_err(|e| format!("the sudoers line: {}", e))?;
    let checked = Command::new("visudo").arg("-cf").arg(&staged).output().map_err(|e| format!("visudo: {}", e))?;
    if !checked.status.success() {
        // Left behind it would still be skipped by sudo for the dot in its name; a failure to remove it is told with the refusal.
        let left = std::fs::remove_file(&staged).err().map(|e| format!(" (and {} was left: {})", staged.display(), e)).unwrap_or_default();
        return Err(format!("visudo refused the sudoers line{}", left));
    }
    std::fs::rename(&staged, SUDOERS).map_err(|e| e.to_string())
}

/// Take all of it away again: the line first, so nothing can be run as root from the moment it is gone.
fn remove() -> i32 {
    let mut code = 0;
    for path in [PathBuf::from(SUDOERS), held_path(), shell_dir().join("sudo"), helper()] {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                eprintln!("photon-root: {}: {}", path.display(), e);
                code = 1;
            }
            _ => {}
        }
    }
    for dir in [shell_dir(), PathBuf::from(DIR)] {
        if let Err(e) = std::fs::remove_dir(&dir) {
            if e.kind() != std::io::ErrorKind::NotFound {
                eprintln!("photon-root: {}: {}", dir.display(), e);
                code = 1;
            }
        }
    }
    code
}

/// PHOTON'S SIDE, as the user: put the computer's administrator prompt in front of the person and install with `held` as the pin.
/// Blocks until the prompt is answered, so it is called off the thread that draws. `true` = installed.
pub fn request_install(held: &fgtw::bridge::RootHeld) -> bool {
    let (Ok(exe), Ok(held)) = (std::env::current_exe(), held.to_vsf_bytes()) else {
        return false;
    };
    let (held, uid) = (hex::encode(held), euid().to_string());
    #[cfg(target_os = "linux")]
    let ran = Command::new("pkexec").arg(&exe).arg("--root-install").arg(&held).arg(&uid).output();
    #[cfg(target_os = "macos")]
    let ran = {
        let Some(exe) = exe.to_str().filter(|p| !p.contains('"') && !p.contains('\\')) else {
            // WHY: the path is written into an AppleScript string, where a quote or a backslash would end it; no install location Photon ships to has either.
            crate::log("ROOT: this program's path cannot be written into the administrator prompt");
            return false;
        };
        let script = format!("do shell script (quoted form of \"{}\") & \" --root-install {} {}\" with administrator privileges", exe, held, uid);
        Command::new("osascript").arg("-e").arg(script).output()
    };
    match ran {
        Ok(out) if out.status.success() => true,
        Ok(out) => {
            crate::logf!("ROOT: the administrator prompt did not install it ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim());
            false
        }
        Err(e) => {
            crate::logf!("ROOT: the administrator prompt could not be shown: {}", e);
            false
        }
    }
}

/// PHOTON'S SIDE, as the user: have the helper remove itself. No prompt, because the sudoers line already lets this user run it.
pub fn request_remove() {
    if !helper().exists() {
        return;
    }
    match Command::new(SUDO).arg("-n").arg(helper()).arg("--remove").output() {
        Ok(out) if out.status.success() => crate::log("ROOT: the helper, its pin and its sudoers line are removed"),
        Ok(out) => crate::logf!("ROOT: the helper did not remove itself ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim()),
        Err(e) => crate::logf!("ROOT: sudo could not be run to remove the helper: {}", e),
    }
}
