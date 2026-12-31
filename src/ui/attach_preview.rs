//! Attachment PREPARATION, off the UI thread: sniff the kind, read the dims, and mint the row's two preview tiers (typed attachments, 2026-09-10).
//! ONE linear decode feeds both: legacy images thru the `image` crate exactly as the avatar path does (EXIF orientation honoured, sRGB assumed for an untagged file — the honest `assumed` tier), JPEG XL thru jxl-oxide from its tagged primaries and transfer, camera RAW / DNG thru limbus (native-depth counts, 2×2 Bayer binned — no demosaic — thru the DNG matrix to XYZ, auto-white on the brightest channel, the same picture lumis embeds).
//! The MICRO tier is a ≤24-px gamma-2 VSF RGB thumb that rides on the row; the PREVIEW tier is an AV1-in-VSF image (`vsf::builders::compressed_image`, the avatar's own container) at ≤512 px on the long edge, content-addressed and pushed beside the original. Nothing here re-encodes the original: the bytes that travel are the bytes that were picked, and the only thing photon ever encodes is its own house-format preview.

use crate::types::{AttachKind, AttachMeta, MICRO_PREVIEW_MAX_EDGE};
use crate::ui::{Depth, Px};

/// Long edge of the preview blob.
pub const PREVIEW_MAX_EDGE: usize = 512;
/// Long edge of the "open original" render (a 50 MP photo folds to this on the way to the screen; the file itself stays untouched).
pub const FULL_VIEW_MAX_EDGE: usize = 4096;
/// Long edge of the LINEAR buffer the viewer keeps — twelve bytes a pixel, so a phone keeps 2048 (50 MB) and a desktop 4096. opsin's view folds its display copy to this; the raw sensor counts stay whole for the histogram.
pub const LINEAR_VIEW_MAX_EDGE: usize = if cfg!(any(target_os = "android", target_os = "ferros")) { 2048 } else { 4096 };
/// The most pixels a source image may declare before it is decoded (security audit UPW-008): 64 MP covers every phone and full-frame camera; a few KB of JPEG XL or PNG can declare a canvas that decodes to gigabytes.
pub const MAX_SOURCE_PIXELS: u64 = 1 << 26;
/// The most jxl-oxide may allocate for one decode, in bytes; the tracker refuses past it instead of the process aborting.
const JXL_ALLOC_LIMIT: usize = 1 << 30;
/// The most pixels the box pre-pass ahead of the linear fold may hold: within it the pass goes to twice the target for a softer fold, past it straight to the target (at the 4096 view edge the 2× pass was an 8192² RGB plus its 800 MB linear copy).
const PRE_FOLD_MAX_PIXELS: usize = 1 << 23;

/// Refuse a declared size past [`MAX_SOURCE_PIXELS`] before any decode, saying so in the log.
fn source_fits(w: u64, h: u64) -> bool {
    // WHY/PROOF: the dimensions are the file's own header, read before the decode — a JXL or PNG a few KB long can declare 65536², and the decoders allocate what the header declares.
    if w * h > MAX_SOURCE_PIXELS {
        crate::logf!("attach: {}×{} source refused — past the {} MP decode limit", w, h, MAX_SOURCE_PIXELS >> 20);
        return false;
    }
    true
}

/// The box pre-pass dims for a `tw`×`th` target: twice the target when that intermediate fits [`PRE_FOLD_MAX_PIXELS`], else the target itself.
fn pre_fold_dims(tw: usize, th: usize) -> (usize, usize) {
    // WHY/PROOF: the 2× intermediate is `tw * th * 4` pixels, RGB8 plus a 12-byte-per-pixel linear copy — at the 4096 edge that is a gigabyte, which is enough to be killed on a phone.
    if tw * th * 4 <= PRE_FOLD_MAX_PIXELS {
        (tw * 2, th * 2)
    } else {
        (tw, th)
    }
}

/// The viewer's path for what opsin has no decoder for (PNG, GIF, BMP — anything its sniff calls Unknown): the image crate's decode, sRGB assumed, linearised into VSF RGB and folded to `max_edge`, handed back as LINEAR PLANAR u16 (white = 65535) for `opsin::convert::ingest_linear_vsf_rgb`, so opsin's view shows it thru the same pipe as everything else.
pub fn legacy_linear_planar(bytes: &[u8], name: &str, kind: AttachKind, max_edge: usize) -> Option<(usize, usize, Vec<u16>)> {
    if !kind.is_image() && !is_pdf(kind, bytes) {
        return None;
    }
    let f = decode_folded(bytes, name, kind, None, max_edge)?;
    let n = f.w * f.h;
    let mut planar = vec![0u16; n * 3];
    for i in 0..n {
        for ch in 0..3 {
            // The fold hands back gamma-2 VSF RGB; the square is the exact inverse.
            // WHY/PROOF: the next step SQUARES this — a negative would square back to a positive, lighting a pixel that was below black; the clip must come first.
            // The planar buffer's white is its top, so light above diffuse white (a `g2t` fold) stops there.
            planar[ch * n + i] = (f.light(f.px[i * 3 + ch]).min(1.0) * 65535.0 + 0.5) as u16;
        }
    }
    Some((f.w, f.h, planar))
}

/// rav1e base quantizer for preview blobs (the avatar uses 32 at 256 px; a hair coarser keeps a 512-px preview near the 32 KB target).
const PREVIEW_QUANTIZER: usize = 40;

