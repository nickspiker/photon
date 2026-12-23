//! Self-update client (docs/updates.md): fetch the signed version manifest, decide currency, download + verify + apply.
//!
//! Two channels, two manifests on the same R2 the installers serve from: `manifest.release.vsf` (ONE version, every platform section, written by deploy.sh) and `manifest.development.vsf` (per-platform sections — dev pushes are ad hoc per platform — each rewritten by its scripts/release/publish/dev-*.sh). Both are COMPLETE VSF files signed by the release key ([`crate::crypto::self_verify::AUTHOR_PUBKEY`]); `read_verified(_, Some(AUTHOR_PUBKEY))` is the trust gate — an unsigned or wrong-signer manifest is noise, exactly like a bad binary.
//!
//! Manifest shape: ONE SECTION PER ARTEFACT, each named `manifest.photon.<channel>` (the app + channel scoped in the label itself), fields all NAMED and semantically TYPED — `platform: x`, `arch: x`, `major/minor/patch: z` (native version numbers, no arabic digit strings; `major` omitted while 0, `patch` omitted on releases so its PRESENCE means "dev build"), `commit: hs` (the full 20-byte git SHA-1, raw), `url: nu` (VSF's network-URL type), `hash: hb` (BLAKE3 of the artefact). No positional parsing, no numbered field names.
//!
//! The apply path re-uses the binary self-verify: every published binary carries a 64-byte appended Ed25519 signature over BLAKE3(rest), so a download is verified ON DISK (`self_verify::verify_file`) before anything execs — plus the manifest's own BLAKE3 must match first. Desktop then swaps atomically and the app re-execs; Android hands the verified APK to the system installer (the OS owns package installs — that's the second click).

use std::path::PathBuf;

use vsf::VsfType;

/// This build's platform + arch — the manifest section keys. every OS is split per-arch (linux/arm64 ≠ linux/x86_64, macos/x86_64 ≠ macos/arm64): every section names exactly one artefact.
pub const fn our_platform() -> (&'static str, &'static str) {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        ("Linux", "x86_64")
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        ("Linux", "arm64")
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        ("Windows", "x86_64")
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        ("Windows", "arm64")
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        ("macOS", "arm64")
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        ("macOS", "x86_64")
    }
    #[cfg(target_os = "android")]
    {
        ("Android", "arm64")
    }
    // A ferros device: the kist capsule's row (deploy.sh), read by the device that installed the kist, never by the running Photon (a kist is updated by the device that sealed it, docs/updates.md "ferros").
    #[cfg(target_os = "ferros")]
    {
        ("ferros", "arm64")
    }
    #[cfg(not(any(
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ),
        all(
            target_os = "windows",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ),
        target_os = "macos",
        target_os = "android",
        target_os = "ferros"
    )))]
    {
        ("unsupported", "unsupported")
    }
}

/// Human-readable platform id for status lines/logs.
pub fn platform_id() -> String {
    let (p, a) = our_platform();
    format!("{p}/{a}")
}

/// This build's (major, minor, patch) as numbers.
pub fn our_version() -> (usize, usize, usize) {
    (
        env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap_or(0),
        env!("CARGO_PKG_VERSION_MINOR").parse().unwrap_or(0),
        env!("PHOTON_VERSION_PATCH").parse().unwrap_or(0),
    )
}

/// The stamp-window FLOOR: eagle-time oscillations at the moment this binary was built (build.rs). Compiled in — it advances only by exec'ing into a newer build, never by mutable stored state (docs/updates.md).
pub fn build_stamp_osc() -> i64 {
    env!("PHOTON_BUILD_STAMP").parse().unwrap_or(0)
}

/// Stamp-window verdict for the AUTOMATIC update path (docs/updates.md, reconciled to the counter version scheme: `t` = the signed manifest's creation stamp, the floor = this binary's build stamp; forward-only ordering itself rides the version tuple).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StampVerdict {
    /// `floor < t ≤ now` — the manifest is fresher than this build and not from the future.
    Accept,
    /// `t ≤ floor` — a manifest at or before this build's own moment: a replay or stale edge. Discard.
    Stale,
    /// `t > now` — forward-dated. Not an error: "not yet" — defer and re-evaluate on the next poll (with the honest clock consulted before concluding).
    ForwardDated,
}

