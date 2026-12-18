use crate::config::{self, SemanticConfig};
use crate::search::{self, SearchOutcome, SearchQuery};
use crate::semantic::{self, IndexReport, SemanticStatus};
use crate::stats::{self, ArchiveStats};
use crate::sync::{self, SourceSyncReport, SyncReport};
use crate::util;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};

pub struct AppState {
    pub db_path: PathBuf,
    pub sync_lock: Arc<Mutex<()>>,
    pub quitting: AtomicBool,
}

impl AppState {
    fn new(db_path: PathBuf) -> Self {
        Self { db_path, sync_lock: Arc::new(Mutex::new(())), quitting: AtomicBool::new(false) }
    }
}

fn err_str<E: std::fmt::Display>(e: E) -> String {
    format!("{e:#}")
}

async fn run_blocking<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> std::result::Result<T, String> + Send + 'static,
{
    match tauri::async_runtime::spawn_blocking(f).await {
        Ok(res) => res,
        Err(e) => Err(format!("后台任务失败: {e}")),
    }
}

fn fmt_ms(ms: i64) -> String {
    if ms <= 0 {
        return "-".into();
    }
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| ms.to_string())
}

// ---------------------------------------------------------------------------
// Window / tray
// ---------------------------------------------------------------------------

static UI_LIGHT: AtomicBool = AtomicBool::new(false);
/// 0 = solid, 1 = Mica. Acrylic 没有实现，Win10 上直接回退纯色。
static MATERIAL: AtomicU8 = AtomicU8::new(0);

/// Window / WebView2 default background color. Matches the theme background so
/// restoring a minimized window or recreating the window never flashes white.
/// With Mica on, the WebView must stay transparent so the DWM backdrop shows.
fn window_bg_color() -> tauri::window::Color {
    if MATERIAL.load(Ordering::SeqCst) == 1 {
        tauri::window::Color(0, 0, 0, 0)
    } else if UI_LIGHT.load(Ordering::SeqCst) {
        tauri::window::Color(245, 245, 247, 255)
    } else {
        tauri::window::Color(14, 16, 19, 255)
    }
}

/// Apply the Windows 11 Mica backdrop (DWMWA_SYSTEMBACKDROP_TYPE = MAINWINDOW).
/// Returns 1 on success; on Win10 or any DWM error returns 0 so the caller can
/// fall back to an opaque themed background.
#[cfg(target_os = "windows")]
fn apply_window_material(win: &tauri::WebviewWindow) -> u8 {
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
    const DWMSBT_MAINWINDOW: i32 = 2;
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            attr: u32,
            pv: *const std::ffi::c_void,
            cb: u32,
        ) -> i32;
    }
    let Ok(hwnd) = win.hwnd() else { return 0 };
    let dark = !UI_LIGHT.load(Ordering::SeqCst);
    unsafe {
        let dark_val: i32 = if dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd.0 as isize,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const _ as *const _,
            4,
        );
        let backdrop: i32 = DWMSBT_MAINWINDOW;
        let hr = DwmSetWindowAttribute(
            hwnd.0 as isize,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const _ as *const _,
            4,
        );
        if hr == 0 { 1 } else { 0 }
    }
}

#[cfg(not(target_os = "windows"))]
fn apply_window_material(_win: &tauri::WebviewWindow) -> u8 {
    0
}

fn build_main_window(app: &AppHandle) -> std::result::Result<(), String> {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.set_background_color(Some(window_bg_color()));
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(());
    }
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/256x256.png"))
        .map_err(|e| e.to_string())?;
    #[allow(unused_mut)]
    let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("回卷 · Scrollog")
        .inner_size(1280.0, 840.0)
        .min_inner_size(1100.0, 680.0)
        .decorations(false)
        .shadow(true)
        .background_color(if cfg!(windows) {
            tauri::window::Color(0, 0, 0, 0)
        } else {
            window_bg_color()
        })
        .center();
    // 透明窗口 + 紧接其后套 Mica；保持默认可见，避免 visible(false) 在部分机器上
    // 让建窗阶段的 show() 被吞掉、启动后窗口不出现。
    #[cfg(target_os = "windows")]
    {
        builder = builder.transparent(true);
    }
    let win = builder
        .icon(icon)
        .map_err(|e| e.to_string())?
        .build()
        .map_err(|e| e.to_string())?;
    let material = apply_window_material(&win);
    MATERIAL.store(material, Ordering::SeqCst);
    if material == 0 {
        let _ = win.set_background_color(Some(window_bg_color()));
    }
    let _ = win.show();
    let _ = win.set_focus();
    Ok(())
}

