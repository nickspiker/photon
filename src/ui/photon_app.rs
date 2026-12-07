//! [`PhotonApp`]: the [`fluor::host::app::FluorApp`] impl that hosts Photon on desktop. Owns the app state machine (`AppState`), network handles, contact list, and the per-screen widgets (Launch / Ready / Searching / Conversation), drawing the chrome (perimeter, shadow, window buttons, app-icon orb) plus each screen's content, and routing cross-thread wake-ups thru `FluorApp::on_user_event` with the [`super::PhotonEvent`] payload.
//! This root file holds the struct, its shared helper fns/types, and the small impls (constructor, `Container`, `Default`); the method bodies live in the per-concern child modules declared below.

use super::chromatic_wave::{chromatic_wave, chromatic_wave_clipped};
// pub(crate) so every photon_app submodule inherits tr/Msg thru its `use super::*`.
pub(crate) use super::lang::{tr, Msg};
use super::launch_layout::{AttestBlockLayout, LaunchLayout};
use super::photon_logo::{paint_photon_logo, paint_photon_logo_clipped};
use super::ready_layout::ReadyLayout;
use super::settings_layout::SettingsLayout;
use super::state::{AppState, LaunchState, SettingsPage};
use super::theme;
use super::PhotonEvent;
#[cfg(not(target_os = "android"))]
use crate::network::fgtw::get_machine_fingerprint;
use crate::network::fgtw::PeerStore;
use crate::network::{
    ClutchCeremonyResult, ClutchKemEncapResult, ClutchKeygenResult, HandleQuery, QueryResult,
};
use fluor::text::TextStyle;
// Types used by the CLUTCH ceremony + message machinery extracted from app.rs (referenced bare in those blocks).
use crate::network::status::AckRequest;
use crate::types::{ChatMessage, ContactId, FriendshipChains, FriendshipId};
use fluor::canvas::PixelRect;
use crate::ui::{Canvas, Depth, Px};
use fluor::pixel::Pixel;
use fluor::coord::Coord;
use fluor::event::{
    CursorIcon, ElementState, Event, Ime, Key, MouseButton, MouseScrollDelta, NamedKey,
};
use fluor::geom::Viewport;
use fluor::host::app::{Context, EventResponse, FluorApp};
use fluor::host::chrome::{self, ResizeEdge};
use fluor::host::chrome_widget::DefaultChrome;
use fluor::host::widget::{self, Container, TabDir, Widget};
use fluor::paint::{self, HitId, HIT_BLOCK, HIT_NONE};
use fluor::widgets::BlinkTimer;
/// fluor's widgets at Photon's depth ([`Px`]): `with_depth` builds them (`new` is the 8-bit constructor), the same construction `new` makes at 8 bits.
type Button = fluor::widgets::Button<Px>;
/// See [`Button`].
type Textbox = fluor::widgets::Textbox<Px>;
/// See [`Button`].
type Dropdown = fluor::widgets::Dropdown<Px>;
/// See [`Button`].
type MultiTextbox = fluor::widgets::MultiTextbox<Px>;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fluor::host::WakeSender;

// The method bodies live in per-concern child modules: each is a further `impl PhotonApp` (plus the `FluorApp` trait impl in `driver`) over this same struct, glob-importing the root's items via `use super::*;`.
mod addr_book;
mod attachments;
mod viewer;
mod bridge;
mod wave_ui;
mod group_wave;
mod wave_field;
mod ceremony;
mod era;
mod bonds;
mod conversation;
mod conv_panel;
mod drafts;
mod molecules;
mod group_avatar;
#[cfg(any(target_os = "android", target_os = "linux", target_os = "windows"))]
pub mod root_conversion;
mod devices;
mod holdings;
mod security;
mod join;
mod alias;
mod space;
mod keep;
mod ideas;
mod octopus;
mod driver;
mod input;
mod launch;
mod manage;
/// The headless lifeline pump (docs/headless-lifeline.md) — pub so main.rs can enter it instead of fluor's run_app.
#[cfg(all(unix, not(target_os = "android")))]
pub mod lifeline;
pub mod headless_api;
mod app_core;
mod messaging;
mod music_play;
mod peers;
mod peer_release;
mod protocol;
mod render;
mod replay;
mod rows_load;
mod settings;
mod status;
mod sync;

/// How long after a `[`/`]` release we still treat the bracket as "held" for chord purposes. X11 fires a synthetic Release for the held bracket the instant the action key is pressed; this grace absorbs that round-trip so chords fire reliably.
const CHORD_RELEASE_GRACE: Duration = Duration::from_millis(40);

/// Deploy version = the crate's MINOR number, baked in at compile time. The scheme: `major.minor.patch` where `deploy.sh` bumps the MINOR and ships `X.Y.0` (patch 0 is RESERVED for releases), and every dev publish bumps the PATCH (≥1, reset to 1 after each release). The dozenal display cues off the minor; a dev build appends `.patch` (also dozenal).
fn deploy_version() -> u32 {
    env!("CARGO_PKG_VERSION_MINOR").parse().unwrap_or(0)
}

/// Dev-publish patch counter — 0 on a release build (`X.Y.0`), ≥1 on any published dev build.
fn dev_patch() -> u32 {
    env!("PHOTON_VERSION_PATCH").parse().unwrap_or(0)
}

/// A manifest version tuple, BASE-AWARE (fmt_num honours the dozenal/decimal toggle — Nick 2026-09-02: version numbers respect the selected units): major omitted while 0, `.patch` only when ≥1 — the same omissions the wire uses.
/// Re-render a device's `about_string()` at THIS screen's base (Nick 2026-09-08: numerals honour the user's choice, everywhere). The version rides the pong tail as a minted string — always arabic, since `about_string` formats `env!` constants — so the render edge parses its leading `v<maj>.<min>.<pat>` back to numbers and re-renders them through `fmt_num`. The commit hex and `os arch` are identifiers, not numerals, and pass thru untouched. Anything that doesn't parse (a future format, a truncated tail) is shown verbatim rather than mangled.
pub(crate) fn about_line_display(about: &str) -> String {
    let Some((ver, rest)) = about.split_once(' ') else {
        return about.to_string();
    };
    let Some(digits) = ver.strip_prefix('v') else {
        return about.to_string();
    };
    let parts: Vec<&str> = digits.split('.').collect();
    let [maj, min, pat] = parts[..] else {
        return about.to_string();
    };
    match (maj.parse::<usize>(), min.parse::<usize>(), pat.parse::<usize>()) {
        (Ok(maj), Ok(min), Ok(pat)) => {
            format!("v{} {}", dozenal_version_tuple((maj, min, pat)), rest)
        }
        _ => about.to_string(),
    }
}

fn dozenal_version_tuple(v: (usize, usize, usize)) -> String {
    let (maj, min, pat) = v;
    let mut s = String::new();
    if maj > 0 {
        s.push_str(&crate::fmt_num(maj as u32));
        s.push('.');
    }
    s.push_str(&crate::fmt_num(min as u32));
    if pat > 0 {
        s.push('.');
        s.push_str(&crate::fmt_num(pat as u32));
    }
    s
}

/// The displayed version, BASE-AWARE via fmt_num: minor, plus `.patch` when this is a dev build (patch ≥ 1 — releases are always X.Y.0 and show bare). Dozenal glyphs need the Oxanium face at the draw site; decimal renders anywhere.
fn version_dozenal_glyphs() -> String {
    let mut s = crate::fmt_num(deploy_version());
    let p = dev_patch();
    if p > 0 {
        s.push('.');
        s.push_str(&crate::fmt_num(p));
    }
    s
}

/// Spell `n` in dozenal digit names, most-significant first (e.g. dozenal `21` → "Zilor Zila"). The written-out companion to [`dozenal_glyphs`].
/// Number of pips in each posture meter (Security / Recovery): low / medium / high. Kept for the dedicated Security page after the meters were pulled off the Ready strip (they read as ambient noise there).
#[allow(dead_code)]
const POSTURE_PIPS: usize = 3;

/// Filled-pip colour for a meter showing `filled` of [`POSTURE_PIPS`].
#[allow(dead_code)]
fn posture_colour(filled: usize) -> u32 {
    match filled {
        0 | 1 => *theme::POSTURE_LOW_COLOUR,
        2 => *theme::POSTURE_MID_COLOUR,
        _ => *theme::POSTURE_HIGH_COLOUR,
    }
}

/// Security and Recovery posture for the current identity — each a count of filled pips out of [`POSTURE_PIPS`]. Two orthogonal axes, surfaced on the Ready-screen bottom strip: * Security — how hard it is for an attacker to steal or forge this identity. Bounded by the device root. Today every platform derives `device_secret` from a *readable* fingerprint (Linux machine-id, Windows MachineGuid, macOS IOPlatformUUID), so same-privilege code can lift it: 1 pip everywhere. A root-gated firmware fact would be 2; a hardware enclave or PIPE, 3.
/// * Recovery — how hard it is for the *owner* to lose this identity for good. For a single device it is whether the root survives a factory reset: macOS's IOPlatformUUID is firmware and re-derives after a wipe (2); Linux machine-id, Windows MachineGuid and Android's key root (which folds in the wipe-volatile ANDROID_ID, while its plate survives the wipe) are reset-volatile (1). Device redundancy (Mirrored), a durable anchor (desktop/PIPE) and social vouching raise this toward 3.
///
/// This is the single seam multi-device, vouching and PIPE plug into: they change what this returns and nothing else.
#[allow(dead_code)]
/// The Fleet page's name for what a device says its hardware is (fgtw::fleet::plate constants). Hardware names, not translated: they are the names of the things.
fn plate_kind_words(kind: u8) -> &'static str {
    use fgtw::fleet::plate;
    match kind {
        plate::FILE => "machine id file",
        plate::FIRMWARE => "firmware id",
        plate::WIDEVINE => "Widevine + signing key",
        plate::TPM_EK => "TPM",
        plate::PIPE => "PIPE",
        _ => "unknown",
    }
}

/// The posture the dedicated Security page will show: (security, recovery) pips; kept for that page, as POSTURE_PIPS is.
#[allow(dead_code)]
fn identity_posture() -> (usize, usize) {
    let security = 1; // readable root on every platform today
    #[cfg(target_os = "macos")]
    let recovery = 2; // IOPlatformUUID is firmware — survives a factory reset
    // Android: the plate survives a factory wipe but the key root folds ANDROID_ID in and rotates with it, so a wiped phone pairs again from a sibling.
    #[cfg(not(target_os = "macos"))]
    let recovery = 1; // software / reset-volatile root, single device
    (security, recovery)
}

/// Signed distance from `(px,py)` to the capsule of radius `r` around segment `a→b`. Negative inside. The projection parameter `h` is clamped to `[0,1]` because that IS the capsule SDF — the closest point on a finite segment — not a defensive bound.
fn dist_to_capsule(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, r: f32) -> f32 {
    let (pax, pay) = (px - ax, py - ay);
    let (bax, bay) = (bx - ax, by - ay);
    let denom = bax * bax + bay * bay;
    let h = if denom > 0.0 {
        // WHY/PROOF: the projection onto a SEGMENT, not a line — the nearest point lies between the endpoints, so the parameter is held to [0, 1] by definition.
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (dx, dy) = (pax - bax * h, pay - bay * h);
    (dx * dx + dy * dy).sqrt() - r
}

/// Draw an hourglass (two triangles meeting at a central point) centred at `(cx,cy)`, `size` px tall-ish, rotated `angle_deg`, in `colour` (α+darkness). SDF over the six capsule edges with a 1-pixel AA band; composes via `under()`. Port of the legacy search-in-flight icon.
fn draw_hourglass(canvas: &mut Canvas, cx: f32, cy: f32, size: f32, angle_deg: f32, colour: u32) {
    use fluor::pixel::{Blend, BlendMode};
    let scale = size / 1000.0;
    let radius = (83.0 * scale) * 0.5; // stroke half-width
    let (hw, hh) = (300.0 * scale, 400.0 * scale);
    let a = (-angle_deg).to_radians();
    let (cos_a, sin_a) = (a.cos(), a.sin());
    // Six edges: top triangle (base + two sides to the centre apex) and bottom triangle (mirror).
    let edges = [
        ((-hw, -hh), (hw, -hh)),
        ((-hw, -hh), (0.0, 0.0)),
        ((hw, -hh), (0.0, 0.0)),
        ((-hw, hh), (hw, hh)),
        ((-hw, hh), (0.0, 0.0)),
        ((hw, hh), (0.0, 0.0)),
    ];
    let (w, h) = (canvas.width, canvas.height);
    let half = (size * 0.5 + 2.0) as isize;
    let x0 = (cx as isize - half).max(0) as usize; // WHY/PROOF: a mark near the canvas edge extends past it (negative isize), and the usize cast would wrap
    let x1 = ((cx as isize + half).max(0) as usize).min(w); // (offscreen edge — see above)
    let y0 = (cy as isize - half).max(0) as usize; // (offscreen edge — see above)
    let y1 = ((cy as isize + half).max(0) as usize).min(h); // (offscreen edge — see above)
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    canvas.damage.add_bounds(x0, y0, x1, y1);
    // The authored 8-bit colour at Photon's depth: its darkness, and its α to scale by coverage.
    let colour = Px::from_g2t8(colour);
    let dark = colour.rgb();
    let base_a = colour.alpha();
    for py in y0..y1 {
        let row = py * w;
        for px in x0..x1 {
            // Inverse-rotate the sample into the hourglass's local frame.
            let dx = px as f32 + 0.5 - cx;
            let dy = py as f32 + 0.5 - cy;
            let lx = dx * cos_a - dy * sin_a;
            let ly = dx * sin_a + dy * cos_a;
            let mut d = f32::MAX;
            for ((ax, ay), (bx, by)) in edges {
                let e = dist_to_capsule(lx, ly, ax, ay, bx, by, radius);
                if e < d {
                    d = e;
                }
            }
            // Coverage AA across a 1px band at the zero level set (clamped to [0,1] — it's coverage, the algorithm).
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let alpha = (base_a as f32 * cov) as u32;
            if alpha == 0 {
                continue;
            }
            let idx = row + px;
            canvas.pixels[idx] = canvas.pixels[idx].under(dark.with_alpha(alpha), BlendMode::Normal);
        }
    }
}

/// Draw an upward-pointing arrowhead (a filled 4-vertex chevron) centred at (cx, cy), sized to a `size`×`size` box — the send-button glyph, painted BEFORE its pill (fluor is front to back: the pill then lands under the glyph). The four vertices: apex (top centre), right wing tip, bottom notch (centre, pulled up so it reads as a chevron with thickness, not a solid triangle), left wing tip. `colour` is α+darkness packed. Composites UNDER whatever is already painted (an overlay drawn earlier stays on top of it). Crucially it does NOT touch the hit map: the pill already stamped the full silhouette, so the hover overlay (which wrap-adds a FILL-calibrated delta onto every hit-id pixel) tints only the pill, never the near-white glyph. Stamping the glyph's hit id here cooked the hover — don't. Coverage feathers the 1px boundary against the actual pill colour; `colour`'s α scales the glyph.
fn draw_up_arrowhead(canvas: &mut Canvas, cx: f32, cy: f32, size: f32, colour: u32) {
    // Geometry as fractions of the box: apex up top, wings at the bottom corners, notch pulled up so the shape is a chevron (^) with visible thickness.
    let half_w = size * 0.42;
    let top = cy - size * 0.34; // apex
    let bot = cy + size * 0.30; // wing tips
    let notch = cy + size * 0.02; // bottom-centre notch (above the wing tips)
    let verts = [
        (cx, top),
        (cx + half_w, bot),
        (cx, notch),
        (cx - half_w, bot),
    ];

    let (w, h) = (canvas.width, canvas.height);
    let x0 = (cx - half_w - 1.0).floor() as usize;
    let x1 = ((cx + half_w + 1.0).ceil() as usize).min(w);
    let y0 = (top - 1.0).floor() as usize;
    let y1 = ((bot + 1.0).ceil() as usize).min(h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    canvas.damage.add_bounds(x0, y0, x1, y1);
    // The glyph's base α; coverage scales it for the under-composite.
    let colour = Px::from_g2t8(colour);
    let glyph_a = colour.alpha() as f32 / Px::ONE as f32;

    // Even-odd inside test + distance-to-nearest-edge for 1px coverage AA.
    let inside = |px: f32, py: f32| -> bool {
        let mut wind = false;
        let mut j = verts.len() - 1;
        for i in 0..verts.len() {
            let (xi, yi) = verts[i];
            let (xj, yj) = verts[j];
            if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
                wind = !wind;
            }
            j = i;
        }
        wind
    };
    let edge_dist = |px: f32, py: f32| -> f32 {
        let mut best = f32::MAX;
        let mut j = verts.len() - 1;
        for i in 0..verts.len() {
            let (xi, yi) = verts[i];
            let (xj, yj) = verts[j];
            let (ex, ey) = (xj - xi, yj - yi);
            let len2 = ex * ex + ey * ey;
            let t = if len2 > 0.0 {
                // WHY/PROOF: the projection onto a SEGMENT, not a line — the nearest point lies between the endpoints, so the parameter is held to [0, 1] by definition.
                (((px - xi) * ex + (py - yi) * ey) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (dx, dy) = (px - (xi + t * ex), py - (yi + t * ey));
            best = best.min((dx * dx + dy * dy).sqrt());
            j = i;
        }
        best
    };

    for py in y0..y1 {
        let row = py * w;
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let d = edge_dist(fx, fy);
            // Coverage: 1.0 solidly inside; feather ONLY the 1px boundary band. (The old code faded interior pixels by edge distance too, carving a translucent groove along every inner edge — the "hollow" look. Interior = fully covered.)
            let cov = if inside(fx, fy) {
                (d + 0.5).min(1.0)
            } else {
                // WHY/PROOF: coverage is a fraction of a pixel — inside the shape it saturates to 1, outside to 0; the clip is the anti-aliasing ramp itself.
                (0.5 - d).clamp(0.0, 1.0)
            };
            if cov <= 0.0 {
                continue;
            }
            let a = cov * glyph_a;
            if a <= 0.0 {
                continue;
            }
            let idx = row + px;
            // Composite UNDER what is already here (fluor is front to back): the glyph is painted BEFORE its pill, so the pill lands under it and feathers the AA edge against whatever pill colour follows. Does NOT touch the hit map: the pill's silhouette stamp covers here, so the hover overlay tints only the pill.
            let glyph = colour.rgb().with_alpha((a * Px::ONE as f32).round() as u32);
            canvas.pixels[idx] = fluor::pixel::Blend::under(canvas.pixels[idx], glyph, fluor::BlendMode::Normal);
        }
    }
}

/// Draw a check mark centred at (cx, cy) in a `size`×`size` box — the send button's glyph while an EDIT is armed (commit-the-correction, visually distinct from the send arrowhead by shape AND colour). Same contract as `draw_up_arrowhead`: a filled polygon (two stroke arms as one 6-vertex even-odd shape), composited under what is already painted and BEFORE its pill, 1px boundary feather, NEVER touches the hit map. A drawn primitive, not text — the Android font lacks the glyph codepoints (the "→ rendered blank" lesson at the send button's construction site).
fn draw_check_mark(canvas: &mut Canvas, cx: f32, cy: f32, size: f32, colour: u32) {
    // The two arms as a closed hexagon (unit box, y down): short arm down-right, long arm up-right, ~0.16 stroke weight.
    let p = |u: f32, v: f32| (cx + (u - 0.5) * size, cy + (v - 0.5) * size);
    let verts = [
        p(0.08, 0.52),
        p(0.38, 0.82),
        p(0.92, 0.24),
        p(0.79, 0.12),
        p(0.38, 0.57),
        p(0.20, 0.40),
    ];

    let (w, h) = (canvas.width, canvas.height);
    let x0 = (cx - size * 0.5 - 1.0).floor() as usize;
    let x1 = ((cx + size * 0.5 + 1.0).ceil() as usize).min(w);
    let y0 = (cy - size * 0.5 - 1.0).floor() as usize;
    let y1 = ((cy + size * 0.5 + 1.0).ceil() as usize).min(h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    canvas.damage.add_bounds(x0, y0, x1, y1);
    let colour = Px::from_g2t8(colour);
    let glyph_a = colour.alpha() as f32 / Px::ONE as f32;
    let inside = |px: f32, py: f32| -> bool {
        let mut wind = false;
        let mut j = verts.len() - 1;
        for i in 0..verts.len() {
            let (xi, yi) = verts[i];
            let (xj, yj) = verts[j];
            if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
                wind = !wind;
            }
            j = i;
        }
        wind
    };
    let edge_dist = |px: f32, py: f32| -> f32 {
        let mut best = f32::MAX;
        let mut j = verts.len() - 1;
        for i in 0..verts.len() {
            let (xi, yi) = verts[i];
            let (xj, yj) = verts[j];
            let (ex, ey) = (xj - xi, yj - yi);
            let len2 = ex * ex + ey * ey;
            let t = if len2 > 0.0 {
                // WHY/PROOF: the projection onto a SEGMENT, not a line — the nearest point lies between the endpoints, so the parameter is held to [0, 1] by definition.
                (((px - xi) * ex + (py - yi) * ey) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (dx, dy) = (px - (xi + t * ex), py - (yi + t * ey));
            best = best.min((dx * dx + dy * dy).sqrt());
            j = i;
        }
        best
    };
    for py in y0..y1 {
        let row = py * w;
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let d = edge_dist(fx, fy);
            let cov = if inside(fx, fy) {
                (d + 0.5).min(1.0)
            } else {
                // WHY/PROOF: coverage is a fraction of a pixel — inside the shape it saturates to 1, outside to 0; the clip is the anti-aliasing ramp itself.
                (0.5 - d).clamp(0.0, 1.0)
            };
            if cov <= 0.0 {
                continue;
            }
            let a = cov * glyph_a;
            if a <= 0.0 {
                continue;
            }
            let idx = row + px;
            // Composite UNDER what is already here (fluor is front to back): the glyph is painted BEFORE its pill, so the pill lands under it and feathers the AA edge against whatever pill colour follows. Does NOT touch the hit map: the pill's silhouette stamp covers here, so the hover overlay tints only the pill.
            let glyph = colour.rgb().with_alpha((a * Px::ONE as f32).round() as u32);
            canvas.pixels[idx] = fluor::pixel::Blend::under(canvas.pixels[idx], glyph, fluor::BlendMode::Normal);
        }
    }
}

/// Ceremony-id mismatches in a row that mark a key exchange as wedged (see break_wedged_ceremonies). Three: one or two are a response from a round already replaced, crossing in flight; a steady run is a pair that will never agree unaided.
const CEREMONY_MISMATCH_LIMIT: u8 = 3;

/// One CLUTCH round's lifetime, eagle-time. 5 min: a relay ceremony (offer+KEM+proof, each a 5-30s store-and-forward hop) can run 1-2 min, and the round's keys must stay valid the whole time. Everything that judges a round or its owner "stale" shares this clock: the re-key sweep, the resume round-restore, and the §4.2 responder-exception ownership gate.
const CLUTCH_ROUND_TTL_OSC: i64 = 300 * vsf::OSCILLATIONS_PER_SECOND as i64;
/// Cap on the presence-sweep interval while ANY validated direct path is held. The presence ping doubles as the NAT keepalive for that path (its ack refreshes the mapping), and NAT UDP mappings — especially CGNAT — expire well under a minute, so the idle/deep taper would silently kill a live direct path mid-session (the app keeps believing it for up to PATH_TTL while the mapping is already dead). Clamping to 20s keeps held paths warm under common NAT timeouts. Only ever makes the sweep *more* frequent, never less, so presence liveness is unaffected. Supersedes the never-wired `traverse::session::keepalive_due`.
const VALIDATED_PATH_KEEPALIVE: std::time::Duration = std::time::Duration::from_secs(20);

/// One deterministic aesthetic channel in `[0, 1]` from a relationship digest: `blake3(name ‖ digest)`, first 8 bytes as u64, divided by `u64::MAX`. Same convention as chirp's `channel_unit` (the chime derivation) — duplicated here rather than imported because chirp is desktop-gated and colour must build on every target. Keep the two in lockstep.
fn aesthetic_channel_unit(name: &str, digest: &[u8; 32]) -> f32 {
    let mut h = blake3::Hasher::new();
    h.update(name.as_bytes());
    h.update(digest);
    let mut out = [0u8; 8];
    out.copy_from_slice(&h.finalize().as_bytes()[..8]);
    (u64::from_le_bytes(out) as f64 / u64::MAX as f64) as f32
}

/// The relationship digest for party `p` as seen alongside `other`: `spaghettify(p ‖ other)`. One derivation feeds ears and eyes: the chime uses (sender ‖ receiver), colours use (party ‖ other) — both devices agree on a party's colour within a conversation, and nothing links a party across conversations.
fn relationship_digest(p: &[u8; 32], other: &[u8; 32]) -> [u8; 32] {
    let mut input = [0u8; 64];
    input[..32].copy_from_slice(p);
    input[32..].copy_from_slice(other);
    ihi::spaghettify(&input)
}

/// A GROUP member's colour digest (docs/molecules.md D14): `spaghettify(molecule_id ‖ author)` — keyed on the group, not on the viewer, so every member sees the same colour for the same person.
fn molecule_digest(gid: &crate::types::molecule::MoleculeId, author: &[u8; 32]) -> [u8; 32] {
    relationship_digest(&gid.0, author)
}

/// A conversation's list avatar: a pie of its standing members' gradients — each slice is `gradient_avatar_rgb` from that person's own seed, the gradient their own row wears — so the row reads as "these people" without an orb of its own. One member = its whole gradient; none = the conversation's `fallback`.
fn molecule_avatar_rgb(seeds: &[u64], fallback: u64, diam: usize) -> Vec<u8> {
    if seeds.is_empty() {
        return gradient_avatar_rgb(fallback, diam);
    }
    let slices: Vec<Vec<u8>> = seeds.iter().map(|s| gradient_avatar_rgb(*s, diam)).collect();
    if slices.len() == 1 {
        return slices.into_iter().next().unwrap();
    }
    let n = slices.len() as f64;
    let mut out = vec![0u8; diam * diam * 3];
    let c = (diam as f64 - 1.0) * 0.5;
    for py in 0..diam {
        for px in 0..diam {
            let ang = (py as f64 - c).atan2(px as f64 - c) + std::f64::consts::PI; // 0..2π, first slice starts at the left
            // WHY/PROOF: atan2 returns π on the negative x-axis, so `ang` reaches exactly 2π and the slice index reaches n — one past the last slice; that edge belongs to the last slice.
            let k = ((ang / (2.0 * std::f64::consts::PI)) * n).floor().min(n - 1.0) as usize; // ang ≥ 0, so only the top edge needs holding
            let i = (py * diam + px) * 3;
            out[i..i + 3].copy_from_slice(&slices[k][i..i + 3]);
        }
    }
    out
}

/// Encode a LINEAR VSF RGB triple (party/relationship colours arrive already-linear, not γ2-encoded) for the framebuffer, matching theme.rs's display doctrine: macOS ships raw into its VSF-ICC-tagged surface; every other platform converts VSF→Rec.2020 primaries with a sqrt (γ2) transfer — never the sRGB OETF. Then fluor's α+darkness storage.
fn vsf_rgb_to_stored(rgb_vsf: [f32; 3]) -> u32 {
    // macOS: surface is ICC-tagged VSF RGB, so sqrt-encode the raw linear value (γ2) with no matrix.
    #[cfg(target_os = "macos")]
    let out = rgb_vsf;
    // Android + Linux/Windows: VSF → Rec.2020 primaries (E→D65 baked in), then sqrt.
    #[cfg(not(target_os = "macos"))]
    let out = vsf::colour::convert::apply_matrix_3x3_f32(&vsf::colour::VSF_RGB2REC2020, &rgb_vsf);
    // WHY/PROOF: packed into a u32 next, and a u32 cast saturates at 2^32 not 255 — an out-of-gamut channel would bleed into its neighbour; clipped first, √x × 255 ≤ 255.
    let e = |x: f32| (x.clamp(0.0, 1.0).sqrt() * 255.0).round() as u32;
    fluor::theme::dark(fluor::theme::fmt(fluor::theme::from_gamma2(
        (e(out[0]) << 16) | (e(out[1]) << 8) | e(out[2]),
    )))
}

/// Self renders in the system's achromatic anchor: VSF grey (0.5, 0.5, 0.5) — photopic Y = 0.5 like every contact colour, zero chroma. It is literally the chroma-0 point of every party's colour ray (Illuminant-E neutral, so a hair warm on a D65 display — that's equal-energy white, the pipeline's honest neutral).
fn self_colour() -> u32 {
    vsf_rgb_to_stored([0.5; 3])
}

/// Deterministic per-party text colour: a point drawn UNIFORMLY from the Y = 0.5 slice of the VSF RGB cube, fed by the relationship digest (`spaghettify(party ‖ other)` — the same digest family as the chime, so ears and eyes derive from one relationship).
///
/// Brightness is locked at photopic Y = 0.5 LINEAR — Nick's definition (2026-10-06): "if 100 watts of illuminant E hit that surface, 50 watts get reflected" — via the spectral pipeline (Stockman & Sharpe 2000 10° cone fundamentals, LMS2PHOTOPIC). Photopic Y is linear in linear RGB, so the legal colours form a plane slicing the cube; its grey point (0.5, 0.5, 0.5) is self.
/// WITHIN that slice the draw is uniform by AREA (Nick 2026-10-06: "take the VSF RGB triangle and pick any point within uniform at random, not sure why we are clipping some to the edge and skewing away from grey") — the earlier hue-ray scheme walked every colour out toward the gamut wall with a √ chroma bias, so the population hugged the edges and the wall's distance varied by hue. Uniform area needs no bias: most of a 2-D region's area lies away from its centre, so few draws land greyish on their own, and no hue is stretched.
/// The region is the slice of the VSF cube INTERSECTED with the slice of the Rec.2020 cube (the display gamut every non-mac surface is tagged with; macOS ships raw VSF and the intersection only costs it a sliver), so a drawn colour never clips on the panel and arrives with its hue intact. Sampling is rejection over the slice's bounding square with digest-deterministic draws — the same digest always yields the same colour on every device.
fn party_colour(digest: &[u8; 32]) -> u32 {
    vsf_rgb_to_stored(party_rgb(digest))
}

/// The party's colour at FULL brightness: its own linear VSF RGB scaled up until its brightest channel reaches white in whichever cube is nearer (the VSF cube, and the Rec.2020 cube the panel is tagged with), so the hue and saturation are kept and nothing goes past diffuse white (VSF white, g2t 0xC2).
/// Grey (self, or a greyish draw) becomes white; a blue that reads dark at Y = 0.5 becomes the most vivid blue the panel can show at that chromaticity. The delivery ring's "they hold it" wedge (Nick 2026-11-19: "sent, whatever the bright version of their colour is").
fn party_colour_bright(digest: &[u8; 32]) -> u32 {
    vsf_rgb_to_stored(brightest(party_rgb(digest)))
}

/// A linear VSF RGB colour scaled along its own ray until it first meets white: the largest k with every VSF channel of k·rgb at most VSF white's (1), and every Rec.2020 channel at most what VSF white itself puts on that channel.
/// The Rec.2020 bound is white's, not the cube's: VSF white (illuminant E, no adaptation) lands a hair outside the Rec.2020 cube, so the cube would stop grey short of white, while white's own channels are the level the theme's WHITE is drawn at.
/// Photopic Y is linear in rgb and every party colour sits at Y = 0.5 inside both cubes, so the peak ratio is positive and at most 1, and k ≥ 1: this only ever brightens.
fn brightest(rgb: [f32; 3]) -> [f32; 3] {
    let to_wide = |c: [f32; 3]| vsf::colour::convert::apply_matrix_3x3_f32(&vsf::colour::VSF_RGB2REC2020, &c);
    let (wide, white) = (to_wide(rgb), to_wide([1.; 3]));
    let peak = (0..3).fold(0f32, |m, i| m.max(rgb[i]).max(wide[i] / white[i]));
    [rgb[0] / peak, rgb[1] / peak, rgb[2] / peak]
}

/// The party's colour as LINEAR VSF RGB, before any display encoding: the draw [`party_colour`] describes.
fn party_rgb(digest: &[u8; 32]) -> [f32; 3] {
    use vsf::colour::convert::vsf_rgb_to_photopic_f32;
    // Display gamut for the ray clip is Rec.2020 now (colour doctrine: assume wide-gamut, tag BT.2020) — clipping against sRGB needlessly muted saturated party colours a wide panel can actually show. macOS ships raw VSF so its own gamut IS the VSF cube (the first clip already covers it); Rec.2020 is the honest shared display target for the rest.
    use vsf::colour::VSF_RGB2REC2020;

    // Luminance gradient w: photopic Y is linear in rgb, so evaluating the canonical pipeline on the three axes yields the plane normal. Tracks any future vsf observer changes automatically.
    let w = [
        vsf_rgb_to_photopic_f32(1.0, 0.0, 0.0),
        vsf_rgb_to_photopic_f32(0.0, 1.0, 0.0),
        vsf_rgb_to_photopic_f32(0.0, 0.0, 1.0),
    ];
    // Orthonormal basis (u, v) spanning the iso-luminance plane: u ⊥ w chosen with zero blue component, v = w × u.
    let norm = |a: [f32; 3]| {
        let n = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
        [a[0] / n, a[1] / n, a[2] / n]
    };
    let u = norm([w[1], -w[0], 0.0]);
    let v = norm([
        w[1] * u[2] - w[2] * u[1],
        w[2] * u[0] - w[0] * u[2],
        w[0] * u[1] - w[1] * u[0],
    ]);

    // Column-major 3x3 apply (matches vsf's matrix layout).
    let apply = |m: &[f32; 9], p: [f32; 3]| -> [f32; 3] {
        [
            m[0] * p[0] + m[3] * p[1] + m[6] * p[2],
            m[1] * p[0] + m[4] * p[1] + m[7] * p[2],
            m[2] * p[0] + m[5] * p[1] + m[8] * p[2],
        ]
    };
    let grey = [0.5f32; 3];
    // Every point of the unit cube lies within √3/2 of its centre, so a square of that half-width in the (u, v) plane covers the whole slice; a draw outside either cube is rejected and the next pair tried.
    const HALF: f32 = 0.866_025_4;
    let inside = |p: [f32; 3]| p.iter().all(|c| (-1e-6..=1.0 + 1e-6).contains(c));
    let mut rgb_vsf = grey;
    for i in 0u32..64 {
        let a = (aesthetic_channel_unit(&format!("colour sample a {i}"), digest) * 2.0 - 1.0) * HALF;
        let b = (aesthetic_channel_unit(&format!("colour sample b {i}"), digest) * 2.0 - 1.0) * HALF;
        let cand = [grey[0] + a * u[0] + b * v[0], grey[1] + a * u[1] + b * v[1], grey[2] + a * u[2] + b * v[2]];
        if inside(cand) && inside(apply(&VSF_RGB2REC2020, cand)) {
            rgb_vsf = cand;
            break;
        }
        // 64 misses in a row has probability well under 2^-40 for a slice this size; grey is the honest fallback, never a clamp.
    }

    // Display: in both cubes by construction; the shared encoder does the Rec.2020 conversion + OETF + darkness packing.
    rgb_vsf
}

/// A fleet machine's job answered from its worker thread (fgtw::flow): for the Depart machine a signed frame or the approve publish, for the Add machine a signed frame, the registry read, the bind or the grow.
/// Build ids are counted per machine, so each machine's signed frames come back on its own variant.
enum FlowDone {
    Built { id: u32, result: Result<Vec<u8>, String> },
    Approved { leaver: [u8; 32], result: Result<fgtw::sponsor::Approved, String> },
    AddBuilt { id: u32, result: Result<Vec<u8>, String> },
    AddListed(Result<Vec<fgtw::fleet::BindRequest>, String>),
    AddBound { device: [u8; 32], result: Result<(), String> },
    AddGrown { device: [u8; 32], result: Result<Vec<u8>, String> },
}

/// A history page opened OFF the UI thread, posted back for the drain to merge. The kete open of an up-to-MAX_PAGE_BYTES page ran inline on the render thread — 210-485ms per page in the field (2026-08-08), the single largest status-arm stall. Only the frame's identity travels; the drain re-derives contact/rid/sibling state fresh, because the indexes and in-flight cursor it would have captured at dispatch can shift while the worker runs.
struct HistPageOpened {
    conversation_token: [u8; 32],
    request_id: [u8; 32],
    sender_pubkey: crate::types::DevicePubkey,
    /// `None` = the page ARRIVED but failed to decrypt (key/era divergence) — the drain counts these toward the divergence park instead of silently re-requesting the same undecryptable page forever. The fp names the key that failed, for the park's key-change resume test.
    page: Option<crate::network::history_pages::HistoryPagePlain>,
    open_key_fp: [u8; 4],
}

/// A queued background job — boxed so heterogeneous closures share one worker.
type Job = Box<dyn FnOnce() + Send>;

/// Spawn ONE immortal named worker draining a job queue. Two of these replace the spawn-per-item pattern: a launch burst of fifty history pages once spawned fifty threads at once — fifty 8MB stack mmaps plus fifty kete opens contending with the render thread, the unattributed 400-1700ms ticks in the 2026-08-08 field log. Jobs carry their own reply channels and storage handles, so a session swap is safe: a stale job posts into a dropped receiver, harmlessly.
fn spawn_job_worker(name: &'static str) -> std::sync::mpsc::Sender<Job> {
    let (tx, rx) = std::sync::mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            while let Ok(job) = rx.recv() {
                job();
            }
        })
        .expect("job worker spawn at construction");
    tx
}

/// Enqueue on a job worker — same call shape as the `std::thread::spawn` it replaces, so converted sites keep their closure bodies verbatim.
fn queue_job(tx: &std::sync::mpsc::Sender<Job>, job: impl FnOnce() + Send + 'static) {
    crate::log_err!(tx.send(Box::new(job)), "queue a job on its worker");
}

/// Nudge the UI thread to drain a worker's result.
fn wake_ui(w: &Arc<dyn WakeSender<PhotonEvent>>) {
    // WHY: a refused wake is never news — the event loop has closed (the app is exiting) or the host is Android, whose NoopWakeSender refuses every send because the Choreographer draws and drains every tick regardless.
    let _ = w.send(PhotonEvent::NetworkUpdate);
}

/// RAII release for the fleet-heal latch: `acquire` CASes false→true and hands back a guard whose Drop stores false — so a panic anywhere in a heal (fold, rotate, push) can never park key sync for the whole session behind a latch nothing clears. The panic still kills its worker thread; the next sync edge retries against a released latch.
struct HealLatch(std::sync::Arc<std::sync::atomic::AtomicBool>);
impl HealLatch {
    fn acquire(flag: &std::sync::Arc<std::sync::atomic::AtomicBool>) -> Option<Self> {
        use std::sync::atomic::Ordering;
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| HealLatch(flag.clone()))
    }
}
impl Drop for HealLatch {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// A signal the chains writer fires only AFTER its snapshot lands on disk — the durable-then-signal half of the commit-point law, kept intact with the write off the UI thread. Receive: persist-before-ACK (a lost write withholds the ACK; the sender retransmits and we re-process). Send: persist-before-transmit (a crash before the write means no frame ever left; the reload re-sends from the persisted tip, never at a stale position).
enum ChainsPostDurable {
    Ack(
        std::sync::mpsc::Sender<crate::network::status::AckRequest>,
        crate::network::status::AckRequest,
    ),
    Message(
        std::sync::mpsc::Sender<crate::network::status::MessageRequest>,
        crate::network::status::MessageRequest,
    ),
    /// A fresh ceremony's ClutchComplete proof: the peer must never hold a proof whose backing chains we could still lose to a crash, so it fires only once those chains are durable (2026-08-15 — this was the inline save-then-send in the ceremony drain).
    CeremonyProof(
        std::sync::mpsc::Sender<crate::network::status::ClutchCompleteRequest>,
        crate::network::status::ClutchCompleteRequest,
    ),
}

impl ChainsPostDurable {
    fn fire(self) {
        match self {
            ChainsPostDurable::Ack(tx, req) => {
                crate::log_err!(tx.send(req), "hand a durable ACK to the sender");
            }
            ChainsPostDurable::Message(tx, req) => {
                crate::log_err!(tx.send(req), "hand a durable message to the sender");
            }
            ChainsPostDurable::CeremonyProof(tx, req) => {
                crate::log_err!(tx.send(req), "hand a durable ceremony proof to the sender");
            }
        }
    }
}

/// The message writer's verdict for rows whose bright flip + sibling push wait on the DISK — the write-confirm-then-send law applied to the zero-remote path, where the vault IS the recipient (2026-08-21 erasure ticket: the self row rendered bright and pushed to siblings before any write, so a refused persist left a RAM ghost that looked safely stored and vanished at relaunch). `err: None` is the durable edge: the drain flips the named rows bright and releases their sibling push. `err: Some` leaves them faint with a LOUD toast — the resend pill is the retry.
struct MessagesDurableVerdict {
    conv_id: crate::types::friendship::FriendshipId,
    rows: Vec<i64>,
    err: Option<String>,
}

/// A send's braid encrypt finished OFF the UI thread. The drain CAS-commits the advance (prepare_send_commit) and rides the durable-transmit writer; `result: None` means the encrypt itself failed (lane vanished) — the drain still clears the per-friendship encrypt gate either way.
struct BraidTxEncrypted {
    friendship_id: FriendshipId,
    conversation_token: [u8; 32],
    eagle_time: i64,
    salt_text: Vec<u8>,
    woven_strands: Vec<Vec<u8>>,
    /// Where the ONE ciphertext goes: exactly one route for a friendship, one per standing member for a group (docs/molecules.md step 4 — encrypt once on our lane, fan the same bytes out).
    routes: Vec<Route>,
    text_len: usize,
    /// The frame's typed control kind, when it is one — the commit edge reads this (the wave offer's lane-key capture), never the salt text.
    control: Option<crate::types::RowControl>,
    result: Option<BraidTxWire>,
}

/// One recipient of a frame: the device the wire addresses, its race addresses, the relay copies, and (groups) the party it belongs to for the per-member ACK ledger.
#[derive(Clone, Debug)]
pub(crate) struct Route {
    pub peer_addr: std::net::SocketAddr,
    pub alt_addr: Option<std::net::SocketAddr>,
    pub recipient_pubkey: [u8; 32],
    pub relay_to: Vec<[u8; 32]>,
    pub party: Option<[u8; 32]>,
}

/// The wire half a send encrypt produced: everything prepare_send_commit and the MessageRequest need.
struct BraidTxWire {
    ciphertext: Vec<u8>,
    prev_msg_hp: [u8; 32],
    msg_hp: [u8; 32],
    plaintext_hash: [u8; 32],
    lane: [u8; 32],
    expected_key: [u8; 32],
    /// Public tag of the era the snapshot encrypted under — rides the frame.
    era: Option<u32>,
}

/// A chat frame's braid decrypt finished OFF the UI thread. The arm dispatches only after its cheap gates pass (auth, dup, chain-link verify); the worker runs the pure crypto (salt → memory-hard scratch → layer peel) against a snapshot of the lane; commit_braid_rx re-gates against CURRENT state and runs everything after the decrypt. Serialization is free: until a frame commits, its successor's chain-link verify fails and gap-buffers, exactly as when the decrypt was inline.
struct BraidRxDecrypted {
    conversation_token: [u8; 32],
    lane: [u8; 32],
    prev_msg_hp: [u8; 32],
    timestamp: i64,
    sender_addr: std::net::SocketAddr,
    sender_pubkey: crate::types::DevicePubkey,
    plaintext: Vec<u8>,
}

/// A sibling chain_sync blob opened + decoded OFF the UI thread. The kete open ran inline — 17KB+ per lane, and a fresh sibling join repushes every friendship at once, an adopt storm on the render thread. The drain re-gates the sender (lockout can land mid-flight) and runs the cheap position-compare adopt.
struct ChainSyncOpened {
    conversation_token: [u8; 32],
    sender_pubkey: crate::types::DevicePubkey,
    incoming: crate::types::friendship::FriendshipChains,
}

/// A verified+stored attachment blob, posted from the off-thread worker back to the UI drain. Carries only what the drain needs to confirm receipt (attach_have) and refresh the view; the plaintext is already on disk.
/// A picked file the preparation worker finished (kind sniffed, dims read, micro preview minted): the UI thread stages the typed extras and sends the row + blob (attachments.rs).
struct AttachPrepared {
    conv: crate::types::ConversationId,
    name: String,
    bytes: Vec<u8>,
    meta: crate::types::AttachMeta,
    preview: Vec<u8>,
    /// The AV1-in-VSF preview blob (its hash = meta.preview_hash), stored and pushed ahead of the original.
    blob: Option<Vec<u8>>,
    /// A RAW's temp copy for limbus — removed by the drain.
    raw_tmp: Option<std::path::PathBuf>,
    /// The original's content hash and its sealed-to-disk result (a chunk manifest for a big file), both done on the job thread: a 25 MB seal on the UI thread was the last hitch in a send (2026-10-05).
    hash: [u8; 32],
    manifest: Option<crate::storage::BlobManifest>,
    /// The HEAD blob's hash when it was built and stored (flag day 2026-10-07) — `None` sends the pre-flag-day shape.
    head: Option<[u8; 32]>,
    /// The WRAPPED original's header hb (storage/wrapped.rs) when the original was stored wrapped — then `manifest` is the wrapper's chunks and the push sends the wrapper; `None` = stored raw (a wrap that failed).
    wrap: Option<[u8; 32]>,
}

/// A whole-blob serve's place in `attach_serving`, held by its job: dropped when the job ends, whichever way it returns.
struct AttachServing {
    set: std::sync::Arc<std::sync::Mutex<crate::linear_map::SortedSet<([u8; 32], [u8; 32])>>>,
    key: ([u8; 32], [u8; 32]),
}

impl Drop for AttachServing {
    fn drop(&mut self) {
        if let Ok(mut s) = self.set.lock() {
            s.remove(&self.key);
        }
    }
}

/// Where a person stands on a molecule's Bonds page (Nick 2026-10-24: nobody removes anyone — members are locked, you leave from Manage).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BondKind {
    You,
    Member,
    /// Offered and not joined yet — the checkbox withdraws the invite.
    Invited,
    /// A friend not in the molecule — the checkbox invites them.
    Friend,
}

/// Where the person page was opened from, so Back returns there (Nick 2026-11-01, one person page from everywhere): the People list (looking is not reading — Back goes to Ready and marks nothing), a conversation's orb (Back returns to that conversation), or a group's member list (Back returns to Bonds).
#[derive(Clone, Copy, PartialEq, Eq)]
enum PersonReturn {
    Conversation,
    Ready,
    Bonds,
}

/// One row of the Bonds page.
#[derive(Clone, Debug)]
struct BondRow {
    party: [u8; 32],
    ci: Option<usize>,
    kind: BondKind,
    name: String,
}

/// One attachment fetch in flight (attachments.rs): who was asked, and the edges its next ask reads.
struct FetchAsk {
    /// The conversation whose row names the blob.
    conv: crate::types::ConversationId,
    /// The device asked last; None = armed by the replication sweep and not asked yet.
    asked: Option<[u8; 32]>,
    /// When the ask went out (or the sweep armed it): frames heard from the asked device after this count as its progress (an ORDER, never a deadline).
    at: std::time::Instant,
    /// The last blob frame heard from the asked device as of its last pong: a pong with nothing heard since the previous one counts toward the ask ending, whether or not the ask had progressed before (2026-11-03: a manifest served from a device still receiving its own chunks, then silence, stood "waiting on it" for good).
    last_heard: std::time::Instant,
    /// The asked device read online when asked, so its offline verdict is an edge for this ask; a fallback ask at an offline device has no such edge.
    asked_online: bool,
    /// Asks so far: the candidate rotation's index.
    tries: u8,
    /// Asks in a row that went quiet with nothing of this blob landing; at MAX_TRIES the fetch is let go.
    fruitless: u8,
    /// A manifest or chunk of this blob landed since the last ask (drain_attach_installed).
    progressed: bool,
    /// The asked device answered "not held", or the transport gave up reaching it: this ask is over, the next goes elsewhere.
    ended: bool,
    /// Pongs the asked device has sent since the ask with nothing of the blob from it: its answer was lost (2026-10-28: two "not held" answers lost right after a restart stranded a fetch on a live device), so the second ends the ask.
    pongs_since: u8,
}

struct AttachInstalled {
    /// The receiver's own sniff of the stored bytes (None when the name was unknown to the worker).
    sniffed: Option<crate::types::AttachKind>,
    /// A MANIFEST landed (stored off the UI thread): (chunks already held, total). The drain seeds the progress bar; nothing is installed yet. 2026-09-14: the manifest store ran on the UI thread and each one waited on the vault mutex behind the chunk worker's fsyncs — 128 manifests at launch = a two-minute hang on Nick's desktop.
    manifest: Option<(u32, u32)>,
    /// A chunked blob's chunk landed: (index, total chunks, the blob is now complete). None = a whole-value blob landed.
    chunk: Option<(u32, u32, bool)>,
    conversation_token: [u8; 32],
    content_hash: [u8; 32],
    sender_pubkey: crate::types::DevicePubkey,
    sender_addr: std::net::SocketAddr,
    len: usize,
}

/// One attachment chunk waiting for the attach worker's next drain (see [`ChunkIntake`]).
struct PendingChunk {
    conversation_token: [u8; 32],
    content_hash: [u8; 32],
    index: u32,
    sealed: Vec<u8>,
    sender_pubkey: crate::types::DevicePubkey,
    sender_addr: std::net::SocketAddr,
    wire_key: [u8; 32],
    seed: [u8; 32],
    sniff_name: String,
    is_wrapper_fetch: bool,
    tx: std::sync::mpsc::Sender<AttachInstalled>,
}

/// CHUNK INTAKE (2026-10-21): the status pass pushes each arriving chunk here and queues ONE drain on the attach worker at the edge where no drain is pending; the drain takes what has gathered (up to CHUNK_DRAIN_MAX) and stores it under one vault batch.
/// A chunk stored alone costs a whole commit — furrows, leaf, index path and spine, each round fsynced on both mirrors — and Emma's new phone took in 139 of them in eight minutes, one commit each.
/// The batch size is set by arrival rate against commit time, never by a timer: a lone chunk drains alone, a burst drains together.
#[derive(Default)]
struct ChunkIntake {
    chunks: Vec<PendingChunk>,
    /// A drain is queued or running; a push while this holds rides that drain (or the one it re-queues).
    queued: bool,
}

/// Chunks per drain: 4 MiB under one commit keeps any other vault caller's wait behind it short.
const CHUNK_DRAIN_MAX: usize = 16;

/// Queue a chunk for the attach worker, queueing the drain only at the no-drain-pending edge.
fn intake_chunk(intake: &std::sync::Arc<std::sync::Mutex<ChunkIntake>>, job_tx: &std::sync::mpsc::Sender<Job>, chunk: PendingChunk) {
    let first = {
        let mut g = intake.lock().unwrap();
        g.chunks.push(chunk);
        !std::mem::replace(&mut g.queued, true)
    };
    if first {
        let (intake, tx) = (intake.clone(), job_tx.clone());
        queue_job(job_tx, move || drain_chunk_intake(intake, tx));
    }
}

/// The attach worker's drain: open and verify every gathered chunk, store the good ones under ONE vault batch, then report each landing — completeness probed once per blob, and only that blob's last chunk in the drain carries the complete edge.
fn drain_chunk_intake(intake: std::sync::Arc<std::sync::Mutex<ChunkIntake>>, job_tx: std::sync::mpsc::Sender<Job>) {
    let batch: Vec<PendingChunk> = {
        let mut g = intake.lock().unwrap();
        let n = g.chunks.len().min(CHUNK_DRAIN_MAX);
        g.chunks.drain(..n).collect()
    };
    let mut manifests: crate::linear_map::SortedMap<[u8; 32], Option<crate::storage::BlobManifest>> = crate::linear_map::SortedMap::new();
    // Per seed (one session in practice): the stores, and the chunks to report once they are durable — (pending, total chunks, sniff, bytes); total None = an early chunk.
    let mut groups: Vec<([u8; 32], Vec<([u8; 32], Vec<u8>)>, Vec<(PendingChunk, Option<u32>, Option<crate::types::AttachKind>, usize)>)> = Vec::new();
    for pc in batch {
        let m = manifests.entry(pc.content_hash).or_insert_with(|| crate::storage::blob_manifest(&pc.content_hash)).clone();
        let plain = match kete::decrypt_bytes(&pc.sealed, &pc.wire_key) {
            Ok(p) => p,
            Err(e) => {
                // Named (2026-11-01): the drain can run a minute behind arrival, so the PT line before a failure says nothing about who sent it — without sender, token and key the wrong device was suspected.
                crate::logf!("ATTACH: chunk seal open failed: {} (chunk {} of {}…, from device {}, token {}, our key#{})", e, pc.index, hex::encode(&pc.content_hash[..4]), crate::fp(&pc.sender_pubkey.key), crate::fp(&pc.conversation_token), crate::fp(blake3::hash(&pc.wire_key).as_bytes()));
                continue;
            }
        };
        let (addr, total, sniffed) = match m {
            // EARLY CHUNK (2026-10-07): chunks are content-addressed and authenticated, so one that overtakes its manifest is stored at its OWN hash — the manifest finds it held when it lands.
            None if plain.len() <= crate::storage::BLOB_CHUNK_SIZE => (*blake3::hash(&plain).as_bytes(), None, None),
            None => {
                crate::log("ATTACH: early chunk larger than a chunk — dropped");
                continue;
            }
            Some(m) => {
                let Some(expect) = m.chunks.get(pc.index as usize).copied() else {
                    crate::log("ATTACH: chunk index beyond the manifest — dropped");
                    continue;
                };
                if *blake3::hash(&plain).as_bytes() != expect {
                    crate::log("ATTACH: chunk hash mismatch against the manifest — dropped");
                    continue;
                }
                // A wrapper's chunk 0 is its VSF header, so it is never sniffed (the head carries the kind).
                let sniffed = (pc.index == 0 && !pc.is_wrapper_fetch).then(|| crate::types::sniff(&plain, &pc.sniff_name));
                (expect, Some(m.chunks.len() as u32), sniffed)
            }
        };
        let len = plain.len();
        let slot = match groups.iter().position(|g| g.0 == pc.seed) {
            Some(i) => i,
            None => {
                groups.push((pc.seed, Vec::new(), Vec::new()));
                groups.len() - 1
            }
        };
        groups[slot].1.push((addr, plain));
        groups[slot].2.push((pc, total, sniffed, len));
    }
    for (seed, stores, landed) in groups {
        let n = stores.len();
        if let Err(e) = crate::storage::blob_store_many(&seed, stores) {
            crate::logf!("ATTACH: chunk store failed ({} chunk(s) in the batch): {}", n, e);
            continue;
        }
        // The chunk stores forgot the CHUNKS' presence; the blob each belongs to is what the render asks about — probed once per blob, after the whole batch is durable.
        let mut verdicts: crate::linear_map::SortedMap<[u8; 32], bool> = crate::linear_map::SortedMap::new();
        let last_of: crate::linear_map::SortedMap<[u8; 32], usize> = landed.iter().enumerate().filter(|(_, l)| l.1.is_some()).map(|(i, l)| (l.0.content_hash, i)).collect();
        for (i, (pc, total, sniffed, len)) in landed.into_iter().enumerate() {
            let Some(total) = total else {
                crate::logf!("ATTACH: chunk {} before its manifest — stored at its own hash, the manifest will find it", pc.index);
                continue;
            };
            let complete = *verdicts.entry(pc.content_hash).or_insert_with(|| {
                crate::storage::blob_presence_forget(&pc.content_hash);
                // Whole, and its bytes bind to its name (a wrapper verified, a raw blob hashed) — a blob that fails is gone again and is asked for anew.
                crate::storage::blob_present_probe_now(&pc.content_hash) && crate::storage::wrapper_landed_ok(&pc.content_hash)
            });
            let complete = complete && last_of.get(&pc.content_hash) == Some(&i);
            crate::log_err!(pc.tx.send(AttachInstalled {
                sniffed,
                manifest: None,
                chunk: Some((pc.index, total, complete)),
                conversation_token: pc.conversation_token,
                content_hash: pc.content_hash,
                sender_pubkey: pc.sender_pubkey,
                sender_addr: pc.sender_addr,
                len,
            }), "hand an installed attachment chunk to the UI");
        }
    }
    // Whatever gathered while this drain ran rides the next one; the pending flag drops only when nothing is left.
    let again = {
        let mut g = intake.lock().unwrap();
        if g.chunks.is_empty() {
            g.queued = false;
        }
        g.queued
    };
    if again {
        let tx = job_tx.clone();
        queue_job(&job_tx, move || drain_chunk_intake(intake, tx));
    }
}

/// Greedy word-wrap for the message list: split `s` into lines that each measure ≤ `max_w` under `style`. Word widths are measured individually and summed (kerning across a space is negligible at chat sizes), so the cost is O(words), not O(words²) re-shapes. A single word wider than the line hard-breaks by chars — a pasted URL/hash must wrap, not vanish off-screen. Empty input yields one empty line so the row keeps its height.
/// Bubble DISPLAY text for a row: attachment rows render as a pill line — paperclip, name, dozenal size, and an actions hint while the blob isn't held locally. Everything else passes thru. The raw marker string never reaches a glyph.
/// The starter reaction vocabulary, default order — the strip re-ranks by fleet-wide usage on top of this (stable sort, so ties keep this order). Emoji-as-text is the proven path (the paperclip pill). The heart is BARE U+2764 (no VS16): fluor's per-codepoint text path renders the trailing U+FE0F variation-selector as a `.notdef` tofu box beside the heart, and the reaction is stored/compared bare anyway (see `current_reaction` tests), so the selector only ever hurt.
const DEFAULT_REACTIONS: [&str; 5] = [
    "\u{1F44D}",
    "\u{2764}",
    "\u{1F602}",
    "\u{1F62E}",
    "\u{1F44E}",
];

/// The bubble text for a ROW. THE ATTACHMENT IS THE MESSAGE (Nick 2026-09-12: "just show the image or code or waveform or thumbnail, that's it"): a picture row has no text at all (the band above is the row), a code or text row shows its first lines, anything without a visual shows its kind's glyph and its filename (Nick 2026-11-02, a distinct icon for files with no preview). No size, no hint — the size and the actions live in the details strip a tap on the row opens.
/// The group offer row (docs/molecules.md §10.1): the bare Offer kind marker, in either direction.
fn is_bond_offer_row(m: &crate::types::ChatMessage) -> bool {
    m.control == Some(crate::types::RowControl::Molecule(crate::types::molecule::MoleculeSignal::Offer))
}

fn display_row(msg: &crate::types::ChatMessage) -> String {
    if let (Some(a), Some((hash, name, _size))) = (msg.attach, msg.file_parts()) {
        if !msg.is_wave_recording() {
            if a.kind.is_image() {
                let has_visual = crate::types::parse_micro_image(&msg.preview).is_some() || a.preview_hash.is_some() || crate::storage::blob_present_or_pending(&hash);
                return if has_visual { String::new() } else { "\u{2026}".to_string() };
            }
            // A music pigeon is its waveform alone, like a picture is its picture (Nick 2026-09-12: "no name, just like images, just the waveform").
            if a.kind == crate::types::AttachKind::Audio {
                return if crate::storage::blob_present_or_pending(&hash) { String::new() } else { "\u{2026}".to_string() };
            }
            if a.kind.is_text() && !msg.preview.is_empty() {
                let text = String::from_utf8_lossy(&msg.preview);
                let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).take(3).collect();
                if !lines.is_empty() {
                    return lines.join("\n");
                }
            }
            // A FILE WITH NO VISUAL leads with its kind's glyph (Nick 2026-11-02: "would be nice to have a distinct icon for attachments that we don't generate previews for") — the row reads as a file at a glance, the name after it.
            return if name.is_empty() { a.kind.glyph().to_string() } else { format!("{} {}", a.kind.glyph(), name) };
        }
    }
    display_content(msg)
}

fn display_content(msg: &crate::types::ChatMessage) -> String {
    if let Some((hash, name, size)) = msg.file_parts() {
        let size_str = crate::types::size_label(size);
        let held = crate::storage::blob_present_or_pending(&hash);
        if msg.is_wave_recording() {
            // A kept wave recording — a PLAY affordance, not a file. Two fixes ride here (Nick's field report):
            //  - ▶ (U+25B6) replaces the paperclip: 📎 (U+1F4CE) has no glyph in the bubble font and rendered as a tofu rectangle; ▶ IS covered (the Ended panel's Play button uses it).
            //  - the size renders in DOZENAL (fmt_num honours the fleet toggle) now that the toggle exists — the row is drawn in Oxanium (see the wave.audio font switch in render.rs) so the dozenal control-byte glyphs resolve instead of tofu-ing.
            tr(Msg::RecordingBubble { size: &size_str, fetching: !held }).into_owned()
        } else {
            // Files keep the paperclip + DECIMAL size in the default bubble font (see the FileBubble arm's comment in en.rs).
            tr(Msg::FileBubble { glyph: crate::types::AttachKind::Unknown.glyph(), name: &name, size: &size_str, held }).into_owned()
        }
    } else {
        // Reference rows (reply/edit/react) need no stripping: their content IS the bare body/glyph — the reference is a typed FIELD, never a string encoding.
        msg.content.clone()
    }
}

/// Is this row a BUBBLE in the stream? One source of truth for the renderer's visible-list filter AND the tap-to-jump scroll walk — the two must count identically or a jump lands off-target. Control rows and tombstones never draw; reaction rows resolve onto their target; an edit row hides while its target exists (renders standalone only when the target never synced).
fn chat_row_visible(raw: &[crate::types::ChatMessage], m: &crate::types::ChatMessage, filter: ChatFilter) -> bool {
    // Control rows — a group offer included (it is an invitation row on the Ready screen now, docs/conversations.md) — and tombstones never draw.
    if m.is_control() || m.deleted {
        return false;
    }
    // A kept recording FOLDS into its wave row's card (RefKind::Wave → offer_osc+1); it draws standalone only when the wave row never reached this device.
    let is_recording = m.is_wave_recording();
    if let Some((crate::types::RefKind::Wave, t)) = m.reference {
        if raw.iter().any(|x| x.timestamp == t && x.wave.is_some() && !x.deleted) {
            return false;
        }
    }
    // The stream filter (the top-bar pill): waves = wave rows (and orphan recordings), text = everything else.
    let is_wave = m.wave.is_some() || is_recording;
    match filter {
        ChatFilter::All => {}
        ChatFilter::Waves if !is_wave => return false,
        ChatFilter::Text if is_wave => return false,
        _ => {}
    }
    if matches!(m.reference, Some((crate::types::RefKind::React, _))) {
        return false;
    }
    // BridgeReset (the peer opened the bridge), BridgeCtl (a Stop press) and FetchHint (replicate-among-fleet) are hidden control rows — never bubbles.
    if matches!(
        m.reference,
        Some((crate::types::RefKind::BridgeReset | crate::types::RefKind::BridgeCtl | crate::types::RefKind::FetchHint, _))
    ) {
        return false;
    }
    // A silent-success bridge final (cd, touch — exit 0, no output) is a durable EMPTY BridgeOut row: it must exist (it carries the exit that releases the prompt gate, and the held-row re-serve rebuilds from it) but never draws — the command's ACK plus the Stop pill clearing is the whole story (Nick 2026-08-31).
    if m.content.is_empty() && matches!(m.reference, Some((crate::types::RefKind::BridgeOut, _))) {
        return false;
    }
    if let Some((crate::types::RefKind::Edit, t)) = m.reference {
        return !raw.iter().any(|x| {
            x.timestamp == t
                && !x.is_control()
                && !matches!(x.reference, Some((crate::types::RefKind::Edit, _)))
        });
    }
    true
}

/// The Vault page's space-breakdown filter — which rows count toward the per-conversation list (Nick 2026-09-14, "sizes of each chat/contact, waves, etc — filter and see what's taking up space"). Session state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum VaultFilter {
    #[default]
    All,
    Waves,
    /// A wave's kept beam video (its own kind on the Vault page's limits, keep.rs).
    Beams,
    Pictures,
    Songs,
    Files,
    /// Starred rows of any kind — the winnow-exempt bin.
    Kept,
}

/// The Ready list filter (docs/conversations.md D2, D8): every conversation is one kind at any size; the other views are the people you have added and the invitations waiting on us.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ReadyFilter {
    /// Every CONVERSATION (docs/conversations.md D8): yours alone, each two-member one, every group, and the invitations waiting on us.
    #[default]
    All,
    /// The PEOPLE you have added — a person is not a conversation; tapping one is Message (open or found your two-member conversation).
    People,
    /// Conversations with only you in them.
    Atoms,
    /// Conversations with anyone else in them — two members or twenty.
    Molecules,
    /// Invitations waiting on us (Nick 2026-10-24) — in the cycle only while there are any.
    Invitations,
}

impl ReadyFilter {
    /// The ONE filter pill's cycle (Nick 2026-10-25: two buttons — the filter, and New atom): All → People → Atoms → Molecules → (Invitations, while any wait) → All.
    pub(crate) fn next(self, invitations_waiting: bool) -> ReadyFilter {
        match self {
            ReadyFilter::All => ReadyFilter::People,
            ReadyFilter::People => ReadyFilter::Atoms,
            ReadyFilter::Atoms => ReadyFilter::Molecules,
            ReadyFilter::Molecules if invitations_waiting => ReadyFilter::Invitations,
            ReadyFilter::Molecules | ReadyFilter::Invitations => ReadyFilter::All,
        }
    }
}

/// Does the Ready list show contact `c` under `rf` (docs/conversations.md D8, revised 2026-10-29)? All lists EVERYTHING — every person you have added, whether or not the two of you have talked yet, beside every atom, molecule and invitation, each once; People the people alone (their rows open the person, not the conversation); Atoms your own; Molecules the two-member conversations that exist.
fn ready_admits_contact(rf: ReadyFilter, c: &crate::types::Contact, us: &[u8; 32]) -> bool {
    if c.is_sibling {
        return false;
    }
    let alone = c.remote_count(us) == 0;
    match rf {
        ReadyFilter::All => true,
        ReadyFilter::People => !alone,
        ReadyFilter::Atoms => alone,
        ReadyFilter::Molecules => !alone && c.friendship_id.is_some(),
        ReadyFilter::Invitations => false,
    }
}

/// Does the Ready list show a group with `standing` members under `rf`? An atom is a conversation of one; a molecule has anyone else in it.
fn ready_admits_group(rf: ReadyFilter, standing: usize) -> bool {
    match rf {
        ReadyFilter::All => true,
        ReadyFilter::Atoms => standing <= 1,
        ReadyFilter::Molecules => standing > 1,
        ReadyFilter::People | ReadyFilter::Invitations => false,
    }
}

#[cfg(test)]
mod ready_filter_tests {
    use super::ReadyFilter;

    /// The one filter pill cycles All → People → Atoms → Molecules → All, passing thru Invitations only while any wait.
    #[test]
    fn the_filter_pill_cycles_and_visits_invitations_only_while_any_wait() {
        let mut f = ReadyFilter::All;
        let mut seen = Vec::new();
        for _ in 0..4 {
            f = f.next(false);
            seen.push(f);
        }
        assert_eq!(seen, vec![ReadyFilter::People, ReadyFilter::Atoms, ReadyFilter::Molecules, ReadyFilter::All]);
        assert_eq!(ReadyFilter::Molecules.next(true), ReadyFilter::Invitations);
        assert_eq!(ReadyFilter::Invitations.next(true), ReadyFilter::All);
    }
}

/// The conversation stream filter — the cycling pill in the top bar (all → waves → text → all). Session state, never persisted; resets to All on every conversation open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum ChatFilter {
    #[default]
    All,
    Waves,
    Text,
}

impl ChatFilter {
    fn next(self) -> ChatFilter {
        match self {
            ChatFilter::All => ChatFilter::Waves,
            ChatFilter::Waves => ChatFilter::Text,
            ChatFilter::Text => ChatFilter::All,
        }
    }
}

/// One bridge pigeon's progress as the row draws it: which sibling device it is with, the name the row carries (the row holds the name, not the hash — so the row finds its bar by device + name, newest first), and chunks got of chunks in all.
/// CLIENT: a pigeon this device dropped and keeps serving until the host reports every slot held (pigeons v2, 2026-10-07 — the copy used to be shed the moment the chunks left, so a lost chunk could never be re-sent).
pub(crate) struct PigeonOutbound {
    pub(crate) name: String,
    pub(crate) size: u64,
    pub(crate) chunks: Vec<[u8; 32]>,
    pub(crate) single: bool,
    /// The vault held these bytes before the drop (they are also an attachment somewhere): never shed them.
    pub(crate) was_held: bool,
}

/// A drop the seal worker read, hashed and stored — handed to the tick to announce and send.
pub(crate) struct PigeonPrepared {
    pub(crate) contact: ContactId,
    pub(crate) name: String,
    pub(crate) hash: [u8; 32],
    pub(crate) size: u64,
    pub(crate) chunks: Vec<[u8; 32]>,
    pub(crate) single: bool,
    pub(crate) was_held: bool,
}

pub(crate) struct PigeonProgress {
    pub(crate) device: [u8; 32],
    pub(crate) name: String,
    pub(crate) got: u32,
    pub(crate) of: u32,
    /// When this entry last moved — the tie-break when one name was dropped twice.
    pub(crate) at: std::time::Instant,
}

/// What the conversation screen paints at its top for ANY conversation (docs/conversations.md Phase 2) — computed once before the chrome borrow. It replaces the transient contact a group used to be painted thru (`Contact::molecule_view`, gone): a conversation is not a person, and only a conversation WITH one person carries that person's contact (`ci`).
pub(crate) struct ConvHeader {
    /// The one person this conversation is with, when it is with exactly one we hold a contact for (a pair, a fleet sibling's terminal, our own notes' self row); None for a roster conversation.
    pub ci: Option<usize>,
    pub conv_id: crate::types::ConversationId,
    /// Everyone in it but us.
    pub remote: usize,
    pub title: String,
    pub has_real_name: bool,
    /// The gradient avatar's seed when no picture is held (the person's proof, the group's id).
    pub seed: [u8; 32],
    /// Whose relationship colour the screen speaks in: the person, the group; None = nobody else here (our own colour).
    pub colour_party: Option<[u8; 32]>,
    /// The status line's inputs: a pair's CLUTCH step until woven (precomputed), a roster conversation's phase until it stands, the end-of-identity states.
    pub woven: bool,
    pub owner_woven: bool,
    pub superseded: bool,
    pub ended: bool,
    pub clutch_complete: bool,
    pub clutch_line: String,
    pub roster: bool,
    /// Our own fleet's terminal (the bridge) and that device's key.
    pub sibling: bool,
    pub device_key: Option<[u8; 32]>,
    /// The presence ring: a person's own tier, the best over a group's members, the fleet's for our notes.
    pub ring: u32,
    /// Anyone else in it reachable right now.
    pub online: bool,
}

/// One outgoing row whose WIRE half waits one frame, in any conversation: the bubble is already in, the transmit runs after the frame presents (`drain_pending_sends`). A send that cannot go yet is held (a pair's row stays undelivered for the held-message flush) or PARKED at `queued = u64::MAX` (a minted group still Joining or holding no root) until the edge that changes that.
pub(crate) struct PendingSend {
    pub conv: crate::types::ConversationId,
    pub text: String,
    pub ts: i64,
    pub reference: Option<(crate::types::RefKind, i64)>,
    pub bridge: Option<crate::network::message_package::BridgeWire>,
    /// A held CONTROL row re-sends as the same control row (a delete marker, a wave row): dropping its kind sends it as an empty chat row.
    pub control: Option<crate::types::RowControl>,
    pub queued: u64,
}

/// How far (px) a press on a file must travel before it becomes a drag out of the window — past a hand's wobble on a click.
#[cfg(not(target_os = "android"))]
pub(super) const FILE_DRAG_SLOP: f32 = 8.0;

/// An attachment's VISUAL as drawn this frame (the picture band, or a code row's preview lines), slot-indexed like [`PhotonApp::msg_hit_rows`]: a tap inside opens it, a tap on the rest of the row opens the actions (Nick 2026-09-12: "just show the image or code or waveform or thumbnail, that's it").
#[derive(Clone, Copy, Debug)]
pub(crate) struct AttachVisual {
    pub hash: [u8; 32],
    pub held: bool,
    pub kind: crate::types::AttachKind,
    pub x0: f32,
    pub x1: f32,
    pub y0: f32,
    pub y1: f32,
}

impl AttachVisual {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }
}

/// The rows of the open conversation the last frame laid out, kept by the render's row walk for `ask_frame_for_rows`.
/// The list lays out from its newest row up and the offset counts from there, so a row older than every row walked sits wholly above the screen and moves nothing on it.
#[derive(Clone, Debug)]
pub(crate) struct ConvView {
    pub id: crate::types::ConversationId,
    /// The list's pane.
    pub list: PixelRect,
    /// Each row the walk laid out, newest first: its stamp and the bottom of its band.
    /// The last is the top of what is on the screen.
    pub walked: Vec<(i64, isize)>,
    /// The walk reached the conversation's first row (its entry #0 may be on the screen, and a row older than every row sits between them).
    pub reached_first: bool,
    /// The stamps the walked rows point at (a reply's source, a recording's wave row): an older row landing there changes how the pointing row draws.
    pub refs: Vec<i64>,
}

/// A wave card's waveform band as drawn this frame, slot-indexed beside [`PhotonApp::msg_hit_rows`]: the tap/press/drag geometry the input path resolves against. `x0..glyph_x1` is the play/stop glyph; `glyph_x1..x1` the seekable waveform; `total` the slot count a fraction maps onto.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WaveBand {
    pub hash: [u8; 32],
    pub held: bool,
    /// The row is the selected one — a press on the band SEEKS (2026-09-14, Nick: "seeking needs to work whilst selected and playing"); unselected, a press is a row tap.
    pub selected: bool,
    pub x0: f32,
    pub glyph_x1: f32,
    pub x1: f32,
    pub y0: f32,
    pub y1: f32,
    pub total: usize,
}

impl WaveBand {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }
    /// Playhead fraction for a pointer x over the waveform part.
    fn frac_at(&self, x: f32) -> f32 {
        // WHY/PROOF: `x` is the pointer — a press past either end of the slider sets its end, not a value outside it.
        ((x - self.glyph_x1) / (self.x1 - self.glyph_x1).max(1.0)).clamp(0.0, 1.0)
    }
}

/// A live scrub: the pointer went down on a waveform and is carrying the playhead. The release is the seek edge (edges, not timers); the card draws the playhead at `frac` meanwhile.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WaveScrub {
    pub band: WaveBand,
    pub frac: f32,
}

/// Current reaction per target per direction — newest live wins, empty glyph = retracted. [0]=theirs, [1]=ours. Shared by the renderer and the scroll walk (a reacted row is one line taller).
fn build_react_over(
    raw: &[crate::types::ChatMessage],
) -> crate::linear_map::SortedMap<i64, [Option<(i64, String)>; 2]> {
    let mut out: crate::linear_map::SortedMap<i64, [Option<(i64, String)>; 2]> =
        crate::linear_map::SortedMap::new();
    for m in raw.iter().filter(|m| !m.deleted) {
        if let Some((crate::types::RefKind::React, t)) = m.reference {
            let slot = &mut out.entry(t).or_default()[m.is_outgoing as usize];
            if slot.as_ref().map_or(true, |(ts, _)| m.timestamp >= *ts) {
                *slot = Some((m.timestamp, m.content.clone()));
            }
        }
    }
    out
}

/// Does the react_over map hold any LIVE glyph for this row? (The retract leaves a slot with an empty string.)
fn row_has_reaction(
    over: &crate::linear_map::SortedMap<i64, [Option<(i64, String)>; 2]>,
    ts: i64,
) -> bool {
    over.get(&ts).is_some_and(|slots| {
        slots
            .iter()
            .any(|s| s.as_ref().is_some_and(|(_, g)| !g.is_empty()))
    })
}

fn wrap_text_lines(
    tr: &mut fluor::text::TextRenderer,
    s: &str,
    style: &TextStyle,
    max_w: f32,
) -> Vec<String> {
    // Explicit newlines are HARD breaks: each segment word-wraps independently, an empty segment keeps its blank line. Without this a multi-line message word-wrapped as one soup line and its drawn lines OVERLAPPED (field, 2026-08-09 — the renderer stacks by wrapped-line count, which undercounted).
    if s.contains('\n') {
        return s
            .split('\n')
            .flat_map(|seg| wrap_text_lines(tr, seg, style, max_w))
            .collect();
    }
    let space_w = tr.measure_text(" ", style);
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0.0f32;
    for word in s.split(' ') {
        let ww = tr.measure_text(word, style);
        if !cur.is_empty() && cur_w + space_w + ww > max_w {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0.0;
        }
        if ww > max_w && cur.is_empty() {
            // Over-long word: break by chars.
            let mut pw = 0.0f32;
            for ch in word.chars() {
                let cw = tr.measure_text(ch.encode_utf8(&mut [0u8; 4]), style);
                if !cur.is_empty() && pw + cw > max_w {
                    lines.push(std::mem::take(&mut cur));
                    pw = 0.0;
                }
                cur.push(ch);
                pw += cw;
            }
            cur_w = pw;
            continue;
        }
        if cur.is_empty() {
            cur = word.to_string();
            cur_w = ww;
        } else {
            cur.push(' ');
            cur.push_str(word);
            cur_w += space_w + ww;
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

/// Debug chord bindings shown in the hint overlay while `[ + ]` are held. Keep in sync with the dispatch in `on_event`'s KeyboardInput arm — adding a row here without wiring its handler (or vice versa) silently drops the binding.
pub(super) const CHORD_HINTS: &[(&str, &str)] = &[
    ("h", "Hit-mask overlay"),
    ("p", "Skip premultiply"),
    ("a", "Show alpha (cycle)"),
    ("c", "Skip chrome"),
    ("l", "Skip controls"),
    ("r", "Force redraw"),
    ("f", "FPS / per-stage timings strip"),
    ("w", "Damage rect outline (Where)"),
    ("d", "Screen-buffer decay (fade)"),
    ("b", "Finalize copy-pass blue tint"),
    ("n", "Nuke vault: keeps you attested (dev only)"),
    ("u", "Un-attest: clear session, keep vault (dev only)"),
    (
        "x",
        "Nuke vault + un-attest + wipe logs + EXIT for a clean relaunch (dev only)",
    ),
];

/// Bounding rect the chord hint panel covers — matches `paint::draw_chord_hint`'s positioning math so `damage_rect` can union it when both brackets are held. Pulled out of the panes example with the same math; if fluor's hint geometry changes, this needs updating in lockstep.
fn chord_hint_bbox(viewport: Viewport, vw: usize, vh: usize) -> PixelRect {
    let span = viewport.effective_span();
    // Mirrors fluor's `draw_chord_hint`: `span × 0.014`, no pixel floor (kept in lockstep — see paint.rs).
    let font_size = span * 0.014;
    let line_h = font_size * 1.55;
    let pad = font_size * 1.25;
    let line_count = CHORD_HINTS.len() as f32 + 1.5;
    let panel_h = line_count * line_h + pad * 2.0;
    // In lockstep with fluor's draw_chord_hint (paint.rs). The old `.clamp(font_size*22, font_size*36)` was a dead no-op — span*0.45 always sat inside [0.308span, 0.504span] — so it's just the span fraction, no clamp.
    let panel_w = span * 0.45;
    let cx = vw as f32 * 0.5;
    let cy = vh as f32 * 0.4;
    let x0 = (cx - panel_w * 0.5) as usize;
    let y0 = (cy - panel_h * 0.5) as usize;
    let x1 = ((cx + panel_w * 0.5) as usize).min(vw);
    let y1 = ((cy + panel_h * 0.5) as usize).min(vh);
    PixelRect::new(x0, y0, x1, y1)
}

/// Which textbox a registry entry is, so callers that need per-role behaviour can branch (freeze keys off Launch-vs-Contacts busy state; the launch box gates the Attest button; the contacts box filters the contact list). Generic concerns — focus, IME routing, blink — ignore the role and treat every entry the same. The conversation compose bar is NOT here: it's the dedicated MultiTextbox with its own branches at every registry seam.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextboxRole {
    LaunchHandle,
    ContactsSearch,
    /// The Ideas page's entry box (ideas.rs).
    IdeaText,
    /// The Diagnostics optional-note field — in the registry so click-to-focus raises the Android IME + blinkie like every other box.
    SettingsNote,
    /// The Octopus page's handle box: a handle typed here filters the page to that identity (its proof is computed on the device; the handle never leaves it).
    OctopusSearch,
    /// Any You-page profile field (display name, first, email, a custom one, …) or the add-a-field entry — same registry so click-to-focus raises the IME + blinkie. The form treats them all alike; the `field_id` that distinguishes them lives on [`ProfileField`], not here.
    ProfileField,
    /// The unattended-confirm modal's handle-entry box — in the registry so it takes keys / IME / blink like every other box (without this it rendered but couldn't be typed into).
    UnattendedConfirm,
    /// The Security page's Release handle box (the owner's removal: press Release, type the handle, press Unbind): registry membership per the two-walk rule.
    ReleaseConfirm,
    /// The Fleet page's inline machine-rename box (one device card's name band swaps to it) — registry membership per the two-walk rule.
    FleetRename,
    /// The Manage page's New-group title box (docs/molecules.md §10.5) — registry membership per the two-walk rule.
    GroupTitle,
}

/// One editable profile field on the You page: a `field_id` (the VSF dictionary label, also the `profile.<id>` settings key), a human label, its taxonomy tier, and the text box holding the working value. Custom fields are user-added (registered in `profile._custom`) and grouped under a "Custom" header. See docs/contact-system.md "The field taxonomy".
struct ProfileField {
    field_id: String,
    label: String,
    // Custom-ness is carried by `tier == "custom"` (what the renderer groups on) — a separate bool was write-only redundancy.
    tier: &'static str,
    tb: Textbox,
    /// Companion tag box (phone instances: home / work / custom, free text). Persisted as `profile.<id>_label`. `None` for untagged fields.
    tag_tb: Option<Textbox>,
    /// Default-share checkbox: checked = this field auto-shares with NEW contacts (per-contact toggles live on the contact panel). `None` for the display name, which is public and always shared. Persisted as `share.<id>`, fleet-synced like the value.
    share_cb: Option<fluor::widgets::Checkbox>,
}

/// Multi-instance ("expandable") field bases: filling the LAST instance reveals an empty next one (addr → addr2 → addr3 …), so a second address/email/phone/website is always one keystroke away — and never shown before it's needed. Singletons (SSN, passport, licence, …) are NOT here and never expand. The bool = instances carry a companion tag box (phone: home/work/custom).
const EXPANDABLE_FIELDS: &[(&str, bool)] = &[
    ("addr", false),
    ("email", false),
    ("phone", true),
    ("web", false),
    ("alt_msg", false),
];

/// The standard profile fields in taxonomy order: (field_id, display label, tier). `name` is the always-granted display-name slot (formerly the lone name box); every other field defaults UNSHARED. Mirrors the table in docs/contact-system.md — keep the two in sync.
const STD_PROFILE_FIELDS: &[(&str, &str, &str)] = &[
    ("name", "Preferred name", "name"),
    ("first", "First", "name"),
    ("middle", "Middle", "name"),
    ("last", "Last", "name"),
    ("nick", "Nickname", "name"),
    ("prefix", "Prefix", "name"),
    ("suffix", "Suffix", "name"),
    ("maiden", "Maiden", "name"),
    ("phon", "Pronunciation", "name"),
    ("email", "Email", "reach"),
    ("phone", "Phone", "reach"),
    ("web", "Website", "reach"),
    ("alt_msg", "Other messaging", "reach"),
    ("addr", "Address", "place"),
    ("geo", "Lat / lon", "place"),
    ("tz", "Timezone", "place"),
    ("dob", "Date of birth", "personal"),
    ("pronouns", "Pronouns", "personal"),
    ("gender", "Gender", "personal"),
    ("lang", "Languages", "personal"),
    ("bio", "Short bio", "personal"),
    ("org", "Organisation", "work"),
    ("title", "Job title", "work"),
    ("ssn", "National ID / SSN", "sensitive"),
    ("passport", "Passport", "sensitive"),
    ("license", "Driver's licence", "sensitive"),
    ("tax_id", "Tax ID", "sensitive"),
    ("emergency", "Emergency contact", "sensitive"),
];

/// Tier display order + header titles. `custom` always sorts last — user-added fields (a second address, etc.).
const PROFILE_TIERS: &[(&str, &str)] = &[
    ("name", "Name"),
    ("reach", "Reach"),
    ("place", "Place"),
    ("personal", "Personal"),
    ("work", "Work"),
    ("sensitive", "Sensitive — you can't un-give these"),
    ("custom", "Custom"),
];

/// Catalog label for a standard profile field id — the tables above stay the canonical ids + docs mirror; the SCREEN reads thru here. `None` = not a standard id (a user-created custom field keeps the human's own label bytes, never translated).
fn profile_field_label(id: &str) -> Option<std::borrow::Cow<'static, str>> {
    let msg = match id {
        "name" => Msg::ProfileNamePreferred,
        "first" => Msg::ProfileNameFirst,
        "middle" => Msg::ProfileNameMiddle,
        "last" => Msg::ProfileNameLast,
        "nick" => Msg::ProfileNameNick,
        "prefix" => Msg::ProfileNamePrefix,
        "suffix" => Msg::ProfileNameSuffix,
        "maiden" => Msg::ProfileNameMaiden,
        "phon" => Msg::ProfileNamePronunciation,
        "email" => Msg::ProfileReachEmail,
        "phone" => Msg::ProfileReachPhone,
        "web" => Msg::ProfileReachWeb,
        "alt_msg" => Msg::ProfileReachAltMsg,
        "addr" => Msg::ProfilePlaceAddr,
        "geo" => Msg::ProfilePlaceGeo,
        "tz" => Msg::ProfilePlaceTz,
        "dob" => Msg::ProfilePersonalDob,
        "pronouns" => Msg::ProfilePersonalPronouns,
        "gender" => Msg::ProfilePersonalGender,
        "lang" => Msg::ProfilePersonalLang,
        "bio" => Msg::ProfilePersonalBio,
        "org" => Msg::ProfileWorkOrg,
        "title" => Msg::ProfileWorkTitle,
        "ssn" => Msg::ProfileSensitiveSsn,
        "passport" => Msg::ProfileSensitivePassport,
        "license" => Msg::ProfileSensitiveLicense,
        "tax_id" => Msg::ProfileSensitiveTaxId,
        "emergency" => Msg::ProfileSensitiveEmergency,
        _ => return None,
    };
    Some(tr(msg))
}

/// Catalog header for a profile tier id — same doctrine as [`profile_field_label`]; `None` only for an unknown tier (impossible from [`PROFILE_TIERS`], guarded anyway).
fn profile_tier_label(tier: &str) -> Option<std::borrow::Cow<'static, str>> {
    let msg = match tier {
        "name" => Msg::ProfileTierName,
        "reach" => Msg::ProfileTierReach,
        "place" => Msg::ProfileTierPlace,
        "personal" => Msg::ProfileTierPersonal,
        "work" => Msg::ProfileTierWork,
        "sensitive" => Msg::ProfileTierSensitive,
        "custom" => Msg::ProfileTierCustom,
        _ => return None,
    };
    Some(tr(msg))
}

/// One laid-out row of the You page. Render, layout, and scroll-extent passes all build this SAME plan (via [`you_rows_plan`]) so their row counts and positions never drift.
enum YouRow {
    /// Category header — carries the TIER ID; the draw site routes it thru [`profile_tier_label`] so headers translate.
    Header(&'static str),
    /// One line of the share hint under a tier header (the hint is two lines: what a tick means, then the per-friend override).
    ShareHint(usize),
    /// An editable field's LABEL line — index into `you_fields`: label left, the tag box (phone: home / work) and the default-share checkbox at the right end.
    FieldLabel(usize),
    /// The same field's VALUE line: a full-width box, with the hairline divider under it (Nick 2026-09-10: "vertical, line returns and horizontal hairline dividers like the chat screen, so the textbox for each entry is full width").
    FieldBox(usize),
    /// "Add a custom field" sub-header.
    AddHeader,
    /// The custom-field-name entry box (full width).
    AddInput,
    /// The "Add" pill under it.
    AddPill,
}

/// Build the ordered You-page row plan from the current field set: fields grouped under their tier header (only non-empty tiers get a header), then the add-field affordance, the reassurance note, the identity read-out, and the action pills. Pure over `fields` so render / layout / scroll-extent all agree on the row count and order.
fn you_rows_plan(fields: &[ProfileField]) -> Vec<YouRow> {
    let mut rows = Vec::new();
    for &(tier, _title) in PROFILE_TIERS {
        let mut any = false;
        for (i, f) in fields.iter().enumerate() {
            if f.tier == tier {
                if !any {
                    rows.push(YouRow::Header(tier));
                    if tier != "name" {
                        rows.push(YouRow::ShareHint(0));
                        rows.push(YouRow::ShareHint(1));
                    }
                    any = true;
                }
                rows.push(YouRow::FieldLabel(i));
                rows.push(YouRow::FieldBox(i));
            }
        }
    }
    rows.push(YouRow::AddHeader);
    rows.push(YouRow::AddInput);
    rows.push(YouRow::AddPill);
    // No reassurance note and no identity read-out (Nick 2026-09-10): nothing key-shaped belongs in the GUI — the default machine names are the one exception, and they live on the Fleet page.
    // No SavePill / AvatarPill (Nick 2026-09-02): fields save on focus-leave + page-navigate (save_you_fields diffs, so a no-change blur is free), and the avatar changes from YOUR contact page, not here.
    rows
}

/// The Region for the `i`th stacked row of the You page (natural line height, shifted by the content scroll). Shared by render + layout so every box sits exactly where its label draws.
fn you_row_rect(layout: &SettingsLayout, scroll: Coord, i: usize) -> fluor::region::Region {
    let inset = layout.content_inset();
    fluor::region::Region::new(
        inset.x,
        inset.y - scroll + i as Coord * layout.content_line_h(),
        inset.w,
        layout.content_line_h(),
    )
}

/// Parse one line of ANSI truecolor terminal output (vsf::inspect_vsf's format) into coloured text spans for in-app drawing. Handles `ESC[38;2;r;g;bm` (fg truecolor), `ESC[0m` (reset), and the bold/basic forms the inspector emits (`1;37` etc. → near-white); anything unrecognized resets. Colours land in fluor α+darkness via the platform pass.
fn ansi_line_to_spans(line: &str, default_colour: u32) -> Vec<(String, u32)> {
    let mut spans: Vec<(String, u32)> = Vec::new();
    let mut cur = String::new();
    let mut colour = default_colour;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            cur.push(c);
            continue;
        }
        // Escape sequence: expect '[' params 'm'; anything else is dropped.
        if chars.peek() != Some(&'[') {
            continue;
        }
        chars.next();
        let mut params = String::new();
        for pc in chars.by_ref() {
            if pc == 'm' {
                break;
            }
            params.push(pc);
        }
        if !cur.is_empty() {
            spans.push((std::mem::take(&mut cur), colour));
        }
        let parts: Vec<u32> = params.split(';').filter_map(|p| p.parse().ok()).collect();
        colour = match parts.as_slice() {
            [38, 2, r, g, b] => fluor::theme::dark(fluor::theme::fmt(fluor::theme::from_gamma2((r << 16) | (g << 8) | b))),
            [] | [0] => default_colour,
            // Bold/basic whites the inspector uses for emphasis.
            p if p.contains(&37) || p.contains(&97) => *theme::CONTACT_NAME_COLOUR,
            _ => default_colour,
        };
    }
    if !cur.is_empty() {
        spans.push((cur, colour));
    }
    spans
}

/// Viewer cap: the newest 2^15 decoded records. A capped 16 MiB log holds more than anyone scrolls thru in-app; `photonlog` serves the full-file cases.
const DIAG_LOG_MAX_ROWS: usize = 1 << 15;

/// The Region for the `i`th decoded record on the Diagnostics log viewer: HALF the natural line height (a log wants density), below the full-height header row, shifted by the content scroll. Shared by the render loop and the extent math so the scroll bound matches the drawn rows exactly.
fn diag_log_row_rect(layout: &SettingsLayout, scroll: Coord, i: usize) -> fluor::region::Region {
    let inset = layout.content_inset();
    let line = layout.content_line_h();
    let row_h = line * 0.5;
    fluor::region::Region::new(
        inset.x,
        inset.y - scroll + 2. * line + i as Coord * row_h,
        inset.w,
        row_h,
    )
}

/// Hit-id span reserved for the conversation's visible message rows. The map is u16 (~65k ids) so the width costs nothing; 256 one-line rows outruns even a portrait 4K monitor at minimum zoom (the old 64 was fine for phones but load-bearing on its "a taller screen doesn't exist" claim). One constant, referenced by the allocator, the render cap, and both dispatch range checks — they can never drift apart.
pub(crate) const MSG_HIT_SPAN: HitId = 256;

/// Photon-desktop as a `FluorApp`. Owns fluor's `DefaultChrome` (window frame), the dense hit-id counter for widget allocation, and an optional event-loop proxy clone for waking from background tasks.
///
/// `chrome` is `Option` because [`DefaultChrome::new`] needs the actual viewport size, which the host doesn't hand the app until [`FluorApp::init`] fires. `new()` is parameterless; everything else allocates in `init`.
/// What the chain says about signing schemes across the fleet — see `PhotonApp::fleet_schemes`.
#[derive(Clone, Debug, Default)]
pub struct FleetSchemes {
    pub floor: fgtw::fleet::scheme::Mask,
    pub declared: crate::linear_map::LinearMap<[u8; 32], fgtw::fleet::scheme::Mask>,
    pub locked: Vec<[u8; 32]>,
    pub members: usize,
    /// What each member says its hardware is (fgtw::fleet::plate constants); absent = unstated (an older build). The level shown is derived from it and is the device's own statement.
    pub kinds: crate::linear_map::LinearMap<[u8; 32], u8>,
    /// The devices outside the membership the chain has locked out (OpKind::LockListed).
    pub listed_locked: Vec<[u8; 32]>,
}

impl FleetSchemes {
    /// Members whose declared set is the full basket.
    pub fn full_count(&self) -> usize {
        self.declared.values().filter(|m| **m == fgtw::fleet::scheme::MASK_ALL).count()
    }
}

/// Spell a scheme mask for people: `Ed25519 · Falcon · SPHINCS+`.
pub fn scheme_words(mask: fgtw::fleet::scheme::Mask) -> String {
    use fgtw::fleet::scheme;
    let mut v = Vec::new();
    if mask & (1 << scheme::ED25519) != 0 { v.push("Ed25519"); }
    if mask & (1 << scheme::FALCON512) != 0 { v.push("Falcon"); }
    if mask & (1 << scheme::SPHINCS_PLUS) != 0 { v.push("SPHINCS+"); }
    if v.is_empty() { "none".into() } else { v.join(" \u{00b7} ") }
}

pub struct PhotonApp {
    /// The core: state and protocol, no pixels (app_core.rs). Fields move over a group at a time and are read as `self.core.field`.
    core: app_core::Core,
    chrome: Option<DefaultChrome<Px>>,
    hit_counter: HitId,
    event_proxy: Option<Arc<dyn WakeSender<PhotonEvent>>>,
    /// Every wheel and drag step summed — turns the chromatic wave's phase (until 2026-11-08 it also drove the noise's shimmer, which the rolled field dropped). MouseWheel events in `on_event` mutate this; everything else reads it.
    bg_scroll: isize,
    /// What zooms have moved the main pane's scroll by, in whole pixels, kept out of the noise's roll so the background stays still under a pinch (owner 2026-11-20).
    /// The noise rolls by the main pane's scroll (rounded as the pane draws it) less this, so a real scroll still carries it and a zoom never does.
    noise_pin: isize,
    /// The background noise as the frame on screen holds it: its vertical offset and base colour (`noise_scroll`, `noise_base`).
    /// The noise is one field under the whole screen (owner 2026-11-21: "that galois should be clean for the whole screen"), generated where it is drawn (fluor `noise_under`), so a frame that redraws only part of the screen must lay it at the offset the rest of the screen already shows: this one, or this one moved by the frame's memmove.
    noise_drawn: (isize, Option<u32>),
    /// The chrome's bg layer was left unpainted on a screen that had nothing in it (render_frame's `bg_layer_used`): the next screen that uses it paints it whole first.
    bg_layer_stale: bool,
    /// Whether to paint the top-centre zoom-percentage watermark. The host swallows the zoom events (Ctrl/Cmd + scroll / ± / 0) and updates `ctx.viewport.ru` directly, so we can't observe a zoom event — instead `render` arms this when `ru` changes WHILE a zoom modifier is held, and the `ModifiersChanged` handler clears it the instant the modifier is released. Not time-based: it persists exactly as long as Ctrl/Cmd stays down after a zoom began. (Android pinch — show from two-fingers-down to release — waits on fluor's multi-touch `Touch` event, which doesn't exist yet.)
    zoom_hint: bool,
    /// Previous frame's `ru`, for the frame-to-frame change detection that arms `zoom_hint`. Seeded to 1.0 (the host's default zoom).
    last_ru: f32,
    /// Wave-phase animation accumulator for the "query in flight" cue. Advances at `2π rad/s` (1 full cycle/sec) in `tick()` while `state == LaunchState::Attesting` (or future `AppState::Searching`); held constant otherwise so the wave stays idle when the app is. Summed into the scroll-driven base phase in `render()`. Wraps mod TAU each frame so it stays in `[0, 2π)` and float precision doesn't drift over a long-running query.
    attest_anim_phase: f32,
    /// When the attest band last repainted while the handle proof ran: the proof keeps the cores, the band repaints at `PROVING_FRAME_EVERY`.
    attest_band_drawn_at: Option<std::time::Instant>,
    /// Set by the tick for one frame: repaint only the attest band of the bg layer (spectrum and wordmark), never the whole layer.
    attest_band_only: bool,
    /// The attest stage the screen last drew (handle_query::ATTEST_STAGE): while the proof holds the animation still, a change of stage is the edge that draws a frame.
    attest_stage_drawn: u8,
    /// Last `tick()` timestamp; used to compute the per-frame `delta_time` that `attest_anim_phase` advances by. `None` until the first tick fires.
    last_tick: Option<Instant>,
    /// The display frames passed between ticks (driver.rs FrameClock): every per-frame step runs once for each.
    #[cfg_attr(not(target_os = "ferros"), allow(dead_code))]
    frame_clock: driver::FrameClock,
    /// Top-level app state machine. Launch(LaunchState) at startup; transitions to Ready after a successful attestation lands via `tick`'s `HandleQuery::try_recv` poll. Cloned out of [`super::state::AppState::Default`] at construction; mutated in `on_event` (textbox edits flip `Error → Fresh`), `tick` (handle_query result drives the Launch → Ready transition), and submission (`Fresh → Attesting`).
    state: AppState,
    /// Handle textbox — sits in the launch screen's `attest_block.textbox` slot. Holds the user's typed handle until Enter or Attest-click; geometry recomputed on every resize / zoom via `update_widget_layout`. `None` until [`FluorApp::init`].
    textbox: Option<Textbox>,
    /// "Attest" button — sits in the `attest_block.attest` slot. Click fires the same submission path as Enter in the textbox. `None` until init.
    attest_btn: Option<Button>,
    /// Currently-focused widget id, or `None` when nothing's focused (Esc, background click, first launch). Source of truth for keyboard delivery — widgets' internal `focused` flags are derived state set by `widget::apply_focus_change` after this updates.
    focused: Option<HitId>,
    /// Blinkey timer for the focused textbox cursor. `tick()` polls it and writes `textbox.blinkey_visible` accordingly; resets on every keystroke so the cursor stays solid thru typing instead of strobing.
    blink_timer: BlinkTimer,
    /// The screen `tick()` last saw — its per-tick diff against `self.state` is THE page-change hook: any screen swap drops textbox focus (and with it the blinkey + Android IME) no matter which of the many `self.state =` sites caused it. Screen granularity, not state granularity: Launch sub-states are one screen (Error→Fresh happens ON the recovery keystroke — defocusing would eat it), Ready↔Searching share the contacts screen (the search box owns the in-flight search), each Settings page counts as its own.
    last_screen: AppState,
    /// Which presence SURFACE is being watched this tick (None = none: no pings, no beacons): 0 = Ready/contacts, 1 = an open conversation (single-contact ping), 2 = the Fleet page. Transition into a surface is the entry edge — an immediate ping — per the demand-driven model (Nick 2026-09-02).
    presence_surface: Option<u8>,
    /// The conversation-enter presence probe: (contact, when the open-ping fired). The verdict tick clears it at one second — offline if no pong landed since.
    presence_probe: Option<(ContactId, Instant)>,
    /// Last time the user actually POKED this device — a press, a key press or a text commit; never a hover, a scroll or a focus gain (Nick 2026-10-10: "has to be an actual tap or click; scrolling doesn't count, hovering doesn't count"). This is the clock the notification recency guard reads: the old any-event clock kept being renewed by the mouse crossing a still-focused window, so the desktop counted itself as looking and the phone stayed silent.
    last_poke: Option<Instant>,
    /// Pubkeys the status checker will answer pings from — kept in lockstep with `self.core.contacts` (seeded on resume-load, appended on add). Shared `Arc<Mutex<..>>` with the checker thread.
    contact_pubkeys: crate::network::status::ContactPubkeys,
    /// Pairwise pong-seal keys (peer DEVICE pubkey → key), shared with the checker thread: it seals each outgoing pong's sensitive tail (sync rows + name + avatar pin) to the pinging device and opens inbound tails with the responder's entry. Derived HERE on the UI thread — friend keys from the static identity DH, sibling keys from the shared identity seed + the sorted device pair — so the identity seed itself never enters the RX worker (secret-memory hygiene). Kept in lockstep with `contact_pubkeys`: the same reseed walk refills both.
    pong_seal_keys: crate::network::status::PongSealKeys,
    /// Background CLUTCH keypair-generation results (the 8 ephemeral keypairs per ceremony). Drained in `tick` → stores keypairs on the contact + flips it to a ready-to-offer state.
    clutch_keygen_tx: std::sync::mpsc::Sender<crate::network::ClutchKeygenResult>,
    clutch_keygen_rx: std::sync::mpsc::Receiver<crate::network::ClutchKeygenResult>,
    /// Background KEM-encapsulation results (responder's reply to an offer). Drained in `tick` → sends the KEM response.
    clutch_kem_encap_tx: std::sync::mpsc::Sender<crate::network::ClutchKemEncapResult>,
    /// Background ceremony-completion results (avalanche-expand → friendship chains + eggs proof). Drained in `tick` → sends complete, marks the contact CLUTCH-complete.
    clutch_ceremony_tx: std::sync::mpsc::Sender<crate::network::ClutchCeremonyResult>,
    /// KEM-decap job channel — the fourth CLUTCH job stage (2026-08-15): opening a peer's KEM response is 8 PQ decapsulations and ran inline in three drain arms, the last non-UI work on the UI thread.
    clutch_kem_decap_tx: std::sync::mpsc::Sender<crate::network::ClutchKemDecapResult>,
    /// Peer-avatar background downloads (fetched from FGTW by handle, off the UI thread). The result carries the decoded VSF-RGB pixels (or None if the peer has no avatar / fetch failed); the drain in `check_status_updates` colour-converts and installs them on the matching contact.
    avatar_dl_tx: std::sync::mpsc::Sender<crate::ui::avatar::AvatarDownloadResult>,
    avatar_dl_rx: std::sync::mpsc::Receiver<crate::ui::avatar::AvatarDownloadResult>,
    /// Attachment blobs verified + stored OFF the UI thread: the receive arm hands (sealed, key, hash, seed) to a worker that AEAD-opens the whole blob, checks its content hash, and writes it to blob storage — all heavy on the render thread inline (an arbitrary-size file). The worker posts back here on success; the drain sends the attach_have confirm (needs the keypair + checker) and clears the compose wrap.
    attach_installed_tx: std::sync::mpsc::Sender<AttachInstalled>,
    /// Picked files prepared off-thread (sniff + dims + micro preview) — the drain sends them.
    attach_prepared_tx: std::sync::mpsc::Sender<AttachPrepared>,
    /// Decoded attachment pictures by hash (preview blobs and Original decodes): (w, h, packed display pixels); None = decode failed, don't ask again this session.
    img_cache: crate::linear_map::SortedMap<[u8; 32], Option<(usize, usize, Vec<Px>)>>,
    img_pending: crate::linear_map::SortedSet<[u8; 32]>,
    img_decoded_tx: std::sync::mpsc::Sender<([u8; 32], Option<(usize, usize, Vec<Px>)>)>,
    img_decoded_rx: std::sync::mpsc::Receiver<([u8; 32], Option<(usize, usize, Vec<Px>)>)>,
    /// Presence probes landed (viewer.rs drain_presence_probes) — the wrap re-measures and the screen repaints.
    presence_tx: std::sync::mpsc::Sender<()>,
    /// The viewer's decode from the worker — opsin's folded `Loaded`, or why it failed (viewer.rs drain_img_view).
    img_view_tx: std::sync::mpsc::Sender<([u8; 32], Result<opsin::view::Loaded, String>)>,
    img_view_rx: std::sync::mpsc::Receiver<([u8; 32], Result<opsin::view::Loaded, String>)>,
    /// Preview blobs the last render wanted: (contact handle, hash, held here) — drained into decode jobs / fetches on the tick (the walk cannot borrow &mut self).
    img_wants: Vec<([u8; 32], [u8; 32], bool, bool)>,
    /// ATTACHMENT HEADS (flag day 2026-10-07): heads the last render needed for rows it laid out — (peer handle hash, head hash) — drained into a read job (held) or a fetch (missing, any network: a head is a few KB). `head_pending` = a read is out; `head_failed` = a held head would not parse (never re-asked this session). The channel carries each read back to hydrate every row that points at it.
    head_wants: Vec<([u8; 32], [u8; 32])>,
    head_pending: crate::linear_map::SortedSet<[u8; 32]>,
    head_failed: crate::linear_map::SortedSet<[u8; 32]>,
    head_tx: Option<std::sync::mpsc::Sender<([u8; 32], Option<crate::types::AttachHead>)>>,
    head_rx: Option<std::sync::mpsc::Receiver<([u8; 32], Option<crate::types::AttachHead>)>>,
    /// The open image viewer / text reader (viewer.rs) and the hit-id base of their pills (back, save, the pane itself); `viewer_view_base` is the block opsin's view widgets are built on (stable across images, so the overlay tables cover them).
    viewer: Option<viewer::Viewer>,
    reader: Option<viewer::Reader>,
    viewer_base: HitId,
    /// The replayed wave screen (replay.rs): open over the conversation while Some; its hit slots start at `replay_base`.
    wave_replay: Option<replay::WaveReplay>,
    /// The open beam video spool's ticket for the wave in progress (saved only when the user saves beam video, wave/spool.rs) — its keep or its discard decides the file.
    beam_ticket: Option<crate::wave::spool::BeamTicket>,
    replay_base: HitId,
    viewer_view_base: HitId,
    /// History pages opened off-thread (see HistPageOpened) — the drain merges; merging is the cheap half since the (timestamp, content-hash) index landed.
    hist_opened_tx: std::sync::mpsc::Sender<HistPageOpened>,
    /// Sibling chain_sync blobs opened off-thread (see ChainSyncOpened) — the drain adopts.
    chain_sync_opened_tx: std::sync::mpsc::Sender<ChainSyncOpened>,
    /// Chat-frame braid decrypts finished off-thread (see BraidRxDecrypted) — the drain commits.
    braid_rx_tx: std::sync::mpsc::Sender<BraidRxDecrypted>,
    /// Gap-refill replays minted by commit_braid_rx: buffered frames whose predecessor just committed, re-entering the arm's full gates ahead of new channel items (FIFO — a refilled N+1 processes before anything newer).
    chat_replay_queue: std::collections::VecDeque<crate::network::status::StatusUpdate>,
    /// GROUP frames from a signer the roster did not name yet, per group, replayed thru `chat_replay_queue` when that roster's standing set moves (molecules.rs `hold_molecule_frame`).
    molecule_held_frames: Vec<(crate::types::molecule::MoleculeId, crate::network::status::StatusUpdate)>,
    /// GROUP frames as their authors signed them, per group (molecules.rs `store_group_frame`): what a member hands on to another member who missed them while the author is away.
    molecule_frames: Vec<molecules::GroupFrame>,
    /// Send braid encrypts finished off-thread (see BraidTxEncrypted) — the drain commits.
    braid_tx_tx: std::sync::mpsc::Sender<BraidTxEncrypted>,
    /// Handles we've already kicked an avatar download for this session, so we don't re-spawn a fetch every time a conversation is reopened or the contact list re-renders.
    avatar_dl_started: crate::linear_map::SortedSet<[u8; 32]>,
    /// Handles whose held copy alone was read this session (`spawn_avatar_download_with` for a contact with no device key yet): the whole fetch still runs once a device is known.
    avatar_local_started: crate::linear_map::SortedSet<[u8; 32]>,
    /// Mutual peers we've sent a direct P2P AvatarRequest to, mapped to the eagle-time we sent it. The per-tick sweep asks each mutual peer once, then — if no AvatarResponse has installed an avatar within `AVATAR_P2P_FALLBACK_OSC` — falls back to FGTW. So a friend's avatar comes from the friend first, and FGTW only covers the case where the friend is offline or avatar-less.
    avatar_req_pending: crate::linear_map::LinearMap<[u8; 32], i64>,
    /// Friends whose picture we asked our siblings for this session (want_avatar_from_siblings): once each.
    avatar_want_sent: crate::linear_map::SortedSet<[u8; 32]>,
    /// Our own picture asked of our siblings (want_own_avatar_from_siblings): which siblings, at which fleet `profile.avatar_ts` (conversation.rs OwnAvatarAsk).
    own_avatar_asked: conversation::OwnAvatarAsk,
    /// Fleet-first keygen gate edge state — true while the gate is actively holding friend keygens (logs the hold and the release ONCE each, not per tick).
    keygen_fleet_gate_holding: bool,
    /// The molecule panel's Bonds rows as last drawn (render builds them, the tap handler reads them — one list, so the drawn rows and the tap map never disagree).
    bond_rows: Vec<BondRow>,
    /// Bonds edits not sent yet, (group, party): an invite to send, or an open invite to withdraw. They go out when the Bonds page is left (Nick 2026-10-24), so selecting and unselecting is free until then.
    bonds_staged: Vec<(crate::types::molecule::MoleculeId, [u8; 32])>,
    /// The highest era index ever seen for each conversation (adverts, deliveries, answers): a newly minted era goes past every one of them (bonds.rs `era_index_floor`). RAM only, refilled by the next advert.
    era_index_seen: crate::linear_map::LinearMap<crate::types::FriendshipId, u64>,
    /// (chains id, era tag) of frames dropped for an era we do not hold that already went to the era-mismatch heal: one heal per new unknown tag, never one per frame.
    era_unknown_frames: crate::linear_map::LinearSet<(crate::types::FriendshipId, u32)>,
    /// Who minted each conversation's pending era — two members minting the same index converge on the LOWER party's.
    pending_minter: crate::linear_map::LinearMap<crate::types::FriendshipId, [u8; 32]>,
    /// Groups whose next mint waits for the pending era to cut over (a leave or cadence edge that landed mid-mint): minted in `after_molecule_cutover`.
    molecule_mint_after_cutover: crate::linear_map::LinearSet<crate::types::molecule::MoleculeId>,
    /// Last `[` Press timestamp; `None` until first press. Combined with `chord_lb_release` decides whether `[` is currently held — see `brackets_held`.
    chord_lb_press: Option<Instant>,
    /// Last `[` Release timestamp. `None` until first release.
    chord_lb_release: Option<Instant>,
    /// Mirror of `chord_lb_press` for `]`.
    chord_rb_press: Option<Instant>,
    /// Mirror of `chord_lb_release` for `]`.
    chord_rb_release: Option<Instant>,
    /// Toggle for the `[]h` chord — paints a per-hit-id random-colour overlay over the entire frame so widget hit zones are visually distinguishable. Synced to `paint::DEBUG_SHOW_HITMASK` for the finalize debug branch.
    show_hitmask: bool,
    /// 256-entry colour table indexed by `hit_test_map` byte. Regenerated each time `[]h` toggles on so distinct IDs get visibly distinct colours. Empty until the chord first arms; cleared back to empty has no effect (the overlay skips when empty).
    debug_hit_colours: Vec<u32>,
    /// The 8-bit front opsin's viewer (8-bit only) draws into at a wider depth, widened under the frame (`Depth::paint_8bit`); stays empty at 8 bits.
    front8: Vec<fluor::pixel::Argb8>,
    /// "Were both brackets held last frame?" — read in `damage_rect` so the frame following a release still includes the chord-hint bbox (one extra paint to clear stale hint pixels), and the toggle is debounced thru a full frame.
    last_chord_held: bool,
    /// True when anything OTHER than self-damage-tracking widget state changed since the last render — screen content is immediate-mode (contact rows, bubbles, banners, toasts all re-rasterize as a function of app state), so any state change that could move content claims the full viewport in `damage_rect`. What stays narrow: pure widget frames (blinkey flips, drag-select growth) where the widgets' own `damage_rect`s are the whole story. Set by every event except `CursorMoved` (hover lives in the host overlay pass; drag-select is textbox-tracked), by every content-flavoured `needs_redraw` in `tick`, and cleared at the end of `render`. Starts true so the first frame paints everything.
    scene_dirty: bool,
    /// The person's people as the identity service handed them (ferros, FACETS.md "People"): each a contact by handle proof, pinned identity key, genesis and the name the person gave them. Empty elsewhere.
    people: Vec<fgtw::people::Person>,
    /// True when the dual-ring vault flagged a damaged ring on open this session. Drives the persistent amber banner on the Ready screen. Sticky for the session.
    vault_degraded: bool,
    /// The amber banner was raised by the writer latch (not by a heal-at-open or a dead open) — only that kind may clear itself when a later persist succeeds.
    vault_degraded_latched: bool,
    /// The severity above degraded (split 2026-09-03): values were pruned/lost, or no vault opened at all. Drives the RED banner — degraded says "distrust", this says "something is gone". Sticky for the session.
    vault_data_lost: bool,
    /// Green confirmation band on the Ready screen ("Device added \u{221a}"). Event-shown, interaction-cleared (clear_hints), NEVER time-based. Stacks above the amber warning bands.
    ready_toast: Option<String>,
    /// The FULL screen state the toast was first RENDERED on — captured lazily by the tick; any mismatch means the user navigated, which clears the toast (screen change = acknowledgement). The whole AppState VALUE, not its discriminant: every Settings page shares one discriminant, so page-to-page navigation inside the panel never cleared ("changing from page to page in settings doesn't clear the toast").
    ready_toast_screen: Option<AppState>,
    /// nunc-time clock sanity check: result channel + drain. The worker (one-shot, off-thread) posts the consensus-vs-system offset here; `drain_clock_check` reads it and updates `clock_off`.
    clock_check_tx: std::sync::mpsc::Sender<crate::network::ClockCheckResult>,
    clock_check_rx: std::sync::mpsc::Receiver<crate::network::ClockCheckResult>,
    /// `Some(offset_osc)` when the last consensus said the system clock is off by more than the threshold (true − system, OSCILLATIONS; positive = system behind). Drives the amber "clock off" banner. Tracks the LATEST verdict, not sticky — a corrected clock clears it on the next clean check.
    clock_off: Option<i64>,
    /// The latest nunc consensus verdict in OSCILLATIONS, kept even when the clock is fine: (offset = true − system, confidence half-width). The update stamp window's forward-fail tiebreak reads this — the "honest clock" consulted exactly when a manifest claims time travel (docs/updates.md staged clock) — and the About page renders it. `None` until the first successful consensus.
    clock_consensus: Option<(i64, i64)>,
    /// Watches the wall clock against the monotonic clock; a gross unexplained jump (NTP step, long sleep, or an adversary moving the clock after boot) triggers a fresh consensus re-check.
    clock_jump: crate::network::ClockJumpDetector,
    /// When the last nunc verdict was requested — the hourly discipline cadence (see the tick in status.rs). `None` = never asked, so the first online tick asks.
    clock_last_check: Option<std::time::Instant>,
    /// Fleet-inbox drain: a one-shot off-thread pull of this identity's pending worker-observed events (bind-attempt alerts, docs/fleet-inbox.md). `drain_fleet_inbox` reads the result and surfaces a notice. Kicked once per attest/resume.
    inbox_check_tx: std::sync::mpsc::Sender<Vec<crate::network::fgtw::FleetInboxEvent>>,
    /// FGTW connectivity state — flipped by `HandleQuery::try_recv_online`. Drives the top-left chrome orb's colour (red offline / green online). Starts false; the background worker reports the first real status within the first second of launch.
    online: bool,
    /// What the orb's ring last showed for network_reachable (online or a peer heard): the tick moves the ring on its edge.
    shown_reachable: bool,
    /// A clone of the Photon brand orb (chrome's default app_icon) kept so the orb can be RESTORED after a conversation swapped it for the peer's avatar. `None` if the orb asset failed to decode.
    photon_orb: Option<fluor::host::icon::Icon>,
    /// Which contact the top-left orb currently shows (its avatar + their presence-tier ring). `None` = the Photon orb + our own FGTW connectivity ring. Diffed each tick so the Icon rebuild happens only on a change, not every frame.
    orb_contact: Option<ContactId>,
    /// The FULL derived key the orb was last built from — see update_orb's diff comment. None = brand orb.
    orb_key: Option<(ContactId, bool, [u8; 64], u32, bool)>,
    /// On a safe circle (ferros), the key of our own face the orb shows outside a conversation (`own_face_key`); None when it shows anything else.
    orb_self: Option<u64>,
    /// During an Active full-screen wave the orb is a SOLID disk in the wave's path colour (Nick 2026-09-28) — this holds the colour last set, None otherwise; leaving the wave forces the normal orb back.
    orb_wave: Option<u32>,
    /// The contact-list ring colours as last PAINTED, diffed each tick — the same doctrine as the orb's per-tick diff, because ring state is DERIVED (validated_path appearing, reached_via_relay flipping, TTL expiry) and half its inputs mutate without any repaint-marked event: the ring held its old colour until a page change forced a re-raster (field, 2026-08-05). Empty until the first tick.
    painted_ring_tiers: Vec<u32>,
    /// Each Ready row's presence ring as the last frame drew it (whose, the colour, the box), rebuilt by every render: a ring that changed alone is drawn again in its box, never the whole frame (`render::ring_rects`).
    ready_rings: Vec<render::DrawnRing>,
    /// The boxes owed a frame alone (a presence ring that changed, a conversation strip's live age), taken by the next `damage_rect` and cleared by the render.
    ring_damage: Vec<PixelRect>,
    /// Whether the orb's current contact had an avatar when the orb was last built — part of the diff key so a mid-conversation avatar download upgrades the orb from the gradient placeholder.
    orb_had_avatar: bool,
    /// Contacts-page handle search/add textbox (Ready state). Distinct from `textbox` so content doesn't bleed between Launch (handle being attested) and Ready (handle being added as a contact).
    contacts_textbox: Option<Textbox>,
    /// Plus button to the right of `contacts_textbox` — clicking it (or pressing Enter in the textbox) triggers the add-contact flow (`HandleQuery::search`). Will eventually carry an idle "+" glyph and an in-progress rotating-hourglass animation (legacy port from `compositing.rs`); that lands when `ProgressButton` gets extracted to fluor.
    contacts_plus_btn: Option<Button>,
    /// Conversation-screen message compose box (Conversation state). Distinct from the launch/search boxes so content never bleeds between screens. Enter sends (`submit_message`); the contents encrypt onto the open contact's friendship chain.
    message_textbox: Option<MultiTextbox>,
    /// Compose drafts, one per conversation holding one (drafts.rs, storage/drafts.rs) — unsent text, each stamped with its last edit and shared fleet-wide on every save edge (newest edit wins). Linear search: one entry per conversation with unsent text.
    drafts: Vec<(crate::types::ConversationId, crate::storage::drafts::Draft)>,
    /// The booted ledger (manage.rs, storage::booted): every contact this identity booted, re-emitted as a roster tombstone on every push and consulted before any path mints a contact. Loaded with the contacts at attest. Linear search: a handful of entries.
    booted: Vec<crate::storage::booted::Booted>,
    /// A two-tap Manage-page clear armed: Some(false) = clear waves, Some(true) = clear all history. Any other press disarms.
    contact_clear_armed: Option<bool>,
    /// The vault's drafts have been read into `drafts` (writes wait for this, or they would clobber drafts not yet seen).
    drafts_loaded: bool,
    /// The drafts load is out on the job worker.
    drafts_loading: bool,
    drafts_rx: Option<std::sync::mpsc::Receiver<Result<Vec<(crate::types::ConversationId, crate::storage::drafts::Draft)>, crate::storage::StorageError>>>,
    /// An edit to the open draft has gone unwritten since this instant — the write is due 60 s after it.
    draft_dirty_since: Option<Instant>,
    /// The compose bar as last seen by the drafts tick; a change is the edit edge.
    draft_seen: Option<drafts::ComposeSeen>,
    /// The open conversation's draft still has to be put back into the compose bar (the tick holds the text renderer it needs).
    draft_restore_pending: bool,
    /// A newer draft for the OPEN conversation arrived from another device (drafts.rs merge_remote_drafts): the next tick replaces the compose bar with it.
    draft_replace_pending: bool,
    /// Compose-box FLING velocity in pixels per frame (Nick 2026-09-09): a finger drag on the box scrolls its text and each move overwrites this with the frame's delta; the release leaves it running and every tick applies it, then decays it — magnitude right-shifted by one and minus one, so it reaches exactly zero and zero means done. Wheel notches scroll but never fling. Runtime only.
    compose_fling: i32,
    /// LIST FLING velocity in pixels per frame (Nick 2026-10-03, Android): a touch drag's last pixel delta on a pane; on release the tick keeps scrolling by it and sheds one pixel per frame until zero (driver.rs pane_scroll).
    list_fling: i32,
    /// The last five FRAMES' drag deltas (pixels per frame, a still frame = 0) while the finger is down — the fling is their MEDIAN (Nick 2026-10-06: "we actually need the median of the last five samples … of the last five frames … samples != frames, like if we have zero delta, we don't get 60sps, we get 0"). Pointer moves are accumulated per frame in `fling_frame_acc` and pushed by the tick, which runs at vsync for as long as the finger is down (PhotonActivity.scheduleNextFrame), so a held-still finger pushes zeros and a lift after a pause flings nothing.
    fling_recent: [i32; 5],
    /// This frame's accumulated drag delta, pushed into `fling_recent` by the tick.
    fling_frame_acc: i32,
    /// SCROLL INSTRUMENT (dev builds, 2026-10-06): per press — frames sampled, wheel events seen, pixels dragged; memmove-hinted vs full render frames; one line at the fling's start and one at its end.
    drag_frames: u32,
    drag_events: u32,
    drag_px: i32,
    fling_logged: bool,
    scroll_frames_hinted: u32,
    scroll_frames_full: u32,
    /// Dev instrument: refused memmove hints logged since the press (capped per press) and whether `scene_dirty` was ALREADY set when the tick began — true = the previous render or an event set it, false = the tick itself did (`redraw_why` then names the line).
    hint_refusals_logged: u32,
    dirty_before_tick: bool,
    /// The screen owes a frame for a change made OUTSIDE a draw tick (Android's service tick, `headless_tick`, drains the network on the main looper between frames): the next tick finds `scene_dirty` already raised, so its own "raised this tick" test cannot see it — this flag can (2026-11-01, an invitation sat unseen until a touch).
    scene_owed: bool,
    /// Dev instrument: the first tick checkpoint (a driver.rs line) that found `scene_dirty` newly set this tick; 0 = the tick left it alone.
    dirty_blame_line: u32,
    /// Dev instrument (the idle whole-frame hunt, ferros Pro 2026-11-17: Ready repainted whole about once a second at rest): the event that raised `scene_dirty` from clear, whether the previous render left it set, the redraw asks since the last frame (each a source file and line, `RedrawAsk`), and the whole frames logged this stats window.
    dirty_event: &'static str,
    dirty_after_render: bool,
    frame_why: Vec<RedrawAsk>,
    whole_frames_logged: u32,
    /// SCROLL AS A MEMMOVE (Nick 2026-10-06, "how do we make it so it's just a mem move like we do with moving the window"): the scrollable pane's rigid shift this frame in viewport pixels (+ = content moved DOWN), accumulated by `pane_scroll` while the offset stays inside its bounds and read by `damage_rect`, which arms the hint below; zero when nothing scrolled rigidly. Cleared at the end of every render.
    scroll_shift: i32,
    /// The hint `damage_rect` armed for THIS frame — (pane rect, dy, the exposed band): `scroll_hint` hands rect + dy to the host (scratch + persistent screen memmove), the render shifts the bg layer and the hit map the same way and paints only the band plus the repainted overlays. `None` = an ordinary repaint.
    scroll_hint_armed: Option<(PixelRect, i32, PixelRect)>,
    /// A memmove frame's damage as up to four disjoint rects (`damage_rects`), set with the hint by `damage_rect`; empty on every other frame.
    damage_parts: Vec<PixelRect>,
    /// What the LAST render drew as the scrollable pane: which screen (1 = conversation list, 2 = the contacts block), its rect, and the FIXED rects drawn over it (a toast, the standing bands, the orb where it reaches in) — a shift must repaint each of those where it sits AND where its smeared copy lands, so the next frame's `damage_rect` reads them here.
    last_pane: Option<(u8, PixelRect, Vec<PixelRect>)>,
    /// Send button overlaid inside `message_textbox`'s right edge — mirrors the contacts-screen search `+` button (same size, same overlay treatment). Clicking it sends the compose box contents, same as pressing Enter.
    message_send_btn: Option<Button>,
    /// The purple chain-link button beside send: turns the detected URL into a tagged link with a trimmed label (messaging::compose_link_click). Shown only while a bare URL sits in the box.
    compose_link_btn: Option<Button>,
    /// The PAPERCLIP: always beside send in the compose bar — Android opens the any-file picker, desktop points at drag-and-drop (typed attachments 2026-09-10; the old staged paperclip left with the resample card and nothing replaced it).
    compose_attach_btn: Option<Button>,
    /// REDRAW-STORM forensics (2026-09-10, Nick's phone at 100% CPU on Ready with nothing moving): the source lines that asked for a redraw since the last report (`RedrawAsk`: file and line), and the tick/dirty counters behind the once-per-five-seconds report in `tick`.
    redraw_why: Vec<RedrawAsk>,
    tick_stat_at: Option<std::time::Instant>,
    tick_stat_n: u32,
    tick_stat_dirty: u32,
    /// Per-section tick cost since the last report (label, summed ms) — the idle screen's 3 ms tick on a phone (2026-09-10) had to be named section by section.
    tick_prof: Vec<(&'static str, f32)>,
    /// Express frames opened recently, by nonce — the replay guard's memory (bounded; oldest dropped in blocks). See wave_ui::drain_express_signals.
    express_seen: Vec<[u8; 24]>,
    /// Android keep hold: +1 = a keep transcode started (hold a partial wake lock), −1 = it finished (release), 0 = nothing; polled by Kotlin each frame like the session broadcast.
    pub pending_keep_hold: i8,
    /// A wave just started with no reachable address for this device: the next tick pushes our record to it and sweeps presence (set from the engine-start path, which holds only &self).
    wave_needs_addresses: std::cell::Cell<Option<[u8; 32]>>,
    /// The last frame the ACTIVE wave screen was repainted for its own sake: the timer, the live stats and the ring change at most once a second (Nick 2026-09-12: "wave screen should update at most every second").
    last_wave_redraw: Option<std::time::Instant>,
    /// The beam picture generation the compact bar's thumbnail last painted (`beam_session::PICTURE_GEN`): minimised, a new picture is the edge that repaints the scene, every fourth one, so the thumbnail moves without the whole frame redrawing at the camera's rate under someone typing.
    bar_picture_gen: u64,
    /// THE FLEET HOLDS EVERYTHING (Nick 2026-10-07): the replication sweep's edges — rows arrived (the total row count moved), presence probes landed, the network went unmetered — each sets this, and one sweep runs per edge. `replicate_rows_seen` / `replicate_metered` are the remembered sides of the first and last edge.
    replicate_dirty: bool,
    replicate_rows_seen: usize,
    /// THE RE-WRAP PASS (attachments.rs `rewrap_gate`, v146): the wrapper hbs of v122–145 rows already handed to it this session, and its job in flight — the replication sweep waits on that job, so a wrapper rebuilt here from a raw copy is never fetched from the fleet.
    rewrap_seen: crate::linear_map::SortedSet<[u8; 32]>,
    rewrap_rx: Option<std::sync::mpsc::Receiver<()>>,
    /// Blob asks already answered, by the hash of the signed frame: the direct and relay copies of one ask carry the same bytes, so the second copy is dropped however late it lands. Capped by count, never aged.
    attach_asks_seen: std::collections::VecDeque<[u8; 32]>,
    /// Last keygen pickup scan (spawn_next_pending_keygen runs at 4 Hz, not per vsync).
    last_keygen_pickup: Option<std::time::Instant>,
    /// Our identity party id, memoized per seed: it is an ed25519 public-key derivation, and the tick asked for it once per contact per vsync (thirty-odd scalar multiplications a frame on an idle phone, 2026-09-10 profile).
    identity_pid_cache: std::cell::Cell<Option<([u8; 32], [u8; 32])>>,
    /// `true` while an add-friend FGTW search is in flight (between `submit_add_friend` firing `hq.search` and `on_search_result` landing). Drives the rotating-hourglass-over-the-plus-button cue.
    add_in_flight: bool,
    /// Hourglass rotation in degrees, advanced with a stochastic wobble each tick while `add_in_flight`.
    hourglass_angle: f32,
    /// xorshift state for the hourglass wobble — avoids a `rand` call per frame.
    hourglass_rng: u64,
    /// Last add-friend result as (text, α+darkness colour), shown below the search box until the next search starts. `None` = nothing to show. "added {h}" green, "not found" / "error: …" red.
    search_status: Option<(String, u32)>,
    /// One-shot Android soft-keyboard request. `change_focus` sets `Some(true)` when focus enters a textbox and `Some(false)` when it leaves; `wants_keyboard` returns and clears the value. The Activity reads the JNI signal after each touch and calls `InputMethodManager.show/hide` accordingly. Stays `None` on idle frames so the Activity doesn't churn the IME.
    pending_keyboard_request: Option<bool>,
    /// One-shot: set true when the compose box is cleared on send, so the Android host restarts IME input and a predictive keyboard doesn't re-materialise the just-sent text. Drained by `wants_input_reset`.
    pending_input_reset: bool,
    /// Adding a device, the sponsor's side (fgtw::flow::add, shared with ferros): candidates, the pick, the words match, contention and the add under way all live in the machine.
    /// Made at the first fold of our chain; an add under way rests in the vault (`add_state`).
    add: Option<fgtw::flow::add::Add>,
    /// The machine's view after its last step, which the AddDevice screen draws (render reads this, never the machine).
    add_view: Option<fgtw::flow::add::View>,
    /// The machine's one deadline (Eagle oscillations) and why: the driver wakes for it and steps `Event::Wake` when it passes.
    add_wake: Option<(i64, fgtw::flow::Wake)>,
    /// The radios the machine asked for (BLE scan, NFC reader), which the driver's per-tick radio diffs read.
    add_radios: (bool, bool),
    /// Whether the machine was last told the AddDevice screen is shown (diffed per tick, so every exit path closes the flow).
    add_page_shown: bool,
    /// Whether the machine was last told this device holds the fleet key (diffed against the RAM copy, so a key from any recover path reaches it).
    add_key_held: bool,
    /// The BLE scan's hearings already handed to the machine: beacons heard after this are fed as `BeaconHeard`.
    add_ble_fed: Option<std::time::Instant>,
    /// AddDevice flow: the entry text last handed to the machine as `Words` (a tick where nothing was typed sends nothing).
    add_device_wordcheck_text: String,
    /// AddDevice flow: base hit id for the tappable candidate rows (BLE/tap select). Row `i` stamps `add_candidate_hit_base + i`; up to 8 rows.
    add_candidate_hit_base: HitId,
    /// Unknown device keys that announced a signed transfer at us (StatusUpdate::StrangerFrame), each acted on once per session: the stale-fold edge that re-asks the seed for the contacts in `fleet_asked`. Bounded at 64, oldest out.
    stranger_seen: Vec<[u8; 32]>,
    /// Diagnostics "Submit" flow: result of the off-thread log upload to FGTW (blocking HTTP over up to 16 MiB). `Ok(())` → "Log sent" toast; `Err` → the reason. Drained in tick.
    log_submit_rx: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    log_submit_tx: Option<std::sync::mpsc::Sender<Result<(), String>>>,
    /// An upload is currently on the worker thread — Submit greys so a second press can't race a duplicate.
    log_submit_inflight: bool,
    /// `crate::log_size_bytes()` captured right after the last SUCCESSFUL submit's own log lines landed. While the live size still equals this, the log holds nothing new and Submit stays greyed (a resend would be a byte-identical duplicate); any fresh record — or a Clear — moves the size and re-arms the pill. `None` until a submit succeeds.
    log_submitted_len: Option<u64>,
    /// Stop flag for the NEW device's join thread — set true when the user cancels join mode so the thread quits re-posting its request (a zombie re-poster would race a later attempt for the inbox slot).
    add_stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The fingerprint of the fleet key we held when a sibling's state last failed to open, and whether fgtw.org was asked under it: the first failure asks that sibling for its fan-out, the next under the same key asks fgtw.org (the last rung), and after that nothing more until our key moves.
    fleet_key_sync_for: Option<([u8; 32], bool)>,
    /// Own-avatar recovery deferred until the fleet settings carry the avatar pin (the pin is what addresses and decrypts the published copy). Cleared once the recovery actually spawns.
    self_avatar_recover_pending: Option<[u8; 32]>,
    /// Heal thread → tick: a removal rotation WE won landed; the drain runs the winner-only UI-thread follow-up (avatar bearer-pin rotate). Losers adopt the winner's key off-thread and send nothing.
    fleet_rotated_tx: std::sync::mpsc::Sender<()>,
    /// The fan-out as each key sync saw it (era.rs FanoutSeen): what resolves the fan-out revision a member's lockout re-key waits for.
    fanout_seen_tx: std::sync::mpsc::Sender<era::FanoutSeen>,
    fanout_seen_rx: std::sync::mpsc::Receiver<era::FanoutSeen>,
    /// Off-thread contact-fleet refresh results: (contact handle_proof, current member pubkeys folded from their chain, chain-tip eagle time). Drained in tick into the matching contact's `fleet_members`, gated on the tip being fresher than the last adopted one, then `reseed_contact_pubkeys`. Lets a friend's NEW device be honoured — and a REMOVED device revoked — without waiting for our next launch.
    contact_members_rx:
        Option<std::sync::mpsc::Receiver<([u8; 32], Vec<[u8; 32]>, i64, [u8; 32], bool, bool)>>,
    /// Sender half of the contact-fleet-refresh channel, kept alive so successive refreshes reuse one channel (the receiver is drained in tick). The tuple: handle proof, members, tip stamp (display and the tripwire only), genesis, existed, and whether the read ADOPTS against the held chain (FGTW-03).
    contact_members_tx:
        Option<std::sync::mpsc::Sender<([u8; 32], Vec<[u8; 32]>, i64, [u8; 32], bool, bool)>>,
    /// Launch add-mode (NEW device joining a fleet): orb on Launch toggles it, and a failed attest against an existing fleet auto-enters it. Enter the handle; this device then generates + displays its pairing words and waits for the other device to match and bind.
    launch_add_mode: bool,
    /// Join flow: the handle once entered; `None` while still awaiting it.
    add_join_handle: Option<String>,
    /// The fleet this device is JOINING (its handle proof), set once the join thread has derived it — the handle a `fleet_resp` for may be adopted under before any session exists.
    add_join_hp: Option<[u8; 32]>,
    /// A membership chain handed to the JOINING device over the mesh (a sponsor's push after binding it), waiting for the join thread to check it against the identity it derived: shared slot + poke, since the thread owns the roots and the UI thread receives the frame.
    add_join_chain: std::sync::Arc<std::sync::Mutex<Option<Vec<u8>>>>,
    /// A sponsor's `bind_select` for this joining device, parked for the join thread, which checks the sender against the fleet's chain before lighting green.
    add_join_select: std::sync::Arc<std::sync::Mutex<Option<[u8; 32]>>>,
    /// The joining device was picked: the sponsor's device name for the green ("Selected by …").
    join_selected_by: Option<String>,
    /// The green "Add <name>" under a pick.
    add_select_hit_id: HitId,
    /// The No beside it: back to the list, nothing to undo.
    add_select_no_hit_id: HitId,
    add_join_poke: Option<std::sync::mpsc::Sender<()>>,
    /// The Join machine (fgtw::flow::join, the owner's rules of 2026-11-22): made when the look-up finds the identity's fleet, it decides what leaves this device and when; Photon carries out its acts (join.rs).
    join: Option<fgtw::flow::join::Join>,
    join_view: Option<fgtw::flow::join::View>,
    join_wake: Option<(i64, fgtw::flow::Wake)>,
    /// The roots the look-up derived for the join (the proof paid once), the tap secret drawn at the yes, and the request as last minted (for fgtw.org's registry, the last rung).
    join_roots: Option<tohu::SessionIdentity>,
    join_nfc_secret: Option<[u8; 32]>,
    join_req: Option<crate::network::fgtw::fleet::BindRequest>,
    /// The request frame last handed over the internet (Do::HandFar), sent straight to each device the resolve names.
    join_far_frame: Option<Vec<u8>>,
    /// Devices this join asked for the fleet's chain on a frame of theirs (join_ask_chain): once per device per join.
    join_chain_asked: Vec<[u8; 32]>,
    /// The join's radios while the machine holds them on: the BLE beacon for the request stamp, the NFC tap secret.
    join_beacon: Option<crate::network::pairing_beacon::AnnounceGuard>,
    join_nfc: Option<crate::network::pairing_nfc::ServeGuard>,
    /// Where the join's jobs (mint, post) answer: the same channel the watch thread reports on.
    join_tx: Option<std::sync::mpsc::Sender<JoinUpdate>>,
    /// Every fleet device heard on this network while joining, with where it was heard (the machine names it; the address is Photon's).
    add_join_sponsors: Vec<([u8; 32], std::net::SocketAddr)>,
    /// A fan-out handed to the joining device (the sponsor's grow), waiting for the join thread, which holds the ira that opens it.
    add_join_fanout: std::sync::Arc<std::sync::Mutex<Option<Vec<u8>>>>,
    /// The roots the last first attest was fired with, kept until it succeeds: a "not in the fleet" answer asks the join question with them (the Join machine), never a re-typed handle.
    attest_roots: Option<tohu::SessionIdentity>,
    /// Roots from the pre-attest probe, stashed so the permanence-confirm press claims WITHOUT re-deriving the ~1s proof. Set on a `Fresh` probe outcome; cleared on any handle edit (via clear_launch_error) or when the claim fires.
    probed_session: Option<tohu::SessionIdentity>,
    /// Canonical spelling of the handle `probed_session` was derived from — the confirm press fires the stashed roots ONLY when the box still canonicalizes to this, so stale roots can never attest a different identity than the one on screen.
    probed_handle: Option<String>,
    /// The handle a HEADLESS login (headless_api.rs) is probing, in RAM from the command until the probe answers: there is no textbox to hold it. Taken at the top of the probe result — the string's job ends at the proof, exactly as the widget buffer's does.
    headless_handle: Option<String>,
    /// MINTING RETYPE (the owner via the ferros session, 2026-10-27: "upon minting an identity to have the user type it again … you only do that once"): the first entry of a handle the probe found fresh, as typed — the box clears for the second entry, and a mismatch or a cancel puts this back to fix. Never masked: a handle is not a password.
    mint_first_entry: Option<String>,
    /// Text waiting to go back into the launch box (it needs the text renderer, which the next render has).
    launch_refill: Option<String>,
    /// Join flow: status line on the add-mode launch screen.
    add_join_status: String,
    /// Join flow: the fixed-width fleet-masked words (this device's own pubkey under the identity mask) displayed for the user to type on an existing device. `Some` = the words screen is up. The screen stays up until membership folds (green = leaving this screen) or the user cancels.
    add_join_words: Option<String>,
    /// Join flow: progress from the off-thread request-post + matched/membership poll.
    add_join_rx: Option<std::sync::mpsc::Receiver<JoinUpdate>>,
    /// Fleet key received during a JOIN, held until attest sets the vault up so it can be persisted (the new device has no storage during the join thread).
    pending_fleet_key: Option<[u8; 32]>,
    /// A rotation (or other epoch-worthy edge) happened — the next sweep mints a checkpoint.
    /// Fleet-wide ACTIVE-CLEARER claim (notification design 2026-07-23): the newest (conversation_token, device, osc) claim known — ours or a sibling's, LWW by osc so a new device's claim displaces the old holder without coordination. `None` = nobody claims a screen. A live claim by ANOTHER sibling on a conversation suppresses our ding for its messages (that device is watching); voided when the holder's presence drops (the existing 3-strike offline verdict — crash/sleep coverage without timers).
    fleet_focus_claim: Option<([u8; 32], [u8; 32], i64)>,
    /// Fleet ATTENTION holder (2026-08-18): the device with the human's newest input, (device_pubkey, osc), LWW by osc with device-byte tie-break, Lamport-bumped at the sender so local input supersedes any clock skew. `None` = bootstrap/single-device — every gate defaults to legacy behavior. Frames flow only on the transition edge (a NON-holder receives qualifying input), so the fleet is silent while the human stays put. Both ding-suppression gates require holding attention: a parked-but-focused screen must not silently discharge alert duty while the human is demonstrably at another device. RAM-only; dies with the session. Mutate ONLY thru set_fleet_attention (it mirrors the desktop banner-gate atomic).
    fleet_attention: Option<([u8; 32], i64)>,
    /// The one live wave (docs/waves.md) — None = no wave. Singular by design (v1); a second inbound offer gets an automatic Busy.
    active_wave: Option<crate::wave::ActiveWave>,
    /// The one live GROUP wave (docs/group-waves.md) — a device is in one wave at a time, a molecule's or a pair's.
    group_wave: Option<group_wave::GroupWave>,
    /// Group waves running in our groups that this device is not in, one per group: what joining one needs (group_wave::LiveGroupWave).
    live_group_waves: Vec<group_wave::LiveGroupWave>,
    /// Live photons that arrived ahead of their chain and wait in the gap buffer, by (conversation, eagle time): if the history walk delivers one, it rings as live (conversation.rs) instead of landing silent as recovered history.
    live_gap_rows: Vec<(crate::types::ConversationId, i64)>,
    /// Wave overlay controls — retained fluor Buttons (no hand-rolled pills). Painted front-first on EVERY screen (a ring must be answerable from wherever the user is — docs/waves.md); registered cross-screen in `visit_app_widgets` so hover/press/dispatch ride the same walk as every other Button. `wave_status_btn` is the compact bar's chip: a label while the panel shows, and minimised the tap that brings the panel back (walked and stamped only then). `wave_start_btn` = ☎ Wave (conversation, no live wave); `wave_action_btn` = Answer / Hang up / Keep (phase decides the verb); `wave_decline_btn` = Decline / Delete (ringing/ended only).
    wave_status_btn: Option<Button>,
    wave_start_btn: Option<Button>,
    /// Beam (video) — a stub button, rendered disabled beside the Wave button until video lands. Never dispatches.
    beam_btn: Option<Button>,
    /// The beam's Calibrate button (beam_calibrate.rs): shown beside a phone's running beam when chameleon shipped and the camera is straight.
    beam_cal_btn: Option<Button>,
    /// The in-wave MICROPHONE picker (Nick 2026-10-17: "cycle thru … mic/speaker sources and enumerate the names"): labelled with the device in use, a tap moves to the next one (Auto first).
    wave_mic_btn: Option<Button>,
    /// The in-wave SPEAKER picker on a desktop (a phone's speaker is the route pill, `wave_speaker_btn`).
    wave_out_btn: Option<Button>,
    /// The in-wave MUTE (Nick 2026-11-01: "We def need to be able to turn on/off the video and mic whilst staying in the wave/beam"): a tap silences our microphone on every link and the next tap brings it back; the wave and its camera go on.
    wave_mute_btn: Option<Button>,
    /// The microphone is muted for the live wave: every engine (and every group link brought up later) sends silence. Cleared when the wave ends.
    wave_muted: bool,
    /// BEAM FROM THE CONVERSATION (docs/beams.md stage 4): the Beam slat started this wave, so the camera goes out the moment the wave is live. Cleared when the send starts or the wave ends.
    beam_armed: bool,
    /// THE GRANTS GATE (platform/grants.rs): a wave or beam asked for while a permission prompt is up, held against the count of prompt answers it saw — any newer answer re-runs it.
    pending_grant: Option<(wave_ui::GrantIntent, u64)>,
    /// Why the ring on screen cannot be answered the way it was asked (a refused grant), shown on the ringing status line.
    wave_grant_note: Option<String>,
    /// THE SETTINGS PAGES' DEVICE TESTS (Nick 2026-10-31: "a video preview/calibration on the beam settings page and for waves, probably show the waveform and/or levels and allow to cycle thru devices"): the camera preview Settings → Beam started (it stops when the page is left or a wave takes the camera), the microphone test Settings → Wave runs, and that test's recent per-frame levels (mean |sample| at 24-bit scale, oldest first) for the waveform.
    settings_preview: bool,
    mic_test: bool,
    mic_levels: std::collections::VecDeque<u32>,
    /// Reject — the silent dismissal on the ring panel (no signal to the origin; the wave row's Rejected outcome stops every sibling's ring on merge).
    wave_reject_btn: Option<Button>,
    /// Beam back / Beam toggle — the ring panel's video answer and the active panel's video switch, both STUBS rendered disabled until video lands (Nick 2026-09-09: choose audio-only while they beam, switchable in-wave). Never dispatches.
    beam_back_btn: Option<Button>,
    wave_action_btn: Option<Button>,
    wave_decline_btn: Option<Button>,
    /// In-wave full-screen (Active) controls — same retained-Button pattern as the four above. `wave_speaker_btn` = the route pill (Android: label = the playing device, tap cycles thru the available outputs); `wave_addhandle_btn` = add-a-handle (stubbed no-op); `wave_back_btn` = minimize ("back to contact"). (The Ended keep/delete panel + its play button died with record-by-default, 2026-09-08 — playback lives on the recording bubble.)
    wave_speaker_btn: Option<Button>,
    wave_addhandle_btn: Option<Button>,
    wave_back_btn: Option<Button>,
    /// The Active wave is minimized to a strip (Phase 3) / compact bar — the full-screen wave panel yields to the screen underneath so messaging + navigation stay live. Reset on every phase start and forced false on Ringing/Ended (always full-screen).
    wave_minimized: bool,
    /// Live recording-playback handle (end-screen preview + history rows). Held so the worker keeps running (dropping the handle stops it); a new play or a starting wave replaces/stops it.
    wave_playback: Option<crate::wave::playback::PlaybackHandle>,
    /// Which kept-recording blob the live playback belongs to — so its conversation bubble renders ■ + progress and a re-tap stops IT (not restart). None when nothing plays.
    wave_playback_hash: Option<[u8; 32]>,
    /// The conversation stream filter (top-bar pill). Session state.
    conv_filter: ChatFilter,
    /// The NEWEST row in a conversation shows its options without a tap (Nick 2026-09-09: "on end of any comms and any new messages always show the options"); tapping it closes them, remembered here by row key until a newer row takes the slot.
    strip_dismissed: Option<(crate::types::ConversationId, i64, bool)>,
    /// Hit id of the filter pill.
    conv_filter_hit: HitId,
    /// The compose digit strip's twelve hit ids (dozenal base only, while the message box is focused).
    digit_strip_base: HitId,
    /// Wave cards' waveform bands as drawn this frame, slot-indexed like `msg_hit_rows` (`rows_newer % MSG_HIT_SPAN`).
    msg_wave_bands: Vec<Option<WaveBand>>,
    /// Attachment visuals as drawn this frame, slot-indexed like `msg_hit_rows`.
    msg_attach_visuals: Vec<Option<AttachVisual>>,
    /// DRAG-OUT (desktop, Nick 2026-10-26): a press on a held file's visual — its hash, the name it lands under, and where the press went down; a move past [`FILE_DRAG_SLOP`] turns it into the OS's own file drag.
    file_drag_from: Option<([u8; 32], String, f32, f32)>,
    /// A waveform scrub in progress (pointer down on a card's waveform); release seeks.
    wave_scrub: Option<WaveScrub>,
    /// Rotating start index for the seed-registry resolve walk — the per-pulse device budget used to restart at contact zero every pulse, so head-of-list offline contacts starved everyone behind them of resolution forever.
    pb_resolve_cursor: usize,
    ckpt_mint_due: bool,
    /// The ONE long-lived OS clipboard handle (desktop). X11/Wayland clipboards are OWNERSHIP-based: the copying app must stay alive serving the selection, and arboard's ownership dies with the instance — the old create-set-drop pattern lost ~48 of every 50 copies (field 2026-09-02, Nick pressing copy fifty times); the strays that landed were a clipboard manager snatching the selection inside the drop window. Lazily created, recreated once on a set/get failure.
    #[cfg(not(any(target_os = "android", target_os = "ferros")))]
    clipboard: Option<arboard::Clipboard>,
    /// Count of durable writes queued-but-not-landed across the message + chains writers, with a condvar for the quit drain. The 2026-09-02 vanish: deliberate quit exits the process while a snapshot sits in the writer queue — the typed row dies with it (never-written, not written-then-lost). Every enqueue increments; the writer decrements per consumed item AFTER its write completes and notifies; `drain_durable_writers` blocks the quit edge until zero. Pure edges, no timers — a wedged vault holds the quit honestly rather than silently eating rows.
    durable_pending: std::sync::Arc<(std::sync::Mutex<usize>, std::sync::Condvar)>,
    /// The message writer's durable verdicts riding back to the UI thread — drained each status pass (drain_persist_done): success flips the named rows bright + releases their sibling push; failure toasts and leaves them faint. The (tx, rx) pair lives for the whole app so a respawned writer keeps the same return path.
    persist_done: (
        std::sync::mpsc::Sender<MessagesDurableVerdict>,
        std::sync::mpsc::Receiver<MessagesDurableVerdict>,
    ),
    /// Conversation-state persist worker: the 13-byte unread + history-cursor record, coalesced newest-per-address. The payload is tiny but the vault write is still an encrypt + file IO stall — and a history walk fired one per merged page on the render thread.
    conv_state_persist_tx: Option<
        std::sync::mpsc::Sender<(
            [u8; 32],
            [u8; 13],
            std::sync::Arc<crate::storage::FlatStorage>,
        )>,
    >,
    /// Last zoom value actually persisted. A touch device saves on the pinch-release edge (FluorApp::on_zoom_end, from Android's onScaleEnd or ferros's first finger up); desktop saves on modifier release. This tracker suppresses redundant re-saves of the restored value.
    zoom_saved_ru: f32,
    /// RAM copy of the vault's fleet key, shared with every key-writer thread. `fleet_key_cached` used to read the vault on EVERY call — and it runs once per inbound history page on the UI thread, where each read stalls behind the async writers' kete commits during a backfill storm (88-559ms status passes = the laggy window drag, field 2026-08-13). Writers refresh this beside each key write; the UI never touches the vault for a key it already holds.
    fleet_key_ram: std::sync::Arc<std::sync::Mutex<Option<[u8; 32]>>>,
    /// Our own avatar's fgtw.org sync is owed since the attest: run once nobody here can hand it to us (no live sibling), the seed being the last rung (owner 2026-11-29).
    needs_avatar_sync: bool,
    /// This device's avatar in BT.2020 γ=2.0 u8 RGB, sized `crate::avatar::AVATAR_SIZE × AVATAR_SIZE × 3`. `None` until `on_query_result` pulls one from local storage (no saved avatar = stays `None`, Ready screen falls back to the grey placeholder).
    device_avatar_pixels: Option<Vec<u8>>,
    /// Cached Mitchell resize of `device_avatar_pixels` at the current Ready-screen circle diameter. Rebuilt on diameter change (resize / zoom).
    device_avatar_scaled: Option<Vec<u8>>,
    /// Diameter (in pixels) of `device_avatar_scaled`. `0` means no cache built yet.
    device_avatar_scaled_diameter: usize,
    /// HitId reserved for the Ready-screen self-avatar circle. Allocated in `init` alongside the other widget IDs; stamped into `chrome.hit_test_map` during the Ready render so a tap on the circle dispatches to the avatar code path (open the image picker on Android).
    avatar_hit_id: HitId,
    /// The beam's self-view inset as a tap target (a paint primitive, not a Widget — dispatched in the Pressed arm like the avatar): a tap cycles the phone's camera.
    beam_self_hit: HitId,
    /// Where the inset was painted this frame (its tap claimed with its paint); None when it is not on screen.
    beam_self_rect: Option<(usize, usize, usize, usize)>,
    /// Where a full-area surface showed this frame (the full-screen wave panel, the viewer, the replayed wave), α before against α after ([`paint::Shown`]), kept so its buffer is reused frame to frame: the surface claims its own id (or HIT_BLOCK) exactly where it showed, behind every control it drew.
    surface_shown: paint::Shown,
    /// KnownHandle fork pills — pick-another-name / it's-mine (docs/lifecycle.md D1). Plain hit rects, Pressed-arm dispatch.
    known_pick_hit: HitId,
    known_mine_hit: HitId,
    /// JOINER SELECTED (docs/lifecycle.md): this just-bound device floods green with "Selected!" and HOLDS until the sponsor's confirm rotation releases the fleet key — the green the far-side human is asked to verify. Cleared when sign-in proceeds.
    joiner_selected: bool,
    /// One-shot absolute-zoom restore (the persisted per-device `display.zoom`), handed to the host via `FluorApp::take_zoom_request`. Set when settings load; the host applies + clears it.
    pending_zoom_restore: Option<f32>,
    /// The restored zoom the host was just handed (`take_zoom_request`), until its relayout has run: a restore is no gesture, so `on_zoom` holds no point still for it and every pane stays where it rests (ferros Pro 2026-11-18: the restore ran as a pinch about the centre and hung the Ready block 425 px up, the search field under the orb).
    zoom_restore_applying: Option<f32>,
    /// Has the persisted zoom restore already been armed this process? The restore is a STARTUP action, but its trigger (`apply_settings_to_ui`) also runs on every fleet merge, so this latch is what keeps a ~15s poll from re-zooming the window forever. Set on the first `apply_settings_to_ui` regardless of whether a value existed.
    zoom_restored: bool,
    /// The picked avatar's display pixels, arriving from the OFF-THREAD set pipeline (decode runs there too — a 50MP photo must not stall a frame). Installed + repainted in tick.
    avatar_set_rx: Option<std::sync::mpsc::Receiver<Vec<u8>>>,
    /// GROUP AVATARS (group_avatar.rs): each decoded group picture with its scaled copies; the worker's channel; the pictures being read, and those that read as no picture; the edge that makes the next tick look again.
    group_faces: Vec<group_avatar::GroupFace>,
    group_face_tx: std::sync::mpsc::Sender<group_avatar::GroupFaceDone>,
    group_face_rx: std::sync::mpsc::Receiver<group_avatar::GroupFaceDone>,
    group_faces_decoding: Vec<[u8; 32]>,
    group_faces_unreadable: Vec<[u8; 32]>,
    group_faces_dirty: bool,
    /// The group an Android picker pick is for (the tap on a group's big avatar); `None` = our own avatar.
    avatar_pick_for: Option<crate::types::molecule::MoleculeId>,
    /// The pointer is over a group's big avatar on its Manage page: the drag/drop hint shows (desktop).
    group_face_hovered: bool,
    /// One-shot Android image-picker request. Set when the user taps the avatar; consumed by the JNI poll (`nativePollAvatarPicker`) which signals the Activity to launch `ACTION_GET_CONTENT`. Stays `None` on idle frames so the Activity doesn't churn.
    pending_picker_request: bool,
    /// The OPEN conversation, by its participant-set id — never an index. An id stays valid across every roster mutation; the index it replaces needed a shift-fixup on tombstone removal and defensive `ci < len` filters at every read, and one missed fixup silently rendered someone else's conversation.
    active_conversation: Option<crate::types::ConversationId>,
    /// Base hit ID for contact rows. Row `i` gets `contact_hit_base + i`. Allocated in `init` after the other widget IDs.
    contact_hit_base: HitId,
    /// Ready-list GROUP rows: hit ids in [molecule_hit_base, +64) index `molecule_rosters` (docs/molecules.md §10.5). Allocated at the END of the id run.
    molecule_hit_base: HitId,
    /// Wrapped title lines per group row (index = position in `molecule_rosters`), refreshed on the Ready pre-pass like `contact_row_lines`.
    molecule_row_lines: Vec<Vec<String>>,
    /// Wrapped lines per INVITATION row (index = position in `bond_offers`; empty for an answered offer), refreshed on the Ready pre-pass like `molecule_row_lines`. The last line is the band the Bind and Decline pills sit on.
    offer_row_lines: Vec<Vec<String>>,
    /// Invitation rows' pills: [invite_hit_base, +32) — row k's Bind at 2k, its Decline at 2k + 1 (16 open invitations drawn).
    invite_hit_base: HitId,
    /// The New-group title box — registered in visit_app_widgets + textboxes_mut only. Doubles as the group panel's rename box.
    molecule_title_textbox: Option<Textbox>,
    /// Leave is a two-tap (the Boot pattern): first arms, the next fires.
    molecule_leave_armed: bool,
    /// The Ready list's filter strip (docs/conversations.md D2, D8): two buttons. Hit ids [ready_filter_base, +2): 0 = the filter (cycles All → People → Atoms → Molecules → Invitations while any wait), 1 = New atom.
    ready_filter: ReadyFilter,
    ready_filter_base: HitId,
    /// NEW ATOM mode on the Ready screen: the search box is the title box, the plus founds the atom instead of searching a handle.
    atom_naming: bool,
    /// While naming a new atom the list is a member picker (Nick 2026-10-27): the friends checked so far, by party id — invited as the atom is founded. Cleared whenever naming starts or ends.
    atom_picks: Vec<[u8; 32]>,
    /// Our own row at the top of the picker, always checked: its wrapped name (refreshed on the Ready pre-pass) and our avatar at the row diameter.
    me_row_lines: Vec<String>,
    own_avatar_row: Option<(usize, Vec<u8>)>,
    /// The filter strip's measured height in pixels (it WRAPS on a narrow screen — Nick 2026-09-15: "when the buttons wrap, it needs to push down the top contact"); fed back from the render's flow, one frame late, settles like sel_meta_h. Zero until first drawn = one row.
    ready_strip_h: f32,
    /// THE FILTERS' SLAT (ferros, a safe circle; owner 2026-11-20: the filter buttons "should slide in/out like the beam/wave buttons do"): how far the filter strip and the gap above it are hidden up under the pinned search box, in pixels; the list going toward its end raises it with the text, going back drops it with the text (`ready_blind_step`).
    ready_blind: f32,
    /// The list's scroll the slat last moved for: the next frame moves it by the difference, whatever moved the list (a finger, its fling, the rubber band).
    ready_blind_scroll: f32,
    /// The slat's height as last drawn (the gap under the box and the strip): a scroll frame moving the list further than this is drawn whole, since the slat's old and moved places no longer cover where it lands.
    ready_slat_h: f32,
    /// How far the slat sat above its rest when last drawn, and its visible band then: a scroll frame that does not carry it with the list draws it again there and where the move took it.
    ready_slat_off: f32,
    ready_slat_rect: Option<fluor::canvas::PixelRect>,
    /// Hit ID for the "← Contacts" back button on the Conversation screen.
    back_btn_hit_id: HitId,
    /// Hit ID for the "Start fresh (wipe this device)" line on the JOIN words screen — a removed device's only self-clean path (it can't attest → can't reach Security).
    join_startfresh_hit_id: HitId,
    /// "Copy words" tappable on the JOIN words screen — puts the space-separated pairing words on the clipboard so they can ride any channel (email, messenger) to the device that types them, instead of being read + retyped by hand.
    join_copywords_hit_id: HitId,
    /// "Not in range? Show words to copy/paste or dictate" on the JOIN screen.
    join_mailbox_hit_id: HitId,
    /// "Send this device's log" on the JOIN screen: a joiner's log, filed before it is in the fleet.
    join_sendlog_hit_id: HitId,
    /// The join watch thread's registry flag: set when the Join machine says fgtw.org holds the request (Do::Watch { registry }), after which the thread also reads fgtw.org's copy of the chain.
    join_mailbox: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The Security page's removal (fgtw::flow::depart::Removal): the handle box after Remove, its Unbind and Cancel pills, and the typed handle's proof running off the UI thread (with whether it is for "Copy, then release").
    release_confirm_tb: Option<Textbox>,
    release_confirm_base: HitId,
    release_verify: Option<(std::sync::mpsc::Receiver<[u8; 32]>, bool)>,
    /// Interaction-state for the copy affordance label ("copy words" → "copied — paste them on your other device"). Cleared when the flow ends, never by a timer (no time-based UI).
    join_words_copied: bool,
    /// Two-tap arm for "Start fresh" on the JOIN screen (destructive → confirm).
    join_startfresh_armed: bool,
    /// Per-contact wrapped NAME lines for the contact list, indexed by contact index and rebuilt every Ready frame before the chrome borrow (Nick 2026-09-09: preferred names wrap, the row grows, the avatar centres on the block). The extent clamp and the row walk both read this, so their row heights can never disagree.
    contact_row_lines: Vec<Vec<String>>,
    /// Contact-list scroll offset in pixels (Ready screen). 0 = top; grows as the user scrolls down. The user section (avatar/search) stays fixed; only the rows below the separator scroll. Re-clamped to the list extent each render.
    contacts_scroll: isize,
    /// Settings nav-rail vertical scroll (pixels, ≥0). The rail lists Back + 9 pages at NATURAL (unzoomed-consistent) row height — no clamp-to-fit — so at high zoom they overflow and this scrolls them. Re-clamped to the rail extent each frame.
    settings_rail_scroll: f32,
    /// Settings content-pane vertical scroll (pixels, ≥0). Page bodies lay out at natural row height (no compress-to-fit), so tall pages / high zoom overflow and this scrolls them. Reset to 0 on page switch; re-clamped to the page's extent each frame.
    settings_content_scroll: f32,
    /// `true` once the user has interacted (any click or keystroke) since the last transition into `Ready` — hides the standing avatar prompt. Hints are event-shown and interaction-cleared, never hover- or time-driven; reset to `false` on each `Ready` entry. See [`clear_hints`].
    hints_dismissed: bool,
    /// `true` while the cursor is over the Ready-screen avatar circle. Drives the "drag/drop to update avatar" hover hint.
    avatar_hovered: bool,
    /// Hit id currently under the cursor, tracked across `CursorMoved` so hover only re-walks the widgets (and repaints) when it actually changes. Also the source of truth for [`Self::cursor_for`]'s I-beam decision.
    hover_hit: HitId,
    /// A scroll is under way (wheel, drag or fling), so nothing under the pointer lights up (owner 2026-11-20: once a scroll starts it stops highlighting whatever is under the cursor).
    /// Set on the scroll's first step; cleared by the next pointer move with no button down and no fling running.
    hover_quiet: bool,
    /// The pointer is over the window (set on every `CursorMoved`, cleared on `CursorLeft`): the post-render hover re-resolve runs only then.
    cursor_in_window: bool,
    /// Whether `hover_hit` is a text-entry widget (drives the I-beam). Set by the hover walk via `Widget::is_text_input`, so it covers every textbox on every screen with no hand-list.
    hover_is_textbox: bool,
    /// Left button currently held. Gates the textbox text-pan in `CursorMoved`.
    pointer_down: bool,
    /// ANY left press held (a finger on the glass, a mouse button down) — `pointer_down` is the textbox pan's; this one tells a pixel scroll delta it came from a drag, so it records as the list fling (driver.rs pane_scroll).
    press_held: bool,
    /// The textbox hit id a press engaged for the text-pan (HIT_NONE if the press wasn't on a textbox). Set on press, cleared on release — the ONE bit of state the drag needs, works for every box via `textbox_by_hit_mut`. While live, pane-scroll (wheel / touch-drag synth) is suppressed: the finger owns the TEXT, not the page.
    drag_select_hit: HitId,
    /// Where a single-line textbox press landed vertically, and which axis the drag committed to (0 undecided, 1 horizontal = text pan/select, 2 vertical = the finger is scrolling the PANE and the box lets go). Android only (Nick 2026-09-10: "text select should be left-right and scroll should be up-down").
    pan_grab_y: Coord,
    drag_axis: u8,
    /// Text-pan grab: pointer x and the box's scroll offset at press — the drag pans the text to `grab_scroll + (x − grab_x)`, so the grabbed character (and the caret on it) stays under the finger.
    pan_grab_x: Coord,
    pan_grab_scroll: Coord,
    /// Last textbox press (id + time) for multi-click detection — a second/third press on the same box within the OS double-click interval escalates to word / all select.
    last_click_hit: HitId,
    last_click_time: Option<Instant>,
    /// 1 = single, 2 = double (word), 3 = triple (all). Resets when the streak breaks.
    click_streak: u8,

    // --- Settings panel (STUB) ---
    /// Base hit id for the settings nav-rail rows. Row `i` (page `SettingsPage::ALL[i]`) stamps `settings_nav_base + i`. Allocated in `init`.
    settings_nav_base: HitId,
    /// The conversation panel (docs/conversations.md Phase 1): rail rows [conv_nav_base, +3) are `ConversationPage::RAIL`; pills and rows [conv_panel_btn_base, +49): 0 = Leave (two-tap), 1 = Mute, 2 = Rename, 3 = Boot (two-tap, a Person page), 4 = Clear waves, 5 = Clear everything (two-tap each), 6 = Message, 7 = a group's big avatar, 8 = Remove its picture, 9.. = the Bonds rows.
    conv_panel_btn_base: HitId,
    conv_nav_base: HitId,
    /// Boot two-tap arm (event-shown, interaction-cleared — any other press on the panel disarms).
    contact_boot_armed: bool,
    /// Where the person page (and, for a two-person conversation, its whole panel) was opened from — Back returns there (`PersonReturn`).
    person_return: PersonReturn,
    /// One-shot residency bypass: Shift+Escape sets it so the next close-requested actually exits instead of hiding.
    exit_requested: bool,
    /// Live shift-key mirror (refreshed each `on_event`) so `on_close_requested` — which gets no Context — can honor "shift+close = real exit".
    shift_held: bool,
    /// Base hit id for the conversation's visible message rows (fixed span [`MSG_HIT_SPAN`]). The render stamps `msg_hit_base + slot` per drawn row (its count of rows newer, modulo the span) and rebuilds [`Self::msg_hit_rows`] in lockstep, so a tap resolves to the message with no knowledge of scroll or backfill. Tap = select (details strip: direction, age, delivery, copy); tap the same again = deselect.
    msg_hit_base: HitId,
    /// Per-frame link-span hit rects in the conversation: (x0, y0, x1, y1, dest). A tap inside one opens the consent dialog instead of the row strip.
    msg_link_hits: Vec<(f32, f32, f32, f32, String)>,
    /// Tagged links (a phrase with a pasted destination) captured from the compose box at submit, consumed by the send that follows — the box is cleared before the row exists.
    compose_tagged_marks: Vec<crate::types::MessageMark>,
    /// The link consent dialog: Some(destination) while open — a message link NEVER opens without showing the full destination and asking (Nick 2026-09-04).
    link_consent: Option<String>,
    /// Hit base for the consent pills: +0 Open, +1 Copy, +2 Cancel.
    link_consent_base: HitId,
    /// Fold-freshness tripwire pursuit: hp → the claimed tip we are currently refetching against. EDGES, not timers: inserted at spawn, cleared by the fold drain's result (or fetch-error sentinel); while standing, only a strictly newer claim re-fires. Cardinality ≤ roster size (keys come only from matched contacts).
    fleet_tip_pursuit: crate::linear_map::LinearMap<[u8; 32], i64>,
    /// Hit id for the selected message's "copy" pill inside the details strip.
    msg_copy_id: HitId,
    /// Base hit id for the rest of the details-strip action pills (span 8): 0=reply, 1=edit, 2=resend, 3=delete. Copy keeps its own id above.
    msg_action_base: HitId,
    /// Slot table (fixed [`MSG_HIT_SPAN`] entries): stamped row identity at slot `rows_newer % MSG_HIT_SPAN`, the visible rows newer than it (counted from the newest, so rows landing above the screen leave every drawn row's slot as it was, and a frame drawn in part after them still agrees with the hit map it keeps). (Nick 2026-09-05 — modular slots instead of a spend-down id budget, so there is nothing to exhaust and every on-screen row has an id by construction; a wrap collision needs 256+ rows on one screen). `None` = no on-screen row stamped that slot this frame. The identity is (timestamp, is_outgoing) — index-free so a mid-frame history backfill can't redirect a tap.
    msg_hit_rows: Vec<Option<(i64, bool, Option<(f32, f32, i64)>)>>,
    /// The list viewport height at the last conversation render — the scroll-to-message centering math needs it outside the render pass (same pattern as msg_max_scroll).
    msg_view_h: f32,
    /// Compose-box line count at the last frame — the growth edge: a change moves list_bottom, so the next frame reflows the whole scene while ordinary keystrokes stay on the narrow path.
    painted_compose_lines: usize,
    /// The message whose details strip is open: (conversation id, timestamp, is_outgoing) — any conversation at any size. Keyed by identity, not list index, so backfills can't shift the selection. `None` = no strip.
    selected_msg: Option<(crate::types::ConversationId, i64, bool)>,
    /// The selected message's wrapped META section height, measured at draw — the extent walk reads it (a frame late on selection change; settles like any overshoot).
    sel_meta_h: f32,
    /// Where the last frame drew the strip's META lines (the live age among them), cut to the list: None when the last frame was not a conversation's, empty when its strip was off the list.
    /// A change of the age alone is drawn in this box (`ring_damage`), never the whole frame.
    strip_live_rect: Option<PixelRect>,
    /// Wrap overflow of the selected message's ACTION ROW (extra lines × pill height): measured in the pill loop, consumed by the next frame's detail_h — the sel_meta_h pattern.
    sel_action_extra_h: f32,
    /// The message whose text the copy pill put on the clipboard: its strip's pill turns green and reads "copied", and only its strip's. Kept by the message, not by the strip: with nothing selected the strip follows the newest row, so a bare flag read "copied" on a message that just arrived (owner, 2026-11-24). Event-cleared when the selection moves or closes, never on a timer.
    selected_msg_copied: Option<(crate::types::ConversationId, i64, bool)>,
    /// Deferred delete: ((conversation id, timestamp, is_outgoing), painted). The press only ARMS this and repaints — the strip shows "deleting…" on that frame — and the tick performs the actual removal + mirror-verified persist AFTER the feedback frame painted (the synchronous save blocked the UI for a beat, reading as stuck).
    pending_delete: Option<((crate::types::ConversationId, i64, bool), bool)>,
    /// Armed reply target: the eagle_time the next send REFERENCES (a reply row, not a quote). Set by the strip's reply pill; the compose strip shows the referenced message at half alpha. Cleared on send, Esc, or conversation switch.
    compose_reply_to: Option<i64>,
    /// Armed edit target: the eagle_time of OUR row the next send SUPERSEDES. The compose box prefills with the current body and the send button trades its arrowhead for a check mark. Cleared on send, Esc (which also clears the prefill), or conversation switch.
    compose_edit_of: Option<i64>,
    /// Armed custom-reaction target (the strip's circled "+"): the next send is a REACTION row carrying whatever short string is typed — the system keyboard is the emoji picker. Cleared like the reply/edit arms.
    compose_react_to: Option<i64>,
    /// Base hit id for the details-strip reaction row: glyph pills 0..=8, the circled "+" at 9.
    react_strip_base: HitId,
    /// The glyphs drawn on the reaction row last frame, in ranked order — the tap handler maps pill slot → glyph thru this (ranking can shift as counts change).
    react_strip_glyphs: Vec<String>,
    /// Conversation top-bar slide-off in PIXELS (0 = fully shown): the "‹ Contacts" strip slides out/in WITH the scroll gesture, browser-toolbar style — pure scroll-delta accumulation, no timers, clamped to the bar height in the wheel arm and at render. Reset on conversation open.
    conv_topbar_off: f32,
    /// THE BLIND's state (render::conv_blind): how far each slat is hidden — orb, Beam, the ‹ Contacts / Wave row — and the shared edge a drop drags them down with (pixels from the top; f32::MAX = fully down).
    conv_blind_h: [f32; 3],
    conv_blind_edge: f32,
    /// Word-wrap cache for the conversation's message list: key (contact id, message count, avail_w bits, msg_size bits) + the wrapped line STRINGS per visible message (chronological, probes excluded) + the total line count. Rebuilt only when the key changes (resize / zoom / new message / conversation switch). Caching the STRINGS (not just counts) means scroll frames do ZERO text shaping — the per-frame re-wrap of drawn messages was the "glitches and sticks" scroll regression.
    msg_wrap: Option<((Option<crate::types::ConversationId>, usize, usize, u32, u32, u8), Vec<Vec<String>>, usize)>,
    /// Which row each of `msg_wrap`'s line sets is: its stamp, its direction and the hash of the body it wrapped (None for a row whose lines are not shaped text).
    /// A rebuild for the same conversation at the same width and size takes a row's lines from here when its body is unchanged, so rows landing shape only themselves.
    /// Until 2026-11-22 every row was shaped again on each rebuild (about 100 ms for 1800 rows on the desktop rig), and every page of rows landing paid it.
    msg_wrap_rows: Vec<(i64, bool, Option<u64>)>,
    /// Last IME inset applied to the layout (Android) — the tick diffs the JNI mirror against this and relayouts on change, since the keyboard no longer produces resize events.
    #[cfg(target_os = "android")]
    last_ime_inset: i32,
    /// Rows of the frame under a keyboard the host composites over it, told by the host (`FluorApp::on_keyboard_inset`, ferros's system keyboard); 0 with none, and always 0 on a host that never tells.
    keyboard_rows: u32,
    /// The `keyboard_rows` the layout was last made for: the tick lays out again when they differ.
    keyboard_rows_laid: u32,
    /// The compose bar's resting height (one line), as the layout pass last set it (`ComposeFit`): the render's list yields to it, so the two passes agree.
    compose_bar_h: f32,
    /// THE TITLE ARC (ferros, a safe circle; the settings circle's grammar, ferros COMPOSITOR.md "Titles ride the circle"): how far the pages have turned toward the next, in pixels of the frame's width (the finger's across the page while it holds, then the snap's back to 0).
    /// The open page's body sits this far left of its place and the neighbour on that side comes in beside it; the titles ride the arc by the same fraction of a page.
    settings_turn: f32,
    /// The turn's movement in each of the last three display frames while a finger turns the pages, newest first: its speed at the lift decides the page as ferros's own settings do.
    turn_recent: [i32; 3],
    /// The turn's movement since the last frame's sample, in pixels.
    turn_frame_acc: f32,
    /// Only the pages' band moved since the last frame (a turn under the finger or its snap): the damage is that band, not the frame.
    slide_dirty: bool,
    /// On a screen with the title arc, the list of every page is up: on the settings it is their ROOT (the orb opens it, Back from a page comes to it, Back from it leaves); on the conversation panel a tap on the title brings it over the page.
    settings_picker: bool,
    /// Which way the finger on a settings page went: 0 not yet, 1 across (turning the pages), 2 down or up (scrolling the page).
    turn_axis: u8,
    /// How far the finger has gone, across and down, before it chose a way.
    turn_travel: (f32, f32),
    /// The title's own hit id (the picker opens on its tap).
    settings_title_hit: HitId,
    /// Whether the host told the frame's safe circle (`on_safe_area`, ferros): until it does, each resize guesses it from the panel's constants (`SafeCircle::of_panel`).
    safe_told: bool,
    /// The safe circle the layout was last made for (`ui::safe_circle`): the tick lays out again, and places the orb, when it differs.
    safe_laid: Option<crate::ui::SafeCircle>,
    /// The launch form's extra lift (`launch_lift_below`) the layout was last made for.
    lift_below_laid: f32,
    /// Last era each peer DEVICE advertised per friendship (index, tag) — the change edge for the stale-era observation (era ratchet stage 2). Runtime only.
    peer_era_seen: crate::linear_map::LinearMap<(crate::types::friendship::FriendshipId, [u8; 32]), (u64, u32)>,
    /// The era each peer LAST advertised for a friendship (token → (index, tag)): the fleet's era_pull answer is classified against this, not a blanket "ahead".
    era_peer_seen: crate::linear_map::LinearMap<[u8; 32], (u64, u32)>,
    /// Base hit id for the settings stub action pills (immediate-mode Buttons — Add device, Lock, Shred, Snapshot, …). Each page draws its pills over a small contiguous slice of this range; clicks land here and log a stub line. Allocated in `init` with a fixed span.
    settings_btn_base: HitId,
    /// The Vault page's snapshot (fetched on page entry and on Refresh — event edges, never a cadence) and its worker channel.
    vault_stats: Option<crate::storage::VaultStatsView>,
    vault_stats_rx: Option<std::sync::mpsc::Receiver<Option<crate::storage::VaultStatsView>>>,
    /// The Vault page's space breakdown for the active filter: (contact name, bytes, rows), largest first — a pure in-memory walk over the row records (every attachment row carries its size), recomputed on page entry, Refresh, and filter taps.
    vault_filter: VaultFilter,
    vault_breakdown: Option<Vec<(String, u64, u64)>>,
    /// Appearance-page theme selector — a real fluor `Dropdown`. Only in the widget walk while the Settings/Appearance page is up.
    settings_theme_dropdown: Option<Dropdown>,
    /// Appearance-page zoom / text-size control — a real fluor `Slider`.
    settings_zoom_slider: Option<fluor::widgets::Slider>,
    /// Blob pushes confirmed landed (attach_have), this session.
    attach_confirmed: crate::linear_map::SortedSet<[u8; 32]>,
    /// Files whose transfer bar showed this session — when the transfer completes, the row turns green and the bar runs edge to edge (Nick 2026-10-07, "when the progress completes, turn the entire row green, remove the margin trim on the progress bar to indicate it's done"). Session-scoped: a file that was already whole before this session never had a bar, so it shows no finish.
    attach_bar_shown: crate::linear_map::SortedSet<[u8; 32]>,
    /// Android: set when the paperclip asks for the system file picker; drained by nativePollAttachPicker.
    pending_attach_picker: bool,
    /// The interrupt registry (host side): device → (foreground-job pgid handle, bash pid), so a Stop arriving while a worker is blocked draining output can signal the command's own process group directly.
    #[cfg(all(unix, not(target_os = "android")))]
    bridge_fg: Option<bridge::BridgeFgMap>,
    /// Recovery-page "be a custodian" opt-in — a custom `Checkbox`.
    settings_custodian_check: Option<fluor::widgets::Checkbox>,
    /// Notifications-page global chime on/off — a custom `Checkbox`.
    settings_chime_check: Option<fluor::widgets::Checkbox>,
    /// Notifications: vibrate on new message (`notify.vibrate_msg`) + the wave pair (`notify.ring_wave` / `notify.vibrate_wave`). Persisted fleet-wide; enforcement is the alert paths' to honor (Android vibration rides Kotlin — follow-up).
    settings_vibrate_msg_check: Option<fluor::widgets::Checkbox>,
    settings_ring_wave_check: Option<fluor::widgets::Checkbox>,
    settings_vibrate_wave_check: Option<fluor::widgets::Checkbox>,
    /// Notifications-page presence-visibility toggle — a custom `Checkbox`.
    settings_presence_check: Option<fluor::widgets::Checkbox>,
    /// Updates-page auto-update on/off — a custom `Checkbox`.
    settings_autoupdate_check: Option<fluor::widgets::Checkbox>,
    /// Diagnostics "Hard logs" toggle (`logs.hard`): ON = every record writes thru to disk; OFF (default) = RAM-batched with edge flushes — see lib.rs LOG_HARD.
    settings_hardlogs_check: Option<fluor::widgets::Checkbox>,
    /// Notifications-page "Hold every wave recording on this device" (`waves.hold`, DEVICE-LOCAL, default ON — Nick 2026-09-10: "fleet replication of waves by default; you can uncheck maybe a smartwatch"): ON = a sibling's kept recording is fetched the moment its row merges here; OFF = fetched on demand only.
    settings_wave_hold_check: Option<fluor::widgets::Checkbox>,
    /// Wave-page "Use this device's own voice processing on a headset too" (`waves.voice_dsp`, DEVICE-LOCAL, default OFF; Android and macOS): the vendor's canceller in front of the mic (platform::audio::VOICE_DSP); the speaker route always takes it.
    settings_voice_dsp_check: Option<fluor::widgets::Checkbox>,
    /// Wave-page "Treat waves as phone calls" (`waves.in_call`, DEVICE-LOCAL, default ON; Android only): the in-call audio mode during a wave (platform::audio::IN_CALL_MODE), so other apps' sounds go quiet.
    settings_in_call_check: Option<fluor::widgets::Checkbox>,
    /// Beam-page "Save beam video" (`beam.save_video`, default OFF, with the other beam keys): a wave's beams kept beside its audio (wave/spool.rs, the beam spool).
    settings_beam_save_check: Option<fluor::widgets::Checkbox>,
    /// The measure-now ritual in flight (the Wave page shows "listening…" while Some) and its last verdict.
    wave_measure_rx: Option<std::sync::mpsc::Receiver<crate::wave::measure::MeasureResult>>,
    wave_measured: Option<crate::wave::measure::MeasureResult>,
    /// The Wave page's profile list (mic, voiced, floor, n) — refreshed on page entry, forget, and a measure verdict (the render holds the chrome borrow, so it reads a snapshot).
    wave_profiles: Vec<(String, f32, f32, u32)>,
    /// The live value of `waves.hold` for the merge path.
    wave_hold: bool,
    /// Notifications-page "Show edit history" (`chat.history`, LINKED, default OFF — Nick 2026-09-14, "set it to remember history"): ON = a selected edited bubble's meta lists every prior version. A view toggle only: the rows persist either way (braid key material).
    settings_history_check: Option<fluor::widgets::Checkbox>,
    /// The live value of `chat.history` for the meta renderer.
    chat_history: bool,
    /// Desktop "Run in background" toggle (Notifications page): the OS autostart artifact IS the stored state (`platform::autostart` — no vault setting to desync), and `resident_mode` follows it live. Never built on Android (the OS owns app lifecycle there).
    settings_background_check: Option<fluor::widgets::Checkbox>,
    /// Bulletproof-bridge (headless lifeline) enrolment checkbox — Linux/macOS only (the --lifeline flag is unix-desktop).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    settings_lifeline_check: Option<fluor::widgets::Checkbox>,
    /// Security-page "Auto-attest on reboot" toggle — DANGEROUS, off by default. Marker file (`unattended_reboot`) + a device-bound reboot capsule; defeats the deliberate reboot-death of the session for remote failsafe boxes. See `set_unattended`.
    settings_unattended_check: Option<fluor::widgets::Checkbox>,
    /// Handle-confirmation modal for the unattended toggle: `Some(target_on)` while the operator must re-type their handle to arm (true) or disarm (false) unattended mode. Arming/disarming this device-becomes-you switch from an already-unlocked session must still prove the operator — not just whoever walked up to the screen. `None` = no modal.
    unattended_confirm: Option<bool>,
    /// The handle-entry box for the unattended-confirm modal (built lazily on first open).
    unattended_confirm_tb: Option<Textbox>,
    /// Hit-id base for the confirm modal pills (confirm / cancel). Allocated in init.
    unattended_confirm_base: HitId,
    /// Last confirm attempt mismatched — shows a red "handle didn't match" line until the next edit.
    unattended_confirm_failed: bool,
    /// In-flight arm/disarm handle-proof check: the ~1s MEMORY-HARD proof runs OFF the UI thread (spawned on the confirm click), and this carries (verdict receiver, target_on) until `tick` drains it. `Some` = verifying (re-clicks ignored). Matching the microsecond identity SEED here — as it did before — made "make this box become you" a cheap brute-force oracle; the proof is memory-hard on purpose.
    unattended_verify: Option<(std::sync::mpsc::Receiver<bool>, bool)>,
    /// The wave card whose Export pill is open on the format choice (its row's timestamp) — wave::export::ExportFormat::ALL as pills.
    wave_export_choosing: Option<i64>,
    /// An export running off the UI thread: its result (the saved location, or None on failure) lands here for the toast.
    wave_export_rx: Option<std::sync::mpsc::Receiver<Option<String>>>,
    /// Auto-attest-on-reboot is armed — cached at construction and moved by the settings toggle, because the truth lives in a device-vault flag and the banner renders every frame (Nick 2026-08-25: a box that attests without a handle must SAY so on screen, always, or the arming gets forgotten).
    unattended_on: bool,
    /// Desktop resident mode: close hides the window instead of exiting (`FluorApp::on_close_requested`), the process keeps serving the network, and a second launch (or a future tray click) surfaces it via the control channel. True when launched `--background` or when the autostart artifact exists; the settings toggle moves it live.
    resident_mode: bool,
    /// The tray icon exists (once per process — a re-spawn would park a second orb). Set on the resident-at-launch spawn or the first toggle-on; toggle-off leaves the icon until exit (v1 — despawn needs a service handle plumb-thru).
    #[cfg(not(target_os = "android"))]
    tray_spawned: bool,
    /// The taskbar and tray orb wear the magenta unread ring: the last edge pushed to the OS, so a change of "anything unread" is pushed once and nothing is pushed while it holds.
    #[cfg(not(any(target_os = "android", target_os = "ferros")))]
    unread_orb: bool,
    /// The bell string this session last published to the worker (Android: `fcm:<project>:<token>`), so the ping-cycle publish is a no-op until the token rotates. `None` = nothing published yet. Read+written only on Android (the doorbell publish is `#[cfg(target_os = "android")]`); the field exists on every platform to keep the struct shape uniform.
    #[allow(dead_code)]
    published_bell: Option<String>,
    /// Launched with `--background` (the login-item invocation): the host creates the window invisible (`FluorApp::start_hidden`) and nothing shows until a ShowWindow surfaces it.
    start_in_background: bool,
    /// Diagnostics log viewer: `true` = the page body is the scrollable decoded-record list instead of the Clear/Snapshot/Submit controls. Toggled by the "View"/"Hide" pill.
    diag_log_view: bool,
    /// Decoded records currently held by the viewer (shared decode with the `photonlog` bin — [`crate::parse_log_records`]), capped to the newest [`DIAG_LOG_MAX_ROWS`].
    diag_log_rows: Vec<crate::LogRecord>,
    /// Byte offset into the on-disk log of the last COMPLETE record decoded — the tail-follow cursor. A shrink (rotation/Clear) re-syncs from zero.
    diag_log_consumed: u64,
    /// Off-thread initial decode in flight (a full 16 MiB parse must not stall a frame); the result lands here and is drained in tick.
    diag_log_rx: Option<std::sync::mpsc::Receiver<(Vec<crate::LogRecord>, usize)>>,
    /// `true` = the view is pinned to the newest record (scroll rides the extent as records append). Scrolling up unpins; scrolling back to the bottom re-pins.
    diag_log_follow: bool,
    /// Earliest eagle time the next tail-follow poll may run (the on-disk size probe is an atomic, but the seek+decode shouldn't run every frame).
    diag_log_next_poll_osc: i64,
    /// INSPECT drill-down: a tapped record's index + its pretty-printed VSF as coloured span-lines (parsed once from `vsf::inspect_vsf`'s ANSI output). `None` = the text list. Back returns to the list.
    diag_log_inspect: Option<(usize, Vec<Vec<(String, u32)>>)>,
    /// Diagnostics-page optional-note field — a real fluor `Textbox` (distinct from the launch / contacts / compose boxes so content never bleeds).
    settings_note_textbox: Option<Textbox>,
    /// The Ideas page's entry box (ideas.rs).
    ideas_textbox: Option<Textbox>,
    /// The gripes this device sent, newest first, with the last status heard (ideas.rs).
    my_gripes: Vec<ideas::Gripe>,
    gripe_tx: Option<std::sync::mpsc::Sender<ideas::GripeEvent>>,
    gripe_rx: Option<std::sync::mpsc::Receiver<ideas::GripeEvent>>,
    /// The Octopus page is open for this run of Photon (typed into the Diagnostics note); RAM only, never saved.
    octopus_open: bool,
    /// fgtw.org's last answer for the Octopus page: bucket counts and its activity log.
    octopus_view: Option<crate::network::fgtw::octopus::OctopusView>,
    /// This device's phonebook rows, copied when the Octopus page last refreshed (never per frame: the copy clones the store).
    octopus_peers: Vec<crate::network::fgtw::PeerRecord>,
    /// The Octopus page's one line of news: what the last request did, or why it failed.
    octopus_status: Option<String>,
    /// The one Octopus request in flight; its answer lands here.
    octopus_rx: Option<std::sync::mpsc::Receiver<octopus::OctopusEvent>>,
    /// The Octopus pill asked once (Nuke all, or a bucket's Clear), by its slot; the second press on the same pill does it.
    octopus_armed: Option<HitId>,
    /// The Octopus page's handle box.
    octopus_search_textbox: Option<Textbox>,
    /// The identity (handle proof) the Octopus page is filtered to; None shows everything.
    octopus_who: Option<[u8; 32]>,
    /// Everyone's gripes (the list is public — docs/ideas.md), as last fetched; the Ideas page shows them, ranked by likeness to what is in the box.
    public_gripes: Vec<crate::network::fgtw::PublicGripe>,
    /// The public list has been fetched once this session: the baseline the ticker compares against, so an idea is announced only when it is new since then.
    public_gripes_known: bool,
    /// The ideas ticker (`ideas.ticker`, DEVICE-LOCAL, default OFF — Nick 2026-10-28: "a ticker that you can subscribe to but is off by default"): a new public idea or fix raises a notification here.
    ideas_ticker: bool,
    /// Ideas-page "Tell me when someone sends an idea" — the ticker switch.
    settings_ideas_ticker_check: Option<fluor::widgets::Checkbox>,
    /// Fleet page inline rename: the device being renamed + its textbox. Some = that card's name band renders the box; Enter commits to the fleet-linked `fleet.name.<pkhex>` setting, Esc cancels.
    fleet_rename: Option<([u8; 32], Textbox)>,
    /// You-page profile editor: one box per field (display name, first, email, custom fields, …), grouped by taxonomy tier and prefilled from the fleet `profile.<id>` settings on page-open. "Save profile" writes every changed field in one batched push. HitId is scarce (u16) so this is built ONCE (lazily, on first open) and never rebuilt — custom fields append.
    you_fields: Vec<ProfileField>,
    /// The "add a custom field" entry box: type a label (e.g. "Address 2") → Add registers it in `profile._custom` and appends a new field box.
    you_add_textbox: Option<Textbox>,
    /// Reset to false on each entry to the You page; the layout pass reloads every field box from the current settings (so a fleet-synced edit shows) and flips it true. Prevents the per-frame reload from clobbering in-progress typing.
    you_fields_loaded: bool,
    /// Fleet-page device management: the device pubkey the user tapped to select (highlighted row). `None` = nothing selected. Only OUR OTHER devices (siblings) are selectable — never this device. Remove-other retired (sovereign records: self-signed departure only; eviction = withholding at the key layer, arriving with the device-trust bundle) — selection currently feeds only the future rename.
    settings_fleet_selected: Option<[u8; 32]>,
    /// The retired pubkey whose Release pill is two-tap armed (`None` = disarmed). Cleared on page switch like every destructive arm.
    fleet_release_armed: Option<[u8; 32]>,
    /// The sibling pubkey whose "Lock out" pill is two-tap armed (treat-as-stolen). Cleared on page switch like every destructive arm.
    /// Has-cached-avatar probe results by party id — the avatar sweep's answer, remembered. The sweep runs every tick and its per-contact `read_addr` probe takes the VAULT MUTEX, which background persist workers hold thru whole encrypted-table writes — so the innocent per-tick read turned every writer hold into a UI stall (the 2026-08-15 400-1794ms "status pre-loop" field log). One probe per contact per session; cleared wholesale on any avatar install / pin adoption (rare edges), costing one re-probe each.
    avatar_probe_cache: crate::linear_map::SortedMap<[u8; 32], bool>,
    /// Egged-status probe results by sibling device key — fleet_device_rows' fanout_pairs::load answer, remembered. The Fleet page gathers rows every FRAME, so the per-sibling vault read was a per-frame librarian round trip; a pair secret changes only at ceremony completion, which invalidates its entry there. Same doctrine as avatar_probe_cache: the UI thread's steady state touches the vault zero times.
    egged_cache: crate::linear_map::SortedMap<[u8; 32], bool>,
    /// What the Fleet page last showed, per row (device, online, tier word) — logged on every change so a screen that disagrees with the presence model leaves a trace (field 2026-09-18: Leviathan's page read the Mac offline while its own log said up).
    fleet_rows_logged: Vec<([u8; 32], bool, String)>,
    /// One-shot window-geometry restore — a fluor `window_rect` (x, y, w, h in GLOBAL desktop units), armed with the zoom at settings load; the host applies it thru its maximize machinery, clamped into live surfaces.
    pending_geometry_restore: Option<(i32, i32, u32, u32)>,
    fleet_lock_armed: Option<[u8; 32]>,
    /// Two-tap arm state for the Unlock pill (the lock pill's mirror).
    fleet_unlock_armed: Option<[u8; 32]>,
    /// Hit id for the Locked dead-end screen's retry pill ("unlocked from another device? tap to retry") — returns to the normal bound-resume launch entry; the handle is only ever typed on the standard attest screen, never on the dead-end itself.
    locked_retry_hit: HitId,
    /// Keep-transcode results (worker → UI): a finished N-channel recording posts here for the `wave.audio` row mint. Lazily created on first keep (see `wave_keep_sender`).
    wave_keep_rx: Option<std::sync::mpsc::Receiver<wave_ui::WaveKeepResult>>,
    /// Wave-card envelopes by SOURCE hash: an env blob's hash maps to a one-entry vec (that party's tensor); a recording's hash maps to the audio-derived per-channel vec. None = the load/parse failed (a durable miss, not a respawn loop). Session cache.
    wave_env: crate::linear_map::SortedMap<[u8; 32], Option<Vec<std::sync::Arc<crate::wave::wave_env::WaveEnv>>>>,
    /// Loads in flight (one per hash).
    wave_env_pending: crate::linear_map::SortedSet<[u8; 32]>,
    /// Far-party env blobs seen but not held: (conversation id, hash) queued by the render, fetched once per session by drain_wave_env_wants.
    wave_env_wants: Vec<(crate::types::ConversationId, [u8; 32])>,
    /// Finished band folds per (source hash, channel-in-source, width, rows): per-column-per-row VERTICAL COVERAGE 0..1 (the downscale-with-opacity-contributions fold) — built once, the per-frame loop is solid runs + graded contour pixels. Cleared wholesale past a small cap.
    wave_fold_cache: std::cell::RefCell<crate::linear_map::SortedMap<([u8; 32], usize, usize, usize), std::rc::Rc<(Vec<f32>, Vec<u32>)>>>,
    /// The playing music pigeon, if any (desktop; Android stubs until music routes thru its audio engine).
    music_play: Option<music_play::MusicPlay>,
    wave_env_tx: Option<std::sync::mpsc::Sender<([u8; 32], Option<Vec<crate::wave::wave_env::WaveEnv>>)>>,
    wave_env_rx: Option<std::sync::mpsc::Receiver<([u8; 32], Option<Vec<crate::wave::wave_env::WaveEnv>>)>>,
    wave_keep_tx: Option<std::sync::mpsc::Sender<wave_ui::WaveKeepResult>>,
    /// Latest APPLY outcome (download/install) for the status line — event-shown, interaction-cleared.
    update_status: Option<String>,
    /// The release_tell frame for the manifest held, built once per manifest (stamp, frame).
    peer_release_frame: Option<(i64, Vec<u8>)>,
    /// Hashes of manifests a peer handed us that are being verified off this thread: the same bytes from a second peer are not verified twice.
    peer_release_verifying: Vec<[u8; 32]>,
    /// Session dedup for the "update available" toast — the version already announced, so a 6-hourly re-check doesn't re-toast the same release.
    update_toasted: Option<(usize, usize, usize)>,
    /// Contacts' devices owed one announce pong for a profile change (avatar or name), consumed by the ping loop (docs/phonebook-web.md "Changes travel to the people who care").
    profile_announce: crate::linear_map::SortedSet<[u8; 32]>,
    /// Android: a hash-verified APK is staged — the JNI poll hands this path to Kotlin, which fires the system installer (the second click).
    #[cfg(target_os = "android")]
    pub pending_apk_install: Option<String>,
    /// The staged APK came from the human's own Update press: the screen may install it the moment it is free. An automatic one waits for the service to find no screen (see `take_apk_install`).
    #[cfg(target_os = "android")]
    pub pending_apk_manual: bool,
    /// The human's last Update press, carried from the press to the download it starts.
    pub update_pressed: bool,
    /// One-shot clipboard hand-off to the Android shell (`nativePollClipboardCopy`): the Choreographer frame poll drains it into ClipboardManager. Desktop copies via arboard directly and never touches this.
    pub pending_clipboard_copy: Option<String>,
    /// OFF-GRID add-a-friend (docs/offgrid.md open house): the typed handle + its derived handle_proof, armed by an add submitted while the registry is unreachable. The pt_disc beacon that matches this proof CREATES the contact (device key + address from the beacon) — the registry's job, done by proximity. Cleared on match or on leaving the flow.
    pub pending_woods_add: Option<(String, [u8; 32])>,
    /// The active wave screen's field (wave_field.rs): per-pixel audio ages for the current square size, this paint's colour tables, the live-history scratch, and both avatars scaled to the field's diameter (theirs, ours).
    wave_field_map: Option<wave_field::FieldMap>,
    wave_field_tabs: wave_field::FieldTables,
    wave_field_scratch: (Vec<crate::wave::live::FrameEnv>, Vec<crate::wave::live::FrameEnv>),
    wave_field_avatars: Option<(usize, Vec<u8>, Vec<u8>)>,
    /// A GROUP wave's faces at the roll's diameter, by device (ours under our own device key): (device, diameter, pixels) — scaled once per layout, not per paint.
    group_roll_avatars: Vec<([u8; 32], usize, Vec<u8>)>,
    /// The off-thread handle_proof derivation for the pending woods add (the ~1s memory-hard PoW never runs on the UI thread).
    pub woods_add_rx: Option<std::sync::mpsc::Receiver<(String, [u8; 32])>>,
    /// Rubber-band scroll extents, measured by the last render (the extents live in render-side geometry — text metrics, dynamic row counts — so render publishes them and the wheel handler + tick() read last frame's value; geometry is stable frame-to-frame). `tick()` relaxes any out-of-range scroll back to [0, extent] thru these.
    settings_rail_extent: f32,
    settings_content_extent: f32,
    /// The active conversation's message-scroll ceiling, captured each render (content height − viewport height). The render clamps a LOCAL copy for drawing but the stored `message_scroll_offset` must be clamped too — else it drifts past the ceiling when the viewport height changes (the soft keyboard opening/closing, exaggerated now that the width-pinned scale keeps line height constant while the surface height swings), and the list sticks at the top until you scroll back past the excess. The tick clamps the stored offset against this.
    msg_max_scroll: f32,
    /// `msg_max_scroll` is a floor of the true ceiling: rows landed above the view since the frame that measured it, and no frame was drawn for them (`ask_frame_for_rows`).
    /// The true ceiling is the next frame's to measure; until then the tick neither pulls the offset down to the floor nor ends a fling at it, and a scroll past it is not rigid (a whole frame, which measures it).
    msg_max_floor: bool,
    /// Which rows the last frame drew of the open conversation (`ConvView`): what a page of rows landing later is held to before it asks for a frame. None when the last frame drew no conversation list.
    conv_view: Option<ConvView>,
    contacts_scroll_extent: isize,
    /// The Security page's state across presses, the model ferros draws too (fgtw::security::Page): the armed wipe and the act asked or under way.
    security_page: fgtw::security::Page,
    /// A shred's typed handle: its memory-hard proof running off the UI thread, and whether the last one typed was not this identity's (the line under the box until it is typed again).
    security_verify: Option<std::sync::mpsc::Receiver<[u8; 32]>>,
    security_wrong: bool,
    /// A device leaving its fleet, both halves (fgtw::flow::depart, shared with ferros): our own request and a sibling's request awaiting this person. Made at the first fold of our chain; its state rests in the vault (`depart_state`).
    depart: Option<fgtw::flow::depart::Depart>,
    /// The Depart machine's jobs (signing a frame, the approve publish) answer here from their threads.
    flow_tx: std::sync::mpsc::Sender<FlowDone>,
    flow_rx: std::sync::mpsc::Receiver<FlowDone>,
    /// LEAVER side: our outstanding request is served over NFC (Android HCE) while it stands, so a tap of a fleet device approves it. Dropping the guard stops serving.
    depart_nfc_serve: Option<crate::network::pairing_nfc::ServeGuard>,
    /// LEAVER side: a fleet device denied our last request. The Security page says so until a new request is made. RAM only.
    depart_was_denied: bool,
    /// APPROVER side: the NFC reader is running because a departure request is pending here (Android; diffed per tick like the beacon scan): a tap of the leaving device, which serves its request salt, approves it.
    depart_nfc_reader: bool,
    /// The Security page's unbind is asked: the handle box is open under it and the Depart machine waits on the typed handle (fgtw::flow::depart::Removal::TypeHandle).
    settings_removeshred_armed: bool,
    /// Each live sibling device's last anti-entropy testimony per conversation, (row_count, row_digest) off its pong's sync records: what the Release warning compares our rows against (holdings::rows_only_here). Runtime only.
    sibling_rows_seen: crate::linear_map::LinearMap<(crate::types::friendship::FriendshipId, [u8; 32]), (u32, [u8; 32])>,
    release_unsynced_dirty: bool,
    /// SIBLING side: answers a presence worker finished, waiting for the UI thread to seal, sign and send.
    holdings_serve_tx: std::sync::mpsc::Sender<holdings::HoldingsServe>,
    holdings_serve_rx: std::sync::mpsc::Receiver<holdings::HoldingsServe>,
    /// This Photon's own Sign out on the alias alone: armed by the first tap, running off the UI thread after the second.
    alias_sign_out_armed: bool,
    /// The friendship whose lockout re-key is in flight (era.rs lockout_rekey_step): the next waits while that friend is online.
    lockout_rekey_busy: Option<crate::types::ContactId>,
    /// Friendships whose lockout re-key could not be proposed while their friend was online: passed over until that friend's next online edge, so one that cannot go never holds the rest.
    lockout_rekey_skip: Vec<crate::types::ContactId>,
    /// WHAT THIS DEVICE KEEPS (keep.rs): the Vault page's six limit sliders (age, size per kind), the one under the finger, the limits as loaded, and the trim in flight (another edge during it runs one more).
    keep_sliders: Vec<fluor::widgets::Slider>,
    keep_drag: Option<usize>,
    space_launch_checked: bool,
    /// Devices the transport gave up reaching since the last address edge (a relay that said offline): no fetch asks them until a device comes online or a path proves out (`attach_address_edge`). Such an ask proves nothing about the file, so it never counts toward letting a fetch go (the owner's MacBook, 2026-11-24: eight asks at offline devices in two seconds, and the fetch was dropped).
    attach_unreachable: Vec<[u8; 32]>,
    /// wave_ids THIS device dialed this session — the license for the stray-answer loud-kill (wave_ui Answer arm): a device that never dialed must never hang up the friend. RAM-only on purpose; a few entries per session, never pruned.
    dialed_wave_ids: crate::linear_map::SortedSet<[u8; 16]>,
    /// Fleet wave-presence chip: a wave is running on ANOTHER of our devices — `(wave_id, that device's pubkey if the row named it, the friend's handle hash)`. Lit by our fleet's replicated offer/answer rows, cleared by the terminal rows (hangup/decline/busy — the tombstones). Purely informational v1; join/switch reads this state later.
    fleet_wave_elsewhere: Option<([u8; 16], Option<[u8; 32]>, [u8; 32])>,
    /// About page: false = show the version as dozenal GLYPHS (the default — proper rendered dozenal, never arabic); true = the version tapped, spell it out in voca words. Toggles on each tap of the version row.
    about_version_spelled: bool,
    /// One tap on the version reveals the dozenal index; ONE tap within the index reveals the custodian riddle easter egg beneath it (session-permanent once found, hidden with the index when the version collapses).
    about_riddle_revealed: bool,
    /// The oscillation stamp of the moment the Base page was opened — the zero of its live "since you opened this" counter (Nick 2026-10-01). Re-stamped on every entry to the page; None until the first.
    base_opened_osc: Option<i64>,
    /// The live readings as last seen by tick() (the clock, the since-opened counter, a selected message's age), concatenated — tick repaints only when this string changes, so a digit edge lands exactly one frame and an unrelated tick (a cursor blink) lands none.
    live_last: String,

}

impl PhotonApp {
    /// Construct an empty app shell. Real state (chrome, network handles, app state machine) initializes in [`FluorApp::init`] once the viewport is known.
    pub fn new() -> Self {
        // Desktop resident mode is ON BY DEFAULT (user mandate): residency + the login item enroll automatically unless the user's explicit opt-out marker exists (the settings toggle writes it). `--background` (the login-item launch) additionally starts hidden.
        #[cfg(not(target_os = "android"))]
        let (start_in_background, resident_mode) = {
            let bg = std::env::args().any(|a| a == "--background");
            if bg {
                crate::platform::desktop_notify::set_window_visible(false);
            }
            crate::platform::autostart::ensure_enrolled();
            (bg, bg || crate::platform::autostart::background_desired())
        };
        #[cfg(target_os = "android")]
        let (start_in_background, resident_mode) = (false, false);
        let (holdings_tx, holdings_rx) = std::sync::mpsc::channel();
        let (group_face_tx, group_face_rx) = std::sync::mpsc::channel();
        let (flow_tx, flow_rx) = std::sync::mpsc::channel();
        let (fanout_seen_tx, fanout_seen_rx) = std::sync::mpsc::channel();
        // The fleet key's RAM copy sits inside this Arc for the life of the process, so its address never moves: pinned out of swap once, here (CSTV-08).
        let fleet_key_ram = std::sync::Arc::new(std::sync::Mutex::new(None));
        crate::crypto::pin_in_ram("the fleet key", &*fleet_key_ram);
        Self {
            core: app_core::Core::new(),
            start_in_background,
            resident_mode,
            published_bell: None,
            #[cfg(not(target_os = "android"))]
            tray_spawned: false,
            #[cfg(not(any(target_os = "android", target_os = "ferros")))]
            unread_orb: false,
            settings_background_check: None,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            settings_lifeline_check: None,
            settings_unattended_check: None,
            unattended_confirm: None,
            unattended_confirm_tb: None,
            unattended_confirm_base: HIT_NONE,
            unattended_confirm_failed: false,
            unattended_verify: None,
            wave_export_choosing: None,
            wave_export_rx: None,
            unattended_on: Self::unattended_enabled(),
            chrome: None,
            hit_counter: 0,
            event_proxy: None,
            zoom_saved_ru: 1.0,
            #[cfg(not(any(target_os = "android", target_os = "ferros")))]
            clipboard: None,
            durable_pending: std::sync::Arc::new((
                std::sync::Mutex::new(0),
                std::sync::Condvar::new(),
            )),
            persist_done: std::sync::mpsc::channel(),
            conv_state_persist_tx: None,
            bg_scroll: 0,
            noise_pin: 0,
            noise_drawn: (0, None),
            bg_layer_stale: true,
            zoom_hint: false,
            last_ru: 1.0,
            attest_anim_phase: 0.,
            attest_band_drawn_at: None,
            attest_band_only: false,
            attest_stage_drawn: u8::MAX,
            last_tick: None,
            frame_clock: driver::FrameClock::default(),
            state: AppState::default(),
            textbox: None,
            attest_btn: None,
            focused: None,
            blink_timer: BlinkTimer::new(),
            last_screen: AppState::default(),
            presence_probe: None,
            presence_surface: None,
            last_poke: None,
            contact_pubkeys: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            pong_seal_keys: std::sync::Arc::new(std::sync::Mutex::new(
                crate::linear_map::SortedMap::new(),
            )),
            clutch_keygen_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            clutch_keygen_rx: std::sync::mpsc::channel().1,
            clutch_kem_encap_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            clutch_ceremony_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            clutch_kem_decap_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            avatar_dl_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            avatar_dl_rx: std::sync::mpsc::channel().1,
            attach_installed_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            attach_prepared_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            img_cache: crate::linear_map::SortedMap::new(),
            img_pending: crate::linear_map::SortedSet::new(),
            img_decoded_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            img_decoded_rx: std::sync::mpsc::channel().1,
            presence_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            img_view_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            img_view_rx: std::sync::mpsc::channel().1,
            img_wants: Vec::new(),
            head_wants: Vec::new(),
            head_pending: crate::linear_map::SortedSet::new(),
            head_failed: crate::linear_map::SortedSet::new(),
            head_tx: None,
            head_rx: None,
            viewer: None,
            reader: None,
            viewer_base: HIT_NONE,
            wave_replay: None,
            beam_ticket: None,
            replay_base: HIT_NONE,
            viewer_view_base: HIT_NONE,
            hist_opened_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            chain_sync_opened_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            braid_rx_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            chat_replay_queue: std::collections::VecDeque::new(),
            molecule_held_frames: Vec::new(),
            molecule_frames: Vec::new(),
            braid_tx_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            fleet_key_sync_for: None,
            self_avatar_recover_pending: None,
            fleet_rotated_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            fanout_seen_tx,
            fanout_seen_rx,
            avatar_dl_started: crate::linear_map::SortedSet::new(),
            avatar_local_started: crate::linear_map::SortedSet::new(),
            avatar_req_pending: crate::linear_map::LinearMap::new(),
            avatar_want_sent: crate::linear_map::SortedSet::new(),
            own_avatar_asked: conversation::OwnAvatarAsk::default(),
            keygen_fleet_gate_holding: false,
            bond_rows: Vec::new(),
            bonds_staged: Vec::new(),
            era_index_seen: crate::linear_map::LinearMap::new(),
            era_unknown_frames: crate::linear_map::LinearSet::new(),
            pending_minter: crate::linear_map::LinearMap::new(),
            molecule_mint_after_cutover: crate::linear_map::LinearSet::new(),
            chord_lb_press: None,
            chord_lb_release: None,
            chord_rb_press: None,
            chord_rb_release: None,
            show_hitmask: false,
            debug_hit_colours: Vec::new(),
            front8: Vec::new(),
            last_chord_held: false,
            scene_dirty: true,
            people: Vec::new(),
            vault_degraded: false,
            vault_degraded_latched: false,
            vault_data_lost: false,
            ready_toast: None,
            ready_toast_screen: None,
            clock_check_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            clock_check_rx: std::sync::mpsc::channel().1,
            clock_off: None,
            clock_consensus: None,
            // ~1 hour of unexplained wall-vs-monotonic skew triggers a re-check (loose enough to ignore NTP steps and short sleeps, tight enough to catch a day-scale set or long sleep).
            clock_jump: crate::network::ClockJumpDetector::new(3600),
            clock_last_check: None,
            inbox_check_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            online: false,
            shown_reachable: false,
            photon_orb: None,
            orb_contact: None,
            orb_key: None,
            orb_self: None,
            orb_wave: None,
            painted_ring_tiers: Vec::new(),
            ready_rings: Vec::new(),
            ring_damage: Vec::new(),
            orb_had_avatar: false,
            contacts_textbox: None,
            message_textbox: None,
            drafts: Vec::new(),
            booted: Vec::new(),
            contact_clear_armed: None,
            drafts_loaded: false,
            drafts_loading: false,
            drafts_rx: None,
            draft_dirty_since: None,
            draft_seen: None,
            draft_restore_pending: false,
            draft_replace_pending: false,
            compose_fling: 0,
            list_fling: 0,
            fling_recent: [0; 5],
            fling_frame_acc: 0,
            drag_frames: 0,
            drag_events: 0,
            drag_px: 0,
            fling_logged: false,
            scroll_frames_hinted: 0,
            scroll_frames_full: 0,
            hint_refusals_logged: 0,
            dirty_before_tick: false,
            scene_owed: false,
            dirty_blame_line: 0,
            dirty_event: "",
            dirty_after_render: false,
            frame_why: Vec::new(),
            whole_frames_logged: 0,
            scroll_shift: 0,
            scroll_hint_armed: None,
            damage_parts: Vec::new(),
            last_pane: None,
            contacts_plus_btn: None,
            message_send_btn: None,
            compose_link_btn: None,
            compose_attach_btn: None,
            redraw_why: Vec::new(),
            tick_stat_at: None,
            tick_stat_n: 0,
            tick_stat_dirty: 0,
            tick_prof: Vec::new(),
            last_keygen_pickup: None,
            pending_keep_hold: 0,
            wave_needs_addresses: std::cell::Cell::new(None),
            last_wave_redraw: None,
            bar_picture_gen: 0,
            replicate_dirty: true,
            replicate_rows_seen: 0,
            rewrap_seen: crate::linear_map::SortedSet::new(),
            rewrap_rx: None,
            attach_asks_seen: std::collections::VecDeque::new(),
            express_seen: Vec::new(),
            identity_pid_cache: std::cell::Cell::new(None),
            add_in_flight: false,
            hourglass_angle: 0.0,
            hourglass_rng: 0x9E37_79B9_7F4A_7C15,
            search_status: None,
            pending_keyboard_request: None,
            pending_input_reset: false,
            add: None,
            add_view: None,
            add_wake: None,
            add_radios: (false, false),
            add_page_shown: false,
            add_key_held: false,
            add_ble_fed: None,
            add_device_wordcheck_text: String::new(),
            add_candidate_hit_base: HIT_NONE,
            stranger_seen: Vec::new(),
            log_submit_rx: None,
            log_submit_tx: None,
            log_submit_inflight: false,
            log_submitted_len: None,
            add_stop: None,
            contact_members_rx: None,
            contact_members_tx: None,
            launch_add_mode: false,
            add_join_handle: None,
            add_join_hp: None,
            add_join_chain: std::sync::Arc::new(std::sync::Mutex::new(None)),
            add_join_select: std::sync::Arc::new(std::sync::Mutex::new(None)),
            join_selected_by: None,
            add_select_hit_id: HIT_NONE,
            add_select_no_hit_id: HIT_NONE,
            add_join_poke: None,
            join: None,
            join_view: None,
            join_wake: None,
            join_roots: None,
            join_nfc_secret: None,
            join_req: None,
            join_far_frame: None,
            join_chain_asked: Vec::new(),
            join_beacon: None,
            join_nfc: None,
            join_tx: None,
            add_join_sponsors: Vec::new(),
            add_join_fanout: std::sync::Arc::new(std::sync::Mutex::new(None)),
            attest_roots: None,
            probed_session: None,
            probed_handle: None,
            headless_handle: None,
            mint_first_entry: None,
            launch_refill: None,
            add_join_status: String::new(),
            add_join_words: None,
            add_join_rx: None,
            pending_fleet_key: None,
            fleet_focus_claim: None,
            fleet_attention: None,
            active_wave: None,
            group_wave: None,
            live_group_waves: Vec::new(),
            live_gap_rows: Vec::new(),
            wave_status_btn: None,
            wave_start_btn: None,
            beam_btn: None,
            beam_cal_btn: None,
            wave_mic_btn: None,
            wave_mute_btn: None,
            wave_muted: false,
            wave_out_btn: None,
            beam_armed: false,
            pending_grant: None,
            wave_grant_note: None,
            settings_preview: false,
            mic_test: false,
            mic_levels: std::collections::VecDeque::new(),
            beam_back_btn: None,
            wave_reject_btn: None,
            wave_action_btn: None,
            wave_decline_btn: None,
            wave_speaker_btn: None,
            wave_addhandle_btn: None,
            wave_back_btn: None,
            wave_minimized: false,
            wave_playback: None,
            wave_playback_hash: None,
            conv_filter: ChatFilter::All,
            strip_dismissed: None,
            conv_filter_hit: HIT_NONE,
            digit_strip_base: HIT_NONE,
            msg_wave_bands: Vec::new(),
            msg_attach_visuals: Vec::new(),
            file_drag_from: None,
            wave_scrub: None,
            pb_resolve_cursor: 0,
            ckpt_mint_due: false,
            fleet_key_ram,
            needs_avatar_sync: false,
            device_avatar_pixels: None,
            device_avatar_scaled: None,
            device_avatar_scaled_diameter: 0,
            avatar_hit_id: HIT_NONE,
            beam_self_hit: HIT_NONE,
            beam_self_rect: None,
            surface_shown: paint::Shown::default(),
            known_pick_hit: HIT_NONE,
            known_mine_hit: HIT_NONE,
            joiner_selected: false,
            pending_zoom_restore: None,
            zoom_restore_applying: None,
            zoom_restored: false,
            avatar_set_rx: None,
            group_faces: Vec::new(),
            group_face_tx,
            group_face_rx,
            group_faces_decoding: Vec::new(),
            group_faces_unreadable: Vec::new(),
            group_faces_dirty: true,
            avatar_pick_for: None,
            group_face_hovered: false,
            active_conversation: None,
            contact_hit_base: HIT_NONE,
            molecule_hit_base: HIT_NONE,
            molecule_row_lines: Vec::new(),
            offer_row_lines: Vec::new(),
            invite_hit_base: HIT_NONE,
            molecule_title_textbox: None,
            molecule_leave_armed: false,
            ready_filter: ReadyFilter::All,
            ready_filter_base: HIT_NONE,
            atom_naming: false,
            atom_picks: Vec::new(),
            me_row_lines: Vec::new(),
            own_avatar_row: None,
            ready_strip_h: 0.0,
            ready_blind: 0.0,
            ready_blind_scroll: 0.0,
            ready_slat_h: 0.0,
            ready_slat_off: 0.0,
            ready_slat_rect: None,
            back_btn_hit_id: HIT_NONE,
            join_startfresh_hit_id: HIT_NONE,
            join_copywords_hit_id: HIT_NONE,
            join_mailbox_hit_id: HIT_NONE,
            join_sendlog_hit_id: HIT_NONE,
            join_mailbox: None,
            release_confirm_tb: None,
            release_confirm_base: HIT_NONE,
            release_verify: None,
            join_words_copied: false,
            join_startfresh_armed: false,
            pending_picker_request: false,
            contact_row_lines: Vec::new(),
            contacts_scroll: 0,
            settings_rail_scroll: 0.0,
            settings_content_scroll: 0.0,
            hints_dismissed: false,
            avatar_hovered: false,
            hover_hit: HIT_NONE,
            hover_quiet: false,
            cursor_in_window: false,
            hover_is_textbox: false,
            pointer_down: false,
            press_held: false,
            drag_select_hit: HIT_NONE,
            pan_grab_y: 0.0,
            drag_axis: 0,
            pan_grab_x: 0.0,
            pan_grab_scroll: 0.0,
            last_click_hit: HIT_NONE,
            last_click_time: None,
            click_streak: 0,
            settings_nav_base: HIT_NONE,
            conv_panel_btn_base: HIT_NONE,
            conv_nav_base: HIT_NONE,
            contact_boot_armed: false,
            person_return: PersonReturn::Conversation,
            exit_requested: false,
            shift_held: false,
            msg_hit_base: HIT_NONE,
            msg_link_hits: Vec::new(),
            compose_tagged_marks: Vec::new(),
            link_consent: None,
            link_consent_base: HIT_NONE,
            fleet_tip_pursuit: crate::linear_map::LinearMap::new(),
            msg_copy_id: HIT_NONE,
            msg_action_base: HIT_NONE,
            msg_hit_rows: Vec::new(),
            msg_view_h: 0.0,
            painted_compose_lines: 1,
            selected_msg: None,
            sel_meta_h: 0.0,
            strip_live_rect: None,
            sel_action_extra_h: 0.0,
            selected_msg_copied: None,
            pending_delete: None,
            compose_reply_to: None,
            compose_edit_of: None,
            compose_react_to: None,
            react_strip_base: HIT_NONE,
            react_strip_glyphs: Vec::new(),
            conv_topbar_off: 0.0,
            conv_blind_h: [0.0; 3],
            conv_blind_edge: f32::MAX,
            msg_wrap: None,
            msg_wrap_rows: Vec::new(),
            #[cfg(target_os = "android")]
            last_ime_inset: 0,
            keyboard_rows: 0,
            keyboard_rows_laid: 0,
            compose_bar_h: 0.,
            settings_turn: 0.0,
            turn_recent: [0; 3],
            turn_frame_acc: 0.0,
            slide_dirty: false,
            settings_picker: false,
            turn_axis: 0,
            turn_travel: (0.0, 0.0),
            settings_title_hit: HIT_NONE,
            safe_told: false,
            safe_laid: None,
            lift_below_laid: 0.,
            peer_era_seen: crate::linear_map::LinearMap::new(),
            era_peer_seen: crate::linear_map::LinearMap::new(),
            settings_btn_base: HIT_NONE,
            vault_stats: None,
            vault_stats_rx: None,
            vault_filter: VaultFilter::default(),
            vault_breakdown: None,
            settings_theme_dropdown: None,
            settings_zoom_slider: None,
            attach_confirmed: crate::linear_map::SortedSet::new(),
            attach_bar_shown: crate::linear_map::SortedSet::new(),
            pending_attach_picker: false,
            #[cfg(all(unix, not(target_os = "android")))]
            bridge_fg: None,
            settings_custodian_check: None,
            settings_chime_check: None,
            settings_vibrate_msg_check: None,
            settings_ring_wave_check: None,
            settings_vibrate_wave_check: None,
            settings_presence_check: None,
            settings_autoupdate_check: None,
            settings_hardlogs_check: None,
            settings_wave_hold_check: None,
            settings_voice_dsp_check: None,
            settings_in_call_check: None,
            settings_beam_save_check: None,
            wave_measure_rx: None,
            wave_measured: None,
            wave_profiles: Vec::new(),
            wave_hold: true,
            settings_history_check: None,
            chat_history: false,
            diag_log_view: false,
            diag_log_rows: Vec::new(),
            diag_log_consumed: 0,
            diag_log_rx: None,
            diag_log_follow: true,
            diag_log_next_poll_osc: 0,
            diag_log_inspect: None,
            settings_note_textbox: None,
            ideas_textbox: None,
            my_gripes: Vec::new(),
            gripe_tx: None,
            gripe_rx: None,
            octopus_open: false,
            octopus_view: None,
            octopus_peers: Vec::new(),
            octopus_status: None,
            octopus_rx: None,
            octopus_armed: None,
            octopus_search_textbox: None,
            octopus_who: None,
            public_gripes: Vec::new(),
            public_gripes_known: false,
            ideas_ticker: false,
            settings_ideas_ticker_check: None,
            fleet_rename: None,
            you_fields: Vec::new(),
            you_add_textbox: None,
            you_fields_loaded: false,
            settings_fleet_selected: None,
            fleet_release_armed: None,
            avatar_probe_cache: crate::linear_map::SortedMap::new(),
            egged_cache: crate::linear_map::SortedMap::new(),
            fleet_rows_logged: Vec::new(),
            pending_geometry_restore: None,
            fleet_lock_armed: None,
            fleet_unlock_armed: None,
            locked_retry_hit: HIT_NONE,
            wave_keep_rx: None,
            wave_env: crate::linear_map::SortedMap::new(),
            wave_env_wants: Vec::new(),
            music_play: None,
            wave_fold_cache: std::cell::RefCell::new(crate::linear_map::SortedMap::new()),
            wave_env_pending: crate::linear_map::SortedSet::new(),
            wave_env_tx: None,
            wave_env_rx: None,
            wave_keep_tx: None,
            update_status: None,
            peer_release_frame: None,
            peer_release_verifying: Vec::new(),
            update_toasted: None,
            profile_announce: crate::linear_map::SortedSet::new(),
            #[cfg(target_os = "android")]
            pending_apk_install: None,
            #[cfg(target_os = "android")]
            pending_apk_manual: false,
            update_pressed: false,
            pending_clipboard_copy: None,
            pending_woods_add: None,
            woods_add_rx: None,
            wave_field_map: None,
            wave_field_tabs: Default::default(),
            wave_field_scratch: (Vec::new(), Vec::new()),
            wave_field_avatars: None,
            group_roll_avatars: Vec::new(),
            settings_rail_extent: 0.0,
            settings_content_extent: 0.0,
            msg_max_scroll: 0.0,
            msg_max_floor: false,
            conv_view: None,
            contacts_scroll_extent: 0,
            security_page: fgtw::security::Page::new(),
            security_verify: None,
            security_wrong: false,
            depart: None,
            flow_tx,
            flow_rx,
            depart_nfc_serve: None,
            depart_was_denied: false,
            depart_nfc_reader: false,
            settings_removeshred_armed: false,
            sibling_rows_seen: crate::linear_map::LinearMap::new(),
            release_unsynced_dirty: false,
            holdings_serve_tx: holdings_tx,
            holdings_serve_rx: holdings_rx,
            alias_sign_out_armed: false,
            lockout_rekey_busy: None,
            lockout_rekey_skip: Vec::new(),
            keep_sliders: Vec::new(),
            keep_drag: None,
            space_launch_checked: false,
            attach_unreachable: Vec::new(),
            dialed_wave_ids: Default::default(),
            fleet_wave_elsewhere: None,
            about_version_spelled: false,
            about_riddle_revealed: false,
            base_opened_osc: None,
            live_last: String::new(),
        }
    }

    /// Inject the device keypair before `init` runs. Used by the Android JNI shim to pass thru the keypair that `PhotonConnectionService` derives from the OS-provided device fingerprint — that fingerprint lives in Java (`Build.FINGERPRINT` / `Settings.Secure.ANDROID_ID`) and reaches the native side via `NetworkContext`. On desktop this stays unset; `init` falls back to `get_machine_fingerprint` (which reads `/etc/machine-id` etc.) and derives the keypair internally.
    pub fn set_device_keypair(&mut self, keypair: crate::network::fgtw::Keypair) {
        self.core.device_keypair = Some(keypair);
    }

    /// Inject the signing bundle beside the keypair, before `init` — Android's `NetworkContext` derives both from the one device oracle. On desktop `init` derives the bundle itself from the fingerprint.
    pub fn set_signing_bundle(&mut self, bundle: crate::network::fgtw::fleet::SigningBundle) {
        self.core.signing_bundle = Some(bundle);
    }

    /// Hand in the person as the messenger knows them (ferros's std/photon, PHOTON.md step 4): the alias, the handle proof, the pinned identity key and the binding. Before `init`, or later, when the identity service answers.
    /// The binding is taken only when it names this alias and this handle proof; one that does not is refused loudly, and on ferros Photon keeps waiting for its identity.
    pub fn set_photon_keys(&mut self, keys: crate::crypto::photon_keys::PhotonKeys) {
        // The Ed25519 half alone: the whole bundle is a Falcon and a SPHINCS+ keygen, about 380 ms at start on ferros.
        let alias = fgtw::alias::ed25519_public(&keys.alias);
        match fgtw::binding::Binding::from_vsf_bytes(&keys.binding) {
            Ok(b) if b.alias_key() == alias && b.handle_proof == keys.handle_proof => {
                let was_signed_in = self.signed_in();
                self.core.photon_keys = Some(keys);
                // Handed in after init (core_init made the HandleQuery) to a Photon not signed in yet, whatever screen is up (the person may be in Settings): the vault opens now, and the resume lands on the contacts. Before init, init opens it.
                if !was_signed_in && self.core.handle_query.is_some() && self.core.storage.is_none() && self.core.resume_vault_rx.is_none() {
                    self.open_with_photon_keys();
                }
            }
            Ok(_) => crate::log("PHOTON KEYS: refused, the binding names another alias or person"),
            Err(e) => crate::logf!("PHOTON KEYS: refused, the binding does not read ({})", e),
        }
    }

    /// Hand in the person's people (ferros, FACETS.md "People"), before `init`.
    pub fn set_people(&mut self, people: Vec<fgtw::people::Person>) {
        self.people = people;
    }

    /// Take the one-shot image-picker request. JNI shim polls this once per frame; returns `true` exactly on the frame the user taps the avatar so the Activity launches `ACTION_GET_CONTENT` once per tap.
    /// Android: drain the paperclip's system-file-picker request (mirrors [`Self::take_picker_request`]).
    pub fn take_attach_picker_request(&mut self) -> bool {
        let req = self.pending_attach_picker;
        self.pending_attach_picker = false;
        req
    }

    /// Android picker result: a file's name + bytes for the ACTIVE conversation (no-op outside one).
    pub fn attach_picked(&mut self, name: String, bytes: Vec<u8>) {
        if matches!(self.state, AppState::Conversation) {
            if let Some(id) = self.active_conversation {
                self.send_attachment_from_bytes(id, name, bytes);
            }
        }
    }

    pub fn take_picker_request(&mut self) -> bool {
        let req = self.pending_picker_request;
        self.pending_picker_request = false;
        req
    }

    /// One-shot poll for the Android sticky session broadcast signal. Returns `1` after a successful attest (Kotlin should call `sendSessionBroadcast()`), `-1` after a vault nuke (Kotlin should call `clearSessionBroadcast()`), `0` otherwise.
    /// Accumulate one timed section's cost for the 30 s tick profile.
    pub(crate) fn tick_prof_add(&mut self, label: &'static str, ms: f32) {
        match self.tick_prof.iter_mut().find(|(l, _)| *l == label) {
            Some((_, t)) => *t += ms,
            None => self.tick_prof.push((label, ms)),
        }
    }

    /// THE BACKGROUND'S ONE VERTICAL OFFSET (owner 2026-11-21): the main pane's scroll, rounded as the pane draws it, less what zooms moved it by (`noise_pin`), for the whole screen.
    /// The contacts list, the open conversation's history, or the Settings and conversation panel's content (their rail moves nothing behind it); 0 on every other screen and on the wave screen.
    /// The sign follows the content: the contacts move up as their scroll grows, a conversation's rows move down as its offset grows, the Settings rows move up.
    pub(super) fn noise_scroll(&self) -> isize {
        if self.wave_screen() {
            return 0;
        }
        match self.state {
            AppState::Ready => self.noise_pin - self.contacts_scroll,
            AppState::Conversation => self.noise_pin + self.active_conversation.and_then(|id| self.core.conversations.iter().find(|v| v.id() == id)).map_or(0, |v| v.scroll_offset.round() as isize),
            AppState::Settings(_) | AppState::ConversationPanel(_) => self.noise_pin - self.settings_content_scroll.round() as isize,
            _ => 0,
        }
    }

    /// The noise's base colour: the storage warning's tint while the vault is degraded or lost data this session, else fluor's own (`None`).
    pub(super) fn noise_base(&self) -> Option<u32> {
        (self.vault_data_lost || self.vault_degraded).then(|| *theme::BG_BASE_WARNING)
    }

    /// Mark the scene dirty from outside the tick, naming who did for the idle whole-frame log (`damage_rect`): the first to raise it from clear is the one named.
    pub(crate) fn dirty_from(&mut self, who: &'static str) {
        if !self.scene_dirty {
            self.dirty_event = who;
        }
        self.scene_dirty = true;
    }

    /// Remember where this tick's redraw was asked for (the caller's file and line, deduplicated, capped): read by the storm report in `tick` and by the idle whole-frame log in `damage_rect`.
    /// `#[track_caller]`, so every ask names its own source without a hand-written line code.
    #[track_caller]
    pub(crate) fn note_redraw(&mut self) {
        self.note_ask(RedrawAsk::here());
    }

    /// Remember an ask taken where `self` was borrowed (the status drain collects its own and hands them over after).
    pub(crate) fn note_ask(&mut self, at: RedrawAsk) {
        at.note(&mut self.redraw_why, &mut self.frame_why);
    }

    /// Raise `scene_dirty` (the next frame drawn whole), naming the caller's line among the frame's redraw asks.
    /// Every content change marks the scene this way, so "redraw asks since the last frame" in the idle whole-frame log is never empty for a frame the app's own code dirtied.
    #[track_caller]
    pub(crate) fn mark_dirty(&mut self) {
        self.note_redraw();
        self.scene_dirty = true;
    }

    pub fn take_keep_hold(&mut self) -> i8 {
        let s = self.pending_keep_hold;
        self.pending_keep_hold = 0;
        s
    }

    pub fn take_broadcast_signal(&mut self) -> i8 {
        let s = self.core.pending_broadcast_signal;
        self.core.pending_broadcast_signal = 0;
        s
    }

    /// The background service's poll while no screen shows: the wipe's end (-3), taken so the service ends the process; any other signal stays for the screen's own poll.
    pub fn take_wiped_exit(&mut self) -> bool {
        if self.core.pending_broadcast_signal != -3 {
            return false;
        }
        self.core.pending_broadcast_signal = 0;
        true
    }

    /// The scoped-blob reader set for our avatar (docs/scoped-blobs.md), gathered on the UI thread because it needs `&self`: our own fleet key so every sibling can read, plus the CLUTCH pair secret for each friend. A friend with no pair secret yet is simply not a reader this round — their slot appears the next time we publish after their ceremony completes.
    pub(super) fn scoped_avatar_readers(&self) -> Vec<[u8; 32]> {
        let mut r = Vec::new();
        if let Some(fk) = self.fleet_key_cached() {
            r.push(fk);
        }
        if let (Some(ours), Some(storage)) = (
            self.core.device_keypair.as_ref().map(|k| *k.public.as_bytes()),
            self.core.storage.as_ref(),
        ) {
            for c in self.core.contacts.iter().filter(|c| !c.is_sibling) {
                let Some(their_dev) = c.device_key() else {
                    continue;
                };
                if let Some(ps) = crate::storage::fanout_pairs::load(&ours, &their_dev, storage) {
                    r.push(ps);
                }
            }
        }
        r
    }

    /// Our own devices, the signers we trust for our own scoped avatar: this device plus the sibling set (which the sibling reconcile keeps equal to our fleet minus this device), refused devices excluded.
    pub(super) fn own_fleet_devices(&self) -> Vec<[u8; 32]> {
        let mut d: Vec<[u8; 32]> = self.core.device_keypair.as_ref().map(|k| *k.public.as_bytes()).into_iter().collect();
        d.extend(self.core.contacts.iter().filter(|c| c.is_sibling).flat_map(|c| c.answerable_pubkeys()));
        d.sort_unstable();
        d.dedup();
        d
    }

    /// Encode + save + reload an avatar image picked from the OS image picker. Pipeline: raw file bytes → `encode_avatar_from_image` (handles JPEG/PNG/WebP and the ICC-profile colour management — VSF spectral γ=2.0 RGB out) → `save_avatar` (encrypted handle-keyed storage) → `load_avatar` (round-trip check) → `vsf_rgb_to_bt2020` (display conversion for the Android BT.2020 buffer tag) → installed as `device_avatar_pixels` with the scaled cache invalidated. Uploads to FGTW when a `handle_proof` is available so other devices can fetch it. Skipped if the user hasn't attested yet (no handle to derive the storage key from).
    pub fn set_avatar_from_file(&mut self, image_bytes: Vec<u8>) {
        // A pick made from a group's Manage page is that group's picture (group_avatar.rs).
        if let Some(gid) = self.avatar_pick_for.take() {
            self.set_molecule_avatar(gid, image_bytes);
            return;
        }
        let identity_seed = match &self.core.session {
            Some(s) => s.identity_seed,
            None => {
                crate::log("avatar picker: ignored — not attested yet");
                return;
            }
        };
        crate::logf!("avatar picker: processing {} bytes", image_bytes.len());
        let storage = match self.core.storage.clone() {
            Some(s) => s,
            None => {
                crate::log("avatar picker: ignored — storage not initialized yet");
                return;
            }
        };
        // NOTHING runs on the UI thread (a 50MP photo's decode + Lanczos is hundreds of ms — no half of this pipeline is frame-safe): one LOW-PRIORITY worker decodes, sends the display pixels back thru `avatar_set_rx` (installed next tick, typically a frame or two later), then grinds thru the rav1e encode, vault save, and upload behind everything else.
        // Pin + upload material gathered here first (ensure_avatar_pin may mint + persist, needs &mut self); the pong slot updates now so friends' next ping already carries the pin.
        let proof = self.our_handle_proof();
        // ROTATE the pin on every set: a fresh random key ‖ lookup per avatar change. Two birds — friends detect the change (the pin rides every pong, a new pin = refetch, closing the stale-avatar-until-next-session gap), and any cross-identity pin pollution heals on the next set (the old slot is deleted after the new upload lands).
        let old_pin = self
            .core
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective("profile.avatar_pin"))
            .and_then(crate::storage::fleet_settings::as_bytes)
            .filter(|v| v.len() == 64)
            .map(|v| {
                let mut p = [0u8; 64];
                p.copy_from_slice(&v);
                p
            });
        let mut new_pin = [0u8; 64];
        {
            use rand::RngCore;
            rand::thread_rng().fill_bytes(&mut new_pin);
        }
        self.settings_set("profile.avatar_pin", vsf::VsfType::hR(new_pin.to_vec()));
        self.publish_avatar_pin();
        let avatar_pin = Some(new_pin);
        // Sibling ding: bump the fleet-synced avatar stamp so the fstate event wakes the fleet and their next avatar sync pulls the fresh copy. Bumped at SET time — a sibling racing the upload just gets the old copy once and heals on the next sync (newest-wins).
        self.settings_set(
            "profile.avatar_ts",
            vsf::VsfType::e(vsf::types::EtType::e6(vsf::eagle_time_oscillations())),
        );
        let kp = self.core.device_keypair.clone();
        let scoped_readers = self.scoped_avatar_readers();
        let (px_tx, px_rx) = std::sync::mpsc::channel();
        self.avatar_set_rx = Some(px_rx);
        // The fresh wall blob carries the preferred name beside the new pixels (same pin).
        let our_name = self
            .core
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective("profile.name"))
            .and_then(crate::storage::fleet_settings::as_text)
            .filter(|n| !n.is_empty());
        let wake = self.event_proxy.clone();
        std::thread::spawn(move || {
            crate::platform::lower_this_thread();
            let rgb_f32 = match crate::ui::avatar::image_to_avatar_rgb_f32(&image_bytes) {
                Ok(p) => p,
                Err(e) => {
                    crate::logf!("avatar picker: decode failed: {}", e);
                    return;
                }
            };
            // Display pixels first — the UI installs them the next tick; the grind continues below.
            let vsf_rgb = crate::ui::avatar::avatar_rgb_f32_to_u8(&rgb_f32);
            crate::log_err!(px_tx.send(crate::ui::colour_convert::vsf_rgb_to_bt2020(&vsf_rgb)), "hand picked avatar pixels to the UI");
            if let Some(w) = wake.as_ref() {
                wake_ui(w);
            }
            let av1_data = match crate::ui::avatar::encode_avatar_rgb_f32(&rgb_f32) {
                Ok(d) => d,
                Err(e) => {
                    crate::logf!("avatar picker: encode failed (display keeps the picked image this session): {}", e);
                    return;
                }
            };
            if let Err(e) =
                crate::ui::avatar::save_avatar_from_seed(&av1_data, &identity_seed, &storage)
            {
                crate::logf!("avatar picker: save failed: {}", e);
                return;
            }
            crate::log("avatar picker: encoded + saved");
            match (kp, proof, avatar_pin) {
                (Some(kp), Some(hp), Some(pin)) => {
                    match crate::ui::avatar::upload_avatar_from_seed(
                        &kp.secret,
                        &identity_seed,
                        &pin,
                        &hp,
                        our_name.as_deref(),
                        &storage,
                    ) {
                        Ok(_) => {
                            crate::log("avatar picker: FGTW upload ok");
                            // Scoped publish: one ciphertext plus a private slot per reader. This is what friends actually read now — the pin upload above stays only until every avatar in the fleet has been re-set under the new scheme.
                            if scoped_readers.is_empty() {
                                crate::log("SCOPED: no readers yet (no fleet key, no egged friends) — slots follow the next publish");
                            } else {
                                // WE are the publisher, so the purpose carries OUR pid — the direction bind that keeps our slot and a friend's slot apart on the one pair secret they share.
                                let purpose = crate::ui::avatar_scoped::avatar_purpose(
                                    &crate::crypto::clutch::identity_party_id(&identity_seed),
                                );
                                // The plaintext is the house image: AV1 with its encoding (the picker decodes LDR sources, so untagged VSF RGB).
                                let plaintext = crate::ui::avatar_scoped::avatar_plaintext(av1_data.clone(), vsf::visual::Encoding::Gamma2);
                                match plaintext.and_then(|plaintext| crate::ui::avatar_scoped::publish_blocking(
                                    &plaintext,
                                    &scoped_readers,
                                    &purpose,
                                    &kp,
                                    &hp,
                                )) {
                                    // Remember the blob id and its key: a friend whose pair secret is re-minted later needs a slot at their NEW address, and re-uploading the image to give it to them would be absurd.
                                    Ok((_, contents)) => {
                                        crate::ui::avatar_scoped::remember_published(
                                            &purpose, &contents, &storage,
                                        )
                                    }
                                    Err(e) => crate::logf!("SCOPED: avatar publish failed: {}", e),
                                }
                            }
                            // The rotation's second half: the OLD slot dies once the new one is live — no orphan blobs, and a polluted/shared slot stops serving this identity's history.
                            if let Some(op) = old_pin.filter(|op| *op != pin) {
                                let sk =
                                    ed25519_dalek::SigningKey::from_bytes(kp.secret.as_bytes());
                                match crate::ui::avatar::delete_avatar_blocking(&sk, &identity_seed, &op) {
                                    Ok(()) => crate::log("avatar picker: old wall slot deleted (pin rotated)"),
                                    Err(e) => crate::logf!("avatar picker: old slot delete failed (orphan blob remains): {}", e),
                                }
                            }
                        }
                        Err(e) => crate::logf!("avatar picker: FGTW upload failed: {}", e),
                    }
                }
                _ => crate::log(
                    "avatar picker: skipping FGTW upload — keypair / proof / pin unavailable",
                ),
            }
        });
    }
}

/// A tapuwae mark (sibling crate `tapuwae`) for `salt`, `diam × diam` pixels in fluor's α + darkness, its disc filling the square: the root spiral of a Julia set placed and lit from the salt, tapering to black at its rim, α 0 outside the circle.
fn tapuwae_pixels(salt: &[u8; 32], diam: usize) -> Vec<u32> {
    let mut px = vec![0u32; diam * diam];
    let r = diam as f32 * 0.5;
    tapuwae::render_disc(&mut px, diam, r, r, r, &crate::ui::depth::mark_params(salt), &tapuwae::Look::default());
    px
}

/// DEV-ONLY orb: a tapuwae mark unique to this build, so a freshly built + uploaded debug build is instantly recognizable (did the upload actually take?). Salted from a hash of THIS executable's tail — the appended signature is regenerated every build — so it's identical across a run and different across builds. Composited onto opaque black; `draw_app_icon` masks it to the circle.
#[cfg(feature = "development")]
fn dev_gradient_orb() -> fluor::host::icon::Icon {
    use fluor::pixel::{Blend, BlendMode};
    // Per-build salt: hash the executable's tail (its appended 64-byte signature changes every build).
    let salt = (|| -> Option<[u8; 32]> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(std::env::current_exe().ok()?).ok()?;
        let len = f.metadata().ok()?.len();
        let tail = 4096u64.min(len) as usize;
        f.seek(SeekFrom::End(-(tail as i64))).ok()?;
        let mut buf = vec![0u8; tail];
        f.read_exact(&mut buf).ok()?;
        Some(*blake3::hash(&buf).as_bytes())
    })()
    .unwrap_or(*blake3::hash(b"photon dev orb").as_bytes());
    const N: u32 = 256;
    let pixels = tapuwae_pixels(&salt, N as usize).into_iter().map(|p| p.under(0xFFFF_FFFF, BlendMode::Normal)).collect();
    fluor::host::icon::Icon { width: N, height: N, pixels }
}

/// EVERY AVATAR IS ONE 256 SQUARE (the owner 2026-11-17: "ALL should be rendered 256x256 ... upon the mint of the attest, that should be rendered and used, can be done locally since it will be identical, no need to recompute ... it should always be a resample from the 256x256 to the dest, then the nice pixel perfect crop applied, ring, etc."): a default mark is a photo in all but origin, its 256 square rendered once per identity, kept in the vault as AV1 like a photo, and every size it is drawn at is that square resampled and cut to the circle there, exactly as a photo is.
const MARK_SIDE: usize = crate::ui::avatar::AVATAR_SIZE;

/// Resampled avatars kept for reuse, newest last: the draw paths ask for the same (seed, diameter) every frame. A linear search over at most `AVATAR_CACHE` entries; the oldest is dropped when full.
static AVATAR_CACHE_STORE: std::sync::Mutex<Vec<((u64, usize), std::sync::Arc<Vec<u8>>)>> = std::sync::Mutex::new(Vec::new());
const AVATAR_CACHE: usize = 1 << 6;

/// Each mark's 256 square as visible γ2 RGB (a photo's display pixels), by seed: black past the disc.
static MARK_RGB_STORE: std::sync::Mutex<Vec<(u64, std::sync::Arc<Vec<u8>>)>> = std::sync::Mutex::new(Vec::new());

/// Where a redraw was asked for: the source file's name and the line, taken from the caller (`note_redraw`, `mark_dirty`).
/// Logged as `driver.rs:4048`, so the idle whole-frame log names the code that asked, in any file, with no hand-kept line coding.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct RedrawAsk {
    file: &'static str,
    line: u32,
}

impl RedrawAsk {
    #[track_caller]
    fn here() -> Self {
        let at = std::panic::Location::caller();
        let file = at.file();
        Self { file: file.rsplit(['/', '\\']).next().unwrap_or(file), line: at.line() }
    }

    /// Into the storm report's asks and the frame's (deduplicated, capped), by the fields alone: for a site where another field of the app is borrowed.
    fn note(self, redraw_why: &mut Vec<RedrawAsk>, frame_why: &mut Vec<RedrawAsk>) {
        if redraw_why.len() < 32 && !redraw_why.contains(&self) {
            redraw_why.push(self);
        }
        if frame_why.len() < 16 && !frame_why.contains(&self) {
            frame_why.push(self);
        }
    }
}

impl std::fmt::Debug for RedrawAsk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.file, self.line)
    }
}

/// Seeds handed to a mark worker (or asked for by a draw), so a draw that misses again before the worker lands asks no second time.
static MARKS_ASKED: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());

/// Marks a draw asked for that no worker has yet: the tick hands them to `prewarm_marks`.
static MARKS_WANTED: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());

/// Raised by the mark worker as each mark lands: the tick repaints, so each placeholder becomes its mark the moment that mark is ready, not all at once at the end.
static MARKS_LANDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Keep `v` under `key` in a newest-last store of at most `AVATAR_CACHE` entries.
fn keep_newest<K: PartialEq, V: Clone>(store: &std::sync::Mutex<Vec<(K, V)>>, key: K, v: V) -> V {
    let mut cache = store.lock().unwrap();
    if cache.len() >= AVATAR_CACHE {
        cache.remove(0);
    }
    cache.push((key, v.clone()));
    v
}

/// The salt a seed's mark is drawn from (and the scope of its vault address).
fn mark_salt(seed: u64) -> [u8; 32] {
    *blake3::Hasher::new().update(b"photon avatar").update(&seed.to_le_bytes()).finalize().as_bytes()
}

/// A mark's 256 square rendered: tapuwae's disc as visible γ2 RGB, black past it.
fn mark_render_rgb(seed: u64) -> Vec<u8> {
    let mut out = vec![0u8; MARK_SIDE * MARK_SIDE * 3];
    for (i, p) in tapuwae_pixels(&mark_salt(seed), MARK_SIDE).into_iter().enumerate() {
        // α + darkness, premultiplied: visible = α − darkness per channel, so past the disc (α 0) is black.
        let a = p >> 24;
        out[i * 3] = (a - ((p >> 16) & 0xFF)) as u8;
        out[i * 3 + 1] = (a - ((p >> 8) & 0xFF)) as u8;
        out[i * 3 + 2] = (a - (p & 0xFF)) as u8;
    }
    out
}

/// A mark's 256 square for drawing: the one this process holds, or (on a draw that comes before the worker's) rendered here once and held; the vault is the worker's (`prewarm_marks`), never the drawing thread's.
fn mark_rgb(seed: u64) -> std::sync::Arc<Vec<u8>> {
    if let Some((_, rgb)) = MARK_RGB_STORE.lock().unwrap().iter().find(|(k, _)| *k == seed) {
        return rgb.clone();
    }
    keep_newest(&MARK_RGB_STORE, seed, std::sync::Arc::new(mark_render_rgb(seed)))
}

/// A kept mark's document: an "image" section whose "pixels" field is the AV1 (`v'a'`); a mark is public, so it is not sealed again inside the vault.
fn mark_doc_schema() -> vsf::schema::SectionSchema {
    vsf::schema::SectionSchema::new("image").field("pixels", vsf::schema::TypeConstraint::Wrapped(b'a'))
}

/// A kept mark's document decoded to its 256 square (worker only: an AV1 decode).
fn mark_from_doc(bytes: &[u8]) -> Option<Vec<u8>> {
    let section = vsf::schema::SectionBuilder::parse_document(mark_doc_schema(), bytes, None).ok()?;
    let av1 = match section.get("pixels").ok()?.first()? {
        vsf::VsfType::v(b'a', av1) => av1.clone(),
        _ => return None,
    };
    crate::ui::avatar::decode_avatar_av1_to_display(&av1).filter(|(side, _)| *side == MARK_SIDE).map(|(_, rgb)| rgb)
}

/// Keep `rgb` (a mark's 256 square) in `vault` as AV1, as a photo is kept (worker only: an AV1 encode and a vault write).
fn mark_to_vault(vault: &crate::storage::FlatStorage, seed: u64, rgb: &[u8]) {
    let f32s: Vec<f32> = rgb.iter().map(|&b| b as f32 * (1. / 255.)).collect();
    let av1 = match crate::ui::avatar::encode_avatar_rgb_f32(&f32s) {
        Ok(a) => a,
        Err(e) => return crate::logf!("MARK: the AV1 encode failed ({})", e),
    };
    let doc = vsf::vsf_builder::VsfBuilder::new().creation_time_oscillations(vsf::eagle_time_oscillations()).add_section("image", vec![("pixels".to_string(), vsf::VsfType::v(b'a', av1))]).build();
    match doc {
        Ok(d) => {
            crate::log_err!(vault.write_addr(&crate::storage::vault_key("mark", &mark_salt(seed)), &d), "keep a mark in the vault");
        }
        Err(e) => crate::logf!("MARK: the mark document did not build ({})", e),
    }
}

/// Seeds whose mint a worker has taken, so a draw's worker and the launch's never encode one mark twice.
static MARKS_MINTING: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());

/// Whether this process holds `seed`'s mark.
fn mark_held(seed: u64) -> bool {
    MARK_RGB_STORE.lock().unwrap().iter().any(|(k, _)| *k == seed)
}

/// `rgb` held as `seed`'s mark, unless one is held already (a draw's worker and the launch's may both make it; both are the same pixels).
fn land_mark(seed: u64, rgb: Vec<u8>) {
    let mut store = MARK_RGB_STORE.lock().unwrap();
    if store.iter().any(|(k, _)| *k == seed) {
        return;
    }
    if store.len() >= AVATAR_CACHE {
        store.remove(0);
    }
    store.push((seed, std::sync::Arc::new(rgb)));
}

/// The mint: each mark of `rendered` kept in the vault as AV1 where it holds none, after every one of them is on the screen (worker only: the vault's open waited for, a read, an encode of about a quarter second on the desktop and a write each).
fn mint_marks(rendered: Vec<(u64, Vec<u8>)>) {
    if rendered.is_empty() {
        return;
    }
    let Some(vault) = crate::storage::device_vault() else { return };
    for (s, rgb) in rendered {
        {
            let mut minting = MARKS_MINTING.lock().unwrap();
            if minting.contains(&s) {
                continue;
            }
            minting.push(s);
        }
        if !matches!(vault.read_addr(&crate::storage::vault_key("mark", &mark_salt(s))), Ok(Some(_))) {
            mark_to_vault(&vault, s, &rgb);
        }
        MARKS_MINTING.lock().unwrap().retain(|m| *m != s);
    }
}

/// Every contact's mark at a launch, off the UI thread and before any row asks: the vault's copies in one read when it is open already (one message to its librarian for them all, never waiting on an open), each decoded, the rest rendered, the marks across the cores, and all landed together (one repaint); the rendered ones are kept after (the mint), so a later launch reads them.
/// It claims nothing a draw asks for: a row on the screen whose mark this has not landed yet asks its own worker (`marks_for_draws`), which never waits on the vault.
/// Until 2026-11-22 this walk claimed every contact's seed and read the vault one mark at a time before each landed, behind the resume's rows worker and the history merges on the vault, so on the Pro's cold launch the rows' marks waited on it and their discs stood empty.
pub(crate) fn prewarm_marks(seeds: Vec<u64>, wake: Option<Arc<dyn WakeSender<PhotonEvent>>>) {
    let n = seeds.len();
    let spawned = std::thread::Builder::new().name("marks-kept".into()).spawn(move || {
        use rayon::prelude::*;
        let t0 = std::time::Instant::now();
        let mut todo: Vec<u64> = Vec::new();
        for s in seeds {
            if !todo.contains(&s) && !mark_held(s) {
                todo.push(s);
            }
        }
        if todo.is_empty() {
            return;
        }
        let addrs: Vec<[u8; 32]> = todo.iter().map(|s| crate::storage::vault_key("mark", &mark_salt(*s))).collect();
        let kept: Vec<Option<Vec<u8>>> = crate::storage::device_vault_if_open().and_then(|v| v.read_addr_batch(&addrs).ok()).unwrap_or_else(|| vec![None; todo.len()]);
        let read_ms = t0.elapsed().as_millis();
        // Each kept mark decoded, the rest rendered: (seed, pixels, rendered here).
        let marks: Vec<(u64, Vec<u8>, bool)> = todo.par_iter().zip(kept).map(|(&s, doc)| match doc.as_deref().and_then(mark_from_doc) {
            Some(rgb) => (s, rgb, false),
            None => (s, mark_render_rgb(s), true),
        }).collect();
        let from_vault = marks.iter().filter(|m| !m.2).count();
        let mut rendered: Vec<(u64, Vec<u8>)> = Vec::new();
        for (s, rgb, fresh) in marks {
            if fresh {
                rendered.push((s, rgb.clone()));
            }
            land_mark(s, rgb);
        }
        MARKS_LANDED.store(true, std::sync::atomic::Ordering::Release);
        if let Some(w) = wake.as_ref() {
            wake_ui(w);
        }
        crate::logf!("MARK: {} kept at the launch landed in {} ms: {} from the vault (read in {} ms), {} rendered", todo.len(), t0.elapsed().as_millis(), from_vault, read_ms, rendered.len());
        mint_marks(rendered);
    });
    if let Err(e) = spawned {
        crate::logf!("MARK: no worker for the launch's {} mark(s) ({}); each row asks for its own", n, e);
    }
}

/// The marks the rows drawn asked for, off the UI thread: each rendered at 256 (a few ms, its rows across the cores), the marks across the cores, all landed together (one repaint), never waiting on the vault; then kept in the vault where it holds none (the mint).
/// A worker that cannot be spawned un-asks its seeds, so the next draw asks again instead of leaving the rings empty for the session.
fn marks_for_draws(seeds: Vec<u64>, wake: Option<Arc<dyn WakeSender<PhotonEvent>>>) {
    let asked: Vec<u64> = seeds.clone();
    let spawned = std::thread::Builder::new().name("marks".into()).spawn(move || {
        use rayon::prelude::*;
        let t0 = std::time::Instant::now();
        let todo: Vec<u64> = seeds.iter().copied().filter(|s| !mark_held(*s)).collect();
        let rendered: Vec<(u64, Vec<u8>)> = todo.par_iter().map(|&s| (s, mark_render_rgb(s))).collect();
        for (s, rgb) in &rendered {
            land_mark(*s, rgb.clone());
        }
        // Once held, a seed is no longer asked for: a later draw that misses (the store dropped its oldest) asks again.
        MARKS_ASKED.lock().unwrap().retain(|a| !seeds.contains(a));
        MARKS_LANDED.store(true, std::sync::atomic::Ordering::Release);
        if let Some(w) = wake.as_ref() {
            wake_ui(w);
        }
        crate::logf!("MARK: {} for the rows drawn landed in {} ms", rendered.len(), t0.elapsed().as_millis());
        mint_marks(rendered);
    });
    if let Err(e) = spawned {
        crate::logf!("MARK: no worker for {} mark(s) ({}); the next draw asks again", asked.len(), e);
        MARKS_ASKED.lock().unwrap().retain(|a| !asked.contains(a));
    }
}

/// The default UNSET avatar: a deterministic per-identity tapuwae mark (salted from the public seed, so identical on every device that knows it), as a `diam×diam×3` visible-RGB buffer for `draw_avatar`: the mark's 256 square resampled as a photo's is. Black outside the disc, which `draw_avatar` masks away.
fn gradient_avatar_rgb(seed: u64, diam: usize) -> Vec<u8> {
    if let Some((_, rgb)) = AVATAR_CACHE_STORE.lock().unwrap().iter().find(|(k, _)| *k == (seed, diam)) {
        return rgb.to_vec();
    }
    let out = crate::ui::avatar_render::update_avatar_scaled(&mark_rgb(seed), MARK_SIDE, diam);
    keep_newest(&AVATAR_CACHE_STORE, (seed, diam), std::sync::Arc::new(out)).to_vec()
}

/// A mark's 256 square if this process holds it; a miss asks the mark worker for it, and the drawing thread never renders one (a first Ready frame used to render every missing mark inline).
fn mark_rgb_ready(seed: u64) -> Option<std::sync::Arc<Vec<u8>>> {
    if let Some((_, rgb)) = MARK_RGB_STORE.lock().unwrap().iter().find(|(k, _)| *k == seed) {
        return Some(rgb.clone());
    }
    let mut asked = MARKS_ASKED.lock().unwrap();
    if !asked.contains(&seed) {
        asked.push(seed);
        MARKS_WANTED.lock().unwrap().push(seed);
    }
    None
}

/// `gradient_avatar_rgb` for the drawing thread: None while the mark is still on its worker.
fn gradient_avatar_rgb_ready(seed: u64, diam: usize) -> Option<Vec<u8>> {
    if let Some((_, rgb)) = AVATAR_CACHE_STORE.lock().unwrap().iter().find(|(k, _)| *k == (seed, diam)) {
        return Some(rgb.to_vec());
    }
    let out = crate::ui::avatar_render::update_avatar_scaled(&mark_rgb_ready(seed)?, MARK_SIDE, diam);
    Some(keep_newest(&AVATAR_CACHE_STORE, (seed, diam), std::sync::Arc::new(out)).to_vec())
}

/// Draw the default UNSET avatar for `seed` at (`cx`, `cy`), radius `r`: its 256 square resampled to the diameter and cut to the circle there (`draw_avatar`), as a photo is.
/// Until its mark lands from the worker the disc stays empty inside its ring, the placeholder, and the landing repaints it (MARKS_LANDED).
fn draw_gradient_avatar(canvas: &mut Canvas, cx: f32, cy: f32, r: f32, seed: u64, clip: Option<fluor::paint::Clip>) {
    let gd = render::disk_px(r * 2.0);
    if let Some(rgb) = gradient_avatar_rgb_ready(seed, gd) {
        crate::ui::avatar_render::draw_avatar(canvas, cx, cy, r, &rgb, gd, clip);
    }
}

/// The marks the draws asked for, handed to a worker; and whether one landed since the last look (a repaint is owed).
pub(super) fn marks_tick(wake: Option<Arc<dyn WakeSender<PhotonEvent>>>) -> bool {
    let wanted = std::mem::take(&mut *MARKS_WANTED.lock().unwrap());
    if !wanted.is_empty() {
        marks_for_draws(wanted, wake);
    }
    MARKS_LANDED.swap(false, std::sync::atomic::Ordering::AcqRel)
}

/// Seed a gradient from a 32-byte public proof (`handle_proof`) — deterministic per identity.
fn proof_gradient_seed(proof: &[u8; 32]) -> u64 {
    u64::from_le_bytes(proof[..8].try_into().unwrap())
}

/// Map a connectivity bool to the chrome orb tint. Offline = red disk, online = green disk. Visible RGB chosen for high contrast in either light or dark chrome themes.
/// Being online never brightens the orb's image (owner 2026-11-20); the ring carries it.
fn orb_tint_for(online: bool) -> fluor::host::chrome::OrbTint {
    // Visible RGB(64, 224, 64) green: darkness = (0xBF, 0x1F, 0xBF); packed α=0xFF. Visible RGB(224, 64, 64) red:   darkness = (0x1F, 0xBF, 0xBF); packed α=0xFF.
    // These are hand-authored in darkness-space (pre-inverted, so no `dark()`), but they STILL need `fmt()` — the platform channel-order pass (identity on desktop, R↔B swap on Android). Every other photon colour rides `fmt`; the orb ring skipping it was the Android "red-blue swapped ring". `fmt` only reorders RGB and preserves the α byte, so it's correct on the already-darkened constants.
    fluor::host::chrome::OrbTint::Custom {
        ring: fluor::theme::fmt(fluor::theme::darkness_from_gamma2(if online {
            crate::ui::theme::ORB_ONLINE
        } else {
            crate::ui::theme::ORB_OFFLINE
        })),
        brighten: false,
    }
}

/// How long a LAN discovery hearing keeps a candidate marked "nearby" — comfortably past the joining device's ~8s announce cadence, short enough that a device that left the network stops reading as present.
const LAN_HEARD_FRESH: std::time::Duration = std::time::Duration::from_secs(30);

/// Off-thread results for the new-device JOIN flow (binding-request post + membership poll), drained in `tick`.
/// Off-thread checkpoint work reporting home: a spine advance (minted here or adopted from custody), or "nothing landed, re-arm on the next edge".
enum CkptOutcome {
    Advanced {
        k: u64,
        epoch: [u8; 32],
        prev: Option<(u64, [u8; 32])>,
        root: Option<[u8; 32]>,
        fanout_epoch: u64,
        minted_here: bool,
    },
    /// The chain carries a Checkpoint but custody didn't open and we hold no spine — the drain asks siblings for ckpt_state and counts the dry sweeps toward the supersession breaker.
    SpinelessHold,
    Idle,
}

enum JoinUpdate {
    /// The binding request minted for Do::Mint (stamp, the request, its signed `bind_req` frame), or why not.
    Minted(Result<(crate::network::fgtw::fleet::BindRequest, Vec<u8>), String>),
    /// fgtw.org's registry answered Do::PostRegistry.
    Posted(Result<(), String>),
    /// Do::HandFar resolved the fleet's devices: each one's published address (and another) to hand the request to straight.
    FarDirect(Vec<([u8; 32], std::net::SocketAddr, Option<std::net::SocketAddr>)>),
    /// Do::HandFar's answer: whether any device of the fleet took the request (its open pipe delivered it).
    FarHanded(bool),
    /// This device is now in the fleet — hand off to the normal attest. Carries the fleet key recovered from the fan-out (None = bound but the green-confirm rotation hasn't landed yet; the post-attest sync retries) plus the session roots derived ONCE at join start, so the attest skips the second ~1s memory-hard proof.
    Joined(Option<[u8; 32]>, tohu::SessionIdentity),
    /// A device of the fleet picked this one (`bind_select`, its sender checked against the fleet's chain): the green, carrying that device and its name. Nothing is bound yet; the keys follow the person's Add.
    Selected { by: [u8; 32], name: String },
    /// An error to surface in the status line.
    Failed(String),
}

impl Default for PhotonApp {
    fn default() -> Self {
        Self::new()
    }
}

/// Walk the widget tree. Screen content yields BEFORE chrome: launch-screen content (textbox → attest button) first, then chrome's four buttons — matching the macOS / GNOME convention where Tab traverses form fields before window-frame controls. `linear_tab_next` reads this order off the visit walk; `dispatch_click` / `dispatch_key` use it to route events by id. The walk gates on `state` so off-screen widgets neither hit-test nor cycle.
impl Container for PhotonApp {
    fn visit(&mut self, f: &mut dyn FnMut(&mut dyn Widget)) {
        // Dispatch (click / key / focus / tab), hover, damage-tracking, and the cursor icon ALL walk widgets thru here. App widgets first (screen-gated), then chrome. Registering a widget in `visit_app_widgets` is the ONLY place it must be added — everything else iterates that one walk, so a new textbox inherits hover + damage + I-beam + gestures for free. (Hand-maintained per-concern widget lists were the recurring "new box misses hover/damage" bug.)
        self.visit_app_widgets(f);
        if let Some(chrome) = self.chrome.as_mut() {
            chrome.visit(f);
        }
    }
}

impl PhotonApp {
    /// Every APP widget (NOT chrome) active on the current screen, yielded to `f` — the single per-widget registry (see [`Container::visit`]). Screen-gated: an off-screen widget is neither dispatched to, tab-focusable, hover-lit, nor damage-claimed. An inherent method (not part of `Container`) so hover/damage passes can call it directly.
    fn visit_app_widgets(&mut self, f: &mut dyn FnMut(&mut dyn Widget)) {
        // Wave controls ride EVERY screen (a ring must be answerable from wherever the user is — docs/waves.md), so they're yielded BEFORE the per-state matches — hover/press/dispatch/apply_pressed/overlay-tint all walk this one registry. The status chip is NOT yielded (non-interactive label). Visibility mirrors the render gate exactly: a live wave yields the action (+ decline in ringing/ended); an open callable conversation with no wave yields the ☎ start pill. A dimmed (not-yet-reachable) start pill is drawn but withheld here so a dead tap can't dispatch.
        if let Some(phase) = self.wave_phase() {
            use crate::wave::WavePhase;
            // The action button is live in EVERY phase (Answer / End wave / Hang up / Keep).
            if let Some(b) = self.wave_action_btn.as_mut() {
                f(b);
            }
            // Minimised, the compact bar's chip is the way back to the full wave screen; it is walked exactly where it is stamped (render.rs, the bar).
            if self.wave_minimized && matches!(phase, WavePhase::Active | WavePhase::Outgoing) {
                if let Some(b) = self.wave_status_btn.as_mut() {
                    f(b);
                }
            }
            // A pair's wave or a group's (`wave_phase`): a group wave's controls walked nowhere until 2026-10-31. The gates are the paint's and the hit stamp's (render.rs, the dock): a control is walked exactly where it is drawn.
            let can_beam = crate::wave::beam_session::camera_usable();
            match phase {
                WavePhase::Ringing => {
                    if let Some(b) = self.wave_decline_btn.as_mut() {
                        f(b);
                    }
                    if let Some(b) = self.wave_reject_btn.as_mut() {
                        f(b);
                    }
                    // The ring's other answer (Wave back / Beam back) — present wherever this device can send a beam.
                    if can_beam {
                        if let Some(b) = self.beam_back_btn.as_mut() {
                            f(b);
                        }
                    }
                }
                // Full-screen in-wave controls, ringing out and talking; a minimized wave yields only the action (the strip / compact bar's End).
                WavePhase::Active | WavePhase::Outgoing if !self.wave_minimized => {
                    // The route pill (Android): cycle the wave's output among the available devices.
                    #[cfg(target_os = "android")]
                    if let Some(b) = self.wave_speaker_btn.as_mut() {
                        f(b);
                    }
                    if let Some(b) = self.wave_back_btn.as_mut() {
                        f(b);
                    }
                    // The Beam toggle (docs/beams.md) — in the walk so a press + release becomes a click (field 2026-10-10: it was painted and stamped nowhere).
                    if phase == WavePhase::Active && can_beam {
                        if let Some(b) = self.beam_btn.as_mut() {
                            f(b);
                        }
                    }
                    // Calibrate: only while it is drawn (the same gate as the paint).
                    if phase == WavePhase::Active && crate::wave::beam_calibrate::available() {
                        if let Some(b) = self.beam_cal_btn.as_mut() {
                            f(b);
                        }
                    }
                    // Mute, wherever a wave is live.
                    if let Some(b) = self.wave_mute_btn.as_mut() {
                        f(b);
                    }
                    // The mic picker everywhere; the speaker picker on a desktop (a phone's output is the route pill above).
                    if let Some(b) = self.wave_mic_btn.as_mut() {
                        f(b);
                    }
                    #[cfg(not(target_os = "android"))]
                    if let Some(b) = self.wave_out_btn.as_mut() {
                        f(b);
                    }
                }
                _ => {}
            }
        } else if matches!(self.state, AppState::Conversation) && self.viewer.is_none() && self.reader.is_none() {
            let callable = self
                .active_contact()
                .and_then(|ci| self.core.contacts.get(ci))
                .map_or(false, |c| {
                    !c.is_sibling && c.is_online && (c.chain_woven || c.friendship_id.is_some())
                })
                // A GROUP's slats take presses too (2026-11-01, Nick: a group's Wave and Beam were lit on every member's device and never lit on press — the press landed on their ids, but this walk only ever handed them to a pair's conversation). Whether they act is the enabled state the render sets (standing, a member online, a direct path).
                || self.active_molecule().is_some();
            if callable {
                if let Some(b) = self.wave_start_btn.as_mut() {
                    f(b);
                }
                // The Beam slat (docs/beams.md): live when this device can send a beam; a tap starts the wave with the beam armed.
                if let Some(b) = self.beam_btn.as_mut() {
                    f(b);
                }
            }
        }
        if matches!(self.state, AppState::Launch(_)) {
            // The attest button is only part of the tree when there's a handle to attest — same reveal as the render gate. An empty field yields just the textbox, so Tab can't land focus on a button that isn't drawn and a hit-test can't dispatch to it. Join words phase (new device displaying its pairing words): no input widgets at all — the screen is display-only until bound or cancelled.
            let join_words_up = self.join_asking();
            let handle_entered = self
                .textbox
                .as_ref()
                .map(|tb| !tb.chars.is_empty())
                .unwrap_or(false);
            if !join_words_up {
                if let Some(tb) = self.textbox.as_mut() {
                    f(tb);
                }
                if handle_entered {
                    if let Some(btn) = self.attest_btn.as_mut() {
                        f(btn);
                    }
                }
            }
        }
        if matches!(self.state, AppState::AddDevice) {
            // Words-entry screen (existing device): the launch textbox instance does double duty as the entry field.
            if let Some(tb) = self.textbox.as_mut() {
                f(tb);
            }
        }
        if matches!(self.state, AppState::Ready) {
            if let Some(tb) = self.contacts_textbox.as_mut() {
                f(tb);
            }
            if let Some(btn) = self.contacts_plus_btn.as_mut() {
                f(btn);
            }
        }
        if matches!(self.state, AppState::Conversation) {
            // The image viewer's widgets (opsin's pills + exposure slider) while it is open — hover, press, and the overlay tables ride this one walk like every other widget.
            if let Some(view) = self.viewer.as_mut().and_then(|v| v.view.as_mut()) {
                fluor::host::widget::Container::visit(view, f);
            }
            // The compose box is the only focusable widget in a conversation; yielding it here wires click-to-focus, Tab, and key dispatch. Same `compose_ready` the render reads — one definition, so the walk and the paint can never disagree again.
            let compose_ready = self.compose_ready();
            if compose_ready {
                if let Some(tb) = self.message_textbox.as_mut() {
                    f(tb);
                }
                if let Some(btn) = self.message_send_btn.as_mut() {
                    f(btn);
                }
                if self.compose_link_available() {
                    if let Some(btn) = self.compose_link_btn.as_mut() {
                        f(btn);
                    }
                }
                if let Some(btn) = self.compose_attach_btn.as_mut() {
                    f(btn);
                }
            }
        }
        // The title box sits on the Manage page of any conversation that carries a shared title (a roster-backed one until the pair conversations gain rosters, docs/conversations.md Phase 2).
        if matches!(self.state, AppState::ConversationPanel(crate::ui::state::ConversationPage::Manage)) && self.active_molecule().is_some() {
            if let Some(tb) = self.molecule_title_textbox.as_mut() {
                f(tb);
            }
        }
        if let AppState::Settings(page) = self.state {
            // Only the stateful widgets on the SELECTED page enter the walk (dispatch + tab + hover + dropdown-popup). Immediate-mode action pills and the nav rail aren't Widgets — they're hit-stamped and handled directly in the Pressed arm.
            match page {
                SettingsPage::Appearance => {
                    if let Some(dd) = self.settings_theme_dropdown.as_mut() {
                        f(dd);
                        dd.visit_rows(f);
                    }
                    if let Some(sl) = self.settings_zoom_slider.as_mut() {
                        f(sl);
                    }
                }
                SettingsPage::Recovery => {
                    if let Some(cb) = self.settings_custodian_check.as_mut() {
                        f(cb);
                    }
                }
                SettingsPage::Security => {
                    // Load-on-startup rides Security now (Nick 2026-09-03 — it belongs beside the auto-attest arm it enables).
                    if let Some(cb) = self.settings_background_check.as_mut() {
                        f(cb);
                    }
                    // An unbind or a shred asked shows its handle box.
                    if self.security_box_open() {
                        if let Some(tb) = self.release_confirm_tb.as_mut() {
                            f(tb);
                        }
                    }
                    // Confirm state shows the handle box; normal state shows the checkbox — only one is live.
                    if self.unattended_confirm.is_some() {
                        if let Some(tb) = self.unattended_confirm_tb.as_mut() {
                            f(tb);
                        }
                    } else if let Some(cb) = self.settings_unattended_check.as_mut() {
                        f(cb);
                    }
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    if let Some(cb) = self.settings_lifeline_check.as_mut() {
                        f(cb);
                    }
                }
                SettingsPage::Notifications => {
                    if let Some(cb) = self.settings_chime_check.as_mut() {
                        f(cb);
                    }
                    if let Some(cb) = self.settings_vibrate_msg_check.as_mut() {
                        f(cb);
                    }
                    if let Some(cb) = self.settings_history_check.as_mut() {
                        f(cb);
                    }
                    // presence COMMENTED OUT (Nick 2026-09-01) — restore alongside the render + layout rows.
                }
                // The wave toggles moved home to the Wave page (Nick 2026-09-16).
                SettingsPage::Wave => {
                    if let Some(cb) = self.settings_ring_wave_check.as_mut() {
                        f(cb);
                    }
                    if let Some(cb) = self.settings_vibrate_wave_check.as_mut() {
                        f(cb);
                    }
                    if let Some(cb) = self.settings_wave_hold_check.as_mut() {
                        f(cb);
                    }
                    if let Some(cb) = self.settings_voice_dsp_check.as_mut() {
                        f(cb);
                    }
                    if let Some(cb) = self.settings_in_call_check.as_mut() {
                        f(cb);
                    }
                }
                SettingsPage::Beam => {
                    if let Some(cb) = self.settings_beam_save_check.as_mut() {
                        f(cb);
                    }
                }
                SettingsPage::Ideas => {
                    if let Some(cb) = self.settings_ideas_ticker_check.as_mut() {
                        f(cb);
                    }
                    if let Some(tb) = self.ideas_textbox.as_mut() {
                        f(tb);
                    }
                }
                SettingsPage::Updates => {
                    if let Some(cb) = self.settings_autoupdate_check.as_mut() {
                        f(cb);
                    }
                }
                SettingsPage::Fleet => {
                    if let Some((_, tb)) = self.fleet_rename.as_mut() {
                        f(tb);
                    }
                }
                SettingsPage::Octopus => {
                    if let Some(tb) = self.octopus_search_textbox.as_mut() {
                        f(tb);
                    }
                }
                SettingsPage::Vault => {
                    for sl in self.keep_sliders.iter_mut() {
                        f(sl);
                    }
                }
                SettingsPage::Diagnostics => {
                    if let Some(tb) = self.settings_note_textbox.as_mut() {
                        f(tb);
                    }
                    if let Some(cb) = self.settings_hardlogs_check.as_mut() {
                        f(cb);
                    }
                }
                SettingsPage::You => {
                    for pf in self.you_fields.iter_mut() {
                        f(&mut pf.tb);
                        if let Some(tag) = pf.tag_tb.as_mut() {
                            f(tag);
                        }
                        if let Some(cb) = pf.share_cb.as_mut() {
                            f(cb);
                        }
                    }
                    if let Some(tb) = self.you_add_textbox.as_mut() {
                        f(tb);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Convert a [`PixelRect`] to the centre+dimensions float quadruple fluor widgets expect. Pure geometric translation — no clamping, no rounding tricks; pixel ints flow straight into `Coord` (= `f32`).
fn rect_center_dims(r: PixelRect) -> (Coord, Coord, Coord, Coord) {
    let w = (r.x1 - r.x0) as Coord;
    let h = (r.y1 - r.y0) as Coord;
    let cx = r.x0 as Coord + w * 0.5;
    let cy = r.y0 as Coord + h * 0.5;
    (cx, cy, w, h)
}

/// Bounding box of a [`Button`]'s pill rect in pixel coords, returned as `(x0, y0, x1, y1)`. Used by the overlay re-stamp pass for the contacts-page plus button — see the `render` flow where the button paints topmost but its hit stamp gets clobbered by the textbox painting under it.

/// True if `ip` is a private / non-routable address that must NOT be stored as a contact's public (`ip`) address — it belongs in `local_ip` instead. Covers IPv4 RFC1918 (10/8, 172.16/12, 192.168/16), link-local (169.254/16), loopback; IPv6 loopback, link-local (fe80::/10), unique-local (fc00::/7); and IPv4-mapped IPv6 (`::ffff:a.b.c.d`) by unwrapping to the embedded v4 (the ping/pong path reports LAN sources in exactly this mapped form, e.g. `::ffff:a.b.c.d`).
fn is_private_addr(ip: &std::net::IpAddr) -> bool {
    crate::types::contact::is_private_ip(ip)
}

/// Damage pieces as at most `max` disjoint rects covering them all: overlapping pieces become their bounding box, and while there are too many, the two whose box adds the least area merge (a host clears, draws and converts each rect, so a pixel in two would be done twice).
pub(crate) fn disjoint_rects(mut v: Vec<PixelRect>, max: usize) -> Vec<PixelRect> {
    v.retain(|r| !r.is_empty());
    let meets = |a: &PixelRect, b: &PixelRect| a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1;
    let area = |r: &PixelRect| r.width() * r.height();
    loop {
        let pair = (0..v.len()).flat_map(|i| (i + 1..v.len()).map(move |j| (i, j))).find(|&(i, j)| meets(&v[i], &v[j]));
        // Reached only with no two meeting: disjoint rects lie inside their box, so its area is at least theirs together and the cost below never wraps.
        let pair = pair.or_else(|| {
            (v.len() > max)
                .then(|| (0..v.len()).flat_map(|i| (i + 1..v.len()).map(move |j| (i, j))).min_by_key(|&(i, j)| area(&v[i].union(v[j])) - area(&v[i]) - area(&v[j])))
                .flatten()
        });
        let Some((i, j)) = pair else { return v };
        v[i] = v[i].union(v[j]);
        v.swap_remove(j);
    }
}

#[cfg(test)]
mod redraw_ask_tests {
    use super::*;

    /// An ask names the line it was made on: directly, thru a `#[track_caller]` wrapper (as `mark_dirty` passes it on), and thru a macro (the status drain's `changed!()`), so the idle whole-frame log names the code, never an empty list.
    #[test]
    fn an_ask_names_its_own_line() {
        let (direct, at) = (RedrawAsk::here(), line!());
        assert_eq!((direct.file, direct.line), ("photon_app.rs", at));
        #[track_caller]
        fn wrapper() -> RedrawAsk {
            RedrawAsk::here()
        }
        let (wrapped, at) = (wrapper(), line!());
        assert_eq!(wrapped.line, at);
        macro_rules! ask {
            () => {
                RedrawAsk::here()
            };
        }
        let (via, at) = (ask!(), line!());
        assert_eq!(via.line, at);
        assert_eq!(format!("{via:?}"), format!("photon_app.rs:{at}"));
        let (mut why, mut frame) = (Vec::new(), Vec::new());
        via.note(&mut why, &mut frame);
        via.note(&mut why, &mut frame);
        assert_eq!((why.len(), frame.len()), (1, 1), "one line, one ask");
    }
}

#[cfg(test)]
mod disjoint_rects_tests {
    use super::*;

    /// The pieces come out disjoint, at most `max`, covering every piece; a band and a far overlay stay apart.
    #[test]
    fn pieces_merge_to_disjoint_rects_that_cover_them() {
        let band = PixelRect::new(0, 2900, 1344, 2992);
        let orb = PixelRect::new(40, 140, 200, 300);
        let orb_moved = PixelRect::new(40, 120, 200, 280);
        let bands = PixelRect::new(0, 2800, 1344, 2900);
        let caret = PixelRect::new(600, 1000, 604, 1040);
        assert_eq!(disjoint_rects(vec![band, orb], 4), vec![band, orb]);
        let pieces = vec![band, orb, orb_moved, bands, caret, PixelRect::empty()];
        for max in [1, 2, 4] {
            let out = disjoint_rects(pieces.clone(), max);
            assert!(out.len() <= max, "{max}: {out:?}");
            for (i, a) in out.iter().enumerate() {
                for b in &out[i + 1..] {
                    assert!(!(a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1), "{a:?} meets {b:?}");
                }
            }
            for p in pieces.iter().filter(|p| !p.is_empty()) {
                assert!(out.iter().any(|r| r.x0 <= p.x0 && r.y0 <= p.y0 && r.x1 >= p.x1 && r.y1 >= p.y1), "{p:?} not covered by {out:?}");
            }
        }
    }
}

/// Photon's own hit claims go FRONT TO BACK, as the pixels do (AGENT.md, "Compositing: Front to Back"; fluor `paint::claim_hit`): a thing claims a pixel only where it shows, so never where something in front has already painted the pixel opaque (the under-blend's early-out skips it, and so does the hit work: Nick 2026-10-01, "if we never painted that pixel because something was there, skip the hit map"), and never where something in front already claimed it.
/// The opacity is read BEFORE the thing paints (its own paint would make the pixel opaque), so each call sits right ahead of the paint it claims for, at that paint's place in the frame.
/// A widget claims where its paint raised the α (fluor `paint::Shown`); these claim a TAP TARGET instead, a rect or a disc the thing holds whether or not its paint covers every pixel of it (a text row: the gaps between its glyphs and the padding round them are the row too).
/// WHY/PROOF that a rect is wanted at each call: a label claimed by its glyphs alone would take a tap only on their strokes; every call site states its own case (`WHY/PROOF (a rect, not the paint)`).
/// Nothing behind an opaque pixel claims, so the rect never reaches thru a front surface; it reaches only past the thing's own pixels, into space nothing in front of it showed on.
/// Until 2026-11-17 these overwrote any id already there, and a blind `restamp_hit_rect` beside them let a later stamp take a pixel from whatever was in front of it.
fn claim_hit_rect_under(
    hit_map: &mut [HitId],
    pixels: &[Px],
    buf_w: usize,
    buf_h: usize,
    x0: isize,
    y0: isize,
    x1: isize,
    y1: isize,
    hit_id: HitId,
) {
    let xs = x0.max(0) as usize; // WHY/PROOF: a rect that starts offscreen (negative isize) — the usize cast would wrap
    let ys = y0.max(0) as usize;
    let xe = (x1.max(0) as usize).min(buf_w);
    let ye = (y1.max(0) as usize).min(buf_h);
    for y in ys..ye {
        let row_base = y * buf_w;
        for x in xs..xe {
            let i = row_base + x;
            if pixels[i] < Px::OPAQUE {
                paint::claim_hit(&mut hit_map[i], hit_id);
            }
        }
    }
}

/// The circle twin of [`claim_hit_rect_under`]: every pixel whose centre is inside the circle, that nothing in front painted opaque or claimed.
fn claim_hit_circle_under(
    hit_map: &mut [HitId],
    pixels: &[Px],
    buf_w: usize,
    buf_h: usize,
    cx: f32,
    cy: f32,
    radius: f32,
    hit_id: HitId,
) {
    if radius <= 0.0 || buf_w == 0 || buf_h == 0 {
        return;
    }
    let r2 = radius * radius;
    let x_min = ((cx - radius) as usize).min(buf_w);
    let x_max = ((cx + radius + 1.0) as usize).min(buf_w);
    let y_min = ((cy - radius) as usize).min(buf_h);
    let y_max = ((cy + radius + 1.0) as usize).min(buf_h);
    for y in y_min..y_max {
        let dy = (y as f32 + 0.5) - cy;
        let dy2 = dy * dy;
        let row_base = y * buf_w;
        for x in x_min..x_max {
            let dx = (x as f32 + 0.5) - cx;
            let i = row_base + x;
            if dx * dx + dy2 <= r2 && pixels[i] < Px::OPAQUE {
                paint::claim_hit(&mut hit_map[i], hit_id);
            }
        }
    }
}

/// [`claim_hit_rect_under`] split in two, for a thing whose own widgets are in front of its tap rect but claim after the rect's place in the code: the opacity in front is read here, before the thing paints, and the rect claims behind its widgets with [`Self::claim_behind`] once they have claimed.
/// The one user is the selected message row: its band is the row's backdrop tap target, and its strip's pills, painted inside the band further down the row's walk, are in front of it.
pub(super) struct FrontOpaque {
    xs: usize,
    ys: usize,
    xe: usize,
    ye: usize,
    opaque: Vec<bool>,
}

impl FrontOpaque {
    /// Which pixels of the rect something in front has already painted opaque.
    pub(super) fn take(pixels: &[Px], buf_w: usize, buf_h: usize, x0: isize, y0: isize, x1: isize, y1: isize) -> Self {
        let xs = x0.max(0) as usize; // WHY/PROOF: as in claim_hit_rect_under, a rect that starts offscreen would wrap the usize cast
        let ys = y0.max(0) as usize;
        let xe = (x1.max(0) as usize).min(buf_w);
        let ye = (y1.max(0) as usize).min(buf_h);
        let mut opaque = Vec::new();
        for y in ys..ye {
            for x in xs..xe {
                opaque.push(pixels[y * buf_w + x] >= Px::OPAQUE);
            }
        }
        Self { xs, ys, xe, ye, opaque }
    }

    /// Claim `hit_id` over the rect wherever nothing in front was opaque when [`Self::take`] read it; a pixel claimed since (the thing's own widgets, or anything in front) stays theirs.
    pub(super) fn claim_behind(&self, hit_map: &mut [HitId], buf_w: usize, hit_id: HitId) {
        let mut k = 0;
        for y in self.ys..self.ye {
            for x in self.xs..self.xe {
                if !self.opaque[k] {
                    paint::claim_hit(&mut hit_map[y * buf_w + x], hit_id);
                }
                k += 1;
            }
        }
    }
}

/// Draw one left-aligned settings text line vertically centred in `row`, indented a little from the row's left edge. Used for page titles, field labels, and placeholder read-outs on the settings stub.
/// Row count each settings page body lays out (must match the `split_v([1.0; N])` in that page's render arm). Drives the content-scroll extent clamp. Keep in sync when a page gains/loses rows.
/// Per-channel manifest-check state for the Updates page (one each for release + dev). Drives the button label + colour.
#[derive(Clone)]
enum ChannelCheck {
    /// Not checked this page-visit yet.
    Idle,
    /// Manifest fetch in flight.
    Checking,
    /// Fetched: the row for our platform (`None` = manifest carries no build for us).
    Ready(Option<crate::network::updates::ManifestRow>),
    /// Fetch/verify failed (reason is logged at the point it's set).
    Failed,
}

/// Off-thread self-update results (docs/updates.md), drained in tick.
enum UpdateEvent {
    /// A manifest check finished: our platform's row (None = manifest has no row for us) or the error.
    Checked(
        crate::network::updates::Channel,
        Result<Option<crate::network::updates::ManifestRow>, String>,
    ),
    /// The published release notes arrived (fetched beside the release manifest check) — the Updates page reads the offered release's section out of them.
    Notes(String),
    /// The AUTOMATIC release-channel check finished: the signed manifest's creation stamp (the window's `t`) + our platform's row. Errors land as a log line in the worker, not here — the cadence just retries later.
    AutoChecked(i64, Option<crate::network::updates::ManifestRow>),
    /// Download progress for the in-flight apply: (bytes done, total bytes; total 0 = length unknown). Throttled to whole-percent changes by the sender.
    Progress(u64, u64),
    /// Desktop: the binary swap completed and verified — re-exec into this path.
    #[cfg(not(target_os = "android"))]
    Applied(std::path::PathBuf),
    /// Android: the APK downloaded + hash-verified — hand to the system installer.
    #[cfg(target_os = "android")]
    ApkReady(String),
    /// A download/verify/apply step failed; the running version is untouched.
    ApplyFailed(String),
    /// A release manifest was verified off the UI thread (network/peer_release.rs): its hash, who handed it (None = our own poll), and the verified manifest or why it was refused.
    ReleaseChecked {
        hash: [u8; 32],
        from: Option<[u8; 32]>,
        result: Result<crate::network::peer_release::HeldRelease, String>,
    },
}

/// Rubber-band wheel step: full-strength inside `[0, hi]`, asymptotically resisted past either end — the overshoot can never exceed `reach`, and `tick()` eases it back once input stops. The resistance factor `(reach/(reach+over))²` is 1 at the boundary (C¹ join with in-range scrolling — the hard clamp this replaces was a C⁰ kink, banned by the GUI-continuity rule) and falls smoothly toward 0, integrating to a `reach·over/(reach+over)` saturation. `hi = f32::INFINITY` rubber-bands only the 0 end (conversation history).
fn rubber_step(cur: f32, step: f32, hi: f32, reach: f32) -> f32 {
    let over = if cur < 0.0 {
        -cur
    } else if cur > hi {
        cur - hi
    } else {
        0.0
    };
    let f = (reach / (reach + over)) * (reach / (reach + over));
    cur + step * f
}

fn settings_page_rows(page: SettingsPage) -> usize {
    match page {
        SettingsPage::You => 7,
        SettingsPage::Diagnostics => 10,
        SettingsPage::Security => 15,
        // Conversations: the explainer (six paragraphs, each ≈2 wrapped lines at 0.8) + the policy pills + the group list (sized live in the render; this is the natural floor).
        SettingsPage::Conversations => 22,
        _ => 8,
    }
}

/// The rows a group's picture takes at the top of its Manage page, after the heading: five for the avatar block, one for the drop hint under it, one for Remove.
const MANAGE_FACE_ROWS: usize = 7;

/// Natural row count per conversation-panel page — the scroll-extent input, mirroring [`settings_page_rows`], one budget for every conversation at any size (docs/conversations.md Phase 1).
/// Bonds = heading + note + one row per member, invite and friend + one spare; a Person page's first rows are consumed by the avatar block (drawn at row height ×N, not text). The render arm calls the same function, so the drawn rows and the scroll extent can never disagree.
fn conversation_page_rows(page: crate::ui::state::ConversationPage, bond_rows: usize, group: bool) -> usize {
    use crate::ui::state::ConversationPage;
    match page {
        ConversationPage::Bonds => 3 + bond_rows,
        ConversationPage::Stats => 9,
        // A group's Manage page opens with its picture (group_avatar.rs): the block, the hint under it, and Remove.
        ConversationPage::Manage if group => 9 + MANAGE_FACE_ROWS,
        ConversationPage::Manage => 9,
        ConversationPage::Person(_) => 20,
    }
}

/// Snapshot of one fleet sibling's presence for §4.2 parking decisions: (device pubkey, is_online, presence_probed).
type SiblingPresence = ([u8; 32], bool, bool);

/// Collect every sibling's presence snapshot — taken BEFORE a mutable walk over `self.core.contacts` so [`ceremony_parked_by`] can be consulted mid-loop without a second borrow.
fn sibling_presence_snapshot(contacts: &[crate::types::Contact]) -> Vec<SiblingPresence> {
    contacts
        .iter()
        .filter(|c| c.is_sibling)
        .filter_map(|c| c.device_key().map(|k| (k, c.is_online, c.presence_probed)))
        .collect()
}

impl PhotonApp {
    /// OUR identity handle proof, session-first: a sticky-broadcast resume can reach Ready with HandleQuery's worker-populated `last_handle_proof` still unset, and every fleet-plane gate that read only the cache sat silently dead for the whole session — no fstate pull, no roster push, no fleet-key sync, so §4.2 ownership never converged between siblings (a resumed phone, 36 minutes, 2026-08-04). Signed in ⇒ session ⇒ handle_proof; the cache covers the pre-session attest window.
    /// With PhotonKeys handed in (ferros) the proof is theirs: there is no session.
    fn our_handle_proof(&self) -> Option<[u8; 32]> {
        self.core.photon_keys.as_ref().map(|k| k.handle_proof).or_else(|| self.core.session.as_ref().map(|s| s.handle_proof)).or_else(|| {
            self.core.handle_query
                .as_ref()
                .and_then(|hq| hq.get_handle_proof())
        })
    }

    /// The root the messenger's own records derive from (PHOTON.md groups 2, 3, 4 and 6): PhotonKeys' when handed in, else the session's identity seed, the same bytes the desktop and Android have always used.
    pub(super) fn messenger_root(&self) -> Option<[u8; 32]> {
        match &self.core.photon_keys {
            Some(k) => Some(k.messenger_root()),
            None => self.core.session.as_ref().map(|s| s.identity_seed),
        }
    }

    /// OUR party id as a friend pins it (PHOTON.md group 0, M2: the pinned identity key stays the identifier): PhotonKeys' identity key when handed in, else Ed25519 of the session's seed, which is the same key, cached since the derivation is a scalar multiply.
    pub(super) fn own_party_id(&self) -> Option<[u8; 32]> {
        if let Some(k) = &self.core.photon_keys {
            return Some(k.identity_pub);
        }
        self.core.session.as_ref().map(|s| {
            if let Some((seed, pid)) = self.identity_pid_cache.get() {
                if seed == s.identity_seed {
                    return pid;
                }
            }
            let pid = crate::crypto::clutch::identity_party_id(&s.identity_seed);
            self.identity_pid_cache.set(Some((s.identity_seed, pid)));
            pid
        })
    }
}

/// The relay list a send toward this contact should carry, judged by whether the DIRECT path can actually be trusted right now. The old idiom — relay only when `validated_path.is_none()` — treated any Some() as "direct works", but a validated path is HELD state: a phone that left the LAN it validated on still holds the house's address, and suppressing the relay on that stale Some() black-holed every frame (a phone on cellular still aiming at the peer's home LAN, the weave probe undelivered, the ceremony stuck "testing the secure channel", 2026-08-03). A validated path earns relay-suppression only when it is NOT a foreign-LAN leftover; anything less rides the pipe too — the relay is cheap and the receiver dedups.
fn relay_unless_direct_trusted(
    c: &crate::types::Contact,
    our_lan_v4: Option<std::net::Ipv4Addr>,
) -> Vec<[u8; 32]> {
    use crate::network::traverse::gather::is_foreign_peer_lan;
    // A held path earns the relay's place only once a message the peer confirmed has crossed it (`direct_confirmed`): a probe answer alone held the relay off while every photon went to an address nothing read (Brittany 2026-11-12, 25 minutes late).
    // Direct stays first either way; until the confirmation lands the relay copy rides beside it.
    let canon = crate::network::udp::canon_socketaddr;
    let direct_trusted = c.validated_path.map_or(false, |(a, _)| {
        !is_foreign_peer_lan(&a, our_lan_v4) && c.direct_confirmed.is_some_and(|d| canon(d) == canon(a))
    });
    if direct_trusted {
        Vec::new()
    } else {
        c.relay_device_list()
    }
}

/// True when a delivery ACK that arrived from `ack_src` proves the validated `path` carries messages: it came direct (never the relay sentinel) and from that very address.
fn direct_ack_confirms(path: std::net::SocketAddr, ack_src: std::net::SocketAddr) -> bool {
    let canon = crate::network::udp::canon_socketaddr;
    !crate::network::traverse::gather::is_bogus_addr(&ack_src) && canon(path) == canon(ack_src)
}

/// The conversation a contact row stands for, found by participant-set id. A FREE function on the conversations slice, not a `&self` method, so render scopes holding a `&mut chrome` field borrow can still resolve it thru disjoint field paths.
fn dm_conversation<'a>(
    conversations: &'a [crate::types::Conversation],
    us: &[u8; 32],
    c: &crate::types::Contact,
) -> Option<&'a crate::types::Conversation> {
    let id = c.conversation(us).id();
    conversations.iter().find(|v| v.id() == id)
}

/// §4.2: true when this FRIEND contact's ceremony belongs to another fleet device and this device must not run — or keep alive — a round toward it. Encodes the takeover-hardening rules:
/// - sibling contacts are never parked (sibling weaves are per-device-pair by design);
/// - unclaimed or self-owned → not parked (the winner proceeds; claim-on-pickup handles None);
/// - `owner_woven` → ALWAYS parked — never re-clutch a completed friendship: the chain lives on the owner, and a takeover would clobber the friend's chain (the live-diagnosed fork);
/// - owner sibling present → parked (its ceremony is the fleet's);
/// - owner sibling NOT YET PROBED this session → parked (boot race: every sibling starts is_online=false before the first sweep, which made a freshly-booted device "take over" from a live owner);
/// - owner probed-offline, or owner device unknown (revoked) → NOT parked — takeover-eligible.
fn ceremony_parked_by(
    c: &crate::types::Contact,
    our_device: Option<[u8; 32]>,
    siblings: &[SiblingPresence],
) -> bool {
    if c.is_sibling {
        return false;
    }
    let Some(owner) = c.ceremony_owner else {
        return false;
    };
    if Some(owner) == our_device {
        return false;
    }
    if c.owner_woven {
        return true;
    }
    match siblings.iter().find(|(pk, _, _)| *pk == owner) {
        Some((_, online, probed)) => *online || !*probed,
        None => false,
    }
}

/// The status line for a friend's ceremony, fleet-aware: if ANOTHER of our devices owns the ceremony (§4.2 claim), say so — "weaving on <device>…" / "secured on <device>" — instead of showing our own deliberately-parked round. Falls thru to the contact's own step detail otherwise. Free function (not a method) so render arms can call it while `chrome` holds the &mut self borrow.
fn contact_status_line(
    c: &crate::types::Contact,
    our_device: Option<[u8; 32]>,
    identity_seed: Option<&[u8; 32]>,
    has_siblings: bool,
    fs: Option<&crate::storage::fleet_settings::FleetSettings>,
) -> String {
    if c.clutch_proof_gave_up {
        return tr(Msg::DifferentIdentity).into_owned();
    }
    if !c.is_sibling && !c.chain_woven && has_siblings {
        // has_siblings gates the whole elsewhere-branch: a fleet of ONE can never truthfully be "secured on another of your devices" — Emma's ghost (2026-09-08) was a stale/foreign owner claim rendering a phantom voca name on a single-device fleet. With no siblings the claim is impossible by construction, so fall thru to the contact's own honest step detail (the census owner-fp line names the ghost bytes for diagnosis).
        match c.ceremony_owner {
            Some(owner) if Some(owner) != our_device => {
                // The owner's RENAMED machine name (fleet settings `fleet.name.<pk>`), falling back to the generated default inside machine_name — the same resolver every other surface uses. This was the one site calling device_name_default directly, so "securing on …" named the device by its factory name and never the one the owner set (Nick 2026-09-18).
                let name = identity_seed
                    .map(|seed| machine_name(&owner, seed, fs))
                    .unwrap_or_else(|| tr(Msg::AnotherDevice).into_owned());
                return if c.owner_woven {
                    tr(Msg::SecuredOn(&name)).into_owned()
                } else {
                    tr(Msg::SecuringOn(&name)).into_owned()
                };
            }
            // A sibling's roster says the friendship is woven but no owner claim survived (pre-§4.2 ceremony) — still HONEST: it is secured elsewhere, not "weaving" here. The owner backfill in seal_chain_if_ready names the device once the owner pushes a fresh roster.
            None if c.owner_woven => {
                return tr(Msg::SecuredElsewhere).into_owned();
            }
            _ => {}
        }
    }
    // THE CONSENT GATE, shown honestly (Nick 2026-10-01, "stuck on clutch: 0/12 making keys"): nothing is being made while our add awaits theirs — the keygen queue holds until their knock or offer.
    if !c.is_sibling && !c.chain_woven && !c.consent_mutual && c.clutch_our_keypairs.is_none() && c.clutch_state != crate::types::ClutchState::Complete {
        return tr(Msg::ClutchWaitingTheirAdd).into_owned();
    }
    c.clutch_status_detail()
}

/// One connectivity classification for ANY counterparty device row — the ring and the path dot both map from this, and the self row folds it over the fleet siblings (same rule, different counterparty set — self and bob are both people).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ConnTier {
    Lan,
    /// Wi-Fi Direct group path (192.168.49/24) — radio-direct with no infrastructure at all; outranks even LAN in the display because it means the phones are talking to each other, not to a router.
    Wfd,
    Wan,
    Relay,
    Offline,
}

/// The tier of one contact row's live connectivity. A LIVE validated direct path is authoritative and wins over reached_via_relay — that flag tracks how the LAST frame happened to arrive, and a peer reachable BOTH ways (good direct path + the relay pipe still delivering redundant copies) flips it every cycle (the amber/green flicker). validated_path is held state with a TTL, so it doesn't flap; relay only colours the tier when there is genuinely no direct path.
pub(crate) fn contact_conn_tier(c: &crate::types::Contact) -> ConnTier {
    if !c.is_online {
        return ConnTier::Offline;
    }
    if let Some((addr, _)) = c.validated_path {
        // WFD subnet check IS address-shape-safe here (unlike the LAN verdict below): 192.168.49/24 is the P2P group's fixed subnet, carrier CGNAT never hands it out.
        if let std::net::IpAddr::V4(v4) = addr.ip() {
            if crate::network::traverse::gather::is_wfd_subnet(v4) {
                return ConnTier::Wfd;
            }
        }
        // The same-LAN verdict was judged ONCE at the validation edge (status.rs punch-ack arm: private AND on our own subnet / WFD group). Re-deriving from the address here called every RFC-private address "same room" — and carrier CGNAT hands cellular devices 10.x, so a Verizon-internal path to a peer hundreds of miles away rang cyan (field 2026-08-30). Private-but-foreign is a real direct path: WAN.
        return if c.validated_path_lan {
            ConnTier::Lan
        } else {
            ConnTier::Wan
        };
    }
    // Online with no proven direct path is RELAY-CLASS whatever the last pong's route flag says (field 2026-09-17: Jon's ring read green — "so it shouldn't be relay" — on a contact every frame of which rode the pipe; the flag's "don't override a direct verdict" guard had frozen it false after a CLUTCH-online edge, and the unproven state painted green). Green is a validated direct path or nothing; the punch that is "still in flight" turns it green the moment it lands.
    ConnTier::Relay
}

/// Presence-ring tier (user spec, VSF-authored in theme.rs): cyan = direct in the same room (LAN), green = direct across the WAN, amber = relay-only, grey = offline. LAN = the validated direct path is a private / link-local / ULA address; a same-site GLOBAL v6 path (e.g. two phones on one home /64) still reads green — refining that needs a same-prefix check against our own addresses, later.
pub(crate) fn ring_tier_colour(c: &crate::types::Contact, has_remote: bool) -> u32 {
    // Zero-remote rows must come thru row_ring_tier (the sibling fold); a direct fold with has_remote=false is the single-device degenerate answer.
    let tier = if has_remote {
        contact_conn_tier(c)
    } else {
        ConnTier::Lan
    };
    ring_colour_of(tier)
}

/// A row's HONEST ring tier over an explicit contacts slice — the free-fn form for render scopes where `chrome.as_mut()` pins self (contacts is a disjoint field). For a friend row the tier is the friend's own classification; for the self/notes row it is the best tier over the fleet SIBLINGS — same classifier, different counterparty set, so a dead sync partner shows grey instead of a hardcoded always-LAN lie. No siblings = single-device fleet = LAN.
pub(crate) fn row_ring_tier_in(
    contacts: &[crate::types::Contact],
    c: &crate::types::Contact,
    has_remote: bool,
) -> u32 {
    if has_remote {
        return ring_tier_colour(c, true);
    }
    match contacts
        .iter()
        .filter(|s| s.is_sibling && !s.locked_out)
        .map(contact_conn_tier)
        .min()
    {
        Some(t) => ring_colour_of(t),
        None => ring_tier_colour(c, false),
    }
}

/// A device's visible machine name: the human-assigned preferred name (`fleet.name.<pkhex>`, fleet-linked so a rename made anywhere shows everywhere) when set and non-empty, else the deterministic two-word default.
pub(crate) fn machine_name(
    pk: &[u8; 32],
    seed: &[u8; 32],
    fs: Option<&crate::storage::fleet_settings::FleetSettings>,
) -> String {
    if let Some(vsf::VsfType::x(s)) = fs.and_then(|f| f.effective(&format!("fleet.name.{}", hex::encode(pk)))) {
        if !s.trim().is_empty() {
            return s.clone();
        }
    }
    crate::network::fgtw::fleet::device_name_default(pk, seed)
}

/// The name a visual surface shows for a contact. A SIBLING is a machine: its (renameable) machine name — never "Pending…", the ceremony state is not a name (field 2026-09-04: the bridge header read Pending… forever). A friend stays display_name_or_pending; the gradient avatar carries their identity until the real name arrives.
pub(crate) fn contact_visible_name(
    c: &crate::types::Contact,
    seed: Option<&[u8; 32]>,
    fs: Option<&crate::storage::fleet_settings::FleetSettings>,
) -> String {
    if c.is_sibling {
        if let (Some(pk), Some(seed)) = (c.device_key(), seed) {
            return machine_name(&pk, seed, fs);
        }
    }
    c.display_name_or_pending()
}

/// Map wrapped display lines back to byte offsets in their source: each wrapped line is a CONTIGUOUS source slice, and between consecutive lines the wrap consumed only whitespace (one space per word-wrap, one newline per hard break, none inside a char-broken word). Returns None if the lines don't re-derive from the source (defensive: the caller then skips link projection, the text still draws).
pub(crate) fn line_source_starts(source: &str, lines: &[String]) -> Option<Vec<usize>> {
    let mut starts = Vec::with_capacity(lines.len());
    let mut c = 0usize;
    for line in lines {
        let mut guard = 0;
        while !source[c..].starts_with(line.as_str()) {
            let ch = source[c..].chars().next()?;
            if !ch.is_whitespace() {
                return None;
            }
            c += ch.len_utf8();
            guard += 1;
            if guard > 16 {
                return None;
            }
        }
        starts.push(c);
        c += line.len();
    }
    Some(starts)
}

/// THE PRESENCE RING'S THICKNESS (Nick 2026-09-11: "a thick stroke around the avatar with the network state"): a tenth of the radius, never under two pixels, plus one so the smallest avatars keep an annulus. Every ring site draws with this.
pub(crate) fn ring_thickness(avatar_r: f32) -> f32 {
    (avatar_r * 0.1).max(2.0) + 1.0
}

pub(crate) fn ring_colour_of(tier: ConnTier) -> u32 {
    match tier {
        ConnTier::Lan => *theme::RING_LAN_COLOUR,
        ConnTier::Wfd => *theme::RING_WFD_COLOUR,
        ConnTier::Wan => *theme::RING_ONLINE_COLOUR,
        ConnTier::Relay => *theme::RING_RELAY_COLOUR,
        ConnTier::Offline => *theme::RING_OFFLINE_COLOUR,
    }
}

/// The transport tier of a live path as a DOT colour: LAN green (same subnet — no NAT, nothing in the middle), WAN cyan (a punched or routable direct path across the internet), relay orange (no direct path — frames ride the seed's pipe). `None` for a device that isn't reachable at all, which renders no dot.
/// Same held-state rule the avatar ring uses: a live `validated_path` is authoritative and outranks `reached_via_relay`, because that flag tracks how the LAST frame happened to arrive and flaps every cycle for a peer reachable both ways.
/// The path tier AS DISPLAYED — the one resolution both the colour dot and the word read, so a green dot can never sit beside "Relay". Distinct from the raw `ConnTier` only in the WAN case, where an unvalidated path is honestly demoted to Relay rather than promising a direct route we haven't proven.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShownTier {
    Lan,
    Wfd,
    Wan,
    Relay,
    Offline,
}

pub(crate) fn path_tier_shown(c: &crate::types::Contact, has_remote: bool) -> ShownTier {
    let tier = if has_remote {
        contact_conn_tier(c)
    } else {
        ConnTier::Lan
    };
    match tier {
        ConnTier::Lan => ShownTier::Lan,
        ConnTier::Wfd => ShownTier::Wfd,
        // A validated path earns WAN; online with no proven direct path yet rides the relay — say so rather than promising a direct path we don't have.
        ConnTier::Wan if c.validated_path.is_some() => ShownTier::Wan,
        ConnTier::Wan => ShownTier::Relay,
        ConnTier::Relay => ShownTier::Relay,
        ConnTier::Offline => ShownTier::Offline,
    }
}

/// The tier's word, for screens that name the path instead of only colouring it (Nick 2026-09-08: "the online status should also say WAN/LAN/Direct/Relay rather than just the colour"). None when offline — there is no path to name.
pub(crate) fn tier_label(t: ShownTier) -> Option<std::borrow::Cow<'static, str>> {
    match t {
        ShownTier::Lan => Some(tr(Msg::TierLan)),
        ShownTier::Wfd => Some(tr(Msg::TierDirect)),
        ShownTier::Wan => Some(tr(Msg::TierWan)),
        ShownTier::Relay => Some(tr(Msg::TierRelay)),
        ShownTier::Offline => None,
    }
}

pub(crate) fn shown_tier_colour(t: ShownTier) -> Option<u32> {
    match t {
        ShownTier::Lan => Some(*theme::PATH_LAN_COLOUR),
        // One display language, ring and dot alike: WFD = the VSF primary blue.
        ShownTier::Wfd => Some(*theme::RING_WFD_COLOUR),
        ShownTier::Wan => Some(*theme::PATH_WAN_COLOUR),
        ShownTier::Relay => Some(*theme::PATH_RELAY_COLOUR),
        ShownTier::Offline => None,
    }
}

/// How many doublings a contact's presence cadence may take: 1 minute at level 0 up to roughly an hour. Beyond that a contact is effectively "checked hourly", which is the floor Nick asked for on battery grounds.
const PING_BACKOFF_MAX: u8 = 6;
/// The base cadence a contact is polled at when something is actively going on with them.
const PING_BASE: std::time::Duration = std::time::Duration::from_secs(60);

/// Is this contact due for a presence ping?
///
/// Backoff is PER CONTACT and doubles with each quiet round — 1, 2, 4 … up to ~an hour — so the friend you have not spoken to since March costs a request an hour, not one every twenty seconds. Anything that means "this contact matters right now" resets it to the floor: they spoke, we opened their conversation, we sent to them.
///
/// The one exception is a contact holding a VALIDATED direct path AND recent traffic: that path exists only because something keeps its NAT mapping warm, so letting it taper would drop us to the relay mid-conversation. A path with no recent traffic is allowed to lapse — holding every path open forever was the old global clamp, and it is what made the taper cosmetic.
/// `keep_warm`: this contact's path is worth a NAT keepalive (Nick 2026-11-07): a person in the open conversation, where a message is about to go, or one of our own devices. Everyone else tapers; their path is proven again when it is next used.
fn contact_ping_due(c: &crate::types::Contact, now: std::time::Instant, keep_warm: bool) -> bool {
    let Some(last) = c.last_pinged else {
        return true; // never pinged — always reach a contact at least once
    };
    // FLEET-FIRST probe acceleration: an UNPROBED sibling gates every friend keygen (spawn_next_pending_keygen), so its verdict must land in seconds — re-ping just past the 5s expiry so the 3 offline strikes accrue back-to-back (~18s to a dead-sibling verdict) instead of riding the 60s backoff (~2min). Ends at the verdict edge; the normal cadence owns the row from there.
    if c.is_sibling && !c.presence_probed {
        return now.duration_since(last) >= std::time::Duration::from_secs(6);
    }
    let recent_traffic = c
        .last_heard
        .is_some_and(|t| now.duration_since(t) < std::time::Duration::from_secs(120));
    // `recent_traffic` is the keepalive's own echo (pongs and punch answers stamp `last_heard`), so ungated it kept every path warm forever once it formed — 4,838 probe answers in six idle hours.
    if keep_warm && c.validated_path.is_some() && recent_traffic {
        return now.duration_since(last) >= VALIDATED_PATH_KEEPALIVE;
    }
    let interval = PING_BASE * (1u32 << c.ping_backoff.min(PING_BACKOFF_MAX));
    now.duration_since(last) >= crate::jitter_dur(interval)
}

/// An age as the page reads it: the DMS doubling count in dozenal mode, the largest whole unit (days, hours, minutes, seconds) in arabic. `osc` = oscillations ago; negative (a peer clock ahead of ours) reads as now.
fn ago_label(osc: i64) -> String {
    let osc = osc.max(0);
    if crate::dms_ui() {
        let dms = crate::dms_age(osc);
        return tr(Msg::AgoDms(&dms)).into_owned();
    }
    let secs = osc / crate::OSC_PER_SEC;
    tr(if secs >= 86400 {
        Msg::AgoDays((secs / 86400) as u32)
    } else if secs >= 3600 {
        Msg::AgoHours((secs / 3600) as u32)
    } else if secs >= 60 {
        Msg::AgoMinutes((secs / 60) as u32)
    } else {
        Msg::AgoSeconds(secs as u32)
    })
    .into_owned()
}

/// The oscillations until `ago_label` in arabic next reads differently, from an age of `osc`: the end of the largest whole unit it shows (a second, a minute, an hour or a day).
/// A conversation's live age wakes at this edge and draws then, and at no other time.
fn ago_label_next_osc(osc: i64) -> i64 {
    let osc = osc.max(0); // WHY/PROOF: a row stamped by a peer clock ahead of ours has a negative age, which ago_label reads as now; its negative remainder would put the edge past a whole unit, while held at 0 it wakes within a second and the reading says whether the words moved
    let secs = osc / crate::OSC_PER_SEC;
    let unit = if secs >= 86400 {
        86400
    } else if secs >= 3600 {
        3600
    } else if secs >= 60 {
        60
    } else {
        1
    } * crate::OSC_PER_SEC;
    unit - osc % unit
}

/// Bytes as something a person can read at a glance. Deliberately coarse — one decimal past a megabyte is noise on a figure that exists to answer "is there much in there?".
fn human_bytes(n: u64) -> String {
    if crate::dms_ui() {
        return crate::dms_size(n);
    }
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    if n >= MIB {
        // Digits ride fmt_num (base-aware) — the tenths split keeps the one-decimal precision without a float format string.
        let tenths = n * 10 / MIB;
        format!("{}.{} MiB", crate::fmt_num((tenths / 10) as u32), crate::fmt_num((tenths % 10) as u32))
    } else if n >= KIB {
        format!("{} KiB", crate::fmt_num((n / KIB) as u32))
    } else {
        format!("{} B", crate::fmt_num(n as u32))
    }
}

/// The About slab band offsets, in slab units (attest proportions, wave doubled to 12u per Nick's ruling): air 0..0.75, wave 0.75..12.75, wordmark 10.75..14.25 (overlapping the wave's bottom by 2u). ONE set of constants for the bg-pass bands AND the card's cursor advance — the "killswitch ready is higher than the Photon text" overlap (2026-09-02) was exactly these numbers living in two places and only one getting the wave-doubling edit.
pub(super) const ABOUT_SLAB_AIR: f32 = 0.75;
pub(super) const ABOUT_SLAB_WAVE_H: f32 = 12.0;
pub(super) const ABOUT_SLAB_LOGO_TOP: f32 = ABOUT_SLAB_AIR + ABOUT_SLAB_WAVE_H - 2.0;
pub(super) const ABOUT_SLAB_LOGO_H: f32 = 3.5;
pub(super) const ABOUT_SLAB_TOTAL: f32 = ABOUT_SLAB_LOGO_TOP + ABOUT_SLAB_LOGO_H;

/// The About slab geometry: the attest screen's composition shrunk UNIFORMLY by the pane/window width ratio — same shape, pane-sized, zoom-independent. Returns (unit_px, total_slab_h).
pub(super) fn about_slab(buf_w: usize, buf_h: usize, pane_w: f32) -> (f32, f32) {
    let unit = (buf_h as f32 / 22.75) * (pane_w / buf_w as f32).min(1.0);
    (unit, unit * ABOUT_SLAB_TOTAL)
}

fn settings_line(
    canvas: &mut Canvas,
    text: &mut fluor::text::TextRenderer,
    row: fluor::region::Region,
    s: &str,
    size: Coord,
    colour: u32,
    weight: u16,
) {
    // Fitted to its row (the owner, 2026-11-18: no line runs off the glass): the line and its 0.3-size inset either side held under the row's width, softly (safe_layout::soft_cap, C∞), so at 400% a long row shrinks into its slot; well inside the width it is `size`.
    let style = |sz: Coord| TextStyle::new(sz, colour).weight(weight).font("Oxanium");
    let fit = crate::ui::safe_layout::soft_cap(size, size * (row.w - size * 0.6) / text.measure_text(s, &style(size)));
    text.draw_text_left(canvas, s, row.x + size * 0.3, row.center_y(), &style(fit), None, None);
}

/// FLOW layout for settings pages (Nick 2026-09-02, "option 2"): a y-cursor every element advances by its own height — so EVERY text element wraps at the pane edge by construction, and the page's true height falls out of the final cursor (measured scroll extent, no hand-counted row estimates). The About card proved the pattern; this is it, named. Pages convert one at a time; toka-rendered documents later ride this same substrate.
pub(super) struct Flow {
    pub x: Coord,
    pub y: Coord,
    pub w: Coord,
    start_y: Coord,
}

impl Flow {
    /// Start a flow at the content inset, offset by the page scroll.
    pub(super) fn new(inset: fluor::region::Region, scroll: Coord) -> Self {
        Flow { x: inset.x, y: inset.y - scroll, w: inset.w, start_y: inset.y - scroll }
    }

    /// One line that WRAPS if it must (titles, statuses — anything). Advances by the drawn height.
    pub(super) fn line(
        &mut self,
        canvas: &mut Canvas,
        text: &mut fluor::text::TextRenderer,
        s: &str,
        size: Coord,
        colour: u32,
        weight: u16,
    ) {
        let region = fluor::region::Region::new(self.x, self.y, self.w, size * 1.6);
        let n = settings_prose(canvas, text, region, s, size, colour, weight);
        self.y += (n.max(1) as Coord) * size * 1.25 + size * 0.35; // design: an empty prose block still advances one line, so the next heading never overlaps it
    }

    /// The page's own name at its top: a [`line`], except under the title arc (ferros, a safe circle), where the arc above already names the page and the line would say it twice.
    pub(super) fn page_title(
        &mut self,
        canvas: &mut Canvas,
        text: &mut fluor::text::TextRenderer,
        s: &str,
        size: Coord,
        colour: u32,
        weight: u16,
    ) {
        if crate::ui::safe_circle().is_none() {
            self.line(canvas, text, s, size, colour, weight);
        }
    }

    /// A paragraph — same as [`line`] (everything wraps here); named for call-site intent.
    pub(super) fn prose(
        &mut self,
        canvas: &mut Canvas,
        text: &mut fluor::text::TextRenderer,
        s: &str,
        size: Coord,
        colour: u32,
        weight: u16,
    ) {
        self.line(canvas, text, s, size, colour, weight);
    }

    /// Vertical breathing room.
    pub(super) fn gap(&mut self, h: Coord) {
        self.y += h;
    }

    /// Claim a fixed-height band (pills, checkboxes, custom draws) and advance past it.
    pub(super) fn band(&mut self, h: Coord) -> fluor::region::Region {
        let r = fluor::region::Region::new(self.x, self.y, self.w, h);
        self.y += h;
        r
    }

    /// Total content height flowed so far — the MEASURED scroll extent input (content_h; caller subtracts the pane height).
    pub(super) fn used(&self) -> Coord {
        self.y - self.start_y
    }
}

/// Centred wrapped line (the About card, Nick 2026-09-02: stanza lines clipped at the pane edge when zoomed big — "they just dissa"). Each authored line stays its own stanza but WRAPS to as many centred rows as it needs at the current width/zoom; returns the advanced y. `step` is the per-row advance (the caller's rhythm).
#[allow(clippy::too_many_arguments)]
pub(super) fn centered_wrapped(
    canvas: &mut Canvas,
    text: &mut fluor::text::TextRenderer,
    cx: Coord,
    max_w: Coord,
    y: Coord,
    s: &str,
    style: &TextStyle,
    step: Coord,
    clip: Option<fluor::paint::Clip>,
) -> Coord {
    let lines = wrap_text_lines(text, s, style, max_w.max(8.0));
    let mut yy = y;
    for l in &lines {
        text.draw_text_center(canvas, l, cx, yy + step * 0.5, style, clip, None);
        yy += step;
    }
    yy
}

/// Flow-aware action pills (Nick 2026-09-02: "have button A and button B be on distinct lines if the width starts to clamp on the inside text"): each pill sizes to its MEASURED label at the natural font (matching draw_pill_immediate's h×0.5 + 1.6-em padding, so the fit-to-slot shrink never engages); pills lay side-by-side while the pane holds them and WRAP onto a fresh band when it can't — a label never squeezes. Returns nothing; the flow cursor ends past the last band.
#[allow(clippy::too_many_arguments)]
/// A Base-page SECTION: a centred heading, then '\n'-joined prose paragraphs, each wrapped to the card width. Returns the cursor below it. The page is a lesson of a dozen such sections, so the shape lives here once.
pub(super) fn base_section(
    canvas: &mut Canvas,
    text: &mut fluor::text::TextRenderer,
    cx: Coord,
    wrap_w: Coord,
    mut y: Coord,
    head: &str,
    prose: &str,
    head_style: &TextStyle,
    prose_style: &TextStyle,
    line_h: Coord,
    clip: Option<fluor::paint::Clip>,
) -> Coord {
    y += line_h * 0.4;
    text.draw_text_center(canvas, head, cx, y + line_h * 0.5, head_style, clip, None);
    y += line_h;
    for line in prose.lines() {
        y = centered_wrapped(canvas, text, cx, wrap_w, y, line, prose_style, line_h * 0.8, clip);
        y += line_h * 0.3;
    }
    y
}

/// A Base-page LADDER: one centred row per entry, pre-formatted by the caller ("value  spelled  reading"). Returns the cursor below it.
pub(super) fn base_rows(
    canvas: &mut Canvas,
    text: &mut fluor::text::TextRenderer,
    cx: Coord,
    mut y: Coord,
    rows: &[String],
    cell_style: &TextStyle,
    line_h: Coord,
    clip: Option<fluor::paint::Clip>,
) -> Coord {
    y += line_h * 0.3;
    for row in rows {
        text.draw_text_center(canvas, row, cx, y + line_h * 0.5, cell_style, clip, None);
        y += line_h * 0.9;
    }
    y
}

pub(super) fn flow_pills(
    flow: &mut Flow,
    canvas: &mut Canvas,
    text: &mut fluor::text::TextRenderer,
    hit_map: &mut [HitId],
    buf_w: usize,
    buf_h: usize,
    pressed_hit: HitId,
    size: Coord,
    pills: &[(&str, HitId, bool, Option<(u32, u32)>)],
    font: &'static str,
) {
    let pill_h = size * 2.0;
    let band_h = pill_h + size * 0.5;
    let gap = size * 0.8;
    let margin = size * 0.3;
    let font_size = size; // draw_pill_immediate uses rect.h × 0.5 = size — measure at the same size so widths agree
    let mut x = flow.x + margin;
    let right = flow.x + flow.w - margin;
    let mut band: Option<fluor::region::Region> = None;
    for (label, hit_id, enabled, fill) in pills {
        let style = TextStyle::new(font_size, 0).weight(500).font(font);
        let w = (text.measure_text(label, &style) + font_size * 1.6 + size * 0.4).min(right - flow.x - margin);
        if band.is_none() || x + w > right {
            let b = flow.band(band_h);
            x = flow.x + margin;
            band = Some(b);
        }
        let b = band.unwrap();
        let rect = fluor::region::Region::new(x, b.y + (b.h - pill_h) * 0.5, w, pill_h);
        draw_stub_pill_filled(canvas, text, hit_map, buf_w, buf_h, rect, label, *hit_id, pressed_hit, *enabled, *fill, font);
        x += w + gap;
    }
}

/// Word-wrapped settings prose (Nick 2026-09-02: settings text ran off the screen edge mid-word) — the conversation screen's greedy wrapper reused, drawn into `region` (usually several stacked rows). Lines stack at `size × 1.25` from the region's top; returns the line count so a caller can flow content below. Prose that outgrows the region is still drawn (the page scroll owns overflow) — never silently truncated.
fn settings_prose(
    canvas: &mut Canvas,
    text: &mut fluor::text::TextRenderer,
    region: fluor::region::Region,
    s: &str,
    size: Coord,
    colour: u32,
    weight: u16,
) -> usize {
    let style = TextStyle::new(size, colour).weight(weight).font("Oxanium");
    let max_w = (region.w - size * 0.6).max(size);
    let lines = wrap_text_lines(text, s, &style, max_w);
    let step = size * 1.25;
    let mut y = region.y + size * 0.9;
    for line in &lines {
        text.draw_text_left(canvas, line, region.x + size * 0.3, y, &style, None, None);
        y += step;
    }
    lines.len()
}

thread_local! {
    /// The hovered hit id for the CURRENT frame's immediate-mode action pills. Set once per render from `self.hover_hit` (see [`set_stub_hover`]) so [`draw_stub_pill_filled`] can tell fluor's pill renderer which pill is hovered WITHOUT threading `hover_hit` thru every wrapper and all ~30 call sites. UI thread only; a stale value between frames is harmless (the next render overwrites it before any pill draws).
    static STUB_HOVER_HIT: std::cell::Cell<HitId> = const { std::cell::Cell::new(HIT_NONE) };
}

/// Publish the frame's hovered hit id for the immediate-mode pills. Call once at the top of render, before any `draw_stub_pill*`.
pub(super) fn set_stub_hover(hit: HitId) {
    STUB_HOVER_HIT.with(|c| c.set(hit));
}


fn stub_hover() -> HitId {
    STUB_HOVER_HIT.with(|c| c.get())
}

/// Draw an inert stub action pill filling `rect`: a Button-family squircle (fill + two-tone raised edge) with a centred label, hit-stamped with `hit_id`. STUB only — clicks land in the settings dispatch range and log a line; nothing functional fires. Kept immediate-mode (not a persistent `Button`) because the panel has many one-off action pills and a stub doesn't need each to carry click-counter state. Rendering is delegated to [`fluor::widgets::Button::draw_pill_immediate`] — the SAME code a retained Button paints with, so pills and buttons are visually identical and hover/press come from fluor, not a hand-rolled tint.
fn draw_stub_pill(
    canvas: &mut Canvas,
    text: &mut fluor::text::TextRenderer,
    hit_map: &mut [HitId],
    buf_w: usize,
    buf_h: usize,
    rect: fluor::region::Region,
    label: &str,
    hit_id: HitId,
    pressed_hit: HitId,
) {
    draw_stub_pill_styled(
        canvas,
        text,
        hit_map,
        buf_w,
        buf_h,
        rect,
        label,
        hit_id,
        pressed_hit,
        true,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_stub_pill_styled(
    canvas: &mut Canvas,
    text: &mut fluor::text::TextRenderer,
    hit_map: &mut [HitId],
    buf_w: usize,
    buf_h: usize,
    rect: fluor::region::Region,
    label: &str,
    hit_id: HitId,
    pressed_hit: HitId,
    enabled: bool,
) {
    draw_stub_pill_filled(
        canvas,
        text,
        hit_map,
        buf_w,
        buf_h,
        rect,
        label,
        hit_id,
        pressed_hit,
        enabled,
        None,
        "Open Sans",
    );
}

/// [`draw_stub_pill_styled`] with an optional custom fill pair `(idle, held)` — the Security page's destructiveness ramp (green → yellow → orange → red). `None` = the standard BUTTON_FILL/HELD navy.
#[allow(clippy::too_many_arguments)]
fn draw_stub_pill_filled(
    canvas: &mut Canvas,
    text: &mut fluor::text::TextRenderer,
    hit_map: &mut [HitId],
    buf_w: usize,
    buf_h: usize,
    rect: fluor::region::Region,
    label: &str,
    hit_id: HitId,
    pressed_hit: HitId,
    enabled: bool,
    fill: Option<(u32, u32)>,
    label_font: &'static str,
) {
    // Rendering + fit-to-slot + hit stamp all live in fluor now (ONE pill renderer, shared with retained Buttons). Hover comes from the frame's `set_stub_hover` publish; press from `pressed_hit`; a disabled pill passes `None` for the hit map so it stamps nowhere (a dead tap dispatches to HIT_NONE). `label_font` is normally "Open Sans"; the version buttons pass "Oxanium" so the dozenal control-block glyphs resolve to its +glyphs face.
    let hovered = hit_id != HIT_NONE && stub_hover() == hit_id;
    let pressed = hit_id != HIT_NONE && hit_id == pressed_hit;
    fluor::widgets::Button::draw_pill_immediate(
        canvas,
        text,
        if enabled { Some(hit_map) } else { None },
        buf_w,
        buf_h,
        rect,
        label,
        label_font,
        hit_id,
        hovered,
        pressed,
        enabled,
        fill,
    );
}

/// A pill drawn only inside the rows `top .. bottom` (the conversation list's band): the frame's rows there are a canvas and a hit map of their own, so a pill straddling the list's top or bottom edge is cut at it, like the rows' text, instead of drawing over the name under the orb or the filter pill (ferros at 400%, 2026-11-18; the same on the desktop when a selected row scrolls under the header).
/// `top` and `bottom` are rows of the frame (`0 ≤ top ≤ bottom ≤ buf_h`, the list's own clip); the damage the pill makes goes back to the frame's at its own rows.
#[allow(clippy::too_many_arguments)]
fn draw_stub_pill_banded(
    canvas: &mut Canvas,
    text: &mut fluor::text::TextRenderer,
    hit_map: &mut [HitId],
    buf_w: usize,
    top: f32,
    bottom: f32,
    rect: fluor::region::Region,
    label: &str,
    hit_id: HitId,
    pressed_hit: HitId,
    enabled: bool,
    fill: Option<(u32, u32)>,
    label_font: &'static str,
) {
    let (t, b) = (top as usize, bottom as usize);
    // An empty band shows nothing (the list collapsed to its top): there is no row to draw in.
    if b == t {
        return;
    }
    let mut band_damage = fluor::canvas::Damage::new();
    {
        let mut band = Canvas::new(&mut canvas.pixels[t * buf_w..b * buf_w], buf_w, b - t, &mut band_damage);
        let shifted = fluor::region::Region::new(rect.x, rect.y - t as f32, rect.w, rect.h);
        draw_stub_pill_filled(&mut band, text, &mut hit_map[t * buf_w..b * buf_w], buf_w, b - t, shifted, label, hit_id, pressed_hit, enabled, fill, label_font);
    }
    if !band_damage.is_empty() {
        let r = band_damage.bbox();
        canvas.damage.add(fluor::canvas::PixelRect::new(r.x0, r.y0 + t, r.x1, r.y1 + t));
    }
}

#[cfg(test)]
mod compose_codec_tests {
    /// The reaction-recency settings blob: typed x/e6 pairs round-trip in order, and garbage decodes as empty rather than erroring (the strip falls back to defaults).
    #[test]
    fn react_recency_blob_round_trips_typed() {
        let stamps = vec![
            ("\u{1F44D}".to_string(), 9_000_000_000i64),
            ("Z".to_string(), 42),
        ];
        let blob = super::PhotonApp::encode_react_recent(&stamps);
        assert_eq!(super::PhotonApp::decode_react_recent(&blob), stamps);
        assert!(super::PhotonApp::decode_react_recent(b"not a field").is_empty());
    }
}

#[cfg(test)]
mod link_tests {
    /// line_source_starts maps wrapped lines back to contiguous source slices thru word wraps, hard breaks, and char-broken words — and refuses (None) when the lines don't derive from the source.
    #[test]
    fn line_starts_map_wrapped_lines() {
        let src = "one two three\nfour  five";
        let lines: Vec<String> = vec!["one two".into(), "three".into(), "four  five".into()];
        let starts = super::line_source_starts(src, &lines).expect("derives");
        assert_eq!(starts, vec![0, 8, 14]);
        for (st, l) in starts.iter().zip(&lines) {
            assert_eq!(&src[*st..*st + l.len()], l.as_str());
        }
        let broken: Vec<String> = vec!["abcd".into(), "efgh".into()];
        assert_eq!(super::line_source_starts("abcdefgh", &broken), Some(vec![0, 4]));
        assert_eq!(super::line_source_starts("mismatch entirely", &lines), None);
    }
}

#[cfg(test)]
mod about_line_tests {
    /// The fleet build line re-renders its version at the reader's base, and refuses to mangle anything it doesn't recognise.
    #[test]
    fn about_line_reformats_only_the_version() {
        let out = super::about_line_display("v0.69.1 \u{00b7} 61040fe53ad8 \u{00b7} linux x86_64");
        assert!(out.ends_with("\u{00b7} 61040fe53ad8 \u{00b7} linux x86_64"), "{out}");
        assert!(out.starts_with('v'), "{out}");
        for raw in ["", "no-version-here", "v1.2 \u{00b7} short", "vX.Y.Z \u{00b7} a \u{00b7} b c"] {
            assert_eq!(super::about_line_display(raw), raw);
        }
    }
}

#[cfg(test)]
mod relay_trust_tests {
    use crate::types::{Contact, DevicePubkey, HandleText};

    /// A probe answer alone never stands the relay down: only a delivery ACK that came back direct from the validated path's own address does, and a new path starts unconfirmed again (Brittany 2026-11-12, a photon sent to an address nothing read for 25 minutes).
    #[test]
    fn the_relay_stands_down_only_for_a_path_a_confirmed_photon_crossed() {
        let dev = [9u8; 32];
        let mut c = Contact::new(HandleText::new("friend"), [0x33; 32], DevicePubkey::from_bytes(dev));
        let probed: std::net::SocketAddr = "[2600:1012:b379::1]:4383".parse().unwrap();
        let other: std::net::SocketAddr = "[2600:100e:10d8::1]:4383".parse().unwrap();
        c.validated_path = Some((probed, std::time::Instant::now()));
        assert_eq!(super::relay_unless_direct_trusted(&c, None), vec![dev], "validated by a probe answer only: the relay copy rides");
        assert!(!super::direct_ack_confirms(probed, crate::network::status::RELAY_ADDR), "an ACK over the relay proves nothing about the direct path");
        assert!(!super::direct_ack_confirms(probed, other), "an ACK from another address proves another address");
        assert!(super::direct_ack_confirms(probed, probed));
        let v4: std::net::SocketAddr = "70.214.59.205:3825".parse().unwrap();
        let mapped: std::net::SocketAddr = "[::ffff:70.214.59.205]:3825".parse().unwrap();
        assert!(super::direct_ack_confirms(v4, mapped), "the same address in its v4-mapped form");
        c.direct_confirmed = Some(probed);
        assert!(super::relay_unless_direct_trusted(&c, None).is_empty(), "a confirmed path carries the send alone, direct first");
        c.validated_path = Some((other, std::time::Instant::now()));
        assert_eq!(super::relay_unless_direct_trusted(&c, None), vec![dev], "the confirmation was for another address");
        c.validated_path = None;
        assert_eq!(super::relay_unless_direct_trusted(&c, None), vec![dev]);
    }
}
