# Live updates

How a running photon client moves itself to a newer version — hot on desktop (self-replace + re-exec, transparent across the swap), notification-gated on Android (the OS owns package installs).

Status: DESIGN. Nothing here is built yet — this captures the agreed flow so we build against it instead of re-deriving it verbally.

## Goal

Ship new versions to end users without them re-running an installer or hunting for an APK.
On desktop the swap is transparent: the app fetches a newer signed binary, verifies it, replaces itself on disk, and re-execs into the new version, landing on the same screen — the only thing a user notices is that it happened.
On Android the OS forbids an app silently replacing its own package, so the ceiling is a notification that routes to the system installer with one tap.

## The one invariant that matters: verify before exec

The update channel is a remote-code-execution channel pointed straight at every user's device — it is the single highest-value target in the whole system, so the signature check is not a feature, it is the entire security boundary.
Every fetched artefact (manifest and binary alike) is Ed25519-signed by the release key — the same key `photon-keygen` produces and that binaries already self-verify against on startup (`photon-signing-key`).
A binary is verified on disk with that existing self-verify path BEFORE it is ever executed; an artefact that does not verify is discarded and the current version keeps running untouched.

Two properties ride alongside the signature:

- **Stamp window.** The version integer IS the release stamp `t` — the moment the artefact was signed. The running build's own embedded stamp is the floor, and a fetched artefact is acceptable iff `floor < t ≤ now` (the client's validated clock). Below or at the floor is a replay/downgrade and is discarded permanently. Ahead of `now` is forward-dated and is simply *not yet* — nothing stored, nothing changed, the next poll re-evaluates — so a lagging clock delays an update rather than rejecting it, and no skew tolerance parameter exists. The floor advances only by exec'ing into the new build; it is never mutable stored state.
- **Provenance stays on the artefact.** The signature covers the whole binary, so a bit-flip in transit or on disk fails the check the same way tampering does — there is no path where a corrupt download runs.

Why the upper bound matters as much as the lower: because every accepted stamp was ≤ now at acceptance, the floor can never run ahead of real time.
Under monotonic-only, a single maliciously-signed build stamped far in the future installs once and then freezes the client forever — every legitimate release is below the poisoned floor (a version-ceiling bricking attack).
With the window, a far-future stamp can't be installed, so it can't poison the floor; freezing a client requires continuously re-signing fresher builds, which is live key compromise — a different problem (revocation, transparency log).

The cost is that the client clock enters the security boundary, and the system clock is disciplined by unauthenticated NTP — "your clock" is partly the network's clock.
Two clock attacks matter, one per direction: clock-back makes every fresh legitimate release look forward-dated (a silent freeze the upper bound itself introduces — the client refuses updates it successfully fetched and verified), and clock-forward combined with a stolen key gets a far-future stamp installed, poisoning the floor in a way that survives key rotation.
A locally dishonest clock is NOT in the threat model: forward-dated stamps only exist under key compromise, and update security protects the user from third parties, not the binary from its owner.

So the `now` in the stamp window is nunc consensus, not the system clock — folded in at the accept/defer decision point only (never a hard dependency of the app, never the poll cadence).
The economics: an update check already has the network (a manifest was just fetched), updates are rare so ~1s of `Mode::Fast` is free, and the comparison uses the conservative edge of the confidence interval (`t ≤ consensus_low`).
No consensus → defer, exactly like forward-dated — "not yet" is already the fail-safe outcome.
Staged version: system clock on the happy path, nunc invoked as tiebreaker only when the window check fails forward — consult the expensive honest clock exactly when someone claims time travel.
This requirement is universal: every platform, Android included — most users are Android users, and a system-clock fallback there would hand the majority platform exactly the freeze/poisoning attacks the consensus exists to close.
nunc is a dependency on every platform (un-gated 2026-07-12 — the old "ring needs the NDK" desktop-only gating was untested caution; ring cross-compiles fine under the NDK env the Android build already uses).

Later hardening (out of scope for v1, noted so it is not forgotten): reproducible builds plus a transparency log, so a maliciously-signed update targeting one user is publicly detectable rather than silent.

## The version manifest and where the binary comes from

A small VSF document, signed by the release key, published to FGTW/R2 next to the binaries.
It carries, per platform/arch: the release stamp (the ordered version integer), the artefact URL, and the artefact's expected hash.
The client polls it, and a manifest whose signature or stamp window fails is ignored exactly like a bad binary.
The manifest is the only thing the client trusts to learn "a newer version exists"; it never infers freshness from a filename or a directory listing.

