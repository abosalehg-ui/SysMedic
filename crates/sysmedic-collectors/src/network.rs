use sysmedic_core::snapshot::NetworkInfo;
use sysmedic_core::{Collector, Snapshot};

use crate::util;

pub struct NetworkCollector;

impl Collector for NetworkCollector {
    fn name(&self) -> &'static str {
        "network"
    }

    fn collect(&self, snapshot: &mut Snapshot) {
        // Two tables, one question: a machine on an IPv6-only network has no
        // default route in `/proc/net/route` and is still online, and a
        // kernel booted without one of the families lacks that file entirely.
        let v4 = util::read_file("/proc/net/route");
        let v6 = util::read_file("/proc/net/ipv6_route");
        if v4.is_none() && v6.is_none() {
            snapshot
                .collection_errors
                .push("network: /proc/net/route not readable".into());
            return;
        }
        snapshot.network = Some(NetworkInfo {
            has_default_route: v4.as_deref().is_some_and(parse_has_default_route)
                || v6.as_deref().is_some_and(parse_has_default_route_v6),
            dns_servers: util::read_file("/etc/resolv.conf")
                .map(|r| parse_resolv(&r))
                .unwrap_or_default(),
        });
    }
}

/// `RTF_REJECT`: the route answers "unreachable" (linux/route.h).
const RTF_REJECT: u32 = 0x0200;

/// Whether `/proc/net/ipv6_route` holds a usable default route (`::/0`).
///
/// Columns: destination, prefix length, source, source prefix length, next
/// hop, metric, refcount, use, flags, device. The kernel always lists a
/// `::/0` *reject* entry on `lo`, on every machine including one with no
/// network at all, so the flag has to be checked and not only the prefix.
pub fn parse_has_default_route_v6(table: &str) -> bool {
    table.lines().any(|line| {
        let cols: Vec<&str> = line.split_whitespace().collect();
        let [dest, prefix, _, _, _, _, _, _, flags, device] = cols[..] else {
            return false;
        };
        let rejects = u32::from_str_radix(flags, 16).map_or(true, |f| f & RTF_REJECT != 0);
        prefix == "00" && dest.bytes().all(|b| b == b'0') && !rejects && device != "lo"
    })
}

/// A default route has destination `00000000` in `/proc/net/route`.
pub fn parse_has_default_route(route: &str) -> bool {
    route.lines().skip(1).any(|line| {
        line.split_whitespace()
            .nth(1)
            .is_some_and(|dest| dest == "00000000")
    })
}

pub fn parse_resolv(resolv: &str) -> Vec<String> {
    resolv
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            line.strip_prefix("nameserver")
                .map(|rest| rest.trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_default_route() {
        let fixture =
            "Iface\tDestination\tGateway\neth0\t00000000\t0100007F\neth0\t0000A8C0\t00000000\n";
        assert!(parse_has_default_route(fixture));
        let no_default = "Iface\tDestination\tGateway\neth0\t0000A8C0\t00000000\n";
        assert!(!parse_has_default_route(no_default));
    }

    #[test]
    fn detects_an_ipv6_default_route_but_not_the_kernels_reject_entry() {
        let zero = "0".repeat(32);
        let reject =
            format!("{zero} 00 {zero} 00 {zero} ffffffff 00000001 00000000 00200200       lo\n");
        let local = format!("fe800000000000000000000000000000 40 {zero} 00 {zero} 00000100 00000001 00000000 00000001     eth0\n");
        let gateway = format!("{zero} 00 {zero} 00 fe800000000000000000000000000001 00000400 00000002 00000000 00000003     eth0\n");
        // Every machine has the reject entry: it must not count as online.
        assert!(!parse_has_default_route_v6(&format!("{local}{reject}")));
        assert!(parse_has_default_route_v6(&format!(
            "{gateway}{local}{reject}"
        )));
        assert!(!parse_has_default_route_v6(""));
        assert!(!parse_has_default_route_v6("garbage 00\n"));
    }

    #[test]
    fn parses_nameservers() {
        let fixture = "# comment\nnameserver 127.0.0.53\nnameserver 1.1.1.1\nsearch lan\n";
        assert_eq!(parse_resolv(fixture), vec!["127.0.0.53", "1.1.1.1"]);
    }
}