/// Evaluate the stamp window against a caller-supplied `now` (the staged clock: system eagle time on the happy path, the nunc-adjusted conservative edge when the check fails forward).
pub fn stamp_window(manifest_stamp_osc: i64, now_osc: i64) -> StampVerdict {
    if manifest_stamp_osc <= build_stamp_osc() {
        StampVerdict::Stale
    } else if manifest_stamp_osc > now_osc {
        StampVerdict::ForwardDated
    } else {
        StampVerdict::Accept
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Release,
    Dev,
}

impl Channel {
    pub fn manifest_url(self) -> &'static str {
        match self {
            // The paths from the one identity flag-day release on (2026-12-22). `manifest-release.vsf` and `manifest-dev.vsf` are what Photons before it read: they stay Falcon-signed as that release left them, the step an old Photon updates thru, and are written no more once the release key signs with the Spirix egg (fgtw::release::RELEASE_SIGNS_SPIRIX), which an old Photon refuses.
            Channel::Release => "https://brobdingnagian.holdmyoscilloscope.com/photon/manifest.release.vsf",
            Channel::Dev => "https://brobdingnagian.holdmyoscilloscope.com/photon/manifest.development.vsf",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Channel::Release => "release",
            Channel::Dev => "dev",
        }
    }
    /// The per-artefact section name: app + channel scoped in the dictionary label itself.
    pub fn section_name(self) -> &'static str {
        match self {
            Channel::Release => "manifest.photon.release",
            Channel::Dev => "manifest.photon.development",
        }
    }
}

/// One artefact section from the manifest.
#[derive(Clone, Debug)]
pub struct ManifestRow {
    pub platform: String,
    pub arch: String,
    /// (major, minor, patch) — absent fields parse as 0, so a release is (0, Y, 0) until major exists.
    pub version: (usize, usize, usize),
    /// Full git commit (20-byte SHA-1), raw.
    pub commit: Vec<u8>,
    pub url: String,
    pub hash: [u8; 32],
    /// Artefact byte count from the signed manifest — the download-progress denominator when the CDN streams chunked (a cache-busted fresh artefact always does; Content-Length only exists on cache hits). 0 = old manifest without the field.
    pub size: u64,
}

impl ManifestRow {
    /// Display form of the version: `major.minor.patch` with the same omissions the wire uses.
    pub fn version_string(&self) -> String {
        let (maj, min, pat) = self.version;
        format!("{maj}.{min}.{pat}")
    }
}

/// Fetch + verify + parse a channel's manifest. Trust = the file signature verifying against the RELEASE key — never the URL, never a filename.
pub fn fetch_manifest_blocking(channel: Channel) -> Result<Vec<ManifestRow>, String> {
    fetch_manifest_stamped_blocking(channel).map(|(_, rows)| rows)
}

/// [`fetch_manifest_blocking`] plus the SIGNED header's creation stamp (eagle-time oscillations) — the `t` of the stamp window. 0 if the header carries no timestamp (treated as maximally stale by [`stamp_window`]).
pub fn fetch_manifest_stamped_blocking(channel: Channel) -> Result<(i64, Vec<ManifestRow>), String> {
    fetch_manifest_bytes_blocking(channel).and_then(|bytes| parse_manifest_stamped(&bytes, channel))
}

/// The channel's manifest as the host serves it, unverified: the caller verifies before it trusts or passes on a byte (a release manifest goes to the peers as these exact bytes, network/peer_release.rs).
/// Updates come from the update server over HTTPS; a ferros capsule comes from the vault, so there is nothing to fetch or apply here.
#[cfg(target_os = "ferros")]
pub fn fetch_manifest_bytes_blocking(_channel: Channel) -> Result<Vec<u8>, String> {
    Err("no update server from ferros".to_string())
}

#[cfg(not(target_os = "ferros"))]
pub fn fetch_manifest_bytes_blocking(channel: Channel) -> Result<Vec<u8>, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    // Cache-bust the manifest too: it's re-signed on every publish under a fixed url, so a stale CDN edge would hide a fresh release. A random query + no-cache forces a revalidated fetch; the signature is re-verified regardless, so a bad edge can only ever mean "not yet", never "wrong".
    let url = format!("{}?v={}", channel.manifest_url(), rand::random::<u64>());
    let bytes = client
        .get(&url)
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .send()
        .map_err(|e| format!("manifest fetch: {e}"))?
        .error_for_status()
        .map_err(|e| format!("manifest fetch: {e}"))?
        .bytes()
        .map_err(|e| format!("manifest read: {e}"))?
        .to_vec();
    Ok(bytes)
}

