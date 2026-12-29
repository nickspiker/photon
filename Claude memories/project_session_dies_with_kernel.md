---
name: project_session_dies_with_kernel
description: DOCTRINE 2026-12-03 — the session capsule dies when the kernel dies and only then; hibernate/sleep/Fast Startup keep it; Windows breaks the rule today (raw bytes in %TEMP%) and gets a volatile registry boot secret + sealed capsule
metadata:
  type: project
---

**Rule (Nick 2026-12-03, docs/one-identity.md "Decisions"):** the session dies when the kernel dies, and only then. Restart, power loss, crash, true shutdown end it; hibernate, sleep and a Fast Startup "shut down" keep it, on every platform. The person's intent in hibernating is to find things as they were; the boot lock exists against a device picked up powered off; the hibernate file is the disk encryption's to protect.

**Why:** Brittany's Windows log (2026-12-03) attested itself after a reboot with the unattended toggle off. tohu has no Windows boot secret: `session()` falls to the desktop path, the raw 96 bytes in `%TEMP%\tohu-<USERNAME>\session`, which nothing clears at reboot. Linux (XDG runtime tmpfs + boot_id), macOS (kern.bootsessionuuid capsule) and Android (kernel boot_id from Kotlin) already obey the rule.

**BUILT 2026-12-03 (tohu `winboot`, unshipped; field test = a Restart on the Windows box: handle screen with the toggle off, resume with it on).** The design: a per-boot secret in a volatile registry key (`HKCU\Software\Photon\boot`, REG_OPTION_VOLATILE, 32 random bytes, made by the first launch after boot) handed to tohu as the boot secret, the sealed Local capsule tier under %LOCALAPPDATA%, and a one-time read of the %TEMP% bytes re-sealed into it (dated pin). Never derive the boot secret from uptime (drifts, guessable) or DPAPI (survives reboot). "Log out on resume" is an opt-in beside the unattended toggle, never the default. Related: [[project_unattended_reboot]], [[project_one_identity]], docs/android-session-persistence.md.

**Android trap (2026-10-21, folded from the closed session-capsule incident):** `Settings.Global.BOOT_COUNT` is NOT per power cycle (a framework restart bumps it while the kernel keeps running), so the boot secret reads `/proc/sys/kernel/random/boot_id` first and the count only where SELinux blocks it (some Samsung ROMs, where the soft-restart weakness remains). A recurring "not attested after restart" on one ROM: check the boot secret source first. Design: docs/android-session-persistence.md.