/// What the worker hands back for a picked file: the typed metadata for the row (dims + preview-blob hash filled when a preview exists), the micro preview bytes, and the preview blob itself (an AV1-in-VSF file the sender stores under its own hash and pushes).
pub struct Prepared {
    pub meta: AttachMeta,
    pub preview: Vec<u8>,
    pub blob: Option<Vec<u8>>,
}

/// A decoded, folded image: source dims, folded dims, and VSF RGB f32 triples (row-major, values 0..1) in `encoding`: gamma 2, or `g2t` when the source holds light above diffuse white (an HDR JPEG XL).
struct Folded {
    src_w: u32,
    src_h: u32,
    w: usize,
    h: usize,
    px: Vec<f32>,
    encoding: vsf::visual::Encoding,
}

impl Folded {
    /// Scene light (diffuse white = 1) of one encoded sample.
    fn light(&self, v: f32) -> f32 {
        // WHY/PROOF: `v` is a decoded sample of a foreign image file, which can sit past its code range — the transfer curves are defined on [0, 1], and a negative under a fractional power is a NaN carried into the fold.
        self.encoding.light_f32(v.clamp(0.0, 1.0))
    }

    /// Gamma-2 values for an SDR screen (headroom 1): the samples themselves when they are gamma 2; otherwise each sample's light through `vsf::colour::display` for this image's own peak, so highlights fit instead of clipping or showing as gamma 2.
    fn display_gamma2(&self) -> Vec<f32> {
        if self.encoding == vsf::visual::Encoding::Gamma2 {
            return self.px.clone();
        }
        let peak = self.px.iter().map(|&v| self.light(v)).fold(0.0f32, f32::max);
        self.px.iter().map(|&v| vsf::colour::display::display_light(self.light(v), 1.0, peak).sqrt()).collect()
    }
}

/// Encode folded LINEAR light (diffuse white = 1) for storage: gamma 2 when nothing exceeds white (untagged), `g2t` when something does, so the highlights keep their place above white.
fn encode_light(lin: &[f32]) -> (vsf::visual::Encoding, Vec<f32>) {
    if lin.iter().any(|&v| v > 1.0) {
        (vsf::visual::Encoding::Gamma2Tanh, lin.iter().map(|&v| vsf::colour::convert::delinearize_gamma2tanh_f32(v.max(0.0))).collect())
    } else {
        (vsf::visual::Encoding::Gamma2, gamma2(lin))
    }
}

/// VSF RGB values (0..1) → 8-bit codes by ×256 truncation, the VSF quantization rule (never ×255 and round). The `as` cast saturates on its own (float→int casts clamp to the target range and send NaN to 0), so 1.0 lands on 255.
fn codes_u8(v: &[f32]) -> Vec<u8> {
    v.iter().map(|&x| (x * 256.0) as u8).collect()
}

/// Re-express decoded 8-bit codes of `encoding` as gamma-2 codes for an SDR screen (shared with the avatar path), through `vsf::colour::display` for the image's own brightest code. Gamma 2 is left as it is.
pub(crate) fn display_codes(rgb: &mut [u8], encoding: vsf::visual::Encoding) {
    if encoding == vsf::visual::Encoding::Gamma2 {
        return;
    }
    let peak = rgb.iter().copied().max().unwrap_or(0);
    let light = vsf::colour::display::display_lut_u8(encoding, 1.0, peak);
    let code: Vec<u8> = light.iter().map(|&l| (l.sqrt() * 256.0) as u8).collect();
    for v in rgb.iter_mut() {
        *v = code[*v as usize];
    }
}

/// Sniff + dims + both preview tiers for `bytes`. `raw_path` = a temp copy of the bytes on disk for a RAW (limbus reads files); the caller minted it after its own sniff and removes it after the drain. Never fails: an undecodable image keeps its kind and simply has no previews.
pub fn prepare(bytes: &[u8], name: &str, raw_path: Option<&std::path::Path>) -> Prepared {
    let kind = crate::types::sniff(bytes, name);
    let mut meta = AttachMeta { kind, dims: None, preview_hash: None };
    let mut preview = Vec::new();
    let mut blob = None;
    match kind {
        _ if kind.is_image() || is_pdf(kind, bytes) => {
            if let Some(f) = decode_folded(bytes, name, kind, raw_path, PREVIEW_MAX_EDGE) {
                meta.dims = Some((f.src_w, f.src_h));
                // Micro tier from the same decode (a second fold, linear).
                let (tw, th) = thumb_dims(f.w, f.h, MICRO_PREVIEW_MAX_EDGE);
                // The micro thumb has no tag, so it is always gamma 2, already mapped for an SDR screen.
                let micro = fold_gamma2(&f.display_gamma2(), f.w, f.h, tw, th);
                preview = crate::types::encode_micro_image(tw, th, &codes_u8(&micro));
                // Preview tier: even dims for 4:2:0, AV1, the VSF image container.
                let (ew, eh) = (f.w & !1, f.h & !1);
                if ew >= 2 && eh >= 2 {
                    let cropped = crop_rgb_f32(&f.px, f.w, ew, eh);
                    match crate::ui::avatar::encode_av1_wh(&cropped, ew, eh, PREVIEW_QUANTIZER).and_then(|av1| vsf::builders::compressed_image_encoded(av1, f.encoding)) {
                        Ok(vsf_bytes) => {
                            meta.preview_hash = Some(*blake3::hash(&vsf_bytes).as_bytes());
                            blob = Some(vsf_bytes);
                        }
                        Err(e) => crate::logf!("attach: preview encode failed: {}", e),
                    }
                }
            }
        }
        AttachKind::Text | AttachKind::Code => preview = crate::types::micro_text(bytes),
        // A tuhinga's row shows its first words, a block a line, as a text file's row shows its first lines (found 2026-12-31: it was sent with no preview at all).
        AttachKind::Document => {
            if let Ok(tuhinga) = vsf::tuhinga::Tuhinga::from_vsf_bytes(bytes) {
                let mut words = String::new();
                for block in &tuhinga.blocks {
                    // The micro preview keeps only its first bytes (`micro_text`), so gathering stops once there are that many.
                    if words.len() > crate::types::MICRO_PREVIEW_TEXT_BYTES {
                        break;
                    }
                    let line: String = block.runs.iter().map(|r| r.text.as_str()).collect();
                    if !line.trim().is_empty() {
                        words.push_str(&line);
                        words.push('\n');
                    }
                }
                preview = crate::types::micro_text(words.as_bytes());
            }
        }
        _ => {}
    }
    Prepared { meta, preview, blob }
}