fn build_tray(app: &AppHandle) -> std::result::Result<(), String> {
    let open_i = MenuItem::with_id(app, "open", "打开主窗口", true, None::<&str>).map_err(|e| e.to_string())?;
    let sync_i = MenuItem::with_id(app, "sync", "立即同步", true, None::<&str>).map_err(|e| e.to_string())?;
    let quit_i = MenuItem::with_id(app, "quit", "退出", true, None::<&str>).map_err(|e| e.to_string())?;
    let menu = Menu::with_items(app, &[&open_i, &sync_i, &quit_i]).map_err(|e| e.to_string())?;
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png")).map_err(|e| e.to_string())?;
    TrayIconBuilder::with_id("main-tray")
        .icon(icon)
        .tooltip("回卷 · Scrollog")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => {
                let _ = build_main_window(app);
            }
            "sync" => {
                let app2 = app.clone();
                std::thread::spawn(move || {
                    let st = app2.state::<AppState>();
                    if let Err(e) = sync_blocking(&app2, &st, false, "tray") {
                        let _ = app2.emit("sync-failed", json!({"reason": "tray", "error": e}));
                    }
                });
            }
            "quit" => {
                if let Some(st) = app.try_state::<AppState>() {
                    st.quitting.store(true, Ordering::SeqCst);
                }
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                let _ = build_main_window(app);
            }
        })
        .build(app)
        .map_err(|e| e.to_string())?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Sync helpers
// ---------------------------------------------------------------------------

fn sync_progress_payload(sr: &SourceSyncReport) -> serde_json::Value {
    json!({
        "source": sr.source,
        "label": sr.label,
        "detected": sr.detected,
        "added": sr.added,
        "updated": sr.updated,
        "removed": sr.removed,
        "errors": sr.errors,
    })
}

fn sync_blocking(app: &AppHandle, state: &AppState, force: bool, reason: &str) -> std::result::Result<SyncReport, String> {
    if config::load_config().selected_sources.is_none() {
        return Ok(SyncReport::default());
    }
    let _guard = state.sync_lock.lock().map_err(|_| "同步锁异常".to_string())?;
    let _ = app.emit("sync-started", json!({"reason": reason}));
    let mut conn = crate::db::open_db(&state.db_path).map_err(err_str)?;
    let report = sync::sync_all_with_progress(&mut conn, force, |sr| {
        let _ = app.emit("sync-progress", sync_progress_payload(sr));
    })
    .map_err(err_str)?;
    let _ = app.emit("sync-finished", json!({"reason": reason, "report": &report}));
    Ok(report)
}

