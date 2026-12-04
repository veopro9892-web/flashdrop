use crate::state::{bytes_to_hex, sanitize_filename, AppState, ChunkSession};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub const MAGIC: &[u8; 4] = b"FLSH";
pub const PROTOCOL_VERSION: u8 = 1;

pub const OP_PING: u8 = 0x01;
pub const OP_STREAM_FILE: u8 = 0x03;
pub const OP_PREPARE_CHUNKED: u8 = 0x04;
pub const OP_UPLOAD_CHUNK: u8 = 0x05;
pub const OP_LIST_OUTGOING: u8 = 0x06;
pub const OP_PULL_FILE: u8 = 0x07;
pub const OP_ACK_OUTGOING: u8 = 0x08;

const STREAM_BUF_SIZE: usize = 512 * 1024;
const CHUNK_SLICE_SIZE: usize = 256 * 1024;
const MAX_FILENAME_BYTES: usize = 4096;
const MAX_CHUNKS: u32 = 1_000_000;
const MAX_SINGLE_CHUNK_BYTES: u32 = 64 * 1024 * 1024;

pub fn start_tcp_server(state: Arc<AppState>) -> io::Result<()> {
    let bind_addr = format!("0.0.0.0:{}", state.tcp_port);
    let listener = TcpListener::bind(&bind_addr)?;

    // Background janitor thread for stale incomplete chunked transfers
    let janitor_state = Arc::clone(&state);
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(60));
        janitor_state.prune_stale_chunk_sessions(Duration::from_secs(600));
    });

    thread::spawn(move || {
        for incoming in listener.incoming() {
            match incoming {
                Ok(stream) => {
                    let client_state = Arc::clone(&state);
                    thread::spawn(move || {
                        if let Err(err) = handle_client(stream, client_state) {
                            if !matches!(
                                err.kind(),
                                ErrorKind::UnexpectedEof
                                    | ErrorKind::ConnectionReset
                                    | ErrorKind::ConnectionAborted
                                    | ErrorKind::BrokenPipe
                            ) {
                                eprintln!("[FlashStream] Client error: {err}");
                            }
                        }
                    });
                }
                Err(err) => {
                    eprintln!("[FlashStream] Accept error: {err}");
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    });

    Ok(())
}

pub fn handle_client(stream: TcpStream, state: Arc<AppState>) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    handle_client_io(stream, state)
}

pub fn handle_client_io<S: Read + Write>(mut stream: S, state: Arc<AppState>) -> io::Result<()> {

    loop {
        let mut header = [0u8; 6];
        match stream.read_exact(&mut header) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::UnexpectedEof => return Ok(()),
            Err(err) => return Err(err),
        }

        if &header[0..4] != MAGIC || header[4] != PROTOCOL_VERSION {
            let _ = send_error(&mut stream, "Invalid FlashStream header or version");
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "Invalid FlashStream header",
            ));
        }

        match header[5] {
            OP_PING => handle_ping(&mut stream, &state)?,
            OP_STREAM_FILE => handle_stream_file(&mut stream, &state)?,
            OP_PREPARE_CHUNKED => handle_prepare_chunked(&mut stream, &state)?,
            OP_UPLOAD_CHUNK => handle_upload_chunk(&mut stream, &state)?,
            OP_LIST_OUTGOING => handle_list_outgoing(&mut stream, &state)?,
            OP_PULL_FILE => handle_pull_file(&mut stream, &state)?,
            OP_ACK_OUTGOING => handle_ack_outgoing(&mut stream, &state)?,
            unknown => {
                let msg = format!("Unknown opcode: 0x{unknown:02x}");
                let _ = send_error(&mut stream, &msg);
                return Err(io::Error::new(ErrorKind::InvalidData, msg));
            }
        }
    }
}

fn handle_ping<S: Write>(stream: &mut S, state: &AppState) -> io::Result<()> {
    let name_bytes = state.pc_name.as_bytes();
    let name_len = name_bytes.len().min(u16::MAX as usize) as u16;
    let mut resp = Vec::with_capacity(11 + name_len as usize);
    resp.extend_from_slice(MAGIC);
    resp.push(PROTOCOL_VERSION);
    resp.extend_from_slice(&name_len.to_be_bytes());
    resp.extend_from_slice(&name_bytes[..name_len as usize]);
    resp.extend_from_slice(&state.http_port.to_be_bytes());
    resp.extend_from_slice(&state.tcp_port.to_be_bytes());
    stream.write_all(&resp)?;
    stream.flush()
}

