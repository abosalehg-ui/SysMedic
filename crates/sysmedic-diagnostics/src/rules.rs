//! The individual diagnostic rules, grouped by health category.

fn gb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0 * 1024.0)
}

pub mod storage {
    use super::gb;
    use sysmedic_core::thresholds::disk;
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    pub fn disk_nearly_full(s: &Snapshot) -> Vec<Finding> {
        let Some(disks) = &s.disks else { return vec![] };
        disks
            .iter()
            .filter_map(|d| {
                let used = d.used_percent();
                let severity = if used >= disk::CRITICAL_PCT {
                    Severity::Critical
                } else if used >= disk::FINDING_PCT {
                    Severity::Medium
                } else {
                    return None;
                };
                Some(
                    Finding::new(
                        "storage.disk_nearly_full",
                        Category::Storage,
                        severity,
                        format!("Filesystem {} is {:.0}% full", d.mount_point, used),
                        format!(
                            "Only {:.1} GiB free of {:.1} GiB on {}.",
                            gb(d.available_bytes),
                            gb(d.total_bytes),
                            d.mount_point
                        ),
                    )
                    .with_args(vec![
                        d.mount_point.clone(),
                        format!("{used:.0}"),
                        format!("{:.1}", gb(d.available_bytes)),
                        format!("{:.1}", gb(d.total_bytes)),
                    ])
                    // Distro-neutral: this rule fires on any system, so avoid
                    // an apt-only hint. Clearing the package cache is offered
                    // separately by a package-manager-specific fix.
                    .with_fix_hint("sudo journalctl --vacuum-size=200M"),
                )
            })
            .collect()
    }
}

pub mod memory {
    use sysmedic_core::thresholds::memory as mem_th;
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    pub fn low_available(s: &Snapshot) -> Vec<Finding> {
        let Some(mem) = &s.memory else { return vec![] };
        let avail = mem.available_percent();
        let severity = if avail < mem_th::CRITICAL_PCT {
            Severity::Critical
        } else if avail < mem_th::LOW_PCT {
            Severity::High
        } else {
            return vec![];
        };
        vec![Finding::new(
            "memory.low_available",
            Category::Memory,
            severity,
            format!("Only {avail:.0}% of RAM is available"),
            format!(
                "{} MiB available of {} MiB total.",
                mem.available_kb / 1024,
                mem.total_kb / 1024
            ),
        )
        .with_args(vec![
            format!("{avail:.0}"),
            (mem.available_kb / 1024).to_string(),
            (mem.total_kb / 1024).to_string(),
        ])]
    }

    pub fn swap_pressure(s: &Snapshot) -> Vec<Finding> {
        let Some(mem) = &s.memory else { return vec![] };
        let Some(swap_used) = mem.swap_used_percent() else {
            return vec![];
        };
        if swap_used > 50.0 && mem.available_percent() < 20.0 {
            vec![Finding::new(
                "memory.swap_pressure",
                Category::Memory,
                Severity::Medium,
                "System is under memory pressure and swapping heavily",
                format!(
                    "{swap_used:.0}% of swap in use while available RAM is low — the system will feel sluggish."
                ),
            )
            .with_args(vec![format!("{swap_used:.0}")])]
        } else {
            vec![]
        }
    }
}

pub mod cpu {
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    pub fn high_load(s: &Snapshot) -> Vec<Finding> {
        let Some(cpu) = &s.cpu else { return vec![] };
        let cores = cpu.logical_cores as f64;
        let severity = if cpu.load_15 > cores * 2.0 {
            Severity::High
        } else if cpu.load_15 > cores {
            Severity::Medium
        } else {
            return vec![];
        };
        vec![Finding::new(
            "cpu.high_load",
            Category::Cpu,
            severity,
            "Sustained high CPU load",
            format!(
                "15-minute load average is {:.2} on {} cores.",
                cpu.load_15, cpu.logical_cores
            ),
        )
        .with_args(vec![
            format!("{:.2}", cpu.load_15),
            cpu.logical_cores.to_string(),
        ])]
    }
}

pub mod thermal {
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    /// A sensor past its own limits.
    ///
    /// Each sensor is judged against the limit its driver publishes
    /// (`ThermalSensor::limits`), not the hottest reading against one fixed
    /// number: a GPU hotspot at 100 °C with a 110 °C limit is High, not the
    /// Critical that capped the score at 59 and sent a daily alert; an NVMe
    /// at its vendor warning threshold is High even though it is "only" 80.
    pub fn overheating(s: &Snapshot) -> Vec<Finding> {
        let Some(thermal) = &s.thermal else {
            return vec![];
        };
        let Some((sensor, severity)) = thermal.worst() else {
            return vec![];
        };
        if severity < Severity::High {
            return vec![];
        }
        let (_, limit) = sensor.limits();
        vec![Finding::new(
            "thermal.overheating",
            Category::Thermal,
            severity,
            format!(
                "Sensor {} reads {:.0}°C (limit {limit:.0}°C)",
                sensor.name, sensor.temp_c
            ),
            "The system is running hot; sustained high temperatures throttle performance and shorten hardware life.",
        )
        .with_args(vec![
            sensor.name.clone(),
            format!("{:.0}", sensor.temp_c),
            format!("{limit:.0}"),
        ])]
    }
}

pub mod processes {
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    pub fn zombies(s: &Snapshot) -> Vec<Finding> {
        let Some(procs) = &s.processes else {
            return vec![];
        };
        if procs.zombies.is_empty() {
            return vec![];
        }
        let severity = if procs.zombies.len() >= 10 {
            Severity::Medium
        } else {
            Severity::Low
        };
        vec![Finding::new(
            "processes.zombies",
            Category::Processes,
            severity,
            format!("{} zombie process(es) found", procs.zombies.len()),
            "Zombie processes are dead but their parent never collected their exit status.",
        )
        .with_evidence(procs.zombies.clone())
        .with_args(vec![procs.zombies.len().to_string()])]
    }
}

