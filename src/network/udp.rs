//! UDP Transport Layer
//!
//! Handles all UDP network traffic with centralized logging. Used for: ping/pong, status updates, LAN discovery, small messages, streaming. Fallback when Photon Transport is unavailable.

#[cfg(feature = "development")]
use super::inspect::vsf_inspect;
use std::net::SocketAddr;

// The UDP socket Photon talks through: tokio's everywhere a kernel offers sockets; on ferros the type over the ip server (platform/ferros_net.rs), with the same calls.
pub use crate::platform::net::UdpSocket;

/// Centralized UDP TX - logs via vsf_inspect then sends This is THE ONLY place UDP packets should be transmitted (except LAN broadcast) Normalize a UNICAST destination for the main dual-stack (`[::]`) photon socket: a v6 socket cannot send to a plain `SocketAddr::V4` — the datagram is silently dropped — it must target the IPv4-mapped form `[::ffff:a.b.c.d]`. Some send paths construct raw V4 dests (e.g. `race_addrs` builds the LAN address from a stored `Ipv4Addr`) while others reuse a kernel-supplied `::ffff:` address (an incoming packet's src), so unicast delivery was inconsistent: ACKs (src-derived, mapped) arrived but chat messages (race_addrs, raw V4) vanished. Mapping here makes every unicast send go out in a form the dual-stack socket accepts. Only the async `send` (always the dual-stack socket) maps; `send_sync` is left raw because it serves v4 multicast/broadcast on dedicated v4 sockets, which must NOT be mapped.
fn map_v4_for_dualstack(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V4(v4) => {
            SocketAddr::new(std::net::IpAddr::V6(v4.ip().to_ipv6_mapped()), v4.port())
        }
        SocketAddr::V6(_) => addr,
    }
}

/// Canonicalise a socket address to plain IPv4 when it's an IPv4-mapped IPv6 (`::ffff:a.b.c.d`). The dual-stack `[::]` socket delivers every inbound v4 datagram in this mapped form, so a raw `src_addr` from `recv_from` and a `race_addrs`-built v4 address compare unequal despite being the same host. Canonicalise before storing, comparing, or wire-encoding an observed address (e.g. the pong reflexive echo and the punch candidate matrix) so the two representations don't flap. Inverse of [`map_v4_for_dualstack`], which is applied only at send time.
pub fn canon_socketaddr(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(std::net::IpAddr::V4(v4), v6.port()),
            None => addr,
        },
        SocketAddr::V4(_) => addr,
    }
}

pub async fn send(socket: &UdpSocket, data: &[u8], addr: SocketAddr) {
    // An empty payload is never a real datagram — it's PT's "queued, nothing to send now" signal (a small packet waiting behind an in-flight one in the stop-and-wait queue). Skip it so callers don't have to guard every send site.
    if data.is_empty() {
        return;
    }
    let addr = map_v4_for_dualstack(addr);
    #[cfg(feature = "development")]
    {
        let msg = vsf_inspect(data, "UDP", "TX", &addr.to_string());
        if !msg.is_empty() {
            crate::log(&msg);
        }
    }
    let sent = socket.send_to(data, addr).await;
    // On ferros a kist with no udp right yet makes no call and is told so (platform/ferros_net.rs); that was logged once when it was found, never once a datagram.
    #[cfg(target_os = "ferros")]
    if sent.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied) && crate::platform::ferros_net::udp_right_missing() {
        return;
    }
    crate::log_err!(sent, "UDP send to {}", addr);
}

/// Synchronous version for non-async contexts (LAN broadcast uses std::net::UdpSocket)
pub fn send_sync(
    socket: &crate::platform::net::StdUdpSocket,
    data: &[u8],
    addr: SocketAddr,
) -> std::io::Result<usize> {
    #[cfg(feature = "development")]
    {
        let msg = vsf_inspect(data, "UDP", "TX", &addr.to_string());
        if !msg.is_empty() {
            crate::log(&msg);
        }
    }
    socket.send_to(data, addr)
}

/// Log received UDP packet (call this in the receive loop)
#[cfg(feature = "development")]
pub fn log_received(data: &[u8], addr: &SocketAddr) {
    let msg = vsf_inspect(data, "UDP", "RX", &addr.to_string());
    if !msg.is_empty() {
        crate::log(&msg);
    }
}

