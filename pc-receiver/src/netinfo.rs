use std::collections::BTreeSet;
use std::env;
use std::net::{Ipv4Addr, UdpSocket};
use std::process::Command;

pub fn get_pc_name() -> String {
    if let Ok(name) = env::var("COMPUTERNAME") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(name) = env::var("HOSTNAME") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "FlashDrop-PC".to_string()
}

pub fn detect_local_ipv4s() -> Vec<Ipv4Addr> {
    let mut ordered = Vec::new();
    let mut seen = BTreeSet::new();

    // 1. Primary default-route interface IP via non-sending UDP connect
    for target in ["8.8.8.8:80", "1.1.1.1:80", "192.168.1.1:80", "10.0.0.1:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(std::net::SocketAddr::V4(addr)) = sock.local_addr() {
                    let ip = *addr.ip();
                    if is_usable_lan_ip(ip) && seen.insert(ip) {
                        ordered.push(ip);
                    }
                }
            }
        }
    }

    // 2. Enumerate remaining adapters cleanly on Windows (e.g. hotspot/multi-NIC)
    #[cfg(windows)]
    {
        if let Ok(output) = Command::new("ipconfig").output() {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                if line.contains("IPv4") {
                    if let Some((_, rhs)) = line.rsplit_once(':') {
                        let candidate = rhs
                            .trim()
                            .trim_end_matches("(Preferred)")
                            .trim();
                        if let Ok(ip) = candidate.parse::<Ipv4Addr>() {
                            if is_usable_lan_ip(ip) && seen.insert(ip) {
                                ordered.push(ip);
                            }
                        }
                    }
                }
            }
        }
    }

    if ordered.is_empty() {
        ordered.push(Ipv4Addr::new(127, 0, 0, 1));
    }
    ordered
}

fn is_usable_lan_ip(ip: Ipv4Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip.is_link_local() {
        return false;
    }
    true
}