pub mod services {
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    /// Units whose failure is routine noise on Ubuntu rather than a sign that
    /// something the user relies on is broken: periodic refreshers that fail
    /// without a network or a subscription, and snap hooks.
    const NOISY_UNITS: &[&str] = &[
        "fwupd-refresh.service",
        "apt-news.service",
        "esm-cache.service",
        "ua-timer.service",
        "motd-news.service",
    ];

    fn is_noisy(unit: &str) -> bool {
        NOISY_UNITS.contains(&unit) || unit.starts_with("snap.")
    }

    /// How serious a set of failed units is.
    ///
    /// `High` for any count meant one `fwupd-refresh.service` failure — which
    /// happens on most Ubuntu installs — capped the whole machine at 74
    /// "Fair". Known-noisy units alone are `Low`; one or two real failures
    /// are `Medium`; three or more are `High`.
    pub fn severity_for(failed: &[String]) -> Severity {
        let real = failed.iter().filter(|u| !is_noisy(u)).count();
        match real {
            0 => Severity::Low,
            1 | 2 => Severity::Medium,
            _ => Severity::High,
        }
    }

    pub fn failed_units(s: &Snapshot) -> Vec<Finding> {
        let Some(services) = &s.services else {
            return vec![];
        };
        if services.failed.is_empty() {
            return vec![];
        }
        vec![Finding::new(
            "services.failed",
            Category::Services,
            severity_for(&services.failed),
            format!("{} systemd unit(s) in failed state", services.failed.len()),
            "Failed units mean something the system was asked to run is broken.",
        )
        .with_evidence(services.failed.clone())
        .with_fix_hint("systemctl status <unit> && journalctl -u <unit> -b")
        .with_args(vec![services.failed.len().to_string()])]
    }
}

pub mod boot {
    use sysmedic_core::thresholds;
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    pub fn slow_boot(s: &Snapshot) -> Vec<Finding> {
        let Some(boot) = &s.boot else { return vec![] };
        let severity = if boot.total_seconds > thresholds::boot::VERY_SLOW_S {
            Severity::High
        } else if boot.total_seconds > thresholds::boot::SLOW_S {
            Severity::Medium
        } else {
            return vec![];
        };
        let evidence = boot
            .slowest_units
            .iter()
            .map(|u| format!("{:.1}s {}", u.seconds, u.unit))
            .collect();
        vec![Finding::new(
            "boot.slow",
            Category::Boot,
            severity,
            format!("Boot takes {:.0} seconds", boot.total_seconds),
            "Startup is slower than it should be; the slowest units are listed in the evidence.",
        )
        .with_evidence(evidence)
        .with_fix_hint("systemd-analyze blame")
        .with_args(vec![format!("{:.0}", boot.total_seconds)])]
    }
}

pub mod packages {
    use super::gb;
    use sysmedic_core::thresholds;
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    /// The upgrade command for the system's package manager (defaults to apt
    /// when the manager is unknown — the historical behavior).
    fn upgrade_hint(manager: Option<&str>) -> &'static str {
        match manager {
            Some("dnf") => "sudo dnf upgrade",
            Some("pacman") => "sudo pacman -Syu",
            _ => "sudo apt update && sudo apt upgrade",
        }
    }

    /// The security-update command per package manager.
    fn security_hint(manager: Option<&str>) -> &'static str {
        match manager {
            Some("dnf") => "sudo dnf upgrade --security",
            _ => "sudo apt update && sudo apt upgrade",
        }
    }

    /// The broken-package repair command per package manager.
    fn repair_hint(manager: Option<&str>) -> &'static str {
        match manager {
            Some("dnf") => "sudo dnf check && sudo dnf distro-sync",
            Some("pacman") => "sudo pacman -Dk && sudo pacman -Syu",
            _ => "sudo apt --fix-broken install",
        }
    }

    pub fn broken(s: &Snapshot) -> Vec<Finding> {
        let Some(pkgs) = &s.packages else {
            return vec![];
        };
        if pkgs.broken.is_empty() {
            return vec![];
        }
        vec![Finding::new(
            "packages.broken",
            Category::Packages,
            Severity::High,
            format!("{} broken package(s)", pkgs.broken.len()),
            "The package database reports packages in an inconsistent state.",
        )
        .with_evidence(pkgs.broken.clone())
        .with_fix_hint(repair_hint(pkgs.manager.as_deref()))
        .with_args(vec![pkgs.broken.len().to_string()])]
    }

    pub fn old_kernels(s: &Snapshot) -> Vec<Finding> {
        let Some(pkgs) = &s.packages else {
            return vec![];
        };
        if pkgs.old_kernels.len() <= thresholds::packages::OLD_KERNELS_KEPT {
            return vec![];
        }
        vec![Finding::new(
            "packages.old_kernels",
            Category::Packages,
            Severity::Low,
            format!("{} old kernel(s) installed", pkgs.old_kernels.len()),
            "Old kernel images take space in /boot; keeping one fallback is enough.",
        )
        .with_evidence(pkgs.old_kernels.clone())
        .with_fix_hint("sudo apt autoremove --purge")
        .with_args(vec![pkgs.old_kernels.len().to_string()])]
    }

    pub fn apt_cache_large(s: &Snapshot) -> Vec<Finding> {
        let Some(pkgs) = &s.packages else {
            return vec![];
        };
        let Some(bytes) = pkgs.apt_cache_bytes else {
            return vec![];
        };
        if bytes < thresholds::packages::APT_CACHE_LARGE_BYTES {
            return vec![];
        }
        vec![Finding::new(
            "packages.apt_cache_large",
            Category::Packages,
            Severity::Low,
            format!("APT package cache holds {:.1} GiB", gb(bytes)),
            "Downloaded .deb files in /var/cache/apt/archives are safe to delete.",
        )
        .with_fix_hint("sudo apt clean")
        .with_args(vec![format!("{:.1}", gb(bytes))])]
    }

    pub fn pacman_cache_large(s: &Snapshot) -> Vec<Finding> {
        let Some(pkgs) = &s.packages else {
            return vec![];
        };
        let Some(bytes) = pkgs.pacman_cache_bytes else {
            return vec![];
        };
        if bytes < thresholds::packages::PACMAN_CACHE_LARGE_BYTES {
            return vec![];
        }
        vec![Finding::new(
            "packages.pacman_cache_large",
            Category::Packages,
            Severity::Low,
            format!("pacman package cache holds {:.1} GiB", gb(bytes)),
            "pacman keeps every downloaded package version in /var/cache/pacman/pkg until cleaned.",
        )
        .with_fix_hint("sudo paccache -rk2")
        .with_args(vec![format!("{:.1}", gb(bytes))])]
    }

    /// The pending-security-update count is only as truthful as the index it
    /// came from. A machine that has not refreshed in months reports "0
    /// security updates pending" and scores a clean Security section — an
    /// absence of knowledge presented as an all-clear, which is worse in a
    /// security audit than saying nothing.
    ///
    /// Scored under Security (not Packages) on purpose: the doubt belongs to
    /// the section whose number would otherwise be trusted.
    pub fn index_stale(s: &Snapshot) -> Vec<Finding> {
        let Some(pkgs) = &s.packages else {
            return vec![];
        };
        let Some(days) = pkgs.index_age_days else {
            return vec![];
        };
        if days <= thresholds::packages::INDEX_STALE_DAYS {
            return vec![];
        }
        let refresh = match pkgs.manager.as_deref() {
            Some("dnf") => "sudo dnf makecache",
            Some("pacman") => "sudo pacman -Sy",
            _ => "sudo apt update",
        };
        vec![Finding::new(
            "security.index_stale",
            Category::Security,
            Severity::Medium,
            format!("Package index is {days} days old"),
            "Pending-update counts are computed from this index, so a stale one can report no \
             security updates when several are waiting.",
        )
        .with_fix_hint(refresh)
        .with_args(vec![days.to_string()])]
    }

    pub fn security_updates(s: &Snapshot) -> Vec<Finding> {
        let Some(pkgs) = &s.packages else {
            return vec![];
        };
        match pkgs.security_upgrades {
            Some(n) if n > 0 => vec![Finding::new(
                "security.updates_pending",
                Category::Security,
                Severity::High,
                format!("{n} security update(s) pending"),
                "Packages with known security fixes are waiting to be installed.",
            )
            .with_fix_hint(security_hint(pkgs.manager.as_deref()))
            .with_args(vec![n.to_string()])],
            _ => vec![],
        }
    }

    pub fn upgrades_pending(s: &Snapshot) -> Vec<Finding> {
        let Some(pkgs) = &s.packages else {
            return vec![];
        };
        match pkgs.upgradable {
            Some(n) if n > thresholds::packages::UPGRADABLE_BACKLOG => vec![Finding::new(
                "packages.upgrades_pending",
                Category::Packages,
                Severity::Low,
                format!("{n} package update(s) pending"),
                "A large backlog of updates accumulates bugs already fixed upstream.",
            )
            .with_fix_hint(upgrade_hint(pkgs.manager.as_deref()))
            .with_args(vec![n.to_string()])],
            _ => vec![],
        }
    }
}