/// The published copy of RELEASE_NOTES.md as rolled by the deploy (its top shipped section is the release the manifest offers). Plain text, unsigned: it only ever feeds the Updates page's "what's new" list, never a decision.
pub const RELEASE_NOTES_URL: &str = "https://brobdingnagian.holdmyoscilloscope.com/photon/release-notes.md";

/// Fetch the published release notes (cache-busted like the manifest). Errors are the caller's to log; the page simply shows nothing for a release it can't describe.
#[cfg(target_os = "ferros")]
pub fn fetch_release_notes_blocking() -> Result<String, String> {
    Err("no update server from ferros".to_string())
}

#[cfg(not(target_os = "ferros"))]
pub fn fetch_release_notes_blocking() -> Result<String, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    let url = format!("{}?v={}", RELEASE_NOTES_URL, rand::random::<u64>());
    let resp = client
        .get(&url)
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .send()
        .map_err(|e| format!("notes fetch: {e}"))?
        .error_for_status()
        .map_err(|e| format!("notes fetch: {e}"))?;
    // The notes are unsigned text from the update host, so the read is bounded (security audit UPW-014): the published file is a few tens of KB.
    let bytes = read_bounded(resp, NOTES_LIMIT, "notes")?;
    String::from_utf8(bytes).map_err(|e| format!("notes read: {e}"))
}

/// The most the release notes may be, in bytes.
const NOTES_LIMIT: u64 = 1 << 18;
/// The most an artefact may be when an old manifest carries no size, in bytes; a manifest that states the size is the bound instead.
const ARTEFACT_CEILING: u64 = 1 << 28;

/// Read a response whole, refusing one past `limit` (security audit UPW-014): the read stops one byte past the limit, so a lying Content-Length or an endless stream costs at most the limit, never the heap.
fn read_bounded(r: impl std::io::Read, limit: u64, what: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    r.take(limit + 1).read_to_end(&mut bytes).map_err(|e| format!("{what} read: {e}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{what} is past the {limit}-byte limit"));
    }
    Ok(bytes)
}

/// Parse + signature-gate manifest bytes: every section named `manifest.photon.<channel>` is one artefact, fields matched by NAME + TYPE (never position). Public for the manifest tool's merge path + tests.
pub fn parse_manifest(bytes: &[u8], channel: Channel) -> Result<Vec<ManifestRow>, String> {
    // The maintainer's tools read a manifest here: either pinned release key answers and nothing is remembered, so a tool never opens or writes a device vault.
    let key = fgtw::release::verify_release(bytes).map_err(|e| format!("manifest verification: {e}"))?;
    parse_manifest_rows_by(bytes, channel, key.ed25519()).map(|(_, rows)| rows)
}

/// Where this device remembers the handover (security audit NET-11): present once it has taken a release document signed by the second release key, from which point the first key signs nothing it takes.
/// Device scope, because the release keys are the same for every identity on the device and a manifest is read before anyone attests.
const FIRST_KEY_RETIRED_FLAG: &str = "flags/release_first_key_retired";
/// [`FIRST_KEY_RETIRED_FLAG`] as this process holds it: 0 not read yet, 1 the first key stands, 2 retired.
static FIRST_KEY_RETIRED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Has this device retired the first release key? Worker threads only: the first call reads the device vault.
/// While the vault cannot be opened the answer is no and nothing is cached, so the question is asked again.
pub fn first_key_retired() -> bool {
    use std::sync::atomic::Ordering::{Acquire, Release};
    match FIRST_KEY_RETIRED.load(Acquire) {
        0 => match crate::storage::device_vault() {
            Some(v) => {
                let retired = matches!(v.read_device(FIRST_KEY_RETIRED_FLAG), Ok(Some(_)));
                // A retirement noted by another thread since the load above is kept: only the unread state is replaced.
                let _ = FIRST_KEY_RETIRED.compare_exchange(0, 1 + retired as u8, Release, Acquire);
                FIRST_KEY_RETIRED.load(Acquire) == 2
            }
            None => false,
        },
        held => held == 2,
    }
}

/// A release document signed by `key` has just verified: one signed by the second key retires the first, on disk at once and for this process even where the write fails.
pub fn note_release_signer(key: fgtw::release::ReleaseKey) {
    if key != fgtw::release::ReleaseKey::Second || FIRST_KEY_RETIRED.swap(2, std::sync::atomic::Ordering::AcqRel) == 2 {
        return;
    }
    crate::log("UPDATE: a release signed by the second release key was taken; the first release key is retired on this device");
    crate::storage::set_device_flag(FIRST_KEY_RETIRED_FLAG, true);
}

