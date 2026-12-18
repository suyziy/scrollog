use super::v3::{self, V3Options};
use super::Source;
use crate::model::{Candidate, DiscoverResult, RawSession};
use crate::util::{env_path, home_dir};
use anyhow::Result;
use std::path::PathBuf;

const PI_OPTS: V3Options = V3Options {
    source: "pi",
    label: "Pi",
    title_slot: false,
    exclude_subagent_init: false,
    prefix: "Pi",
};

const OMP_OPTS: V3Options = V3Options {
    source: "omp",
    label: "OMP",
    title_slot: true,
    exclude_subagent_init: true,
    prefix: "OMP",
};

fn has_direct_jsonl(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten().any(|e| {
                let p = e.path();
                p.is_file()
                    && p.extension()
                        .map(|x| x.eq_ignore_ascii_case("jsonl"))
                        .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

fn pi_sessions_root() -> Option<PathBuf> {
    let base = env_path("PI_CODING_AGENT_DIR").unwrap_or_else(|| home_dir().join(".pi").join("agent"));
    if !base.is_dir() {
        return None;
    }
    let sessions = base.join("sessions");
    if sessions.is_dir() {
        return Some(sessions);
    }
    // ~/.pi/agent may exist only for extensions/skills with no session store yet.
    has_direct_jsonl(&base).then_some(base)
}

fn valid_profile(name: &str) -> bool {
    let n = name.trim();
    if n.is_empty() || n == "default" || n.ends_with('.') {
        return false;
    }
    let mut chars = n.chars();
    let Some(first) = chars.next() else { return false };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    if n.len() > 64 {
        return false;
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_' || c == '-') {
        return false;
    }
    let stem = n.split('.').next().unwrap_or(n);
    !matches!(stem, "con" | "prn" | "aux" | "nul" | "com1" | "com2" | "com3" | "com4" | "com5" | "com6" | "com7" | "com8" | "com9" | "lpt1" | "lpt2" | "lpt3" | "lpt4" | "lpt5" | "lpt6" | "lpt7" | "lpt8" | "lpt9")
}

fn omp_sessions_root() -> Option<PathBuf> {
    let config = home_dir().join(env_path("PI_CONFIG_DIR").map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| ".omp".to_string()));
    let profile_raw = env_path("OMP_PROFILE").or_else(|| env_path("PI_PROFILE"));
    let profile = profile_raw.as_ref().map(|p| p.to_string_lossy().to_string()).filter(|p| valid_profile(p));
    let default_root = match &profile {
        Some(p) => config.join("profiles").join(p).join("agent"),
        None => config.join("agent"),
    };
    let override_dir = if profile.is_none() { env_path("PI_CODING_AGENT_DIR") } else { None };
    let base = override_dir.unwrap_or(default_root);
    if !base.is_dir() {
        return None;
    }
    let sessions = base.join("sessions");
    if sessions.is_dir() {
        return Some(sessions);
    }
    has_direct_jsonl(&base).then_some(base)
}

pub struct PiSource;

impl Source for PiSource {
    fn name(&self) -> &'static str {
        "pi"
    }
    fn label(&self) -> &'static str {
        "Pi"
    }
    fn discover(&self) -> DiscoverResult {
        match pi_sessions_root() {
            Some(root) => v3::discover_v3(&root, PI_OPTS),
            None => DiscoverResult::default(),
        }
    }
    fn load(&self, cand: &Candidate) -> Result<Option<RawSession>> {
        v3::load_v3(cand, PI_OPTS)
    }
}

pub struct OmpSource;

impl Source for OmpSource {
    fn name(&self) -> &'static str {
        "omp"
    }
    fn label(&self) -> &'static str {
        "OMP"
    }
    fn discover(&self) -> DiscoverResult {
        match omp_sessions_root() {
            Some(root) => v3::discover_v3(&root, OMP_OPTS),
            None => DiscoverResult::default(),
        }
    }
    fn load(&self, cand: &Candidate) -> Result<Option<RawSession>> {
        v3::load_v3(cand, OMP_OPTS)
    }
}