/// Get local LAN IP address by connecting to external address This finds which interface the OS would use to reach the internet
/// Our v4 address on the interface the kernel would use to REACH `peer` — the LAN judgment for a specific peer. `get_local_ip` routes toward 1.1.1.1, which on a phone with live cellular picks the CELL interface and returns None (its address isn't usable-LAN) — so a same-subnet wifi peer read as FOREIGN and badged WAN while the media happily rode the LAN (field 2026-09-08, Nick WAN / Brittany LAN on one call). Routing toward the peer itself asks the actual question.
pub fn get_local_ip_toward(peer: std::net::Ipv4Addr) -> Option<std::net::Ipv4Addr> {
    let socket = crate::platform::net::StdUdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect((peer, 9)).ok()?; // no packets — routing lookup only
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if is_usable_lan_ipv4(ip) => Some(ip),
        _ => None,
    }
}

/// Cached for one second: the routing-lookup socket below costs bind + connect + getsockname + close, and half a dozen per-tick paths (retransmits, history recovery, relay decisions) asked for it at every vsync — 117 socket round trips a second on an idle phone (2026-09-10 tick profile). A LAN address changes on the scale of seconds, never frames.
pub fn get_local_ip() -> Option<std::net::Ipv4Addr> {
    static CACHE: std::sync::Mutex<Option<(std::time::Instant, Option<std::net::Ipv4Addr>)>> = std::sync::Mutex::new(None);
    let now = std::time::Instant::now();
    if let Ok(g) = CACHE.lock() {
        if let Some((at, ip)) = *g {
            if now.duration_since(at) < std::time::Duration::from_secs(1) {
                return ip;
            }
        }
    }
    let ip = get_local_ip_uncached();
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((now, ip));
    }
    ip
}

fn get_local_ip_uncached() -> Option<std::net::Ipv4Addr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // Connect to Cloudflare DNS - doesn't actually send packets, just sets up routing
    socket.connect("1.1.1.1:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if is_usable_lan_ipv4(ip) => Some(ip),
        _ => None,
    }
}

/// One address bound on one of our own interfaces, whether that interface is a Wi-Fi Direct group, and whether the address is one that goes away (an IPv6 privacy address, or one past its preferred lifetime).
pub struct OwnAddr {
    pub ip: std::net::IpAddr,
    pub wifi_direct: bool,
    /// A temporary (RFC 8981) or deprecated IPv6 address: fine to send from, never to publish, since a record naming it goes stale within the day (2026-11-26: siblings held the desktop's rotated-away IPv6 as its only address). Known on Linux and Windows; elsewhere false.
    pub temporary: bool,
}

/// Every address another device could reach us at on our OWN interfaces (docs/addresses.md stage 2): each up, non-loopback interface's usable LAN v4 (`is_usable_lan_ipv4`, so never the CLAT `192.0.0.4`), and its global or unique-local v6 — two or four on a v6 network, stable and temporary alike.
/// Link-local v6 is left out: it needs a scope id no peer can know.
/// The routing trick (`get_local_ip`) answers only for the interface that reaches the internet; this answers for all of them.
#[cfg(unix)]
pub fn own_interface_addrs() -> Vec<OwnAddr> {
    let mut out = Vec::new();
    let passing = passing_v6();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `head` with a list we own until freeifaddrs; on failure it returns -1 and leaves nothing to free.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return out;
    }
    let mut cur = head;
    while !cur.is_null() {
        // SAFETY: `cur` walks the list getifaddrs returned, which stays valid until the freeifaddrs below.
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        let flags = ifa.ifa_flags as libc::c_int;
        if ifa.ifa_addr.is_null() || flags & libc::IFF_UP == 0 || flags & libc::IFF_LOOPBACK != 0 {
            continue;
        }
        // SAFETY: ifa_name is a NUL-terminated name owned by the list.
        let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }.to_bytes();
        // SAFETY: the family says which sockaddr this is, and the kernel sized it for that family.
        let ip = match unsafe { (*ifa.ifa_addr).sa_family } as libc::c_int {
            libc::AF_INET => {
                let sin = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
                std::net::IpAddr::V4(std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)))
            }
            libc::AF_INET6 => {
                let sin6 = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in6) };
                std::net::IpAddr::V6(std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr))
            }
            _ => continue,
        };
        if reachable_own(ip) && !out.iter().any(|a: &OwnAddr| a.ip == ip) {
            let temporary = matches!(ip, std::net::IpAddr::V6(v6) if passing.contains(&v6));
            out.push(OwnAddr { ip, wifi_direct: name.starts_with(b"p2p"), temporary });
        }
    }
    // SAFETY: `head` came from a successful getifaddrs and is freed exactly once.
    unsafe { libc::freeifaddrs(head) };
    out
}

