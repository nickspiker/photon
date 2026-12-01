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