/// A document whose bytes are a PDF (the magic, not the name — the sniff already decided the kind on the bytes).
pub fn is_pdf(kind: AttachKind, bytes: &[u8]) -> bool {
    kind == AttachKind::Document && bytes.starts_with(b"%PDF")
}

/// PDF PAGE ONE (Nick 2026-10-07, "I'd like to be able to preview it on each device and export"): rasterised by hayro (pure Rust, CPU only) onto white at a scale that puts the long edge at `max_edge`, then the image pipeline from there — sRGB assumed (what a PDF's DeviceRGB means on paper), linearised into VSF RGB, gamma-2 for the fold. `src_w`/`src_h` carry the page in points, so the row's dims read as the page size. An encrypted, empty or unreadable PDF is None and the row simply has no picture.
fn decode_pdf(bytes: &[u8], max_edge: usize) -> Option<Folded> {
    let pdf = hayro::hayro_syntax::Pdf::new(bytes.to_vec()).ok()?;
    let page = pdf.pages().first()?;
    let (pw, ph) = page.render_dimensions();
    if !(pw > 0.0 && ph > 0.0) {
        return None;
    }
    // WHY/PROOF: the pixmap is u16-sized and a tiny page must not be blown up into a giant one — the scale reaches max_edge on the long side and never past 4× the page's own points.
    let scale = (max_edge as f32 / pw.max(ph)).min(4.0);
    let settings = hayro::PixmapSettings { x_scale: scale, y_scale: scale, bg_color: hayro::vello_cpu::color::palette::css::WHITE };
    let pixmap = hayro::render(page, &hayro::RenderCache::new(), &hayro::hayro_interpret::InterpreterSettings::default(), &hayro::RenderSettings::default(), &settings);
    let (w, h) = (pixmap.width() as usize, pixmap.height() as usize);
    if w == 0 || h == 0 {
        return None;
    }
    // Opaque on white, so premultiplied RGBA is plain RGB here.
    let rgb: Vec<u8> = pixmap.data_as_u8_slice().chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    let lin = srgb8_to_linear_vsf(&rgb, w, h);
    let (tw, th) = fit_dims(w, h, max_edge);
    let px = fold_linear(&lin, w, h, tw, th);
    Some(Folded { src_w: pw.round() as u32, src_h: ph.round() as u32, w: tw, h: th, px: gamma2(&px), encoding: vsf::visual::Encoding::Gamma2 })
}

/// A preview built HERE from the original bytes, for a document row that travelled without a preview blob (sent before previews existed for its kind): same tier as the blob would have been, as display pixels.
pub fn preview_from_original(bytes: &[u8], kind: AttachKind) -> Option<(usize, usize, Vec<Px>)> {
    let f = decode_folded(bytes, "", kind, None, PREVIEW_MAX_EDGE)?;
    Some((f.w, f.h, display_pixels(&f.display_gamma2())))
}

/// Decode a held preview blob (AV1-in-VSF) → (w, h, fluor packed α + darkness pixels) for the card and the viewer.
pub fn decode_preview_blob(vsf_bytes: &[u8]) -> Option<(usize, usize, Vec<Px>)> {
    let parsed = vsf::builders::parse_compressed_image(vsf_bytes).ok()?;
    if parsed.encoding != vsf::builders::ENCODING_AV1 {
        return None;
    }
    let (w, h, mut rgb) = crate::ui::avatar::decode_avatar(&parsed.data).ok()?;
    display_codes(&mut rgb, parsed.colour_encoding);
    Some((w, h, micro_to_display(&rgb)))
}

/// The "open original" render: the original bytes decoded and folded to ≤ FULL_VIEW_MAX_EDGE, as display pixels. Off-thread only.
pub fn full_image(bytes: &[u8], name: &str, kind: AttachKind, raw_path: Option<&std::path::Path>) -> Option<(usize, usize, Vec<Px>)> {
    let f = decode_folded(bytes, name, kind, raw_path, FULL_VIEW_MAX_EDGE)?;
    Some((f.w, f.h, display_pixels(&f.display_gamma2())))
}