/// Our IPv6 addresses that go away: the kernel's temporary (IFA_F_TEMPORARY, 0x01) and deprecated (IFA_F_DEPRECATED, 0x20) ones, read from /proc/net/if_inet6 (address, index, prefix, scope, flags, name per line).
/// A file that does not open (a sandbox that hides it) names none, and every address is published as before.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn passing_v6() -> Vec<std::net::Ipv6Addr> {
    const IFA_F_TEMPORARY: u32 = 0x01;
    const IFA_F_DEPRECATED: u32 = 0x20;
    let Ok(text) = std::fs::read_to_string("/proc/net/if_inet6") else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let hex = f.next()?;
            let flags = u32::from_str_radix(f.nth(3)?, 16).ok()?;
            if flags & (IFA_F_TEMPORARY | IFA_F_DEPRECATED) == 0 {
                return None;
            }
            u128::from_str_radix(hex, 16).ok().map(std::net::Ipv6Addr::from)
        })
        .collect()
}

/// No flag list here (macOS and the BSDs keep it behind an ioctl): the main socket prefers stable source addresses instead (handle_query `prefer_stable_source`), so what peers see us at is the stable one.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn passing_v6() -> Vec<std::net::Ipv6Addr> {
    Vec::new()
}

/// An address of ours another device could reach: a usable LAN v4 (`is_usable_lan_ipv4`, never the CLAT `192.0.0.4`), or a global unicast (2000::/3) or unique-local (fc00::/7) v6 — link-local, loopback, multicast and mapped forms no peer can reach. One rule for every platform's enumeration.
fn reachable_own(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_usable_lan_ipv4(v4),
        std::net::IpAddr::V6(v6) => {
            let top = v6.segments()[0];
            top & 0xe000 == 0x2000 || top & 0xfe00 == 0xfc00
        }
    }
}

/// [`own_interface_addrs`] on Windows: GetAdaptersAddresses is its getifaddrs — every adapter that is up and not the loopback, each unicast address on it. Wi-Fi Direct is not told apart here (no stable name to read); its address is published as an interface's.
#[cfg(windows)]
pub fn own_interface_addrs() -> Vec<OwnAddr> {
    use windows::Win32::NetworkManagement::IpHelper::{GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH};
    use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6};
    const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut out = Vec::new();
    // First call sizes the list; the buffer is u64s so the structures inside it are aligned.
    let mut size: u32 = 0;
    // SAFETY: a null buffer with a zero size only asks for the size the list needs.
    unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, None, &mut size) };
    if size == 0 {
        return out;
    }
    let mut buf: Vec<u64> = vec![0; (size as usize).div_ceil(8)];
    // SAFETY: `buf` holds at least `size` bytes, as the sizing call asked; a non-zero answer (the list grew in between) leaves nothing to read.
    if unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH), &mut size) } != 0 {
        return out;
    }
    let mut ad = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !ad.is_null() {
        // SAFETY: `ad` walks the list GetAdaptersAddresses wrote into `buf`, which outlives the walk.
        let a = unsafe { &*ad };
        ad = a.Next;
        if a.OperStatus.0 != 1 || a.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
            continue; // 1 = IfOperStatusUp
        }
        let mut ua = a.FirstUnicastAddress;
        while !ua.is_null() {
            // SAFETY: the unicast list hangs off the adapter in the same buffer.
            let u = unsafe { &*ua };
            ua = u.Next;
            let sa = u.Address.lpSockaddr;
            if sa.is_null() {
                continue;
            }
            // SAFETY: the family says which sockaddr this is, and Windows sized it for that family.
            let ip = match unsafe { (*sa).sa_family } {
                f if f == AF_INET => std::net::IpAddr::V4(std::net::Ipv4Addr::from(u32::from_be(unsafe { (*(sa as *const SOCKADDR_IN)).sin_addr.S_un.S_addr }))),
                f if f == AF_INET6 => std::net::IpAddr::V6(std::net::Ipv6Addr::from(unsafe { (*(sa as *const SOCKADDR_IN6)).sin6_addr.u.Byte })),
                _ => continue,
            };
            if reachable_own(ip) && !out.iter().any(|o: &OwnAddr| o.ip == ip) {
                // A random suffix is a temporary (privacy) address and a deprecated one is past its preferred lifetime: both go away (NL_SUFFIX_ORIGIN IpSuffixOriginRandom = 3, NL_DAD_STATE IpDadStateDeprecated = 3).
                let temporary = ip.is_ipv6() && (u.SuffixOrigin.0 == 3 || u.DadState.0 == 3);
                out.push(OwnAddr { ip, wifi_direct: false, temporary });
            }
        }
    }
    out
}

