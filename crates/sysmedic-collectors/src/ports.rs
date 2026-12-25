use sysmedic_core::snapshot::ListeningPort;
use sysmedic_core::{Collector, Snapshot};

use crate::util;

/// TCP state 0x0A == LISTEN (see include/net/tcp_states.h).
const TCP_LISTEN: &str = "0A";
/// TCP state 0x01 == ESTABLISHED, which UDP rows use for a connected socket.
const UDP_CONNECTED: &str = "01";

/// The kernel's default `net.ipv4.ip_local_port_range`, used when the sysctl
/// cannot be read.
const DEFAULT_EPHEMERAL: std::ops::RangeInclusive<u16> = 32768..=60999;

/// UDP services whose well-known port sits inside the ephemeral range, and
/// must be reported all the same: Tailscale and WireGuard. The firewall
/// preview names what will be blocked, and a VPN endpoint is exactly the kind
/// of thing that list must not leave out.
const SERVICES_IN_EPHEMERAL_RANGE: &[u16] = &[41641, 51820];

pub struct PortsCollector;

impl Collector for PortsCollector {
    fn name(&self) -> &'static str {
        "ports"
    }

    fn collect(&self, snapshot: &mut Snapshot) {
        let mut ports = Vec::new();
        if let Some(v4) = util::read_file("/proc/net/tcp") {
            ports.extend(parse_proc_net_tcp(&v4, "tcp", false));
        }
        if let Some(v6) = util::read_file("/proc/net/tcp6") {
            ports.extend(parse_proc_net_tcp(&v6, "tcp6", true));
        }
        // UDP too: the security audit describes itself as "services listening
        // on the network", and a TCP-only sweep silently missed everything
        // that speaks UDP — mDNS/avahi (5353), a resolver on 53, SSDP (1900),
        // WireGuard, a game or media server.
        if let Some(v4) = util::read_file("/proc/net/udp") {
            ports.extend(parse_proc_net_udp(&v4, "udp", false));
        }
        if let Some(v6) = util::read_file("/proc/net/udp6") {
            ports.extend(parse_proc_net_udp(&v6, "udp6", true));
        }
        let ephemeral = util::read_file("/proc/sys/net/ipv4/ip_local_port_range")
            .and_then(|r| parse_port_range(&r))
            .unwrap_or(DEFAULT_EPHEMERAL);
        let nothing_read = ports.is_empty();
        let ports = services_only(ports, &ephemeral);
        if nothing_read {
            snapshot
                .collection_errors
                .push("ports: /proc/net/tcp not readable".into());
            return;
        }
        snapshot.ports = Some(ports);
    }
}

/// Reduce the raw socket rows to one row per service.
///
/// * A UDP socket on an ephemeral port is a client: the kernel hands those
///   ports out to whoever asks for "any", so a browser speaking QUIC showed
///   up as a handful of random "exposed services" that differed on every run.
/// * One daemon bound on both families appears in both tables. The IPv4 row
///   is kept, and an exposed row wins over a loopback one on the same port.
fn services_only(
    mut ports: Vec<ListeningPort>,
    ephemeral: &std::ops::RangeInclusive<u16>,
) -> Vec<ListeningPort> {
    ports.retain(|p| {
        !p.proto.starts_with("udp")
            || !ephemeral.contains(&p.port)
            || SERVICES_IN_EPHEMERAL_RANGE.contains(&p.port)
    });
    let family = |p: &ListeningPort| p.proto.trim_end_matches('6');
    ports.sort_by(|a, b| {
        (a.port, family(a), !a.exposed, a.proto, &a.address).cmp(&(
            b.port,
            family(b),
            !b.exposed,
            b.proto,
            &b.address,
        ))
    });
    ports.dedup_by(|a, b| a.port == b.port && family(a) == family(b));
    ports
}

/// The `low high` pair in `/proc/sys/net/ipv4/ip_local_port_range`.
fn parse_port_range(s: &str) -> Option<std::ops::RangeInclusive<u16>> {
    let mut bounds = s.split_whitespace().map(str::parse::<u16>);
    Some(bounds.next()?.ok()?..=bounds.next()?.ok()?)
}

/// Parse listening sockets from `/proc/net/tcp` or `/proc/net/tcp6`.
pub fn parse_proc_net_tcp(content: &str, proto: &'static str, v6: bool) -> Vec<ListeningPort> {
    parse_proc_net(content, proto, v6, |state| state == TCP_LISTEN)
}

