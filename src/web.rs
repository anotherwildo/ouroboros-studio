//! The web UI server: the page, a WebSocket that streams state and live
//! readings (~30 a second), actions back, and uploads for captures and IRs.

use crate::studio::Studio;
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub type Shared = Arc<Mutex<Studio>>;

const PAGE: &str = include_str!("../web/index.html");

/// What `/api/hello` answers, so a second copy can tell it's the studio on the port.
pub const HELLO: &str = "ouroboros-studio";

/// The page and its API. Call it once, inside the runtime that serves it.
pub fn app(studio: Shared) -> Router {
    // one poller reads the audio thread's reports for everyone
    let poll = studio.clone();
    tokio::spawn(async move {
        let mut t = tokio::time::interval(Duration::from_millis(33));
        loop {
            t.tick().await;
            poll.lock().poll();
        }
    });
    Router::new()
        .route("/", get(|| async { Html(PAGE) }))
        .route("/api/hello", get(|| async { HELLO }))
        .route("/api/state", get(state))
        .route("/api/action", post(action))
        .route("/api/upload", post(upload).layer(axum::extract::DefaultBodyLimit::max(256 << 20)))
        .route("/api/sound_preview", get(sound_preview))
        .route("/api/song.mid", get(song_mid))
        .route("/api/mid_import", post(mid_import).layer(axum::extract::DefaultBodyLimit::max(16 << 20)))
        .route("/api/wave", get(wave))
        .route("/api/wave.wav", get(wave_wav))
        .route("/api/wave_import", post(wave_import).layer(axum::extract::DefaultBodyLimit::max(256 << 20)))
        .route("/ws", get(ws))
        .route("/api/tutor/status", get(tutor_status))
        .route("/api/tutor/chat", post(tutor_chat))
        .with_state(studio)
}

pub async fn serve(studio: Shared, port: u16, bind: &str) -> std::io::Result<()> {
    let app = app(studio);
    let listener = tokio::net::TcpListener::bind((bind, port)).await?;
    eprintln!("Ouroboros Studio is at http://{}:{port}", if bind == "0.0.0.0" { "localhost" } else { bind });
    axum::serve(listener, app).await
}

async fn state(State(s): State<Shared>) -> impl IntoResponse {
    Json(s.lock().state_json())
}

async fn action(State(s): State<Shared>, Json(a): Json<Value>) -> impl IntoResponse {
    let mut st = s.lock();
    match st.action(&a) {
        Ok(()) => (StatusCode::OK, Json(json!({"ok": true}))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": e}))),
    }
}

#[derive(Deserialize)]
struct Up {
    kind: String,
    name: String,
    /// Sounds: the instrument folder to put the file in ("My Piano").
    #[serde(default)]
    folder: Option<String>,
}

fn clean(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric() || " -_.#".contains(*c)).collect::<String>().trim().trim_matches('.').to_string()
}

/// The song as a standard MIDI file.
async fn song_mid(State(s): State<Shared>) -> impl IntoResponse {
    let st = s.lock();
    let name: String = st.s.song.name.chars().filter(|c| c.is_alphanumeric() || " -_".contains(*c)).collect();
    let name = if name.trim().is_empty() { "Song".to_string() } else { name.trim().to_string() };
    (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "audio/midi".to_string()), (axum::http::header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}.mid\""))],
        st.song_midi(),
    )
}

#[derive(Deserialize)]
struct MidQ {
    name: String,
}