/// No interface list on any other platform yet: the device publishes its reflexive and beacon-learned LAN address only.
#[cfg(not(any(unix, windows)))]
pub fn own_interface_addrs() -> Vec<OwnAddr> {
    Vec::new()
}

/// Is `ip` an address another host on our LAN could actually reach us at?
/// Rejects `192.0.0.0/24` — the IETF Protocol Assignments block (RFC 6890), whose `192.0.0.0/29` service-continuity prefix (RFC 7335) is what Android's 464XLAT CLAT hands a cellular device (`192.0.0.4`). That address is meaningful ONLY on the device's own stack; published as a peer's `local_ip` it is pure noise that makes every other device burn its PT/TCP retry budget (~17s observed) racing an unreachable candidate before the WAN path wins. Also rejects loopback and link-local, which are never useful peer LAN addresses. A cellular device thus advertises NO LAN address (correct — it has none), and its reachable WAN IPv6 carries the traffic.
pub use fgtw::traverse::gather::is_usable_lan_ipv4;

/// True for the RFC 1918 private ranges (10/8, 172.16/12, 192.168/16) — the addresses that are only reachable on a shared LAN. Used to decide whether a peer's v4 candidate is a routable public address (send freely) or a private one that's only worth trying when we're on the SAME subnet (see gather::is_foreign_peer_lan).
pub use fgtw::traverse::gather::is_private_ipv4;

/// Get LAN broadcast address for the interface that routes to internet Returns (broadcast_addr, local_ip) or None if unable to determine
///
/// On Linux: parses `ip addr` output to find actual broadcast address Fallback: assumes /24 subnet and computes broadcast from local IP
pub fn get_broadcast_addr() -> Option<(std::net::Ipv4Addr, std::net::Ipv4Addr)> {
    let local_ip = get_local_ip()?;

    // Try to get actual broadcast address from system
    #[cfg(target_os = "linux")]
    {
        if let Some(broadcast) = get_broadcast_from_system(&local_ip) {
            return Some((broadcast, local_ip));
        }
    }

    // Fallback: assume /24 subnet (most common home/office network) e.g., a.b.c.d -> a.b.c.255
    let octets = local_ip.octets();
    let broadcast = std::net::Ipv4Addr::new(octets[0], octets[1], octets[2], 255);
    Some((broadcast, local_ip))
}

/// Parse broadcast address from `ip addr` output on Linux
#[cfg(target_os = "linux")]
fn get_broadcast_from_system(local_ip: &std::net::Ipv4Addr) -> Option<std::net::Ipv4Addr> {
    use std::process::Command;

    let output = Command::new("ip").args(["addr", "show"]).output().ok()?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let local_str = local_ip.to_string();

    // Find line containing our local IP and extract broadcast address Format: "inet a.b.c.d/24 brd a.b.c.255 scope global ..."
    for line in stdout.lines() {
        if line.contains(&local_str) && line.contains("brd") {
            // Parse: inet IP/prefix brd BROADCAST ...
            let parts: Vec<&str> = line.split_whitespace().collect();
            if let Some(brd_idx) = parts.iter().position(|&s| s == "brd") {
                if let Some(brd_addr) = parts.get(brd_idx + 1) {
                    if let Ok(broadcast) = brd_addr.parse::<std::net::Ipv4Addr>() {
                        return Some(broadcast);
                    }
                }
            }
        }
    }
    None
}

