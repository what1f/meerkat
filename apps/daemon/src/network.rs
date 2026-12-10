use meerkat_protocol::management::{RemoteEndpoint, RemoteEndpointKind};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::process::Stdio;
use std::time::Duration;

const TAILSCALE_STATUS_TIMEOUT: Duration = Duration::from_millis(2_500);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct DiscoveredNetwork {
    pub tailscale_magic_dns: Option<String>,
    pub tailscale_ipv4s: Vec<Ipv4Addr>,
    pub lan_ipv4s: Vec<Ipv4Addr>,
}

impl DiscoveredNetwork {
    /// Entry points offered in the pairing UI (at most one Tailscale and one LAN).
    pub fn endpoints(&self, port: u16) -> Vec<RemoteEndpoint> {
        let mut endpoints = Vec::new();
        if let Some(host) = self.preferred_tailscale_host() {
            endpoints.push(RemoteEndpoint {
                kind: RemoteEndpointKind::Tailscale,
                address: format!("{host}:{port}"),
            });
        }
        if let Some(ip) = self.lan_ipv4s.first() {
            endpoints.push(RemoteEndpoint {
                kind: RemoteEndpointKind::Lan,
                address: format!("{ip}:{port}"),
            });
        }
        endpoints
    }

    /// Automatic default address when enabling remote access for the first time.
    pub fn preferred_address(&self, port: u16) -> Option<String> {
        self.preferred_tailscale_host()
            .map(|host| format!("{host}:{port}"))
            .or_else(|| self.lan_ipv4s.first().map(|ip| format!("{ip}:{port}")))
    }

    /// Ordered `wss://` routes advertised to remote Machines for failover.
    /// Direct LAN comes first for lowest latency when local, followed by Tailscale.
    pub fn advertised_routes(&self, port: u16, active_address: Option<&str>) -> Vec<String> {
        let mut routes = Vec::new();
        let mut push_unique = |url: String| {
            if !routes.iter().any(|existing| existing == &url) {
                routes.push(url);
            }
        };
        let active = active_address
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(address) = active
            && is_loopback_address(address)
        {
            push_unique(format!("wss://{address}"));
        }
        for ip in &self.lan_ipv4s {
            push_unique(format!("wss://{ip}:{port}"));
        }
        if let Some(dns) = &self.tailscale_magic_dns {
            push_unique(format!("wss://{dns}:{port}"));
        }
        for ip in &self.tailscale_ipv4s {
            push_unique(format!("wss://{ip}:{port}"));
        }
        if let Some(address) = active {
            push_unique(format!("wss://{address}"));
        }
        routes
    }

    fn preferred_tailscale_host(&self) -> Option<String> {
        self.tailscale_magic_dns
            .clone()
            .or_else(|| self.tailscale_ipv4s.first().map(ToString::to_string))
    }
}

pub(super) async fn discover() -> DiscoveredNetwork {
    let cli = probe_tailscale_cli().await;
    let interfaces = probe_interfaces();
    let (tailscale_magic_dns, tailscale_ipv4s) = match cli {
        TailscaleProbe::Running { magic_dns, ipv4s } => {
            let mut merged = ipv4s;
            for ip in interfaces.tailscale_ipv4s {
                if !merged.contains(&ip) {
                    merged.push(ip);
                }
            }
            (magic_dns, merged)
        }
        // `tailscale down` keeps `Self` and may briefly keep the OS tunnel up.
        TailscaleProbe::NotRunning => (None, Vec::new()),
        // CLI unavailable or timed out: still recognize active Tailscale interfaces.
        TailscaleProbe::Unavailable => (None, interfaces.tailscale_ipv4s),
    };
    DiscoveredNetwork {
        tailscale_magic_dns,
        tailscale_ipv4s,
        lan_ipv4s: interfaces.lan_ipv4s,
    }
}