fn decode_folded(bytes: &[u8], name: &str, kind: AttachKind, raw_path: Option<&std::path::Path>, max_edge: usize) -> Option<Folded> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match kind {
        _ if is_pdf(kind, bytes) => decode_pdf(bytes, max_edge),
        AttachKind::RawImage => decode_raw(raw_path?, max_edge),
        AttachKind::Image if ext == "jxl" || bytes.starts_with(&[0xFF, 0x0A]) || bytes.starts_with(b"\0\0\0\x0cJXL ") => decode_jxl(bytes, max_edge),
        AttachKind::Image => decode_legacy(bytes, max_edge),
        _ => None,
    }
}

/// Legacy (JPEG/PNG/WebP/TIFF/GIF/BMP): sRGB assumed, linearized, folded in linear light.
fn decode_legacy(bytes: &[u8], max_edge: usize) -> Option<Folded> {
    use image::ImageDecoder;
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    // The header's size is checked before the decode allocates for it (security audit UPW-008).
    let (dw, dh) = decoder.dimensions();
    if !source_fits(dw as u64, dh as u64) {
        return None;
    }
    let mut img = image::DynamicImage::from_decoder(decoder).ok()?;
    img.apply_orientation(orientation);
    let (sw, sh) = (img.width() as usize, img.height() as usize);
    if sw == 0 || sh == 0 {
        return None;
    }
    let (tw, th) = fit_dims(sw, sh, max_edge);
    // A fast box pass ahead of the linear fold (a 50 MP decode must not be walked per output pixel): to twice the target while that intermediate stays within the pre-fold budget, else to the target itself.
    let (pw, ph) = pre_fold_dims(tw, th);
    let pre = if sw > pw || sh > ph { img.thumbnail(pw as u32, ph as u32).to_rgb8() } else { img.to_rgb8() };
    let (pw, ph) = (pre.width() as usize, pre.height() as usize);
    let lin = srgb8_to_linear_vsf(pre.as_raw(), pw, ph);
    let px = fold_linear(&lin, pw, ph, tw, th);
    Some(Folded { src_w: sw as u32, src_h: sh as u32, w: tw, h: th, px: gamma2(&px), encoding: vsf::visual::Encoding::Gamma2 })
}

/// JPEG XL: decoded in its TAGGED space (primaries + transfer from the header; an ICC-profiled file falls back to the sRGB assumption), linearized, matrixed to VSF RGB, folded.
fn decode_jxl(bytes: &[u8], max_edge: usize) -> Option<Folded> {
    use jxl_oxide::color::{ColourEncoding, Primaries, TransferFunction};
    // A decode budget the library enforces (security audit UPW-008): without a tracker jxl-oxide allocates whatever the header declares.
    let image = jxl_oxide::JxlImage::builder()
        .alloc_tracker(jxl_oxide::AllocTracker::with_limit(JXL_ALLOC_LIMIT))
        .read(std::io::Cursor::new(bytes))
        .ok()?;
    if !source_fits(image.width() as u64, image.height() as u64) {
        return None;
    }
    let (to_vsf, tf): ([f32; 9], TransferFunction) = match &image.image_header().metadata.colour_encoding {
        ColourEncoding::Enum(enc) => {
            let m = match enc.primaries {
                Primaries::Srgb => transpose3(&vsf::colour::SRGB2VSF_RGB),
                Primaries::Bt2100 => inv3(&transpose3(&vsf::colour::VSF_RGB2REC2020))?,
                _ => transpose3(&vsf::colour::SRGB2VSF_RGB),
            };
            (m, enc.tf)
        }
        _ => (transpose3(&vsf::colour::SRGB2VSF_RGB), TransferFunction::Srgb),
    };
    let render = image.render_frame(0).ok()?;
    let fb = render.image_all_channels();
    let (sw, sh, ch) = (fb.width(), fb.height(), fb.channels());
    if ch < 3 || sw == 0 || sh == 0 {
        return None;
    }
    let buf = fb.buf();
    #[allow(deprecated)]
    // Light relative to diffuse white (1.0). SDR transfers top out at white; PQ and HLG carry light above it, which survives to the `g2t` encode.
    let lin_of = |e: f32| -> f32 {
        let e = e.clamp(0.0, 1.0); // WHY/PROOF: squared next — a negative would come back positive, as above
        match tf {
            TransferFunction::Linear => e,
            TransferFunction::Srgb => vsf::colour::srgb_eotf(e),
            TransferFunction::Gamma { g, inverted } if g > 0 => e.powf(if inverted { 1e7 / g as f32 } else { g as f32 / 1e7 }),
            TransferFunction::Pq => vsf::colour::transfer::pq_light(e),
            TransferFunction::Hlg => vsf::colour::transfer::hlg_light(e),
            _ => vsf::colour::srgb_eotf(e),
        }
    };
    let mut lin = vec![0f32; sw * sh * 3];
    for i in 0..sw * sh {
        let v = [lin_of(buf[i * ch]), lin_of(buf[i * ch + 1]), lin_of(buf[i * ch + 2])];
        let o = mat_vec(&to_vsf, &v);
        lin[i * 3] = o[0].max(0.0); // the algorithm: a gamut floor — the matrix's negative out-of-gamut channels have no light to fold
        lin[i * 3 + 1] = o[1].max(0.0); // (gamut floor)
        lin[i * 3 + 2] = o[2].max(0.0); // (gamut floor)
    }
    let (tw, th) = fit_dims(sw, sh, max_edge);
    let (encoding, px) = encode_light(&fold_linear(&lin, sw, sh, tw, th));
    Some(Folded { src_w: sw as u32, src_h: sh as u32, w: tw, h: th, px, encoding })
}

