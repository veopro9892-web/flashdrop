use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static NEXT_OUTGOING_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
pub struct ActiveTransfer {
    pub id_hex: String,
    pub file_name: String,
    pub total_bytes: u64,
    pub received_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct CompletedFile {
    pub file_name: String,
    pub size_bytes: u64,
    pub duration_ms: u64,
    pub speed_mbps: f64,
}

#[derive(Clone, Debug)]
pub struct OutgoingItem {
    pub id: [u8; 16],
    pub id_hex: String,
    pub file_name: String,
    pub file_path: PathBuf,
    pub size_bytes: u64,
    pub is_staged_temp: bool,
    pub delivered: bool,
}

pub struct ChunkSession {
    pub safe_name: String,
    pub temp_path: PathBuf,
    pub total_bytes: u64,
    pub total_chunks: u32,
    pub received_bytes: AtomicU64,
    pub completed_chunks: Mutex<Vec<bool>>,
    pub completed_count: AtomicU64,
    pub started_at: Instant,
    pub last_activity: Mutex<Instant>,
    pub file: Mutex<Option<File>>,
    pub finalized: Mutex<bool>,
}

pub struct AppState {
    pub pc_name: String,
    pub http_port: u16,
    pub tcp_port: u16,
    pub save_dir: RwLock<PathBuf>,
    pub total_bytes_received: AtomicU64,
    pub total_files_received: AtomicU64,
    pub peak_bytes_per_sec: AtomicU64,
    speed_window: Mutex<VecDeque<(Instant, u64)>>,
    pub active_transfers: Mutex<HashMap<[u8; 16], ActiveTransfer>>,
    pub recent_files: Mutex<VecDeque<CompletedFile>>,
    pub chunk_sessions: Mutex<HashMap<[u8; 16], Arc<ChunkSession>>>,
    pub outbox_dir: PathBuf,
    pub outgoing_items: Mutex<Vec<OutgoingItem>>,
    pub recent_sent: Mutex<VecDeque<CompletedFile>>,
    rename_lock: Mutex<()>,
}

impl AppState {
    pub fn new(pc_name: String, http_port: u16, tcp_port: u16, save_dir: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&save_dir)?;
        cleanup_stale_part_files(&save_dir);
        let outbox_dir = std::env::temp_dir().join("flashdrop_pc_outbox");
        fs::create_dir_all(&outbox_dir)?;
        cleanup_stale_part_files(&outbox_dir);
        Ok(Self {
            pc_name,
            http_port,
            tcp_port,
            save_dir: RwLock::new(save_dir),
            total_bytes_received: AtomicU64::new(0),
            total_files_received: AtomicU64::new(0),
            peak_bytes_per_sec: AtomicU64::new(0),
            speed_window: Mutex::new(VecDeque::with_capacity(256)),
            active_transfers: Mutex::new(HashMap::new()),
            recent_files: Mutex::new(VecDeque::with_capacity(64)),
            chunk_sessions: Mutex::new(HashMap::new()),
            outbox_dir,
            outgoing_items: Mutex::new(Vec::new()),
            recent_sent: Mutex::new(VecDeque::with_capacity(64)),
            rename_lock: Mutex::new(()),
        })
    }

    pub fn current_save_dir(&self) -> PathBuf {
        self.save_dir.read().unwrap().clone()
    }

    pub fn set_save_dir(&self, new_dir: PathBuf) -> io::Result<()> {
        fs::create_dir_all(&new_dir)?;
        let mut guard = self.save_dir.write().unwrap();
        *guard = new_dir;
        Ok(())
    }

    pub fn record_bytes(&self, id: Option<[u8; 16]>, bytes: u64) {
        if bytes == 0 {
            return;
        }
        self.total_bytes_received.fetch_add(bytes, Ordering::Relaxed);
        let now = Instant::now();
        {
            let mut win = self.speed_window.lock().unwrap();
            win.push_back((now, bytes));
            let cutoff = now - Duration::from_millis(1500);
            while let Some((ts, _)) = win.front() {
                if *ts < cutoff {
                    win.pop_front();
                } else {
                    break;
                }
            }
            let sum: u64 = win.iter().map(|(_, b)| *b).sum();
            let span_secs = win
                .front()
                .map(|(first, _)| now.duration_since(*first).as_secs_f64().max(0.25))
                .unwrap_or(1.0);
            let bps = (sum as f64 / span_secs) as u64;
            let mut peak = self.peak_bytes_per_sec.load(Ordering::Relaxed);
            while bps > peak {
                match self.peak_bytes_per_sec.compare_exchange_weak(
                    peak,
                    bps,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(actual) => peak = actual,
                }
            }
        }
        if let Some(tid) = id {
            let mut active = self.active_transfers.lock().unwrap();
            if let Some(entry) = active.get_mut(&tid) {
                entry.received_bytes = entry.received_bytes.saturating_add(bytes);
            }
        }
    }

