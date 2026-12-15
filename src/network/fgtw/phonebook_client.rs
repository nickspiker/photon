//! Phonebook registry client — publish our own address record to the seed, and resolve another device's address from it.
//!
//! This is the replacement for the announce echo. The old `announce` response carried the whole peer list, which is how every contact learned an address on a cold start; dropping it is what made the per-record registry cutover possible (there is no aggregate blob to echo once records are addressed individually), but until this module existed there was NO seed-side discovery at all — only gossip against a store that starts empty, over paths that need an address to establish.
//!
//! The wire is deliberately thin: a record is 256 self-describing bytes, its signatures ride beside it as the egg blob the record points at by content address, and both cross as raw bytes to be verified by the RECEIVER against the codec both sides share ([`fgtw::phonebook`]). Nothing here is trusted because the seed said it — a record that fails `verify_address` is dropped exactly as if it had never arrived.
//!
//! What this does NOT do: prove the device belongs to the identity's fleet. `verify_address` proves only that the holder of `device_pubkey` signed this address under this `handle_proof`; a stranger can mint a row for any scraped `handle_proof`. That binding is the PRIMARY registry's job and is still open — see [`resolve_device_address`] for what a caller may and may not conclude.

use fgtw::phonebook::{key_address, Key, Record, STRIDE};
use vsf::VsfType;

#[cfg(not(target_os = "ferros"))]
use crate::network::http::SEED_HTTPS as FGTW_URL;

/// How long a phonebook call may take. Short: this runs on the address-discovery path, where a slow answer is worse than no answer (the caller falls back to gossip/relay, which still works).
#[cfg(not(target_os = "ferros"))]
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Debug)]
pub enum PhonebookError {
    Network(String),
    NotFound,
    Rejected(String),
    /// The seed returned a record whose own signature does not verify. Treated as absence, never as data — a seed that serves a forged row must not be able to redirect anyone.
    Unverified(String),
}

impl std::fmt::Display for PhonebookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PhonebookError::Network(s) => write!(f, "network: {}", s),
            PhonebookError::NotFound => write!(f, "no record"),
            PhonebookError::Rejected(s) => write!(f, "rejected: {}", s),
            PhonebookError::Unverified(why) => write!(f, "record failed verification: {}", why),
        }
    }
}

/// ferros: the same POST over plain HTTP; a record that comes back is verified by its own eggs, as anywhere.
#[cfg(target_os = "ferros")]
async fn post(body: Vec<u8>) -> Result<Vec<u8>, PhonebookError> {
    let (status, bytes) = crate::network::http::seed_post_plain_async(body).await.map_err(|e| PhonebookError::Network(format!("post: {e}")))?;
    if let Some((reason, detail)) = fgtw::client::error_frame(&bytes) {
        return Err(match reason.as_str() {
            "not_found" => PhonebookError::NotFound,
            _ => PhonebookError::Rejected(format!("{reason}: {detail}")),
        });
    }
    if !(200..300).contains(&status) {
        return Err(PhonebookError::Network(format!("transport {status}")));
    }
    Ok(bytes)
}

#[cfg(not(target_os = "ferros"))]
async fn post(body: Vec<u8>) -> Result<Vec<u8>, PhonebookError> {
    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| PhonebookError::Network(format!("client: {}", e)))?;
    let response = client
        .post(FGTW_URL)
        .header("Content-Type", "application/octet-stream")
        .body(body)
        .send()
        .await
        .map_err(|e| PhonebookError::Network(format!("post: {}", e)))?;
    let status = response.status();
    let bytes = response.bytes().await.unwrap_or_default().to_vec();
    if let Some((reason, detail)) = fgtw::client::error_frame(&bytes) {
        return Err(match reason.as_str() {
            "not_found" => PhonebookError::NotFound,
            _ => PhonebookError::Rejected(format!("{reason}: {detail}")),
        });
    }
    if !status.is_success() {
        return Err(PhonebookError::Network(format!("transport {}", status)));
    }
    Ok(bytes)
}