/// The client's check of any release document: every egg of one of the two pinned release keys, the first refused once retired here, and the handover remembered when the second signed.
pub fn verify_release_remembered(doc: &[u8]) -> Result<fgtw::release::ReleaseKey, String> {
    // The signature is checked first, so a document neither key signed never reaches the vault.
    let key = fgtw::release::verify_release(doc)?;
    if key == fgtw::release::ReleaseKey::First && first_key_retired() {
        // The same refusal, worded by the one rule (fgtw::release::verify_release_held).
        return fgtw::release::verify_release_held(doc, true);
    }
    note_release_signer(key);
    Ok(key)
}

/// [`parse_manifest`] plus the verified header's creation stamp — `t` for the stamp window. The stamp is INSIDE the signature (the whole header is signed), so it's as trustworthy as the rows.
pub fn parse_manifest_stamped(
    bytes: &[u8],
    channel: Channel,
) -> Result<(i64, Vec<ManifestRow>), String> {
    // Every release egg (2026-11-10, "no single eggs"): the manifest is signed by the release key with Ed25519, Falcon-512 and SPHINCS+, and each must verify against the pinned bundle (fgtw::release); an older Photon reading the same file checks its Ed25519 egg alone.
    // Either pinned bundle answers (fgtw::release::verify_release): the Falcon-512 one for a manifest signed before the release key moved, the Spirix one after.
    // Either pinned KEY answers too, until this device has taken a release the second signed ([`verify_release_remembered`]).
    let key = verify_release_remembered(bytes).map_err(|e| format!("manifest verification: {e}"))?;
    parse_manifest_rows_by(bytes, channel, key.ed25519())
}

/// [`parse_manifest_stamped`]'s rule for any pinned key: the header's key is `ed` and every egg verifies against one of `bundles` (the key's pinned bundles, one per lattice scheme it has signed with), then the rows are read.
/// The two release keys are the only pins a client uses ([`parse_manifest_stamped`]); this is how a test signs a manifest without a release secret.
pub fn parse_manifest_signed_by(bytes: &[u8], channel: Channel, ed: &[u8; 32], bundles: &[fgtw::pq::KeyBundle]) -> Result<(i64, Vec<ManifestRow>), String> {
    fgtw::release::verify_signed_by_any(bytes, ed, bundles).map_err(|e| format!("manifest verification: {e}"))?;
    parse_manifest_rows_by(bytes, channel, *ed)
}

/// A manifest signed before the release eggs, read only to MERGE its rows into a new, fully signed one (photon-manifest --merge on the dev channel): the live dev manifest is single-signed until each platform republishes, and refusing it would drop every other platform's row. Never used to install anything.
/// MIGRATION-EXPIRES: 2027-02-01
pub fn parse_legacy_manifest(bytes: &[u8], channel: Channel) -> Result<Vec<ManifestRow>, String> {
    parse_manifest_rows(bytes, channel).map(|(_, rows)| rows)
}

/// The rows and stamp of a manifest whose Ed25519 signature by the release key verifies; the egg rule is the caller's.
fn parse_manifest_rows(bytes: &[u8], channel: Channel) -> Result<(i64, Vec<ManifestRow>), String> {
    parse_manifest_rows_by(bytes, channel, crate::crypto::self_verify::AUTHOR_PUBKEY)
}

