//! Avatar encoding/decoding using AV1 compression with circular masking
//!
//! Avatars are circular images encoded with anti-aliased edges to avoid compression artifacts. The circular mask blends to black at the edge.

/// Avatar size in pixels (256x256 square)
pub const AVATAR_SIZE: usize = 256;

use ed25519_dalek::{SigningKey, VerifyingKey};
use img_parts::jpeg::Jpeg;
use img_parts::png::Png;
use img_parts::ImageICC;
use rav1e::prelude::*;
use vsf::VsfType;

#[cfg(not(any(target_os = "android", target_os = "ferros")))]
use winit::event_loop::EventLoopProxy;

#[cfg(not(any(target_os = "android", target_os = "ferros")))]
use super::PhotonEvent;

/// Type alias for optional EventLoopProxy - actual proxy on desktop, unit type on Android
#[cfg(not(any(target_os = "android", target_os = "ferros")))]
pub type OptionalEventProxy = Option<EventLoopProxy<PhotonEvent>>;
#[cfg(any(target_os = "android", target_os = "ferros"))]
pub type OptionalEventProxy = Option<()>;

/// Tone Reproduction Curve from ICC profile
#[derive(Clone)]
enum TrcCurve {
    /// Linear (identity) - no gamma correction
    Linear,
    /// Simple gamma curve
    Gamma(f32),
    /// Lookup table with pre-normalized values (0.0-1.0 range)
    Lut(Vec<f32>),
    /// Parametric curve with formula type and parameters
    Parametric { funtion_type: u16, vals: Vec<f32> },
}

/// Pre-parsed ICC colour converter for fast per-pixel conversion
struct IccColourConverter {
    /// ICC RGB → XYZ transformation matrix (column-major)
    icc_to_xyz: [f32; 9],
    /// XYZ → VSF RGB transformation matrix (column-major)
    xyz_to_vsf: [f32; 9],
    /// Tone Reproduction Curve for R channel
    r_trc: TrcCurve,
    /// Tone Reproduction Curve for G channel
    g_trc: TrcCurve,
    /// Tone Reproduction Curve for B channel
    b_trc: TrcCurve,
}

/// Encodes an image as a circular AV1-compressed avatar in VSF RGB colourspace
///
/// Supports JPEG, PNG, and WebP formats with ICC profile colour management.
///
/// # Arguments
/// * `image_data` - Raw image file bytes
///
/// # Returns
/// Raw AV1 OBU bitstream encoded with VSF RGB colourspace (256x256)
pub fn encode_avatar_from_image(image_data: &[u8]) -> Result<Vec<u8>, String> {
    encode_avatar_rgb_f32(&image_to_avatar_rgb_f32(image_data)?)
}

/// The SLOW half of avatar-set: rav1e AV1 encode of the prepared 256×256 γ2 f32 pixels. Seconds on a dev build — never call on the UI thread (docs: the "considerable delay before the avatar shows" was this + the upload running synchronously before display).
pub fn encode_avatar_rgb_f32(vsf_rgb_f32: &[f32]) -> Result<Vec<u8>, String> {
    encode_av1(vsf_rgb_f32, AVATAR_SIZE)
}

/// Quantize the prepared f32 γ2 pixels to the u8 form the display path uses (identical to what the AV1 round-trip decodes to, 8-bit) — so the UI can show the avatar the same frame it was picked, before the encode even starts.
pub fn avatar_rgb_f32_to_u8(vsf_rgb_f32: &[f32]) -> Vec<u8> {
    vsf_rgb_f32
        .iter()
        .map(|v| (v * 255.0 + 0.5) as u8)
        .collect()
}

/// Which square of the source the avatar is made from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AvatarFrame {
    /// The centred square, as large as the short side: a picked photo (the avatar-set path).
    Centre,
    /// The picture's own art: the box of every pixel at least half opaque, made square about its centre, with the colour taken onto black by its opacity (the square is black past its circle).
    /// An app icon on a transparent canvas (Mahere's round map fills the middle 80 %, Lumis's has a margin and a soft shadow) then reaches the circle's edge, where the centred square would leave the margin as a ring (ferros kist icons, 2026-11-20: the one icon format, made by this process).
    /// A source with no alpha frames as `Centre`.
    Art,
    /// `Art`'s square cut in by this much on every edge, in 1/1024ths of its side, still centred on the art: for icon art whose own margin or shadow would show at the circle's edge (Lumis, 2026-11-24: 3 % off each edge, about 31).
    /// The cut is part of the frame, ahead of the one resize, so the source is resampled once. An inset of 512 or more (half the side or past it) leaves nothing and is refused; a source with no alpha frames as `Centre`, with no cut.
    ArtInset(u16),
}

/// What a source's codes mean.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AvatarCodes {
    /// Its ICC profile's, or sRGB without one: a picked photo (the avatar-set path).
    Profile,
    /// VSF RGB, gamma 2: the code over 2ⁿ squared is the light, so the top code is diffuse white.
    Gamma2,
    /// VSF RGB, gamma2tanh (`g2t`): atanh of the code over 2ⁿ, squared, is the light, so the codes above 194 of 256 are light above diffuse white (ferros kist icons, owner 2026-11-20: "Assign it VSF RGB g2t instead of sRGB").
    G2t,
}

/// The FAST half of avatar-set: decode + EXIF/ICC handling + centre-crop + Lanczos resize + circular mask + γ2 — everything except the AV1 encode. Milliseconds; safe on the UI thread for the instant-display path.
pub fn image_to_avatar_rgb_f32(image_data: &[u8]) -> Result<Vec<f32>, String> {
    image_to_avatar_rgb_f32_framed(image_data, AvatarFrame::Centre, AvatarCodes::Profile)
}

/// [`image_to_avatar_rgb_f32`] with the square chosen by `frame` and the codes read as `codes` says.
/// With `Gamma2` or `G2t` no profile is read and nothing is converted: the codes are VSF RGB as they stand, and the values out are the gamma 2 of their light, above 1 where a `g2t` source holds light above diffuse white.
pub fn image_to_avatar_rgb_f32_framed(image_data: &[u8], frame: AvatarFrame, codes: AvatarCodes) -> Result<Vec<f32>, String> {
    use resize::Type::Lanczos3;
    use rgb::FromSlice;
    use vsf::colour::convert::delinearize_gamma2_f32 as delinearize_gamma2;
    use vsf::colour::convert::{linearize_gamma2_f32, linearize_gamma2tanh_f32};

    let size = AVATAR_SIZE;

    // Detect format and extract ICC profile (only when the codes are the profile's)
    let icc_profile_bytes = if codes == AvatarCodes::Profile { extract_icc_profile(image_data)? } else { None };

    // Parse ICC profile once (if present)
    let icc_converter = if let Some(ref profile) = icc_profile_bytes {
        Some(parse_icc_converter(profile)?)
    } else {
        None
    };

    // VSF RGB codes to light, a code over 2ⁿ (bucket bottom, as vsf reads them); unused when the codes are the profile's.
    let vsf_light = |c: f32| -> f32 {
        match codes {
            AvatarCodes::G2t => linearize_gamma2tanh_f32(c),
            _ => linearize_gamma2_f32(c),
        }
    };

    // Decode image to RGB Note: image crate has default memory limits (~512MB decoded). This is fine - avatars are 256x256 output, huge sources should be resized first.
    // Decode via ImageReader (not load_from_memory) so the EXIF orientation is readable — a phone photo carries rotate-after-decode flags, and ignoring them rendered those avatars sideways.
    use image::ImageDecoder;
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(image_data))
        .with_guessed_format()
        .map_err(|e| format!("Failed to sniff image format: {}", e))?
        .into_decoder()
        .map_err(|e| format!("Failed to decode image: {}", e))?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder)
        .map_err(|e| format!("Failed to decode image: {}", e))?;
    img.apply_orientation(orientation);

    let orig_width = img.width() as usize;
    let orig_height = img.height() as usize;

    // The art frame's opacity, one value a source pixel (0 to 1); None for the centred square and for a source without alpha.
    let alpha: Option<Vec<f32>> = (matches!(frame, AvatarFrame::Art | AvatarFrame::ArtInset(_)) && img.color().has_alpha()).then(|| img.to_rgba16().pixels().map(|p| p[3] as f32 / 65535.).collect());

    // Center-crop to square before color conversion (the art frame: the square about the opaque art)
    let (crop_x, crop_y, crop_size) = match &alpha {
        None => {
            let crop_size = orig_width.min(orig_height);
            ((orig_width - crop_size) / 2, (orig_height - crop_size) / 2, crop_size)
        }
        Some(a) => {
            let (mut x0, mut y0, mut x1, mut y1) = (orig_width, orig_height, 0, 0);
            for y in 0..orig_height {
                for x in 0..orig_width {
                    if a[y * orig_width + x] >= 0.5 {
                        x0 = x0.min(x);
                        y0 = y0.min(y);
                        x1 = x1.max(x + 1);
                        y1 = y1.max(y + 1);
                    }
                }
            }
            if x0 >= x1 {
                return Err("the image has no opaque art".to_string());
            }
            // WHY the min: the conversion below reads the source square directly, so it must lie inside the image.
            // PROOF:art wider than the image's short side (a wide logo on a wide canvas) makes a square past the short edge, and the loops would index outside the pixels; it is cut to the short side, centred on the art.
            let side = (x1 - x0).max(y1 - y0).min(orig_width.min(orig_height));
            // ArtInset's cut, each edge rounded to the nearest pixel.
            let inset = match frame {
                AvatarFrame::ArtInset(n) => n as usize,
                _ => 0,
            };
            let cut = (side * inset + (1 << 9)) >> 10;
            // WHY: the inset is a caller's number (app-icons' --inset); an inset near half the side or past it cuts the art to nothing.
            // PROOF: side - 2 x cut underflows usize once cut passes side / 2, and a zero side leaves the resize nothing to read (an inset of 512 or more always lands here).
            if 2 * cut >= side {
                return Err(format!("an inset of {inset}/1024 leaves nothing of art {side} pixels across"));
            }
            let side = side - 2 * cut;
            // The square centred on the art, slid inside the image.
            // WHY the saturating sub and the min, as above: a square about art near an edge would start before 0 or end past the far edge.
            let place = |lo: usize, hi: usize, extent: usize| ((lo + hi) / 2).saturating_sub(side / 2).min(extent - side);
            (place(x0, x1, orig_width), place(y0, y1, orig_height), side)
        }
    };

    // Convert cropped region to linear VSF RGB (f32) Handle both 8-bit and 16-bit source images
    let mut linear_vsf_cropped = vec![0.0f32; crop_size * crop_size * 3];

    use image::DynamicImage;
    match &img {
        DynamicImage::ImageRgb16(_) | DynamicImage::ImageRgba16(_) => {
            // 16-bit image: convert with /65536 normalization
            let rgb16_img = img.to_rgb16();
            let rgb_pixels = rgb16_img.as_raw();
            for y in 0..crop_size {
                for x in 0..crop_size {
                    let src_idx = ((crop_y + y) * orig_width + (crop_x + x)) * 3;
                    let dst_idx = (y * crop_size + x) * 3;
                    let r = rgb_pixels[src_idx];
                    let g = rgb_pixels[src_idx + 1];
                    let b = rgb_pixels[src_idx + 2];

                    let linear_vsf = if codes != AvatarCodes::Profile {
                        [r, g, b].map(|c| vsf_light(c as f32 / 65536.))
                    } else if let Some(ref converter) = icc_converter {
                        convert_pixel_linear_u16(r, g, b, converter)
                    } else {
                        // No ICC profile - assume sRGB (legacy but needed for compatibility)
                        #[allow(deprecated)]
                        {
                            use vsf::colour::convert::apply_matrix_3x3_f32;
                            use vsf::colour::legacy::convert::linearize_srgb;
                            use vsf::colour::SRGB2VSF_RGB;
                            let r_lin = linearize_srgb(r as f32 / 65536.);
                            let g_lin = linearize_srgb(g as f32 / 65536.);
                            let b_lin = linearize_srgb(b as f32 / 65536.);
                            apply_matrix_3x3_f32(&SRGB2VSF_RGB, &[r_lin, g_lin, b_lin])
                        }
                    };

                    linear_vsf_cropped[dst_idx] = linear_vsf[0];
                    linear_vsf_cropped[dst_idx + 1] = linear_vsf[1];
                    linear_vsf_cropped[dst_idx + 2] = linear_vsf[2];
                }
            }
        }
        _ => {
            // 8-bit image (or convert to 8-bit)
            let rgb_img = img.to_rgb8();
            let rgb_pixels = rgb_img.as_raw();
            for y in 0..crop_size {
                for x in 0..crop_size {
                    let src_idx = ((crop_y + y) * orig_width + (crop_x + x)) * 3;
                    let dst_idx = (y * crop_size + x) * 3;
                    let r = rgb_pixels[src_idx];
                    let g = rgb_pixels[src_idx + 1];
                    let b = rgb_pixels[src_idx + 2];

                    let linear_vsf = if codes != AvatarCodes::Profile {
                        [r, g, b].map(|c| vsf_light(c as f32 / 256.))
                    } else if let Some(ref converter) = icc_converter {
                        convert_pixel_linear(r, g, b, converter)
                    } else {
                        // No ICC profile - assume sRGB (legacy but needed for compatibility)
                        #[allow(deprecated)]
                        {
                            use vsf::colour::convert::apply_matrix_3x3_f32;
                            use vsf::colour::legacy::convert::linearize_srgb_u8;
                            use vsf::colour::SRGB2VSF_RGB;
                            let r_lin = linearize_srgb_u8(r);
                            let g_lin = linearize_srgb_u8(g);
                            let b_lin = linearize_srgb_u8(b);
                            apply_matrix_3x3_f32(&SRGB2VSF_RGB, &[r_lin, g_lin, b_lin])
                        }
                    };

                    linear_vsf_cropped[dst_idx] = linear_vsf[0];
                    linear_vsf_cropped[dst_idx + 1] = linear_vsf[1];
                    linear_vsf_cropped[dst_idx + 2] = linear_vsf[2];
                }
            }
        }
    }

    // The art frame: each pixel's light times its opacity, onto black in linear light (the colour a transparent pixel stores means nothing).
    if let Some(a) = &alpha {
        for y in 0..crop_size {
            for x in 0..crop_size {
                let k = a[(crop_y + y) * orig_width + crop_x + x];
                let at = (y * crop_size + x) * 3;
                for v in &mut linear_vsf_cropped[at..at + 3] {
                    *v *= k;
                }
            }
        }
    }

    // Resize in linear space using Lanczos3
    let mut linear_vsf_resized = vec![0.0f32; size * size * 3];
    let mut resizer = resize::new(
        crop_size,
        crop_size,
        size,
        size,
        resize::Pixel::RGBF32,
        Lanczos3,
    )
    .map_err(|e| format!("Failed to create resizer: {:?}", e))?;

    resizer
        .resize(linear_vsf_cropped.as_rgb(), linear_vsf_resized.as_rgb_mut())
        .map_err(|e| format!("Failed to resize: {:?}", e))?;

    // THE PRE-CROPPED SQUARE (the owner 2026-11-17: "keep it square but just cut it to black with a 3px expand"): the picture is kept out to the circle grown by 3 pixels and is black past it, so the encoder spends nothing on corners no screen shows; no edge is baked in here, the circle is cut at the size each screen draws it (draw_avatar).
    let mut vsf_rgb_f32 = vec![0.0f32; size * size * 3];
    let half = (size / 2) as f32;
    let keep = half + 3.;
    let keep2 = keep * keep;

    for y in 0..size {
        for x in 0..size {
            let idx = (y * size + x) * 3;

            // Distance from the centre of the square, pixel centres.
            let dx = x as f32 + 0.5 - half;
            let dy = y as f32 + 0.5 - half;

            // Past the grown circle: black (left at zero).
            if dx * dx + dy * dy > keep2 {
                continue;
            }

            let masked_linear = [
                linear_vsf_resized[idx],
                linear_vsf_resized[idx + 1],
                linear_vsf_resized[idx + 2],
            ];

            // Apply VSF gamma 2 encoding .max(0.) prevents NaN from sqrt() - Lanczos3 ringing can produce negatives
            vsf_rgb_f32[idx] = delinearize_gamma2(masked_linear[0].max(0.)); // the algorithm: out-of-gamut channels come out of the matrix negative, and the gamma curve's √ is undefined there
            vsf_rgb_f32[idx + 1] = delinearize_gamma2(masked_linear[1].max(0.)); // (gamut floor — see above)
            vsf_rgb_f32[idx + 2] = delinearize_gamma2(masked_linear[2].max(0.)); // (gamut floor — see above)
        }
    }

    Ok(vsf_rgb_f32)
}