/// Publish OUR OWN signed address record so other devices can find us without gossip.
///
/// The record is signed by this device's key over `(handle_proof ‖ device_pubkey ‖ ip ‖ port ‖ local_ip ‖ timestamp)`, so the seed stores a claim it cannot forge or alter. `timestamp` is the monotonic guard: the seed refuses a record no newer than the one it holds, which stops a captured row being replayed to roll our address back to somewhere an attacker can reach.
///
/// The address published must be one we actually believe in — a quorum-corroborated reflexive address, never the relay sentinel. The caller owns that check; signing an unreachable address produces a signed claim that we cannot be reached, and gossip would propagate it faithfully.
pub async fn publish_address(
    signer: &impl fgtw::pq::FleetSigner,
    mask: fgtw::fleet::scheme::Mask,
    handle_proof: &[u8; 32],
    addr: std::net::SocketAddr,
    local_ip: Option<std::net::IpAddr>,
    local_port: u16,
) -> Result<(), PhonebookError> {
    let (rec, eggs) = Record::sign_device_address(
        signer,
        mask,
        handle_proof,
        &ip_to_bytes(addr.ip()),
        addr.port(),
        &local_ip.map(ip_to_bytes).unwrap_or([0u8; 16]),
        local_port,
        vsf::eagle_time_oscillations(),
    );
    debug_assert!(rec.verify_address(&eggs), "a record we just signed must verify");
    put_record(&rec, &eggs).await
}

/// Publish one already-signed registry record (primary or secondary) with its egg blob — the converge path's writer. The worker re-verifies the record's eggs and the slot-local epoch before storing; a `stale` answer is fine (a racing sibling landed first) and surfaces as Rejected for the caller to ignore.
pub async fn put_record(rec: &Record, eggs: &[u8]) -> Result<(), PhonebookError> {
    put_fields(vec![
        ("rec".to_string(), VsfType::v(b'r', rec.0.to_vec())),
        ("eggs".to_string(), VsfType::v(b'r', eggs.to_vec())),
    ])
    .await
}

/// Publish EVERY address we have as one signed set (docs/addresses.md stage 3), beside the single-address record older readers take.
/// The set replaces the last one whole; its timestamp is the slot's monotonic guard, so a set older than the one the seed holds is refused as stale.
pub async fn publish_address_set(
    signer: &impl fgtw::pq::FleetSigner,
    mask: fgtw::fleet::scheme::Mask,
    handle_proof: &[u8; 32],
    entries: &[fgtw::phonebook::SetAddr],
) -> Result<(), PhonebookError> {
    let (rec, eggs, set) = Record::sign_device_address_set(signer, mask, handle_proof, entries, vsf::eagle_time_oscillations());
    debug_assert!(rec.verify_address_set(&eggs, &set), "a set we just signed must verify");
    put_fields(vec![
        ("rec".to_string(), VsfType::v(b'r', rec.0.to_vec())),
        ("eggs".to_string(), VsfType::v(b'r', eggs)),
        ("set".to_string(), VsfType::v(b'r', set)),
    ])
    .await
}

async fn put_fields(fields: Vec<(String, VsfType)>) -> Result<(), PhonebookError> {
    let body = vsf::VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .add_section("pb_put", fields)
        .build()
        .map_err(|e| PhonebookError::Network(format!("build: {}", e)))?;
    post(body).await?;
    Ok(())
}

/// A signature that "does not verify" is either a blob that no longer PARSES as the `n` egg lists the record expects, or a parse whose signature fails: name which, with the schemes it carries.
fn egg_blob_shape(blob: &[u8], n: usize) -> String {
    match fgtw::phonebook::eggs_blob_lists(blob, n) {
        None => format!("egg blob does not parse as {} list(s) ({} bytes, starts {})", n, blob.len(), hex::encode(&blob[..blob.len().min(12)])),
        Some(lists) => format!("egg blob parses ({} list(s), schemes {:?}) but the signature fails", lists.len(), lists.iter().map(|l| l.iter().map(|e| e.scheme).collect::<Vec<_>>()).collect::<Vec<_>>()),
    }
}

