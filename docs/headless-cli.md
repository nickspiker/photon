# The command line

`photon-cli` drives the running Photon from a shell: list conversations, read photons, send one. Any running Photon answers, with a window or without (`photon --lifeline`, see `headless-lifeline.md`); until 2026-12-30 only the lifeline did. The CLI holds no keys and no state; Photon is the only thing that touches the vault.
The rules every command keeps are fgtw BRIDGE.md section 8.

## Where it lives

The command line is the app's own binary (`src/cli.rs`, `dispatch`, first thing in `main`): started under the name `photon-cli`, or with `cli` as its first word, it asks the running Photon and exits before anything else of Photon's starts.
So `photon cli status` and `photon-messenger cli status` work on every install, an update to the app is an update to the command line, and there is no second file to sign or keep in step. The unix installers and `scripts/dev.sh` add `photon-cli` as a link beside the binary; an install from before 2026-12-31 that only updated has no link and uses `photon cli`.
It is off by default on every machine: every command but `status` is refused until device remote control is switched on at that machine's own glass.
Windows has no command socket, so nothing answers there yet.

## Transport

Each command is one complete VSF document written to the daemon's control socket (`$XDG_RUNTIME_DIR/photon/…sock`, the same socket `show`/`yield` use). The client half-closes its write side; the daemon answers with one complete VSF document and closes. No text protocol, no framing beyond EOF.

The control accept loop tells the two protocols apart by the VSF magic (`R\u{c5}<`). Anything else still goes to the legacy `show`/`yield` handler.

Requests are queued (`control::take_commands`) and executed on the thread that owns the app, in `PhotonApp::serve_headless_commands`, which `drain_core_channels` calls from both the draw tick and the headless pump. So every command sees the same state as the window does, and never races it. A command reads only what is in memory; it makes no vault call of its own.

## Wire format

Both directions are complete VSF files (AGENT.md transport rule), built with `VsfBuilder` (creation time + provenance only, unsigned) and read back with `verified_sections`. Source: `src/ui/photon_app/headless_api.rs`.

### Command document (client → daemon)

One section, `cmd`:

| field | type | meaning |
|---|---|---|
| `verb` | uint | the command: 1 status, 2 contacts, 3 messages, 4 send, 8 conversations, 9 save, 10 read, 11 view, 12 show, 13 scale, 14 window, 15 scroll, 16 frame (5, 6 and 7 were login, confirm and contact-add, retired 2026-12-08 and never reused) |
| `to` | text, optional | a conversation by its exact name, case ignored; never digits standing for an index |
| `index` | uint, optional | a conversation by its place in the `conversations` list |
| `text` | text, optional | a photon's words (send); never a handle |
| `file` | text, optional | the whole path of a file on this computer to send (send) |
| `count` | uint, optional | the most rows to return, newest kept |
| `since`, `until` | eagle time, optional | rows at or after `since` and before `until` |
| `files` | uint, optional | 1 = only the rows that are files (messages) |
| `row`, `out` | eagle time and uint, optional | one row by its stamp and its direction, a row's identity (save) |
| `format` | uint, optional | the export flavour by its place in `ExportFormat::ALL`: 0 WAV, 1 VSF (save) |
| `screen`, `page` | uint, optional | the screen to open (0 the list, 1 a conversation named by `to` or `index`, 2 settings) and a settings page by its place in `view_api::PAGES` (show) |
| `scale` | uint, optional | the zoom in 1024ths, 1024 being the natural size (scale) |
| `width`, `height`, `x`, `y` | uint and signed, optional | the window's sides and its corner, in pixels (window) |
| `offset`, `edge` | uint, optional | the open pane's scroll in pixels, or 1 for its far end (scroll) |
| `layer` | uint, optional | 0 the frame as drawn, 1 the hit map (frame) |

Until 2026-12-30 an index rode in `to` as digits and Photon parsed it back out; that reader is gone, so a photon-cli older than the Photon it asks can address by name only.

The kind of command is the typed `verb`, never a word to parse, so a rename cannot turn one command into another. `text` carries only human words. An unknown verb, a missing `cmd` section or an unverifiable document is answered with a refusal.

### Reply document (daemon → client)

First section, `reply`:

| field | type | meaning |
|---|---|---|
| `ok` | uint | 1 = done, 0 = refused |
| `msg` | text, optional | words for a person: the result (`sent to bob`) or the reason for a refusal |

