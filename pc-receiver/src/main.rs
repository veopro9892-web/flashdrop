mod http_ui;
mod mdns;
mod netinfo;
mod protocol;
mod qr;
mod state;

#[cfg(test)]
mod tests;

use crate::netinfo::{detect_local_ipv4s, get_pc_name};
use crate::qr::encode_qr;
use crate::state::AppState;
use std::env;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

fn default_save_dir() -> PathBuf {
    if let Ok(home) = env::var("USERPROFILE").or_else(|_| env::var("HOME")) {
        return PathBuf::from(home).join("Downloads").join("FlashDrop");
    }
    PathBuf::from("FlashDrop_Received")
}

fn main() {
    let mut save_dir = default_save_dir();
    let mut tcp_port: u16 = 47891;
    let mut http_port: u16 = 47890;
    let mut open_browser = true;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dir" => {
                if let Some(v) = args.next() {
                    save_dir = PathBuf::from(v);
                }
            }
            "--tcp-port" => {
                if let Some(v) = args.next() {
                    if let Ok(p) = v.parse::<u16>() {
                        tcp_port = p;
                    }
                }
            }
            "--http-port" => {
                if let Some(v) = args.next() {
                    if let Ok(p) = v.parse::<u16>() {
                        http_port = p;
                    }
                }
            }
            "--no-browser" => open_browser = false,
            "--help" | "-h" => {
                println!("FlashDrop PC Receiver");
                println!("Usage: flashdrop-pc [--dir PATH] [--tcp-port 47891] [--http-port 47890] [--no-browser]");
                return;
            }
            _ => {}
        }
    }

    let pc_name = get_pc_name();
    let state = match AppState::new(pc_name.clone(), http_port, tcp_port, save_dir.clone()) {
        Ok(s) => Arc::new(s),
        Err(err) => {
            eprintln!("Failed to initialize save folder {}: {err}", save_dir.display());
            std::process::exit(1);
        }
    };

    if let Err(err) = protocol::start_tcp_server(Arc::clone(&state)) {
        eprintln!("Failed to bind FlashStream TCP port {tcp_port}: {err}");
        std::process::exit(1);
    }

    if let Err(err) = http_ui::start_http_server(Arc::clone(&state)) {
        eprintln!("Failed to bind Dashboard HTTP port {http_port}: {err}");
        std::process::exit(1);
    }

    mdns::start_mdns_responder(pc_name.clone(), http_port, tcp_port);

    let ips = detect_local_ipv4s();
    let primary_ip = ips[0];
    let pair_url = format!("http://{primary_ip}:{http_port}/?tcp={tcp_port}");

    println!("============================================================");
    println!("  FlashDrop PC Receiver is LIVE!");
    println!("  PC Name     : {pc_name}");
    println!("  Save Folder : {}", save_dir.display());
    println!("  FlashStream : TCP :{tcp_port} (4-lane parallel binary)");
    println!("  Dashboard   : http://127.0.0.1:{http_port}");
    for ip in &ips {
        println!("  Wi-Fi URL   : http://{ip}:{http_port}/");
    }
    println!("============================================================");
    if let Some(qr) = encode_qr(&pair_url) {
        println!("\nScan with iPhone Camera or FlashDrop iOS App:\n");
        println!("{}", qr.to_terminal_blocks());
    }
    println!("Press Ctrl+C to stop.");

    if open_browser {
        #[cfg(windows)]
        {
            let url = format!("http://127.0.0.1:{http_port}/");
            let _ = Command::new("cmd").args(["/C", "start", "", &url]).spawn();
        }
    }

    loop {
        thread::sleep(Duration::from_secs(3600));
    }
}