/// WHICH check a registry failed (field 2026-10-21: 268 bare "record failed verification" on the desktop, every one of Nick's devices "Unverified" — the error named no cause). Walks RegistryView::verify's checks in the same order and names the first failure, with the record it failed on.
fn unverified_reason(view: &fgtw::phonebook::RegistryView, handle_proof: &[u8; 32]) -> String {
    let rec = |r: &Record| format!("index {} epoch {} device {}", r.index(), r.epoch(), crate::fp(&r.device_pubkey()));
    if let Some(c) = &view.count {
        let Some(blob) = view.blob(c) else { return format!("count record's egg blob missing (count {}, {} blob(s) held)", c.count(), view.blobs.len()) };
        if !c.verify_count(blob) {
            return format!("count record's signature does not verify (count {}, epoch {}, witness {}): {}", c.count(), c.epoch(), crate::fp(&c.witness()), egg_blob_shape(blob, 2));
        }
        if !c.verify_departure(blob) {
            return format!("count record's departure consent does not verify (epoch {})", c.epoch());
        }
        if c.handle_proof() != *handle_proof {
            return format!("count record names identity {}", crate::fp(&c.handle_proof()));
        }
        if c.count() as usize != view.pointers.len() {
            return format!("count says {} but {} pointer(s) came back", c.count(), view.pointers.len());
        }
    } else if !view.pointers.is_empty() {
        return format!("{} pointer(s) but no count record", view.pointers.len());
    }
    for (i, p) in view.pointers.iter().enumerate() {
        let Some(blob) = view.blob(p) else { return format!("pointer's egg blob missing ({})", rec(p)) };
        if !p.verify_placement(blob) {
            return format!("pointer's placement signature does not verify ({}, placer {}): {}", rec(p), crate::fp(&p.placer()), egg_blob_shape(blob, 1));
        }
        if p.handle_proof() != *handle_proof {
            return format!("pointer names identity {} ({})", crate::fp(&p.handle_proof()), rec(p));
        }
        if p.index() as usize != i {
            return format!("pointer run is not dense: slot {} holds {}", i, rec(p));
        }
    }
    "no single check failed (verify and this walk disagree)".to_string()
}

/// The one-round-trip primary+secondary read: the identity's count record, its pointer run, and every pointed device's address record. Verified document in, per-record verification here: the count and placements must verify cryptographically, addresses must verify AND belong to a pointed device. MEMBERSHIP of the signers is the caller's check, against the fold it holds.
pub async fn fetch_devices(
    handle_proof: &[u8; 32],
) -> Result<(fgtw::phonebook::RegistryView, Vec<Record>, Vec<DeviceSet>), PhonebookError> {
    let body = vsf::VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .add_section(
            "pb_devices",
            vec![("hp".to_string(), VsfType::hP(handle_proof.to_vec()))],
        )
        .build()
        .map_err(|e| PhonebookError::Network(format!("build: {}", e)))?;
    let bytes = post(body).await?;

    let schema = vsf::schema::SectionSchema::new("pb_devices")
        .field("rec", vsf::schema::TypeConstraint::Any)
        .field("eggs", vsf::schema::TypeConstraint::Any)
        .field("set", vsf::schema::TypeConstraint::Any);
    let section = vsf::schema::SectionBuilder::parse_document(schema, &bytes, None)
        .map_err(|_| PhonebookError::NotFound)?;
    let mut view = fgtw::phonebook::RegistryView::default();
    let mut addresses = Vec::new();
    let mut set_records = Vec::new();
    for field in section.get_fields("eggs") {
        if let Some(VsfType::v(_, b)) = field.values.first() {
            view.add_blob(b.clone());
        }
    }
    // Address sets, filed by content address like the eggs: each set record names its own by pointer.
    let sets: Vec<([u8; 32], Vec<u8>)> = section
        .get_fields("set")
        .into_iter()
        .filter_map(|f| match f.values.first() {
            Some(VsfType::v(_, b)) => Some((fgtw::phonebook::address_set_ptr(b), b.clone())),
            _ => None,
        })
        .collect();
    for field in section.get_fields("rec") {
        let Some(VsfType::v(_, b)) = field.values.first() else {
            continue;
        };
        if b.len() != STRIDE {
            continue;
        }
        let mut a = [0u8; STRIDE];
        a.copy_from_slice(b);
        let rec = Record(a);
        match rec.kind() {
            fgtw::phonebook::RecordKind::IdentityCount => view.count = Some(rec),
            fgtw::phonebook::RecordKind::DevicePointer => view.pointers.push(rec),
            fgtw::phonebook::RecordKind::DeviceAddress => addresses.push(rec),
            fgtw::phonebook::RecordKind::DeviceAddressSet => set_records.push(rec),
            fgtw::phonebook::RecordKind::Empty => {}
        }
    }
    // The pointer run arrives in read order but storage owes us nothing — sort by index, then let verify() judge density and signatures.
    view.pointers.sort_by_key(|p| p.index());
    if !view.verify(handle_proof) {
        return Err(PhonebookError::Unverified(unverified_reason(&view, handle_proof)));
    }
    let pointed: Vec<[u8; 32]> = view.devices();
    addresses.retain(|a| {
        view.blob(a).is_some_and(|eggs| a.verify_address(eggs))
            && a.handle_proof() == *handle_proof
            && pointed.contains(&a.device_pubkey())
    });
    // A set counts only as its signature, identity and pointer say: signed by a pointed device under this identity, over exactly the set it points at.
    let device_sets = set_records
        .iter()
        .filter(|s| s.handle_proof() == *handle_proof && pointed.contains(&s.device_pubkey()))
        .filter_map(|s| {
            let set = &sets.iter().find(|(p, _)| *p == s.set_ptr())?.1;
            if !view.blob(s).is_some_and(|eggs| s.verify_address_set(eggs, set)) {
                return None;
            }
            Some(DeviceSet { device: s.device_pubkey(), published: s.epoch(), addrs: fgtw::phonebook::address_set_entries(set)? })
        })
        .collect();
    Ok((view, addresses, device_sets))
}

