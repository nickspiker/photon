# Attachments — typed kinds, two preview tiers, chunked transport, viewers

Built 2026-09-10 (Nick's decisions that day: house-only video, two preview tiers, images incl. RAW and code/text first, chunked transport now).
The doctrine every part obeys: an original is never rewritten — the bytes that travel are the bytes that were picked and the row's hash is their hash; photon encodes only its own house formats (AV1-in-VSF previews, never JPEG/PNG — `scripts/lib/artifact-gate.sh` enforces); no draw path ever decodes an original — previews are computed once, off the UI thread, at send or at install.

## The row

An attachment row's identity is TYPED (`AttachRef` in types/row_control.rs: the blob's blake3, the sender's name, the size, and its role — file, wave recording or wave envelope) and its content is empty; it carries TYPED extras beside that (types/attach_kind.rs):

- `attach: Option<AttachMeta { kind, dims, preview_hash }>` — the kind is SNIFFED from magic bytes at send (`sniff`), never trusted from a name or the wire; the receiver re-sniffs the installed bytes and keeps the stricter verdict (`AttachKind::reconcile`: a program dressed as a picture reads as a program).
- `preview: Vec<u8>` — the MICRO tier: a ≤24-px gamma-2 VSF RGB thumb (`[w][h][rgb…]`, ≤ 1730 bytes) for images, the first 240 bytes for text/code. It rides the row itself, so every device draws it before any blob exists.

Carriage: vault fields (`attach_kind/w/h/ph/pv`), fleet page columns (`m_ak/aw/ah/ahn/aph/apn/apv` — remember `page_schema()`), and typed package fields on the friend wire (`ak/aw/ah/aph/apv`).

Kinds: Unknown, Image, RawImage (camera RAW/DNG/VSF spectral), Video, Audio, Text, Code, Archive, Program, Document. The bubble glyph and the tap follow the kind: images open the viewer, text/code the reader, everything else saves. Programs never run.

## The preview blob

`ui/attach_preview.rs`: ONE linear decode per picked image feeds both tiers — legacy formats thru the `image` crate (EXIF orientation, sRGB assumed: the honest `assumed` tier), JPEG XL thru jxl-oxide from its tagged primaries and transfer, camera RAW / DNG thru limbus (native-depth counts, 2×2 Bayer bin with no demosaic, the DNG matrix to XYZ, auto-white on the brightest channel — the picture lumis embeds). The PREVIEW tier is that decode at ≤512 px, AV1 (`avatar::encode_av1_wh`, q 40) in the avatar's VSF image container (`vsf::builders::compressed_image`), content-addressed, stored under its own hash, named by the row (`preview_hash`), and pushed to the friend AHEAD of the original. A device that holds a row but not its preview blob asks for it once per session (`drain_img_wants` → `attach_fetch`); decoded pictures live in `img_cache` for the card and the viewer.

## Transport (chunked, resumable)

`storage/mod.rs`: a blob past `BLOB_CHUNK_SIZE` (256 KB) is stored as content-addressed CHUNKS (each a vault value at its own chunk-hash address) plus a MANIFEST (`BlobManifest`, size + chunk size + chunk hashes) at a keyed address under the whole-file hash. `blob_present` is one vault probe for a whole-value blob and a proven-complete set lookup for a chunked one; `blob_write_file` streams chunks to disk with a running hash (Save never rebuilds the file in RAM); `blob_delete` sheds chunks and manifest.

Wire (`network/fgtw/protocol.rs`): `attach_manifest` (sealed manifest) then `attach_chunk` (index + sealed bytes), both under the same relationship key as `attach_blob`; `attach_req` carries an optional WANT bitmap — a resuming fetch that already holds the manifest asks only for the chunks it lacks, and a serve answers only those. Chunks verify against the manifest off-thread; the last one fires `attach_have`. Progress is keyed by hash (`attach_chunk_progress`). Cap: 256 MB (the picker still hands bytes over whole — RAM at pick time is the bound).

## Viewer and reader (`ui/photon_app/viewer.rs`)

Overlays inside the conversation (painted before the row walk, hit-stamped after it): the viewer shows the Original decode, else the preview blob, else the micro thumb; fit-to-pane, wheel/pinch zoom about the pointer, drag pan, ←/→ between the conversation's images, Back / Original (decode the file at ≤4096 px, off-thread; a RAW thru a temp copy for limbus) / Save. The reader shows a text/code file unwrapped with vertical and horizontal scroll (≤ 4 MB; bigger saves).

## Tuhinga (`ui/photon_app/tuhinga.rs`, 2026-12-24)

A tuhinga (Māori: a piece of writing) is VSF's own written document (`vsf::tuhinga`). It is not called a page because it has no sheet and no edges: it is one continuous run of blocks that folds to the screen it is shown on. A tuhinga is made of: blocks named by what they are (`heading`, `paragraph`, `bullet`, `numbered`, `task`, `code`, `rule`, `row`, `image`), each holding its words as runs with a style and, for a link, an address. No text carries markup.

- **Attaching a Markdown file asks.** A `.md` or `.markdown` file of up to 1 MiB of valid UTF-8 is held back (`Core::tuhinga_ask`), read into a tuhinga (`vsf::tuhinga::from_markdown`, pulldown-cmark, one way only), and shown in the reader with three pills: Back sends nothing, "send as tuhinga" sends it as `<stem>.vsf` with the original's hash in its `source`, "send as file" sends the file byte-exact. The question is put only in the conversation the file was attached to and one at a time; otherwise the file goes as it is.
- **Opening.** A held VSF document that reads as a tuhinga opens in the reader (`open_tuhinga`); any other document stays the viewer's. A Markdown file someone sent as a file also shows as the tuhinga it reads into, and Save writes the file itself.
- **Layout.** The tuhinga is flattened once into display lines that depend on no width; the fold to the pane happens at draw time for the lines in view, with the plain reader's scroll (a top line and an offset into it). Heading sizes are 1 + 2^-level of the reader's text size; numbered items count on from the number their list began at.
- **Not yet:** links are coloured and do not open; a picture shows its words only (the converter is given no pictures); raw HTML shows as the literal characters it was.

## Saving and dragging out (2026-10-26)

Nick's MacBook could not save ("unable to save pigeons on mac?"): macOS guards the Downloads folder behind a privacy permission, and an app writing there on its own needs the user's grant. Two routes need no permission at all, because the user chooses the place:

- **Save on macOS opens the system save panel** (`fluor::host::file_drag::save_dialog`), in Downloads with the file's name filled in; the vault writes straight to the path picked. Cancelling is not a failure (`SaveMiss::Cancelled`, no toast). Windows and Linux do not guard Downloads, so Save still writes there directly; Android still hands the file to the public Downloads/Photon thru MediaStore. The bundle plist also names the Downloads use (`NSDownloadsFolderUsageDescription`), and a refused write logs the OS's reason (`save_refused`).
- **Drag a held file out of the window** (desktop): a press on the file's picture or preview that travels past `FILE_DRAG_SLOP` (8 px) hands the host the file — its name, and a closure that reads its bytes from the vault when a drop asks (`blob_load_named`, no seed in the closure) — and returns `EventResponse::StartFileDrag`; the host cancels the pending click and runs the platform's own drag (fluor `host/file_drag.rs`). No cache: on macOS the drag is a FILE PROMISE (Finder names the folder at drop time and the bytes are written straight there); on Windows a VIRTUAL FILE (Explorer pulls the descriptor and the contents at drop time); on Linux X11 (and XWayland) the drag must carry a path, so the file is staged in `/fluor-drag` (per user, in RAM, gone at logout), offered as a move, and removed on the drag's own edges — a cancel, a drop nobody accepted, the target's DELETE — with the next drag's sweep clearing what a copy-only target left. No share sheet and no AirDrop (Nick: "not a fan of airdrop or resharing").

## Later

- "Send as VSF" for RAW (limbus/opsin `write_vsf` translateration → a second attachment).
- Foreign audio decode-only ingest behind a `KeptStream`-shaped source so the wave card plays audio files.
- A VSF video container (AV1 frames with eagle stamps + Opus track); foreign video stays byte-exact with a film pill.
- Streaming picker read on Android (a content URI read in chunks), eager sibling replication of originals, scoped-blobs for attachments.

## The colour-managed viewer (2026-09-11, opsin in photon)

"Open original" no longer decodes to gamma-2 bytes. The bytes go thru opsin's pipeline (`opsin` is a path dependency with `default-features = false`: the ingest + colour code, no winit host): limbus for DNG and camera RAW (both DNG matrices and the illuminant become the profile), jxl-oxide, zune for JPEG, the image crate for the rest, into one native-depth spectral image; `to_linear_in(Target::VsfRgb)` renders linear VSF RGB (65535 = the profile's white) with opsin's integer pipeline. Photon applies the EXIF orientation while folding that buffer to `LINEAR_VIEW_MAX_EDGE` (2048 on a phone, 4096 on a desktop — twelve bytes a pixel) off the UI thread, and keeps it for the viewer.
The display encode (`attach_preview::encode_linear`) is where exposure lives: a gain in stops, VSF RGB → Rec.2020, gamma 2, fluor's pixel in the platform byte order. The viewer's exposure row (−½, +½, 0, clip) re-encodes the held buffer on the UI thread (a few milliseconds at 4 MP); the clip view paints blown channels black and crushed ones white. Nothing touches the original bytes; the exposure is a viewing choice, not an edit, until a send-as-VSF carries it as opsin records it.
RAW stays CFA-binned (no demosaic — Nick: skip it); what opsin declines falls back to the old gamma-2 decode. Histograms and the spectral chart are opsin's panel and not ported yet.