fn handle_stream_file<S: Read + Write>(stream: &mut S, state: &AppState) -> io::Result<()> {
    let transfer_id = read_u8_16(stream)?;
    let raw_name = read_len_prefixed_utf8(stream, MAX_FILENAME_BYTES)?;
    let file_size = read_u64_be(stream)?;
    let safe_name = sanitize_filename(&raw_name);
    let started_at = Instant::now();

    state.start_active_transfer(transfer_id, safe_name.clone(), file_size);

    let temp_dir = state.current_save_dir();
    fs::create_dir_all(&temp_dir)?;
    let temp_path = temp_dir.join(format!(
        ".flashdrop_part_{}_{}",
        bytes_to_hex(&transfer_id),
        safe_name
    ));

    let write_result = (|| -> io::Result<()> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp_path)?;
        let mut writer = BufWriter::with_capacity(STREAM_BUF_SIZE, file);
        let mut buf = vec![0u8; STREAM_BUF_SIZE];
        let mut remaining = file_size;

        while remaining > 0 {
            let to_read = (remaining as usize).min(buf.len());
            let n = stream.read(&mut buf[..to_read])?;
            if n == 0 {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "Client disconnected mid-stream",
                ));
            }
            writer.write_all(&buf[..n])?;
            remaining -= n as u64;
            state.record_bytes(Some(transfer_id), n as u64);
        }
        writer.flush()?;
        let inner_file = writer.into_inner().map_err(|e| e.into_error())?;
        drop(inner_file);
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp_path);
        state.cancel_active_transfer(&transfer_id);
        return Err(err);
    }

    let final_path = match state.finalize_temp_file(&temp_path, &safe_name) {
        Ok(p) => p,
        Err(err) => {
            let _ = fs::remove_file(&temp_path);
            state.cancel_active_transfer(&transfer_id);
            let _ = send_error(stream, &format!("Save failed: {err}"));
            return Err(err);
        }
    };

    state.complete_transfer(&transfer_id, &final_path, file_size, started_at);

    let saved_name = final_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&safe_name);
    let saved_bytes = saved_name.as_bytes();
    let saved_len = saved_bytes.len().min(u16::MAX as usize) as u16;
    let mut ack = Vec::with_capacity(3 + saved_len as usize);
    ack.push(0x00);
    ack.extend_from_slice(&saved_len.to_be_bytes());
    ack.extend_from_slice(&saved_bytes[..saved_len as usize]);
    stream.write_all(&ack)?;
    stream.flush()
}

fn handle_prepare_chunked<S: Read + Write>(stream: &mut S, state: &AppState) -> io::Result<()> {
    let transfer_id = read_u8_16(stream)?;
    let raw_name = read_len_prefixed_utf8(stream, MAX_FILENAME_BYTES)?;
    let file_size = read_u64_be(stream)?;
    let total_chunks = read_u32_be(stream)?;

    if total_chunks == 0 || total_chunks > MAX_CHUNKS {
        let msg = format!("Invalid total_chunks: {total_chunks}");
        let _ = send_error(stream, &msg);
        return Err(io::Error::new(ErrorKind::InvalidInput, msg));
    }

    let safe_name = sanitize_filename(&raw_name);
    let temp_dir = state.current_save_dir();
    fs::create_dir_all(&temp_dir)?;
    let id_hex = bytes_to_hex(&transfer_id);
    let temp_path = temp_dir.join(format!(".flashdrop_part_{id_hex}_{safe_name}"));

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&temp_path)?;
    file.set_len(file_size)?;

    let session = Arc::new(ChunkSession {
        safe_name: safe_name.clone(),
        temp_path,
        total_bytes: file_size,
        total_chunks,
        received_bytes: AtomicU64::new(0),
        completed_chunks: Mutex::new(vec![false; total_chunks as usize]),
        completed_count: AtomicU64::new(0),
        started_at: Instant::now(),
        last_activity: Mutex::new(Instant::now()),
        file: Mutex::new(Some(file)),
        finalized: Mutex::new(false),
    });

    {
        let mut sessions = state.chunk_sessions.lock().unwrap();
        sessions.insert(transfer_id, session);
    }
    state.start_active_transfer(transfer_id, safe_name, file_size);

    stream.write_all(&[0x00])?;
    stream.flush()
}

