#[derive(Debug, Clone, Default)]
pub struct RawMessage {
    pub role: String,
    pub text: String,
    pub ts: i64,
}

#[derive(Debug, Clone, Default)]
pub struct RawSession {
    pub source: String,
    pub source_id: String,
    pub title: String,
    pub project: Option<String>,
    pub source_path: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub archived: bool,
    pub messages: Vec<RawMessage>,
    pub warnings: Vec<String>,
}

impl RawSession {
    /// Finalise title fallback before storing.
    pub fn finalize(&mut self) {
        if self.title.trim().is_empty() {
            if let Some(first_user) = self.messages.iter().find(|m| m.role == "user" && !m.text.trim().is_empty()) {
                let t = super::util::clean_title(&first_user.text);
                if !t.is_empty() {
                    self.title = t;
                }
            }
        }
        if self.title.trim().is_empty() {
            self.title = self.source_id.clone();
        }
        if self.updated_at == 0 {
            self.updated_at = self.created_at.max(self.messages.iter().map(|m| m.ts).max().unwrap_or(0));
        }
        if self.created_at == 0 {
            self.created_at = self.updated_at;
        }
    }
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub source_id: String,
    pub path: std::path::PathBuf,
    pub size: u64,
    pub mtime_ms: i64,
    pub skip_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SourceError {
    pub source_id: Option<String>,
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct DiscoverResult {
    pub root: Option<String>,
    pub detected: bool,
    pub candidates: Vec<Candidate>,
    pub errors: Vec<SourceError>,
    pub notes: Vec<String>,
    pub legacy_count: usize,
}