/// Extract ICC profile from image data
fn extract_icc_profile(image_data: &[u8]) -> Result<Option<Vec<u8>>, String> {
    // Try JPEG first
    if let Ok(jpeg) = Jpeg::from_bytes(image_data.to_vec().into()) {
        if let Some(icc) = jpeg.icc_profile() {
            return Ok(Some(icc.to_vec()));
        }
    }

    // Try PNG
    if let Ok(png) = Png::from_bytes(image_data.to_vec().into()) {
        if let Some(icc) = png.icc_profile() {
            return Ok(Some(icc.to_vec()));
        }
    }

    // Try TIFF - ICC profile is in tag 34675 (InterColorProfile)
    if let Some(icc) = extract_tiff_icc(image_data) {
        return Ok(Some(icc));
    }

    // No ICC profile found - will assume sRGB
    Ok(None)
}

/// Extract ICC profile from TIFF image data TIFF stores ICC in tag 34675 (InterColorProfile / 0x8773)
fn extract_tiff_icc(data: &[u8]) -> Option<Vec<u8>> {
    // Check TIFF magic bytes
    if data.len() < 8 {
        return None;
    }

    let (big_endian, magic) = match &data[0..4] {
        [b'I', b'I', 0x2A, 0x00] => (false, true), // Little-endian
        [b'M', b'M', 0x00, 0x2A] => (true, true),  // Big-endian
        _ => (false, false),
    };

    if !magic {
        return None;
    }

    // Helper to read u16/u32 based on endianness
    let read_u16 = |offset: usize| -> u16 {
        if big_endian {
            u16::from_be_bytes([data[offset], data[offset + 1]])
        } else {
            u16::from_le_bytes([data[offset], data[offset + 1]])
        }
    };

    let read_u32 = |offset: usize| -> u32 {
        if big_endian {
            u32::from_be_bytes([
                data[offset],
                data[offset + 1],
                data[offset + 2],
                data[offset + 3],
            ])
        } else {
            u32::from_le_bytes([
                data[offset],
                data[offset + 1],
                data[offset + 2],
                data[offset + 3],
            ])
        }
    };

    // Get IFD offset
    let ifd_offset = read_u32(4) as usize;
    if ifd_offset + 2 > data.len() {
        return None;
    }

    // Read number of directory entries
    let num_entries = read_u16(ifd_offset) as usize;
    let entries_start = ifd_offset + 2;

    // Each entry is 12 bytes
    for i in 0..num_entries {
        let entry_offset = entries_start + i * 12;
        if entry_offset + 12 > data.len() {
            break;
        }

        let tag = read_u16(entry_offset);

        // Tag 34675 (0x8773) = InterColorProfile (ICC)
        if tag == 34675 {
            let count = read_u32(entry_offset + 4) as usize;
            let value_offset = read_u32(entry_offset + 8) as usize;

            // ICC profile data is at value_offset with length count
            if value_offset + count <= data.len() {
                return Some(data[value_offset..value_offset + count].to_vec());
            }
        }
    }

    None
}

/// Parse ICC profile into fast per-pixel converter
fn parse_icc_converter(icc_profile: &[u8]) -> Result<IccColourConverter, String> {
    use icc_profile::{Data, DecodedICCProfile, ICCNumber};
    use vsf::colour::XYZ2VSF_RGB;

    // Parse ICC profile and extract tags
    let icc_vec = icc_profile.to_vec();
    let profile = DecodedICCProfile::new(&icc_vec)
        .map_err(|e| format!("Failed to parse ICC profile: {:?}", e))?;

    // Extract RGB→XYZ matrix from rXYZ, gXYZ, bXYZ tags
    let r_xyz = match profile.tags.get("rXYZ") {
        Some(Data::XYZNumber(xyz)) => [xyz.x.as_f32(), xyz.y.as_f32(), xyz.z.as_f32()],
        Some(Data::XYZNumberArray(arr)) if !arr.is_empty() => {
            let xyz = &arr[0];
            [xyz.x.as_f32(), xyz.y.as_f32(), xyz.z.as_f32()]
        }
        _ => return Err("ICC profile missing rXYZ tag".to_string()),
    };
    let g_xyz = match profile.tags.get("gXYZ") {
        Some(Data::XYZNumber(xyz)) => [xyz.x.as_f32(), xyz.y.as_f32(), xyz.z.as_f32()],
        Some(Data::XYZNumberArray(arr)) if !arr.is_empty() => {
            let xyz = &arr[0];
            [xyz.x.as_f32(), xyz.y.as_f32(), xyz.z.as_f32()]
        }
        _ => return Err("ICC profile missing gXYZ tag".to_string()),
    };
    let b_xyz = match profile.tags.get("bXYZ") {
        Some(Data::XYZNumber(xyz)) => [xyz.x.as_f32(), xyz.y.as_f32(), xyz.z.as_f32()],
        Some(Data::XYZNumberArray(arr)) if !arr.is_empty() => {
            let xyz = &arr[0];
            [xyz.x.as_f32(), xyz.y.as_f32(), xyz.z.as_f32()]
        }
        _ => return Err("ICC profile missing bXYZ tag".to_string()),
    };

    // Build ICC_RGB→XYZ matrix (column-major format like VSF)
    let icc_to_xyz = [
        r_xyz[0], r_xyz[1], r_xyz[2], g_xyz[0], g_xyz[1], g_xyz[2], b_xyz[0], b_xyz[1], b_xyz[2],
    ];

    // Pre-compute XYZ→VSF_RGB matrix (just copy, no transformation needed)
    let xyz_to_vsf = XYZ2VSF_RGB;

    // Extract and parse TRC curves
    let r_trc = parse_trc_curve(profile.tags.get("rTRC"))?;
    let g_trc = parse_trc_curve(profile.tags.get("gTRC"))?;
    let b_trc = parse_trc_curve(profile.tags.get("bTRC"))?;

    Ok(IccColourConverter {
        icc_to_xyz,
        xyz_to_vsf,
        r_trc,
        g_trc,
        b_trc,
    })
}

/// Parse TRC curve from ICC profile tag data
fn parse_trc_curve(trc: Option<&icc_profile::Data>) -> Result<TrcCurve, String> {
    use icc_profile::{Data, ICCNumber};

    match trc {
        Some(Data::Curve(curve)) => {
            if curve.is_empty() {
                // Empty curve = linear (identity)
                Ok(TrcCurve::Linear)
            } else if curve.len() == 1 {
                // Single entry = simple gamma (stored as gamma * 256)
                let gamma = curve[0] as f32 / 256.;
                Ok(TrcCurve::Gamma(gamma))
            } else {
                // Full LUT - pre-normalize to 0-1 range
                let normalized: Vec<f32> = curve.iter().map(|&v| v as f32 / 65535.).collect();
                Ok(TrcCurve::Lut(normalized))
            }
        }
        Some(Data::ParametricCurve(param)) => {
            // Store parametric curve parameters
            let vals: Vec<f32> = param.vals.iter().map(|v| v.as_f32()).collect();
            Ok(TrcCurve::Parametric {
                funtion_type: param.funtion_type,
                vals,
            })
        }
        None => {
            // No TRC - assume gamma 2.2 as fallback
            Ok(TrcCurve::Gamma(2.2))
        }
        _ => Err("Unsupported TRC type in ICC profile".to_string()),
    }
}

/// Apply TRC curve to linearize a normalized [0,1] value
#[inline]
fn apply_trc_normalized(normalized: f32, trc: &TrcCurve) -> f32 {
    match trc {
        TrcCurve::Linear => normalized,
        TrcCurve::Gamma(gamma) => normalized.powf(*gamma),
        TrcCurve::Lut(lut) => {
            // Interpolate in pre-normalized LUT
            let index = normalized * (lut.len() - 1) as f32;
            let i0 = index.floor() as usize;
            let i1 = (i0 + 1).min(lut.len() - 1); // the algorithm: linear interpolation holds the table's last value at its top end
            let frac = index - i0 as f32;
            lut[i0] + (lut[i1] - lut[i0]) * frac
        }
        TrcCurve::Parametric { funtion_type, vals } => {
            // Apply parametric curve formula
            match funtion_type {
                0x0000 => {
                    // Y = X^gamma
                    normalized.powf(vals[0])
                }
                0x0001 => {
                    // Y = (aX + b)^gamma if X >= -b/a, else 0
                    let gamma = vals[0];
                    let a = vals[1];
                    let b = vals[2];
                    if normalized >= -b / a {
                        (a * normalized + b).powf(gamma)
                    } else {
                        0.0
                    }
                }
                0x0002 => {
                    // Y = (aX + b)^gamma + c if X >= -b/a, else c
                    let gamma = vals[0];
                    let a = vals[1];
                    let b = vals[2];
                    let c = vals[3];
                    if normalized >= -b / a {
                        (a * normalized + b).powf(gamma) + c
                    } else {
                        c
                    }
                }
                0x0003 => {
                    // Y = (aX + b)^gamma if X >= d, else cX
                    let gamma = vals[0];
                    let a = vals[1];
                    let b = vals[2];
                    let c = vals[3];
                    let d = vals[4];
                    if normalized >= d {
                        (a * normalized + b).powf(gamma)
                    } else {
                        c * normalized
                    }
                }
                0x0004 => {
                    // Y = (aX + b)^gamma + e if X >= d, else cX + f
                    let gamma = vals[0];
                    let a = vals[1];
                    let b = vals[2];
                    let c = vals[3];
                    let d = vals[4];
                    let e = vals[5];
                    let f = vals[6];
                    if normalized >= d {
                        (a * normalized + b).powf(gamma) + e
                    } else {
                        c * normalized + f
                    }
                }
                _ => normalized, // Unsupported - fallback to linear
            }
        }
    }
}

/// Fast per-pixel conversion from ICC RGB (u8) to linear VSF RGB
#[inline]
fn convert_pixel_linear(r: u8, g: u8, b: u8, converter: &IccColourConverter) -> [f32; 3] {
    use vsf::colour::convert::apply_matrix_3x3_f32;

    // Linearize using TRC curves (normalize u8 to [0,1])
    let r_lin = apply_trc_normalized(r as f32 / 255., &converter.r_trc);
    let g_lin = apply_trc_normalized(g as f32 / 255., &converter.g_trc);
    let b_lin = apply_trc_normalized(b as f32 / 255., &converter.b_trc);

    // Apply ICC_RGB → XYZ matrix
    let xyz = apply_matrix_3x3_f32(&converter.icc_to_xyz, &[r_lin, g_lin, b_lin]);

    // Apply XYZ → VSF_RGB matrix Clamp negative values: out-of-gamut colors can produce negatives, but negative light intensity is physically impossible. This prevents NaN from sqrt() in delinearize_gamma2.
    let vsf = apply_matrix_3x3_f32(&converter.xyz_to_vsf, &xyz);
    [vsf[0].max(0.), vsf[1].max(0.), vsf[2].max(0.)] // the algorithm: a gamut floor before gamma, as above
}

/// Fast per-pixel conversion from ICC RGB (u16) to linear VSF RGB
#[inline]
fn convert_pixel_linear_u16(r: u16, g: u16, b: u16, converter: &IccColourConverter) -> [f32; 3] {
    use vsf::colour::convert::apply_matrix_3x3_f32;

    // Linearize using TRC curves (normalize u16 to [0,1])
    let r_lin = apply_trc_normalized(r as f32 / 65536., &converter.r_trc);
    let g_lin = apply_trc_normalized(g as f32 / 65536., &converter.g_trc);
    let b_lin = apply_trc_normalized(b as f32 / 65536., &converter.b_trc);

    // Apply ICC_RGB → XYZ matrix
    let xyz = apply_matrix_3x3_f32(&converter.icc_to_xyz, &[r_lin, g_lin, b_lin]);

    // Apply XYZ → VSF_RGB matrix Clamp negative values: out-of-gamut colors can produce negatives, but negative light intensity is physically impossible. This prevents NaN from sqrt() in delinearize_gamma2.
    let vsf = apply_matrix_3x3_f32(&converter.xyz_to_vsf, &xyz);
    [vsf[0].max(0.), vsf[1].max(0.), vsf[2].max(0.)] // (gamut floor — see above)
}