enum TailscaleProbe {
    Running {
        magic_dns: Option<String>,
        ipv4s: Vec<Ipv4Addr>,
    },
    NotRunning,
    Unavailable,
}

#[derive(Deserialize)]
struct TailscaleStatusJson {
    #[serde(rename = "BackendState")]
    backend_state: Option<String>,
    #[serde(rename = "Self")]
    self_node: Option<TailscaleSelfJson>,
}

#[derive(Deserialize)]
struct TailscaleSelfJson {
    #[serde(rename = "DNSName")]
    dns_name: Option<String>,
    #[serde(rename = "TailscaleIPs")]
    tailscale_ips: Option<Vec<String>>,
}

async fn probe_tailscale_cli() -> TailscaleProbe {
    let executable = if cfg!(windows) {
        "tailscale.exe"
    } else {
        "tailscale"
    };
    match run_tailscale_status(executable).await {
        Ok(Some(stdout)) => parse_tailscale_status(&stdout),
        Ok(None) => TailscaleProbe::Unavailable,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // launchd on macOS uses a minimal PATH without Homebrew or /usr/local/bin.
            #[cfg(target_os = "macos")]
            {
                const MACOS_FALLBACKS: &[&str] = &[
                    "/opt/homebrew/bin/tailscale",
                    "/usr/local/bin/tailscale",
                    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
                ];
                for candidate in MACOS_FALLBACKS {
                    match run_tailscale_status(candidate).await {
                        Ok(Some(stdout)) => return parse_tailscale_status(&stdout),
                        Ok(None) => continue,
                        Err(_) => continue,
                    }
                }
            }
            TailscaleProbe::Unavailable
        }
        Err(_) => TailscaleProbe::Unavailable,
    }
}

async fn run_tailscale_status(executable: &str) -> io::Result<Option<String>> {
    let mut command = tokio::process::Command::new(executable);
    command
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(target_os = "macos")]
    if executable.ends_with("/Contents/MacOS/Tailscale") && std::env::var_os("SHLVL").is_none() {
        // The macOS app binary enters CLI mode only when launched from a shell environment.
        command.env("SHLVL", "1");
    }
    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000);
    }
    let child = command.spawn()?;
    let output =
        match tokio::time::timeout(TAILSCALE_STATUS_TIMEOUT, child.wait_with_output()).await {
            Ok(result) => result?,
            Err(_) => return Ok(None),
        };
    if !output.status.success() {
        return Ok(None);
    }
    Ok(String::from_utf8(output.stdout).ok())
}

fn parse_tailscale_status(raw: &str) -> TailscaleProbe {
    let Ok(status) = serde_json::from_str::<TailscaleStatusJson>(raw) else {
        return TailscaleProbe::Unavailable;
    };
    if let Some(state) = status.backend_state.as_deref()
        && state != "Running"
    {
        return TailscaleProbe::NotRunning;
    }
    let Some(self_node) = status.self_node else {
        return TailscaleProbe::Unavailable;
    };
    let magic_dns = self_node
        .dns_name
        .as_deref()
        .and_then(normalize_magic_dns_name);
    let mut ipv4s = Vec::new();
    for value in self_node.tailscale_ips.unwrap_or_default() {
        if let Ok(ip) = value.parse::<Ipv4Addr>()
            && is_tailscale_ipv4(ip)
            && !ipv4s.contains(&ip)
        {
            ipv4s.push(ip);
        }
    }
    if magic_dns.is_none() && ipv4s.is_empty() {
        TailscaleProbe::Unavailable
    } else {
        TailscaleProbe::Running { magic_dns, ipv4s }
    }
}

fn normalize_magic_dns_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('.');
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.')
        || trimmed
            .split('.')
            .any(|label| label.is_empty() || label.starts_with('-') || label.ends_with('-'))
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn is_loopback_address(address: &str) -> bool {
    let Some((host, _)) = address.rsplit_once(':') else {
        return false;
    };
    let bare = host.trim_matches(['[', ']']);
    bare.eq_ignore_ascii_case("localhost")
        || bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

fn is_tailscale_ipv6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    segments[0] == 0xfd7a && segments[1] == 0x115c && segments[2] == 0xa1e0
}