pub mod logs {
    use super::gb;
    use sysmedic_core::thresholds;
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    pub fn journal_large(s: &Snapshot) -> Vec<Finding> {
        let Some(logs) = &s.logs else { return vec![] };
        let Some(bytes) = logs.journal_bytes else {
            return vec![];
        };
        let severity = if bytes >= thresholds::journal::HUGE_BYTES {
            Severity::High
        } else if bytes >= thresholds::journal::LARGE_BYTES {
            Severity::Medium
        } else {
            return vec![];
        };
        vec![Finding::new(
            "logs.journal_large",
            Category::Logs,
            severity,
            format!("systemd journal uses {:.1} GiB", gb(bytes)),
            "The journal grows unbounded unless a size limit is set.",
        )
        .with_fix_hint("sudo journalctl --vacuum-size=200M")
        .with_args(vec![format!("{:.1}", gb(bytes))])]
    }

    pub fn large_files(s: &Snapshot) -> Vec<Finding> {
        let Some(logs) = &s.logs else { return vec![] };
        if logs.large_files.is_empty() {
            return vec![];
        }
        let biggest = logs.large_files.iter().map(|f| f.bytes).max().unwrap_or(0);
        let severity = if biggest >= 1024 * 1024 * 1024 {
            Severity::Medium
        } else {
            Severity::Low
        };
        let evidence = logs
            .large_files
            .iter()
            .map(|f| format!("{:.2} GiB {}", gb(f.bytes), f.path))
            .collect();
        vec![Finding::new(
            "logs.large_files",
            Category::Logs,
            severity,
            format!(
                "{} oversized log file(s) in /var/log",
                logs.large_files.len()
            ),
            "A log growing this large usually means a service is erroring in a loop.",
        )
        .with_evidence(evidence)
        .with_args(vec![logs.large_files.len().to_string()])]
    }
}

pub mod snap {
    use super::gb;
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    /// Old snap revisions beyond the one rollback copy snapd keeps at
    /// `refresh.retain=2`. Counting *every* disabled revision made this fire
    /// on every Ubuntu machine forever, including right after
    /// `fix.snap_retain` had been applied.
    pub fn old_revisions(s: &Snapshot) -> Vec<Finding> {
        let Some(snap) = &s.snap else { return vec![] };
        if snap.excess_revisions == 0 {
            return vec![];
        }
        let size_note = snap
            .snaps_dir_bytes
            .map(|b| format!(" Snap store on disk: {:.1} GiB.", gb(b)))
            .unwrap_or_default();
        vec![Finding::new(
            "storage.snap_old_revisions",
            Category::Storage,
            Severity::Low,
            format!(
                "{} old snap revision(s) beyond the rollback copy kept on disk",
                snap.excess_revisions
            ),
            format!(
                "Snapd keeps old revisions of every snap after updates; one per snap is a \
                 rollback, the rest is wasted space.{size_note}"
            ),
        )
        .with_fix_hint("sudo snap set system refresh.retain=2")
        .with_args(vec![snap.excess_revisions.to_string()])]
    }
}

