---
name: project_core_view_split
description: DIRECTION 2026-12-07 — split PhotonApp into a core (state + protocol, never restarts) and a view (pixels), in-process first, then one program / several processes with the core as supervisor; survey numbers + stages; NOT started
metadata:
  type: project
---

**Direction (owner 2026-12-07):** one program we own, several processes: a CORE (vault, keys, chains, protocol, the sockets) that never restarts, and arms it respawns (GUI, maybe media; a network arm only with the core holding the sockets). Step 1, the big one, is the core/view split INSIDE one process; the transport and the supervisor come after. The headless CLI's verbs (headless_api.rs) are the seed of the command boundary. Socket auth for the CLI is a separate, still-open fix.

**Survey 2026-12-07 (±10%):** PhotonApp ~751 fields: ~400 core (58 rx + ~47 tx channels), ~290 view, ~60 mixed. render.rs reads ~107 core fields, calls storage 37 times, spawns 3 threads, writes Contact.avatar_scaled. ~75 user→core commands in driver/input. Core files are mostly clean of view (zero ctx/hover/chrome in 16 of them); the leaks are mark_dirty (protocol.rs 45), ready_toast (devices 21, attachments 9), `self.state =` (devices 4, protocol 2).

**Hardest knots:** (1) AppState::Launch IS the attest protocol phase; (2) receive reads the screen to decide unread/notify; (3) widgets are the truth: 17 settings Checkbox take_toggle() polled in advance_protocol, the draft = message_textbox.chars, AddDevice words from the textbox; (4) Conversation.scroll_offset and Contact draw caches live in src/types; (5) hit ids are data indices; (6) render does core work; (7) toast used as a return value; (8) core work that runs ONLY in the draw tick, so lifeline/Android headless never run it (drive_chain_replication, publish_self_peer_record, drain_holdings/alias, drain_durable_writers, drafts_tick, join/add ticks — driver.rs ~3340-4023): a live bug class; (9) the two monoliths check_status_updates (~6.5k lines) and render_frame (~8k).

**Stages agreed in outline:** 0 move draw-tick-only core work into the pump (bug fix, small); 1 Core struct inside PhotonApp, fields moved by group, compiler-enforced (core methods take &mut Core only); 2 commands in (widgets stop being truth) + events out (toast/dirty/screen become CoreEvent); 3 view state out of src/types, render reads a snapshot/borrow, never mutates, never calls storage; 4 process split. One group per commit, full test + Android/Windows cross-check each ([[feedback_delete_takes_its_attributes]]). Related: [[ui-thread-snapshot-cas]], [[feedback_render_never_touches_vault]], [[feedback_fgtw_out_of_photon]], [[project_conversation_convergence]].
