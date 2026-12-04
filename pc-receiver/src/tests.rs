use crate::http_ui::{handle_http_io, percent_decode};
use crate::mdns::{build_mdns_response, packet_mentions_flashdrop, sanitize_mdns_label};
use crate::protocol::{
    handle_client_io, MAGIC, OP_ACK_OUTGOING, OP_LIST_OUTGOING, OP_PING, OP_PREPARE_CHUNKED,
    OP_PULL_FILE, OP_STREAM_FILE, OP_UPLOAD_CHUNK, PROTOCOL_VERSION,
};
use crate::qr::{encode_qr, format_bits_ecc_l};
use crate::state::{sanitize_filename, AppState};
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

struct PipeEnd {
    rx: Arc<(Mutex<PipeBuf>, Condvar)>,
    tx: Arc<(Mutex<PipeBuf>, Condvar)>,
}

struct PipeBuf {
    data: VecDeque<u8>,
    closed: bool,
}

fn pipe_pair() -> (PipeEnd, PipeEnd) {
    let a = Arc::new((
        Mutex::new(PipeBuf {
            data: VecDeque::new(),
            closed: false,
        }),
        Condvar::new(),
    ));
    let b = Arc::new((
        Mutex::new(PipeBuf {
            data: VecDeque::new(),
            closed: false,
        }),
        Condvar::new(),
    ));
    (
        PipeEnd {
            rx: Arc::clone(&a),
            tx: Arc::clone(&b),
        },
        PipeEnd { rx: b, tx: a },
    )
}

impl Drop for PipeEnd {
    fn drop(&mut self) {
        let (lock, cv) = &*self.tx;
        let mut g = lock.lock().unwrap();
        g.closed = true;
        cv.notify_all();
    }
}

impl Read for PipeEnd {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let (lock, cv) = &*self.rx;
        let mut g = lock.lock().unwrap();
        while g.data.is_empty() && !g.closed {
            g = cv.wait(g).unwrap();
        }
        if g.data.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min(g.data.len());
        for slot in buf.iter_mut().take(n) {
            *slot = g.data.pop_front().unwrap();
        }
        Ok(n)
    }
}