/// Encodes VSF RGB f32 data as AV1 using rav1e (optimized for f32 pipeline)
fn encode_av1(rgb_data: &[f32], size: usize) -> Result<Vec<u8>, String> {
    encode_av1_wh(rgb_data, size, size, 32)
}

/// The width × height form (typed attachments 2026-09-10: preview blobs are the source's aspect, not a square): γ2 VSF RGB f32 triples, row-major, EVEN dims (4:2:0 chroma — the caller crops an odd edge). `quantizer` = rav1e's base q (32 = the avatar's; higher = smaller).
pub fn encode_av1_wh(rgb_data: &[f32], w: usize, h: usize, quantizer: usize) -> Result<Vec<u8>, String> {
    if w == 0 || h == 0 || w % 2 != 0 || h % 2 != 0 || rgb_data.len() < w * h * 3 {
        return Err(format!("encode_av1_wh: bad geometry {w}×{h} for {} samples", rgb_data.len()));
    }
    let enc_cfg = EncoderConfig {
        width: w,
        height: h,
        bit_depth: 8,
        chroma_sampling: ChromaSampling::Cs420,
        time_base: Rational::new(1, 1),
        low_latency: true,
        speed_settings: SpeedSettings::from_preset(6),
        quantizer,
        min_quantizer: 0,
        ..Default::default()
    };
    let cfg = Config::new().with_encoder_config(enc_cfg);
    let mut ctx: Context<u8> = cfg
        .new_context()
        .map_err(|e| format!("Failed to create rav1e context: {}", e))?;
    let mut frame = ctx.new_frame();
    let mut y_plane = vec![0u8; w * h];
    for i in 0..(w * h) {
        let idx = i * 3;
        let y = (rgb_data[idx] + 2. * rgb_data[idx + 1] + rgb_data[idx + 2]) / 4.;
        y_plane[i] = (y * 255.) as u8; // the `as` cast saturates on its own (float→int casts clamp to the target range and send NaN to 0)
    }
    frame.planes[0].copy_from_raw_u8(&y_plane, w, 1);
    let (cw, ch) = (w / 2, h / 2);
    let mut cb_plane = vec![128u8; cw * ch];
    let mut cr_plane = vec![128u8; cw * ch];
    for cy in 0..ch {
        for cx in 0..cw {
            let (y0, x0) = (cy * 2, cx * 2);
            let idx = [(y0 * w + x0) * 3, (y0 * w + x0 + 1) * 3, ((y0 + 1) * w + x0) * 3, ((y0 + 1) * w + x0 + 1) * 3];
            let r = idx.iter().map(|&i| rgb_data[i]).sum::<f32>() / 4.;
            let g = idx.iter().map(|&i| rgb_data[i + 1]).sum::<f32>() / 4.;
            let b = idx.iter().map(|&i| rgb_data[i + 2]).sum::<f32>() / 4.;
            let y = (r + 2. * g + b) / 4.;
            // the `as` cast saturates on its own (float→int casts clamp to the target range and send NaN to 0).
            cb_plane[cy * cw + cx] = (((b - y) / 2. + 0.5) * 255.) as u8;
            cr_plane[cy * cw + cx] = (((r - y) / 2. + 0.5) * 255.) as u8;
        }
    }
    frame.planes[1].copy_from_raw_u8(&cb_plane, cw, 1);
    frame.planes[2].copy_from_raw_u8(&cr_plane, cw, 1);
    ctx.send_frame(frame).map_err(|e| format!("Failed to send frame: {}", e))?;
    ctx.flush();
    let mut output = Vec::new();
    loop {
        match ctx.receive_packet() {
            Ok(packet) => output.extend_from_slice(&packet.data),
            Err(EncoderStatus::LimitReached) => break,
            Err(EncoderStatus::Encoded | EncoderStatus::NeedMoreData) => continue,
            Err(e) => return Err(format!("Encoding error: {:?}", e)),
        }
    }
    if output.is_empty() {
        return Err("AV1 encoder produced no output".to_string());
    }
    Ok(output)
}

/// The square avatar encoder, kept as the thin wrapper it always was (256×256, q 32).
#[allow(dead_code)]
fn encode_av1_square_legacy(rgb_data: &[f32], size: usize) -> Result<Vec<u8>, String> {
    let enc_cfg = EncoderConfig {
        width: size,
        height: size,
        bit_depth: 8,
        chroma_sampling: ChromaSampling::Cs420,
        time_base: Rational::new(1, 1),
        low_latency: true,
        speed_settings: SpeedSettings::from_preset(6),
        quantizer: 32,
        min_quantizer: 0,
        ..Default::default()
    };

    let cfg = Config::new().with_encoder_config(enc_cfg);
    let mut ctx: Context<u8> = cfg
        .new_context()
        .map_err(|e| format!("Failed to create rav1e context: {}", e))?;

    let mut frame = ctx.new_frame();

    // Build Y plane - VSF luma: Y = (R + 2G + B) / 4
    let mut y_plane = vec![0u8; size * size];
    for i in 0..(size * size) {
        let idx = i * 3;
        let r = rgb_data[idx];
        let g = rgb_data[idx + 1];
        let b = rgb_data[idx + 2];
        let y = (r + 2. * g + b) / 4.;
        y_plane[i] = (y * 255.) as u8;
    }
    frame.planes[0].copy_from_raw_u8(&y_plane, size, 1);

    // Build Cb and Cr planes (4:2:0 = half width, half height) VSF: Cb = (B - Y) / 2 + 0.5, Cr = (R - Y) / 2 + 0.5
    let chroma_size = size / 2;
    let mut cb_plane = vec![128u8; chroma_size * chroma_size];
    let mut cr_plane = vec![128u8; chroma_size * chroma_size];

    for cy in 0..chroma_size {
        for cx in 0..chroma_size {
            // Average 2×2 block
            let y0 = cy * 2;
            let x0 = cx * 2;
            let idx00 = (y0 * size + x0) * 3;
            let idx01 = (y0 * size + x0 + 1) * 3;
            let idx10 = ((y0 + 1) * size + x0) * 3;
            let idx11 = ((y0 + 1) * size + x0 + 1) * 3;

            let r = (rgb_data[idx00] + rgb_data[idx01] + rgb_data[idx10] + rgb_data[idx11]) / 4.;
            let g = (rgb_data[idx00 + 1]
                + rgb_data[idx01 + 1]
                + rgb_data[idx10 + 1]
                + rgb_data[idx11 + 1])
                / 4.;
            let b = (rgb_data[idx00 + 2]
                + rgb_data[idx01 + 2]
                + rgb_data[idx10 + 2]
                + rgb_data[idx11 + 2])
                / 4.;

            let y = (r + 2. * g + b) / 4.;
            let cb = (b - y) / 2. + 0.5;
            let cr = (r - y) / 2. + 0.5;

            cb_plane[cy * chroma_size + cx] = (cb * 255.) as u8;
            cr_plane[cy * chroma_size + cx] = (cr * 255.) as u8;
        }
    }

    frame.planes[1].copy_from_raw_u8(&cb_plane, chroma_size, 1);
    frame.planes[2].copy_from_raw_u8(&cr_plane, chroma_size, 1);

    ctx.send_frame(frame)
        .map_err(|e| format!("Failed to send frame: {}", e))?;
    ctx.flush();

    // Receive encoded packets
    let mut output = Vec::new();
    loop {
        match ctx.receive_packet() {
            Ok(packet) => output.extend_from_slice(&packet.data),
            Err(EncoderStatus::LimitReached) => break,
            Err(EncoderStatus::Encoded | EncoderStatus::NeedMoreData) => continue,
            Err(e) => return Err(format!("Encoding error: {:?}", e)),
        }
    }

    if output.is_empty() {
        return Err("AV1 encoder produced no output".to_string());
    }

    Ok(output)
}

/// Decodes an AV1-compressed avatar back to VSF RGB
///
/// # Arguments
/// * `av1_data` - Raw AV1 OBU bitstream
///
/// # Returns (width, height, RGB pixel data in VSF RGB colourspace)
pub fn decode_avatar(av1_data: &[u8]) -> Result<(usize, usize, Vec<u8>), String> {
    use rav1d::include::dav1d::data::Dav1dData;
    use rav1d::include::dav1d::dav1d::{Dav1dContext, Dav1dSettings};
    use rav1d::include::dav1d::headers::DAV1D_PIXEL_LAYOUT_I420;
    use rav1d::include::dav1d::picture::Dav1dPicture;
    use rav1d::src::lib::{dav1d_close, dav1d_data_create, dav1d_data_unref, dav1d_default_settings, dav1d_get_picture, dav1d_open, dav1d_picture_unref, dav1d_send_data};
    use std::ptr::NonNull;

    /// The largest picture decoded here, in pixels: avatars are 256 square and previews at most 512 on an edge, so 2048 square is far above any we make. rav1d's own default is unlimited, and a few hundred bytes of AV1 can declare 65536 square (security audit UPW-005).
    const FRAME_SIZE_LIMIT: u32 = 1 << 22;
    /// Send/drain rounds before giving up: a one-picture stream needs two or three; a stream that never yields one ends here instead of spinning (security audit UPW-005).
    const MAX_ROUNDS: u32 = 1 << 6;

    let mut settings = std::mem::MaybeUninit::<Dav1dSettings>::uninit();
    unsafe { dav1d_default_settings(NonNull::new(settings.as_mut_ptr()).unwrap()) };
    let mut settings = unsafe { settings.assume_init() };
    settings.frame_size_limit = FRAME_SIZE_LIMIT;
    // One thread and no frame delay: a picture is out as soon as its data is in, so "all data sent and nothing to get" really means nothing is coming.
    settings.n_threads = 1;
    settings.max_frame_delay = 1;

    let mut ctx: Option<Dav1dContext> = None;
    let result = unsafe { dav1d_open(NonNull::new(&mut ctx as *mut _), NonNull::new(&settings as *const _ as *mut _)) };
    if result.0 < 0 {
        return Err(format!("dav1d_open failed: {}", result.0));
    }
    let ctx = ctx.ok_or("dav1d_open returned null context")?;

    let mut data = Dav1dData::default();
    let data_ptr = unsafe { dav1d_data_create(NonNull::new(&mut data), av1_data.len()) };
    if data_ptr.is_null() {
        unsafe { dav1d_close(NonNull::new(&mut Some(ctx) as *mut _)) };
        return Err("dav1d_data_create failed".to_string());
    }
    unsafe {
        std::ptr::copy_nonoverlapping(av1_data.as_ptr(), data_ptr, av1_data.len());
    }

    // dav1d returns negated errno; EAGAIN is platform-specific (Linux 11, macOS/BSD 35) and rav1d passes the host's value through, so it is compared against libc::EAGAIN, never a literal.
    let eagain = -(libc::EAGAIN as i32);

    // THE CANONICAL LOOP (security audit UPW-005): send what is left; whether or not the decoder took it all, ask for a picture. The old loop retried a send that answered EAGAIN without ever draining (rav1d answers EAGAIN while a picture waits), and retried a get forever on a stream that holds no picture — both spun a core for good.
    let mut pic = Dav1dPicture::default();
    let mut outcome: Result<(), String> = Err("no picture in the stream".to_string());
    for _ in 0..MAX_ROUNDS {
        if data.sz > 0 {
            let sent = unsafe { dav1d_send_data(Some(ctx), NonNull::new(&mut data)) };
            if sent.0 < 0 && sent.0 != eagain {
                outcome = Err(format!("dav1d_send_data failed: {}", sent.0));
                break;
            }
        }
        let got = unsafe { dav1d_get_picture(Some(ctx), NonNull::new(&mut pic)) };
        if got.0 == 0 {
            outcome = Ok(());
            break;
        }
        if got.0 != eagain {
            outcome = Err(format!("dav1d_get_picture failed: {}", got.0));
            break;
        }
        // Everything sent and still nothing to get: with no threads and no frame delay, nothing is coming.
        if data.sz == 0 {
            break;
        }
    }

    // One cleanup for every exit: whatever data is unsent, the picture if one came, the context.
    let finish = |pic: &mut Dav1dPicture, data: &mut Dav1dData, had_pic: bool| unsafe {
        dav1d_data_unref(NonNull::new(data));
        if had_pic {
            dav1d_picture_unref(NonNull::new(pic));
        }
        dav1d_close(NonNull::new(&mut Some(ctx) as *mut _));
    };
    if let Err(e) = outcome {
        finish(&mut pic, &mut data, false);
        return Err(e);
    }

    let width = pic.p.w as usize;
    let height = pic.p.h as usize;
    // Only the 8-bit 4:2:0 pictures our encoder makes are read: the conversion below indexes the chroma planes at half resolution and one byte per sample, which a 4:0:0 (no chroma planes), 4:4:4 or high-bit-depth stream would not match.
    let planes = (pic.data[0], pic.data[1], pic.data[2]);
    let (Some(y_plane), Some(u_plane), Some(v_plane)) = planes else {
        finish(&mut pic, &mut data, true);
        return Err("picture has no chroma planes".to_string());
    };
    if pic.p.layout != DAV1D_PIXEL_LAYOUT_I420 || pic.p.bpc != 8 {
        finish(&mut pic, &mut data, true);
        return Err(format!("picture is not 8-bit 4:2:0 (bpc {})", pic.p.bpc));
    }
    let stride_y = pic.stride[0] as usize;
    let stride_uv = pic.stride[1] as usize;
    let y_ptr = y_plane.as_ptr() as *const u8;
    let u_ptr = u_plane.as_ptr() as *const u8;
    let v_ptr = v_plane.as_ptr() as *const u8;

    // Convert YUV 4:2:0 to RGB using VSF colour formulas VSF: Y = (R + 2G + B) / 4, Cb = (B - Y) / 2 + 0.5, Cr = (R - Y) / 2 + 0.5 Inverse: B = 2*(Cb - 0.5) + Y, R = 2*(Cr - 0.5) + Y, G = (4*Y - R - B) / 2
    let mut rgb = vec![0u8; width * height * 3];

    for y in 0..height {
        for x in 0..width {
            let y_val = unsafe { *y_ptr.add(y * stride_y + x) } as f32 / 255.0;
            let u_val = unsafe { *u_ptr.add((y / 2) * stride_uv + (x / 2)) } as f32 / 255.0;
            let v_val = unsafe { *v_ptr.add((y / 2) * stride_uv + (x / 2)) } as f32 / 255.0;

            // VSF inverse: Cb/Cr are centered at 0.5
            let cb = u_val - 0.5;
            let cr = v_val - 0.5;

            // R = Y + 2*Cr, B = Y + 2*Cb, G = (4*Y - R - B) / 2
            // WHY: R and B are GAMUT-CLIPPED before G is solved from them — a decoded Y/Cb/Cr can name a colour outside the RGB cube.
            // PROOF: G = (4Y − R − B)/2 must use the clipped R and B, or G drifts to compensate for red and blue the pixel cannot show; this clip is the conversion, not a guard.
            let r = (y_val + 2.0 * cr).clamp(0.0, 1.0);
            let b = (y_val + 2.0 * cb).clamp(0.0, 1.0);
            let g: f32 = (4.0 * y_val - r - b) / 2.0; // only ever cast below, and the cast saturates

            let idx = (y * width + x) * 3;
            rgb[idx] = (r * 255.0) as u8;
            rgb[idx + 1] = (g * 255.0) as u8;
            rgb[idx + 2] = (b * 255.0) as u8;
        }
    }

    finish(&mut pic, &mut data, true);
    Ok((width, height, rgb))
}

