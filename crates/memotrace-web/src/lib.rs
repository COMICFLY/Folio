//! Local desktop web server (`axum`) + embedded single-page WeChat-style UI
//! replacing PySide6 + Flask (`app.ui.*`, `app.web_ui.web`, `app.ui.chat.ai_chat`).

use axum::{
    Json, Router,
    extract::{Path as AxPath, Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tokio::sync::Notify;
use tower_http::cors::CorsLayer;
use wx_core::{AppConfig, Contact, DataBaseBackend, Result, TimeRange, WxError};
use wx_exporter::{ExportFormat, ExportOptions, export_messages};

const INDEX_HTML: &str = include_str!("../ui/index.html");

pub struct AppState {
    pub config_path: PathBuf,
    pub config: RwLock<AppConfig>,
    pub db: RwLock<Option<Box<dyn DataBaseBackend>>>,
    pub shutdown: Arc<Notify>,
}

/// Auto-discover existing MemoTrace directories relative to the executable & current directory.
pub fn auto_discover_paths(exe_dir: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let roots = [exe_dir.to_path_buf(), exe_dir.parent().unwrap_or(exe_dir).to_path_buf()];

    let mut found_res = None;
    for r in &roots {
        let p = r.join("_internal").join("exporter").join("resources");
        if p.exists() {
            found_res = Some(p);
            break;
        }
    }

    let mut found_db = None;
    for r in &roots {
        // Check `app/Database/Msg/<wxid>/Msg` (MemoTrace standard layout)
        let base = r.join("app").join("Database").join("Msg");
        if base.exists()
            && let Ok(entries) = std::fs::read_dir(&base)
        {
            for entry in entries.flatten() {
                let candidate = entry.path().join("Msg");
                if candidate.join("MicroMsg.db").exists()
                    || candidate.join("contact.db").exists()
                    || candidate.join("contact").join("contact.db").exists()
                {
                    found_db = Some(candidate);
                    break;
                }
                if entry.path().join("MicroMsg.db").exists()
                    || entry.path().join("contact.db").exists()
                {
                    found_db = Some(entry.path());
                    break;
                }
            }
        }
        if found_db.is_some() {
            break;
        }
        for sub in ["decrypted_db", "db"] {
            let p = r.join(sub);
            if p.join("MicroMsg.db").exists() || p.join("contact.db").exists() {
                found_db = Some(p);
                break;
            }
        }
        if found_db.is_some() {
            break;
        }
    }

    (found_db, found_res)
}

impl AppState {
    pub fn new(config_path: PathBuf, initial_db_dir: Option<PathBuf>) -> Self {
        let mut cfg = AppConfig::load(&config_path);
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let (auto_db, auto_res) = auto_discover_paths(&exe_dir);

        if let Some(d) = initial_db_dir {
            cfg.db_dir = d.display().to_string();
        } else if cfg.db_dir.is_empty()
            && let Some(d) = auto_db
        {
            cfg.db_dir = d.display().to_string();
        }
        if (!Path::new(&cfg.resources_dir).exists() || cfg.resources_dir.is_empty())
            && let Some(r) = auto_res
        {
            cfg.resources_dir = r.display().to_string();
        }

        let db = if !cfg.db_dir.is_empty() && Path::new(&cfg.db_dir).exists() {
            wx_db::open_database(&cfg.db_dir).ok()
        } else {
            None
        };
        Self {
            config_path,
            config: RwLock::new(cfg),
            db: RwLock::new(db),
            shutdown: Arc::new(Notify::new()),
        }
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index_page))
        .route("/api/health", get(health))
        .route("/api/shutdown", post(api_shutdown))
        .route("/api/config", get(get_config).post(save_config))
        .route("/api/sessions", get(list_sessions))
        .route("/api/contacts", get(list_contacts))
        .route("/api/avatar/{wxid}", get(get_avatar))
        .route("/api/messages/{wxid}", get(list_messages))
        .route("/api/search", get(search_messages))
        .route("/api/analytics/{wxid}", get(contact_analytics))
        .route("/api/export", post(run_export))
        .route("/api/tools/detect-wechat", get(detect_wechat))
        .route("/api/tools/decrypt-db", post(api_decrypt_db))
        .route("/api/tools/decrypt-dat", post(api_decrypt_dat))
        .route("/api/tools/merge-db", post(api_merge_db))
        .route("/api/ai/chat", post(api_ai_chat))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

pub async fn serve(
    addr: SocketAddr,
    config_path: PathBuf,
    db_dir: Option<PathBuf>,
    open_browser: bool,
) -> Result<()> {
    let state = Arc::new(AppState::new(config_path, db_dir));
    let shutdown = state.shutdown.clone();
    let app = build_router(state);

    // Bind preferred address, falling back to any free local port if already in use
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(_) => tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?,
    };
    let local_addr = listener.local_addr()?;
    let url = format!("http://{local_addr}");
    tracing::info!("MemoTrace Rust Desktop UI listening at {url}");
    println!("====================================================");
    println!("  MemoTrace-RS 已启动 (本地纯离线版)");
    println!("  访问地址: {url}");
    println!("  按 Ctrl+C 或点击界面左下角「退出」关闭程序");
    println!("====================================================");

    if open_browser {
        launch_desktop_window(&url);
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = shutdown.notified() => {},
                _ = tokio::signal::ctrl_c() => {},
            }
        })
        .await
        .map_err(|e| WxError::Io(std::io::Error::other(e.to_string())))?;
    Ok(())
}