/// The rows and stamp of a manifest whose Ed25519 signature by `ed` verifies.
fn parse_manifest_rows_by(bytes: &[u8], channel: Channel, ed: [u8; 32]) -> Result<(i64, Vec<ManifestRow>), String> {
    let (header, header_end) =
        vsf::verification::read_verified(bytes, Some(ed))
            .map_err(|e| format!("manifest verification: {e}"))?;
    let stamp_osc = match &header.creation_time {
        Some(VsfType::e(vsf::types::EtType::e6(osc))) => *osc,
        _ => 0,
    };
    let sections = header
        .sections(bytes, header_end)
        .map_err(|e| format!("manifest sections: {e}"))?;
    let mut rows = Vec::new();
    for section in &sections {
        if section.name != channel.section_name() {
            continue;
        }
        // Named single-value fields; absent numeric = 0 (major while uncounted, patch on releases).
        let text = |name: &str| -> Option<String> {
            section
                .get_fields(name)
                .first()
                .and_then(|f| f.values.first())
                .and_then(|v| match v {
                    VsfType::x(s) => Some(s.clone()),
                    VsfType::nu(s) => Some(s.clone()),
                    _ => None,
                })
        };
        let num = |name: &str| -> usize {
            section
                .get_fields(name)
                .first()
                .and_then(|f| f.values.first())
                .and_then(|v| match v {
                    VsfType::z(n) => Some(*n),
                    // Width-agnostic fallback — an exact `u(..)` match never fires on parsed data (auto-sized writes decode as concrete widths).
                    other => other.as_usize(),
                })
                .unwrap_or(0)
        };
        let hash: Option<[u8; 32]> = section
            .get_fields("hash")
            .first()
            .and_then(|f| f.values.first())
            .and_then(|v| match v {
                VsfType::hb(h) if h.len() == 32 => h.as_slice().try_into().ok(),
                _ => None,
            });
        let commit: Vec<u8> = section
            .get_fields("commit")
            .first()
            .and_then(|f| f.values.first())
            .and_then(|v| match v {
                VsfType::hs(c) => Some(c.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let (Some(platform), Some(arch), Some(url), Some(hash)) =
            (text("platform"), text("arch"), text("url"), hash)
        else {
            continue;
        };
        rows.push(ManifestRow {
            platform,
            arch,
            version: (num("major"), num("minor"), num("patch")),
            commit,
            url,
            hash,
            size: num("size") as u64,
        });
    }
    if rows.is_empty() {
        return Err("manifest carried no artefact sections for this channel".to_string());
    }
    Ok((stamp_osc, rows))
}

/// The section for THIS build's platform + arch, if the manifest carries one.
pub fn our_row(rows: &[ManifestRow]) -> Option<ManifestRow> {
    let (p, a) = our_platform();
    rows.iter()
        .find(|r| r.platform == p && r.arch == a)
        .cloned()
}

/// How one download attempt failed: the bytes arrived but did not hash to the signed manifest's value, or anything else (network, disk, signature).
#[cfg(not(target_os = "ferros"))]
enum FetchError {
    Mismatch(String),
    Failed(String),
}

#[cfg(not(target_os = "ferros"))]
impl From<String> for FetchError {
    fn from(s: String) -> Self {
        FetchError::Failed(s)
    }
}

/// [`download_once`], with ONE more try after a hash mismatch (Nick 2026-11-01 asked "depends on how it fails?" — this is the one failure a retry cures): the manifest and the artefact live at fixed URLs uploaded one after the other, so a fetch that lands between the two uploads gets a hash from one publish and bytes from the other. The manifest is re-read (`refresh`) and the artefact fetched again against it; a second mismatch — corruption or tampering rather than a race — is refused as before. Every other failure is final at once.
#[cfg(not(target_os = "ferros"))]
fn download_verified(
    row: &ManifestRow,
    dest: &PathBuf,
    check_binary_sig: bool,
    progress: &dyn Fn(u64, u64),
    refresh: &dyn Fn() -> Option<ManifestRow>,
) -> Result<ManifestRow, String> {
    match download_once(row, dest, check_binary_sig, progress) {
        Ok(()) => Ok(row.clone()),
        Err(FetchError::Failed(e)) => Err(e),
        Err(FetchError::Mismatch(e)) => {
            let Some(fresh) = refresh() else {
                return Err(e);
            };
            crate::logf!("UPDATE: {} — re-read the manifest ({} → {}), one more try", e, row.version_string(), fresh.version_string());
            match download_once(&fresh, dest, check_binary_sig, progress) {
                Ok(()) => Ok(fresh),
                Err(FetchError::Mismatch(e2)) | Err(FetchError::Failed(e2)) => Err(e2),
            }
        }
    }
}

/// Download an artefact to `dest`, then gate it twice: BLAKE3 against the signed manifest's hash, and (for desktop binaries) the appended Ed25519 self-signature on disk. Nothing execs unless both pass. `progress(done, total)` fires as chunks stream in (total = 0 when the server sent no length) — the Updates page renders it as the download bar.
#[cfg(not(target_os = "ferros"))]
fn download_once(
    row: &ManifestRow,
    dest: &PathBuf,
    check_binary_sig: bool,
    progress: &dyn Fn(u64, u64),
) -> Result<(), FetchError> {
    use std::io::Read;
    // Already-staged short-circuit: if the destination file already holds bytes matching the signed manifest hash, we downloaded this exact artefact on a prior attempt (user hit Update, then skipped the install). Re-verify from disk and skip the network entirely — otherwise every re-press re-pulls the full ~36MB APK / binary, hammering a metered connection for nothing (the observed "wrecks my hotspot for 30s" on a repeat Update). The hash is the same integrity anchor as a fresh download.
    if let Ok(existing) = std::fs::read(dest) {
        if blake3::hash(&existing).as_bytes() == &row.hash {
            if !check_binary_sig || crate::crypto::self_verify::verify_download(dest).is_ok() {
                let total = if row.size > 0 {
                    row.size
                } else {
                    existing.len() as u64
                };
                progress(existing.len() as u64, total);
                crate::logf!("UPDATE: artefact already staged + hash-verified on disk ({} bytes) — skipping re-download", existing.len());
                return Ok(());
            }
        }
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    // Cache-bust by the CONTENT HASH: the artefact lives at a FIXED url per platform, so after a new build is uploaded the CDN (Cloudflare) can keep serving the stale cached binary while the freshly-fetched manifest already carries the new hash — the "hash mismatch vs signed manifest" a Windows update hit. `?v=<hash>` makes the URL change exactly when the content does: a new version misses the cache (fresh fetch), an unchanged one stays cacheable. The hash is the integrity anchor either way; this only defeats stale edges.
    let url = format!("{}?v={}", row.url, hex::encode(row.hash));
    let mut resp = client
        .get(&url)
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .send()
        .map_err(|e| format!("artefact fetch: {e}"))?
        .error_for_status()
        .map_err(|e| format!("artefact fetch: {e}"))?;
    // Denominator preference: the SIGNED manifest's size, then Content-Length. A cache-busted fresh binary is always a CDN cache MISS, and Cloudflare streams origin pulls chunked — no Content-Length at all — which is why the bar never filled before the manifest carried the size.
    let total = if row.size > 0 {
        row.size
    } else {
        resp.content_length().unwrap_or(0)
    };
    crate::logf!(
        "UPDATE: downloading ({} bytes expected; manifest={}, content-length={})",
        total,
        row.size,
        resp.content_length().unwrap_or(0)
    );
    // Reserved from the SIGNED manifest only, never from Content-Length (security audit UPW-014): the header is the host's word and used to reserve whatever it claimed.
    let mut bytes: Vec<u8> = Vec::with_capacity(row.size as usize);
    // The read is bounded by the signed size, or by the ceiling for a manifest too old to carry one: a stream past that is a wrong artefact however it hashes, so it stops here instead of filling RAM before the hash check.
    let limit = if row.size > 0 { row.size } else { ARTEFACT_CEILING };
    let mut chunk = vec![0u8; 1 << 16];
    loop {
        let n = resp
            .read(&mut chunk)
            .map_err(|e| format!("artefact read: {e}"))?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() as u64 > limit {
            return Err(FetchError::Mismatch(format!(
                "the download ran past {} bytes, the size the signed manifest states — nothing installed, running version untouched",
                limit
            )));
        }
        progress(bytes.len() as u64, total);
    }
    let got = blake3::hash(&bytes);
    if got.as_bytes() != &row.hash {
        return Err(FetchError::Mismatch(format!(
            "downloaded {} bytes but the hash didn't match the signed manifest (stale CDN copy?) — nothing installed, running version untouched; retry shortly",
            bytes.len()
        )));
    }
    std::fs::write(dest, &bytes).map_err(|e| format!("artefact write: {e}"))?;
    if check_binary_sig {
        crate::crypto::self_verify::verify_download(dest).map_err(|e| {
            crate::log_err!(crate::storage::absent_ok(std::fs::remove_file(dest)), "UPDATE: unsigned artefact remove");
            format!("binary signature: {e}")
        })?;
    }
    Ok(())
}

/// current_exe(), made trustworthy for the self-updater — treat the OS answer as a hint, not gospel.
/// current_exe() lies in platform-specific ways once the running binary is replaced IN PLACE: Linux reads /proc/self/exe and returns "<path> (deleted)" verbatim; macOS's _NSGetExecutablePath can hand back a stale path after a move; only Windows is safe (a running .exe is locked, so it can't reach this state). Trusting it raw is exactly what made the updater stage, swap, and re-exec a literal "photon-messenger (deleted)" sibling — and, because each relaunch was itself on a deleted inode, re-arm the bug on every update (field 2026-08-29; a dev.sh stage-then-rename under a running photon is the usual trigger). Strip the Linux suffix, then REQUIRE the result to be a real file on disk, so a genuinely-missing install fails LOUDLY ("reinstall") instead of silently writing to a garbage name.
fn installed_exe_path() -> Result<PathBuf, String> {
    let raw = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let path = match raw.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(real) => PathBuf::from(real),
        None => raw,
    };
    if !path.exists() {
        return Err(format!(
            "cannot locate my own install path ({}) — the running binary was replaced or removed out from under this process; reinstall from the website",
            path.display()
        ));
    }
    Ok(path)
}

/// The canonical install copies for this platform, launch priority first — the updater writes ALL of them so the resilient-launch shim always has a good one (docs/resilient-launch.md). Kept in sync with the installers.
#[cfg(target_os = "ferros")]
fn resilient_copies() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(not(any(target_os = "android", target_os = "ferros")))]
fn resilient_copies() -> Vec<PathBuf> {
    #[allow(unused_variables)]
    let home = dirs::home_dir().unwrap_or_default();
    #[cfg(target_os = "linux")]
    let copies = vec![
        home.join(".local/bin/photon-messenger"),
        home.join(".local/lib/photon/photon-messenger"), // not .local/share/photon: photon_data_dir's census deletes everything but the vault and the log
    ];
    #[cfg(target_os = "macos")]
    let copies = vec![
        home.join("Applications/Photon Messenger.app/Contents/MacOS/photon-messenger"),
        home.join(".local/bin/photon-messenger"),
    ];
    #[cfg(target_os = "windows")]
    let copies = {
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_default();
        vec![
            local.join(r"Programs\PhotonMessenger\photon-messenger.exe"),
            local.join(r"PhotonMessenger\photon-messenger.exe"),
        ]
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let copies: Vec<PathBuf> = vec![];
    copies
}

/// The re-exec target after an update: the resilient-launch shim on Linux (so the relaunch takes the verify-and-fallback path), else None → re-exec the running copy directly. macOS re-execs the bundle so the TCC identity is preserved; Windows re-execs the .exe (its shim is a .cmd, spawned only by the Start-menu shortcut).
#[cfg(target_os = "linux")]
fn launch_shim() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".local/bin/photon"))
}
#[cfg(all(not(target_os = "linux"), not(target_os = "android")))]
fn launch_shim() -> Option<PathBuf> {
    None
}