pub mod flatpak {
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    pub fn unused_runtimes(s: &Snapshot) -> Vec<Finding> {
        let Some(flatpak) = &s.flatpak else {
            return vec![];
        };
        if flatpak.unused_refs.is_empty() {
            return vec![];
        }
        vec![Finding::new(
            "flatpak.unused_runtimes",
            Category::Storage,
            Severity::Low,
            format!(
                "{} unused Flatpak runtime(s) installed",
                flatpak.unused_refs.len()
            ),
            "Flatpak runtimes left behind by removed apps still occupy disk space.",
        )
        .with_evidence(flatpak.unused_refs.clone())
        .with_fix_hint("flatpak uninstall --unused")
        .with_args(vec![flatpak.unused_refs.len().to_string()])]
    }
}

pub mod battery {
    use sysmedic_core::thresholds;
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    pub fn degraded(s: &Snapshot) -> Vec<Finding> {
        let Some(battery) = &s.battery else {
            return vec![];
        };
        let Some(health) = battery.health_percent else {
            return vec![];
        };
        let severity = if health < thresholds::battery::WORN_OUT_PCT {
            Severity::High
        } else if health < thresholds::battery::DEGRADED_PCT {
            Severity::Medium
        } else {
            return vec![];
        };
        vec![Finding::new(
            "battery.degraded",
            Category::Battery,
            severity,
            format!("Battery holds only {health:.0}% of its design capacity"),
            "The battery has aged; runtime on a full charge is significantly reduced.",
        )
        .with_args(vec![format!("{health:.0}")])]
    }
}

pub mod network {
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    pub fn no_default_route(s: &Snapshot) -> Vec<Finding> {
        let Some(net) = &s.network else { return vec![] };
        if net.has_default_route {
            return vec![];
        }
        vec![Finding::new(
            "network.no_default_route",
            Category::Network,
            Severity::High,
            "No default network route",
            "Without a default route the system cannot reach the internet.",
        )]
    }

    pub fn no_dns(s: &Snapshot) -> Vec<Finding> {
        let Some(net) = &s.network else { return vec![] };
        if !net.dns_servers.is_empty() {
            return vec![];
        }
        vec![Finding::new(
            "network.no_dns",
            Category::Network,
            Severity::Medium,
            "No DNS servers configured",
            "Name resolution will fail: /etc/resolv.conf lists no nameservers.",
        )]
    }
}

pub mod security {
    use sysmedic_core::snapshot::{FirewallFrontend, ListeningPort};
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    /// UDP ports a *client* binds to receive replies on, not services anyone
    /// can call.
    ///
    /// A DHCP client holds 68/udp (546 for DHCPv6) on virtually every machine
    /// that gets its address automatically, so counting them as "services
    /// listening on the network" meant `security.exposed_ports` fired on
    /// essentially every desktop — a permanent 5-point deduction users learn
    /// to scroll past, which is exactly what makes them miss the finding on
    /// the day it names something real.
    const CLIENT_UDP_PORTS: &[u16] = &[68, 546];

    /// Local-network discovery services: reachable by design, and switching
    /// them off breaks printer and file-share discovery. Reported separately
    /// as [`Severity::Info`] (zero penalty) rather than counted among exposed
    /// services or hidden entirely.
    const DISCOVERY_PORTS: &[(u16, &str)] = &[(5353, "mDNS/Avahi"), (1900, "SSDP/UPnP")];

    /// How an exposed port should be reported.
    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    pub enum PortClass {
        /// A client socket bound for replies — not reported at all.
        Client,
        /// A local-network discovery service — reported as `Info`.
        Discovery,
        /// Anything else reachable from the network.
        Service,
    }

    /// Classify one exposed port. Pure, so the policy is unit-tested rather
    /// than inferred from the finding text.
    pub fn classify_port(port: &ListeningPort) -> PortClass {
        let udp = port.proto.starts_with("udp");
        if udp && CLIENT_UDP_PORTS.contains(&port.port) {
            return PortClass::Client;
        }
        if DISCOVERY_PORTS.iter().any(|(p, _)| *p == port.port) {
            return PortClass::Discovery;
        }
        PortClass::Service
    }

