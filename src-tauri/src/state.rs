//! Application state: stored login tokens, the HTTP client, the
//! diagnostics journal, and cached feature flags.
//!
//! State is encapsulated in small owned types rather than loose
//! mutexes: [`DiagJournal`] owns its entries (cap eviction included),
//! [`crate::http::ApiClient`] owns the HTTP client + CSRF cookie, and
//! token load/store live as `AppState` methods in
//! [`crate::storage`]. `AppState::log` is the single journaling
//! entry point: it scrubs any currently stored token values out of
//! the message before recording it.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::util::epoch_secs;

const DIAG_CAP: usize = 600;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Tokens {
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    #[serde(default)]
    pub(crate) uuid: String,
    #[serde(default)]
    pub(crate) pending_ticket: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DiagEntry {
    pub(crate) ts: i64,
    pub(crate) kind: String,
    pub(crate) message: String,
}

/// Bounded in-memory diagnostics journal (oldest entries evicted
/// past the cap). All journaling goes through here so redaction and
/// capping stay in one place.
pub(crate) struct DiagJournal {
    entries: Mutex<Vec<DiagEntry>>,
}

impl DiagJournal {
    pub(crate) fn new() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn push(&self, kind: &str, message: String) {
        if let Ok(mut journal) = self.entries.lock() {
            journal.push(DiagEntry {
                ts: epoch_secs(),
                kind: kind.to_string(),
                message,
            });
            if journal.len() > DIAG_CAP {
                let drop = journal.len() - DIAG_CAP;
                journal.drain(..drop);
            }
        }
    }

    pub(crate) fn snapshot(&self) -> Vec<DiagEntry> {
        self.entries.lock().map(|j| j.clone()).unwrap_or_default()
    }
}

pub(crate) struct AppState {
    pub(crate) tokens: Mutex<Option<Tokens>>,
    pub(crate) api: crate::http::ApiClient,
    pub(crate) diag: DiagJournal,
    pub(crate) trio_flags: Mutex<Option<(bool, bool)>>,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub(crate) fn new() -> Self {
        Self {
            tokens: Mutex::new(None),
            api: crate::http::ApiClient::new(),
            diag: DiagJournal::new(),
            trio_flags: Mutex::new(None),
        }
    }

    /// Journal one entry, scrubbing any currently stored token values
    /// if they somehow appear in the text.
    pub(crate) fn log(&self, kind: &str, message: String) {
        let secrets: Vec<String> = match self.tokens.lock() {
            Ok(guard) => guard
                .as_ref()
                .map(|t| vec![t.access_token.clone(), t.refresh_token.clone()])
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let mut message = message;
        for secret in secrets.iter().filter(|s| !s.is_empty()) {
            message = message.replace(secret.as_str(), "***");
        }
        self.diag.push(kind, message);
    }
}