fn launch_desktop_window(url: &str) {
    #[cfg(windows)]
    {
        if let Some(browser) = wx_exporter::pdf::find_headless_browser() {
            let _ = std::process::Command::new(browser)
                .args([
                    &format!("--app={url}"),
                    "--window-size=1220,820",
                ])
                .spawn();
        } else {
            let _ = std::process::Command::new("cmd")
                .args(["/C", "start", "", url])
                .spawn();
        }
    }
    #[cfg(not(windows))]
    {
        let _ = url;
    }
}

async fn api_shutdown(State(st): State<Arc<AppState>>) -> impl IntoResponse {
    st.shutdown.notify_one();
    Json(json!({ "ok": true }))
}

async fn index_page() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn health(State(st): State<Arc<AppState>>) -> impl IntoResponse {
    let cfg = st.config.read().unwrap();
    let db_guard = st.db.read().unwrap();
    let version = db_guard.as_ref().map(|d| d.version());
    Json(json!({
        "status": "ok",
        "db_loaded": db_guard.is_some(),
        "version": version,
        "db_dir": cfg.db_dir,
    }))
}

async fn get_config(State(st): State<Arc<AppState>>) -> impl IntoResponse {
    Json(st.config.read().unwrap().clone())
}

async fn save_config(
    State(st): State<Arc<AppState>>,
    Json(new_cfg): Json<AppConfig>,
) -> impl IntoResponse {
    let db_dir = new_cfg.db_dir.clone();
    let _ = new_cfg.save(&st.config_path);
    *st.config.write().unwrap() = new_cfg;
    if !db_dir.is_empty() && Path::new(&db_dir).exists() {
        *st.db.write().unwrap() = wx_db::open_database(&db_dir).ok();
    }
    Json(json!({ "ok": true, "db_loaded": st.db.read().unwrap().is_some() }))
}