fn handle_upload_chunk<S: Read + Write>(stream: &mut S, state: &AppState) -> io::Result<()> {
    let transfer_id = read_u8_16(stream)?;
    let chunk_index = read_u32_be(stream)?;
    let offset = read_u64_be(stream)?;
    let chunk_len = read_u32_be(stream)?;

    if chunk_len > MAX_SINGLE_CHUNK_BYTES {
        let msg = format!("Chunk exceeds maximum size ({chunk_len} bytes)");
        let _ = send_error(stream, &msg);
        return Err(io::Error::new(ErrorKind::InvalidInput, msg));
    }

    let session = {
        let sessions = state.chunk_sessions.lock().unwrap();
        sessions.get(&transfer_id).cloned()
    };

    let Some(session) = session else {
        let _ = send_error(stream, "Unknown chunk transfer session");
        return Err(io::Error::new(
            ErrorKind::NotFound,
            "Unknown chunk transfer session",
        ));
    };

    if chunk_index >= session.total_chunks {
        let _ = send_error(stream, "Chunk index out of range");
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Chunk index out of range",
        ));
    }

    let end_offset = offset.checked_add(chunk_len as u64);
    if end_offset.is_none() || end_offset.unwrap() > session.total_bytes {
        let _ = send_error(stream, "Chunk offset + length exceeds total file size");
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Chunk bounds exceed file size",
        ));
    }

    *session.last_activity.lock().unwrap() = Instant::now();

    // Clone OS file handle once per chunk so 4 TCP threads write disjoint offsets concurrently
    let file_handle = {
        let guard = session.file.lock().unwrap();
        match guard.as_ref() {
            Some(f) => f.try_clone()?,
            None => {
                let _ = send_error(stream, "Session file already closed");
                return Err(io::Error::new(
                    ErrorKind::BrokenPipe,
                    "Session file already closed",
                ));
            }
        }
    };

    let mut buf = vec![0u8; CHUNK_SLICE_SIZE];
    let mut remaining = chunk_len as usize;
    let mut write_pos = offset;

    while remaining > 0 {
        let to_read = remaining.min(buf.len());
        let n = stream.read(&mut buf[..to_read])?;
        if n == 0 {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "Client disconnected mid-chunk",
            ));
        }
        write_all_at(&file_handle, &buf[..n], write_pos)?;
        write_pos += n as u64;
        remaining -= n;
        session.received_bytes.fetch_add(n as u64, Ordering::Relaxed);
        state.record_bytes(Some(transfer_id), n as u64);
    }
    drop(file_handle);

    let newly_completed = {
        let mut flags = session.completed_chunks.lock().unwrap();
        let idx = chunk_index as usize;
        if !flags[idx] {
            flags[idx] = true;
            session.completed_count.fetch_add(1, Ordering::SeqCst) + 1
        } else {
            session.completed_count.load(Ordering::SeqCst)
        }
    };

    let mut is_finished: u8 = 0;
    if newly_completed >= session.total_chunks as u64 {
        let mut fin_guard = session.finalized.lock().unwrap();
        if !*fin_guard {
            *fin_guard = true;
            {
                let mut f_guard = session.file.lock().unwrap();
                if let Some(f) = f_guard.take() {
                    let _ = f.sync_data();
                    drop(f);
                }
            }
            {
                let mut sessions = state.chunk_sessions.lock().unwrap();
                sessions.remove(&transfer_id);
            }
            let final_path = state.finalize_temp_file(&session.temp_path, &session.safe_name)?;
            state.complete_transfer(
                &transfer_id,
                &final_path,
                session.total_bytes,
                session.started_at,
            );
            is_finished = 1;
        }
    }

    stream.write_all(&[0x00, is_finished])?;
    stream.flush()
}

fn handle_list_outgoing<S: Write>(stream: &mut S, state: &AppState) -> io::Result<()> {
    let pending = state.pending_outgoing_items();
    let count = pending.len().min(u16::MAX as usize);
    let mut resp = Vec::with_capacity(3 + count * 64);
    resp.push(0x00);
    resp.extend_from_slice(&(count as u16).to_be_bytes());
    for item in pending.into_iter().take(count) {
        let name_bytes = item.file_name.as_bytes();
        let name_len = name_bytes.len().min(u16::MAX as usize) as u16;
        resp.extend_from_slice(&item.id);
        resp.extend_from_slice(&name_len.to_be_bytes());
        resp.extend_from_slice(&name_bytes[..name_len as usize]);
        resp.extend_from_slice(&item.size_bytes.to_be_bytes());
    }
    stream.write_all(&resp)?;
    stream.flush()
}