fn spawn_scheduler(app: AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1200));
        let mut last_run: i64 = 0;
        loop {
            if app.state::<AppState>().quitting.load(Ordering::SeqCst) {
                return;
            }
            let cfg = config::load_config();
            if cfg.selected_sources.is_some() {
                let now = util::now_ms();
                let interval_ms = cfg.sync_interval_minutes as i64 * 60_000;
                let due = last_run == 0 || (interval_ms > 0 && now - last_run >= interval_ms);
                if due {
                    let st = app.state::<AppState>();
                    if let Err(e) = sync_blocking(&app, &st, false, "auto") {
                        let _ = app.emit("sync-failed", json!({"reason": "auto", "error": e}));
                    }
                    last_run = util::now_ms();
                }
            }
            for _ in 0..10 {
                std::thread::sleep(Duration::from_millis(1000));
                if app.state::<AppState>().quitting.load(Ordering::SeqCst) {
                    return;
                }
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Autostart / Explorer helpers (Windows)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn apply_autostart(enabled: bool) -> std::result::Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::env::current_exe().map_err(err_str)?;
    let mut cmd = std::process::Command::new("reg.exe");
    if enabled {
        cmd.args([
            "add",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            "/v",
            "ScrollogAgentMemory",
            "/t",
            "REG_SZ",
            "/d",
        ]);
        cmd.raw_arg(format!("\"{}\"", exe.display()));
        cmd.arg("/f");
    } else {
        cmd.args([
            "delete",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            "/v",
            "ScrollogAgentMemory",
            "/f",
        ]);
    }
    let out = cmd.creation_flags(CREATE_NO_WINDOW).output().map_err(err_str)?;
    if enabled && !out.status.success() {
        return Err(format!("设置开机自启失败: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

#[cfg(not(windows))]
fn apply_autostart(_enabled: bool) -> std::result::Result<(), String> {
    Err("开机自启目前仅支持 Windows".into())
}

#[cfg(windows)]
fn explorer_select(path: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new("explorer.exe");
    if path.exists() && path.is_file() {
        cmd.raw_arg(format!("/select,\"{}\"", path.display()));
    } else if let Some(parent) = path.parent() {
        cmd.arg(parent);
    } else {
        return;
    }
    let _ = cmd.creation_flags(CREATE_NO_WINDOW).spawn();
}

#[cfg(windows)]
fn explorer_open(path: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("explorer.exe")
        .arg(path)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

#[tauri::command]
async fn get_stats(state: State<'_, AppState>) -> std::result::Result<ArchiveStats, String> {
    let db_path = state.db_path.clone();
    run_blocking(move || {
        let conn = crate::db::open_db(&db_path).map_err(err_str)?;
        stats::stats(&conn, &db_path).map_err(err_str)
    })
    .await
}

#[tauri::command]
async fn search_sessions(
    state: State<'_, AppState>,
    query: SearchQuery,
    mode: String,
) -> std::result::Result<SearchOutcome, String> {
    let db_path = state.db_path.clone();
    run_blocking(move || {
        let conn = crate::db::open_db(&db_path).map_err(err_str)?;
        let cfg = config::load_config();
        let mut out = search::search_smart(&conn, &query, &mode, &cfg.semantic).map_err(err_str)?;
        if query.q.trim().is_empty() {
            search::fill_recent_excerpts(&conn, &mut out.hits, 110).map_err(err_str)?;
        }
        Ok(out)
    })
    .await
}

#[tauri::command]
async fn get_session(state: State<'_, AppState>, id: i64) -> std::result::Result<Option<search::SessionDetail>, String> {
    let db_path = state.db_path.clone();
    run_blocking(move || {
        let conn = crate::db::open_db(&db_path).map_err(err_str)?;
        search::get_session(&conn, id).map_err(err_str)
    })
    .await
}

#[tauri::command]
async fn session_preview(
    state: State<'_, AppState>,
    id: i64,
    turns: Option<usize>,
    chars: Option<usize>,
) -> std::result::Result<Option<search::SessionPreview>, String> {
    let db_path = state.db_path.clone();
    let turns = turns.unwrap_or(3).clamp(1, 6);
    let chars = chars.unwrap_or(180).clamp(40, 600);
    run_blocking(move || {
        let conn = crate::db::open_db(&db_path).map_err(err_str)?;
        search::session_preview(&conn, id, turns, chars).map_err(err_str)
    })
    .await
}

#[tauri::command]
async fn recent_sessions(
    state: State<'_, AppState>,
    limit: Option<usize>,
    source: Option<String>,
) -> std::result::Result<Vec<search::SearchHit>, String> {
    let db_path = state.db_path.clone();
    let limit = limit.unwrap_or(12).clamp(1, 100);
    run_blocking(move || {
        let conn = crate::db::open_db(&db_path).map_err(err_str)?;
        let q = SearchQuery { limit: Some(limit), sort: Some("recent".into()), source, ..Default::default() };
        let mut hits = search::search(&conn, &q).map_err(err_str)?;
        search::fill_recent_excerpts(&conn, &mut hits, 110).map_err(err_str)?;
        Ok(hits)
    })
    .await
}

#[tauri::command]
async fn sync_all(app: AppHandle, state: State<'_, AppState>, force: Option<bool>) -> std::result::Result<SyncReport, String> {
    let lock = state.sync_lock.clone();
    let db_path = state.db_path.clone();
    let app2 = app.clone();
    let force = force.unwrap_or(false);
    run_blocking(move || {
        if config::load_config().selected_sources.is_none() {
            return Err("请先选择要读取的 Agent".to_string());
        }
        let _guard = lock.lock().map_err(|_| "同步锁异常".to_string())?;
        let _ = app2.emit("sync-started", json!({"reason": "manual"}));
        let mut conn = crate::db::open_db(&db_path).map_err(err_str)?;
        let report = sync::sync_all_with_progress(&mut conn, force, |sr| {
            let _ = app2.emit("sync-progress", sync_progress_payload(sr));
        })
        .map_err(err_str)?;
        let _ = app2.emit("sync-finished", json!({"reason": "manual", "report": &report}));
        Ok(report)
    })
    .await
}

#[tauri::command]
async fn sync_source(
    app: AppHandle,
    state: State<'_, AppState>,
    source: String,
) -> std::result::Result<SourceSyncReport, String> {
    let lock = state.sync_lock.clone();
    let db_path = state.db_path.clone();
    let app2 = app.clone();
    run_blocking(move || {
        if !config::load_config().source_enabled(&source) {
            return Err("该 Agent 未被选为读取来源".to_string());
        }
        let src = crate::sources::all()
            .into_iter()
            .find(|s| s.name() == source)
            .ok_or_else(|| format!("未知来源: {source}"))?;
        let _guard = lock.lock().map_err(|_| "同步锁异常".to_string())?;
        let _ = app2.emit("sync-started", json!({"reason": "source", "source": source}));
        let mut conn = crate::db::open_db(&db_path).map_err(err_str)?;
        let report = sync::sync_one_with(&mut conn, src.as_ref(), false).map_err(err_str)?;
        let _ = app2.emit("source-synced", json!({"report": &report}));
        Ok(report)
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceChoice {
    id: String,
    label: String,
    kind: String,
    experimental: bool,
    detected: bool,
    root: Option<String>,
    candidates: usize,
    enabled: bool,
}

#[tauri::command]
async fn scan_sources() -> std::result::Result<Vec<SourceChoice>, String> {
    run_blocking(move || {
        let cfg = config::load_config();
        let enabled = cfg.selected_sources();
        let mut out = Vec::new();
        for src in crate::sources::all() {
            let res = src.discover();
            out.push(SourceChoice {
                id: src.name().to_string(),
                label: src.label().to_string(),
                kind: src.kind().to_string(),
                experimental: src.experimental(),
                detected: res.detected,
                root: res.root,
                candidates: res.candidates.len(),
                enabled: enabled.iter().any(|s| s == src.name()),
            });
        }
        Ok(out)
    })
    .await
}

#[tauri::command]
async fn set_enabled_sources(
    state: State<'_, AppState>,
    sources: Vec<String>,
) -> std::result::Result<ConfigView, String> {
    let mut selected: Vec<String> = Vec::new();
    for src in crate::sources::all() {
        let name = src.name().to_string();
        if sources.iter().any(|s| s == &name) && !selected.contains(&name) {
            selected.push(name);
        }
    }
    let mut cfg = config::load_config();
    cfg.selected_sources = Some(selected.clone());
    config::save_config(&cfg).map_err(err_str)?;
    let db_path = state.db_path.clone();
    let keep = selected.clone();
    run_blocking(move || {
        let conn = crate::db::open_db(&db_path).map_err(err_str)?;
        crate::db::purge_except(&conn, &keep).map_err(err_str)?;
        Ok(())
    })
    .await?;
    Ok(config_view(&state.db_path))
}

#[tauri::command]
async fn list_mcp_agents() -> std::result::Result<Vec<crate::integrations::McpAgentInfo>, String> {
    run_blocking(move || Ok(crate::integrations::list_agents())).await
}

#[tauri::command]
async fn mcp_connect(
    state: State<'_, AppState>,
    id: String,
) -> std::result::Result<crate::integrations::McpAgentInfo, String> {
    let db_path = state.db_path.clone();
    run_blocking(move || crate::integrations::connect(&id, &db_path).map_err(err_str)).await
}

#[tauri::command]
async fn mcp_disconnect(id: String) -> std::result::Result<crate::integrations::McpAgentInfo, String> {
    run_blocking(move || crate::integrations::disconnect(&id).map_err(err_str)).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConfigView {
    semantic: SemanticConfig,
    api_key_configured: bool,
    sync_interval_minutes: u32,
    close_to_tray: bool,
    autostart: bool,
    default_sort: String,
    selected_sources: Option<Vec<String>>,
    config_path: String,
    db_path: String,
    version: String,
    exe_path: String,
}

fn config_view(db_path: &Path) -> ConfigView {
    let cfg = config::load_config();
    ConfigView {
        semantic: cfg.semantic.sanitized(),
        api_key_configured: cfg.semantic.resolve_api_key().is_some(),
        sync_interval_minutes: cfg.sync_interval_minutes,
        close_to_tray: cfg.close_to_tray,
        autostart: cfg.autostart,
        default_sort: cfg.default_sort.clone(),
        selected_sources: cfg.selected_sources.clone(),
        config_path: config::config_path().to_string_lossy().to_string(),
        db_path: db_path.to_string_lossy().to_string(),
        version: crate::APP_VERSION.to_string(),
        exe_path: std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
    }
}

#[tauri::command]
fn get_config(state: State<'_, AppState>) -> ConfigView {
    config_view(&state.db_path)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsPatch {
    sync_interval_minutes: u32,
    close_to_tray: bool,
    autostart: bool,
}

#[tauri::command]
fn save_settings(state: State<'_, AppState>, settings: SettingsPatch) -> std::result::Result<ConfigView, String> {
    let mut cfg = config::load_config();
    let was_autostart = cfg.autostart;
    cfg.sync_interval_minutes = settings.sync_interval_minutes.min(24 * 60);
    cfg.close_to_tray = settings.close_to_tray;
    cfg.autostart = settings.autostart;
    if cfg.autostart != was_autostart {
        apply_autostart(cfg.autostart)?;
    }
    config::save_config(&cfg).map_err(err_str)?;
    Ok(config_view(&state.db_path))
}

#[tauri::command]
fn save_semantic(
    state: State<'_, AppState>,
    semantic: SemanticConfig,
    api_key: Option<String>,
) -> std::result::Result<ConfigView, String> {
    let mut cfg = config::load_config();
    let mut sem = semantic;
    sem.provider = if sem.provider.trim().eq_ignore_ascii_case("ollama") { "ollama".into() } else { "openai".into() };
    sem.base_url = sem.base_url.trim().to_string();
    sem.model = sem.model.trim().to_string();
    sem.api_key_env = sem.api_key_env.trim().to_string();
    sem.chunk_chars = if sem.chunk_chars == 0 { 800 } else { sem.chunk_chars.clamp(100, 4000) };
    sem.overlap_chars = sem.overlap_chars.min(sem.chunk_chars / 2);
    sem.batch_size = if sem.batch_size == 0 { 16 } else { sem.batch_size.clamp(1, 64) };
    sem.api_key = String::new();
    if let Some(k) = api_key.as_ref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        sem.api_key = k.to_string();
    } else {
        sem.api_key = cfg.semantic.api_key.clone();
    }
    cfg.semantic = sem;
    config::save_config(&cfg).map_err(err_str)?;
    Ok(config_view(&state.db_path))
}

#[tauri::command]
async fn semantic_status(state: State<'_, AppState>) -> std::result::Result<SemanticStatus, String> {
    let db_path = state.db_path.clone();
    run_blocking(move || {
        let conn = crate::db::open_db(&db_path).map_err(err_str)?;
        let cfg = config::load_config();
        Ok(semantic::status(&conn, &cfg.semantic))
    })
    .await
}

#[tauri::command]
async fn run_semantic_index(
    state: State<'_, AppState>,
    force: Option<bool>,
) -> std::result::Result<IndexReport, String> {
    let lock = state.sync_lock.clone();
    let db_path = state.db_path.clone();
    let force = force.unwrap_or(false);
    run_blocking(move || {
        let _guard = lock.lock().map_err(|_| "同步锁异常".to_string())?;
        let mut conn = crate::db::open_db(&db_path).map_err(err_str)?;
        let cfg = config::load_config();
        if force {
            conn.execute("DELETE FROM chunks", []).map_err(err_str)?;
        }
        semantic::index_pending(&mut conn, &cfg.semantic).map_err(err_str)
    })
    .await
}

#[tauri::command]
async fn export_markdown(state: State<'_, AppState>, id: i64) -> std::result::Result<String, String> {
    let db_path = state.db_path.clone();
    run_blocking(move || {
        let conn = crate::db::open_db(&db_path).map_err(err_str)?;
        let s = search::get_session(&conn, id).map_err(err_str)?.ok_or_else(|| "未找到该会话".to_string())?;
        let mut md = format!("# {}\n\n- 来源: {} / {}\n", s.title, s.source, s.source_id);
        if let Some(p) = &s.project {
            md.push_str(&format!("- 项目: {p}\n"));
        }
        md.push_str(&format!("- 时间: {} → {}\n- 消息: {}\n\n", fmt_ms(s.created_at), fmt_ms(s.updated_at), s.message_count));
        for m in &s.messages {
            let who = match m.role.as_str() {
                "user" => "用户",
                "assistant" => "助手",
                "summary" => "摘要",
                other => other,
            };
            md.push_str(&format!("## {who} · {}\n\n{}\n\n", fmt_ms(m.ts), m.text));
        }
        let downloads = util::home_dir().join("Downloads");
        let base = if downloads.is_dir() { downloads.join("scrollog-exports") } else { util::home_dir().join("scrollog-exports") };
        std::fs::create_dir_all(&base).map_err(err_str)?;
        let stem: String = util::safe_name(&s.title).chars().take(40).collect();
        let path = base.join(format!("{}-{}.md", if stem.is_empty() { "session".into() } else { stem }, s.id));
        std::fs::write(&path, md).map_err(err_str)?;
        Ok(path.to_string_lossy().to_string())
    })
    .await
}

#[tauri::command]
async fn reveal_session(state: State<'_, AppState>, id: i64) -> std::result::Result<(), String> {
    let db_path = state.db_path.clone();
    let path = run_blocking(move || {
        let conn = crate::db::open_db(&db_path).map_err(err_str)?;
        let s = search::get_session(&conn, id).map_err(err_str)?.ok_or_else(|| "未找到该会话".to_string())?;
        Ok(s.source_path)
    })
    .await?;
    if path.trim().is_empty() {
        return Err("该会话没有记录原始文件路径".into());
    }
    #[cfg(windows)]
    explorer_select(Path::new(&path));
    Ok(())
}

#[tauri::command]
fn reveal_data_dir(state: State<'_, AppState>) -> std::result::Result<(), String> {
    let dir = state.db_path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| state.db_path.clone());
    let _ = std::fs::create_dir_all(&dir);
    #[cfg(windows)]
    explorer_open(&dir);
    Ok(())
}

#[tauri::command]
async fn reveal_source_dir(state: State<'_, AppState>, source: String) -> std::result::Result<(), String> {
    let db_path = state.db_path.clone();
    let src_name = source.clone();
    let root = run_blocking(move || {
        let conn = crate::db::open_db(&db_path).map_err(err_str)?;
        if let Some(root) = stats::source_root(&conn, &src_name).map_err(err_str)? {
            if !root.trim().is_empty() {
                return Ok(root);
            }
        }
        let src = crate::sources::all()
            .into_iter()
            .find(|s| s.name() == src_name)
            .ok_or_else(|| format!("未知来源: {src_name}"))?;
        src.discover()
            .root
            .filter(|r| !r.trim().is_empty())
            .ok_or_else(|| "该来源没有探测到数据目录".to_string())
    })
    .await?;
    let path = Path::new(&root);
    if !path.is_dir() {
        return Err(format!("数据目录不存在：{root}"));
    }
    #[cfg(windows)]
    explorer_open(path);
    #[cfg(not(windows))]
    let _ = path;
    Ok(())
}

#[tauri::command]
fn show_main_window(app: AppHandle) -> std::result::Result<(), String> {
    build_main_window(&app)
}

#[tauri::command]
fn set_window_theme(app: AppHandle, theme: String) -> std::result::Result<(), String> {
    let light = theme == "light";
    UI_LIGHT.store(light, Ordering::SeqCst);
    let mut cfg = config::load_config();
    let want = if light { "light" } else { "dark" };
    if cfg.theme.as_deref() != Some(want) {
        cfg.theme = Some(want.to_string());
        let _ = config::save_config(&cfg);
    }
    if let Some(w) = app.get_webview_window("main") {
        let material = apply_window_material(&w);
        MATERIAL.store(material, Ordering::SeqCst);
        let _ = w.set_background_color(Some(window_bg_color()));
    }
    Ok(())
}

#[tauri::command]
fn window_material() -> String {
    match MATERIAL.load(Ordering::SeqCst) {
        1 => "mica".into(),
        _ => "solid".into(),
    }
}

#[tauri::command]
fn quit_app(app: AppHandle, state: State<'_, AppState>) {
    state.quitting.store(true, Ordering::SeqCst);
    app.exit(0);
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn run_gui(db_path: PathBuf) -> Result<()> {
    let _ = crate::db::open_db(&db_path)?;
    UI_LIGHT.store(
        config::load_config().theme.as_deref() == Some("light"),
        Ordering::SeqCst,
    );
    let state = AppState::new(db_path);
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            let _ = build_main_window(app);
        }))
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            get_stats,
            search_sessions,
            get_session,
            session_preview,
            recent_sessions,
            sync_all,
            sync_source,
            get_config,
            save_settings,
            save_semantic,
            semantic_status,
            run_semantic_index,
            export_markdown,
            reveal_session,
            reveal_data_dir,
            reveal_source_dir,
            scan_sources,
            set_enabled_sources,
            list_mcp_agents,
            mcp_connect,
            mcp_disconnect,
            show_main_window,
            set_window_theme,
            window_material,
            quit_app
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            build_main_window(&handle).map_err(|e| Box::<dyn std::error::Error>::from(e))?;
            build_tray(&handle).map_err(|e| Box::<dyn std::error::Error>::from(e))?;
            spawn_scheduler(handle.clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                let st = app.state::<AppState>();
                if st.quitting.load(Ordering::SeqCst) {
                    return;
                }
                let cfg = config::load_config();
                if cfg.close_to_tray {
                    api.prevent_close();
                    // Keep the WebView alive so reopening from the tray is instant;
                    // hiding trades tray memory for zero rebuild latency.
                    let _ = window.hide();
                } else {
                    st.quitting.store(true, Ordering::SeqCst);
                    app.exit(0);
                }
            }
        })
        .build(tauri::generate_context!())
        .map_err(|e| anyhow::anyhow!("GUI 启动失败: {e}"))?;
    app.run(|app_handle, event| {
        if let tauri::RunEvent::ExitRequested { api, .. } = event {
            if let Some(st) = app_handle.try_state::<AppState>() {
                if !st.quitting.load(Ordering::SeqCst) {
                    api.prevent_exit();
                }
            }
        }
    });
    Ok(())
}