/// Android data directory (set at init time)
#[cfg(target_os = "android")]
static ANDROID_DATA_DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Set the Android data directory (called from JNI init)
#[cfg(target_os = "android")]
pub fn set_android_data_dir(path: String) {
    // The first directory set wins; a later one is refused and dropped.
    drop(ANDROID_DATA_DIR.set(path));
}

/// Get the Android data directory (for use by other modules)
#[cfg(target_os = "android")]
pub fn get_android_data_dir() -> Option<std::path::PathBuf> {
    ANDROID_DATA_DIR.get().map(|s| std::path::PathBuf::from(s))
}

/// Load avatar from the local vault by handle. Returns None if not cached locally.
pub fn load_cached_avatar(
    handle: &str,
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Option<(usize, Vec<u8>)> {
    load_cached_avatar_from_seed(&crate::types::Handle::to_identity_seed(handle), storage)
}

/// Cheap "is this avatar in the local vault?" probe — a raw `read_addr` (reads the ~17KB encrypted AV1 blob off disk) with NO decrypt and NO AV1 decode. Lets the avatar sweep serve a cached avatar from the vault (a local-first `spawn_avatar_download`) instead of firing a redundant P2P/FGTW request for it every launch. The decode still happens on the background load; this only decides local-vs-network.
pub fn has_cached_avatar_from_seed(
    identity_seed: &[u8; 32],
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> bool {
    let addr = crate::storage::vault_key("avatar", identity_seed);
    matches!(storage.read_addr(&addr), Ok(Some(_)))
}

/// `load_cached_avatar` from the already-derived `identity_seed`. String-free owner path. The avatar VSF lives in the vault at `vault_key("avatar", identity_seed)` — no filesystem file, no base64 filename, the 32-byte address goes straight to the vault.
pub fn load_cached_avatar_from_seed(
    identity_seed: &[u8; 32],
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Option<(usize, Vec<u8>)> {
    let addr = crate::storage::vault_key("avatar", identity_seed);
    let vsf_data = match storage.read_addr(&addr) {
        Ok(Some(data)) => data,
        Ok(None) => return None,
        Err(e) => {
            crate::logf!("Avatar: vault read failed: {}", e);
            return None;
        }
    };
    crate::log("Avatar: Loading from local vault");
    match load_avatar_from_bytes_from_seed(&vsf_data, identity_seed) {
        Some(loaded) => Some(loaded),
        None => {
            // The cached bytes failed to verify/decrypt/decode — a poisoned cache (e.g. an old error frame written before the validate-before-cache fix). Evict it so the next fetch can repopulate; this self-heals already-poisoned test vaults without a nuke.
            crate::log("Avatar: cached bytes failed to decode, evicting poisoned vault entry");
            crate::log_err!(storage.delete_addr(&addr), "Avatar: evicting the poisoned vault entry");
            None
        }
    }
}

/// Cache-first load for a PINNED contact: vault blob at `vault_key("avatar", party_id)`, decrypted with the pin's AES key. Poisoned-cache eviction mirrors the seed path.
pub fn load_cached_avatar_pinned(
    party_id: &[u8; 32],
    key: &[u8; 32],
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Option<(usize, Vec<u8>)> {
    let addr = crate::storage::vault_key("avatar", party_id);
    let vsf_data = match storage.read_addr(&addr) {
        Ok(Some(data)) => data,
        Ok(None) => return None,
        Err(e) => {
            crate::logf!("Avatar: vault read failed: {}", e);
            return None;
        }
    };
    crate::log("Avatar: Loading from local vault (pinned)");
    match load_avatar_from_bytes_with_key(&vsf_data, key) {
        Some(loaded) => Some(loaded),
        None => {
            crate::log("Avatar: cached bytes failed to decode, evicting poisoned vault entry");
            crate::log_err!(storage.delete_addr(&addr), "Avatar: evicting the poisoned vault entry");
            None
        }
    }
}

/// Cache-first → FGTW download for a PINNED contact (docs/identity-profile.md): everything keys off the 64-byte pin (AES key ‖ lookup hash) + the party id as the local cache scope — no handle, no seed.
// The avatar wall is fgtw.org; ferros does not speak to it — avatars reach the phone inside the fleet and the conversation, not from the wall.
#[cfg(target_os = "ferros")]
pub fn download_avatar_pinned(_party_id: &[u8; 32], _avatar_pin: &[u8; 64], _storage: &std::sync::Arc<crate::storage::FlatStorage>) -> Option<(usize, Vec<u8>, Option<String>)> {
    None
}

#[cfg(not(target_os = "ferros"))]
pub fn download_avatar_pinned(
    party_id: &[u8; 32],
    avatar_pin: &[u8; 64],
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Option<(usize, Vec<u8>, Option<String>)> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let mut key = [0u8; 32];
    key.copy_from_slice(&avatar_pin[..32]);
    if let Some((size, px)) = load_cached_avatar_pinned(party_id, &key, storage) {
        // The cached bytes are the same pinned VSF the wall served — the name slot (if any) decrypts under the same key.
        let name = storage
            .read_addr(&crate::storage::vault_key("avatar", party_id))
            .ok()
            .flatten()
            .and_then(|bytes| avatar_name_with_key(&bytes, &key));
        return Some((size, px, name));
    }
    let storage_key = URL_SAFE_NO_PAD.encode(&avatar_pin[32..]);
    crate::logf!(
        "Avatar: Fetching pinned contact avatar from FGTW ({}...)",
        &storage_key[..8]
    );
    let get_vsf = vsf::VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .add_section(
            "avatar_get",
            vec![("key".to_string(), VsfType::d(vsf::Ascii::new(storage_key.as_str()).ok()?))],
        )
        .build()
        .ok()?;
    let response = crate::network::http::blocking()
        .post(FGTW_URL)
        .timeout(std::time::Duration::from_secs(30))
        .header("Content-Type", "application/octet-stream")
        .body(get_vsf)
        .send()
        .ok()?;
    if !response.status().is_success() {
        crate::logf!("Avatar: FGTW fetch failed ({})", response.status());
        return None;
    }
    let vsf_data = response.bytes().ok()?.to_vec();
    if fgtw::client::error_frame(&vsf_data).is_some() {
        return None; // not_found or another error frame — no avatar published
    }
    let (size, px) = load_avatar_from_bytes_with_key(&vsf_data, &key)?;
    let name = avatar_name_with_key(&vsf_data, &key);
    // Validated — cache at the party-id scope so a restart is local-first.
    if let Err(e) = storage.write_addr(&crate::storage::vault_key("avatar", party_id), &vsf_data) {
        crate::logf!("Avatar: cache write failed: {}", e);
    }
    Some((size, px, name))
}

/// Decode raw AV1 avatar bytes straight to display pixels. The scoped-blob path hands us plaintext AV1 already — the slot carried the key and the content object carried the image — so there is no VSF envelope to unwrap and no second decryption to perform, unlike the pin path where the bytes arrive still sealed.
pub fn decode_avatar_av1_to_display(av1_data: &[u8]) -> Option<(usize, Vec<u8>)> {
    let (w, h, pixels) = decode_avatar(av1_data).ok()?;
    (w == h).then_some((w, pixels))
}

/// Recover OUR OWN avatar after a local clear, from the wall copy we published.
///
/// The wall slot is addressed and keyed by the PIN (random since the pin stopped being seed-derived), while the vault copy is seed-keyed — so the old seed-addressed recovery looked in a slot nothing has written since that change and found nothing (live 2026-08-01: a device picked an avatar, then "No local avatar to serve"). Only an identity whose avatar predates the random pin still has anything in the seed slot, which is why one device recovered and the other didn't.
/// Recovery therefore fetches by pin lookup, decrypts with the pin key, and rewrites the vault in its CANONICAL seed-keyed form — so serving to a friend, re-uploading, and the local cache all behave exactly as if the avatar had just been picked on this device.
#[cfg(target_os = "ferros")]
pub fn recover_own_avatar_from_wall(_identity_seed: &[u8; 32], _avatar_pin: &[u8; 64], _storage: &std::sync::Arc<crate::storage::FlatStorage>) -> (Option<Vec<u8>>, Option<String>) {
    (None, None)
}

#[cfg(not(target_os = "ferros"))]
pub fn recover_own_avatar_from_wall(
    identity_seed: &[u8; 32],
    avatar_pin: &[u8; 64],
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> (Option<Vec<u8>>, Option<String>) {
    // Inner Option flow so `?` still works; the outer pair splits pixels from the recovered PREFERRED NAME (same pin, same blob — the reinstall heal restores both).
    let mut recovered_name: Option<String> = None;
    let pixels = (|| -> Option<Vec<u8>> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let mut pin_key = [0u8; 32];
    pin_key.copy_from_slice(&avatar_pin[..32]);
    let storage_key = URL_SAFE_NO_PAD.encode(&avatar_pin[32..]);
    crate::logf!(
        "Avatar: recovering own avatar from the wall ({}...)",
        &storage_key[..8]
    );
    let get_vsf = vsf::VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .add_section(
            "avatar_get",
            vec![("key".to_string(), VsfType::d(vsf::Ascii::new(storage_key).ok()?))],
        )
        .build()
        .ok()?;
    let response = crate::network::http::blocking()
        .post(FGTW_URL)
        .timeout(std::time::Duration::from_secs(30))
        .header("Content-Type", "application/octet-stream")
        .body(get_vsf)
        .send()
        .ok()?;
    if !response.status().is_success() {
        crate::logf!("Avatar: own-avatar fetch failed ({})", response.status());
        return None;
    }
    let vsf_data = response.bytes().ok()?.to_vec();
    if fgtw::client::error_frame(&vsf_data).is_some() {
        return None; // nothing published under this pin yet
    }
    // The wall blob carries the preferred name beside the pixels (same pin) — recover it too.
    recovered_name = avatar_name_with_key(&vsf_data, &pin_key);
    // Decrypt with the pin, then re-save under the seed — the vault's canonical form.
    let av1_data = match extract_av1_data_with_key(&vsf_data, &pin_key) {
        Ok(d) => d,
        Err(e) => {
            crate::logf!("Avatar: own-avatar decrypt failed: {}", e);
            return None;
        }
    };
    if let Err(e) = save_avatar_from_seed(&av1_data, identity_seed, storage) {
        crate::logf!("Avatar: own-avatar vault rewrite failed: {}", e);
    }
    let (w, h, pixels) = decode_avatar(&av1_data).ok()?;
    (w == h).then_some(pixels)
    })();
    (pixels, recovered_name)
}

/// Save avatar VSF bytes to the local vault by handle.
fn save_avatar_to_cache(
    handle: &str,
    vsf_data: &[u8],
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Result<(), crate::storage::StorageError> {
    save_avatar_to_cache_from_seed(
        &crate::types::Handle::to_identity_seed(handle),
        vsf_data,
        storage,
    )
}

pub fn save_avatar_to_cache_from_seed(
    identity_seed: &[u8; 32],
    vsf_data: &[u8],
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Result<(), crate::storage::StorageError> {
    let addr = crate::storage::vault_key("avatar", identity_seed);
    storage.write_addr(&addr, vsf_data)?;
    crate::log("Avatar: Cached locally in vault");
    Ok(())
}

/// Load avatar from the local vault by handle (returns None if not cached)
pub fn load_avatar(
    handle: &str,
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Option<(usize, Vec<u8>)> {
    load_cached_avatar(handle, storage)
}

/// `load_avatar` from the already-derived `identity_seed`. String-free owner path.
pub fn load_avatar_from_seed(
    identity_seed: &[u8; 32],
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Option<(usize, Vec<u8>)> {
    load_cached_avatar_from_seed(identity_seed, storage)
}

/// Load avatar from raw VSF bytes (used for both local and network avatars). Avatar data is encrypted with the identity-seed-derived key. Format: v'e'(encrypted v'a'(AV1 data))
pub fn load_avatar_from_bytes(vsf_data: &[u8], handle: &str) -> Option<(usize, Vec<u8>)> {
    load_avatar_from_bytes_from_seed(vsf_data, &crate::types::Handle::to_identity_seed(handle))
}

/// Avatar document schema: an "image" section whose "pixels" field is v'e'-wrapped (encrypted) AV1 data. The Wrapped(b'e') constraint rejects any other encoding at validation time.
fn avatar_image_schema() -> vsf::schema::SectionSchema {
    // `name` is the PREFERRED NAME riding the same pin (v'e' under the same key half) — optional both directions: schema fields are non-required by default, so pre-name blobs still parse, and pre-name readers parse-and-discard the unknown field. One pin, one wall blob, both always-shared slots.
    vsf::schema::SectionSchema::new("image")
        .field("pixels", vsf::schema::TypeConstraint::Wrapped(b'e'))
        .field("name", vsf::schema::TypeConstraint::Wrapped(b'e'))
}

/// Verified read of an avatar VSF document → the encrypted AV1 payload. Goes thru `parse_document`, so verification (hp + hb or signature) is un-skippable — tampered or anchor-less bytes never reach the decrypt step.
fn avatar_encrypted_payload(vsf_data: &[u8]) -> Result<Vec<u8>, String> {
    let section =
        vsf::schema::SectionBuilder::parse_document(avatar_image_schema(), vsf_data, None)
            .map_err(|e| format!("verified avatar parse: {}", e))?;
    section
        .get_value::<Vec<u8>>("pixels")
        .map_err(|e| format!("avatar pixels field: {}", e))
}

/// The PREFERRED NAME riding an avatar VSF, decrypted under the pin's key half. `None` when the blob predates the name slot, carries no name, or fails to decrypt — never an error (the avatar itself is unaffected). The name travels v'e'(v'a'(utf8)) exactly like the pixels, so one pin unlocks both always-shared slots.
pub fn avatar_name_with_key(vsf_data: &[u8], key: &[u8; 32]) -> Option<String> {
    let section =
        vsf::schema::SectionBuilder::parse_document(avatar_image_schema(), vsf_data, None).ok()?;
    let sealed = section.get_value::<Vec<u8>>("name").ok()?;
    let bytes = decrypt_av1_data_with_key(&sealed, key).ok()?;
    let name = String::from_utf8(bytes).ok()?;
    (!name.is_empty()).then_some(name)
}

/// `load_avatar_from_bytes` from the already-derived `identity_seed`.
pub fn load_avatar_from_bytes_from_seed(
    vsf_data: &[u8],
    identity_seed: &[u8; 32],
) -> Option<(usize, Vec<u8>)> {
    load_avatar_from_bytes_with_key(
        vsf_data,
        &derive_avatar_encryption_key_from_seed(identity_seed),
    )
}

/// `load_avatar_from_bytes` with the pinned AES key (a contact under the pin-set).
pub fn load_avatar_from_bytes_with_key(
    vsf_data: &[u8],
    key: &[u8; 32],
) -> Option<(usize, Vec<u8>)> {
    // Verified parse: hp + (hb | signature) checked before any field is trusted.
    let encrypted = match avatar_encrypted_payload(vsf_data) {
        Ok(payload) => payload,
        Err(e) => {
            crate::logf!("Avatar: {}", e);
            return None;
        }
    };

    // Decrypt to get raw AV1 data
    let av1_data = match decrypt_av1_data_with_key(&encrypted, key) {
        Ok(data) => data,
        Err(e) => {
            crate::logf!("Avatar: Decryption failed: {}", e);
            return None;
        }
    };

    // Decode AV1 to pixels (dimensions come from AV1 bitstream)
    let (width, height, pixels) = match decode_avatar(&av1_data) {
        Ok(result) => result,
        Err(e) => {
            crate::logf!("Avatar: decode_avatar failed: {}", e);
            return None;
        }
    };

    // Avatar must be square
    if width != height {
        return None;
    }

    Some((width, pixels))
}

/// Save avatar to disk as VSF by handle Uses "image" section with "pixels" field containing v'e'(encrypted v'a'(AV1)) Only people who know the handle plaintext can decrypt the avatar. Stored in avatars/ directory using handle-based storage key
pub fn save_avatar(
    av1_data: &[u8],
    handle: &str,
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Result<(), crate::storage::StorageError> {
    save_avatar_from_seed(
        av1_data,
        &crate::types::Handle::to_identity_seed(handle),
        storage,
    )
}

/// `save_avatar` from the already-derived `identity_seed`. String-free owner path.
pub fn save_avatar_from_seed(
    av1_data: &[u8],
    identity_seed: &[u8; 32],
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Result<(), crate::storage::StorageError> {
    save_avatar_from_seed_at(av1_data, identity_seed, storage, vsf::eagle_time_oscillations())
}

/// [`save_avatar_from_seed`] stamped with `at` (Eagle oscillations) instead of now. An avatar adopted from a sibling keeps the publisher's signed stamp, so the next sync sees the two as the same version rather than ours as newer (which would bounce it back and forth between devices on every boot).
pub fn save_avatar_from_seed_at(
    av1_data: &[u8],
    identity_seed: &[u8; 32],
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
    at: i64,
) -> Result<(), crate::storage::StorageError> {
    use vsf::{VsfBuilder, VsfType};

    // Encrypt AV1 data (wraps in v'a' then encrypts)
    let encrypted = encrypt_av1_data_from_seed(av1_data, identity_seed)
        .map_err(crate::storage::StorageError::Crypto)?;

    // Build VSF with v'e' wrapped encrypted payload. The default build carries hp + hb — a provenance-only doc is UNVERIFIABLE under read_verified and would be rejected on every load.
    let vsf_bytes = VsfBuilder::new()
        .creation_time_oscillations(at)
        .add_section(
            "image",
            vec![("pixels".to_string(), VsfType::v(b'e', encrypted))],
        )
        .build()
        .map_err(|e| crate::storage::StorageError::Crypto(format!("{}", e)))?;

    // Save to the vault at the identity seed's avatar address
    save_avatar_to_cache_from_seed(identity_seed, &vsf_bytes, storage)
}

#[cfg(not(target_os = "ferros"))]
use crate::network::http::SEED_HTTPS as FGTW_URL;

/// Extract AV1 data from avatar VSF (decrypts v'e' wrapper)
fn extract_av1_data_from_seed(
    vsf_bytes: &[u8],
    identity_seed: &[u8; 32],
) -> Result<Vec<u8>, String> {
    // Verified parse (hp + hb | signature) + schema validation, then decrypt.
    let encrypted = avatar_encrypted_payload(vsf_bytes)?;
    decrypt_av1_data_from_seed(&encrypted, identity_seed)
}

/// Our own avatar's AV1 from the vault (seed-keyed, verified, decrypted). `None` when there is no vault copy or it does not open.
pub fn own_avatar_av1_from_seed(identity_seed: &[u8; 32], storage: &crate::storage::FlatStorage) -> Option<Vec<u8>> {
    let bytes = storage.read_addr(&crate::storage::vault_key("avatar", identity_seed)).ok().flatten()?;
    extract_av1_data_from_seed(&bytes, identity_seed).ok()
}

/// Extract AV1 from a verified avatar VSF decrypting under an EXPLICIT key (the pin's key half) — the wire form a friend / a fleet sibling fetched.
fn extract_av1_data_with_key(vsf_bytes: &[u8], key: &[u8; 32]) -> Result<Vec<u8>, String> {
    let encrypted = avatar_encrypted_payload(vsf_bytes)?;
    decrypt_av1_data_with_key(&encrypted, key)
}

/// Validate a downloaded server avatar (PIN-encrypted wire form) and re-cache it LOCALLY in the owner's SEED form (kete-protected, owner-only). Bridges the wire's pin encryption to the local cache's seed encryption so a later local load decrypts correctly. Returns `(cached, recovered_name)`: the wall blob also carries the PREFERRED NAME under the same pin, so a reinstalled owner recovers the name beside the picture (the caller writes it back into fstate when its own `profile.name` is blank — the Theresa reinstall hole).
fn adopt_server_avatar(
    vsf_data: &[u8],
    identity_seed: &[u8; 32],
    avatar_pin: &[u8; 64],
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> (bool, Option<String>) {
    let mut key = [0u8; 32];
    key.copy_from_slice(&avatar_pin[..32]);
    let name = avatar_name_with_key(vsf_data, &key);
    // The adopted copy keeps the wall copy's own stamp: re-stamped with now, it read as newer than the wall on the next sync and was uploaded back, and every device bounced it (15 adopts and 15 publishes in one log).
    // A copy that decodes has a verified header (extract below reads it), so the stamp is there; now stands in only for a header without one.
    let at = avatar_vsf_timestamp(vsf_data).unwrap_or_else(vsf::eagle_time_oscillations);
    let cached = match extract_av1_data_with_key(vsf_data, &key) {
        Ok(av1) => save_avatar_from_seed_at(&av1, identity_seed, storage, at).is_ok(),
        Err(_) => false,
    };
    (cached, name)
}

/// Get avatar's provenance hash by handle (if cached locally) Used to include in ping/pong messages for avatar sync
pub fn get_avatar_provenance_hash(
    handle: &str,
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Option<[u8; 32]> {
    use vsf::VsfType;

    let addr = crate::storage::vault_key("avatar", &crate::types::Handle::to_identity_seed(handle));
    let vsf_data = storage.read_addr(&addr).ok()??;

    // Verified header read — a provenance hash from a doc that doesn't verify is not an identity worth advertising in ping/pong.
    let (header, _) = vsf::verification::read_verified(&vsf_data, None).ok()?;
    match header.provenance_hash {
        VsfType::hp(bytes) if bytes.len() == 32 => {
            let mut arr = [0u8; 32];
            arr.copy_from_slice(&bytes);
            Some(arr)
        }
        _ => None,
    }
}

/// Get avatar's creation timestamp (Eagle Time) from local cache Returns None if not cached or parsing fails
pub fn get_local_avatar_timestamp(
    handle: &str,
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Option<i64> {
    get_local_avatar_timestamp_from_seed(&crate::types::Handle::to_identity_seed(handle), storage)
}

/// Seed-keyed twin of [`get_local_avatar_timestamp`] — the canonical body. Reads the cached avatar VSF at `vault_key("avatar", identity_seed)` and returns its embedded eagle-time creation stamp.
pub fn get_local_avatar_timestamp_from_seed(
    identity_seed: &[u8; 32],
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Option<i64> {
    use vsf::types::EagleTime;
    use vsf::VsfType;

    let addr = crate::storage::vault_key("avatar", identity_seed);

    let vsf_data = match storage.read_addr(&addr) {
        Ok(Some(data)) => data,
        Ok(None) => {
            #[cfg(feature = "development")]
            crate::log("Avatar: No local cache in vault");
            return None;
        }
        Err(_e) => {
            #[cfg(feature = "development")]
            crate::logf!("Avatar: vault read failed: {}", _e);
            return None;
        }
    };

    // Verified header read to extract the creation timestamp. A timestamp we can't read (or that rides an unverifiable doc) is NOT a timestamp — return None, never a fabricated 0 (a zero would mean "created at the dawn of time" and would always lose the newer-wins comparison, silently clobbering a fine local avatar with the server's).
    let (header, _) = vsf::verification::read_verified(&vsf_data, None).ok()?;
    match header.creation_time {
        Some(VsfType::e(et)) => {
            let ts = EagleTime::new(et).oscillations();
            #[cfg(feature = "development")]
            crate::logf!("Avatar: Local timestamp = {}", format!("{:?}", ts));
            ts
        }
        _ => None,
    }
}

/// Derive the avatar Ed25519 keypair from device private key and handle
///
/// This creates a deterministic keypair tied to both the device identity and handle. The private key never leaves the client - only the public key is shared.
///
/// Formula: avatar_priv_seed = BLAKE3(device_private_key || handle_hash || "handle-avatar") Then derive Ed25519 keypair from that 32-byte seed.
///
/// # Arguments
/// * `device_secret` - The device's Ed25519 signing key (32 bytes) * `handle` - The user's handle string
///
/// # Returns (SigningKey, VerifyingKey) - The avatar's Ed25519 keypair
pub fn derive_avatar_keypair(
    device_secret: &SigningKey,
    handle: &str,
) -> (SigningKey, VerifyingKey) {
    derive_avatar_keypair_from_seed(
        device_secret,
        &crate::types::Handle::to_identity_seed(handle),
    )
}

/// `derive_avatar_keypair` from the already-derived `identity_seed` (= `ihi::handle_to_hash` bytes), so the owner never needs the handle string post-attest. Byte-identical to the handle path.
pub fn derive_avatar_keypair_from_seed(
    device_secret: &SigningKey,
    identity_seed: &[u8; 32],
) -> (SigningKey, VerifyingKey) {
    // Derive avatar private key seed: BLAKE3(device_priv || identity_seed || "handle-avatar")
    let mut hasher = blake3::Hasher::new();
    hasher.update(device_secret.as_bytes());
    hasher.update(identity_seed);
    hasher.update(b"handle-avatar");
    let seed = hasher.finalize();

    // Create Ed25519 keypair from seed
    let signing_key = SigningKey::from_bytes(seed.as_bytes());
    let verifying_key = signing_key.verifying_key();

    (signing_key, verifying_key)
}

/// Compute the avatar storage key from handle
///
/// This is the public URL-safe identifier for fetching avatars from FGTW. Anyone who knows a handle can compute the storage key and fetch the avatar. Formula: base64url(BLAKE3(BLAKE3(VsfType::x(handle).flatten()) || "avatar"))
///
/// # Arguments
/// * `handle` - The user's handle string
///
/// # Returns
/// Base64url-encoded 32-byte hash (no padding)
pub fn avatar_storage_key(handle: &str) -> String {
    avatar_storage_key_from_seed(&crate::types::Handle::to_identity_seed(handle))
}

/// `avatar_storage_key` from the already-derived `identity_seed`. Byte-identical to the handle path.
pub fn avatar_storage_key_from_seed(identity_seed: &[u8; 32]) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

    let mut salted = identity_seed.to_vec();
    salted.extend_from_slice(b"avatar");
    let avatar_hash = blake3::hash(&salted);
    URL_SAFE_NO_PAD.encode(avatar_hash.as_bytes())
}

/// The 64-byte avatar PIN a contact row carries (docs/identity-profile.md): AES key (32) ‖ FGTW lookup hash (32, pre-base64). Derived at first-met, before the seed drops — everything the avatar wall needs, nothing that signs.
pub fn avatar_pin_from_seed(identity_seed: &[u8; 32]) -> [u8; 64] {
    let mut pin = [0u8; 64];
    pin[..32].copy_from_slice(&derive_avatar_encryption_key_from_seed(identity_seed));
    let mut salted = identity_seed.to_vec();
    salted.extend_from_slice(b"avatar");
    pin[32..].copy_from_slice(blake3::hash(&salted).as_bytes());
    pin
}

/// Derive the avatar encryption key from handle
///
/// This key is used to encrypt avatar data so only people who know the handle plaintext can decrypt it. Formula: BLAKE3(BLAKE3(VsfType::x(handle).flatten()) || "avatar-encryption")
///
/// # Arguments
/// * `handle` - The user's handle string
///
/// # Returns 32-byte AES-256-GCM key
pub fn derive_avatar_encryption_key(handle: &str) -> [u8; 32] {
    derive_avatar_encryption_key_from_seed(&crate::types::Handle::to_identity_seed(handle))
}

/// `derive_avatar_encryption_key` from the already-derived `identity_seed`. Byte-identical to the handle path.
pub fn derive_avatar_encryption_key_from_seed(identity_seed: &[u8; 32]) -> [u8; 32] {
    let mut salted = identity_seed.to_vec();
    salted.extend_from_slice(b"avatar-encryption");
    *blake3::hash(&salted).as_bytes()
}

/// Encrypt AV1 avatar data using handle-derived key
///
/// Wraps AV1 data in v'a', then encrypts with AES-256-GCM. Format: [nonce:12][ciphertext][tag:16]
///
/// # Arguments
/// * `av1_data` - Raw AV1 OBU bitstream * `handle` - User's handle (for key derivation)
///
/// # Returns
/// Encrypted blob ready to be wrapped in v'e'
pub fn encrypt_av1_data(av1_data: &[u8], handle: &str) -> Result<Vec<u8>, String> {
    encrypt_av1_data_from_seed(av1_data, &crate::types::Handle::to_identity_seed(handle))
}

/// `encrypt_av1_data` from the already-derived `identity_seed`. Byte-compatible with the handle path.
pub fn encrypt_av1_data_from_seed(
    av1_data: &[u8],
    identity_seed: &[u8; 32],
) -> Result<Vec<u8>, String> {
    encrypt_av1_data_with_key(
        av1_data,
        &derive_avatar_encryption_key_from_seed(identity_seed),
    )
}

/// Encrypt AV1 data under an EXPLICIT key — the avatar-pin's key half — with XChaCha20-Poly1305, the SAME AEAD the rest of Photon's at-rest layer uses (kete vault, sealed log, blind blobs): constant-time in software, no AES-NI dependence on mobile. The friend-gated upload path: neither this key nor the FGTW lookup is derivable from the handle, so possession of the handle no longer decrypts the avatar (docs/identity-profile.md). Format: `[nonce:24][ciphertext+tag]` (24-byte XChaCha nonce since the 2026-08-18 migration; the decrypt read-boths the legacy 12-byte form).
pub fn encrypt_av1_data_with_key(av1_data: &[u8], key: &[u8; 32]) -> Result<Vec<u8>, String> {
    use chacha20poly1305::{aead::Aead, KeyInit, XChaCha20Poly1305};
    use rand::RngCore;

    // Build v'a' wrapped AV1 data
    let va_wrapped = encode_va_wrapper(av1_data);

    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|e| format!("Failed to create cipher: {}", e))?;

    // Generate random 24-byte nonce
    let mut nonce_bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);

    // Encrypt
    let ciphertext = cipher
        .encrypt(&nonce_bytes.into(), va_wrapped.as_ref())
        .map_err(|e| format!("Encryption failed: {}", e))?;

    // Format: [nonce:24][ciphertext+tag]
    let mut result = Vec::with_capacity(24 + ciphertext.len());
    result.extend_from_slice(&nonce_bytes);
    result.extend_from_slice(&ciphertext);

    Ok(result)
}

/// Decrypt avatar data using handle-derived key
///
/// Decrypts v'e' payload and unwraps the inner v'a' to get raw AV1 data. Format: [nonce:12][ciphertext][tag:16]
///
/// # Arguments
/// * `encrypted` - Encrypted blob (from v'e' wrapper) * `handle` - User's handle (for key derivation)
///
/// # Returns
/// Raw AV1 OBU bitstream
pub fn decrypt_av1_data(encrypted: &[u8], handle: &str) -> Result<Vec<u8>, String> {
    decrypt_av1_data_from_seed(encrypted, &crate::types::Handle::to_identity_seed(handle))
}

/// `decrypt_av1_data` from the already-derived `identity_seed`. Byte-compatible with the handle path.
pub fn decrypt_av1_data_from_seed(
    encrypted: &[u8],
    identity_seed: &[u8; 32],
) -> Result<Vec<u8>, String> {
    decrypt_av1_data_with_key(
        encrypted,
        &derive_avatar_encryption_key_from_seed(identity_seed),
    )
}

/// `decrypt_av1_data` with an explicit avatar key — the pin's first half; how a contact's avatar decrypts from the pin alone, no handle/seed. XChaCha20-Poly1305, [nonce:24][ct+tag].
pub fn decrypt_av1_data_with_key(encrypted: &[u8], key: &[u8; 32]) -> Result<Vec<u8>, String> {
    use chacha20poly1305::{aead::Aead, KeyInit, XChaCha20Poly1305, XNonce};

    if encrypted.len() < 24 + 16 {
        return Err(format!(
            "Encrypted data too short: {} bytes (need at least 40)",
            encrypted.len()
        ));
    }
    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|e| format!("Failed to create cipher: {}", e))?;
    let nonce = XNonce::try_from(&encrypted[..24]).map_err(|_| "bad nonce")?;
    let va_wrapped = cipher
        .decrypt(&nonce, &encrypted[24..])
        .map_err(|e| format!("Decryption failed: {}", e))?;
    decode_va_wrapper(&va_wrapped)
}

/// Encode raw bytes as v'a' VSF wrapper Format: 'v' 'a' [length encoding] [data]
fn encode_va_wrapper(data: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(2 + 5 + data.len());
    result.push(b'v');
    result.push(b'a');
    // Encode length using VSF length encoding (len-1, size class)
    encode_vsf_length(&mut result, data.len());
    result.extend_from_slice(data);
    result
}

/// Decode v'a' VSF wrapper to get raw bytes
fn decode_va_wrapper(wrapped: &[u8]) -> Result<Vec<u8>, String> {
    if wrapped.len() < 2 {
        return Err("v'a' wrapper too short".to_string());
    }
    if wrapped[0] != b'v' || wrapped[1] != b'a' {
        return Err(format!(
            "Expected v'a' wrapper, got {:?}{:?}",
            wrapped[0] as char, wrapped[1] as char
        ));
    }

    // Decode length
    let (len, consumed) = decode_vsf_length(&wrapped[2..])?;
    let data_start = 2 + consumed;

    if wrapped.len() < data_start + len {
        return Err(format!(
            "v'a' wrapper truncated: expected {} bytes, got {}",
            data_start + len,
            wrapped.len()
        ));
    }

    Ok(wrapped[data_start..data_start + len].to_vec())
}

/// Encode VSF length (len-1 with size class marker)
fn encode_vsf_length(buf: &mut Vec<u8>, len: usize) {
    // WHY/PROOF: a VSF length is written as len − 1, so zero is unrepresentable — a zero here is a caller bug and fails loud, where the old saturating 0 silently encoded it as a length of ONE.
    let len_minus_1 = len.checked_sub(1).expect("encode_vsf_length: a VSF length is never zero");
    if len_minus_1 <= 0xFF {
        buf.push(b'3'); // u8 size class
        buf.push(len_minus_1 as u8);
    } else if len_minus_1 <= 0xFFFF {
        buf.push(b'4'); // u16 size class
        buf.extend_from_slice(&(len_minus_1 as u16).to_le_bytes());
    } else if len_minus_1 <= 0xFFFFFFFF {
        buf.push(b'5'); // u32 size class
        buf.extend_from_slice(&(len_minus_1 as u32).to_le_bytes());
    } else {
        buf.push(b'6'); // u64 size class
        buf.extend_from_slice(&(len_minus_1 as u64).to_le_bytes());
    }
}

/// Decode VSF length encoding
fn decode_vsf_length(buf: &[u8]) -> Result<(usize, usize), String> {
    if buf.is_empty() {
        return Err("Empty length encoding".to_string());
    }

    match buf[0] {
        b'3' => {
            if buf.len() < 2 {
                return Err("Truncated u8 length".to_string());
            }
            Ok((buf[1] as usize + 1, 2))
        }
        b'4' => {
            if buf.len() < 3 {
                return Err("Truncated u16 length".to_string());
            }
            let len = u16::from_le_bytes([buf[1], buf[2]]) as usize + 1;
            Ok((len, 3))
        }
        b'5' => {
            if buf.len() < 5 {
                return Err("Truncated u32 length".to_string());
            }
            let len = u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize + 1;
            Ok((len, 5))
        }
        b'6' => {
            if buf.len() < 9 {
                return Err("Truncated u64 length".to_string());
            }
            let len = u64::from_le_bytes([
                buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8],
            ]) as usize
                + 1;
            Ok((len, 9))
        }
        _ => Err(format!("Unknown length size class: {}", buf[0] as char)),
    }
}

/// Build a signed avatar VSF for upload
///
/// Creates a VSF with:
/// - Encrypted AV1 data in "image" section with "pixels" v'e'(v'a'(AV1)) field
/// - Avatar public key (ke) in header
/// - Signature (ge) over BLAKE3(file, ge zeroed) — the canonical vsf scheme
/// - Creation timestamp for replay protection
///
/// # Arguments
/// * `av1_data` - Raw AV1 OBU bitstream (from encode_avatar_from_image) * `handle` - User's handle (for encryption key derivation) * `avatar_signing_key` - Avatar's Ed25519 signing key * `avatar_verifying_key` - Avatar's Ed25519 verifying key
///
/// # Returns
/// Complete signed VSF bytes ready for upload
pub fn build_signed_avatar_vsf(
    av1_data: &[u8],
    identity_seed: &[u8; 32],
    avatar_signing_key: &SigningKey,
    avatar_verifying_key: &VerifyingKey,
) -> Result<Vec<u8>, String> {
    build_signed_avatar_vsf_keyed(
        av1_data,
        &derive_avatar_encryption_key_from_seed(identity_seed),
        avatar_signing_key,
        avatar_verifying_key,
        None, // owner-local (seed-keyed) copy: the name lives in fstate; only the pin-keyed wire forms carry it
    )
}

/// [`build_signed_avatar_vsf`] encrypting under an EXPLICIT key (the avatar pin's key half) rather than a handle-derived one — the friend-gated upload.
pub fn build_signed_avatar_vsf_keyed(
    av1_data: &[u8],
    enc_key: &[u8; 32],
    avatar_signing_key: &SigningKey,
    avatar_verifying_key: &VerifyingKey,
    preferred_name: Option<&str>,
) -> Result<Vec<u8>, String> {
    use vsf::{VsfBuilder, VsfType};

    // Encrypt AV1 data (wraps in v'a' then encrypts) under the explicit pin key.
    let encrypted = encrypt_av1_data_with_key(av1_data, enc_key)?;

    // Build the unsigned VSF (ke set, hp/ge placeholders) — "image" section with "pixels" v'e' field for the encrypted data, plus the optional "name" slot (the preferred name, sealed under the SAME pin key) so one pin discloses both always-shared slots and a reinstalled owner recovers the name from the wall beside the picture.
    let mut fields = vec![("pixels".to_string(), VsfType::v(b'e', encrypted))];
    if let Some(name) = preferred_name.filter(|n| !n.is_empty()) {
        let sealed_name = encrypt_av1_data_with_key(name.as_bytes(), enc_key)?;
        fields.push(("name".to_string(), VsfType::v(b'e', sealed_name)));
    }
    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only(VsfType::ke(avatar_verifying_key.as_bytes().to_vec()))
        .add_section("image", fields)
        .build()?;

    // Canonical vsf signing (fills hp, then ge over BLAKE3(file, ge zeroed)) — the same scheme read_verified/verify_file_signature checks and the worker now verifies. Replaces the hand-rolled sign-the-hp-value scheme and its ge-placeholder byte scanner.
    vsf::verification::sign_file(unsigned, avatar_signing_key.as_bytes())
}

/// The avatar bytes to hand a FRIEND directly (the peer-to-peer answer to an AVATAR_REQUEST): our vault copy re-encrypted under the PIN's key half, exactly as [`upload_avatar_from_seed`] prepares the wall copy.
///
/// The two copies are keyed differently and always were: the vault holds the avatar under a SEED-derived key (only we know the seed), while a friend holds only the random pin we handed them over an authenticated pong. Serving the vault bytes verbatim therefore hands a friend a blob keyed to something they can never have — it verifies, then fails to decrypt (`aead::Error`, observed live 2026-08-01). This was invisible while the pin was seed-DERIVED, since both keys were then the same value; it broke the moment the pin became random (and friend-gated), and only on the direct path — the FGTW fallback always served the pin-encrypted wall copy, which is why avatars still appeared eventually.
pub fn avatar_vsf_for_friend(
    device_secret: &SigningKey,
    identity_seed: &[u8; 32],
    avatar_pin: &[u8; 64],
    preferred_name: Option<&str>,
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Result<Vec<u8>, String> {
    let local_vsf = storage
        .read_addr(&crate::storage::vault_key("avatar", identity_seed))
        .map_err(|e| format!("Failed to read avatar from vault: {}", e))?
        .ok_or_else(|| "No local avatar to serve".to_string())?;
    let av1_data = extract_av1_data_from_seed(&local_vsf, identity_seed)?;
    let (avatar_signing, avatar_verifying) =
        derive_avatar_keypair_from_seed(device_secret, identity_seed);
    let mut enc_key = [0u8; 32];
    enc_key.copy_from_slice(&avatar_pin[..32]);
    build_signed_avatar_vsf_keyed(
        &av1_data,
        &enc_key,
        &avatar_signing,
        &avatar_verifying,
        preferred_name,
    )
}

/// `upload_avatar` from the already-derived `identity_seed`. String-free owner path.
#[cfg(target_os = "ferros")]
pub fn upload_avatar_from_seed(_device_secret: &SigningKey, _identity_seed: &[u8; 32], _avatar_pin: &[u8; 64], _handle_proof: &[u8; 32], _preferred_name: Option<&str>, _storage: &std::sync::Arc<crate::storage::FlatStorage>) -> Result<String, String> {
    Err("no avatar wall from ferros".to_string())
}

#[cfg(not(target_os = "ferros"))]
pub fn upload_avatar_from_seed(
    device_secret: &SigningKey,
    identity_seed: &[u8; 32],
    avatar_pin: &[u8; 64],
    handle_proof: &[u8; 32],
    preferred_name: Option<&str>,
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Result<String, String> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    // Read the locally stored avatar VSF from the vault.
    let local_vsf = storage
        .read_addr(&crate::storage::vault_key("avatar", identity_seed))
        .map_err(|e| format!("Failed to read avatar from vault: {}", e))?
        .ok_or_else(|| "No local avatar to upload".to_string())?;

    // FGTW lookup = base64url of the pin's lookup half — RANDOM, not handle-derived, so a handle-knower can't even locate the blob (docs/identity-profile.md).
    let storage_key = URL_SAFE_NO_PAD.encode(&avatar_pin[32..]);

    // Extract AV1 data from local avatar VSF (verified parse + decrypt) — read_verified inside subsumes the old standalone is_original check.
    let av1_data = extract_av1_data_from_seed(&local_vsf, identity_seed)?;

    // Derive avatar keypair (content-integrity signing — stays keyed off the identity; only CONFIDENTIALITY moves to the pin).
    let (avatar_signing, avatar_verifying) =
        derive_avatar_keypair_from_seed(device_secret, identity_seed);

    // Build signed VSF for upload, re-encrypting the AV1 under the pin's KEY half (friend-gated — decryptable only by someone we handed the pin to over an authenticated pong).
    let mut enc_key = [0u8; 32];
    enc_key.copy_from_slice(&avatar_pin[..32]);
    let signed_vsf = build_signed_avatar_vsf_keyed(
        &av1_data,
        &enc_key,
        &avatar_signing,
        &avatar_verifying,
        preferred_name,
    )?;

    #[cfg(feature = "development")]
    crate::log(&crate::network::inspect::vsf_inspect(
        &signed_vsf,
        "FGTW",
        "TX",
        &format!("/avatar/{}", &storage_key[..8]),
    ));

    // Fleet authorisation: FGTW accepts the write only if the SIGNING DEVICE is a current member of this identity's fleet chain (so any fleet device can set the avatar, a stranger can't).
    // So we ensure this device is in the fleet (a first-come genesis if none exists yet), then DEVICE-sign the avatar_put envelope; the worker folds the stored chain to authorise the signer — no inclusion proof to attach.
    // (The avatar VSF inside keeps its own avatar-key signature for self-contained content integrity.)
    let device_key = crate::network::fgtw::Keypair {
        secret: device_secret.clone(),
        public: device_secret.verifying_key(),
    };
    crate::network::fgtw::fleet::ensure_member(&device_key, handle_proof, identity_seed)?;

    // Go thru the ONE VSF conduit (POST / with a named section), same as blob_put / contacts.
    // The put carries the signed avatar VSF and is itself device-signed at the header (ke/ge); FGTW checks that signing device against the folded fleet chain.
    let mut section = vsf::VsfSection::new("avatar_put");
    section.add_field("key", VsfType::d(vsf::Ascii::new(storage_key.as_str()).map_err(|e| format!("avatar key: {e}"))?));
    section.add_field("handle_proof", VsfType::hP(handle_proof.to_vec()));
    section.add_field("avatar_vsf", VsfType::v(b'e', signed_vsf));
    let unsigned_put = vsf::VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_key.public.to_bytes().to_vec()), &crate::network::fgtw::fleet::envelope_slots(&device_key.public.to_bytes()))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Build avatar_put VSF: {}", e))?;
    let put_vsf = crate::network::fgtw::fleet::sign_device_envelope(unsigned_put, &device_key.public.to_bytes(), device_secret.as_bytes())
        .map_err(|e| format!("Sign avatar_put VSF: {}", e))?;

    let response = crate::network::http::blocking()
        .post(FGTW_URL)
        .timeout(std::time::Duration::from_secs(30))
        .header("Content-Type", "application/octet-stream")
        .body(put_vsf)
        .send()
        .map_err(|e| format!("Failed to upload avatar: {}", e))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().unwrap_or_else(|_| String::new());
        return Err(format!("Avatar upload failed: {} - {}", status, body));
    }

    // The worker signals rejection (stale, bad_signature, …) as a VSF error frame at HTTP 200, so a success status alone does NOT mean the avatar published — inspect the body first, otherwise a rejection reads as "uploaded" and the real avatar never lands.
    let body = response
        .bytes()
        .map_err(|e| format!("Avatar upload: read response body: {}", e))?;
    if let Some((reason, detail)) = fgtw::client::error_frame(&body) {
        return Err(format!(
            "Avatar upload rejected by FGTW {}: {}",
            reason, detail
        ));
    }

    crate::logf!("Avatar: Uploaded to FGTW (key: {}...)", &storage_key[..8]);
    Ok(storage_key)
}

/// Download avatar from FGTW by handle
///
/// Checks local cache first, only fetches from network if not cached. Computes storage key from handle (anyone can fetch anyone's avatar). FGTW strips ke/ge from stored avatars, so we verify provenance hash only.
///
/// # Arguments
/// * `handle` - The peer's handle string
///
/// # Returns (size, pixels) if successful, None otherwise
pub fn download_avatar(
    handle: &str,
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Option<(usize, Vec<u8>)> {
    // Check local cache first (no network request needed)
    if let Some(cached) = load_cached_avatar(handle, storage) {
        return Some(cached);
    }
    fetch_avatar_tail(handle, storage)
}

/// LastRites sweep: delete this identity's avatar blob from the wall (docs/lifecycle.md). The lookup — base64url(pin[32..]) — is unlinkable to the handle_proof BY DESIGN, so the fleet purge can't find it; the departing device, which holds the pin, deletes it itself, signing with the derived avatar keypair the `avatar_auth` slot expects (the signature covers the RAW 32 lookup bytes, matching the worker's verify). Best-effort: an already-absent blob is the goal state.
#[cfg(target_os = "ferros")]
pub fn delete_avatar_blocking(_device_secret: &SigningKey, _identity_seed: &[u8; 32], _avatar_pin: &[u8; 64]) -> Result<(), String> {
    Err("no avatar wall from ferros".to_string())
}

#[cfg(not(target_os = "ferros"))]
pub fn delete_avatar_blocking(
    device_secret: &SigningKey,
    identity_seed: &[u8; 32],
    avatar_pin: &[u8; 64],
) -> Result<(), String> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    use ed25519_dalek::Signer;
    if avatar_pin.iter().all(|b| *b == 0) {
        return Ok(()); // never pinned — nothing on the wall
    }
    let (avatar_signing, avatar_verifying) =
        derive_avatar_keypair_from_seed(device_secret, identity_seed);
    let lookup = &avatar_pin[32..];
    let key = URL_SAFE_NO_PAD.encode(lookup);
    let sig = avatar_signing.sign(lookup);
    let vsf_bytes = vsf::VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only(VsfType::ke(avatar_verifying.as_bytes().to_vec()))
        .add_section(
            "avatar_delete",
            vec![
                ("key".to_string(), VsfType::d(vsf::Ascii::new(key).map_err(|e| format!("avatar key: {e}"))?)),
                (
                    "signature".to_string(),
                    VsfType::ge(sig.to_bytes().to_vec()),
                ),
            ],
        )
        .build()
        .map_err(|e| format!("Build avatar_delete VSF: {}", e))?;
    let response = crate::network::http::blocking()
        .post(FGTW_URL)
        .timeout(std::time::Duration::from_secs(30))
        .header("Content-Type", "application/octet-stream")
        .body(vsf_bytes)
        .send()
        .map_err(|e| format!("avatar_delete request: {}", e))?;
    let bytes = response.bytes().unwrap_or_default();
    if let Some((reason, detail)) = fgtw::client::error_frame(&bytes) {
        return Err(format!("{reason}: {detail}"));
    }
    Ok(())
}

#[cfg(target_os = "ferros")]
fn fetch_avatar_tail(_handle: &str, _storage: &std::sync::Arc<crate::storage::FlatStorage>) -> Option<(usize, Vec<u8>)> {
    None
}

#[cfg(not(target_os = "ferros"))]
fn fetch_avatar_tail(
    handle: &str,
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Option<(usize, Vec<u8>)> {
    // Not cached locally, fetch from FGTW
    let storage_key = avatar_storage_key(handle);
    crate::logf!(
        "Avatar: Fetching from FGTW ({}...)", // storage_key is the public lookup id; the handle is not logged
        &storage_key[..8]
    );

    // Same VSF conduit as everything else: POST / with an `avatar_get` section (server route at route_vsf_request -> handle_avatar_get). The old GET /avatar/{key} had no router arm → 404.
    let get_vsf = vsf::VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .add_section(
            "avatar_get",
            vec![("key".to_string(), VsfType::d(vsf::Ascii::new(storage_key.as_str()).ok()?))],
        )
        .build()
        .ok()?;

    let response = crate::network::http::blocking()
        .post(FGTW_URL)
        .timeout(std::time::Duration::from_secs(30))
        .header("Content-Type", "application/octet-stream")
        .body(get_vsf)
        .send()
        .ok()?;

    if !response.status().is_success() {
        crate::logf!("Avatar: FGTW returned {}", response.status());
        return None;
    }

    let vsf_data = response.bytes().ok()?;

    #[cfg(feature = "development")]
    crate::log(&crate::network::inspect::vsf_inspect(
        &vsf_data,
        "FGTW",
        "RX",
        &format!("/avatar/{}", &storage_key[..8]),
    ));

    // The worker answers every failure as a VSF error frame at HTTP 200 that PASSES is_original, so the error-frame rejection must come FIRST and separately — status() above can never catch it.
    // Expected absence ("not_found") is a quiet None; any other error frame is logged and dropped.
    if fgtw::client::is_error(&vsf_data, "not_found") {
        return None;
    }
    if let Some((reason, detail)) = fgtw::client::error_frame(&vsf_data) {
        crate::logf!("Avatar: FGTW error frame {}: {}", reason, detail);
        return None;
    }

    // Verify, decrypt, and decode (FGTW stripped ke/ge, so only provenance hash is verified).
    // Cache ONLY on full success — never persist bytes that didn't verify+decrypt+decode, or we poison the vault with a frame that then fails to decode forever.
    let decoded = load_avatar_from_bytes(&vsf_data, handle);
    if decoded.is_some() {
        crate::log_err!(save_avatar_to_cache(handle, &vsf_data, storage), "Avatar: caching the fetched avatar");
    }
    decoded
}

/// Download an avatar by IDENTITY SEED rather than handle string. Same cache-first → FGTW-fetch flow as [`download_avatar`], but keyed off the seed the caller already has (no handle string needed).
/// Used to recover the DEVICE'S OWN avatar after a local clear: the vault is empty, but the avatar was published to FGTW under our own storage key, so we pull it back (and re-cache it locally).
#[cfg(target_os = "ferros")]
pub fn download_avatar_from_seed(_identity_seed: &[u8; 32], _storage: &std::sync::Arc<crate::storage::FlatStorage>) -> Option<(usize, Vec<u8>)> {
    None
}

#[cfg(not(target_os = "ferros"))]
pub fn download_avatar_from_seed(
    identity_seed: &[u8; 32],
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> Option<(usize, Vec<u8>)> {
    if let Some(cached) = load_cached_avatar_from_seed(identity_seed, storage) {
        return Some(cached);
    }

    let storage_key = avatar_storage_key_from_seed(identity_seed);
    crate::logf!(
        "Avatar: Fetching own avatar from FGTW ({}...)",
        &storage_key[..8]
    );

    let get_vsf = vsf::VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .add_section(
            "avatar_get",
            vec![("key".to_string(), VsfType::d(vsf::Ascii::new(storage_key.as_str()).ok()?))],
        )
        .build()
        .ok()?;

    let response = crate::network::http::blocking()
        .post(FGTW_URL)
        .timeout(std::time::Duration::from_secs(30))
        .header("Content-Type", "application/octet-stream")
        .body(get_vsf)
        .send()
        .ok()?;

    if !response.status().is_success() {
        crate::logf!("Avatar: FGTW returned {} for own avatar", response.status());
        return None;
    }

    let vsf_data = response.bytes().ok()?;

    // Error-frame rejection FIRST (a worker error frame arrives at HTTP 200 and passes is_original).
    if fgtw::client::is_error(&vsf_data, "not_found") {
        return None;
    }
    if let Some((reason, detail)) = fgtw::client::error_frame(&vsf_data) {
        crate::logf!("Avatar: FGTW error frame {}: {}", reason, detail);
        return None;
    }

    // Cache ONLY on full verify+decrypt+decode success — never poison the vault with a frame.
    let decoded = load_avatar_from_bytes_from_seed(&vsf_data, identity_seed);
    if decoded.is_some() {
        crate::log_err!(save_avatar_to_cache_from_seed(identity_seed, &vsf_data, storage), "Avatar: caching the fetched avatar");
    }
    decoded
}

/// Outcome of a bidirectional avatar sync — which side won the newer-wins comparison.
#[derive(Debug)]
pub enum AvatarSyncResult {
    NoLocalAvatar, // No local avatar to sync
    LocalNewer,    // Uploaded local (was newer)
    /// Downloaded from server (was newer). Carries the PREFERRED NAME recovered from the wall blob's name slot (same pin) — the reinstall path writes it back into fstate when local `profile.name` is blank.
    ServerNewer(Option<String>),
    InSync,        // Timestamps equal, no action needed
    ServerEmpty,   // Server has no avatar
    Error(String), // Something went wrong
}

/// Read the eagle-time creation stamp embedded in an in-memory avatar VSF buffer (the server's `avatar_get` response). The VSF conduit returns the stripped-but-creation-time-preserving VSF, so the timestamp travels in the body itself — no `X-Avatar-Timestamp` HTTP header (that was the dead REST path). Returns `None` if the buffer has no decodable creation time.
/// Our OWN picture as one Photon of ours hands it another (avatar_give naming our own party id): the AV1 exactly as the vault keeps it, in a complete VSF document whose creation time is the stamp it was saved under, so the receiver keeps it at that stamp and the two never bounce it as newer.
pub fn own_avatar_for_sibling(av1: Vec<u8>, stamp: i64) -> Result<Vec<u8>, String> {
    vsf::VsfBuilder::new()
        .creation_time_oscillations(stamp)
        .add_section("own_avatar", vec![("pixels".to_string(), vsf::VsfType::v(b'a', av1))])
        .build()
}

/// [`own_avatar_for_sibling`] read back (verified): the AV1 and its stamp.
pub fn own_avatar_from_sibling(doc: &[u8]) -> Option<(Vec<u8>, i64)> {
    let schema = vsf::schema::SectionSchema::new("own_avatar").field("pixels", vsf::schema::TypeConstraint::Wrapped(b'a'));
    let section = vsf::schema::SectionBuilder::parse_document(schema, doc, None).ok()?;
    let av1 = section.get_value::<Vec<u8>>("pixels").ok()?;
    Some((av1, avatar_vsf_timestamp(doc)?))
}

fn avatar_vsf_timestamp(vsf_data: &[u8]) -> Option<i64> {
    use vsf::types::EagleTime;
    use vsf::VsfType;
    // Verified read: a creation stamp on a doc that fails hp/hb must never enter the newest-wins comparison.
    let (header, _) = vsf::verification::read_verified(vsf_data, None).ok()?;
    match header.creation_time {
        Some(VsfType::e(et)) => EagleTime::new(et).oscillations(),
        _ => None,
    }
}

/// Sync the user's own avatar with FGTW, newest-wins, keyed by the identity seed (never the plaintext handle — identity flows only as the seed). Pulls the server copy over the VSF conduit (`avatar_get` section, POST /), reads its embedded eagle-time creation stamp, and compares to the local cache's stamp: local newer → upload (needs `handle_proof`); server newer → cache the server VSF; equal → in-sync. Server-empty with a local copy → upload.
///
/// # Arguments
/// * `device_secret` — the device's Ed25519 signing key (for uploading) * `identity_seed` — the seed derived once from the handle at the input boundary * `handle_proof` — the public proof, only needed when we upload
/// The avatar wall is fgtw.org; ferros does not speak to it.
#[cfg(target_os = "ferros")]
pub fn sync_avatar_bidirectional_from_seed(_device_secret: &SigningKey, _identity_seed: &[u8; 32], _avatar_pin: &[u8; 64], _handle_proof: Option<&[u8; 32]>, _preferred_name: Option<&str>, _storage: &std::sync::Arc<crate::storage::FlatStorage>) -> AvatarSyncResult {
    AvatarSyncResult::Error("no avatar wall on ferros: fgtw.org is not spoken to".to_string())
}

#[cfg(not(target_os = "ferros"))]
pub fn sync_avatar_bidirectional_from_seed(
    device_secret: &SigningKey,
    identity_seed: &[u8; 32],
    avatar_pin: &[u8; 64],
    handle_proof: Option<&[u8; 32]>,
    preferred_name: Option<&str>,
    storage: &std::sync::Arc<crate::storage::FlatStorage>,
) -> AvatarSyncResult {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    // The server copy lives under the pin's RANDOM lookup, not a handle-derived one.
    let storage_key = URL_SAFE_NO_PAD.encode(&avatar_pin[32..]);

    // Local timestamp (if we have a cached avatar).
    let local_ts = get_local_avatar_timestamp_from_seed(identity_seed, storage);

    // Helper: upload the local avatar if we hold a handle_proof, mapping to a sync result.
    let upload = |label: &str| -> AvatarSyncResult {
        match handle_proof {
            Some(hp) => {
                crate::logf!("Avatar sync: {}, uploading local", label);
                match upload_avatar_from_seed(
                    device_secret,
                    identity_seed,
                    avatar_pin,
                    hp,
                    preferred_name,
                    storage,
                ) {
                    Ok(_) => AvatarSyncResult::LocalNewer,
                    Err(e) => AvatarSyncResult::Error(format!("Upload failed: {}", e)),
                }
            }
            None => {
                crate::logf!("Avatar sync: {}, but no handle_proof for upload", label);
                AvatarSyncResult::Error("No handle_proof for upload".to_string())
            }
        }
    };

    // Pull the server copy over the VSF conduit (same avatar_get section as download_avatar_from_seed, but here we always hit the network — a sync must see the server to compare timestamps).
    let ascii_key = match vsf::Ascii::new(storage_key.as_str()) {
        Ok(k) => k,
        Err(e) => return AvatarSyncResult::Error(format!("avatar key: {e}")),
    };
    let get_vsf = match vsf::VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .add_section(
            "avatar_get",
            vec![("key".to_string(), VsfType::d(ascii_key))],
        )
        .build()
    {
        Ok(b) => b,
        Err(e) => return AvatarSyncResult::Error(format!("Build avatar_get: {}", e)),
    };

    let response = match crate::network::http::blocking()
        .post(FGTW_URL)
        .timeout(std::time::Duration::from_secs(30))
        .header("Content-Type", "application/octet-stream")
        .body(get_vsf)
        .send()
    {
        Ok(r) => r,
        Err(e) => return AvatarSyncResult::Error(format!("Network error: {}", e)),
    };

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return if local_ts.is_some() {
            upload("Server empty")
        } else {
            AvatarSyncResult::ServerEmpty
        };
    }

    if !response.status().is_success() {
        return AvatarSyncResult::Error(format!("Server returned {}", response.status()));
    }

    let vsf_data = match response.bytes() {
        Ok(b) => b,
        Err(e) => return AvatarSyncResult::Error(format!("Read body: {}", e)),
    };

    // An empty body means the server holds no avatar for this key.
    if vsf_data.is_empty() {
        return if local_ts.is_some() {
            upload("Server empty")
        } else {
            AvatarSyncResult::ServerEmpty
        };
    }

    // Error-frame rejection FIRST (the worker sends 200 with a frame that passes is_original, so the NOT_FOUND status check above never fires). "not_found" is server-empty → route to the upload / server-empty branch; any other error frame is NOT a real avatar — its fresh creation_time must never win newest-wins and clobber a good local copy, so return Error and do not adopt.
    if fgtw::client::is_error(&vsf_data, "not_found") {
        return if local_ts.is_some() {
            upload("Server empty")
        } else {
            AvatarSyncResult::ServerEmpty
        };
    }
    if let Some((reason, detail)) = fgtw::client::error_frame(&vsf_data) {
        return AvatarSyncResult::Error(format!("Server error frame {}: {}", reason, detail));
    }

    #[cfg(feature = "development")]
    crate::log(&crate::network::inspect::vsf_inspect(
        &vsf_data,
        "FGTW",
        "RX",
        &format!("avatar_get/{}", &storage_key[..8]),
    ));

    // Server timestamp comes from the downloaded VSF itself, not an HTTP header.
    let server_ts = avatar_vsf_timestamp(&vsf_data);

    match (local_ts, server_ts) {
        (None, _) => {
            // No local copy — adopt the server's, but only if it actually verifies+decrypts+decodes.
            // Caching before validating would poison the vault with a frame we can't decode later.
            let (cached, name) = adopt_server_avatar(&vsf_data, identity_seed, avatar_pin, storage);
            if cached {
                crate::log("Avatar sync: No local avatar, caching server copy");
                AvatarSyncResult::ServerNewer(name)
            } else {
                AvatarSyncResult::Error("Server copy failed to decode, not caching".to_string())
            }
        }
        (Some(local), Some(server)) => {
            if local > server {
                upload(&format!("Local newer ({} > {})", local, server))
            } else if server > local {
                // Adopt the server copy only if it validates — never overwrite a good local avatar with a body that fails to decode.
                let (cached, name) =
                    adopt_server_avatar(&vsf_data, identity_seed, avatar_pin, storage);
                if cached {
                    crate::logf!(
                        "Avatar sync: Server newer ({} > {}), caching",
                        server,
                        local
                    );
                    AvatarSyncResult::ServerNewer(name)
                } else {
                    AvatarSyncResult::Error(
                        "Server copy newer but failed to decode, not caching".to_string(),
                    )
                }
            } else {
                AvatarSyncResult::InSync
            }
        }
        (Some(_), None) => {
            // We have a local copy but the server's VSF has no readable timestamp — upload ours to be safe.
            upload("Server copy has no timestamp")
        }
    }
}

/// A friend's picture as this vault holds it, decoded: the plain form, else the pin-sealed one, whose name slot rides beside the pixels (the same pin).
/// The one decode of a held copy, for the launch's worker (rows_load.rs) and the per-contact load (spawn_avatar_download_with).
pub fn decode_held(bytes: &[u8], avatar_pin: &[u8; 64]) -> (Option<Vec<u8>>, Option<String>) {
    if let Some((_, px)) = crate::ui::avatar_scoped::decode_avatar_plaintext(bytes) {
        return (Some(px), None);
    }
    if *avatar_pin == [0u8; 64] {
        return (None, None);
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&avatar_pin[..32]);
    let name = avatar_name_with_key(bytes, &key);
    (load_avatar_from_bytes_with_key(bytes, &key).map(|(_, px)| px), name)
}

/// Result of a background avatar download. `owner` = the contact's handle_proof, or `None` for our OWN device avatar (the FGTW-recovery path).
pub struct AvatarDownloadResult {
    pub owner: Option<[u8; 32]>,
    pub pixels: Option<Vec<u8>>, // 256x256 VSF RGB pixels (None if download/decode failed)
    /// The PREFERRED NAME recovered from the blob's name slot (same pin as the pixels) — `None` when the blob predates the slot or carries none. Self (`owner: None`): the drain writes it into `profile.name` when local fstate is blank (the reinstall heal). Contact: adopted into `published_name`.
    pub name: Option<String>,
}

/// Spawn background thread to sync avatar bidirectionally with FGTW For user's own avatar - compares timestamps and syncs newest version
///
/// # Arguments
/// * `device_secret` - Device's Ed25519 signing key bytes (cloned for thread) * `handle` - User's handle * `handle_proof` - Optional handle proof (for uploads) * `tx` - Channel to send result (pixels if server was newer) * `event_proxy` - Optional EventLoopProxy to wake the event loop when done
pub fn sync_avatar_background(
    device_secret_bytes: [u8; 32],
    handle: String,
    handle_proof: Option<[u8; 32]>,
    storage: std::sync::Arc<crate::storage::FlatStorage>,
    tx: std::sync::mpsc::Sender<AvatarDownloadResult>,
    #[allow(unused_variables)] event_proxy: OptionalEventProxy,
) {
    std::thread::spawn(move || {
        let device_secret = SigningKey::from_bytes(&device_secret_bytes);
        // Hash the handle to a seed ONCE here at the thread boundary; the seed (never the handle) flows into the sync logic and the cache lookup below.
        let identity_seed = *ihi::handle_to_hash(&handle).as_bytes();
        // Dead path (no callers) — a handle-derived pin here is harmless since nothing invokes it; the LIVE sync passes the random fleet pin.
        let legacy_pin = avatar_pin_from_seed(&identity_seed);
        let result = sync_avatar_bidirectional_from_seed(
            &device_secret,
            &identity_seed,
            &legacy_pin,
            handle_proof.as_ref(),
            None,
            &storage,
        );

        // Only send pixels if we downloaded a newer version from server
        let pixels = match result {
            AvatarSyncResult::ServerNewer(_) => {
                // Load the newly downloaded avatar from cache
                load_cached_avatar_from_seed(&identity_seed, &storage).map(|(_, p)| p)
            }
            AvatarSyncResult::LocalNewer => {
                crate::log("Avatar sync: Uploaded local avatar to FGTW");
                None // No need to update UI, local was already displayed
            }
            AvatarSyncResult::InSync => {
                crate::log("Avatar sync: Already in sync with FGTW");
                None
            }
            AvatarSyncResult::NoLocalAvatar | AvatarSyncResult::ServerEmpty => {
                crate::log("Avatar sync: No avatar to sync");
                None
            }
            AvatarSyncResult::Error(e) => {
                crate::logf!("Avatar sync error: {}", e);
                None
            }
        };

        crate::log_err!(tx.send(AvatarDownloadResult { owner: None, pixels, name: None }), "Avatar: posting the sync result");

        // Wake the event loop on desktop
        #[cfg(not(any(target_os = "android", target_os = "ferros")))]
        if let Some(proxy) = event_proxy {
            crate::log_err!(proxy.send_event(PhotonEvent::NetworkUpdate), "Avatar: waking the event loop");
        }
    });
}

/// Scale avatar pixels from AVATAR_SIZE to target diameter using Mitchell filter Returns None if src is wrong size or scaling fails
pub fn scale_avatar(src: &[u8], diameter: usize) -> Option<Vec<u8>> {
    if src.len() != AVATAR_SIZE * AVATAR_SIZE * 3 {
        return None;
    }

    use resize::Pixel::RGB8;
    use resize::Type::Mitchell;

    let mut resizer =
        resize::new(AVATAR_SIZE, AVATAR_SIZE, diameter, diameter, RGB8, Mitchell).ok()?;
    let mut dst = vec![0u8; diameter * diameter * 3];

    // Convert slices to rgb::RGB8 slices
    let src_rgb: &[rgb::RGB8] = unsafe {
        std::slice::from_raw_parts(src.as_ptr() as *const rgb::RGB8, AVATAR_SIZE * AVATAR_SIZE)
    };
    let dst_rgb: &mut [rgb::RGB8] = unsafe {
        std::slice::from_raw_parts_mut(dst.as_mut_ptr() as *mut rgb::RGB8, diameter * diameter)
    };

    resizer.resize(src_rgb, dst_rgb).ok()?;
    Some(dst)
}

#[cfg(test)]
mod avatar_seal_tests {
    use super::*;

    /// Our own picture between our devices keeps its AV1 byte for byte and the stamp it was saved under, so the receiver stores it as the same version and neither side reads it as newer; a changed byte is refused.
    #[test]
    fn own_avatar_for_a_sibling_keeps_its_bytes_and_stamp() {
        let av1 = b"pretend-this-is-an-av1-obu-bitstream".to_vec();
        let stamp = 1i64 << 40;
        let doc = own_avatar_for_sibling(av1.clone(), stamp).unwrap();
        assert_eq!(own_avatar_from_sibling(&doc), Some((av1, stamp)));
        let mut bent = doc.clone();
        let last = bent.len() - 1;
        bent[last] ^= 1;
        assert_eq!(own_avatar_from_sibling(&bent), None, "a changed byte fails the verified read");
    }

    /// XChaCha20-Poly1305 is the ONLY avatar seal — round-trips, and a pre-migration ChaCha20 (12-byte nonce) blob is refused (the read-both fallback died with the flag-day clean start).
    #[test]
    fn avatar_seal_is_xchacha_only() {
        let key = [0x5au8; 32];
        let av1 = b"pretend-this-is-an-av1-obu-bitstream".to_vec();

        let sealed = encrypt_av1_data_with_key(&av1, &key).unwrap();
        assert_eq!(sealed.len(), 24 + encode_va_wrapper(&av1).len() + 16);
        assert_eq!(decrypt_av1_data_with_key(&sealed, &key).unwrap(), av1);
        // Wrong key fails.
        assert!(decrypt_av1_data_with_key(&sealed, &[0u8; 32]).is_err());

        // A legacy [nonce:12][ct] ChaCha20-Poly1305 blob is dead ciphertext now.
        use chacha20poly1305::{aead::Aead, ChaCha20Poly1305, KeyInit, Nonce};
        let wrapped = encode_va_wrapper(&av1);
        let nonce = [0x33u8; 12];
        let ct = ChaCha20Poly1305::new_from_slice(&key)
            .unwrap()
            .encrypt(&Nonce::from(nonce), wrapped.as_slice())
            .unwrap();
        let mut legacy = nonce.to_vec();
        legacy.extend_from_slice(&ct);
        assert!(decrypt_av1_data_with_key(&legacy, &key).is_err());
    }
}