/// Parse bound sockets from `/proc/net/udp` or `/proc/net/udp6`.
///
/// UDP has no LISTEN state: a bound socket that accepts datagrams from anyone
/// sits in `07` (TCP_CLOSE). A connected one (`01`) only receives from its one
/// peer, so it is somebody's client and not a service.
pub fn parse_proc_net_udp(content: &str, proto: &'static str, v6: bool) -> Vec<ListeningPort> {
    parse_proc_net(content, proto, v6, |state| state != UDP_CONNECTED)
}

/// Shared row parser for the `/proc/net/{tcp,udp}{,6}` tables, which have the
/// same leading columns: `sl local_address rem_address st …`.
fn parse_proc_net(
    content: &str,
    proto: &'static str,
    v6: bool,
    keep_state: fn(&str) -> bool,
) -> Vec<ListeningPort> {
    content
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut cols = line.split_whitespace();
            let local = cols.nth(1)?; // field 1: local_address
            let state = cols.nth(1)?; // field 3: state (after local, rem)
            if !keep_state(state) {
                return None;
            }
            let (hex_addr, hex_port) = local.split_once(':')?;
            let port = u16::from_str_radix(hex_port, 16).ok()?;
            // Port 0 is an unbound socket, not a service anyone can reach.
            if port == 0 {
                return None;
            }
            let (address, loopback) = if v6 {
                decode_v6(hex_addr)
            } else {
                decode_v4(hex_addr)
            };
            Some(ListeningPort {
                proto,
                address,
                port,
                exposed: !loopback,
            })
        })
        .collect()
}

/// Decode a little-endian IPv4 hex address → (dotted string, is_loopback).
fn decode_v4(hex: &str) -> (String, bool) {
    let Ok(raw) = u32::from_str_radix(hex, 16) else {
        return (hex.to_string(), false);
    };
    // /proc stores the address little-endian: octets are the bytes in order.
    let b = raw.to_le_bytes(); // [o1, o2, o3, o4]
    let loopback = b[0] == 127;
    (format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]), loopback)
}