/// Every address one device published, freshest first, as its verified set said.
pub struct DeviceSet {
    pub device: [u8; 32],
    /// The set's own timestamp (Eagle oscillations): every address in it was current then.
    pub published: i64,
    pub addrs: Vec<fgtw::phonebook::SetAddr>,
}

/// Resolve one device's published address.
///
/// The returned record is signature-verified HERE, so the caller can rely on "the holder of `device_pubkey` claims this address". The caller may NOT conclude the device belongs to any particular fleet — `handle_proof` is inside the signature, so the device did claim it, but nothing yet proves a current member of that fleet ever vouched for the device. Use it to ADDRESS a device you already have reason to care about (a contact's known device pubkey), not to accept a stranger into a fleet.
pub async fn resolve_device_address(device_pubkey: &[u8; 32]) -> Result<Record, PhonebookError> {
    let key: Key = key_address(device_pubkey);
    let body = vsf::VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .add_section(
            "pb_get",
            vec![("key".to_string(), VsfType::v(b'r', key.to_vec()))],
        )
        .build()
        .map_err(|e| PhonebookError::Network(format!("build: {}", e)))?;
    let bytes = post(body).await?;

    let (rec, eggs) = parse_pb_rec(&bytes).ok_or(PhonebookError::NotFound)?;
    // Verify before returning: a record that fails is absence, not data.
    if !rec.verify_address(&eggs) {
        return Err(PhonebookError::Unverified(format!("address record's signature does not verify (device {}, epoch {}): {}", crate::fp(&rec.device_pubkey()), rec.epoch(), egg_blob_shape(&eggs, 1))));
    }
    // The record must be the one we asked for. Without this a seed could answer any query with any valid record and silently redirect us to a device we never asked about.
    if rec.key() != Some(key) {
        return Err(PhonebookError::Unverified("the seed answered with a different record than the one asked for".to_string()));
    }
    Ok(rec)
}

/// Pull the raw 256-byte record and its egg blob out of a `pb_rec` response frame. Verified read: header + provenance self-consistency before any field is trusted; the record's own eggs are checked by the caller on top. A frame without a blob yields an empty one, which verifies as nothing.
fn parse_pb_rec(bytes: &[u8]) -> Option<(Record, Vec<u8>)> {
    let schema = vsf::schema::SectionSchema::new("pb_rec")
        .field("rec", vsf::schema::TypeConstraint::Any)
        .field("eggs", vsf::schema::TypeConstraint::Any);
    let section = vsf::schema::SectionBuilder::parse_document(schema, bytes, None).ok()?;
    let rec = match section
        .get_fields("rec")
        .first()
        .and_then(|f| f.values.first())
    {
        Some(VsfType::v(_, b)) if b.len() == STRIDE => {
            let mut a = [0u8; STRIDE];
            a.copy_from_slice(b);
            Record(a)
        }
        _ => return None,
    };
    let eggs = match section.get_fields("eggs").first().and_then(|f| f.values.first()) {
        Some(VsfType::v(_, b)) => b.clone(),
        _ => Vec::new(),
    };
    Some((rec, eggs))
}

/// v4 as `::ffff:a.b.c.d` so the field is fixed width — the record layout stores one 16-byte slot for either family.
fn ip_to_bytes(ip: std::net::IpAddr) -> [u8; 16] {
    match ip {
        std::net::IpAddr::V4(v4) => v4.to_ipv6_mapped().octets(),
        std::net::IpAddr::V6(v6) => v6.octets(),
    }
}