/// Camera RAW / DNG thru limbus: 2×2 Bayer bin to half-res camera RGB (no demosaic), black subtracted and white normalized, camera → XYZ thru the inverse of the DNG ColorMatrix (D65's when present), XYZ → VSF RGB, auto-white on the brightest channel, folded.
fn decode_raw(path: &std::path::Path, max_edge: usize) -> Option<Folded> {
    let (info, pixels) = limbus::read_dng(path)?;
    let (w, h) = (info.width, info.height);
    if w == 0 || h == 0 {
        return None;
    }
    let black = info.black;
    let scale = 1.0 / (info.white - black).max(1.0); // WHY/PROOF: black and white levels are the RAW file's metadata — a white at or below black is a broken file, not a divide by zero
    let sub = |v: u16| (v as f32 - black) * scale;
    // Half-res camera-space RGB.
    let (hw, hh, cam): (usize, usize, Vec<f32>) = if info.rgb {
        if pixels.len() < w * h * 3 {
            return None;
        }
        (w, h, pixels.iter().map(|&v| sub(v)).collect())
    } else {
        if pixels.len() < w * h || info.cfaw != 2 || info.cfah != 2 || info.cfa.len() < 4 {
            return None;
        }
        let (hw, hh) = (w / 2, h / 2);
        let mut out = vec![0f32; hw * hh * 3];
        for cy in 0..hh {
            for cx in 0..hw {
                let (ox, oy) = (cx * 2, cy * 2);
                let cell = [
                    (0usize, sub(pixels[oy * w + ox])),
                    (1, sub(pixels[oy * w + ox + 1])),
                    (2, sub(pixels[(oy + 1) * w + ox])),
                    (3, sub(pixels[(oy + 1) * w + ox + 1])),
                ];
                let mut rgb = [0f32; 3];
                let mut gn = 0f32;
                for (i, v) in cell {
                    match info.cfa[i] {
                        0 => rgb[0] += v,
                        1 => {
                            rgb[1] += v;
                            gn += 1.0;
                        }
                        _ => rgb[2] += v,
                    }
                }
                if gn > 1.0 {
                    rgb[1] /= gn;
                }
                let o = (cy * hw + cx) * 3;
                out[o..o + 3].copy_from_slice(&rgb);
            }
        }
        (hw, hh, out)
    };
    // Fold FIRST (cheap matrix work on the small image), then colour.
    let (tw, th) = fit_dims(hw, hh, max_edge);
    let small = fold_linear(&cam, hw, hh, tw, th);
    // Camera → XYZ: the inverse of the DNG's XYZ → camera matrix (row-major as DNG stores it). No matrix = the counts as they are (uncharacterized, never a fake guess).
    let cam_to_xyz = info.colourmatrix2.or(info.colourmatrix1).and_then(|m| inv3(&m));
    let xyz_to_vsf = transpose3(&vsf::colour::XYZ2VSF_RGB);
    let mut lin = vec![0f32; tw * th * 3];
    let mut peak = 1e-6f32;
    for i in 0..tw * th {
        let c = [small[i * 3], small[i * 3 + 1], small[i * 3 + 2]];
        let v = match cam_to_xyz {
            Some(m) => mat_vec(&xyz_to_vsf, &mat_vec(&m, &c)),
            None => c,
        };
        for k in 0..3 {
            let x = v[k].max(0.0); // the algorithm: the same gamut floor ahead of the transfer curve
            lin[i * 3 + k] = x;
            peak = peak.max(x);
        }
    }
    let inv = 1.0 / peak;
    for v in &mut lin {
        *v *= inv;
    }
    // Auto-white puts the brightest channel at diffuse white, so nothing sits above it: gamma 2, untagged. (A RAW has no stated diffuse white below clipping here; limbus does not carry BaselineExposure.)
    Some(Folded { src_w: w as u32, src_h: h as u32, w: tw, h: th, px: gamma2(&lin), encoding: vsf::visual::Encoding::Gamma2 })
}

/// Aspect-preserving dims with the long edge at `max_edge` (never below 1×1, never upscaled).
pub fn fit_dims(w: usize, h: usize, max_edge: usize) -> (usize, usize) {
    if w <= max_edge && h <= max_edge {
        return (w.max(1), h.max(1)); // WHY/PROOF: dimensions from the file — a 0-pixel side is a malformed image, answered with the smallest real one
    }
    thumb_dims(w, h, max_edge)
}

/// Aspect-preserving thumb dims with the long edge at exactly `max_edge` (never below 1×1).
pub fn thumb_dims(w: usize, h: usize, max_edge: usize) -> (usize, usize) {
    if w >= h {
        (max_edge, ((h * max_edge + w / 2) / w).max(1)) // WHY/PROOF: a panorama thinner than max_edge:1 rounds its short side to 0 pixels
    } else {
        (((w * max_edge + h / 2) / h).max(1), max_edge) // WHY/PROOF: as above, for a very tall image
    }
}