## The attachment is the message (2026-09-12)

A row shows only its visual: a picture row is the preview band and nothing else (no body line is reserved), a code or text row shows the first three non-blank lines of its micro preview, a wave row is its card, and a kind with no visual shows its bare filename. The kind glyph, the size and the "tap for actions" hint are gone from the row; the size and the actions live in the details strip. Each visual is recorded per visible slot (`msg_attach_visuals`, like the wave bands): a tap inside it opens the viewer or the reader directly (or fetches, when the blob is not held), a tap on the rest of the row opens the actions strip as before.

The details strip for an attachment row (2026-09-12): the meta line leads with name, type, size and dims (`Msg::AttachStats`, `Msg::AttachKindName`), then the age and delivery state; the action row is reply, the file verb (fetch / play / save — never open, which is the visual's tap), delete. Every option on the strip is a real pill thru `draw_stub_pill_filled`, tinted by its verb; a stub such as beam back is a greyed pill with no hit. The stream filter pill is drawn before the row walk so fluor's under-blend keeps it above the rows, and its hit rect is re-asserted after the walk.

## Target shape: the chain carries text and pointers, nothing else (decided 2026-10-07; files BUILT the same day — see "The head" below)

Nick 2026-10-07: *"strip it all down, we can store the pdf or tiff or whatever in a wrapped vsf blob with a thumbnail but I'd keep that off chain. I'd keep the chain simply text, text formatting, links, pointers to waves and beams and pigeons and other blobs and any rich formatting should point to blobs beyond simple toka arrangement bytecode … similar to markdown."*

**On chain, a photon is only:** text; its formatting (toka arrangement bytecode, markdown-like, when it lands); link marks; and typed POINTERS — to a wave, a beam, a pigeon, or any other blob. Rich content beyond simple arrangement is itself a blob the bytecode points at.

**Off chain, an attachment is one wrapped VSF blob:** the file's metadata (name, kind, dims, size, the original's hash), its thumbnail tiers (the AV1 preview and the micro thumb), and the original bytes, byte-exact, chunked as today. Export unwraps; nothing is ever re-encoded.