/// Atomically place a copy of `src` at `dest` (stage-then-rename in dest's dir, parents created). Mirrors the freshly-verified binary into the second install location — never the running process, so no lock/inode concerns.
#[cfg(not(target_os = "android"))]
fn mirror_into(src: &std::path::Path, dest: &std::path::Path) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let tmp = dest.with_extension("update-staged");
    std::fs::copy(src, &tmp).map_err(|e| format!("copy: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(|e| format!("chmod: {e}"))?;
    }
    std::fs::rename(&tmp, dest).map_err(|e| format!("rename: {e}"))?;
    Ok(())
}

/// Desktop one-click apply: download next to the current exe, verify (hash + appended signature), swap atomically, then mirror the verified binary into the OTHER install copies. Returns the re-exec target (the shim where present, else the swapped exe). Unix: rename() over the path is atomic and the running process keeps its open inode. Windows: the running exe is locked against overwrite but CAN be renamed aside — shuffle to .old (deleted on some future launch), place the new exe, done.
#[cfg(target_os = "ferros")]
pub fn apply_desktop_blocking(_row: &ManifestRow, _channel: Channel, _progress: &dyn Fn(u64, u64)) -> Result<PathBuf, String> {
    Err("no update server from ferros".to_string())
}

#[cfg(not(any(target_os = "android", target_os = "ferros")))]
pub fn apply_desktop_blocking(
    row: &ManifestRow,
    channel: Channel,
    progress: &dyn Fn(u64, u64),
) -> Result<PathBuf, String> {
    // Resolve to the REAL install path (never a "(deleted)" ghost) so the swap + re-exec land on the actual binary, not a garbage-named sibling.
    let exe = installed_exe_path()?;
    let staged = exe.with_extension("update-staged");
    download_verified(row, &staged, true, progress, &|| fetch_manifest_blocking(channel).ok().and_then(|r| our_row(&r)))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("chmod: {e}"))?;
        std::fs::rename(&staged, &exe).map_err(|e| format!("swap: {e}"))?;
    }
    #[cfg(windows)]
    {
        let old = exe.with_extension("old");
        crate::log_err!(crate::storage::absent_ok(std::fs::remove_file(&old)), "UPDATE: previous .old remove");
        std::fs::rename(&exe, &old).map_err(|e| format!("shuffle aside: {e}"))?;
        if let Err(e) = std::fs::rename(&staged, &exe) {
            // Roll back so the install stays runnable; a failed rollback leaves no exe at the install path, so the error names where the previous build sits.
            if let Err(re) = std::fs::rename(&old, &exe) {
                return Err(format!("swap: {e}; rollback also failed: {re} — the previous build is at {}", old.display()));
            }
            return Err(format!("swap: {e}"));
        }
    }
    crate::logf!(
        "UPDATE: applied {}/{} {} ({}) — re-exec pending",
        row.platform,
        row.arch,
        row.version_string(),
        hex::encode(&row.commit)
    );

    // Mirror the verified new binary into the OTHER canonical copies (dual-install resilience, docs/resilient-launch.md). Best-effort per copy: a sibling that fails to update never fails the release — the running copy is already swapped and about to re-exec, and the launch shim simply prefers whichever copy verifies. These are never the running process, so no lock/inode concerns even on Windows.
    let exe_canon = std::fs::canonicalize(&exe).unwrap_or_else(|_| exe.clone());
    for dest in resilient_copies() {
        let is_running_copy = std::fs::canonicalize(&dest)
            .map(|d| d == exe_canon)
            .unwrap_or(false);
        if is_running_copy {
            continue;
        }
        match mirror_into(&exe, &dest) {
            Ok(()) => crate::logf!("UPDATE: mirrored to {}", dest.display()),
            Err(e) => {
                crate::logf!("UPDATE: sibling copy {} not updated: {} (non-fatal)", dest.display(), e)
            }
        }
    }

    // Re-exec thru the shim where installed (Linux), so the relaunch takes the verify-and-fallback path; else the swapped binary directly.
    let target = launch_shim().filter(|p| p.exists()).unwrap_or(exe);
    Ok(target)
}