/// Decode a 32-hex-char IPv6 address from `/proc/net/tcp6` → (string,
/// is_loopback). The address is four little-endian 32-bit words; we rebuild the
/// 16 bytes and classify with [`std::net::Ipv6Addr`], so `::1` and an
/// IPv4-mapped loopback (`::ffff:127.0.0.1`) are both correctly treated as
/// non-exposed, and routable addresses print properly instead of `[ipv6]`.
fn decode_v6(hex: &str) -> (String, bool) {
    if hex.len() != 32 {
        return (hex.to_string(), false);
    }
    let mut bytes = [0u8; 16];
    for word in 0..4 {
        let Ok(w) = u32::from_str_radix(&hex[word * 8..word * 8 + 8], 16) else {
            return (hex.to_string(), false);
        };
        // Same little-endian convention as decode_v4.
        bytes[word * 4..word * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    let addr = std::net::Ipv6Addr::from(bytes);
    let loopback = addr.is_loopback()
        || addr
            .to_ipv4_mapped()
            .map(|v4| v4.is_loopback())
            .unwrap_or(false);
    (addr.to_string(), loopback)
}

#[cfg(test)]
mod tests {
    use super::*;

    // sl local_address rem_address st ... (only fields 1 and 3 matter)
    const V4: &str = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt
   0: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000
   1: 0100007F:0035 00000000:0000 0A 00000000:00000000 00:00000000 00000000
   2: 0100007F:C1B6 0100007F:0035 01 00000000:00000000 00:00000000 00000000
";

    #[test]
    fn extracts_listening_ports_only() {
        let ports = parse_proc_net_tcp(V4, "tcp", false);
        // Two LISTEN rows (state 0A); the ESTABLISHED (01) row is skipped.
        assert_eq!(ports.len(), 2);
    }

    #[test]
    fn wildcard_is_exposed_loopback_is_not() {
        let ports = parse_proc_net_tcp(V4, "tcp", false);
        let ssh = ports.iter().find(|p| p.port == 22).unwrap();
        assert_eq!(ssh.address, "0.0.0.0");
        assert!(ssh.exposed);
        let dns = ports.iter().find(|p| p.port == 53).unwrap();
        assert_eq!(dns.address, "127.0.0.1");
        assert!(!dns.exposed);
    }

    #[test]
    fn v6_wildcard_and_loopback() {
        let v6 = "  sl  local_address\n   0: 00000000000000000000000000000000:0050 00000000000000000000000000000000:0000 0A x\n   1: 00000000000000000000000001000000:0277 00000000000000000000000000000000:0000 0A x\n";
        let ports = parse_proc_net_tcp(v6, "tcp6", true);
        let http = ports.iter().find(|p| p.port == 80).unwrap();
        assert_eq!(http.address, "::");
        assert!(http.exposed);
        let local = ports.iter().find(|p| p.port == 631).unwrap();
        assert_eq!(local.address, "::1");
        assert!(!local.exposed);
    }

    #[test]
    fn unconnected_udp_sockets_are_collected() {
        // /proc/net/udp: an unconnected bound socket is state 07, which is
        // not LISTEN, so a TCP-shaped filter found nothing.
        // Rows: avahi on 5353 (all interfaces), a resolver on 127.0.0.53:53,
        // a connected client, and an unbound socket on port 0.
        let udp = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt
   0: 00000000:14E9 00000000:0000 07 00000000:00000000 00:00000000 00000000
   1: 3500007F:0035 00000000:0000 07 00000000:00000000 00:00000000 00000000
   2: 0100007F:0044 0100007F:0043 01 00000000:00000000 00:00000000 00000000
   3: 00000000:0000 00000000:0000 07 00000000:00000000 00:00000000 00000000
";
        let ports = parse_proc_net_udp(udp, "udp", false);
        assert_eq!(
            ports.len(),
            2,
            "the connected client and the unbound socket must be skipped"
        );

        let mdns = ports.iter().find(|p| p.port == 5353).unwrap();
        assert_eq!(mdns.address, "0.0.0.0");
        assert!(mdns.exposed, "mDNS on all interfaces is network-exposed");
        assert_eq!(mdns.proto, "udp");

        let resolver = ports.iter().find(|p| p.port == 53).unwrap();
        assert_eq!(resolver.address, "127.0.0.53");
        assert!(!resolver.exposed);
    }

    fn row(proto: &'static str, port: u16, exposed: bool) -> ListeningPort {
        ListeningPort {
            proto,
            address: String::new(),
            port,
            exposed,
        }
    }

    #[test]
    fn ephemeral_udp_sockets_are_clients_not_services() {
        let ports = services_only(
            vec![
                row("udp", 45123, true),  // a browser speaking QUIC
                row("udp6", 51820, true), // WireGuard, inside the range
                row("udp", 5353, true),
                row("tcp", 45123, true), // LISTENing TCP is always a service
            ],
            &DEFAULT_EPHEMERAL,
        );
        let kept: Vec<_> = ports.iter().map(|p| (p.port, p.proto)).collect();
        assert_eq!(kept, [(5353, "udp"), (45123, "tcp"), (51820, "udp6")]);
    }

    #[test]
    fn a_dual_stack_service_is_one_row_and_exposure_wins() {
        let ports = services_only(
            vec![
                row("tcp6", 22, true),
                row("tcp", 22, true),
                row("tcp", 631, false),
                row("tcp6", 631, true),
                row("udp", 22, true),
            ],
            &DEFAULT_EPHEMERAL,
        );
        let kept: Vec<_> = ports.iter().map(|p| (p.port, p.proto, p.exposed)).collect();
        assert_eq!(
            kept,
            [(22, "tcp", true), (22, "udp", true), (631, "tcp6", true)]
        );
    }

    #[test]
    fn the_ephemeral_range_is_read_from_the_sysctl() {
        assert_eq!(parse_port_range("32768\t60999\n"), Some(32768..=60999));
        assert_eq!(parse_port_range("nonsense"), None);
    }

    #[test]
    fn tcp_still_keeps_only_listening_sockets() {
        // Widening the parser for UDP must not widen it for TCP.
        let ports = parse_proc_net_tcp(V4, "tcp", false);
        assert_eq!(ports.len(), 2);
        assert!(ports.iter().all(|p| p.port == 22 || p.port == 53));
    }

    #[test]
    fn v4_mapped_loopback_is_not_exposed() {
        // ::ffff:127.0.0.1 — stored as words 0,0,ffff (LE), 127.0.0.1 (LE).
        // Word 2 = 0x0000FFFF byte-reversed is ffff at bytes 10..12; word 3 is
        // 127.0.0.1. This used to be classified as exposed — a false positive.
        let v6 = "  sl  local_address\n   0: 0000000000000000FFFF00000100007F:0050 00000000000000000000000000000000:0000 0A x\n";
        let ports = parse_proc_net_tcp(v6, "tcp6", true);
        let p = ports.iter().find(|p| p.port == 80).unwrap();
        assert!(!p.exposed, "v4-mapped loopback must not be exposed");
    }
}