For now the artefact URL points at a single dedicated signed executable hosted on fgtw.org (the same R2 the installers already serve from) — one canonical download per platform.
The eventual goal is swarm / BitTorrent-style peer distribution so releases spread without a central host (aligned with the peers-are-fgtw direction), but that is a ways off; the centralised fgtw.org executable is the v1 source and nothing in the verify-before-exec model changes when distribution later decentralises — the signature is what is trusted, not where the bytes came from.

## Settings → Updates

A dedicated Updates page in the settings nav rail:

- **Check for updates** — a manual poll-now button: hit the manifest immediately and, if a newer signed version exists, run the flow now rather than waiting for the automatic cadence. Always present on every platform.
- **Automatic updates** (desktop) — ON by default. The toggle to disable it exists for people who want manual control, and the fact that it defaults on is disclosed in the operating notes (see the terms/disclosures section below) — it is not a silent default.
- **Notify of updates** (Android) — ON by default. Android cannot auto-apply, so this governs whether the "a new version is available" notification appears at all.

## Desktop self-replace (Linux / macOS / Windows)

Desktop updates apply automatically by default — a user who wants manual control turns off "Automatic updates" in Settings → Updates, at which point only the "Check for updates" button (or a disabled auto-path) moves them forward.
That auto-by-default is a deliberate security posture (users on the current signed build, not stragglers on a known-vulnerable one) and is disclosed, not hidden.

1. **Check.** Poll the signed manifest. A newer, higher version → proceed; otherwise do nothing.
2. **Download + verify on disk.** Fetch the new signed binary to a temp path alongside the install location, confirm its hash matches the manifest, then run the Ed25519 self-verify against the file. Only a fully-verified binary advances; anything else is deleted and the running version is untouched.
3. **Atomic swap.**
   - *Unix (Linux/macOS):* `rename()` the verified new binary over the old path. `rename` is atomic, and the running process keeps executing from its already-open inode, so overwriting the path is safe — the old process finishes on the old image, the path now resolves to the new one.
   - *Windows:* the running `.exe` is locked and cannot be overwritten in place. Rename the running exe to a sibling `photon.old` (permitted even while running), write the verified new exe to the original path, and delete `photon.old` on the next launch.
4. **Re-exec.** Replace the running process with the new binary: `execv` on Unix (the process image is swapped in place, same PID), spawn-new-then-exit-old on Windows.
5. **Transparent because state is persisted.** Session roots (the tohu registers), contacts and conversation history (the vault), and presence all persist independently of the process, so the re-exec resumes on the same screen with the same identity — no re-login, no reload prompt.

### In-flight text

The one thing that does not survive a naive re-exec is text a user has typed into a box but not yet sent.
For a genuinely transparent swap, serialise the focused textbox's contents (and cursor/selection) across the exec — a tiny volatile hand-off, distinct from the durable vault — and restore it on the new process's first frame.
Without this the swap is "transparent aside from unsent typing"; with it there is no visible seam at all.

## Android

Android does not let an app overwrite its own installed package — replacing the APK goes thru the system package installer, by OS design.
Since Android 12 that installer has an unattended path: a `PackageInstaller` session committed with `USER_ACTION_NOT_REQUIRED` installs silently when the committing app is the installed app's installer of record, declares `UPDATE_PACKAGES_WITHOUT_USER_ACTION`, and the update asks for no new permissions.
Photon updating photon meets all three once photon has installed itself ONCE — so the first self-update after a sideload is the system confirm dialog (that tap makes photon its own installer of record), and every update after it is silent.
The automatic path (2026-10-06): with "Install updates automatically" on (the default), the signed-manifest poll finds a newer release, the APK is downloaded and hash-verified on an UNMETERED network only, and handed to the session; the install kills the process, the `MY_PACKAGE_REPLACED` receiver relaunches the connection service, and the new build opens the same-boot session capsule — nobody re-attests (only a REBOOT does that, by design).
A device mid-wave or mid-CLUTCH ceremony defers the install (a lost ceremony completion is an era split) and re-checks on a short cadence; a metered network defers the same way and leaves the standing "update available" band up for a manual tap.
Android 11 and older have no unattended path: there the session still ends in the system confirm dialog, which the result receiver raises; the explain-first order still holds for that tap.
The verify-before-anything invariant is unchanged — the client checks the APK's signature against the release key before staging it, and Android's own same-signing-key check sits under that.

## ferros

On a ferros device Photon is a kist: an installed app as the device checked and sealed it (ferros docs/KISTS.md), so the device, not the running Photon, moves it to a new version.