Then zero or more item sections:

- `contact` (from `contacts`): `index`, `name`, `clutch` (0 pending, 1 awaiting proof, 2 complete), `online`, `sibling`, `unread`.
- `conversation` (from `conversations`): `index`, `name`, `group` (1 = a group), `sibling` (1 = one of your own devices), `people` (the others in it), `device` (`ke`, a sibling's device key), `unread`, `last` (eagle time of its newest photon; absent when it has none).
- `row` (from `messages`, oldest first): `time` (eagle-time oscillations; the row's identity), `out` (1 = we sent it), `delivered` (1 = acknowledged), `conv` (the conversation's name), `text`, `author` (who wrote an incoming row, by the name this device shows), and for a file row `file` (its name; empty for a picture or a sound), `size`, `role` (1 a file a person sent, 2 a kept wave recording), `kind` (the sniffed kind, types/attach_kind.rs) and `width`, `height` where it has pixels.

The `reply` section of a `status` answer also carries `headless` (1 = the Photon that answered has no window).

### What is never carried

Handles never appear in a reply, and contacts cannot be addressed by handle: handles are not stored at rest, so a contact is named by what it publishes (its name, else its voca pseudonym) or by list index. A name shared by two contacts is refused rather than guessed.

## Commands

| command | effect |
|---|---|
| `status` | attested?, contact count, what the launch screen is waiting for |
| `contacts` | `index name clutch online/offline [(your device)] [N unread]`; clutch is `keying`, `keying (proof)` or `keyed` |
| `conversations` | every conversation of any size: one per contact in contact order (a pair's index is its contact's), then the groups you stand in |
| `messages <conversation> [n] [when]` | one conversation's photons, each with its time and who wrote it: the newest 16, or the newest `n`, or every one in a time range. `me ✓:` = ours and acknowledged |
| `photons [n] [when]` | the same across every conversation, in time order, each line naming its conversation. A conversation whose stored rows are still loading is left out, and the answer says how many were |
| `send <conversation> <text…>` | send a photon to a pair or a group. Founds the pair conversation first if there is none (adding a friend creates only the bond; the window founds it on a Message tap). Says so if the key exchange is not finished |
| `send <conversation> --file <path> [text…]` | send a file as it is (a picture, anything), then the words if there are any. Photon reads the file itself, with the same reader and size limit a dropped file gets; a file it cannot read or that is too large is refused in words and nothing is sent. A Markdown file goes as the file it is, never as a tuhinga |
| `files [<conversation>] [n] [when]` | only the rows that are files. For one conversation each line is numbered, 0 the newest |
| `save <conversation> [n] [--as wav\|vsf]` | save file `n` of that conversation (the newest when not given) to Downloads, by the window's own Save: the answer is where it landed. A kept wave recording is exported by the window's own Export, WAV unless `--as vsf`, and the command waits for the decode. A file not on this device is asked for from the devices that hold it and the answer says to try again. On macOS the save panel opens in the window, as it does for the Save pill |
| `read <conversation>` | mark a conversation read, as opening it does |
| `stop` | stop a Photon that has no window (the lifeline's `yield` handshake). Keeps the attested session; the handle and vault are untouched. Refused when the Photon that answers has a window |

`[when]` is `--today`, `--yesterday`, `--hours N` (the last N hours), `--days N` (from the start of the local day N days back; 0 is today), or `--days N --to-days M` (up to the start of the day M days back). Days are counted, never typed as dates: a date in text is a format this codebase does not read.

Each line starts at the margin with the row's local time and the clock's offset (`2026-12-31 07:52-08:00`). A photon's line breaks are kept and every line after the first is indented, so nothing a contact wrote can pass for a row of its own; every other control character is shown as its escape.
A wave's card is listed with how long it ran or how it ended. A deleted row is never listed, nor the parts of a wave the window never shows as rows (its envelope, its kept beam video); a kept wave recording is listed as one. A file row is listed by what it is (picture, sound, document…), its name where it travels with one, its pixels and its size; fetching the file is not built.
In `conversations` one of your own devices shows the start of its key, which tells two machines of one name apart; a name two conversations share is addressed by index.

### The switch, and attesting

Every command but `status` is refused while **device remote control** is off (Photon's Security page; off on a new device, and changed only by typing the handle there). The command socket is open to any process running as the user, so the switch is what says this device may be driven without its screen.

No command takes a handle. `contact-add` took a friend's as a shell argument and was removed with the other two: a contact is added in Photon's window, on this device or any other of the fleet, and the daemon sees it from there.

Nobody attests from the CLI. `login` and `confirm` took the handle as a shell argument, which leaves it in shell history and in the process list, and let a new handle be claimed with no screen; they were removed on 2026-12-08. A daemon is attested by a session already live on the machine (attest in Photon's window, then start the daemon) or by auto-attest on reboot.

`<conversation>` is a list index or a case-insensitive exact name (a contact's published name or voca pseudonym, one of your own devices' machine name, a group's title). A name two conversations share is refused; use the index. Handles are never stored at rest, so they cannot be used to address anyone.

## Contacts are mutual

There is no "approve". A stranger who adds you is only an unresolvable token on your side; you cannot see who it is. Keys are exchanged (CLUTCH) only once **both** sides have added each other. So "accepting" someone means adding them back, in Photon's window. After a one-sided add the contact shows under its pseudonym as `keying`/`offline`; after both sides add, it goes `keyed`/`online` in roughly 10–20 s.

## Running it

```
photon-cli conversations
photon-cli photons --today
photon-cli messages name-or-index --hours 2
photon-cli send name-or-index hello
```

Photon must be running (its window, or `photon --lifeline`) with device remote control on.

`PHOTON_DATA_DIR` selects the daemon (development builds, `--features development`). Release builds only ever talk to the one daemon for the user.

## Stopping

`photon-cli stop`. It is the control socket's `yield` message (what a full-UI launch sends), so the login session survives and the next `photon --lifeline` resumes by itself. SIGTERM loses the session and the unflushed log; avoid it.

## Verified

Two live pairs on the real network (2026-12-06): alice↔bob (existing conversation) and carol↔alice, carol↔mallory (friendships made with the since-removed `contact-add`, conversations founded by the first `send`). Messages flow both ways with delivered ticks, including rows queued before the conversation existed. Not verified: Windows, a release build, more than one device per identity.

## Constraints for testing two parties

- **One identity per login session.** tohu keeps the session in `$XDG_RUNTIME_DIR/tohu`; two daemons under one user must have different `XDG_RUNTIME_DIR`s or the second resumes as the first.
- **One party per host.** Photon listens on 4383 (fallback 3546); two instances on one host collide and peers address the wrong one.
- **Logs** for all daemons of a user share `/tmp/photon-<user>/photon.log.vsf`; decode with `photonlog`. The file is written in blocks and only reliably complete after a clean stop (`photon-cli stop`); a SIGTERM'd daemon also loses its tohu session and needs an attest in Photon's window again.
- Unix only (unix socket). Windows has no command socket.

## Driving the window (2026-12-31)

These put the window in a known state and read it back, so a change to how something draws can be checked without a hand on the mouse. Only a Photon with a window answers them, under the same switch as the rest. Each does what a person at the window could do and undo with a press; none reaches a send, a Security act or anything a handle gates.

| command | effect |
|---|---|
| `view` | what the window shows: the screen (a conversation by its name, a settings page by its word), the window's size in pixels, the scale, and the open pane's scroll and how far it runs |
| `show list` | back to the list from wherever the window is |
| `show conversation <conversation>` | open that conversation, as a tap on its row does (it is marked read and its people are pinged, as a tap does) |
| `show settings <page>` | open a settings page: you, fleet, security, recovery, appearance, conversations, wave, beam, notifications, updates, diagnostics, ideas, vault, language, base, about, octopus. A page this device's settings do not list is refused |
| `scale <ratio>` | the window's zoom as a ratio, 1 being the natural size, from 0.125 to 3; saved as a zoom set by hand is |
| `window <w> <h> [<x> <y>]` | the window's size in pixels, and its corner when given; without a corner it stays where it was last saved. Saved as a drag is. A compositor that places windows itself (Wayland) may keep the place |
| `scroll <pixels>`, `scroll top`, `scroll end` | the open pane's offset. Past its end is refused with the range |
| `frame [hits]` | the window as its next frame draws it, written to standard output as the complete VSF file Photon answered with: a `reply` section and an `image` section holding `width`, `height`, `layer` and `data`. For the frame `data` is a `t_u3` tensor `[height, width, 3]` of the display codes handed to the screen (the window's rounded corners are black). For `hits` it is a `t_u4` tensor `[height, width]` naming the element that owns each pixel, 0 for none. Refused to a terminal; a hidden window draws no frame and the command gives up after eight seconds |

A file attached from the command line (`send <conversation> --file`) is an attachment in every conversation, your own devices' included, so it shows its preview there; a file dropped on a sibling's conversation in the window is a pigeon, which the command line does not send.

Not there yet: a press or a key at a point, typing into a box, hover, the conversation's panel pages, and a layer other than the finished frame and the hit map.

## Not done

- Separate grants for reading, sending and working devices: one switch, device remote control, covers all three today.
- Replying to, editing, reacting to or deleting a row; starting or answering a wave; a group's membership and title; settings. The window does all of these and the command line none (owner, 2026-12-31: everything the window does, device bind and unbind aside, is to come).
- Saving anywhere but Downloads, and saving a wave's beam video.
- Reading a row's reactions, edits and replies as such.
- The window answering has never been run between two people as of this writing (2026-12-30).
- Joining an existing handle from a new device (the `KnownHandle` launch state).
- Waiting/notification for incoming messages (poll `contacts` for the unread count).

## The fleet's bridge: `devices` and `on` (2026-12-27)

These two are not daemon commands: any running Photon answers them, with a window or without, and they work another device of your fleet over the fleet's bridge (fgtw BRIDGE.md, sections 5a and 5b; `src/ui/photon_app/fleet_bridge.rs`).
The running Photon holds the attest and is the operator. photon-cli holds nothing: it names a device and a verb and prints the answer.

| Command | Verb | What comes back |
|---|---|---|
| `devices` | none (local) | each device's key start, name, and whether Photon has heard from it |
| `on <device> offers` | `offers` | the verbs that device lets a sibling ask |
| `on <device> log` | `log` | its VSF log, whole, on standard output (`> file`, then `photonlog file`) |
| `on <device> run <command>` | `shell.run` | the command's output when it ends; photon-cli exits with the command's status |
| `on <device> reset` | `shell.reset` | ends its shell and whatever runs in it |
| `on <device> restart` | `restart` | restarts Photon there once the answer has left |

`<device>` is its name, the start of its name, or the start of its key; a word that fits two devices is refused.
Both ends need device remote control on (Security page), someone attested, and a build that carries the bridge.
`run` and `reset` also need the remote shell on at the far device (its Security page; docs/bridge.md, "The remote shell"): without it that device offers no shell verb and photon-cli says so.
Every request a program makes of this door, and every verb a sibling asks, is a line in the device's log (fgtw BRIDGE.md section 8, rule 9).
Photon keeps one session a device and asks one request at a time; a second `on` for the same device waits its turn.
`--fresh` drops the session with that device and opens another: use it when an answer never came. On the host a new session ends what the old one was running.
The shell is one `bash` a session, kept between commands (the directory and the environment stay), with no terminal; the output comes back whole at the end, up to 4 MiB.

Not built: output while a command runs, sending a file (`land`), a signal short of `reset`, Windows (no control socket), and reaching a ferros device (its carrier differs; BRIDGE.md section 5a). `restart` does nothing on a lifeline daemon, which has no re-exec path.
Never run between two devices as of this writing.

### A ferros device (2026-12-27)

A ferros device answers the bridge from its identity service, with or without Photon on it, and takes the documents as they are on its own port, never in Photon's envelope (BRIDGE.md section 5a).
So the hello goes out both ways at once: enveloped (a Photon reads it) and bare to the device's direct address (a ferros device reads it). Whichever way the welcome comes back is the carrier that session uses.
The bare way needs a direct address for the device: a ferros device has no relay.
`on <device> console`, `facts`, `screen` and `sources` are the verbs a ferros device answers about itself (lines of fgtw's list since 2026-12-27; a ferros build from before that date still knows them under its own domain and answers "no such verb" until it is rebuilt). `offers`, `log` and `restart` are the same verbs everywhere.
`on <device> stow <capsule file>` hands a ferros device a kist's capsule (ferros e6d2531f offers the verb): the device's stower runs every check an offered capsule gets and the answer is done once it is stowed, failed if the stower refused. The capsule crosses sealed in pieces of 2^16; a large one takes a while and there is no progress to watch. The control socket takes a request of up to 2^26 bytes for this.
Never run against a ferros device as of this writing: whether Photon's transport and ferros's copy of it carry these documents between them is the first thing to find out.
