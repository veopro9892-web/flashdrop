use crate::netinfo::detect_local_ipv4s;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::thread;
use std::time::Duration;

const MDNS_IP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;
const SERVICE_TYPE: &str = "_flashdrop._tcp.local.";
const SERVICE_ENUM: &str = "_services._dns-sd._udp.local.";

pub fn start_mdns_responder(pc_name: String, http_port: u16, tcp_port: u16) {
    thread::spawn(move || {
        let socket = match bind_mdns_socket() {
            Ok(s) => s,
            Err(err) => {
                eprintln!("[mDNS] Could not bind port 5353 ({err}); LAN probe and QR discovery remain active.");
                return;
            }
        };

        let _ = socket.set_read_timeout(Some(Duration::from_secs(1)));

        let lan_ips = detect_local_ipv4s();
        for ip in &lan_ips {
            let _ = socket.join_multicast_v4(&MDNS_IP, ip);
        }
        let _ = socket.join_multicast_v4(&MDNS_IP, &Ipv4Addr::UNSPECIFIED);

        let clean_instance = sanitize_mdns_label(&pc_name);
        let host_fqdn = format!("{clean_instance}.local.");
        let service_fqdn = format!("{clean_instance}.{SERVICE_TYPE}");

        // Send initial announcements out on each LAN interface
        announce_all(&lan_ips, &clean_instance, &service_fqdn, &host_fqdn, http_port, tcp_port);

        let mut buf = [0u8; 2048];
        let mut ticks = 0u64;

        loop {
            match socket.recv_from(&mut buf) {
                Ok((len, _src)) => {
                    if packet_mentions_flashdrop(&buf[..len], &service_fqdn, &host_fqdn) {
                        let ips = detect_local_ipv4s();
                        if let Some(&primary_ip) = ips.first() {
                            let resp = build_mdns_response(
                                &clean_instance,
                                &service_fqdn,
                                &host_fqdn,
                                primary_ip,
                                http_port,
                                tcp_port,
                                false,
                            );
                            let dest = SocketAddrV4::new(MDNS_IP, MDNS_PORT);
                            let _ = socket.send_to(&resp, dest);
                            for &ip in &ips {
                                if let Ok(sender) = UdpSocket::bind(SocketAddrV4::new(ip, 0)) {
                                    let _ = sender.send_to(&resp, dest);
                                }
                            }
                        }
                    }
                }
                Err(_) => {
                    ticks += 1;
                    if ticks % 20 == 0 {
                        let ips = detect_local_ipv4s();
                        announce_all(
                            &ips,
                            &clean_instance,
                            &service_fqdn,
                            &host_fqdn,
                            http_port,
                            tcp_port,
                        );
                    }
                }
            }
        }
    });
}

fn announce_all(
    ips: &[Ipv4Addr],
    instance: &str,
    service_fqdn: &str,
    host_fqdn: &str,
    http_port: u16,
    tcp_port: u16,
) {
    let dest = SocketAddrV4::new(MDNS_IP, MDNS_PORT);
    for &ip in ips {
        let resp = build_mdns_response(
            instance,
            service_fqdn,
            host_fqdn,
            ip,
            http_port,
            tcp_port,
            true,
        );
        if let Ok(sender) = UdpSocket::bind(SocketAddrV4::new(ip, 0)) {
            let _ = sender.send_to(&resp, dest);
        }
    }
}

fn bind_mdns_socket() -> io::Result<UdpSocket> {
    #[cfg(windows)]
    {
        use std::os::windows::io::FromRawSocket;

        // Ensure Winsock is initialized by std
        let _init = UdpSocket::bind("0.0.0.0:0")?;

        #[repr(C)]
        struct SockAddrIn {
            sin_family: u16,
            sin_port: u16,
            sin_addr: u32,
            sin_zero: [u8; 8],
        }

        const AF_INET: i32 = 2;
        const SOCK_DGRAM: i32 = 2;
        const IPPROTO_UDP: i32 = 17;
        const SOL_SOCKET: i32 = 0xffff;
        const SO_REUSEADDR: i32 = 0x0004;
        const INVALID_SOCKET: usize = usize::MAX;

        #[link(name = "ws2_32")]
        extern "system" {
            fn socket(af: i32, kind: i32, proto: i32) -> usize;
            fn setsockopt(s: usize, level: i32, optname: i32, optval: *const i32, optlen: i32) -> i32;
            fn bind(s: usize, name: *const SockAddrIn, namelen: i32) -> i32;
            fn closesocket(s: usize) -> i32;
        }

        unsafe {
            let raw = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
            if raw == INVALID_SOCKET {
                return Err(io::Error::last_os_error());
            }
            let reuse: i32 = 1;
            if setsockopt(raw, SOL_SOCKET, SO_REUSEADDR, &reuse, std::mem::size_of::<i32>() as i32) != 0 {
                let err = io::Error::last_os_error();
                closesocket(raw);
                return Err(err);
            }
            let addr = SockAddrIn {
                sin_family: AF_INET as u16,
                sin_port: MDNS_PORT.to_be(),
                sin_addr: 0,
                sin_zero: [0; 8],
            };
            if bind(raw, &addr, std::mem::size_of::<SockAddrIn>() as i32) != 0 {
                let err = io::Error::last_os_error();
                closesocket(raw);
                return Err(err);
            }
            Ok(UdpSocket::from_raw_socket(raw as u64))
        }
    }

    #[cfg(not(windows))]
    {
        UdpSocket::bind(("0.0.0.0", MDNS_PORT))
    }
}