/// Sweep swap leftovers at startup (best-effort, each remove independent):
///   * the Windows `.old` shuffle,
///   * a stray `.update-staged` (a swap that tore between download and rename),
///   * the "(deleted)"-suffixed garbage the PRE-FIX updater created when it trusted current_exe() verbatim on a replaced-in-place binary — a literal "photon-messenger (deleted)" sibling and its own .update-staged.
/// So a tree already carrying that litter self-heals on the next launch. Uses installed_exe_path() so it targets the REAL binary even when this very process is running from a deleted inode.
pub fn sweep_old_binary() {
    let Ok(exe) = installed_exe_path() else { return };
    for junk in [exe.with_extension("old"), exe.with_extension("update-staged")] {
        if junk.exists() {
            crate::log_err!(crate::storage::absent_ok(std::fs::remove_file(&junk)), "UPDATE: swap leftover remove");
        }
    }
    if let Some(s) = exe.to_str() {
        for name in [format!("{s} (deleted)"), format!("{s} (deleted).update-staged")] {
            let p = PathBuf::from(&name);
            if p.exists() {
                crate::log_err!(crate::storage::absent_ok(std::fs::remove_file(&p)), "UPDATE: deleted-suffix leftover remove");
            }
        }
    }
}

/// Android: download + hash-verify the APK into the app's files dir and return its path — the caller hands it to the system installer (the second click). No appended-signature check: APKs are signed by the Android keystore and verified by the OS installer; integrity here = the BLAKE3 from the SIGNED manifest.
#[cfg(target_os = "android")]
pub fn download_apk_blocking(
    row: &ManifestRow,
    channel: Channel,
    progress: &dyn Fn(u64, u64),
) -> Result<PathBuf, String> {
    let dir = kete::android_vault_dirs()
        .map(|(files, _)| files)
        .ok_or("android files dir not wired")?;
    let dest = std::path::Path::new(&dir).join("photon-update.apk");
    download_verified(row, &dest, false, progress, &|| fetch_manifest_blocking(channel).ok().and_then(|r| our_row(&r)))?;
    Ok(dest)
}

#[cfg(test)]
mod bounded_read_tests {
    use super::read_bounded;

    /// UPW-014: a body at the limit comes back whole; one byte past it is refused, and the refusal never buffered more than the limit plus one.
    #[test]
    fn read_bounded_refuses_past_the_limit() {
        let at = vec![7u8; 1 << 10];
        assert_eq!(read_bounded(std::io::Cursor::new(&at), 1 << 10, "t").unwrap(), at);
        let past = vec![7u8; (1 << 10) + 1];
        assert!(read_bounded(std::io::Cursor::new(&past), 1 << 10, "t").is_err());
        let endless = std::io::repeat(1u8);
        assert!(read_bounded(endless, 1 << 12, "t").is_err());
    }
}