**What moves off the row compared with today:** the sender's filename, `AttachMeta` (kind, dims, preview hash) and the ≤1730-byte micro thumb all ride the row now (vault fields, fleet page columns, friend wire fields). In the target they live in the wrapper.

**Decisions still open when this is built:**
- The instant picture. Today the micro thumb draws before any blob exists because it rides the row. Off chain, the wrapper's head (metadata + thumbnails) must be fetchable on its own and first — the manifest's companion — or the row shows a placeholder until it lands.
- What the pointer names. Naming the ORIGINAL's hash keeps de-duplication, byte-exact export and arrival verification; the wrapper then sits at an address derived from it. Naming the wrapper's hash instead ties identity to how it was wrapped (a re-made thumbnail would mint a new pointer).
- Embedded thumbnails (DNG and many TIFFs carry a camera-made preview): fast to extract, but the camera's rendering, not opsin's calibrated one — fine for a thumbnail tier, never for the viewer.
- It is a FLAG DAY (row format on the wire, at rest and in fleet pages), so time it after Android self-install has spread (3-4 of ~20 clients were current on 2026-10-06).

**Waves too** (Nick 2026-10-07: *"I'd do the same for waves so the convo loads fast and then the thumbnails and content itself dynamically loads after the convo is already up. otherwise the user is waiting 1/2s for large attachments."*): a wave row carries its recording pointer and its envelope thumbnail (the waveform drawn on the card) inline today. In the target the envelope moves into the recording's wrapper with the audio, and the row is a pointer.