fn handle_pull_file<S: Read + Write>(stream: &mut S, state: &AppState) -> io::Result<()> {
    let item_id = read_u8_16(stream)?;
    let offset = read_u64_be(stream)?;
    let requested_len = read_u64_be(stream)?;

    let Some(item) = state.get_outgoing_by_id(&item_id) else {
        return send_error(stream, "Outgoing file no longer queued");
    };

    let mut file = match File::open(&item.file_path) {
        Ok(f) => f,
        Err(err) => return send_error(stream, &format!("Cannot open file: {err}")),
    };

    let total_len = file.metadata()?.len();
    if offset > total_len {
        return send_error(stream, "Pull offset exceeds file size");
    }
    let available = total_len - offset;
    let actual_len = if requested_len == 0 {
        available
    } else {
        requested_len.min(available)
    };

    file.seek(SeekFrom::Start(offset))?;

    let mut hdr = Vec::with_capacity(9);
    hdr.push(0x00);
    hdr.extend_from_slice(&actual_len.to_be_bytes());
    stream.write_all(&hdr)?;

    let mut remaining = actual_len;
    let mut buf = vec![0u8; STREAM_BUF_SIZE];
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        let n = file.read(&mut buf[..to_read])?;
        if n == 0 {
            break;
        }
        stream.write_all(&buf[..n])?;
        remaining -= n as u64;
        state.record_bytes(None, n as u64);
    }
    stream.flush()
}

fn handle_ack_outgoing<S: Read + Write>(stream: &mut S, state: &AppState) -> io::Result<()> {
    let item_id = read_u8_16(stream)?;
    state.ack_outgoing_item(&item_id);
    stream.write_all(&[0x00])?;
    stream.flush()
}

#[cfg(windows)]
fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let written = file.seek_write(buf, offset)?;
        if written == 0 {
            return Err(io::Error::new(
                ErrorKind::WriteZero,
                "Failed to write chunk bytes",
            ));
        }
        buf = &buf[written..];
        offset += written as u64;
    }
    Ok(())
}

#[cfg(unix)]
fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    while !buf.is_empty() {
        let written = file.write_at(buf, offset)?;
        if written == 0 {
            return Err(io::Error::new(
                ErrorKind::WriteZero,
                "Failed to write chunk bytes",
            ));
        }
        buf = &buf[written..];
        offset += written as u64;
    }
    Ok(())
}

fn send_error<S: Write>(stream: &mut S, msg: &str) -> io::Result<()> {
    let bytes = msg.as_bytes();
    let len = bytes.len().min(u16::MAX as usize) as u16;
    let mut packet = Vec::with_capacity(3 + len as usize);
    packet.push(0x01);
    packet.extend_from_slice(&len.to_be_bytes());
    packet.extend_from_slice(&bytes[..len as usize]);
    stream.write_all(&packet)?;
    stream.flush()
}

fn read_u8_16<S: Read>(stream: &mut S) -> io::Result<[u8; 16]> {
    let mut buf = [0u8; 16];
    stream.read_exact(&mut buf)?;
    Ok(buf)
}

fn read_u16_be<S: Read>(stream: &mut S) -> io::Result<u16> {
    let mut buf = [0u8; 2];
    stream.read_exact(&mut buf)?;
    Ok(u16::from_be_bytes(buf))
}

fn read_u32_be<S: Read>(stream: &mut S) -> io::Result<u32> {
    let mut buf = [0u8; 4];
    stream.read_exact(&mut buf)?;
    Ok(u32::from_be_bytes(buf))
}

fn read_u64_be<S: Read>(stream: &mut S) -> io::Result<u64> {
    let mut buf = [0u8; 8];
    stream.read_exact(&mut buf)?;
    Ok(u64::from_be_bytes(buf))
}

fn read_len_prefixed_utf8<S: Read>(stream: &mut S, max_len: usize) -> io::Result<String> {
    let len = read_u16_be(stream)? as usize;
    if len > max_len {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "String field exceeds maximum allowed length",
        ));
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf)?;
    String::from_utf8(buf)
        .map_err(|_| io::Error::new(ErrorKind::InvalidData, "Invalid UTF-8 string"))
}
