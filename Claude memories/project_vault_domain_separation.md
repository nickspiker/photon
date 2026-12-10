---
name: project_vault_domain_separation
description: "OWNER DIRECTION 2026-12-01: per-domain key separation in the vault so Opsin on ferros opens its own settings and nothing else without consent; grants minted by the identity holder; lands with CSTV-02 key root + chip salt; NOT built; docs/global-vault.md rewritten"
metadata:
  type: project
---

Owner 2026-12-01: "Per object domain separation needs to happen so when I open Opsin on ferros it has access to my opsin settings and nothing else without my consent."

**Today:** kete's per-entry key is `derive_addr_key(app_id, addr, vault_seed, device_secret)`, the same material for every domain, so any process with the session opens every entry; separation is by address only.
**Design recorded in docs/global-vault.md "Per-domain separation":** a domain key per domain tag (VSF `a`), derived from the vault root plus the chip-held salt ([[project_vault_salt]]); the identity holder (ferros OS, tohu session on desktop) mints an app's own domain keys freely and any other only against a signed, revocable grant shown on the About page ([[project_one_identity]]); the shared `user` domain (theme, language, base, name) is granted to every attached app by default; Photon re-keys its entries per domain in one dated conversion with the key root (CSTV-02, [[project_vault_seed_stretch]]).

**Why:** "same user installed it" must never mean "it can read your messages"; on ferros this is due the day Opsin ships.
**How to apply:** vault key work is one conversion, not three; do not build the salt or the key root without the domain key. Nothing built yet.

**STAGE 1 BUILT 2026-12-01 (kete + photon, ferros "Go!" relayed by its coordinator):** kete `derive_domain_key(domain, root, salt)` + `derive_domain_addr_key(app, dk, addr, secret)` + `FlatStorage::set_domain_key` (opaque key, so the ferros identity service can mint it later) + `VaultOp::Transform` (atomic in-place re-seal) + `convert_to_domain_keys` (idempotent, counts) + v0 read fallback `open_identity_value` (MIGRATION-EXPIRES 2027-03-01); test `domain_key_conversion_reseals_in_place`. Photon: `storage::vault_key_root` (ihi::spaghettify over derive_key("photon vault key root v1", identity_seed), ~1 s, process-cached, carried in the capsule's vault_seed slot; `session_key_root`/`key_root_for` tell an old capsule apart by vault_seed == identity_seed, MIGRATION-EXPIRES 2027-03-01), `vault_salt` (32 random bytes at device key `vault/salt`), `spawn_domain_key_conversion` (thread "vault-rekey" after the worker's vault open, mark at `vault/domain_keys`). Every `session.vault_seed` scope use moved to identity_seed; `open_session_vault(identity_seed, key_root, secret)` sets identity = identity_seed (v0 keys unchanged). Field test pending. Other TOKEN apps that read the shared tohu capsule's vault_seed as a kete identity would see the root now; none shipped.

**FIELD 2026-12-02, Nick's desktop:** vault pass 5639 re-sealed / 5 already / 1 device-scope / 0 unopened in 159 s (WINDOW 64), then again under the true root 5636 in 158 s (WINDOW 8, kete 35c82b9); chip salt = NV index on the fTPM; space converted both copies. First Ready waited 2.6 min behind the pass at WINDOW 64 and ~1 min at WINDOW 8 → the pass now starts after the resume rows load (UI edge), never in the attest path.

**ferros (owner 2026-12-10, "Drop it and use the vault proper!"):** Photon on ferros keeps its vault unsealed by kete (kete `open_device_shared_unsealed`, storage `open_alias_vault`): the kernel's vault process already seals the kist's domain, so there is no salt, no domain key and no key root there (the stretch was 7.8 s of every launch on the production Pro). An older Photon's sealed entries in the domain are discarded once (`vault/unsealed` mark). Desktop and Android are unchanged.
