---
name: project-photon-cli
description: "photon-cli scope and state: owner wants everything the window does available from the CLI except device bind/unbind; shipped v166 inside the app binary; save/files/read built 2026-12-31"
metadata:
  node_type: memory
  type: project
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2026-12-31T18:25:00.451Z
---

**Owner's scope (2026-12-31, said to the Wateo session and relayed; then to me: "Go and build the CLI save and any other gaps you see"):** "everything that you can do from the GUI you need to be able to do from the CLI, excluding the device bind/unbind."
Earlier, to me (2026-12-30): the human's agent must "be able to do everything as them excluding" minting and identity.
The twelve CLI rules are fgtw BRIDGE.md section 8 (no handle in any command, switch on only at the glass, keys never leave, every command logged).

**State 2026-12-31:**
- v166 shipped the CLI inside the app's own binary (src/cli.rs `dispatch`, first thing in main): `photon cli …` everywhere, `photon-cli` a link the unix installers and dev.sh make. Owner: "Deploy should include the CLI, absolutely, just off by default at each machine." Off = the device remote control switch.
- Any running Photon answers (window or lifeline); commands are served from `drain_core_channels`.
- Verbs: status, contacts, conversations, messages, photons, files, send (text and `--file`), save (file to Downloads, wave export WAV/VSF), read, stop; plus the fleet's `devices` / `on <device> …`.
- A conversation index is a typed field; rows are named by stamp + direction; dates are counted (`--days N`), never typed as date text.

**Not built (the window does these):** reply, edit, react, delete; start or answer a wave or beam; group membership and title; settings; separate grants for read / send / devices (one switch covers all); Windows (no command socket); the `photon-cli` link on installs that only update.

**How to apply:** when adding a window action, ask whether the CLI verb comes with it. Test CLI output by shape and counts only; it prints contact names and private words.
Related: [[project_bridge]], [[project_fgtw_bridge]], [[no-private-handles]].

**2026-12-31, view verbs (owner: "Go! Everything you can think of to control it to tweak the GUI by yourself easily, same with exporting a buffer layer"):** `view`, `show list|conversation|settings <page>`, `scale`, `window`, `scroll`, `frame [hits]` live in src/ui/photon_app/view_api.rs, verbs 11 to 16, answered only by a Photon with a window. `frame` writes the reply VSF (an `image` section: t_u3 [h,w,3] display codes, or the t_u4 hit map) to stdout. OPEN: I cannot look at a VSF image myself, and a converter to a format I can view is a foreign encoder (Rule -1): owner's call. Not built: press or key at a point, typing into a box, hover, panel pages, layers other than the frame and the hit map.