/// The inverse of [`ip_to_bytes`]: unwrap a v4-mapped address back to a real v4 so it compares equal to addresses learned off the wire (a `::ffff:` form would never match a stored v4 and would be punched at as a v6 host).
pub fn bytes_to_ip(b: &[u8; 16]) -> std::net::IpAddr {
    let v6 = std::net::Ipv6Addr::from(*b);
    match v6.to_ipv4_mapped() {
        Some(v4) => std::net::IpAddr::V4(v4),
        None => std::net::IpAddr::V6(v6),
    }
}

/// The socket address a resolved record points at, or `None` when the record carries no usable address (an all-zero IP is the unwritten/absent case, and adopting it would send to a black hole).
pub fn record_socket_addr(rec: &Record) -> Option<std::net::SocketAddr> {
    let ip = bytes_to_ip(&rec.ip());
    if ip.is_unspecified() || rec.port() == 0 {
        return None;
    }
    Some(std::net::SocketAddr::new(ip, rec.port()))
}

/// The LAN address a resolved record carries, if any: its LAN IP at the port the device STATED it listens on, else PHOTON_PORT — never the public port, which is the NAT's mapping (2026-10-15).
pub fn record_local_addr(rec: &Record) -> Option<std::net::SocketAddr> {
    let ip = bytes_to_ip(&rec.local_ip());
    if ip.is_unspecified() {
        return None;
    }
    let port = if rec.local_port() != 0 { rec.local_port() } else { crate::PHOTON_PORT };
    Some(std::net::SocketAddr::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(seed: u8) -> fgtw::keys::Keypair {
        fgtw::keys::Keypair::from_seed(&[seed; 32])
    }
    const B: fgtw::fleet::scheme::Mask = fgtw::fleet::scheme::MASK_BASE;

    /// A v4 address must survive the mapped-form round trip as a REAL v4 — if it came back as `::ffff:a.b.c.d` it would never compare equal to the same address learned off the wire, and the punch would treat it as a v6 host that needs no hole.
    #[test]
    fn a_v4_address_round_trips_unmapped() {
        let v4: std::net::IpAddr = "192.168.0.42".parse().unwrap();
        assert_eq!(bytes_to_ip(&ip_to_bytes(v4)), v4);
        let v6: std::net::IpAddr = "2600:100f:b0c8:2029::1".parse().unwrap();
        assert_eq!(bytes_to_ip(&ip_to_bytes(v6)), v6);
    }

    /// The full publish-side shape: what we sign is what a resolver reads back, addresses intact — and the LAN address carries the port the device LISTENS on, never the NAT's public mapping (2026-10-15, Jon: a LAN candidate of 192.168.1.66:49189 could never connect).
    #[test]
    fn a_published_record_reads_back_with_its_addresses() {
        let dev = key(1);
        let addr: std::net::SocketAddr = "66.135.65.206:49189".parse().unwrap();
        let lan: std::net::IpAddr = "192.168.0.40".parse().unwrap();
        let (rec, eggs) = Record::sign_device_address(&dev, B, &[3u8; 32], &ip_to_bytes(addr.ip()), addr.port(), &ip_to_bytes(lan), 3546, 77);
        assert!(rec.verify_address(&eggs));
        assert_eq!(record_socket_addr(&rec), Some(addr));
        assert_eq!(record_local_addr(&rec), Some(std::net::SocketAddr::new(lan, 3546)), "the stated LAN port");
        // A record minted before the field: the LAN side assumes PHOTON_PORT, not the public 49189.
        let (old, old_eggs) = Record::sign_device_address(&dev, B, &[3u8; 32], &ip_to_bytes(addr.ip()), addr.port(), &ip_to_bytes(lan), 0, 77);
        assert!(old.verify_address(&old_eggs));
        assert_eq!(record_local_addr(&old), Some(std::net::SocketAddr::new(lan, crate::PHOTON_PORT)));
    }

    /// An all-zero address slot is ABSENCE, not `0.0.0.0` — adopting it as a peer endpoint is the relay-sentinel poisoning that made sends go nowhere while `validated_path` looked Some.
    #[test]
    fn an_empty_address_slot_is_absence() {
        let dev = key(2);
        let (rec, _) = Record::sign_device_address(&dev, B, &[3u8; 32], &[0u8; 16], 0, &[0u8; 16], 0, 5);
        assert_eq!(record_socket_addr(&rec), None);
        assert_eq!(record_local_addr(&rec), None);
    }

    /// A response frame carrying a record for a DIFFERENT device must be refused by the key check in `resolve_device_address` — the parse itself is agnostic, so pin that the keys differ and the comparison is the thing that catches it.
    #[test]
    fn a_record_for_another_device_has_a_different_key() {
        let ours = key(1);
        let theirs = key(9);
        let (rec, eggs) = Record::sign_device_address(&theirs, B, &[3u8; 32], &[1u8; 16], 4383, &[0u8; 16], 0, 5);
        assert!(
            rec.verify_address(&eggs),
            "their record is genuinely valid — validity is not enough"
        );
        assert_ne!(
            rec.key(),
            Some(key_address(&ours.public.to_bytes())),
            "a valid record for the wrong device must not satisfy our query"
        );
    }

    /// LIVE smoke check against the deployed seed — `#[ignore]`d so it never runs in the normal suite (it needs the network and a deployed worker). Run explicitly after a deploy: `cargo test --lib phonebook_client -- --ignored --nocapture`
    ///
    /// Asserts the ROUTE exists: an unknown section answers `unknown_op`, so a `not_found` for a key that cannot exist is the positive result.
    #[test]
    #[ignore]
    fn live_seed_answers_a_phonebook_lookup() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let missing = [0x5Au8; 32];
        let res = rt.block_on(resolve_device_address(&missing));
        match res {
            Err(PhonebookError::NotFound) => {}
            Err(PhonebookError::Rejected(m)) if m.starts_with("unknown_op") => {
                panic!("pb_get route is NOT deployed: {m}")
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    /// LIVE end-to-end: publish a record for a throwaway device key, then resolve it back and confirm the address survives the round trip thru R2. `#[ignore]`d — network + deploy. Uses a key derived from the current time so repeat runs never fight the monotonic guard.
    #[test]
    #[ignore]
    fn live_publish_then_resolve_round_trips() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let mut seed = [0u8; 32];
        seed[..8].copy_from_slice(&vsf::eagle_time_oscillations().to_le_bytes());
        let dev = fgtw::keys::Keypair::from_seed(&seed);
        let pubkey = dev.public.to_bytes();
        let addr: std::net::SocketAddr = "203.0.113.7:4383".parse().unwrap();
        let lan: std::net::IpAddr = "192.168.7.7".parse().unwrap();

        rt.block_on(publish_address(&dev, B, &[0xABu8; 32], addr, Some(lan), crate::PHOTON_PORT))
            .expect("publish succeeds");
        let rec = rt
            .block_on(resolve_device_address(&pubkey))
            .expect("resolve finds it");
        assert!(record_socket_addr(&rec).is_some());
        assert_eq!(
            record_socket_addr(&rec),
            Some(addr),
            "the public address round trips"
        );
        assert_eq!(
            rec.handle_proof(),
            [0xABu8; 32],
            "the signed handle_proof round trips"
        );
        println!(
            "live round trip OK: {} lan={:?}",
            addr,
            record_local_addr(&rec)
        );
    }

    /// The exact frame the worker's `pb_get` builds must parse here. This is the wire contract between the two halves; a type or stride change on either side breaks discovery silently.
    #[test]
    fn a_pb_rec_frame_parses_back_to_the_record() {
        let dev = key(4);
        let (rec, eggs) = Record::sign_device_address(&dev, B, &[3u8; 32], &[7u8; 16], 4383, &[8u8; 16], 0, 12);
        let frame = vsf::VsfBuilder::new()
            .creation_time_oscillations(vsf::eagle_time_oscillations())
            .add_section(
                "pb_rec",
                vec![
                    ("rec".to_string(), VsfType::v(b'r', rec.0.to_vec())),
                    ("eggs".to_string(), VsfType::v(b'r', eggs.clone())),
                ],
            )
            .build()
            .expect("frame builds");
        let (parsed, parsed_eggs) = parse_pb_rec(&frame).expect("frame parses");
        assert_eq!(parsed.0, rec.0);
        assert_eq!(parsed_eggs, eggs);
        assert!(parsed.verify_address(&parsed_eggs));
        // The worker serves a record whose blob went missing bare; that is absence, not a record.
        let bare = vsf::VsfBuilder::new()
            .creation_time_oscillations(vsf::eagle_time_oscillations())
            .add_section("pb_rec", vec![("rec".to_string(), VsfType::v(b'r', rec.0.to_vec()))])
            .build()
            .expect("frame builds");
        let (bare_rec, bare_eggs) = parse_pb_rec(&bare).expect("frame parses");
        assert!(!bare_rec.verify_address(&bare_eggs));
    }
}