pub fn sanitize_mdns_label(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == ' ' {
                c
            } else {
                '-'
            }
        })
        .collect();
    out = out.trim().trim_matches('-').to_string();
    if out.is_empty() {
        "FlashDrop-PC".to_string()
    } else if out.len() > 48 {
        out.chars().take(48).collect()
    } else {
        out
    }
}

pub fn packet_mentions_flashdrop(pkt: &[u8], service_fqdn: &str, host_fqdn: &str) -> bool {
    if pkt.len() < 12 {
        return false;
    }
    // Only respond to queries (QR bit == 0)
    if (pkt[2] & 0x80) != 0 {
        return false;
    }
    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
    let mut offset = 12;
    for _ in 0..qdcount {
        if let Some((qname, next)) = read_dns_name(pkt, offset) {
            if next + 4 > pkt.len() {
                break;
            }
            let lower = qname.to_ascii_lowercase();
            if lower == SERVICE_TYPE
                || lower == SERVICE_ENUM
                || lower == service_fqdn.to_ascii_lowercase()
                || lower == host_fqdn.to_ascii_lowercase()
            {
                return true;
            }
            offset = next + 4;
        } else {
            break;
        }
    }
    false
}

fn read_dns_name(pkt: &[u8], mut offset: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut end_offset = None;
    let mut jumps = 0;

    loop {
        if offset >= pkt.len() || jumps > 16 {
            return None;
        }
        let len = pkt[offset];
        if len == 0 {
            let final_pos = end_offset.unwrap_or(offset + 1);
            return Some((format!("{}.", labels.join(".")), final_pos));
        }
        if (len & 0xC0) == 0xC0 {
            if offset + 1 >= pkt.len() {
                return None;
            }
            let ptr = (((len & 0x3F) as usize) << 8) | (pkt[offset + 1] as usize);
            if end_offset.is_none() {
                end_offset = Some(offset + 2);
            }
            offset = ptr;
            jumps += 1;
            continue;
        }
        let l = len as usize;
        if offset + 1 + l > pkt.len() {
            return None;
        }
        let part = String::from_utf8_lossy(&pkt[offset + 1..offset + 1 + l]).to_string();
        labels.push(part);
        offset += 1 + l;
    }
}

pub fn build_mdns_response(
    instance_name: &str,
    service_fqdn: &str,
    host_fqdn: &str,
    ip: Ipv4Addr,
    http_port: u16,
    tcp_port: u16,
    include_enum_ptr: bool,
) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(512);

    let answer_count: u16 = if include_enum_ptr { 5 } else { 4 };
    // Header: ID=0, Flags=0x8400 (Response, Authoritative), QD=0, AN=answer_count, NS=0, AR=0
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0x8400u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&answer_count.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());

    if include_enum_ptr {
        let mut rdata = Vec::new();
        write_dns_name(&mut rdata, SERVICE_TYPE);
        write_rr(&mut pkt, SERVICE_ENUM, 12, 0x0001, 120, &rdata);
    }

    // 1. PTR _flashdrop._tcp.local. -> <Instance>._flashdrop._tcp.local.
    {
        let mut rdata = Vec::new();
        write_dns_name(&mut rdata, service_fqdn);
        write_rr(&mut pkt, SERVICE_TYPE, 12, 0x0001, 120, &rdata);
    }

    // 2. SRV <Instance>._flashdrop._tcp.local. -> port tcp_port, target <Host>.local.
    {
        let mut rdata = Vec::new();
        rdata.extend_from_slice(&0u16.to_be_bytes()); // priority
        rdata.extend_from_slice(&0u16.to_be_bytes()); // weight
        rdata.extend_from_slice(&tcp_port.to_be_bytes());
        write_dns_name(&mut rdata, host_fqdn);
        write_rr(&mut pkt, service_fqdn, 33, 0x8001, 120, &rdata);
    }

    // 3. TXT <Instance>._flashdrop._tcp.local.
    {
        let entries = [
            "proto=1".to_string(),
            format!("tcp={tcp_port}"),
            format!("http={http_port}"),
            format!("name={instance_name}"),
        ];
        let mut rdata = Vec::new();
        for entry in entries {
            let b = entry.as_bytes();
            let l = b.len().min(255);
            rdata.push(l as u8);
            rdata.extend_from_slice(&b[..l]);
        }
        write_rr(&mut pkt, service_fqdn, 16, 0x8001, 120, &rdata);
    }

    // 4. A <Host>.local. -> IPv4
    write_rr(&mut pkt, host_fqdn, 1, 0x8001, 120, &ip.octets());

    pkt
}

fn write_rr(out: &mut Vec<u8>, name: &str, rtype: u16, rclass: u16, ttl: u32, rdata: &[u8]) {
    write_dns_name(out, name);
    out.extend_from_slice(&rtype.to_be_bytes());
    out.extend_from_slice(&rclass.to_be_bytes());
    out.extend_from_slice(&ttl.to_be_bytes());
    out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
    out.extend_from_slice(rdata);
}

fn write_dns_name(out: &mut Vec<u8>, fqdn: &str) {
    for label in fqdn.trim_end_matches('.').split('.') {
        if label.is_empty() {
            continue;
        }
        let bytes = label.as_bytes();
        let len = bytes.len().min(63);
        out.push(len as u8);
        out.extend_from_slice(&bytes[..len]);
    }
    out.push(0);
}