#[allow(deprecated)] // the sRGB linearization is exactly what an untagged legacy file needs — the `assumed` tier, deliberately.
fn srgb8_to_linear_vsf(src: &[u8], w: usize, h: usize) -> Vec<f32> {
    use vsf::colour::legacy::convert::linearize_srgb_u8;
    let m = transpose3(&vsf::colour::SRGB2VSF_RGB);
    let mut out = vec![0f32; w * h * 3];
    for i in 0..w * h {
        let lin = [linearize_srgb_u8(src[i * 3]), linearize_srgb_u8(src[i * 3 + 1]), linearize_srgb_u8(src[i * 3 + 2])];
        let v = mat_vec(&m, &lin);
        out[i * 3] = v[0].max(0.0); // (gamut floor)
        out[i * 3 + 1] = v[1].max(0.0); // (gamut floor)
        out[i * 3 + 2] = v[2].max(0.0); // (gamut floor)
    }
    out
}

/// Box-fold linear f32 RGB triples from `sw × sh` to `tw × th` (averaging in linear light).
fn fold_linear(src: &[f32], sw: usize, sh: usize, tw: usize, th: usize) -> Vec<f32> {
    if (sw, sh) == (tw, th) {
        return src.to_vec();
    }
    let mut out = vec![0f32; tw * th * 3];
    for ty in 0..th {
        let y0 = ty * sh / th;
        let y1 = ((ty + 1) * sh / th).max(y0 + 1).min(sh);
        for tx in 0..tw {
            let x0 = tx * sw / tw;
            let x1 = ((tx + 1) * sw / tw).max(x0 + 1).min(sw);
            let mut acc = [0f32; 3];
            let mut n = 0f32;
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * sw + x) * 3;
                    acc[0] += src[i];
                    acc[1] += src[i + 1];
                    acc[2] += src[i + 2];
                    n += 1.0;
                }
            }
            let o = (ty * tw + tx) * 3;
            for c in 0..3 {
                out[o + c] = acc[c] / n.max(1.0); // WHY/PROOF: an upscaling fold can map a target pixel onto no source pixel — it reads black, not NaN
            }
        }
    }
    out
}

/// Fold GAMMA-2 triples: square to linear, box-fold, back to gamma 2.
fn fold_gamma2(src: &[f32], sw: usize, sh: usize, tw: usize, th: usize) -> Vec<f32> {
    let lin: Vec<f32> = src.iter().map(|v| v * v).collect();
    gamma2(&fold_linear(&lin, sw, sh, tw, th))
}

fn gamma2(lin: &[f32]) -> Vec<f32> {
    // WHY/PROOF: these stay f32 (no saturating cast follows) — a negative's √ would be a NaN carried into every fold downstream, so the clip is part of the transform.
    lin.iter().map(|v| v.clamp(0.0, 1.0).sqrt()).collect()
}

fn crop_rgb_f32(src: &[f32], sw: usize, w: usize, h: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        out.extend_from_slice(&src[(y * sw) * 3..(y * sw + w) * 3]);
    }
    out
}

/// Row-major 3×3 × vec.
fn mat_vec(m: &[f32; 9], v: &[f32; 3]) -> [f32; 3] {
    [
        m[0] * v[0] + m[1] * v[1] + m[2] * v[2],
        m[3] * v[0] + m[4] * v[1] + m[5] * v[2],
        m[6] * v[0] + m[7] * v[1] + m[8] * v[2],
    ]
}

/// vsf's colour constants are column-major; this bridges them to the row-major convention above (opsin does the same).
fn transpose3(m: &[f32; 9]) -> [f32; 9] {
    [m[0], m[3], m[6], m[1], m[4], m[7], m[2], m[5], m[8]]
}

fn inv3(m: &[f32; 9]) -> Option<[f32; 9]> {
    let det = m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6]) + m[2] * (m[3] * m[7] - m[4] * m[6]);
    if det.abs() < 1e-12 {
        return None;
    }
    let d = 1.0 / det;
    Some([
        (m[4] * m[8] - m[5] * m[7]) * d,
        (m[2] * m[7] - m[1] * m[8]) * d,
        (m[1] * m[5] - m[2] * m[4]) * d,
        (m[5] * m[6] - m[3] * m[8]) * d,
        (m[0] * m[8] - m[2] * m[6]) * d,
        (m[2] * m[3] - m[0] * m[5]) * d,
        (m[3] * m[7] - m[4] * m[6]) * d,
        (m[1] * m[6] - m[0] * m[7]) * d,
        (m[0] * m[4] - m[1] * m[3]) * d,
    ])
}

/// Gamma-2 VSF RGB bytes → fluor's packed α + darkness pixels at Photon's depth for `paint::draw_image` (BT.2020 on the way, the same display conversion the avatar takes).
pub fn micro_to_display(vsf_gamma2: &[u8]) -> Vec<Px> {
    to_display(vsf_gamma2)
}

/// [`micro_to_display`] at any depth: each display byte goes in thru [`Depth::from_gamma2`] — fluor's conversion at 8 bits, the byte's exact light as a 16-bit code at 16.
fn to_display<P: Depth>(vsf_gamma2: &[u8]) -> Vec<P> {
    let bt = crate::ui::colour_convert::vsf_rgb_to_bt2020(vsf_gamma2);
    // Platform byte order thru fluor's `fmt` (R↔B on Android's RGBA_8888 buffer) exactly as the avatar path packs — `pack_argb` alone is desktop order, which is why previews came up blue-for-red on Android (2026-09-10).
    bt.chunks_exact(3)
        .map(|p| {
            let visible = ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32;
            P::from_gamma2(P::ONE, visible)
        })
        .collect()
}