    pub fn current_speed_bps(&self) -> u64 {
        let now = Instant::now();
        let mut win = self.speed_window.lock().unwrap();
        let cutoff = now - Duration::from_millis(1500);
        while let Some((ts, _)) = win.front() {
            if *ts < cutoff {
                win.pop_front();
            } else {
                break;
            }
        }
        if win.is_empty() {
            return 0;
        }
        let sum: u64 = win.iter().map(|(_, b)| *b).sum();
        let span_secs = win
            .front()
            .map(|(first, _)| now.duration_since(*first).as_secs_f64().max(0.25))
            .unwrap_or(1.0);
        (sum as f64 / span_secs) as u64
    }

    pub fn start_active_transfer(&self, id: [u8; 16], file_name: String, total_bytes: u64) {
        let mut active = self.active_transfers.lock().unwrap();
        active.insert(
            id,
            ActiveTransfer {
                id_hex: bytes_to_hex(&id),
                file_name,
                total_bytes,
                received_bytes: 0,
            },
        );
    }

    pub fn cancel_active_transfer(&self, id: &[u8; 16]) {
        let mut active = self.active_transfers.lock().unwrap();
        active.remove(id);
    }

    pub fn complete_transfer(
        &self,
        id: &[u8; 16],
        final_path: &Path,
        size_bytes: u64,
        started_at: Instant,
    ) {
        {
            let mut active = self.active_transfers.lock().unwrap();
            active.remove(id);
        }
        self.total_files_received.fetch_add(1, Ordering::Relaxed);

        let elapsed = started_at.elapsed();
        let duration_ms = elapsed.as_millis().max(1) as u64;
        let mb = size_bytes as f64 / (1024.0 * 1024.0);
        let speed_mbps = if elapsed.as_secs_f64() > 0.001 {
            mb / elapsed.as_secs_f64()
        } else {
            mb / 0.001
        };

        let file_name = final_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();

        let mut recent = self.recent_files.lock().unwrap();
        recent.push_front(CompletedFile {
            file_name,
            size_bytes,
            duration_ms,
            speed_mbps,
        });
        while recent.len() > 50 {
            recent.pop_back();
        }
    }

    pub fn finalize_temp_file(&self, temp_path: &Path, safe_name: &str) -> io::Result<PathBuf> {
        let _guard = self.rename_lock.lock().unwrap();
        let dest_dir = self.current_save_dir();
        fs::create_dir_all(&dest_dir)?;
        let final_path = unique_destination_path(&dest_dir, safe_name);
        match fs::rename(temp_path, &final_path) {
            Ok(()) => Ok(final_path),
            Err(_) => {
                // Fallback across volumes if save_dir changed mid-transfer
                fs::copy(temp_path, &final_path)?;
                let _ = fs::remove_file(temp_path);
                Ok(final_path)
            }
        }
    }

    pub fn prune_stale_chunk_sessions(&self, max_idle: Duration) {
        let now = Instant::now();
        let mut to_remove = Vec::new();
        {
            let sessions = self.chunk_sessions.lock().unwrap();
            for (id, sess) in sessions.iter() {
                let last = *sess.last_activity.lock().unwrap();
                if now.duration_since(last) > max_idle {
                    to_remove.push(*id);
                }
            }
        }
        if !to_remove.is_empty() {
            let mut sessions = self.chunk_sessions.lock().unwrap();
            for id in to_remove {
                if let Some(sess) = sessions.remove(&id) {
                    *sess.file.lock().unwrap() = None;
                    let _ = fs::remove_file(&sess.temp_path);
                    self.cancel_active_transfer(&id);
                }
            }
        }
    }

