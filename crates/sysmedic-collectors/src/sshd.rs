//! Reading `sshd_config` the way sshd reads it.
//!
//! The firewall fix allows the ports found here before it turns on
//! `deny incoming`, so a difference between this parser and sshd is a
//! lockout. `ports_agree_with_the_real_sshd` compares the two on every CI run.

use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

use crate::util;

/// sshd's default listening port, used when the configuration sets none.
pub const SSHD_DEFAULT_PORT: u16 = 22;

/// Where relative `Include` paths are resolved, and the main file lives.
const SSHD_DIR: &str = "/etc/ssh";

/// sshd's own limit on nested `Include`s (`SERVCONF_MAX_DEPTH`).
const MAX_INCLUDE_DEPTH: u8 = 16;

/// Split a config line into its keyword and arguments, or `None` for a blank
/// line or a comment.
///
/// sshd accepts whitespace, a single `=`, or both between the keyword and its
/// arguments (`Port 22`, `Port=22`, `Port = 22`), quotes around an argument,
/// and a trailing comment.
fn directive(line: &str) -> Option<(&str, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let (key, rest) = line.split_at(end);
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest);
    Some((key, arguments(rest)))
}

fn arguments(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut chars = s.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        match chars.peek() {
            None | Some('#') => return args,
            Some(_) => {}
        }
        let mut arg = String::new();
        let mut quote = None;
        while let Some(c) = chars.next_if(|c| quote.is_some() || !c.is_whitespace()) {
            match quote {
                Some(q) if c == q => quote = None,
                None if c == '"' || c == '\'' => quote = Some(c),
                _ => arg.push(c),
            }
        }
        args.push(arg);
    }
}

/// Whether the directives after this `Match` line apply to every connection.
/// `Match all` is how a config returns to the global section.
fn matches_everything(args: &[String]) -> bool {
    matches!(args, [only] if only.eq_ignore_ascii_case("all"))
}

/// The directives that apply unconditionally: everything outside a `Match`
/// block, in file order.
fn global_directives(config: &str) -> impl Iterator<Item = (&str, Vec<String>)> {
    let mut active = true;
    config.lines().filter_map(move |line| {
        let (key, args) = directive(line)?;
        if key.eq_ignore_ascii_case("match") {
            active = matches_everything(&args);
            return None;
        }
        active.then_some((key, args))
    })
}

/// The effective boolean value of an sshd_config keyword.
///
/// sshd uses the **first** obtained value for each keyword (not the last), so
/// we return the first uncommented occurrence outside a `Match` block, whose
/// directives are conditional and must not be read as the global setting.
/// Keyword matching is case-insensitive. `Some(true)` only for an explicit
/// `yes`; `None` when unset (we flag only what is explicitly configured, to
/// avoid false positives).
pub fn parse_directive_bool(config: &str, keyword: &str) -> Option<bool> {
    global_directives(config)
        .find(|(key, _)| key.eq_ignore_ascii_case(keyword))
        .map(|(_, args)| args.first().is_some_and(|v| v.eq_ignore_ascii_case("yes")))
}

