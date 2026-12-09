use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui;
use serde::{Deserialize, Serialize};

use crate::settings::app_data_dir;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InstanceInfo {
    port: u16,
    token: String,
    pid: u32,
}

pub struct SingleInstanceGuard {
    pub rx: Receiver<Vec<PathBuf>>,
    ctx_slot: Arc<Mutex<Option<egui::Context>>>,
    info_path: Option<PathBuf>,
    token: String,
}

impl SingleInstanceGuard {
    pub fn attach_egui_context(&self, ctx: egui::Context) {
        if let Ok(mut g) = self.ctx_slot.lock() {
            *g = Some(ctx);
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Some(ref p) = self.info_path {
            if let Ok(text) = fs::read_to_string(p) {
                if let Ok(info) = serde_json::from_str::<InstanceInfo>(&text) {
                    if info.token == self.token {
                        let _ = fs::remove_file(p);
                    }
                }
            }
        }
    }
}

pub enum InstanceOutcome {
    Primary(SingleInstanceGuard),
    ForwardedToExisting,
}

pub fn acquire_or_forward(initial_paths: &[PathBuf]) -> InstanceOutcome {
    let Some(dir) = app_data_dir() else {
        return InstanceOutcome::Primary(dummy_guard());
    };
    let _ = fs::create_dir_all(&dir);
    let info_path = dir.join("instance.json");
    let lock_path = dir.join("startup.lock");
    let abs_paths: Vec<PathBuf> = initial_paths
        .iter()
        .map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .collect();

    if try_forward(&info_path, &abs_paths) {
        return InstanceOutcome::ForwardedToExisting;
    }

    let mut acquired = false;
    for attempt in 0..12 {
        match OpenOptions::new().write(true).create_new(true).open(&lock_path) {
            Ok(mut f) => {
                let _ = writeln!(f, "{}", std::process::id());
                acquired = true;
                break;
            }
            Err(_) => {
                if let Ok(meta) = fs::metadata(&lock_path) {
                    if let Ok(m) = meta.modified() {
                        if m.elapsed().unwrap_or_default() > Duration::from_secs(5) {
                            let _ = fs::remove_file(&lock_path);
                            continue;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
                if try_forward(&info_path, &abs_paths) {
                    return InstanceOutcome::ForwardedToExisting;
                }
                if attempt == 11 {
                    let _ = fs::remove_file(&lock_path);
                }
            }
        }
    }

    if try_forward(&info_path, &abs_paths) {
        if acquired {
            let _ = fs::remove_file(&lock_path);
        }
        return InstanceOutcome::ForwardedToExisting;
    }

    let Ok(listener) = TcpListener::bind("127.0.0.1:0") else {
        if acquired {
            let _ = fs::remove_file(&lock_path);
        }
        return InstanceOutcome::Primary(dummy_guard());
    };
    let Ok(local_addr) = listener.local_addr() else {
        if acquired {
            let _ = fs::remove_file(&lock_path);
        }
        return InstanceOutcome::Primary(dummy_guard());
    };

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let token = format!("zen3d-{}-{now:x}", std::process::id());
    let info = InstanceInfo {
        port: local_addr.port(),
        token: token.clone(),
        pid: std::process::id(),
    };
    if let Ok(json) = serde_json::to_string(&info) {
        let _ = fs::write(&info_path, json);
    }
    if acquired {
        let _ = fs::remove_file(&lock_path);
    }

    let (tx, rx) = mpsc::channel();
    let ctx_slot: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
    let ctx_clone = Arc::clone(&ctx_slot);
    let expected = token.clone();

    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
            let mut reader = BufReader::new(&stream);
            let mut first = String::new();
            if reader.read_line(&mut first).is_err() || first.trim() != expected {
                continue;
            }
            let mut paths = Vec::new();
            for line in reader.lines().flatten() {
                let s = line.trim();
                if s == "END" {
                    break;
                }
                if !s.is_empty() {
                    paths.push(PathBuf::from(s));
                }
            }
            let _ = tx.send(paths);
            if let Ok(g) = ctx_clone.lock() {
                if let Some(ref ctx) = *g {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    ctx.request_repaint();
                }
            }
        }
    });

    InstanceOutcome::Primary(SingleInstanceGuard {
        rx,
        ctx_slot,
        info_path: Some(info_path),
        token,
    })
}

fn try_forward(info_path: &PathBuf, paths: &[PathBuf]) -> bool {
    let Ok(text) = fs::read_to_string(info_path) else {
        return false;
    };
    let Ok(info) = serde_json::from_str::<InstanceInfo>(&text) else {
        return false;
    };
    let addr: SocketAddr = ([127, 0, 0, 1], info.port).into();
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(160)) else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
    if writeln!(stream, "{}", info.token).is_err() {
        return false;
    }
    for p in paths {
        if writeln!(stream, "{}", p.to_string_lossy()).is_err() {
            return false;
        }
    }
    writeln!(stream, "END").is_ok() && stream.flush().is_ok()
}

pub fn dummy_public_guard() -> SingleInstanceGuard {
    dummy_guard()
}

fn dummy_guard() -> SingleInstanceGuard {
    let (_tx, rx) = mpsc::channel();
    SingleInstanceGuard {
        rx,
        ctx_slot: Arc::new(Mutex::new(None)),
        info_path: None,
        token: String::new(),
    }
}
