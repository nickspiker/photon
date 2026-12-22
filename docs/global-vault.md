# The global vault — one store for all TOKEN apps

One vault per identity per device, shared by every TOKEN app, with entries addressed by domain-scoped keys — replacing the per-app vault files.

Status (2026-12-01): partly built under other names, partly overtaken; see "Where it stands" at the end. The cross-app half (shared attest and session) moved to `docs/one-identity.md`; what stays here is the container, its addressing, per-domain separation and the settings model.

## Why

The stack already converged on this shape without naming it.
Vault addressing is de-stringing to `blake3(domain, scope)` (the storage-layering work), which means the *entry key* carries the app separation — at which point the `app_id` baked into each vault *filename* (`tohu::vault_path_name`) is redundant.
One identity → one data home: device-add, backup, and fleet sync move one thing instead of N per-app files, and cross-app user state (settings, theme, preferences) gets a natural home instead of each app inventing its own sidecar.

Timing: this is the cheapest it will ever be.
The vault has a handful of users, the keyring re-attest path makes migration nearly free, and the domain/scope de-stringing is mid-flight — the global container is a redirect of in-progress work, not a rework.

## Not the capsule, not custodes

Three objects keep getting conflated; the distinction is load-bearing, so once and for all:

| | Contents | Key | Survives | Syncs | Who holds it |
|---|---|---|---|---|---|
| **Session capsule** | the 96-byte roots (`identity_seed ‖ vault_seed ‖ handle_proof`) | boot-locked *wairua* (`spaghettify(boot_id …)`) | app restart / same-boot reinstall; **dies at reboot by design** | **never** — a synced capsule is dead ciphertext elsewhere, which is the security model working | this device only |
| **Vault** (this doc) | the actual data — contacts, chain state, settings, history | vault anchor key (`handle_seed ‖ device_secret`) | durable | **fleet** — the whole point of device-sync | your devices |
| **Custodes** | recovery-secret-wrapped identity material | recovery secret (never on any device) | durable | **opted-in custodians** (friends) | people you chose |

The rule that generates the table: **sync-worthiness equals non-derivability.**
The capsule's contents re-derive from the typed handle (never worth syncing); the vault's contents derive from nothing (always worth syncing); custodes bridges the lost-everything gap (syncs only to chosen humans).
Capsule = keys, vault = data — merging them either breaks the power-rail boundary or makes your data die weekly.

## Naming