/// A folded image's gamma-2 VSF RGB samples (0..1) → display pixels at Photon's depth.
fn display_pixels(g2: &[f32]) -> Vec<Px> {
    display_pixels_at(g2)
}

/// [`display_pixels`] at any depth. 8 bits: the bytes the preview tier always made (×256 truncation, then [`micro_to_display`]'s path). Wider: straight from the decode's floats — light, the display's primaries ([`crate::ui::colour_convert`]'s matrix, none on macOS), then [`Depth::from_light`] — so a decode that held more than 8 bits keeps it.
fn display_pixels_at<P: Depth>(g2: &[f32]) -> Vec<P> {
    if P::DEPTH == 8 {
        return to_display(&codes_u8(g2));
    }
    g2.chunks_exact(3)
        .map(|p| {
            let lin = [p[0] * p[0], p[1] * p[1], p[2] * p[2]];
            #[cfg(not(target_os = "macos"))]
            let lin = vsf::colour::convert::apply_matrix_3x3_f32(&vsf::colour::VSF_RGB2REC2020, &lin);
            P::from_light(P::ONE, lin)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UPW-008: a declared canvas past the decode limit is refused before any decode, and the pre-fold intermediate never leaves its budget.
    #[test]
    fn source_and_pre_fold_budgets() {
        assert!(source_fits(1 << 13, 1 << 13));
        assert!(!source_fits((1 << 13) + 1, 1 << 13));
        assert_eq!(pre_fold_dims(512, 512), (1024, 1024));
        assert_eq!(pre_fold_dims(4096, 4096), (4096, 4096));
        assert_eq!(pre_fold_dims(4096, 2048), (4096, 2048));
        // A hand-made 24-bit BMP: 2×2 decodes, the same header declaring 65536×65536 is refused without a decode.
        let bmp = |w: u32, h: u32, px: &[u8]| -> Vec<u8> {
            let mut b = b"BM".to_vec();
            b.extend_from_slice(&(54 + px.len() as u32).to_le_bytes());
            b.extend_from_slice(&0u32.to_le_bytes());
            b.extend_from_slice(&54u32.to_le_bytes());
            b.extend_from_slice(&40u32.to_le_bytes());
            b.extend_from_slice(&(w as i32).to_le_bytes());
            b.extend_from_slice(&(h as i32).to_le_bytes());
            b.extend_from_slice(&1u16.to_le_bytes());
            b.extend_from_slice(&24u16.to_le_bytes());
            b.extend_from_slice(&[0u8; 24]);
            b.extend_from_slice(px);
            b
        };
        let small = bmp(2, 2, &[255, 0, 0, 0, 255, 0, 0, 0, 0, 0, 255, 0, 0, 0, 0, 0]);
        let f = decode_legacy(&small, 512).expect("a 2×2 BMP decodes");
        assert_eq!((f.src_w, f.src_h), (2, 2));
        assert!(decode_legacy(&bmp(1 << 16, 1 << 16, &[0u8; 16]), 512).is_none());
    }

    /// A decode's floats go to the screen alike at both depths, read back at 8 bits: the 8-bit tier's own bytes, and the 16-bit straight from the floats at most one step darker and three brighter (the 8-bit path truncates three times — ×256, the γ2 byte after the matrix, then the g2t bucket — each a step down at worst).
    /// Where the matrix carries a saturated colour past white in a channel, the 8-bit path clips it at white (a γ2 byte stops at 255) and the 16-bit keeps the light above it, which the `g2t` code has room for.
    #[test]
    fn display_pixels_agree_across_depths() {
        use fluor::pixel::{Argb8, G2t16, Pixel};
        let g2: Vec<f32> = (0..3 * 97).map(|i| ((i * 29) % 101) as f32 / 100.).collect();
        let p8: Vec<Argb8> = display_pixels_at(&g2);
        let p16: Vec<G2t16> = display_pixels_at(&g2);
        assert_eq!(p8, to_display::<Argb8>(&codes_u8(&g2)));
        for (a, b) in p8.iter().zip(&p16) {
            assert_eq!(b.alpha(), G2t16::ONE);
            for (x, y) in a.channels().into_iter().zip(b.channels()) {
                let white = 255 - fluor::theme::GAMMA2_TO_G2T[255] as u32;
                assert!((-3..=1).contains(&((y >> 8) as i32 - x as i32)) || (x == white && y >> 8 < x), "{a:08x} against {b:016x}");
            }
        }
    }

    #[test]
    fn thumb_dims_keep_aspect_and_never_vanish() {
        assert_eq!(thumb_dims(4000, 3000, 24), (24, 18));
        assert_eq!(thumb_dims(3000, 4000, 24), (18, 24));
        assert_eq!(thumb_dims(10_000, 10, 24), (24, 1));
        assert_eq!(thumb_dims(50, 50, 24), (24, 24));
        assert_eq!(fit_dims(300, 200, 512), (300, 200));
        assert_eq!(fit_dims(3000, 2000, 512), (512, 341));
    }

    #[test]
    fn inverse_undoes_the_matrix() {
        let m = transpose3(&vsf::colour::SRGB2VSF_RGB);
        let inv = inv3(&m).unwrap();
        let v = [0.2f32, 0.5, 0.8];
        let back = mat_vec(&inv, &mat_vec(&m, &v));
        for k in 0..3 {
            assert!((back[k] - v[k]).abs() < 1e-4);
        }
    }

    #[test]
    fn a_png_prepares_as_an_image_with_both_tiers_and_the_preview_round_trips() {
        // A 64×32 solid mid-grey PNG built in memory (the encoder is fine in tests: it never ships).
        let mut png = Vec::new();
        let img = image::RgbImage::from_pixel(64, 32, image::Rgb([128, 128, 128]));
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let p = prepare(&png, "grey.png", None);
        assert_eq!(p.meta.kind, AttachKind::Image);
        assert_eq!(p.meta.dims, Some((64, 32)));
        let (w, h, px) = crate::types::parse_micro_image(&p.preview).unwrap();
        assert_eq!((w, h), (24, 12));
        // A flat field stays flat per channel (sRGB grey is NOT equal-channel in VSF RGB's Illuminant-E primaries, so compare each channel to its own first pixel).
        assert!(px.chunks_exact(3).all(|p| (0..3).all(|c| (p[c] as i32 - px[c] as i32).abs() <= 1)));
        assert!(p.preview.len() <= crate::types::MICRO_PREVIEW_MAX_BYTES);
        let blob = p.blob.expect("preview blob");
        assert_eq!(p.meta.preview_hash, Some(*blake3::hash(&blob).as_bytes()));
        let (pw, ph, pixels) = decode_preview_blob(&blob).expect("preview decodes");
        assert_eq!((pw, ph), (64, 32));
        assert_eq!(pixels.len(), 64 * 32);
    }
}

#[cfg(test)]
mod hdr_tests {
    use super::*;

    #[test]
    fn light_above_white_encodes_g2t_and_maps_for_the_screen() {
        let lin = [0.0f32, 0.25, 1.0, 4.0];
        let (enc, px) = encode_light(&lin);
        assert_eq!(enc, vsf::visual::Encoding::Gamma2Tanh);
        let f = Folded { src_w: 4, src_h: 1, w: 4, h: 1, px, encoding: enc };
        let disp = f.display_gamma2();
        assert!(disp.windows(2).all(|w| w[0] <= w[1]));
        assert!((disp[3] - 1.0).abs() < 1e-5, "the image's peak reaches the screen's peak");
        assert!(disp[2] < 1.0 && disp[2] > 0.9, "diffuse white sits below peak: {}", disp[2]);
        let (sdr, gpx) = encode_light(&[0.0f32, 0.25, 1.0]);
        assert_eq!(sdr, vsf::visual::Encoding::Gamma2);
        assert_eq!(gpx, vec![0.0, 0.5, 1.0]);
    }

    #[test]
    fn codes_truncate_by_256() {
        assert_eq!(codes_u8(&[0.0, 0.5, 0.999, 1.0, 1.5, f32::NAN]), vec![0, 128, 255, 255, 255, 0]);
        assert_eq!(codes_u8(&[127.9 / 256.0]), vec![127]);
    }
}

#[cfg(test)]
mod colour_order_tests {
    use super::*;

    /// Red in, red out: the micro thumb and the display packing keep channel order (a swap would put the peak in the blue byte).
    #[test]
    fn red_stays_red_thru_the_micro_thumb_and_the_display_pack() {
        let mut png = Vec::new();
        let img = image::RgbImage::from_pixel(32, 32, image::Rgb([220, 20, 20]));
        image::DynamicImage::ImageRgb8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let p = prepare(&png, "red.png", None);
        let (_, _, px) = crate::types::parse_micro_image(&p.preview).unwrap();
        assert!(px[0] > px[1] && px[0] > px[2], "VSF gamma2 thumb: R {} G {} B {}", px[0], px[1], px[2]);
        let disp = micro_to_display(&px[..3]);
        // The pixel's channels at whatever depth Photon renders, thru fluor's trait.
        let [dr, dg, db] = fluor::pixel::Pixel::channels(disp[0]);
        // Darkness convention: the RED byte is the LEAST dark.
        assert!(dr < dg && dr < db, "display darkness R {dr} G {dg} B {db}");
    }

    /// A PDF row gets a page-one preview like a picture (Nick 2026-10-07): a one-page PDF with a blue box on white prepares as a Document with the page's size as its dims, a preview blob that decodes, and a micro thumb.
    #[test]
    fn a_pdf_prepares_a_page_one_preview() {
        let pdf: &[u8] = b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]/Contents 4 0 R>>endobj\n4 0 obj<</Length 26>>stream\n0 0 1 rg 10 10 100 50 re f\nendstream endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n";
        let p = prepare(pdf, "box.pdf", None);
        assert_eq!(p.meta.kind, AttachKind::Document);
        assert_eq!(p.meta.dims, Some((200, 100)), "dims carry the page size in points");
        let blob = p.blob.expect("a preview blob");
        assert_eq!(p.meta.preview_hash, Some(*blake3::hash(&blob).as_bytes()));
        let (w, h, px) = decode_preview_blob(&blob).expect("the preview decodes");
        assert!(w > h && !px.is_empty(), "landscape page, {w}x{h}");
        assert!(!p.preview.is_empty(), "a micro thumb rides the row");
        // The same page renders locally from the original (a row that travelled without a preview).
        assert!(preview_from_original(pdf, AttachKind::Document).is_some());
    }

}