    /// The human name of a discovery port, for the evidence line.
    fn discovery_name(port: u16) -> &'static str {
        DISCOVERY_PORTS
            .iter()
            .find(|(p, _)| *p == port)
            .map(|(_, name)| *name)
            .unwrap_or("discovery")
    }

    pub fn ssh_root_login(s: &Snapshot) -> Vec<Finding> {
        let Some(sec) = &s.security else {
            return vec![];
        };
        if sec.ssh_permit_root_login != Some(true) {
            return vec![];
        }
        vec![Finding::new(
            "security.ssh_root_login",
            Category::Security,
            Severity::High,
            "SSH allows direct root login",
            "sshd_config sets PermitRootLogin yes, exposing the root account to password guessing.",
        )
        .with_fix_hint("set 'PermitRootLogin prohibit-password' in /etc/ssh/sshd_config")]
    }

    /// The firewall is installed and switched off.
    ///
    /// The text and the suggested command follow the front-end the machine
    /// actually has: the rule used to name ufw unconditionally, so a
    /// Fedora/RHEL user with firewalld disabled was told to run a command for
    /// a package they do not have installed.
    pub fn firewall_inactive(s: &Snapshot) -> Vec<Finding> {
        let Some(sec) = &s.security else {
            return vec![];
        };
        if sec.firewall_active != Some(false) {
            return vec![];
        }
        let (name, hint) = match sec.firewall_frontend {
            Some(FirewallFrontend::Firewalld) => (
                "firewalld",
                "sudo systemctl enable --now firewalld".to_string(),
            ),
            // ufw, or an older snapshot that recorded no front-end at all
            // (the field is newer than the flag, and ufw was the only
            // front-end that could produce `Some(false)` back then).
            //
            // `deny incoming` cuts off new SSH logins, and this hint is made
            // to be copied: it must carry the same allowance the fix does, or
            // say what to look up when the port could not be determined.
            _ => (
                "ufw",
                match s.ssh_ports_to_keep() {
                    Some(ports) => ports
                        .iter()
                        .map(|p| format!("sudo ufw allow {p}/tcp && "))
                        .chain(["sudo ufw enable".to_string()])
                        .collect(),
                    None => "sudo ss -tlnp | grep ssh   # then, with that port: \
                             sudo ufw allow PORT/tcp && sudo ufw enable"
                        .to_string(),
                },
            ),
        };
        vec![Finding::new(
            "security.firewall_inactive",
            Category::Security,
            Severity::Medium,
            "Firewall is installed but inactive",
            format!(
                "{name} is present but not enabled; all listening services are exposed to the \
                 local network."
            ),
        )
        .with_args(vec![name.to_string()])
        .with_fix_hint(hint)]
    }

    pub fn ssh_password_auth(s: &Snapshot) -> Vec<Finding> {
        let Some(sec) = &s.security else {
            return vec![];
        };
        if sec.ssh_password_auth != Some(true) {
            return vec![];
        }
        vec![Finding::new(
            "security.ssh_password_auth",
            Category::Security,
            Severity::Medium,
            "SSH accepts password logins",
            "sshd allows password authentication, which is vulnerable to brute-force guessing.",
        )
        .with_fix_hint("use key-based auth and set 'PasswordAuthentication no'")]
    }

    pub fn exposed_ports(s: &Snapshot) -> Vec<Finding> {
        let Some(ports) = &s.ports else { return vec![] };
        let exposed: Vec<String> = ports
            .iter()
            .filter(|p| p.exposed && classify_port(p) == PortClass::Service)
            .map(|p| format!("{}/{} on {}", p.port, p.proto, p.address))
            .collect();
        if exposed.is_empty() {
            return vec![];
        }
        vec![Finding::new(
            "security.exposed_ports",
            Category::Security,
            Severity::Low,
            format!("{} service(s) listening on the network", exposed.len()),
            "These ports accept connections from other machines. Make sure each is intended, and let the firewall cover the rest.",
        )
        .with_fix_hint("review with `ss -tulnp`; enable ufw to gate access")
        .with_args(vec![exposed.len().to_string()])
        .with_evidence(exposed)]
    }

    /// Local-network discovery services that are reachable on purpose.
    ///
    /// Split out of [`exposed_ports`] so the audit can mention mDNS and SSDP
    /// without charging the Security score for them: they are how printers,
    /// scanners and file shares are found, and a desktop that has them is
    /// normal, not misconfigured. `Info` carries a zero penalty by design.
    pub fn discovery_services(s: &Snapshot) -> Vec<Finding> {
        let Some(ports) = &s.ports else { return vec![] };
        let found: Vec<String> = ports
            .iter()
            .filter(|p| p.exposed && classify_port(p) == PortClass::Discovery)
            .map(|p| {
                format!(
                    "{}/{} on {} ({})",
                    p.port,
                    p.proto,
                    p.address,
                    discovery_name(p.port)
                )
            })
            .collect();
        if found.is_empty() {
            return vec![];
        }
        vec![Finding::new(
            "security.discovery_services",
            Category::Security,
            Severity::Info,
            format!("{} local-network discovery service(s) running", found.len()),
            "These answer on the local network by design — they are how printers, shares and \
             cast targets are found. Nothing to fix unless this machine should be invisible.",
        )
        .with_fix_hint("to switch off: sudo systemctl disable --now avahi-daemon")
        .with_args(vec![found.len().to_string()])
        .with_evidence(found)]
    }
}

pub mod smart {
    use sysmedic_core::thresholds;
    use sysmedic_core::{Category, Finding, Severity, Snapshot};

    pub fn failing(s: &Snapshot) -> Vec<Finding> {
        let Some(devices) = &s.smart else {
            return vec![];
        };
        devices
            .iter()
            .filter(|d| d.health_passed == Some(false))
            .map(|d| {
                Finding::new(
                    "smart.failing",
                    Category::Storage,
                    Severity::Critical,
                    format!("Drive {} reports SMART failure", d.device),
                    format!(
                        "{} ({}) failed its SMART self-assessment — the disk is predicting imminent failure.",
                        d.device, d.model
                    ),
                )
                .with_fix_hint("back up immediately and plan to replace the drive")
                .with_args(vec![d.device.clone(), d.model.clone()])
            })
            .collect()
    }

    pub fn reallocated_sectors(s: &Snapshot) -> Vec<Finding> {
        let Some(devices) = &s.smart else {
            return vec![];
        };
        devices
            .iter()
            .filter_map(|d| {
                let count = d.reallocated_sectors?;
                if count == 0 {
                    return None;
                }
                let severity = if count >= thresholds::smart::REALLOCATED_HIGH {
                    Severity::High
                } else {
                    Severity::Medium
                };
                Some(
                    Finding::new(
                        "smart.reallocated_sectors",
                        Category::Storage,
                        severity,
                        format!("{} has {} reallocated sector(s)", d.device, count),
                        "The drive has remapped bad sectors. A rising count signals physical degradation.",
                    )
                    .with_fix_hint("back up important data and monitor the count over time")
                    .with_args(vec![d.device.clone(), count.to_string()]),
                )
            })
            .collect()
    }