One vault file per identity per device, name derived — the existing `tohu::vault_path_name(app_id, handle_seed, device_secret)` with the `app_id` fixed to a single stack-wide constant instead of per-app.
Deriving from `handle_seed ‖ device_secret` keeps filename opacity (probing whether a handle has used a device requires the device's secret) and makes multi-identity-per-device separation automatic: a shared tablet gets one vault per handle, and the attest-press fast path below opens the right one the moment the handle is typed.
A literal `vault.vsf` would lose both properties for no gain — nothing needs to locate the file without already holding the inputs.

## Addressing

Entries are addressed `blake3(scope ‖ domain-tag)` — the existing `vault_key(domain, scope)` idiom, with the identity seed as the scope for identity-wide entries.
The canonical example, user settings: `blake3(identity_seed ‖ VSF::a("settings"))`.
Domain tags are VSF `a` (ASCII) values, so the address derivation is spec-typed rather than bare string concatenation.
Per-app entries use the same idiom with an app domain in the tag; the address layout is flat — no tree, no path strings — exactly what the de-stringing work already established.

An address being derivable is harmless by construction: the address is only the lookup key.
Contents are sealed under the device-bound vault anchor key (`handle_seed` + `device_secret`), so someone who knows a handle can compute where an entry would live but can never read it.

## The attest-press fast path

Everything local is cheap; only the handle proof is expensive.
`identity_seed` is `handle_to_hash` (microseconds), the vault anchor key is one BLAKE3 over `handle_seed ‖ device_secret` (microseconds) — the ~1s memory-hard `handle_proof` is the ONLY slow step, and it is network-facing, not storage-facing.

So the moment the user presses attest:

1. Derive `identity_seed` from the typed handle — instant.
2. Derive the vault key, look up `blake3(identity_seed ‖ a"settings")` — instant.
3. **Pass** (entry decrypts): apply theme and preferences immediately; the app dresses itself in this identity's colours while the proof grinds. **Fail** (absent / undecryptable): defaults.
4. Only then does the handle proof spin up and the network attest proceed.

The pass/fail doubles as a free local "have I been here before" probe: a decrypting settings entry means this identity has used this device, with no network round-trip and no proof paid.
In-session, settings changes apply in RAM immediately and persist to the entry behind the interaction — vault storage never gates on-the-fly changes.

## Settings: per-device maps + link-to-global

Settings are NOT split into hardcoded "synced" vs "device-local" categories — that taxonomy is wrong.
Every setting is per-device, and each setting carries a per-device **link bit** choosing where its value comes from:

- **Linked** (to the global): the device follows the fleet-wide global value for that key, and adjusting the setting from ANY linked device writes the global — the change propagates to every device that has the key linked.
- **Unlinked**: the knob is set locally on this device; the global stops applying to it until the user re-links.

**Every setting is born linked** — the default is always "go with the fleet"; unlinking is the explicit per-device act for the knob that genuinely differs on this machine (display calibration being the obvious customer).
The canonical example — and what surfaced this whole design — is the Automatic-updates checkbox from `docs/updates.md`: it is just a settings key like any other, born linked, so flipping it flips the fleet, and a device you want on manual updates gets that key unlinked.
**Groups come later**: an intermediate layer between device and global (link-to-group), same resolution logic — the link becomes a target (local / group / global) rather than a bit; design the schema so that's an extension, not a rework.
(**Lock** — preventing adjustment, as distinct from linking — is a separate future concept and deliberately absent from this schema.)

Data model (rides the existing fstate transport, same as the roster):

- **Global layer** — one fleet-wide map `{key → (value, updated, tombstone)}`, merged last-writer-wins per key on the eagle-time stamp (exactly the `RosterEntry` merge shape).
- **Per-device layer** — one map per device `{key → (value, updated, linked)}`, authored ONLY by that device.
  Single-writer means no merge conflicts are possible within a device's map — a sibling just adopts the copy with the newest stamp.
- **Effective value** on device D for key k: `linked ? global[k] (falling back to local if the global is absent) : device[D][k]`.

Every device's map syncs fleet-wide, so any device can SEE every sibling's settings — which is also what feeds the Fleet management page (view a sibling's config from wherever you are; remote *editing* of another device's map waits for groups).
The sync payload is the global map plus the N device maps in photon's fstate slot, sealed under the fleet key, bumped and pulled exactly like the roster.

### Fleet page orbs (per-device avatars)

Each device row on the Fleet page gets an orb the user can set per device, drawn with the online/offline ring the contact rows already use (`is_online` on the sibling contact; the self row is always online).
**One image object (owner 2026-12-01): an avatar, a device orb and an app icon are ALL the same thing**, the 256×256 AV1 image in VSF (`g2t`, rgba, usually 8 bits per channel, 16 allowed), black past the circle plus 3 px, resampled from the 256 square at the destination and never rendered at another size (the avatar rule of 2026-11-17).
It lives in the vault like every avatar; what rides fleet state is its reference (the image's hash), never pixels, so the orb keys stay small and the picture itself replicates as a blob like a friend's picture does.
Placement in the schema: device orb references live in the **global layer** keyed by device (`device.orb.<pubkey>`), NOT in the device's own map, because you set a device's orb from whatever device you are holding and the per-device maps are single-writer; any device writes any orb key and LWW merges concurrent edits like every other global key.
Photon's own icon is the same object (`assets/icon.vsf`, the kist icon): the files the operating systems want for launchers, taskbars and the download page (PNG, ICO, ICNS, sRGB 8-bit, no HDR) are exports of that master made at release time, never encoded by the app; whether the in-app tray and window orbs read the master with one conversion to the OS's SDR at the boundary (`to_sdr_visible`, as the unread orb already does) or keep reading the exported PNG is a wash, since both are the same pixels.

## What stays outside the vault

Almost nothing — a deliberately thin plain layer for knobs needed before any handle exists:

- `main.rs`-time dev knobs (the log hex-elision head/tail load before any identity is possible).
- Arguably device update policy on a never-attested machine — tho compiled defaults ("auto-update on") cover that until a handle shows up, at which point the identity's own settings take over.

The old framing ("identity-scoped → vault, device-scoped-pre-identity → plain file") survives, but the fast path shrinks the plain file to a stub: hand-editable dev knobs, nothing a user touches thru UI.

## Per-domain separation inside the container (owner 2026-12-01)

One file does not mean one key, and one identity does not mean one consent.
**The rule: an app opens its own domains and nothing else without the owner's consent.** Opsin on ferros gets Opsin's settings and Opsin's data; it does not see Photon's messages, keys or contacts, and it does not see the shared `user` domain (theme, language, base, name) until the owner grants it, once, on the device.
Today kete derives the per-entry key from the entry address, the vault seed and the device secret (`derive_addr_key`), which is the same material for every domain: any process holding the session can open every entry, so the separation is by address only, not by key.
What has to happen:

- A **domain key** per domain, derived from the vault root and the domain tag, with the chip-held salt of the 2026-11-24 decision folded in, so a domain's entries are unreadable without that domain's key even to a process that holds the session.
- The holder of the identity (the OS on ferros; the shared tohu session on desktop) **mints domain keys on request**: an app's own domains unconditionally, any other domain only against a recorded grant. The grant is a signed record in the identity's space, revocable, and shown on the About page's "attached" list (`docs/one-identity.md`).
- The shared `user` domain (settings every app may read: theme, language, base, display name) is a domain like the others, granted by default to every app the owner has attached and revocable per app.
- Photon's own entries are re-keyed per domain in one dated conversion of the existing vaults, together with the key root (CSTV-02) and the salt, since all three change the entry key once.

Domain tags are VSF `a` (ASCII) values, so the address and the key derivation are both spec-typed rather than bare string concatenation.
This is what makes "same user installed it" never mean "it can read your messages", the day TOKEN apps are not all written by one person, and on ferros it is the day Opsin ships.

## Platform reality: the API is global, the file is not

**Desktop:** genuinely one file.
Keep the filename derived (`vault_path_name` minus the app_id) rather than a literal `vault.vsf` — that preserves filename opacity (can't probe whether a device has a TOKEN vault) and multi-identity-per-device separation for free.

**Android:** the app sandbox makes a literally-shared file impossible — app-private storage is per-app by OS design, and the calendar APK cannot read photon's files, period.
So on Android the global vault is per-app replicas converging thru the fleet (the fstate sync machinery that already exists), with a content provider as a possible same-signer local optimisation later.
Which is the real lesson: **"global vault" is a kete API contract, not a shared path.** Desktop implements it as one file; Android implements it as fleet-synced replicas; callers cannot tell.

## The one hard problem: concurrency

Two stack apps running simultaneously on desktop means two processes writing one file — today's per-app files never contend, so this is genuinely new work.
The photon log already does flock-guarded trims (the pattern exists); a proper multi-writer store needs a real story: advisory lock + retry, or single-writer-per-record riding manifestus's dual rings.
This is the engineering cost of the whole design and should be prototyped first, before any migration.

## Sidebar: the VSF editor

A general VSF editor is wanted eventually (hand-editing spec'd files without hex).
It slots into toka (the wasm VSF inspector already deployed on fgtw.org) as view→edit, not a new tool.
Parked; noted here so it stops being re-derived.

## Where it stands (2026-12-01), and what is left

Built, under other names:

- Addressing: `blake3(app ‖ domain ‖ scope)` thru kete `derive_scoped_addr` and photon's `vault_key` (about ninety call sites).
- The container: one device vault per device (kete, `device_vault_path_name`), identities inside it by scope, with the census; this replaced the per-identity vault files. It is still Photon's (app id `photon`), not stack-wide.
- Settings: the global layer plus single-writer per-device maps with the link bit, in `fgtw::fstate`, resolved by Photon's `linked` check, riding the fstate push and pull between every device.
- Android replicas converge thru fstate for settings.

Not built:

1. Per-domain keys: STAGE 1 BUILT 2026-12-01. kete derives the domain key once for everyone (`derive_domain_key(domain, root, salt)`) and takes it as opaque bytes (`set_domain_key`); the per-entry key is `derive_domain_addr_key(app, domain key, addr, device secret)`; reads fall back to the v0 key behind a dated pin (MIGRATION-EXPIRES 2027-03-01) and `convert_to_domain_keys` re-seals every value in place, each as one atomic librarian op, off the UI thread after attest, marked done in the device scope. Photon's root is the CSTV-02 stretch (`storage::vault_key_root`, ihi::handle_proof over a derivation of the identity seed, about a second once, carried in the capsule's `vault_seed` slot); the salt is the chip's where a chip answers (tohu `device::chip_salt`, 2026-12-02: Linux an owner-defined NV index of 32 chip-random bytes; Windows the hash of a Platform Crypto Provider RSA key's deterministic PKCS#1 signature over a fixed label, since TBS blocks NV_DefineSpace to a user process; both verified in the field), else 32 random bytes in the vault's device scope; a device-scope salt beside a chip that now answers re-seals once more thru kete's prior domain key and is then deleted; the shred (`retire_and_discard_device_vault`) destroys the chip's salt first. A converted vault (its `vault/domain_keys` mark present) with no readable salt, the chip gone quiet after the device-scope salt was deleted, REFUSES to open with the red storage banner rather than mint a salt that opens nothing (2026-12-02: a minted salt let the contact loaders write an empty index over the sealed one); the mark is written only once every value opened. The Linux NV salt is one per MACHINE (every OS account's Photon shares it, and one account's shred ends them all); the Windows PCP key is per user. NOT YET: macOS (Secure Enclave ECDH or wrap) and Android (a StrongBox key) chip salts, the shared `user` domain, grants, and on ferros the identity service minting the key instead of Photon deriving it. THE CHIP KEEPS THE SALT TWICE (owner, 2026-12-22; built the same day, never yet run on a device): a second NV index on Linux holds the same 32 bytes, and a second Platform Crypto Provider key on Windows unlocks the salt thru a 32-byte wrap, so one damaged slot leaves the vault readable and is made again from the other at the next open (tohu `device::chip_salt_kept`). The vault's device scope keeps the salt's mark and the wraps (`vault/salt_mark`, `vault/salt_wrap_first`, `vault/salt_wrap_second`); with a mark kept and neither copy matching it the open refuses and nothing is minted. A chip clear takes both copies, and the shred destroys both.
2. The concurrency story: two processes on one vault. kete has no lock-and-retry or ring-arbitrated writer; only Photon opens the vault today. Prototype before any second app does.
3. The attest-press fast path: theme and preferences applied from the `user` domain before the handle proof spins up.
4. Device orbs on the Fleet page as the one 256 image object, referenced from the global layer.
5. The OS-facing icon files regenerated from `assets/icon.vsf` by the release scripts, so the master is the one source (today the PNGs were made separately).
6. Android replicas for domains other than settings.
7. The VSF editor in toka (parked).