/// Parse a LAN discovery packet: (handle_proof, the beaconing device's LAN address at its frame port, device_pubkey) if valid, None otherwise. The beacon's codec is fgtw's (`fgtw::protocol::parse_beacon`, shared with ferros and every fleet client).
/// The address keeps the source's family: an IPv4 or v4-mapped source is a V4 address, a pure IPv6 source keeps its scope id, so a link-local beacon from a machine with no IPv4 (a Windows joiner on 169.254.x alone, 2026-11-29) is answered and joined like any other.
pub fn parse_lan_discovery(packet: &[u8], src_addr: SocketAddr) -> Option<([u8; 32], SocketAddr, Option<[u8; 32]>)> {
    let (handle_proof, port, device_pubkey) = fgtw::protocol::parse_beacon(packet)?;
    let lan_addr = match src_addr {
        SocketAddr::V4(v4) => SocketAddr::new(std::net::IpAddr::V4(*v4.ip()), port),
        SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(std::net::IpAddr::V4(v4), port),
            None => SocketAddr::V6(std::net::SocketAddrV6::new(*v6.ip(), port, 0, v6.scope_id())),
        },
    };
    Some((handle_proof, lan_addr, device_pubkey))
}

/// `addr` at another port, its family and scope kept (a v6 link-local source answers only with its scope id).
pub fn with_port(addr: SocketAddr, port: u16) -> SocketAddr {
    let mut a = addr;
    a.set_port(port);
    a
}

/// The index of every up, non-loopback interface carrying an IPv6 address: the link-local discovery group is joined and sent on each (one join on interface 0 reached one interface and the beacon never crossed the rest, 2026-11-29).
#[cfg(unix)]
pub fn interface_indices() -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `head` with a list we own until freeifaddrs; on failure it returns -1 and leaves nothing to free.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return out;
    }
    let mut cur = head;
    while !cur.is_null() {
        // SAFETY: `cur` walks the list getifaddrs returned, which stays valid until the freeifaddrs below.
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        let flags = ifa.ifa_flags as libc::c_int;
        if ifa.ifa_addr.is_null() || flags & libc::IFF_UP == 0 || flags & libc::IFF_LOOPBACK != 0 {
            continue;
        }
        // SAFETY: the family says which sockaddr this is; only the v6 entries name an interface the group lives on.
        if unsafe { (*ifa.ifa_addr).sa_family } as libc::c_int != libc::AF_INET6 {
            continue;
        }
        // SAFETY: ifa_name is a NUL-terminated name owned by the list.
        let index = unsafe { libc::if_nametoindex(ifa.ifa_name) };
        if index != 0 && !out.contains(&index) {
            out.push(index);
        }
    }
    // SAFETY: `head` came from a successful getifaddrs and is freed exactly once.
    unsafe { libc::freeifaddrs(head) };
    out
}

/// [`interface_indices`] on Windows: each up, non-loopback adapter's IPv6 interface index.
#[cfg(windows)]
pub fn interface_indices() -> Vec<u32> {
    use windows::Win32::NetworkManagement::IpHelper::{GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH};
    use windows::Win32::Networking::WinSock::AF_UNSPEC;
    const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut out: Vec<u32> = Vec::new();
    let mut size: u32 = 0;
    // SAFETY: a null buffer with a zero size only asks for the size the list needs.
    unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, None, &mut size) };
    if size == 0 {
        return out;
    }
    let mut buf: Vec<u64> = vec![0; (size as usize).div_ceil(8)];
    // SAFETY: `buf` holds at least `size` bytes, as the sizing call asked; a non-zero answer leaves nothing to read.
    if unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH), &mut size) } != 0 {
        return out;
    }
    let mut ad = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !ad.is_null() {
        // SAFETY: `ad` walks the list GetAdaptersAddresses wrote into `buf`, which outlives the walk.
        let a = unsafe { &*ad };
        ad = a.Next;
        if a.OperStatus.0 != 1 || a.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
            continue;
        }
        if a.Ipv6IfIndex != 0 && !out.contains(&a.Ipv6IfIndex) {
            out.push(a.Ipv6IfIndex);
        }
    }
    out
}