    pub fn add_outgoing_item(
        &self,
        raw_name: &str,
        file_path: PathBuf,
        size_bytes: u64,
        is_staged_temp: bool,
    ) -> OutgoingItem {
        let id = next_outgoing_id();
        let id_hex = bytes_to_hex(&id);
        let safe_name = sanitize_filename(raw_name);
        let item = OutgoingItem {
            id,
            id_hex,
            file_name: safe_name,
            file_path,
            size_bytes,
            is_staged_temp,
            delivered: false,
        };
        let mut items = self.outgoing_items.lock().unwrap();
        items.push(item.clone());
        item
    }

    pub fn pending_outgoing_items(&self) -> Vec<OutgoingItem> {
        let items = self.outgoing_items.lock().unwrap();
        items.iter().filter(|i| !i.delivered).cloned().collect()
    }

    pub fn get_outgoing_by_id(&self, id: &[u8; 16]) -> Option<OutgoingItem> {
        let items = self.outgoing_items.lock().unwrap();
        items.iter().find(|i| &i.id == id).cloned()
    }

    pub fn get_outgoing_by_hex(&self, id_hex: &str) -> Option<OutgoingItem> {
        let items = self.outgoing_items.lock().unwrap();
        items.iter().find(|i| i.id_hex == id_hex).cloned()
    }

    pub fn ack_outgoing_item(&self, id: &[u8; 16]) -> bool {
        let mut items = self.outgoing_items.lock().unwrap();
        if let Some(pos) = items.iter().position(|i| &i.id == id) {
            let removed = items.remove(pos);
            if removed.is_staged_temp {
                let _ = fs::remove_file(&removed.file_path);
            }
            let mut sent = self.recent_sent.lock().unwrap();
            sent.push_front(CompletedFile {
                file_name: removed.file_name,
                size_bytes: removed.size_bytes,
                duration_ms: 0,
                speed_mbps: 0.0,
            });
            while sent.len() > 50 {
                sent.pop_back();
            }
            return true;
        }
        false
    }

    pub fn remove_outgoing_by_hex(&self, id_hex: &str) -> bool {
        let mut items = self.outgoing_items.lock().unwrap();
        if let Some(pos) = items.iter().position(|i| i.id_hex == id_hex) {
            let removed = items.remove(pos);
            if removed.is_staged_temp {
                let _ = fs::remove_file(&removed.file_path);
            }
            return true;
        }
        false
    }
}

fn next_outgoing_id() -> [u8; 16] {
    let seq = NEXT_OUTGOING_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut id = [0u8; 16];
    id[0..8].copy_from_slice(&nanos.to_be_bytes());
    id[8..16].copy_from_slice(&seq.to_be_bytes());
    id
}

pub fn cleanup_stale_part_files(dir: &Path) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                if name.starts_with(".flashdrop_part_") {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
    }
}

pub fn sanitize_filename(raw: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();

    let mut cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();

    cleaned = cleaned.trim_end_matches([' ', '.']).to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return "unnamed_file".to_string();
    }

    // Protect Windows reserved device filenames
    let stem_upper = cleaned
        .split('.')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    let is_reserved = matches!(
        stem_upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_reserved {
        cleaned.insert(0, '_');
    }

    if cleaned.chars().count() > 200 {
        let path = Path::new(&cleaned);
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !ext.is_empty() && ext.chars().count() < 20 {
            let max_stem = 199 - ext.chars().count();
            let stem: String = cleaned.chars().take(max_stem).collect();
            cleaned = format!("{stem}.{ext}");
        } else {
            cleaned = cleaned.chars().take(200).collect();
        }
    }

    cleaned
}

pub fn unique_destination_path(dir: &Path, safe_name: &str) -> PathBuf {
    let candidate = dir.join(safe_name);
    if !candidate.exists() {
        return candidate;
    }

    let path = Path::new(safe_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("file");
    let ext = path.extension().and_then(|e| e.to_str());

    for idx in 1u32..100_000 {
        let name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({idx}).{e}"),
            _ => format!("{stem} ({idx})"),
        };
        let next = dir.join(name);
        if !next.exists() {
            return next;
        }
    }

    let fallback_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    dir.join(format!("{stem}_{fallback_ts}"))
}

pub fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}