fn usable_lan_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_link_local()
        && !is_tailscale_ipv4(ip)
        && !(octets[0] == 198 && matches!(octets[1], 18 | 19))
}

struct InterfaceScan {
    tailscale_ipv4s: Vec<Ipv4Addr>,
    lan_ipv4s: Vec<Ipv4Addr>,
}

fn order_lan_ipv4s(addresses: Vec<Ipv4Addr>) -> Vec<Ipv4Addr> {
    let preferred = std::net::UdpSocket::bind("0.0.0.0:0")
        .ok()
        .and_then(|socket| {
            socket.connect("192.0.2.1:9").ok()?;
            match socket.local_addr().ok()?.ip() {
                IpAddr::V4(ip) => Some(ip),
                _ => None,
            }
        });
    let mut ordered = Vec::new();
    let mut push = |ip: Ipv4Addr| {
        if !ordered.contains(&ip) {
            ordered.push(ip);
        }
    };
    if let Some(ip) = preferred.filter(|ip| ip.is_private() && addresses.contains(ip)) {
        push(ip);
    }
    for &ip in &addresses {
        if ip.is_private() {
            push(ip);
        }
    }
    if let Some(ip) = preferred.filter(|ip| addresses.contains(ip)) {
        push(ip);
    }
    for ip in addresses {
        push(ip);
    }
    ordered
}

