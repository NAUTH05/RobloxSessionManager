use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

const MAX_IN_MEMORY_LOGS: usize = 500;
const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB rotation cap

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogSeverity {
    Info,
    Success,
    Warning,
    Error,
}

impl LogSeverity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Success => "OK",
            Self::Warning => "WARN",
            Self::Error => "ERROR",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityLogEntry {
    pub id: u64,
    pub timestamp_utc: DateTime<Utc>,
    pub timestamp_local_str: String,
    pub severity: LogSeverity,
    pub category: String,
    pub message: String,
}

/// Thread-safe, bounded activity log sink backing both local disk logs and the Activity Logs UI page.
#[derive(Debug, Clone)]
pub struct ActivityLogger {
    inner: Arc<Mutex<LoggerInner>>,
}

#[derive(Debug)]
struct LoggerInner {
    next_id: u64,
    entries: VecDeque<ActivityLogEntry>,
    log_file_path: Option<PathBuf>,
}

impl Default for ActivityLogger {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ActivityLogger {
    pub fn new(log_dir: Option<PathBuf>) -> Self {
        let log_file_path = log_dir.and_then(|dir| {
            if fs::create_dir_all(&dir).is_ok() {
                let path = dir.join("roblox-session-manager.log");
                rotate_if_oversized(&path);
                Some(path)
            } else {
                None
            }
        });

        Self {
            inner: Arc::new(Mutex::new(LoggerInner {
                next_id: 1,
                entries: VecDeque::with_capacity(MAX_IN_MEMORY_LOGS),
                log_file_path,
            })),
        }
    }

    pub fn log(
        &self,
        severity: LogSeverity,
        category: impl Into<String>,
        message: impl Into<String>,
    ) {
        let category = category.into();
        let message = message.into();
        let now_utc = Utc::now();
        let local_str = Local::now().format("%H:%M:%S").to_string();

        match severity {
            LogSeverity::Info | LogSeverity::Success => {
                info!(target: "rsm_activity", category = %category, "{}", message);
            }
            LogSeverity::Warning => {
                warn!(target: "rsm_activity", category = %category, "{}", message);
            }
            LogSeverity::Error => {
                tracing::error!(target: "rsm_activity", category = %category, "{}", message);
            }
        }

        if let Ok(mut guard) = self.inner.lock() {
            let entry = ActivityLogEntry {
                id: guard.next_id,
                timestamp_utc: now_utc,
                timestamp_local_str: local_str,
                severity,
                category: category.clone(),
                message: message.clone(),
            };
            guard.next_id += 1;
            if guard.entries.len() >= MAX_IN_MEMORY_LOGS {
                guard.entries.pop_front();
            }
            guard.entries.push_back(entry);

            if let Some(path) = guard.log_file_path.clone() {
                rotate_if_oversized(&path);
                if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
                    let _ = writeln!(
                        file,
                        "{} [{}] [{}] {}",
                        now_utc.to_rfc3339(),
                        severity.label(),
                        category,
                        message
                    );
                }
            }
        }
    }

    pub fn info(&self, category: &str, message: impl Into<String>) {
        self.log(LogSeverity::Info, category, message);
    }

    pub fn success(&self, category: &str, message: impl Into<String>) {
        self.log(LogSeverity::Success, category, message);
    }

    pub fn warn(&self, category: &str, message: impl Into<String>) {
        self.log(LogSeverity::Warning, category, message);
    }

    pub fn error(&self, category: &str, message: impl Into<String>) {
        self.log(LogSeverity::Error, category, message);
    }

    pub fn snapshot(&self) -> Vec<ActivityLogEntry> {
        if let Ok(guard) = self.inner.lock() {
            guard.entries.iter().rev().cloned().collect()
        } else {
            Vec::new()
        }
    }

    pub fn clear_memory_entries(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.entries.clear();
        }
    }

    pub fn log_file_path(&self) -> Option<PathBuf> {
        self.inner.lock().ok().and_then(|g| g.log_file_path.clone())
    }
}

fn rotate_if_oversized(path: &PathBuf) {
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() > MAX_LOG_FILE_BYTES {
            let backup = path.with_extension("log.1");
            let _ = fs::remove_file(&backup);
            let _ = fs::rename(path, backup);
        }
    }
}

/// Initializes the global `tracing` subscriber safely (idempotent across tests).
pub fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("roblox_session_manager=info,warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}