/// Every port sshd listens on.
///
/// `ListenAddress host:port` names its own port; `ListenAddress host` listens
/// on every `Port`. So `Port` only counts when no `ListenAddress` is given or
/// at least one of them leaves the port out. With no `Port`, that is 22.
/// Returns ports sorted and de-duplicated; a value that is not a valid port is
/// skipped (sshd refuses to start on one).
pub fn parse_ssh_ports(config: &str) -> Vec<u16> {
    let mut port_lines: Vec<u16> = Vec::new();
    let mut listen_ports: Vec<u16> = Vec::new();
    let mut listens_on_port_lines = false;
    let mut any_listen_address = false;
    for (key, args) in global_directives(config) {
        let Some(value) = args.first() else { continue };
        if key.eq_ignore_ascii_case("port") {
            port_lines.extend(parse_port(value));
        } else if key.eq_ignore_ascii_case("listenaddress") {
            any_listen_address = true;
            match listen_address_port(value) {
                Some(port) => listen_ports.extend(parse_port(port)),
                None => listens_on_port_lines = true,
            }
        }
    }
    let mut ports = listen_ports;
    if listens_on_port_lines || !any_listen_address {
        if port_lines.is_empty() {
            port_lines.push(SSHD_DEFAULT_PORT);
        }
        ports.extend(port_lines);
    }
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// A port number, or the one service name anybody writes here.
fn parse_port(value: &str) -> Option<u16> {
    if value.eq_ignore_ascii_case("ssh") {
        return Some(SSHD_DEFAULT_PORT);
    }
    value.parse().ok().filter(|p| *p != 0)
}

/// The port part of a `ListenAddress` value: `host:port` or `[v6]:port`. A
/// bare IPv6 address has several colons and no port.
fn listen_address_port(value: &str) -> Option<&str> {
    if let Some(rest) = value.strip_prefix('[') {
        return rest.split_once("]:").map(|(_, port)| port);
    }
    match value.split_once(':') {
        Some((_, port)) if !port.contains(':') => Some(port),
        _ => None,
    }
}

/// Read `/etc/ssh/sshd_config` with every `Include` spliced in at the point it
/// appears, so the *effective* configuration is parsed. On Debian ≥ 12 /
/// Ubuntu ≥ 22.04 the shipped file puts `Include /etc/ssh/sshd_config.d/*.conf`
/// at the top, so those files hold the real settings (e.g. cloud-init's
/// `PasswordAuthentication`).
pub fn read_effective_config() -> Option<String> {
    let main = util::read_file(Path::new(SSHD_DIR).join("sshd_config"))?;
    Some(flatten(&main, Path::new(SSHD_DIR), 0))
}

/// The global directives of `config` and everything it includes, as one text
/// with no `Match` and no `Include` left in it.
///
/// `Match` has to be resolved per file: a block opened inside an included file
/// ends with that file. Pasting the text in and resolving afterwards made a
/// drop-in's `Match` swallow the rest of the main configuration, `Port`
/// included.
fn flatten(config: &str, base: &Path, depth: u8) -> String {
    let mut out = String::new();
    let mut active = true;
    for line in config.lines() {
        let Some((key, args)) = directive(line) else {
            continue;
        };
        if key.eq_ignore_ascii_case("match") {
            active = matches_everything(&args);
        } else if !active {
            // Conditional, and so is anything it would include.
        } else if key.eq_ignore_ascii_case("include") {
            if depth >= MAX_INCLUDE_DEPTH {
                continue;
            }
            for pattern in &args {
                for path in glob(&base.join(pattern)) {
                    if let Some(included) = util::read_file(&path) {
                        out.push_str(&flatten(&included, base, depth + 1));
                    }
                }
            }
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Expand an `Include` pattern with glob(3), which is what sshd itself calls.
/// Matches come back sorted; no match is an empty list.
fn glob(pattern: &Path) -> Vec<PathBuf> {
    let Ok(pattern) = std::ffi::CString::new(pattern.as_os_str().as_bytes()) else {
        return Vec::new();
    };
    // SAFETY: `pattern` is NUL-terminated and outlives the call. `result` is
    // zero-initialised as glob(3) allows without GLOB_DOOFFS, is only read
    // when the call succeeded, and is freed exactly once either way.
    unsafe {
        let mut result: libc::glob_t = std::mem::zeroed();
        let mut paths = Vec::new();
        if libc::glob(pattern.as_ptr(), 0, None, &mut result) == 0 {
            for i in 0..result.gl_pathc {
                let path = std::ffi::CStr::from_ptr(*result.gl_pathv.add(i as usize));
                paths.push(PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes())));
            }
        }
        libc::globfree(&mut result);
        paths
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT_LOGIN: &str = "PermitRootLogin";

    #[test]
    fn explicit_yes_is_flagged_and_anything_else_is_not() {
        let root = |c| parse_directive_bool(c, ROOT_LOGIN);
        assert_eq!(root("PermitRootLogin yes\n"), Some(true));
        assert_eq!(root("PermitRootLogin prohibit-password\n"), Some(false));
        assert_eq!(root("#PermitRootLogin yes\n"), None);
        assert_eq!(root("permitrootlogin yes\n"), Some(true));
        assert_eq!(root("PermitRootLogin=yes\n"), Some(true));
        // sshd uses the first obtained value; a later `yes` must not win.
        assert_eq!(
            root("PermitRootLogin no\nPermitRootLogin yes\n"),
            Some(false)
        );
        // A longer keyword sharing the prefix must not match.
        assert_eq!(root("PermitRootLoginXYZ yes\n"), None);
    }

    #[test]
    fn directives_inside_match_blocks_are_ignored() {
        let cfg = "Match Address 10.0.0.0/8\n    PermitRootLogin yes\n";
        assert_eq!(parse_directive_bool(cfg, ROOT_LOGIN), None);
        // `Match all` returns to the global section.
        let cfg = format!("{cfg}Match all\nPermitRootLogin no\n");
        assert_eq!(parse_directive_bool(&cfg, ROOT_LOGIN), Some(false));
    }

    #[test]
    fn ssh_ports_default_to_22_when_unset() {
        assert_eq!(parse_ssh_ports("PermitRootLogin no\n"), [22]);
        assert_eq!(parse_ssh_ports(""), [22]);
        // A commented-out Port (Debian's stock file) is not a setting.
        assert_eq!(parse_ssh_ports("#Port 22\n"), [22]);
    }

    #[test]
    fn ssh_ports_follow_every_port_directive() {
        // sshd listens on every Port line; order and duplicates are normalized.
        assert_eq!(
            parse_ssh_ports("Port 2222\nport 22\nPort 2222\n"),
            [22, 2222]
        );
        // Garbage and port 0 are skipped, and a Match block is not read.
        assert_eq!(
            parse_ssh_ports("Port abc\nPort 0\nPort 2200\nMatch User x\n  Port 9\n"),
            [2200]
        );
    }

    /// Valid configurations and the ports sshd listens on for each. Checked
    /// against this parser below, and against sshd itself in
    /// [`ports_agree_with_the_real_sshd`]. `{dir}` is the fixture directory.
    const CASES: &[(&str, &[u16])] = &[
        ("", &[22]),
        ("Port 2222\n", &[2222]),
        ("Port=2222\n", &[2222]),
        ("Port = 2222\n", &[2222]),
        ("Port \"2222\" # moved\n", &[2222]),
        ("Port ssh\n", &[22]),
        ("ListenAddress 0.0.0.0:2222\n", &[2222]),
        ("ListenAddress=0.0.0.0:2222\nPort 24\n", &[2222]),
        ("Port 24\nListenAddress [::1]:2222\n", &[2222]),
        ("ListenAddress ::1\nPort 24\n", &[24]),
        (
            "ListenAddress 0.0.0.0\nListenAddress 127.0.0.1:2222\nPort 24\n",
            &[24, 2222],
        ),
        ("Match User x\nMatch all\nPort 2222\n", &[2222]),
        ("Include {dir}/match.conf\nPort 2222\n", &[2222]),
        (
            "Include {dir}/match.conf {dir}/port.conf {dir}/missing.conf\n",
            &[2400],
        ),
        ("Include {dir}/p?rt.con[f]\nPort 2222\n", &[2222, 2400]),
        ("Include {dir}/nested.conf\n", &[2400]),
    ];

    fn fixtures() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: String| std::fs::write(dir.path().join(name), text).unwrap();
        write(
            "match.conf",
            "Match User backup\n  PasswordAuthentication no\n".into(),
        );
        write("port.conf", "Port 2400\n".into());
        write(
            "nested.conf",
            format!("Include {}/port.conf\n", dir.path().display()),
        );
        dir
    }

    fn fill(config: &str, dir: &Path) -> String {
        config.replace("{dir}", &dir.display().to_string())
    }

    #[test]
    fn ports_are_the_ones_sshd_would_listen_on() {
        let dir = fixtures();
        for (config, expected) in CASES {
            let flat = flatten(&fill(config, dir.path()), dir.path(), 0);
            assert_eq!(&parse_ssh_ports(&flat), expected, "{config:?}");
        }
    }

    #[test]
    fn relative_includes_resolve_from_the_config_directory() {
        // sshd resolves them from /etc/ssh; the old code used whatever
        // directory the program happened to be started in.
        let dir = fixtures();
        let flat = flatten("Include port.conf\n", dir.path(), 0);
        assert_eq!(parse_ssh_ports(&flat), [2400]);
    }

    #[test]
    fn an_include_inside_a_match_block_is_conditional() {
        let dir = fixtures();
        std::fs::write(dir.path().join("root.conf"), "PermitRootLogin yes\n").unwrap();
        let flat = flatten("Match User x\nInclude root.conf\n", dir.path(), 0);
        assert_eq!(parse_directive_bool(&flat, ROOT_LOGIN), None);
    }

    #[test]
    fn a_self_including_file_terminates() {
        let dir = fixtures();
        std::fs::write(
            dir.path().join("loop.conf"),
            "Port 2500\nInclude loop.conf\n",
        )
        .unwrap();
        let flat = flatten("Include loop.conf\n", dir.path(), 0);
        assert_eq!(parse_ssh_ports(&flat), [2500]);
    }

    /// Ask the installed sshd (`sshd -T`) which ports each case listens on.
    ///
    /// The table above says what we *believe* sshd does; every lockout this
    /// parser caused came from such a belief being wrong. Skipped where sshd
    /// cannot run, unless `SYSMEDIC_REQUIRE_SSHD` is set, as it is in CI.
    #[test]
    fn ports_agree_with_the_real_sshd() {
        let required = std::env::var_os("SYSMEDIC_REQUIRE_SSHD").is_some();
        let dir = fixtures();
        let key = dir.path().join("host_key");
        let keygen = std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key)
            .status();
        if !keygen.is_ok_and(|s| s.success()) {
            assert!(!required, "ssh-keygen is not available");
            return;
        }
        for (config, expected) in CASES {
            let path = dir.path().join("sshd_config");
            let text = format!("HostKey {}\n{}", key.display(), fill(config, dir.path()));
            std::fs::write(&path, text).unwrap();
            let run = std::process::Command::new("/usr/sbin/sshd")
                .args(["-T", "-f"])
                .arg(&path)
                .output();
            let out = match run {
                Ok(out) if out.status.success() => out,
                other => {
                    assert!(!required, "sshd -T failed on {config:?}: {other:?}");
                    return;
                }
            };
            let mut ports: Vec<u16> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|l| l.strip_prefix("listenaddress "))
                .filter_map(|a| a.rsplit_once(':')?.1.parse().ok())
                .collect();
            ports.sort_unstable();
            ports.dedup();
            assert_eq!(&ports, expected, "the real sshd disagrees on {config:?}");
        }
    }
}
