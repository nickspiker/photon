---
name: project-carried-small-blob
description: "The carried small blob (card + contacts carrying it): BUILT 2026-12-22 in fgtw card.rs + Photon card.rs, compiled and unit-tested only; owner's decisions and what is still open"
metadata:
  node_type: memory
  type: project
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2026-12-23T01:10:00.910Z
---

Owner, 2026-12-22: two blobs follow a person; the small one (identity space + contact card + avatar + grants) is also held by their contacts, the big one stays with the fleet.
Owner's answers the same day: contacts carry the whole small blob and read only what is shared with them; grants sealed under the friendship's ERA key; a carrier hands it only to the person's own devices; the avatar image moves into it in the flag-day round; UI minimum is fine (default-share checkbox honoured, per-contact toggles on the person page, their shared fields shown there); desktop and Android write no "attached app" facts.

**Built (fgtw 13e9573, Photon same day):** fgtw `card.rs` (kinds "card field", "card field key", "card share", "card share default"; the signed carried document; `card_want` / `card_give` frames), Photon `network/fgtw/card.rs` + `ui/photon_app/card.rs`, the pong tail's `card` claim, You page reading and writing the space, the person page's lines and switches.
docs/contact-system.md "The card and the carried document" is the description to trust.

**Decisions I made that the owner has not confirmed (my interpretation, say so if asked):**
- Signed by a DEVICE of the fleet, never the identity key: every contact knows the handle and so can make the identity key.
- "New contacts" means a contact added after the box was ticked (`Change::Meet` at the local add); existing contacts are handed nothing by the default.
- A "first document" never replaces one already held and is handed back, so a device set up again cannot overwrite the only copy of its person's space.
- The scoped-blob avatar path was NOT removed: it stays for friends on older builds under MIGRATION-EXPIRES 2027-02-01; a friend whose document we hold is no longer fetched from it.

**Why:** the era key ratchets every 256 rows per friendship, so each ratchet rebuilds our document and every online contact fetches it whole again; flagged to the owner as a cost of "era".

**How to apply:** nothing here has run between two devices. ferros builds no document of its own (the OS keeps the space, ferros is read-only for me): tell the ferros session before the flag day. Related: [[project_vault_domain_separation]], [[feedback_base_lang_identity_prefs]], [[project_profile_pending]].