- **The capsule.** Every release deploy builds Photon for ferros from the frozen snapshot (ferros's std/photon, copied into the snapshot so it builds the frozen photon, on the ferros toolchain: nightly, the std fork in ferros forks/rust, the ferros target) and signs the flat image into a kist capsule with ferros-bridge, thru ferros's tools/photon-capsule.sh, which holds Photon's declaration (its wants, in slot order). The capsule is a complete VSF file signed by Photon's release key (owner, 2026-11-10: Photon is a commons project, so its kist carries the key that signs its manifest and binaries), so its developer key (`ke`) is `AUTHOR_PUBKEY` and it carries every release egg (Ed25519, Falcon-512, SPHINCS+; fgtw::release), its provenance (`hp`) is its content hash like any VSF file, and its `kist` section's `option` (32 bytes) is Photon's kist option, minted 2026-11-08 and never changed: the kist's identity across versions, which keeps each person's answers and Photon's vault domain over an update. Before the manifest may name it, the deploy checks it with `photon-manifest --check-capsule`: every release egg, the content hash, the option. A missing ferros toolchain fails the deploy at its start, as any other platform's would.
- **Where it lives.** At kists.fgtw.org, not beside the other platforms (owner 2026-11-24: "Photon and possibly some other system apps will be hosted at kists.fgtw.org since Photon is not mine"): the `kists` bucket at `capsules/<blake3>.vsf`, keyed by its blake3 as every capsule there is (ferros docs/KIST-DISTRIBUTION.md), with its signed entry beside it at `capsules/<blake3>.entry.vsf` (written by photon-capsule.sh `--entry` with the same key). Once everything is live the deploy appends that entry to the kists directory (`kistcat publish`, `http://kists.fgtw.org/append`), which is what makes ferros devices offer the update; a refusal there leaves the release public and says so at the end, with the command that sends it again. The deploy needs ferros forge 7376db93 or later for both. Releases up to v156 kept it in `photon/v<n>/photon-messenger-ferros-arm64-release.vsf`. The release manifest carries a row for it, platform `ferros`, arch `arm64`, with its blake3, size, version and commit like every other row, its url plain `http://` (a ferros device has no TLS; the host serves plain HTTP without a redirect). Integrity never rests on the transport: the manifest is signed, the row carries the capsule's blake3, and the capsule carries its own signature.
- **How a ferros device will check for it.** Read `http://brobdingnagian.holdmyoscilloscope.com/photon/manifest.release.vsf` (the path from the one identity flag-day release on; `manifest-release.vsf` is the Falcon-signed copy Photons before it read, frozen at that release once the release key signs with the Spirix egg) and verify it against the release key (the same gate as every client, the same stamp window); take the `ferros`/`arm64` row; compare its hash with the capsule hash of the installed Photon kist (its `capsule` in the person's kist list); if they differ, fetch the url, check its blake3 against the row, then check the capsule's signature and that its developer key and option are the installed kist's (a capsule under another key or option is another kist and is refused as an update); then store it in the vault under its blake3 and point the kist at it, every answer kept. The person's other devices then fetch it by that hash from their fleet, not from the host.
- **Not built yet on the device side.** Today a ferros device gets Photon only from `tools/photon-kist.sh` over the bridge in development. The device's manifest check, its fetch and the swap of the kist's capsule are still to build (ferros side); the deploy already publishes what they will read.

## Gating (when the swap is allowed to happen)

The swap must never yank the app out from under someone mid-action, so it is gated on the user being idle: not typing, not mid-conversation, not mid-CLUTCH ceremony.
When a swap has happened, surface it event-shown (a small "updated to vN" note cleared on the next interaction), never on a timer — consistent with the no-time-based-UI rule.
The exact idle definition and whether to offer a manual "update now" affordance are open questions below; v1 can start conservative (only swap from an idle Ready screen) and loosen later.

## What exists today vs. what to build

Exists and is reused:
- Ed25519 binary signing (`photon-keygen`) and startup self-verify — the verification primitive.
- R2 distribution + the FGTW/VSF signed-document machinery — the manifest transport.
- Durable session + vault persistence — what makes the re-exec transparent.

BUILT (as of 2026-07-16):
- The signed version manifest format (one VSF section per artefact) + the publish steps (deploy.sh, scripts/release/publish/dev-*.sh, pinned-stamp + flock-serialized as of 58bf7ed). Version discipline (2026-07-17): **patch 0 is the release marker and NOTHING else ever wears it** — deploy.sh ships .0 then immediately opens the dev line at .1, and dev publishes are publish-current-then-bump (ship the tree's version, then pre-bump for the next), so tuple equality alone answers "already on" and a dev build can never masquerade as the release.
- The manual flow: Updates page auto-checks both channels on open, two channel buttons (any-difference install — explicit channel hop, downgrade by user intent), desktop swap (Unix rename / Windows `.old` dance) + re-exec, Android download → system installer.
- The AUTOMATIC path: jittered ~6–8h release-channel poll (`drive_auto_update`), gated by the fleet-synced `updates.auto` toggle (Updates page, default ON). Tuple-forward only, then the stamp window — any build that finds a newer RELEASE installs it: desktop self-applies + re-execs, Android stages the APK for the installer session (idle and unmetered only, a standing band while it waits). That includes DEV builds (Nick 2026-10-14: "if a release comes out that's newer and they have auto-update checked, update it! If a newer dev comes out, don't auto."): a dev build's only automatic move is forward onto release; the dev channel is never polled, so a newer dev is always a manual install.
- **Stamp window as built — reconciled to the counter version scheme** (the "version integer IS the stamp" line above predates major.minor.patch): `t` = the signed manifest header's creation stamp (eagle e6, inside the signature), the floor = `PHOTON_BUILD_STAMP` (eagle time at build, compiled in by build.rs — advances only by exec'ing into a newer build). Accept iff `floor < t ≤ now`; forward-only ordering rides the version tuple.
- **`now` staged, not always-nunc**: system eagle time on the happy path; the nunc consensus verdict (conservative edge, `offset − confidence`) is consulted exactly when the window fails forward, and a missing verdict spawns a consensus query + defers — the doc's "no system-clock fallback anywhere" tightened to "nunc arbitrates every forward failure", which keeps nunc off the hot path while forward-dated stamps still can't slip in.

BUILT (2026-11-19): the release notice travels peer to peer (network/peer_release.rs, ui/photon_app/peer_release.rs).
- **What travels:** the signed release manifest itself, byte for byte as the deploy published it, inside a device-signed `release_tell` frame (a binary blob, `v'b'`). The envelope only names who handed it; the receiver trusts the manifest's own eggs.
- **How it is checked:** the receiver verifies it alone, exactly as its own poll would (every release egg against the pinned release key, release rows), and refuses one stamped ahead of its clock: held, a forward-dated stamp would outrank every honest release and stop them travelling. Only a verified manifest is held, and only the held manifest is ever passed on.
- **Which edges carry it:** every sealed pong tail claims the newest manifest the device holds (`rel`: its signed stamp, or no value for "holds none"; absent from an older build, which is never sent the frame). A device whose pong claims less than we hold is handed ours, so a peer coming online is brought up to date by its first pong; when we come to hold a newer one (our own poll, the Updates page's check, or a peer's hand-over), every online device that claimed less is handed it at once, our own siblings (fleet and alias) first, then our friends' devices.
- **Once per link:** a device is handed a given manifest once at a given claim, a giver is never handed back what it gave, and a device that went offline is a fresh link when it returns (it may have restarted holding nothing).
- **What it makes due:** a peer's manifest that offers this build a newer version runs the update check with the manifest in hand (tuple-forward only, the stamp window, nunc on a forward failure), and the install path then fetches the binary from the host as before.
- **The hub stays as the fallback, fixed:** the hub subscription starts on every sign-in (a local resume, a PhotonKeys open, an online attest), logs its connect, its first failed attempt and its drop once per edge. A connect does not poll the host: a notice missed while the subscription was down reaches the device from its peers.

Still to build:
- In-flight textbox hand-off across the exec.
- The Android platform NOTIFICATION (today it's the in-app toast) → `REQUEST_INSTALL_PACKAGES` → system-installer path.
- Idle gating + the event-shown "updated" note.
- Rollback (`.prev` auto-revert after N failed starts).
- Peers carry the binaries (below).

## Peers carry the binaries (design, not built)

The owner, 2026-11-19: "I don't want to host this, I want nodes to share the new version among themselves."
The manifest already travels peer to peer; the artefacts it names are the next step, and nothing in the trust model changes, because the signature and the hash are what is trusted, never where the bytes came from.

- **What a peer serves:** a device that installed a release keeps the verified artefact it installed from (the desktop binary, the APK) beside the install, and the artefacts for other platforms only when a sibling asked it to fetch them. Each is named by the BLAKE3 its manifest row carries.
- **How it travels:** the existing attachment transfer (attach_have / attach_blob / attach_chunks over PT, the relay pipe as its fallback), asked for by the row's hash. A device that learns of a newer release asks the peer that handed it the manifest first, then its other siblings, then its friends' devices, the same order the manifest travelled in.
- **How it is checked:** exactly as a download from the host is: the bytes must hash to the signed row's BLAKE3, and a desktop binary must also pass its appended release signature on disk before it is ever executed. A chunk that fails its hash is dropped and asked of another peer.
- **The last rung:** the host (R2 behind fgtw.org) is asked only when no peer holding the hash answers, the edge every other peers-first path uses (memory: bootstrap is the last resort).
- **Open:** whether a device keeps artefacts for platforms it does not run (a desktop serving a sibling phone's APK), and how much disk that may take, are owner decisions; so is whether a ferros kist capsule rides the same path (its device, not Photon, installs it).

## Decided

- **Stamp window:** version = release stamp; accept iff `floor < t ≤ now`. No downgrades, no forward-dated stamps — forward-dated means "not yet", re-evaluated on the next poll, with no skew tolerance parameter.
- **`now` = nunc consensus** at the accept/defer decision, on EVERY platform — no system-clock fallback anywhere (conservative edge of the confidence interval). No consensus → defer, same as forward-dated. nunc-on-Android un-gated 2026-07-12.
- **Manual affordance:** yes — a "Check for updates" button on the Settings → Updates page, every platform.
- **Desktop default:** automatic updates ON by default, with an opt-out toggle (disclosed in the operating notes).
- **Android default:** "notify of updates" ON by default; the notification explains, then requests `REQUEST_INSTALL_PACKAGES`, then hands off to the system installer.
- **v1 source:** one dedicated signed executable per platform on fgtw.org; swarm/BitTorrent distribution is a later evolution that does not change the trust model.

## Open questions

- **Poll cadence / trigger.** Startup only, a periodic check, or push (an FGTW event when a release lands, riding the existing WebSocket hub)? Push is cheapest on battery and fastest to roll out, but startup-plus-periodic is simplest to build first. The manual "Check for updates" button exists regardless.
- **Rollback.** If a new version crashes on launch, do we keep the previous binary (the Windows `.old`, a Unix `.prev`) and auto-revert after N failed starts? Worth it for a self-updating app; scope for v1 TBD.
- **Idle definition.** Exactly which states count as "safe to swap" — Ready-and-untouched-for-a-bit, or a broader rule.

## Roadmap: the release key (security audit NET-11 and UPW-007, decided 2026-11-03)

Every client trusts exactly one compiled-in release public key, and the matching private key is one file that has lived in a cloud-synced folder with the default file mode, found by the signing tools thru a ladder of paths.
A copy of that file signs a manifest and a binary that every client installs with full trust on its next check, and nothing in the client can retire the key; the only recourse is a reinstall from the website for every user.
Two things fix that, and neither is scheduled rotation (no expiry, no key-change messages, no ceremony in normal operation):

- **Cold storage, now.** The key leaves the synced folder for one fixed location, mode 0600, and the signing tools accept only that location (the path ladder goes); between releases it is not on a machine that is online.
- **A second cold key, at the next flag day.** Clients carry a second public key that is never used; a release signed by it is accepted and makes clients stop trusting the first.
  A stolen first key cannot forge that handover, because it cannot sign for a key it does not hold; the door is installed before the fire and walked thru at most once.
  **Built 2026-12-23, in the one identity flag-day release.** The second key's public bundle is pinned in `fgtw::release` (`RELEASE_SECOND_ED25519`, Spirix lattice scheme only, every egg required), made by `photon-keygen --second`.
  A client checks every manifest (its own poll and one a peer hands it) and every downloaded binary thru `network/updates.rs verify_release_remembered`: either key is taken, and the first document the second key signs sets the device-scope flag `flags/release_first_key_retired`, after which the first key is refused there.
  A binary's check of ITSELF takes either key and remembers nothing, so a Photon signed by the first key still starts between taking the handover release and installing it.
  The handover is: set `PHOTON_SIGNING_KEY` to the second key and publish one release (after `RELEASE_SIGNS_SPIRIX`, since the second key has no Falcon-512 pin); the commit after it drops the first key's pins and puts the second key in the installers.
  What it does not cover: a device whose vault is wiped forgets the handover until it updates to a build without the first pin, the fgtw.org worker takes either key until it is redeployed without the first, and Android's own package signature is a different key with the platform's rules.

The first install closes its own gap in the same pass: the installer verifies the downloaded binary's appended signature itself (the public key inlined in the installer text, checked with openssl) before the binary ever runs, instead of asking the binary to vouch for itself, and the launcher shim's hash is listed in the signed manifest so the installer checks it too.
The Windows script already embeds the binary's hash and is the shape to match.