    pub fn ssd_wear(s: &Snapshot) -> Vec<Finding> {
        let Some(devices) = &s.smart else {
            return vec![];
        };
        devices
            .iter()
            .filter_map(|d| {
                let wear = d.wear_percent?;
                if wear < thresholds::smart::WEAR_PCT {
                    return None;
                }
                let severity = if wear >= thresholds::smart::WEAR_HIGH_PCT {
                    Severity::High
                } else {
                    Severity::Medium
                };
                Some(
                    Finding::new(
                        "smart.ssd_wear",
                        Category::Storage,
                        severity,
                        format!("SSD {} is {}% through its rated write life", d.device, wear),
                        "NVMe wear indicator is high; the drive is nearing the endurance it was rated for.",
                    )
                    .with_fix_hint("ensure backups; plan replacement as it approaches 100%")
                    .with_args(vec![d.device.clone(), wear.to_string()]),
                )
            })
            .collect()
    }
}

/// Fixtures shared between this module's tests and the crate-level guards.
#[cfg(test)]
pub mod tests_support {
    use sysmedic_core::snapshot::*;
    use sysmedic_core::Snapshot;

    /// A deliberately unhealthy snapshot that trips every declared rule.
    /// Shared so the crate-level guards assert against the same fixture the
    /// rule tests use, rather than a second copy that could drift.
    ///
    /// Built field-by-field rather than as one struct literal so each
    /// collector section is visibly made unhealthy on its own line.
    #[allow(clippy::field_reassign_with_default)]
    pub fn unhealthy_snapshot() -> Snapshot {
        let mut s = Snapshot::default();
        s.disks = Some(vec![DiskInfo {
            mount_point: "/".into(),
            fs_type: "ext4".into(),
            total_bytes: 100,
            available_bytes: 1,
        }]);
        s.memory = Some(MemoryInfo {
            total_kb: 1000,
            available_kb: 10,
            swap_total_kb: 1000,
            swap_free_kb: 100,
        });
        s.cpu = Some(CpuInfo {
            model: "t".into(),
            logical_cores: 1,
            load_1: 9.0,
            load_5: 9.0,
            load_15: 9.0,
        });
        s.thermal = Some(ThermalInfo {
            sensors: vec![ThermalSensor {
                name: "x86_pkg_temp".into(),
                temp_c: 99.0,
                ..Default::default()
            }],
        });
        s.processes = Some(ProcessStats {
            total: 10,
            zombies: vec!["1 z".into()],
            top_memory: vec![],
        });
        s.services = Some(ServiceStats {
            running: 10,
            failed: vec!["broken.service".into()],
        });
        s.boot = Some(BootInfo {
            total_seconds: 500.0,
            slowest_units: vec![],
        });
        s.packages = Some(PackageInfo {
            manager: Some("apt".into()),
            broken: vec!["libfoo".into()],
            old_kernels: vec!["a".into(), "b".into(), "c".into()],
            // Artificial: no real system has both caches, but the
            // exhaustiveness fixture must trip every declared rule.
            pacman_cache_bytes: Some(3 * 1024 * 1024 * 1024),
            apt_cache_bytes: Some(2 * 1024 * 1024 * 1024),
            upgradable: Some(50),
            security_upgrades: Some(2),
            // Old enough that the counts above cannot be trusted.
            index_age_days: Some(45),
            autoremovable: vec!["linux-image-6.8.0-45-generic".into(), "nodejs-doc".into()],
        });
        s.logs = Some(LogInfo {
            journal_bytes: Some(5 * 1024 * 1024 * 1024),
            large_files: vec![LargeFile {
                path: "/var/log/huge.log".into(),
                bytes: 2 * 1024 * 1024 * 1024,
            }],
        });
        s.snap = Some(SnapInfo {
            disabled_revisions: 3,
            excess_revisions: 2,
            snaps_dir_bytes: None,
            refresh_retain: Some(10),
        });
        s.flatpak = Some(FlatpakInfo {
            unused_refs: vec!["runtime/org.freedesktop.Platform/x86_64/23.08".into()],
        });
        s.battery = Some(BatteryInfo {
            capacity_percent: Some(50),
            health_percent: Some(35.0),
        });
        s.network = Some(NetworkInfo {
            has_default_route: false,
            dns_servers: vec![],
        });
        s.security = Some(SecurityInfo {
            firewall_active: Some(false),
            firewall_frontend: Some(FirewallFrontend::Ufw),
            ssh_permit_root_login: Some(true),
            ssh_password_auth: Some(true),
            ssh_ports: vec![22],
        });
        s.smart = Some(vec![SmartDevice {
            device: "/dev/sda".into(),
            model: "Test SSD".into(),
            health_passed: Some(false),
            temperature_c: Some(40),
            reallocated_sectors: Some(60),
            wear_percent: Some(95),
            power_on_hours: Some(1000),
        }]);
        s.ports = Some(vec![
            ListeningPort {
                proto: "tcp",
                address: "0.0.0.0".into(),
                port: 22,
                exposed: true,
            },
            // A discovery service and a DHCP client socket: the fixture has to
            // trip `security.discovery_services` too, and prove the client
            // port is not counted as an exposed service.
            ListeningPort {
                proto: "udp",
                address: "0.0.0.0".into(),
                port: 5353,
                exposed: true,
            },
            ListeningPort {
                proto: "udp",
                address: "0.0.0.0".into(),
                port: 68,
                exposed: true,
            },
        ]);
        s
    }
}

#[cfg(test)]
mod tests {
    use sysmedic_core::snapshot::*;
    use sysmedic_core::{Severity, Snapshot};

    fn snapshot() -> Snapshot {
        Snapshot::default()
    }

    #[test]
    fn empty_snapshot_yields_no_findings() {
        let s = snapshot();
        for rule in crate::default_diagnostics() {
            assert!(
                rule.evaluate(&s).is_empty(),
                "rule {} fired on an empty snapshot",
                rule.name()
            );
        }
    }

