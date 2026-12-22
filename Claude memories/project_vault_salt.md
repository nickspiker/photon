---
name: project_vault_salt
description: "Owner-approved 2026-11-24 kete format change: a chip-held vault salt in every identity-scope key, so shred/unbind = destroy the salt, never file deletes; NOT built yet"
metadata:
  node_type: memory
  type: project
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2026-11-24T19:55:33.640Z
---

**Decision (owner, 2026-11-24, relayed by ferros; "No? The TPM holds the salt", then "Yup"):** shred and unbind destroy keys, never files ("Sand on a beach my friend"; "if it does not get my consent from my other devices or a correct handle entry, nothing gets wiped").
- Identity-scope key = derive(addr ‖ vault_seed ‖ device_secret ‖ salt); today kete has no salt, so a keys-only shred is only a lock (handle + this hardware reopens everything).
- The salt lives in the security chip, never the disk:
  - TPM 2.0 (Windows, Linux): 32 random bytes in an NV index, read at attest; shred/unbind overwrite or undefine it.
  - Android StrongBox (rollback-resistant) and macOS Secure Enclave: no stored bytes come back, so salt = chip HMAC(non-exportable key, fixed label); shred/unbind delete the key.
  - No chip: the salt in the vault's device scope, accepting the flash leftover.
- The device root stays unsalted ([[feedback_device_root_never_salted]]); the salt is separate.
- Lands with CSTV-02's key root ([[project_vault_seed_stretch]]: kete `set_key_root`), with a dated conversion for existing vaults ([[feedback_pins_are_dated]]).
- No new on-disk location, no TRIM or hole punch.

**Why:** destruction must be one small key operation, and a salt on flash can survive in an unerased page; the chip's copy dies for real.

**How to apply:** plan kete + Photon after v157 and send the design to ferros for review. Until it lands, Photon's shred stays as it is (deletes files). Also queued from fgtw af8349a: drop the pre-attest Wipe (+ its clear_log), rotate the fleet key on FlowDone::Approved Ok, record the owner's three quotes in docs/settings-panel.md, keep the v0 contacts-backup blob sweep.

**2026-12-01:** the "no chip" branch is BUILT (32 random bytes at device key `vault/salt`, folded into the domain key, see [[project_vault_domain_separation]]). Chip forms still open; note for Windows: a user process cannot define a TPM NV index (owner auth is Windows's), so the Windows salt must be a deletable TPM-backed key thru the Platform Crypto Provider (deterministic RSA signature over a label); macOS: Secure Enclave ECDH against a fixed point or a wrap (ECDSA is not deterministic); Android: a deletable StrongBox key. ferros: the kernel's device secret, handed to no process.

**NV PROBE 2026-12-02 (tohu 5c9b…/5c413a4):** tohu `device::{tpm_nv_define, tpm_nv_write, tpm_nv_read, tpm_nv_undefine, tpm_random, tpm_nv_probe, NV_PROBE_INDEX 0x01500001}` + bin `tpm-nv-probe` (also cross-built for Windows at photon target/sl/tpm-nv-probe.exe). VERIFIED on the Linux AMD fTPM as the tss user: define, write, read back, undefine all ok under the storage hierarchy with empty auth (0x28b = handle absent, the expected answer before define and after undefine). Windows verdict pending the owner running the exe. If it passes, the salt = 32 chip-random bytes in an owner-defined NV index on both, shred = NV_UndefineSpace.

**2026-12-02 Windows verdict + PCP BUILT (tohu a39e9fb):** the NV probe on Nick's Windows box answered 0x80280400 = TBS_E_COMMAND_BLOCKED on UndefineSpace/DefineSpace (TBS blocks the NV define/undefine commands to a user process; GetRandom passes), so Windows cannot hold NV bytes. Built the Platform Crypto Provider path: `tohu::device::chip_salt()`/`chip_salt_destroy()` (Linux = NV index 0x01500B5A via `tpm::nv_salt`; Windows = `pcp::pcp_salt(SALT_KEY "tohu.vault-salt.v0")`: ncrypt.dll by LoadLibrary, RSA-2048 signing-only persisted key per user, PKCS#1 v1.5 (deterministic) signature over blake3("tohu.vault-salt.v0:label") with SHA256 DigestInfo, salt = blake3(signature); destroy = NCryptDeleteKey). Probe bin `tpm-salt-probe` (NV + PCP sections; probe key "tohu.vault-salt.probe", never the salt's) cross-built at photon target/sl/tpm-salt-probe.exe; PCP verdict on Windows PENDING. NEXT after the verdict: Photon moves from the device-scope salt to chip_salt with a one-time re-seal (kete needs a prior-domain-key reader so values under the old salt's key convert), fallback to the device-scope salt where no chip answers.

**PHOTON WIRED 2026-12-02 (kete e7658d8 prior domain keys; photon storage/mod.rs):** `vault_salt` = chip_salt() where it answers (cached per process in CHIP_SALT_SEEN; tests set CHIP_SALT off in isolate_test_storage so a test vault never touches the developer's chip), else the device-scope `vault/salt`; a device-scope salt beside an answering chip becomes a PRIOR domain key (kete `set_prior_domain_key`), the conversion re-seals under the chip's key and `spawn_domain_key_conversion` then deletes `vault/salt` (DEVICE_SALT_RETIRES). `retire_and_discard_device_vault` calls `tohu::device::chip_salt_destroy()` first. Windows PCP verdict 2026-12-02: keygen 1217 ms once, 98 ms per ask, deterministic, deleted on delete. Field test of the move pending (Nick's desktop at next dev run: look for "the vault's salt moves into the chip" then "the device-scope salt deleted").

**2026-12-02 night review (unshipped, on main):** a converted vault with no readable salt (chip Err after the device-scope salt was deleted) REFUSES to open (`vault_salt` → Err + `flag_vault_data_lost`), never mints — minting opened nothing and the contact loaders wrote empty lists over the sealed index. The mark `vault/domain_keys` is written only when `unopened == 0`; the conversion runs once per domain key per process (STARTED mutex); the salt is derived before `set_identity`. Linux NV salt is MACHINE-wide (a shred from one OS account kills every account's vault); Windows PCP key is per user. Recovery when a chip is gone for good = the owner's call (discard the device vault, re-attest); nothing in the UI offers it yet.

**2026-12-22, kept twice (owner: "either store the same key twice or make sure both keys can unlock"; in the one identity release):** BUILT, compiled for Linux, Windows, Android and macOS, decision tested in tohu with in-memory copies; NEVER RUN against a real chip. Linux: same 32 bytes in a second NV index `NV_SALT_INDEX_SECOND` 0x01500B5B. Windows: second PCP key `tohu.vault-salt.second.v0`, each key's secret XOR a kept wrap gives the salt. Photon keeps `vault/salt_mark`, `vault/salt_wrap_first`, `vault/salt_wrap_second` in the device scope; tohu `device::chip_salt_kept(Option<&SaltKept>)` replaced `chip_salt()`. With a mark kept and no copy matching, the open refuses and nothing mints. A TPM clear takes both copies. First launch on each machine writes the second copy: log line "the chip's salt read from 1 of its 2 copies … made again: … second true". macOS SE and Android StrongBox still OPEN and get this shape when built.