/// A MIDI file becomes the composer's song.
async fn mid_import(State(s): State<Shared>, Query(q): Query<MidQ>, body: Bytes) -> impl IntoResponse {
    let name = std::path::Path::new(&q.name).file_stem().map(|x| x.to_string_lossy().to_string()).unwrap_or_else(|| "Imported".into());
    match s.lock().import_midi(&body, &name) {
        Ok(()) => (StatusCode::OK, "ok".to_string()),
        Err(e) => (StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
struct PreviewQ {
    file: String,
}

/// A sample from a sound, for the library's preview button.
async fn sound_preview(State(s): State<Shared>, Query(q): Query<PreviewQ>) -> impl IntoResponse {
    let home = s.lock().home.clone();
    let root = home.join("sounds");
    let p = home.join(&q.file);
    let ok = !q.file.contains("..") && q.file.starts_with("sounds/");
    let wav = ok.then(|| ouroboros_pedals::sampler::preview_sample(&p)).flatten().filter(|w| w.starts_with(&root));
    match wav.and_then(|w| std::fs::read(w).ok()) {
        Some(b) => (StatusCode::OK, [(axum::http::header::CONTENT_TYPE, "audio/wav")], b),
        None => (StatusCode::NOT_FOUND, [(axum::http::header::CONTENT_TYPE, "text/plain")], b"no preview".to_vec()),
    }
}

/// Save an uploaded capture (.nam) or IR (.wav) into the library.
async fn upload(State(s): State<Shared>, Query(q): Query<Up>, body: Bytes) -> impl IntoResponse {
    let lower = q.name.to_lowercase();
    let (dir, ext) = match q.kind.as_str() {
        "nam" => ("nam".to_string(), "nam"),
        "ir" => ("irs".to_string(), "wav"),
        // a sound: a WAV or an SFZ, loose or in an instrument folder
        "sound" => {
            let ext = if lower.ends_with(".sfz") { "sfz" } else if lower.ends_with(".sf2") { "sf2" } else if lower.ends_with(".wav") { "wav" } else { return (StatusCode::BAD_REQUEST, "Sounds are WAV, SFZ or SF2 files".to_string()) };
            let folder = q.folder.as_deref().map(clean).filter(|f| !f.is_empty());
            let dir = match folder {
                Some(f) => format!("sounds/{f}"),
                None => "sounds".to_string(),
            };
            let _ = std::fs::create_dir_all(s.lock().home.join(&dir));
            (dir, ext)
        }
        _ => return (StatusCode::BAD_REQUEST, "kind must be nam, ir or sound".to_string()),
    };
    let dir = dir.as_str();
    let base: String = std::path::Path::new(&q.name)
        .file_stem()
        .map(|x| x.to_string_lossy().chars().filter(|c| c.is_alphanumeric() || " -_.#".contains(*c)).collect())
        .unwrap_or_default();
    if base.trim().is_empty() || body.len() > 200 << 20 {
        return (StatusCode::BAD_REQUEST, "bad file".to_string());
    }
    let mut st = s.lock();
    let path = st.home.join(dir).join(format!("{}.{ext}", base.trim()));
    match std::fs::write(&path, &body) {
        Ok(()) => {
            st.version += 1;
            (StatusCode::OK, format!("{dir}/{}.{ext}", base.trim()))
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct WaveQ {
    room: u32,
    track: usize,
    #[serde(default)]
    n: Option<usize>,
    #[serde(default)]
    start: Option<usize>,
    #[serde(default)]
    end: Option<usize>,
}

/// A loop's waveform for the editor.
async fn wave(State(s): State<Shared>, Query(q): Query<WaveQ>) -> impl IntoResponse {
    match s.lock().wave_json(q.room, q.track, q.n.unwrap_or(1600)) {
        Ok(v) => (StatusCode::OK, Json(v)),
        // an empty or busy loop is an answer, not a failure
        Err(e) => (StatusCode::OK, Json(json!({"error": e}))),
    }
}

/// A loop, or the selected part of it, as a WAV download.
async fn wave_wav(State(s): State<Shared>, Query(q): Query<WaveQ>) -> axum::response::Response {
    let st = s.lock();
    let name = {
        let r = st.s.rooms.iter().find(|r| r.id == q.room).map(|r| r.name.clone()).unwrap_or_default();
        let clean: String = r.chars().filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-').collect();
        format!("{} loop {}.wav", clean.trim(), q.track + 1)
    };
    match st.wave_wav(q.room, q.track, q.start.unwrap_or(0), q.end.unwrap_or(0)) {
        Ok(b) => (
            StatusCode::OK,
            [("content-type", "audio/wav".to_string()), ("content-disposition", format!("attachment; filename=\"{name}\""))],
            b,
        )
            .into_response(),
        Err(e) => (StatusCode::CONFLICT, e).into_response(),
    }
}

/// Load an uploaded WAV into a loop.
async fn wave_import(State(s): State<Shared>, Query(q): Query<WaveQ>, body: Bytes) -> impl IntoResponse {
    if body.len() > 256 << 20 {
        return (StatusCode::BAD_REQUEST, "That file is too big (256 MB at most)".to_string());
    }
    match s.lock().wave_import(q.room, q.track, &body) {
        Ok(()) => (StatusCode::OK, "ok".to_string()),
        Err(e) => (StatusCode::BAD_REQUEST, e),
    }
}

async fn ws(State(s): State<Shared>, up: WebSocketUpgrade) -> impl IntoResponse {
    up.on_upgrade(move |sock| client(sock, s))
}

async fn client(sock: WebSocket, s: Shared) {
    let (mut tx, mut rx) = sock.split();
    let s2 = s.clone();
    let (err_tx, mut err_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    // actions from this browser
    let reader = tokio::spawn(async move {
        while let Some(Ok(m)) = rx.next().await {
            if let Message::Text(t) = m {
                if let Ok(a) = serde_json::from_str::<Value>(&t) {
                    if let Err(e) = s2.lock().action(&a) {
                        let _ = err_tx.send(e);
                    }
                }
            }
        }
    });
    let mut seen = 0u64;
    let mut t = tokio::time::interval(Duration::from_millis(33));
    loop {
        t.tick().await;
        let (state, live) = {
            let st = s.lock();
            let state = (st.version != seen).then(|| {
                seen = st.version;
                st.state_json()
            });
            (state, st.live_json())
        };
        if let Some(v) = state {
            if tx.send(Message::Text(json!({"state": v}).to_string())).await.is_err() {
                break;
            }
        }
        while let Ok(e) = err_rx.try_recv() {
            let _ = tx.send(Message::Text(json!({"error": e}).to_string())).await;
        }
        if tx.send(Message::Text(live.to_string())).await.is_err() {
            break;
        }
        if reader.is_finished() {
            break;
        }
    }
    reader.abort();
    let _: HashMap<(), ()> = HashMap::new();
    let _ = header::CONTENT_TYPE;
}

// ------------------------------------------------------------------ tutor
// The page's Tutor panel: a local AI (Ollama) that teaches how to use the
// studio from the README and this map of the page. Optional; see tutor.rs.

const TUTOR_MAP: &str = "- Header: Ouroboros Studio, the room tabs (one room per instrument, + adds a room), the Sounds button (the sound library: instruments for the Sampler pedal, made from SFZ files or WAV recordings named by note), the MIDI button (MIDI routes), Tempo with Tap, the Out meters and the connection status\n- Each room: its pedalboard (reorderable chain of pedals, amps/cabs and plugins), the acoustic space, and its loops\n- Bottom dock: the expression pedal, the pedal tabs (one per expression pedal, + adds one) and their targets\n- Uploads: captures (NAM) and IRs can be uploaded from the page";

#[derive(Deserialize)]
struct TutorTurn {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct TutorAsk {
    question: String,
    #[serde(default)]
    history: Vec<TutorTurn>,
    #[serde(default)]
    model: String,
}

async fn tutor_status() -> impl IntoResponse {
    let st = tokio::task::spawn_blocking(crate::tutor::status).await.unwrap_or_default();
    Json(json!({"available": st.available, "models": st.models, "model": st.model}))
}

async fn tutor_chat(Json(a): Json<TutorAsk>) -> axum::response::Response {
    let question = a.question.trim().to_string();
    if question.is_empty() {
        return (StatusCode::BAD_REQUEST, "Ask a question").into_response();
    }
    let history: Vec<(bool, String)> = a
        .history
        .into_iter()
        .filter(|t| t.role == "user" || t.role == "assistant")
        .map(|t| (t.role == "user", t.content))
        .collect();
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(64);
    tokio::task::spawn_blocking(move || {
        use crate::tutor::{self, Event};
        let st = tutor::status();
        let model = tutor::pick(&st.models, &a.model);
        if model.is_empty() {
            let _ = tx.blocking_send(json!({"error": "Ollama isn't running, or has no models"}).to_string() + "\n");
            return;
        }
        let _ = tx.blocking_send(json!({"model": model}).to_string() + "\n");
        let sections = tutor::split_sections(tutor::MANUAL);
        let msgs = tutor::build_messages("Ouroboros Studio", TUTOR_MAP, &sections, &history, &question);
        let stop = Arc::new(AtomicBool::new(false));
        let gone = stop.clone();
        tutor::chat(msgs, model, stop, |e| {
            let line = match e {
                Event::Piece(t) => json!({"t": t}),
                Event::Error(e) => json!({"error": e}),
                Event::Done => json!({"done": true}),
            };
            // the page closed or pressed Stop: stop asking Ollama
            if tx.blocking_send(line.to_string() + "\n").is_err() {
                gone.store(true, Ordering::Relaxed);
            }
        });
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|l| (Ok::<_, std::convert::Infallible>(Bytes::from(l)), rx))
    });
    (
        [(header::CONTENT_TYPE, "application/x-ndjson"), (header::CACHE_CONTROL, "no-store")],
        axum::body::Body::from_stream(stream),
    )
        .into_response()
}
