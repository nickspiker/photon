//! Phonebook registry client — publish our own address record to the seed, and resolve another device's address from it.
//!
//! This is the replacement for the announce echo. The old `announce` response carried the whole peer list, which is how every contact learned an address on a cold start; dropping it is what made the per-record registry cutover possible (there is no aggregate blob to echo once records are addressed individually), but until this module existed there was NO seed-side discovery at all — only gossip against a store that starts empty, over paths that need an address to establish.
//!
//! The wire is deliberately thin: a record is 256 self-describing bytes, its signatures ride beside it as the egg blob the record points at by content address, and both cross as raw bytes to be verified by the RECEIVER against the codec both sides share ([`fgtw::phonebook`]). Nothing here is trusted because the seed said it — a record that fails `verify_address` is dropped exactly as if it had never arrived.
//!
//! What this does NOT do: prove the device belongs to the identity's fleet. `verify_address` proves only that the holder of `device_pubkey` signed this address under this `handle_proof`; a stranger can mint a row for any scraped `handle_proof`. That binding is the PRIMARY registry's job and is still open — see [`resolve_device_address`] for what a caller may and may not conclude.

use fgtw::phonebook::Record;

/// The request documents, the answers' verification and the error are fgtw's (fgtw::client, moved 2026-12-16 so ferros's identity service asks the same way); Photon supplies its async POST.
pub use fgtw::client::{DeviceSet, PbError as PhonebookError};
#[cfg(test)]
use fgtw::client::pb_rec_read as parse_pb_rec;

/// How long a phonebook call waits for the seed (ferros: the ip server's own stall time stands in).
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// One phonebook request to the seed (http::seed_post_async: HTTPS, or plain HTTP on ferros); a record that comes back is verified by its own eggs, as anywhere.
async fn post(doc: Result<Vec<u8>, String>) -> Result<Vec<u8>, PhonebookError> {
    let body = doc.map_err(|e| PhonebookError::Network(format!("build: {e}")))?;
    let (status, bytes) = crate::network::http::seed_post_async(body, TIMEOUT).await.map_err(|e| PhonebookError::Network(format!("post: {e}")))?;
    fgtw::client::pb_answer(status, bytes)
}

/// Publish OUR OWN signed address record so other devices can find us without gossip.
///
/// The record is signed by this device's key over `(handle_proof ‖ device_pubkey ‖ ip ‖ port ‖ local_ip ‖ timestamp)`, so the seed stores a claim it cannot forge or alter. `timestamp` is the monotonic guard: the seed refuses a record no newer than the one it holds.
///
/// The address published must be one we actually believe in: a quorum-corroborated reflexive address, never the relay sentinel. The caller owns that check; signing an unreachable address produces a signed claim that we cannot be reached, and gossip would propagate it.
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

/// Publish one already-signed registry record (primary or secondary) with its egg blob: the converge path's writer. The worker re-verifies the record's eggs and the slot-local epoch before storing; a `stale` answer is fine (a racing sibling landed first).
pub async fn put_record(rec: &Record, eggs: &[u8]) -> Result<(), PhonebookError> {
    post(fgtw::client::pb_put_doc(rec, eggs, None)).await.map(|_| ())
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
    post(fgtw::client::pb_put_doc(&rec, &eggs, Some(&set))).await.map(|_| ())
}

/// The one-round-trip primary+secondary read (fgtw::client::pb_devices_read): the identity's verified registry view, the address records and the address sets of its pointed devices.
pub async fn fetch_devices(handle_proof: &[u8; 32]) -> Result<(fgtw::phonebook::RegistryView, Vec<Record>, Vec<DeviceSet>), PhonebookError> {
    fgtw::client::pb_devices_read(&post(fgtw::client::pb_devices_doc(handle_proof)).await?, handle_proof)
}

/// Resolve one device's published address, verified (fgtw::client::pb_get_read): the holder of `device_pubkey` claims this address, and nothing here says which fleet it belongs to.
pub async fn resolve_device_address(device_pubkey: &[u8; 32]) -> Result<Record, PhonebookError> {
    fgtw::client::pb_get_read(&post(fgtw::client::pb_get_doc(device_pubkey)).await?, device_pubkey)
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
    use fgtw::phonebook::key_address;
    use vsf::VsfType;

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