impl Write for PipeEnd {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let (lock, cv) = &*self.tx;
        let mut g = lock.lock().unwrap();
        g.data.extend(buf);
        cv.notify_all();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn temp_test_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("flashdrop_test_{tag}_{nanos}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn test_sanitize_filename_security() {
    assert_eq!(sanitize_filename("../../Windows/System32/evil.exe"), "evil.exe");
    assert_eq!(sanitize_filename("C:\\Users\\a\\b\\photo.jpg"), "photo.jpg");
    assert_eq!(sanitize_filename("CON.txt"), "_CON.txt");
    assert_eq!(sanitize_filename("a<b>c:d|e?f*.pdf"), "a_b_c_d_e_f_.pdf");
    assert_eq!(sanitize_filename("..."), "unnamed_file");
    assert_eq!(sanitize_filename(".."), "unnamed_file");
    assert_eq!(sanitize_filename("  hello world.mov . "), "hello world.mov");
}

#[test]
fn test_percent_decode() {
    assert_eq!(
        percent_decode("My%20Vacation%20Photo%231.jpg"),
        "My Vacation Photo#1.jpg"
    );
    assert_eq!(percent_decode("caf%C3%A9.pdf"), "café.pdf");
}

#[test]
fn test_qr_format_bits_and_matrix() {
    assert_eq!(format_bits_ecc_l(0), 0x77C4);
    let qr = encode_qr("http://192.168.1.42:47890/?tcp=47891").expect("QR should encode");
    assert_eq!(qr.size, 29);
    for i in 0..7 {
        assert!(qr.get(i, 0));
        assert!(qr.get(0, i));
        assert!(qr.get(i, 6));
        assert!(qr.get(6, i));
    }
    assert!(qr.get(8, 21));
    let svg = qr.to_svg(200);
    assert!(svg.contains("<svg") && svg.contains("</svg>"));
}

#[test]
fn test_mdns_response_and_query_match() {
    let pkt = build_mdns_response(
        "MyPC",
        "MyPC._flashdrop._tcp.local.",
        "MyPC.local.",
        Ipv4Addr::new(192, 168, 1, 50),
        47890,
        47891,
        true,
    );
    assert!(pkt.len() > 60 && pkt.len() < 512);
    let mut query = vec![
        0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    for label in ["_flashdrop", "_tcp", "local"] {
        query.push(label.len() as u8);
        query.extend_from_slice(label.as_bytes());
    }
    query.push(0);
    query.extend_from_slice(&12u16.to_be_bytes());
    query.extend_from_slice(&1u16.to_be_bytes());
    assert!(packet_mentions_flashdrop(
        &query,
        "MyPC._flashdrop._tcp.local.",
        "MyPC.local."
    ));
    assert_eq!(sanitize_mdns_label("My_PC!@"), "My-PC");
}

#[test]
fn test_flashstream_ping_and_pipelined_stream() {
    let dir = temp_test_dir("stream");
    let state = Arc::new(AppState::new("TEST-PC".into(), 47890, 47891, dir.clone()).unwrap());
    let (mut client, server) = pipe_pair();

    let server_state = Arc::clone(&state);
    let server_thread = thread::spawn(move || handle_client_io(server, server_state));

    // 1. Send PING
    let mut ping = Vec::new();
    ping.extend_from_slice(MAGIC);
    ping.push(PROTOCOL_VERSION);
    ping.push(OP_PING);
    client.write_all(&ping).unwrap();

    let mut resp_head = [0u8; 7];
    client.read_exact(&mut resp_head).unwrap();
    assert_eq!(&resp_head[0..4], MAGIC);
    let name_len = u16::from_be_bytes([resp_head[5], resp_head[6]]) as usize;
    let mut rest = vec![0u8; name_len + 4];
    client.read_exact(&mut rest).unwrap();
    assert_eq!(&rest[..name_len], b"TEST-PC");

    // 2. Send two pipelined files (including duplicate filename collision test)
    for (idx, payload) in [b"hello world".as_slice(), b"second file bytes!".as_slice()]
        .into_iter()
        .enumerate()
    {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(MAGIC);
        pkt.push(PROTOCOL_VERSION);
        pkt.push(OP_STREAM_FILE);
        pkt.extend_from_slice(&[idx as u8 + 1; 16]);
        let name = b"photo.jpg";
        pkt.extend_from_slice(&(name.len() as u16).to_be_bytes());
        pkt.extend_from_slice(name);
        pkt.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        pkt.extend_from_slice(payload);
        client.write_all(&pkt).unwrap();

        let mut ack = [0u8; 3];
        client.read_exact(&mut ack).unwrap();
        assert_eq!(ack[0], 0);
        let saved_len = u16::from_be_bytes([ack[1], ack[2]]) as usize;
        let mut saved_name = vec![0u8; saved_len];
        client.read_exact(&mut saved_name).unwrap();
    }

    drop(client);
    server_thread.join().unwrap().unwrap();

    assert_eq!(fs::read(dir.join("photo.jpg")).unwrap(), b"hello world");
    assert_eq!(
        fs::read(dir.join("photo (1).jpg")).unwrap(),
        b"second file bytes!"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_flashstream_parallel_chunked_striping() {
    let dir = temp_test_dir("chunked");
    let state = Arc::new(AppState::new("TEST-PC".into(), 47890, 47891, dir.clone()).unwrap());

    let total_size = 1_500_000usize;
    let payload: Vec<u8> = (0..total_size).map(|i| ((i * 31 + 7) & 0xFF) as u8).collect();
    let chunk_size = 400_000usize;
    let total_chunks = total_size.div_ceil(chunk_size) as u32;
    let transfer_id = [0xABu8; 16];

    // Prepare session
    {
        let (mut ctrl, server) = pipe_pair();
        let s = Arc::clone(&state);
        let h = thread::spawn(move || handle_client_io(server, s));

        let mut pkt = Vec::new();
        pkt.extend_from_slice(MAGIC);
        pkt.push(PROTOCOL_VERSION);
        pkt.push(OP_PREPARE_CHUNKED);
        pkt.extend_from_slice(&transfer_id);
        let name = b"4k_clip.mov";
        pkt.extend_from_slice(&(name.len() as u16).to_be_bytes());
        pkt.extend_from_slice(name);
        pkt.extend_from_slice(&(total_size as u64).to_be_bytes());
        pkt.extend_from_slice(&total_chunks.to_be_bytes());
        ctrl.write_all(&pkt).unwrap();
        let mut ack = [0u8; 1];
        ctrl.read_exact(&mut ack).unwrap();
        assert_eq!(ack[0], 0);
        drop(ctrl);
        h.join().unwrap().unwrap();
    }

    // Upload chunks concurrently across 4 parallel worker pairs (in reverse order)
    let payload_arc = Arc::new(payload);
    let mut handles = Vec::new();
    for idx in (0..total_chunks).rev() {
        let p = Arc::clone(&payload_arc);
        let s = Arc::clone(&state);
        handles.push(thread::spawn(move || {
            let (mut conn, server) = pipe_pair();
            let srv = thread::spawn(move || handle_client_io(server, s));

            let start = idx as usize * chunk_size;
            let end = (start + chunk_size).min(p.len());
            let slice = &p[start..end];
            let mut hdr = Vec::new();
            hdr.extend_from_slice(MAGIC);
            hdr.push(PROTOCOL_VERSION);
            hdr.push(OP_UPLOAD_CHUNK);
            hdr.extend_from_slice(&transfer_id);
            hdr.extend_from_slice(&idx.to_be_bytes());
            hdr.extend_from_slice(&(start as u64).to_be_bytes());
            hdr.extend_from_slice(&(slice.len() as u32).to_be_bytes());
            conn.write_all(&hdr).unwrap();
            conn.write_all(slice).unwrap();
            let mut ack = [0u8; 2];
            conn.read_exact(&mut ack).unwrap();
            assert_eq!(ack[0], 0);
            drop(conn);
            srv.join().unwrap().unwrap();
            ack[1]
        }));
    }

    let mut finished_count = 0u32;
    for h in handles {
        if h.join().unwrap() == 1 {
            finished_count += 1;
        }
    }
    assert_eq!(finished_count, 1);
    assert_eq!(fs::read(dir.join("4k_clip.mov")).unwrap(), *payload_arc);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_http_upload_and_localhost_guard() {
    let dir = temp_test_dir("http");
    let state = Arc::new(AppState::new("TEST-PC".into(), 47890, 47891, dir.clone()).unwrap());
    let lan_peer = Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 88)), 55555));

    // 1. Remote LAN PUT /api/upload
    {
        let (mut client, server) = pipe_pair();
        let s = Arc::clone(&state);
        let h = thread::spawn(move || handle_http_io(server, s, lan_peer));
        let body = b"%PDF-1.7 sample pdf payload";
        let req = format!(
            "PUT /api/upload HTTP/1.1\r\nHost: 192.168.1.10:47890\r\nX-File-Name: contract%20final.pdf\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        client.write_all(req.as_bytes()).unwrap();
        client.write_all(body).unwrap();
        let mut resp = String::new();
        client.read_to_string(&mut resp).unwrap();
        h.join().unwrap().unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"));
        assert!(resp.contains("contract final.pdf"));
        assert_eq!(fs::read(dir.join("contract final.pdf")).unwrap(), body);
    }

    // 2. Remote LAN client MUST be blocked from /api/open-folder
    {
        let (mut client, server) = pipe_pair();
        let s = Arc::clone(&state);
        let h = thread::spawn(move || handle_http_io(server, s, lan_peer));
        client
            .write_all(b"POST /api/open-folder HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        client.read_to_string(&mut resp).unwrap();
        h.join().unwrap().unwrap();
        assert!(resp.starts_with("HTTP/1.1 403 Forbidden"));
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_two_way_pc_to_iphone_pull_and_ack() {
    let dir = temp_test_dir("twoway");
    let state = Arc::new(AppState::new("TEST-PC".into(), 47890, 47891, dir.clone()).unwrap());
    let sample_path = dir.join("send_me.bin");
    let payload: Vec<u8> = (0..100_000).map(|i| (i % 251) as u8).collect();
    fs::write(&sample_path, &payload).unwrap();

    let item = state.add_outgoing_item("send_me.bin", sample_path, payload.len() as u64, false);
    assert_eq!(state.pending_outgoing_items().len(), 1);

    let (mut client, server) = pipe_pair();
    let srv_state = Arc::clone(&state);
    let h = thread::spawn(move || handle_client_io(server, srv_state));

    // 1. List outgoing
    let mut list_req = Vec::new();
    list_req.extend_from_slice(MAGIC);
    list_req.push(PROTOCOL_VERSION);
    list_req.push(OP_LIST_OUTGOING);
    client.write_all(&list_req).unwrap();

    let mut head = [0u8; 3];
    client.read_exact(&mut head).unwrap();
    assert_eq!(head[0], 0);
    let count = u16::from_be_bytes([head[1], head[2]]);
    assert_eq!(count, 1);
    let mut id_buf = [0u8; 16];
    client.read_exact(&mut id_buf).unwrap();
    assert_eq!(id_buf, item.id);
    let mut nlen = [0u8; 2];
    client.read_exact(&mut nlen).unwrap();
    let name_len = u16::from_be_bytes(nlen) as usize;
    let mut name_buf = vec![0u8; name_len];
    client.read_exact(&mut name_buf).unwrap();
    assert_eq!(&name_buf, b"send_me.bin");
    let mut sbuf = [0u8; 8];
    client.read_exact(&mut sbuf).unwrap();
    assert_eq!(u64::from_be_bytes(sbuf), payload.len() as u64);

    // 2. Pull second half by offset & verify slice
    let half = 50_000u64;
    let mut pull_req = Vec::new();
    pull_req.extend_from_slice(MAGIC);
    pull_req.push(PROTOCOL_VERSION);
    pull_req.push(OP_PULL_FILE);
    pull_req.extend_from_slice(&item.id);
    pull_req.extend_from_slice(&half.to_be_bytes());
    pull_req.extend_from_slice(&0u64.to_be_bytes());
    client.write_all(&pull_req).unwrap();

    let mut pull_ack = [0u8; 9];
    client.read_exact(&mut pull_ack).unwrap();
    assert_eq!(pull_ack[0], 0);
    let actual_len = u64::from_be_bytes(pull_ack[1..9].try_into().unwrap()) as usize;
    assert_eq!(actual_len, 50_000);
    let mut pulled = vec![0u8; actual_len];
    client.read_exact(&mut pulled).unwrap();
    assert_eq!(pulled, &payload[50_000..]);

    // 3. Ack delivery
    let mut ack_req = Vec::new();
    ack_req.extend_from_slice(MAGIC);
    ack_req.push(PROTOCOL_VERSION);
    ack_req.push(OP_ACK_OUTGOING);
    ack_req.extend_from_slice(&item.id);
    client.write_all(&ack_req).unwrap();
    let mut ack_resp = [0u8; 1];
    client.read_exact(&mut ack_resp).unwrap();
    assert_eq!(ack_resp[0], 0);
    assert!(state.pending_outgoing_items().is_empty());

    drop(client);
    h.join().unwrap().unwrap();
    let _ = fs::remove_dir_all(&dir);
}