#[cfg(unix)]
fn is_virtual_unix_interface(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "utun",
        "tun",
        "tap",
        "tailscale",
        "wg",
        "wireguard",
        "zerotier",
        "docker",
        "br-",
        "veth",
        "virbr",
        "vmnet",
        "vboxnet",
        "podman",
        "cni",
        "flannel",
        "cali",
        "lxcbr",
        "lxdbr",
    ];
    if PREFIXES.iter().any(|prefix| name.starts_with(prefix)) {
        return true;
    }
    if let Some(suffix) = name.strip_prefix("bridge")
        && suffix.len() >= 3
        && suffix.bytes().all(|byte| byte.is_ascii_digit())
        && !suffix.starts_with('0')
    {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        if ["ve-", "vb-", "vz-"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            return true;
        }
        if is_isolated_linux_bridge(name) {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn is_isolated_linux_bridge(name: &str) -> bool {
    let base = std::path::Path::new("/sys/class/net").join(name);
    if !base.join("bridge").exists() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(base.join("brif")) else {
        return true;
    };
    for entry in entries.flatten() {
        if let Some(port) = entry.file_name().to_str()
            && linux_interface_reaches_hardware(port, 3)
        {
            return false;
        }
    }
    true
}

#[cfg(target_os = "linux")]
fn linux_interface_reaches_hardware(name: &str, depth: usize) -> bool {
    let base = std::path::Path::new("/sys/class/net").join(name);
    if base.join("device").exists() {
        return true;
    }
    if depth == 0 {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(&base) else {
        return false;
    };
    for entry in entries.flatten() {
        if let Some(file_name) = entry.file_name().to_str()
            && let Some(lower) = file_name.strip_prefix("lower_")
            && linux_interface_reaches_hardware(lower, depth - 1)
        {
            return true;
        }
    }
    false
}

#[cfg(unix)]
fn probe_interfaces() -> InterfaceScan {
    #[derive(Default)]
    struct Group {
        point_to_point: bool,
        ipv4s: Vec<Ipv4Addr>,
        ipv6s: Vec<Ipv6Addr>,
    }
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    let Ok(interfaces) = nix::ifaddrs::getifaddrs() else {
        return InterfaceScan {
            tailscale_ipv4s: Vec::new(),
            lan_ipv4s: Vec::new(),
        };
    };
    for interface in interfaces {
        if !interface
            .flags
            .contains(nix::net::if_::InterfaceFlags::IFF_UP)
            || interface
                .flags
                .contains(nix::net::if_::InterfaceFlags::IFF_LOOPBACK)
        {
            continue;
        }
        let Some(address) = interface.address else {
            continue;
        };
        let group = groups.entry(interface.interface_name).or_default();
        if interface
            .flags
            .contains(nix::net::if_::InterfaceFlags::IFF_POINTOPOINT)
        {
            group.point_to_point = true;
        }
        if let Some(v4) = address.as_sockaddr_in() {
            group.ipv4s.push(v4.ip());
        } else if let Some(v6) = address.as_sockaddr_in6() {
            group.ipv6s.push(v6.ip());
        }
    }
    let mut tailscale_ipv4s = Vec::new();
    let mut lan_ipv4s = Vec::new();
    for (name, group) in groups {
        let is_tailscale = name.to_ascii_lowercase().starts_with("tailscale")
            || group.ipv6s.iter().any(|ip| is_tailscale_ipv6(*ip));
        if is_tailscale {
            for ip in group.ipv4s {
                if is_tailscale_ipv4(ip) && !tailscale_ipv4s.contains(&ip) {
                    tailscale_ipv4s.push(ip);
                }
            }
            continue;
        }
        if group.point_to_point || is_virtual_unix_interface(&name) {
            continue;
        }
        for ip in group.ipv4s {
            if usable_lan_ipv4(ip) && !lan_ipv4s.contains(&ip) {
                lan_ipv4s.push(ip);
            }
        }
    }
    InterfaceScan {
        tailscale_ipv4s,
        lan_ipv4s: order_lan_ipv4s(lan_ipv4s),
    }
}

#[cfg(windows)]
fn probe_interfaces() -> InterfaceScan {
    #[derive(Default)]
    struct Group {
        ipv4s: Vec<Ipv4Addr>,
        ipv6s: Vec<Ipv6Addr>,
    }
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return InterfaceScan {
            tailscale_ipv4s: Vec::new(),
            lan_ipv4s: Vec::new(),
        };
    };
    for interface in interfaces {
        if interface.is_loopback() {
            continue;
        }
        let group = groups.entry(interface.name.clone()).or_default();
        match interface.ip() {
            IpAddr::V4(ip) => group.ipv4s.push(ip),
            IpAddr::V6(ip) => group.ipv6s.push(ip),
        }
    }
    let mut tailscale_ipv4s = Vec::new();
    let mut lan_ipv4s = Vec::new();
    for (name, group) in groups {
        let lower = name.to_ascii_lowercase();
        let is_tailscale =
            lower.contains("tailscale") || group.ipv6s.iter().any(|ip| is_tailscale_ipv6(*ip));
        if is_tailscale {
            for ip in group.ipv4s {
                if is_tailscale_ipv4(ip) && !tailscale_ipv4s.contains(&ip) {
                    tailscale_ipv4s.push(ip);
                }
            }
            continue;
        }
        if [
            "utun",
            "tun",
            "tap",
            "wintun",
            "tailscale",
            "wireguard",
            "zerotier",
            "vethernet",
            "docker",
            "vmnet",
            "vboxnet",
            "wsl",
        ]
        .iter()
        .any(|token| lower.contains(token))
        {
            continue;
        }
        for ip in group.ipv4s {
            if usable_lan_ipv4(ip) && !lan_ipv4s.contains(&ip) {
                lan_ipv4s.push(ip);
            }
        }
    }
    InterfaceScan {
        tailscale_ipv4s,
        lan_ipv4s: order_lan_ipv4s(lan_ipv4s),
    }
}

#[cfg(not(any(unix, windows)))]
fn probe_interfaces() -> InterfaceScan {
    InterfaceScan {
        tailscale_ipv4s: Vec::new(),
        lan_ipv4s: Vec::new(),
    }
}