/// No interface list on any other platform yet: the group is joined on the default interface alone.
#[cfg(not(any(unix, windows)))]
pub fn interface_indices() -> Vec<u32> {
    Vec::new()
}

/// Build the LAN discovery broadcast, stamped now (`fgtw::protocol::beacon`): the handle proof as the header's provenance, the frame port and the device key in the section; unsigned, provenance only.
pub fn build_lan_discovery(handle_proof: [u8; 32], port: u16, device_pubkey: [u8; 32]) -> Vec<u8> {
    fgtw::protocol::beacon(handle_proof, port, device_pubkey, vsf::eagle_time_oscillations())
}

#[cfg(test)]
mod lan_addr_tests {
    use super::is_usable_lan_ipv4;
    use std::net::Ipv4Addr;

    /// Our own interface list never offers an address no peer could reach: no loopback, no link-local, no CLAT, no v6 outside global and unique-local.
    #[test]
    fn own_interface_addrs_are_all_reachable_kinds() {
        for a in super::own_interface_addrs() {
            match a.ip {
                std::net::IpAddr::V4(v4) => assert!(is_usable_lan_ipv4(v4), "{} is not a usable v4", v4),
                std::net::IpAddr::V6(v6) => {
                    let top = v6.segments()[0];
                    assert!(top & 0xe000 == 0x2000 || top & 0xfe00 == 0xfc00, "{} is neither global nor unique-local", v6);
                }
            }
        }
    }

    /// The discovery beacon must round-trip thru its own parser. Field, 2026-08-11: every device logged Multicast RX for every beacon and ZERO "Discovered peer" — the parse failed fleet-wide, silently, which is why LAN candidates only ever came from the (WAN-only-when-multi-homed) registry records and same-LAN peers parked on relay.
    #[test]
    fn lan_discovery_beacon_round_trips() {
        let packet = super::build_lan_discovery([7u8; 32], 4383, [9u8; 32]);
        assert!(!packet.is_empty(), "beacon build produced no bytes");
        let src: std::net::SocketAddr = "192.168.1.5:9999".parse().unwrap();
        let (hp, lan_addr, dev) = super::parse_lan_discovery(&packet, src).expect("our own beacon must parse");
        assert_eq!(hp, [7u8; 32]);
        assert_eq!(lan_addr, "192.168.1.5:4383".parse().unwrap(), "the ip comes from the source, the port from the beacon");
        assert_eq!(dev, Some([9u8; 32]));
        // A v4-mapped source is a v4 address; a pure v6 source keeps its scope id (2026-12-02).
        let mapped: std::net::SocketAddr = "[::ffff:192.168.1.5]:9999".parse().unwrap();
        let (_, lan_addr, _) = super::parse_lan_discovery(&packet, mapped).unwrap();
        assert_eq!(lan_addr, "192.168.1.5:4383".parse().unwrap(), "a v4-mapped source is a v4 address");
        let link_local = std::net::SocketAddr::V6(std::net::SocketAddrV6::new("fe80::1".parse().unwrap(), 9999, 0, 7));
        let (_, lan_addr, _) = super::parse_lan_discovery(&packet, link_local).unwrap();
        match lan_addr {
            std::net::SocketAddr::V6(v6) => {
                assert_eq!(v6.port(), 4383);
                assert_eq!(v6.scope_id(), 7, "a link-local source keeps its scope id");
            }
            _ => panic!("a pure v6 source stays v6"),
        }
    }

    #[test]
    fn rejects_clat_and_specials_keeps_real_lan() {
        // 464XLAT CLAT + the whole service-continuity /24 → unusable.
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(192, 0, 0, 4)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(192, 0, 0, 1)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(127, 0, 0, 1)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(169, 254, 1, 1)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(0, 0, 0, 0)));
        // Real private LANs → usable. Note 192.0.1.x and 192.168.x are NOT in 192.0.0.0/24.
        assert!(is_usable_lan_ipv4(Ipv4Addr::new(192, 168, 0, 197)));
        assert!(is_usable_lan_ipv4(Ipv4Addr::new(10, 0, 0, 5)));
        assert!(is_usable_lan_ipv4(Ipv4Addr::new(192, 0, 1, 4)));
    }
}