async fn list_sessions(State(st): State<Arc<AppState>>) -> Response {
    let guard = st.db.read().unwrap();
    let Some(db) = guard.as_ref() else {
        return Json(json!([])).into_response();
    };
    match db.get_sessions() {
        Ok(list) => Json(list).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn list_contacts(State(st): State<Arc<AppState>>) -> Response {
    let guard = st.db.read().unwrap();
    let Some(db) = guard.as_ref() else {
        return Json(json!([])).into_response();
    };
    match db.get_contacts() {
        Ok(list) => Json(list).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn get_avatar(
    State(st): State<Arc<AppState>>,
    AxPath(wxid): AxPath<String>,
) -> Response {
    let guard = st.db.read().unwrap();
    let Some(db) = guard.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Ok(Some(bytes)) = db.get_avatar_buffer(&wxid)
        && !bytes.is_empty()
    {
        let mime = match wx_decrypt::detect_image_format(&bytes) {
            wx_decrypt::ImageFormat::Png => "image/png",
            wx_decrypt::ImageFormat::Gif => "image/gif",
            wx_decrypt::ImageFormat::Webp => "image/webp",
            _ => "image/jpeg",
        };
        return ([(header::CONTENT_TYPE, mime)], bytes).into_response();
    }
    StatusCode::NOT_FOUND.into_response()
}

#[derive(Deserialize)]
struct MsgQuery {
    start: Option<i64>,
    end: Option<i64>,
    offset: Option<usize>,
    limit: Option<usize>,
}

async fn list_messages(
    State(st): State<Arc<AppState>>,
    AxPath(wxid): AxPath<String>,
    Query(q): Query<MsgQuery>,
) -> Response {
    let guard = st.db.read().unwrap();
    let Some(db) = guard.as_ref() else {
        return Json(json!({ "total": 0, "items": [] })).into_response();
    };
    let tr = if q.start.is_some() || q.end.is_some() {
        Some(TimeRange {
            start: q.start,
            end: q.end,
        })
    } else {
        None
    };
    match db.get_messages(&wxid, tr) {
        Ok(all) => {
            let total = all.len();
            let offset = q.offset.unwrap_or(0);
            let limit = q.limit.unwrap_or(200).min(2000);
            let items: Vec<_> = all.into_iter().skip(offset).take(limit).collect();
            Json(json!({ "total": total, "items": items })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    wxid: Option<String>,
    limit: Option<usize>,
}

async fn search_messages(
    State(st): State<Arc<AppState>>,
    Query(q): Query<SearchQuery>,
) -> Response {
    let guard = st.db.read().unwrap();
    let Some(db) = guard.as_ref() else {
        return Json(json!([])).into_response();
    };
    match db.get_messages_by_keyword(q.wxid.as_deref(), &q.q, None, q.limit.unwrap_or(100)) {
        Ok(items) => Json(items).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn contact_analytics(
    State(st): State<Arc<AppState>>,
    AxPath(wxid): AxPath<String>,
) -> Response {
    let guard = st.db.read().unwrap();
    let Some(db) = guard.as_ref() else {
        return (StatusCode::BAD_REQUEST, "database not loaded").into_response();
    };
    match db.get_messages(&wxid, None) {
        Ok(msgs) => {
            let report = wx_db::generate_annual_report(&msgs, None, None);
            Json(report).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct ExportReq {
    wxid: String,
    format: String,
    out_dir: Option<String>,
    start: Option<i64>,
    end: Option<i64>,
}

async fn run_export(State(st): State<Arc<AppState>>, Json(req): Json<ExportReq>) -> Response {
    let fmt = match req.format.to_lowercase().as_str() {
        "txt" => ExportFormat::Txt,
        "ai-txt" => ExportFormat::AiTxt,
        "csv" => ExportFormat::Csv,
        "md" | "markdown" => ExportFormat::Markdown,
        "json" => ExportFormat::Json,
        "html" => ExportFormat::Html,
        "xlsx" => ExportFormat::Xlsx,
        "docx" => ExportFormat::Docx,
        "pdf" => ExportFormat::Pdf,
        other => return (StatusCode::BAD_REQUEST, format!("unknown format: {other}")).into_response(),
    };
    let cfg = st.config.read().unwrap().clone();
    let guard = st.db.read().unwrap();
    let Some(db) = guard.as_ref() else {
        return (StatusCode::BAD_REQUEST, "database not loaded").into_response();
    };

    let contact = db
        .get_contact_by_username(&req.wxid)
        .ok()
        .flatten()
        .unwrap_or_else(|| Contact {
            wxid: req.wxid.clone(),
            nickname: req.wxid.clone(),
            ..Contact::default()
        });
    let tr = if req.start.is_some() || req.end.is_some() {
        Some(TimeRange {
            start: req.start,
            end: req.end,
        })
    } else {
        None
    };
    let msgs = match db.get_messages(&req.wxid, tr) {
        Ok(m) => m,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let group_members = if contact.is_chatroom() {
        db.get_chatroom_members(&contact.wxid).unwrap_or_default()
    } else {
        Vec::new()
    };

    let res_dir = PathBuf::from(&cfg.resources_dir);
    let tpl = res_dir.join("template.html");
    let pdf_tpl = res_dir.join("pdf_template.html");
    let opts = ExportOptions {
        output_dir: PathBuf::from(req.out_dir.unwrap_or(cfg.output_dir)),
        time_range: tr,
        template_html_path: tpl.exists().then_some(tpl),
        pdf_template_html_path: pdf_tpl.exists().then_some(pdf_tpl),
        group_members,
        ..ExportOptions::default()
    };

    match export_messages(fmt, &contact, &msgs, &opts) {
        Ok(path) => Json(json!({
            "ok": true,
            "path": path.display().to_string(),
            "count": msgs.len()
        }))
        .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn detect_wechat(State(st): State<Arc<AppState>>) -> Response {
    let cfg = st.config.read().unwrap().clone();
    let vlist = PathBuf::from(&cfg.resources_dir).join("version_list.json");
    let vlist_opt = vlist.exists().then_some(vlist.as_path());
    match wx_decrypt::discover_wechat_processes(vlist_opt) {
        Ok(list) => Json(list).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct DecryptDbReq {
    version: String,
    key: String,
    src_dir: String,
    dest_dir: String,
}

async fn api_decrypt_db(Json(req): Json<DecryptDbReq>) -> Response {
    let res = if req.version.eq_ignore_ascii_case("v4") {
        wx_decrypt::decrypt_db_dir_v4(&req.key, &req.src_dir, &req.dest_dir)
    } else {
        wx_decrypt::decrypt_db_dir_v3(&req.key, &req.src_dir, &req.dest_dir)
    };
    match res {
        Ok(report) => Json(report).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct DecryptDatReq {
    src_dir: String,
    dest_dir: String,
    xor_key: Option<u8>,
}

async fn api_decrypt_dat(Json(req): Json<DecryptDatReq>) -> Response {
    match wx_decrypt::batch_decode_dat_dir(&req.src_dir, &req.dest_dir, req.xor_key) {
        Ok(report) => Json(report).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct MergeReq {
    src_dir: String,
}

async fn api_merge_db(State(st): State<Arc<AppState>>, Json(req): Json<MergeReq>) -> Response {
    let mut guard = st.db.write().unwrap();
    let Some(db) = guard.as_mut() else {
        return (StatusCode::BAD_REQUEST, "database not loaded").into_response();
    };
    match db.merge_from(Path::new(&req.src_dir)) {
        Ok(rows) => Json(json!({ "ok": true, "inserted_rows": rows })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct AiChatReq {
    wxid: Option<String>,
    prompt: String,
    context_limit: Option<usize>,
}

#[derive(Serialize)]
struct AiChatResp {
    reply: String,
}

async fn api_ai_chat(State(st): State<Arc<AppState>>, Json(req): Json<AiChatReq>) -> Response {
    let cfg = st.config.read().unwrap().clone();
    if cfg.openai_api_key.is_empty() {
        return (StatusCode::BAD_REQUEST, "请先在设置中配置 OpenAI API Key").into_response();
    }

    let mut context_snippet = String::new();
    if let Some(wxid) = &req.wxid
        && let Some(db) = st.db.read().unwrap().as_ref()
        && let Ok(msgs) = db.get_messages(wxid, None)
    {
        let take_n = req.context_limit.unwrap_or(40);
        let tail: Vec<String> = msgs
            .iter()
            .rev()
            .take(take_n)
            .rev()
            .map(|m| format!("[{}] {}: {}", m.str_time, m.display_name, m.to_text()))
            .collect();
        context_snippet = tail.join("\n");
    }

    let url = format!(
        "{}/chat/completions",
        cfg.openai_base_url.trim_end_matches('/')
    );
    let body = json!({
        "model": cfg.openai_model,
        "messages": [
            { "role": "system", "content": format!("你是一个微信聊天记录分析助手。以下是最近聊天上下文：\n{context_snippet}") },
            { "role": "user", "content": req.prompt }
        ]
    });

    let client = reqwest::Client::new();
    match client
        .post(&url)
        .bearer_auth(&cfg.openai_api_key)
        .json(&body)
        .send()
        .await
    {
        Ok(resp) => match resp.json::<serde_json::Value>().await {
            Ok(v) => {
                let reply = v["choices"][0]["message"]["content"]
                    .as_str()
                    .unwrap_or("(无返回内容)")
                    .to_string();
                Json(AiChatResp { reply }).into_response()
            }
            Err(e) => (StatusCode::BAD_GATEWAY, e.to_string()).into_response(),
        },
        Err(e) => (StatusCode::BAD_GATEWAY, e.to_string()).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn health_and_index_endpoints_work() {
        let tmp = std::env::temp_dir().join(format!("memotrace_web_cfg_{}.json", std::process::id()));
        let state = Arc::new(AppState::new(tmp.clone(), None));
        let app = build_router(state);

        let resp = app
            .clone()
            .oneshot(Request::builder().uri("/api/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let html_resp = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(html_resp.status(), StatusCode::OK);
        let _ = std::fs::remove_file(tmp);
    }
}