**The load order that follows from all of it:** a conversation opens on its text and pointers alone — instantly, whatever it holds — and every thumbnail, envelope and picture fills in afterwards, off the UI thread, as each wrapper's head is read or fetched. No row ever waits on a blob to be laid out; a row whose picture has not arrived reserves its band and draws a placeholder in it, so nothing jumps when the picture lands.

## The head (flag day 2026-10-07, BUILT for files)

`types/attach_head.rs`. A file photon on the chain is now `AttachRef::pointer(original hash, size, role, head hash)` with an EMPTY name; everything else — the filename, the sniffed kind, dims, the micro thumb and the AV1 preview — lives in the HEAD, a small VSF blob (`AttachHead`, section `attach_head`) built and sealed on the prepare worker beside the original. The sender pushes the head first (it replaces the separate preview blob), then the original.

- **Identity and the braid.** The head is NOT part of a row's identity (`AttachRef::ident_bytes`, `same_identity`): identity bytes feed the key advance, the woven strands, the sync digest and the row key, and a build from before the head drops the unknown `fhd` field — had the head been identity, the two builds would derive different keys after every file photon. The hash chain pointer and ACK proof hash the raw decrypted payload, so they agree too. A copy that lost its head merges with the headed copy and adopts the head.
- **Hydration.** A headed row's `attach`, `preview` and runtime `head_name` are filled from its head (`ChatMessage::hydrate`), never stored, paged or sent — every writer checks `carries_inline_attach()`. The render asks for heads of rows it lays out (`head_wants`); a held head is read off-thread (`drain_head_wants` → `drain_heads_loaded`, which hydrates every row pointing at it), a missing one is fetched once per session on ANY network. Until then the row shows an ellipsis.
- **Previews.** A hydrated row's `preview_hash` is the head's own hash; the preview decode reads the preview bytes out of the head.
- **Replication.** The sweep arms heads on any network and originals on unmetered networks only.
- **Older builds** ignore `fhd` (VSF's normal parser skips undeclared fields) and see a nameless file row they can still fetch and save. Rows minted before the flag day keep their inline fields and render exactly as before.
- **Waves** already fit the shape: a recording and its envelope tensor are blobs the rows point at, and their thumbnails derive off-thread. Only the legacy inline `envelope` column remains, written by nothing new.


## The wrapped original (2026-10-17, BUILT for files; the raw-form window v122–v145 closed at v146)

Nick 2026-10-17: the original should carry its own identity — the VSF header `hb` is "literally what hb is for". `storage/wrapped.rs`.

- **The document.** One unsigned VSF document per original: section `attach_orig` with `rh` (hb) = BLAKE3 of the raw bytes and `data` = `v(b'b', raw)`, VSF's standard binary blob (its length is in BITS — `vb4⦉800⦊` for 100 bytes). No thumbnails (they live in the head), no signer.
- **Its identity is its header `hb`**: BLAKE3 over the whole document with only the hb slot zeroed, the hash VSF computes last. That one value addresses the vault entry, names the blob on the wire (`attach_req`, `attach_blob`/`attach_manifest`/`attach_chunk`), and verifies a fetched copy by itself; a chunked one verifies by streaming (`StreamVerifier`: the slot is found in the first chunk's header and zeroed there).
- **Deterministic.** The header time is the CONTENT's own time when known — a photo's capture, a recording's start — never the moment of wrapping and never a filesystem mtime (Nick: "if known. Optional but highly recommended"). Unknown → omitted. So the same content always wraps to the same bytes and the same hb, whoever wraps it; dedup and the device-removal have-set keep working across devices and senders. (Today files wrap with no time; reading capture times from the bytes is the next increment.)
- **Three row forms, one address.** A row carries `fh` (identity) and, when its original is wrapped, `fw` (rarangi `file_wrap`, history-page `file_wrap`). The ADDRESS — the name the original is stored, asked for, served, pushed, tracked and shredded under — is `fw.unwrap_or(fh)` (`AttachRef::addr`):
  - `fw` absent: the raw form (before v122, or a send whose wrap failed). `fh` is the raw BLAKE3 and the address.
  - `fw` ≠ `fh`: v122–145. `fh` is the raw BLAKE3, kept as identity forever (the row's key, digest and braid ingredient never move — golden tests in row_control.rs, contacts.rs and types/conversation.rs); `fw` is the address.
  - `fw` = `fh`: v146 on. The wrapper hb is identity and address alike.
  Identity reads `fh` alone (`ident_bytes`, `same_identity`; test `wrapper_hb_is_metadata_not_identity`).
- **At rest: one copy, under its address.** The wrapper is stored under its hb (one value, or chunks + manifest); nothing points at it from the raw hash. `blob_load(addr)` returns the ORIGINAL — the bytes when they hash to the name, else the wrapper verified (hb, then the payload against `rh`) and unwrapped — so the viewer, Save, playback, export and the reader read originals by the row's address. `blob_write_file` (Save, drag-out, bridge landing) writes the original byte-exact. `blob_load_wire` returns the stored bytes as they are, for a push or a serve only.
- **On the wire.** The sender pushes the wrapper under its hb; a receiver checks the bytes bind to the name (`blob_binds`), stores them, and once the blob is whole checks it again (`wrapper_landed_ok`: a wrapper verified, a raw blob hashed — one that fails is deleted and asked for anew). Progress, `attach_have` and the re-sniff speak the address. A serve answers by the name asked: the stored bytes (`blob_load_wire`), or "not held".
- **The re-wrap pass (v146).** A v122–145 row whose wrapper is not held here but whose raw copy is (one an older build delivered by `fh`, or one kept raw) gets its wrapper rebuilt before the replication sweep arms anything: `wrap(raw, None)` reproduces the exact document those builds made, and it is stored only when its hb is the row's `fw` (`storage::rewrap_raw_copies`, run by the attach worker from `rewrap_gate`). The raw copy is never deleted by the pass; a tombstone shreds both names (`AttachRef::stored_names`).
- **Raw serving ended at v146.** v122–145 carried a raw→hb alias in the vault, served raw requests by unwrapping from memory, and alternated a fetch's ask between the hb and the raw hash. All three are gone: a v145 build asking by `fh` for a v122–145 row gets "not held" and finds the wrapper on its next ask, and a v146 row (`fh` = hb) is not readable as a file by builds before v146 — they update to read it. Alias entries written by v122–145 are left in the vault, unread.
- **Not yet wrapped:** wave recordings and envelopes, pigeons and heads keep their raw form for now.