    #[test]
    fn full_disk_is_critical() {
        let mut s = snapshot();
        s.disks = Some(vec![DiskInfo {
            mount_point: "/".into(),
            fs_type: "ext4".into(),
            total_bytes: 100_000_000_000,
            available_bytes: 3_000_000_000,
        }]);
        let findings = super::storage::disk_nearly_full(&s);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].severity, Severity::Critical);
    }

    #[test]
    fn healthy_disk_is_quiet() {
        let mut s = snapshot();
        s.disks = Some(vec![DiskInfo {
            mount_point: "/".into(),
            fs_type: "ext4".into(),
            total_bytes: 100_000_000_000,
            available_bytes: 60_000_000_000,
        }]);
        assert!(super::storage::disk_nearly_full(&s).is_empty());
    }

    #[test]
    fn low_memory_severities() {
        let mut s = snapshot();
        s.memory = Some(MemoryInfo {
            total_kb: 16_000_000,
            available_kb: 640_000, // 4%
            swap_total_kb: 0,
            swap_free_kb: 0,
        });
        let findings = super::memory::low_available(&s);
        assert_eq!(findings[0].severity, Severity::Critical);
    }

    #[test]
    fn zombie_finding_carries_evidence() {
        let mut s = snapshot();
        s.processes = Some(ProcessStats {
            total: 200,
            zombies: vec!["4242 defunct-worker".into()],
            top_memory: vec![],
        });
        let findings = super::processes::zombies(&s);
        assert_eq!(findings[0].evidence, vec!["4242 defunct-worker"]);
        assert_eq!(findings[0].severity, Severity::Low);
    }

    #[test]
    fn slow_boot_thresholds() {
        let mut s = snapshot();
        s.boot = Some(BootInfo {
            total_seconds: 150.0,
            slowest_units: vec![UnitTime {
                unit: "NetworkManager-wait-online.service".into(),
                seconds: 45.0,
            }],
        });
        let findings = super::boot::slow_boot(&s);
        assert_eq!(findings[0].severity, Severity::High);
        assert!(findings[0].evidence[0].contains("NetworkManager"));
    }

    #[test]
    fn overheating_is_judged_against_each_sensors_own_limit() {
        use sysmedic_core::snapshot::ThermalSensor;
        let thermal = |sensors: Vec<ThermalSensor>| Snapshot {
            thermal: Some(ThermalInfo { sensors }),
            ..Default::default()
        };
        // A GPU hotspot at 100 °C with a 110 °C limit: High, with the limit
        // in the text — not the Critical the fixed 95 °C cut-off produced.
        let s = thermal(vec![ThermalSensor {
            name: "amdgpu/temp2".into(),
            temp_c: 100.0,
            crit_c: Some(110.0),
            max_c: None,
        }]);
        let f = &super::thermal::overheating(&s)[0];
        assert_eq!(f.severity, Severity::High);
        assert!(f.title.contains("limit 110°C"), "{}", f.title);
        assert_eq!(f.args, vec!["amdgpu/temp2", "100", "110"]);

        // The same hotspot at 97 is within its margin: quiet.
        let s = thermal(vec![ThermalSensor {
            name: "amdgpu/temp2".into(),
            temp_c: 97.0,
            crit_c: Some(110.0),
            max_c: None,
        }]);
        assert!(super::thermal::overheating(&s).is_empty());

        // An NVMe at its vendor warning threshold is High even though 80 is
        // below every fixed cut-off, and the worst sensor wins over the
        // hottest one (the 90 °C CPU below is fine against its 100 limit).
        let s = thermal(vec![
            ThermalSensor {
                name: "coretemp/temp1".into(),
                temp_c: 89.0,
                crit_c: Some(100.0),
                max_c: Some(100.0),
            },
            ThermalSensor {
                name: "nvme/temp1".into(),
                temp_c: 81.0,
                crit_c: Some(85.0),
                max_c: Some(80.0),
            },
        ]);
        let f = &super::thermal::overheating(&s)[0];
        assert!(f.title.starts_with("Sensor nvme/temp1"), "{}", f.title);
        assert_eq!(f.severity, Severity::High);

        // No published limits: the fixed thresholds still apply.
        let s = thermal(vec![ThermalSensor {
            name: "x86_pkg_temp".into(),
            temp_c: 96.0,
            ..Default::default()
        }]);
        assert_eq!(
            super::thermal::overheating(&s)[0].severity,
            Severity::Critical
        );
    }

    #[test]
    fn snap_rule_fires_on_excess_only() {
        let mut s = snapshot();
        // Four snaps each holding their one rollback copy: nothing to say.
        s.snap = Some(SnapInfo {
            disabled_revisions: 4,
            excess_revisions: 0,
            snaps_dir_bytes: None,
            refresh_retain: Some(2),
        });
        assert!(super::snap::old_revisions(&s).is_empty());
        s.snap.as_mut().unwrap().excess_revisions = 3;
        let f = &super::snap::old_revisions(&s)[0];
        assert_eq!(f.args, vec!["3"]);
        assert!(f.title.starts_with("3 old snap revision"));
    }

    #[test]
    fn failed_unit_severity_follows_count_and_noise() {
        use super::services::severity_for;
        let units = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // The Ubuntu default: fwupd-refresh alone used to cap the score at 74.
        assert_eq!(
            severity_for(&units(&["fwupd-refresh.service"])),
            Severity::Low
        );
        assert_eq!(
            severity_for(&units(&["snap.lxd.activate.service", "apt-news.service"])),
            Severity::Low
        );
        assert_eq!(severity_for(&units(&["nginx.service"])), Severity::Medium);
        assert_eq!(
            severity_for(&units(&[
                "nginx.service",
                "fwupd-refresh.service",
                "redis.service"
            ])),
            Severity::Medium
        );
        assert_eq!(
            severity_for(&units(&["a.service", "b.service", "c.service"])),
            Severity::High
        );
        let mut s = snapshot();
        s.services = Some(ServiceStats {
            running: 1,
            failed: units(&["fwupd-refresh.service"]),
        });
        assert_eq!(super::services::failed_units(&s)[0].severity, Severity::Low);
    }

    #[test]
    fn security_updates_are_high_severity() {
        let mut s = snapshot();
        s.packages = Some(PackageInfo {
            manager: Some("apt".into()),
            security_upgrades: Some(3),
            ..Default::default()
        });
        let findings = super::packages::security_updates(&s);
        assert_eq!(findings[0].severity, Severity::High);
    }

    #[test]
    fn ssh_root_login_only_fires_on_explicit_yes() {
        let mut s = snapshot();
        s.security = Some(SecurityInfo {
            firewall_active: Some(true),
            firewall_frontend: Some(FirewallFrontend::Ufw),
            ssh_permit_root_login: Some(false),
            ssh_password_auth: None,
            ssh_ports: vec![],
        });
        assert!(super::security::ssh_root_login(&s).is_empty());
        s.security.as_mut().unwrap().ssh_permit_root_login = Some(true);
        assert_eq!(super::security::ssh_root_login(&s).len(), 1);
    }

    #[test]
    fn every_emitted_id_is_declared() {
        // Fire every rule with a maximally unhealthy snapshot and check ids.
        let s = super::tests_support::unhealthy_snapshot();

        let mut fired: Vec<String> = vec![];
        for rule in crate::default_diagnostics() {
            for finding in rule.evaluate(&s) {
                assert!(
                    crate::FINDING_IDS.contains(&finding.id.as_str()),
                    "undeclared finding id {}",
                    finding.id
                );
                fired.push(finding.id);
            }
        }
        // The unhealthy snapshot must trip every declared rule.
        for id in crate::FINDING_IDS {
            assert!(fired.iter().any(|f| f == id), "rule for {id} never fired");
        }
    }

    #[test]
    fn firewall_rule_names_the_frontend_that_is_installed() {
        // The rule used to say "ufw" whatever the machine ran, and hand a
        // Fedora user a command for a package they do not have.
        let mut s = snapshot();
        s.security = Some(SecurityInfo {
            firewall_active: Some(false),
            firewall_frontend: Some(FirewallFrontend::Firewalld),
            ..Default::default()
        });
        let f = &super::security::firewall_inactive(&s)[0];
        assert!(f.summary.contains("firewalld"), "{}", f.summary);
        assert!(!f.summary.contains("ufw"), "{}", f.summary);
        assert_eq!(
            f.fix_hint.as_deref(),
            Some("sudo systemctl enable --now firewalld")
        );
        assert_eq!(f.args, vec!["firewalld".to_string()]);

        s.security.as_mut().unwrap().firewall_frontend = Some(FirewallFrontend::Ufw);
        let f = &super::security::firewall_inactive(&s)[0];
        assert!(f.summary.contains("ufw"));
        assert_eq!(f.fix_hint.as_deref(), Some("sudo ufw enable"));

        // An older snapshot with no front-end recorded keeps the historical
        // ufw wording rather than dropping the finding.
        s.security.as_mut().unwrap().firewall_frontend = None;
        assert_eq!(
            super::security::firewall_inactive(&s)[0]
                .fix_hint
                .as_deref(),
            Some("sudo ufw enable")
        );
    }

    #[test]
    fn client_sockets_and_discovery_are_not_counted_as_exposed_services() {
        use super::security::{classify_port, PortClass};
        let port = |proto: &'static str, port: u16| ListeningPort {
            proto,
            address: "0.0.0.0".into(),
            port,
            exposed: true,
        };
        // A DHCP client socket and mDNS are on virtually every desktop; before
        // this split they produced a permanent "2 services listening" finding.
        assert_eq!(classify_port(&port("udp", 68)), PortClass::Client);
        assert_eq!(classify_port(&port("udp6", 546)), PortClass::Client);
        assert_eq!(classify_port(&port("udp", 5353)), PortClass::Discovery);
        assert_eq!(classify_port(&port("udp", 1900)), PortClass::Discovery);
        assert_eq!(classify_port(&port("tcp", 22)), PortClass::Service);
        // The client exemption is UDP-only: a TCP service on 68 is not a
        // DHCP client and must still be reported.
        assert_eq!(classify_port(&port("tcp", 68)), PortClass::Service);

        let mut s = snapshot();
        s.ports = Some(vec![port("udp", 68), port("udp", 5353), port("tcp", 22)]);
        let exposed = super::security::exposed_ports(&s);
        assert_eq!(exposed.len(), 1);
        assert_eq!(exposed[0].evidence, vec!["22/tcp on 0.0.0.0"]);

        let discovery = super::security::discovery_services(&s);
        assert_eq!(discovery.len(), 1);
        assert_eq!(discovery[0].severity, Severity::Info);
        assert!(discovery[0].evidence[0].contains("mDNS/Avahi"));

        // A machine with nothing but client and discovery sockets gets no
        // exposed-services finding at all.
        s.ports = Some(vec![port("udp", 68), port("udp", 5353)]);
        assert!(super::security::exposed_ports(&s).is_empty());
    }

    #[test]
    fn discovery_findings_cost_nothing() {
        // Info carries a zero penalty: the whole point of splitting these out
        // is that a normal desktop is not marked down for being discoverable.
        assert_eq!(Severity::Info.penalty(), 0);
    }

    #[test]
    fn package_hints_follow_the_package_manager() {
        use sysmedic_core::snapshot::PackageInfo;
        let mut s = Snapshot {
            packages: Some(PackageInfo {
                manager: Some("dnf".into()),
                upgradable: Some(50),
                security_upgrades: Some(0),
                ..Default::default()
            }),
            ..Default::default()
        };
        let f = &super::packages::upgrades_pending(&s)[0];
        assert_eq!(f.fix_hint.as_deref(), Some("sudo dnf upgrade"));

        s.packages.as_mut().unwrap().manager = Some("pacman".into());
        let f = &super::packages::upgrades_pending(&s)[0];
        assert_eq!(f.fix_hint.as_deref(), Some("sudo pacman -Syu"));

        // Unknown manager keeps the historical apt hint.
        s.packages.as_mut().unwrap().manager = None;
        let f = &super::packages::upgrades_pending(&s)[0];
        assert_eq!(
            f.fix_hint.as_deref(),
            Some("sudo apt update && sudo apt upgrade")
        );
    }
}
