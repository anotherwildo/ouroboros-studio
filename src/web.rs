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
use std::sync::Arc;
use std::time::Duration;

pub type Shared = Arc<Mutex<Studio>>;

const PAGE: &str = include_str!("../web/index.html");

pub async fn serve(studio: Shared, port: u16, bind: &str) -> std::io::Result<()> {
    // one poller reads the audio thread's reports for everyone
    let poll = studio.clone();
    tokio::spawn(async move {
        let mut t = tokio::time::interval(Duration::from_millis(33));
        loop {
            t.tick().await;
            poll.lock().poll();
        }
    });
    let app = Router::new()
        .route("/", get(|| async { Html(PAGE) }))
        .route("/api/state", get(state))
        .route("/api/action", post(action))
        .route("/api/upload", post(upload))
        .route("/ws", get(ws))
        .with_state(studio);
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
}

/// Save an uploaded capture (.nam) or IR (.wav) into the library.
async fn upload(State(s): State<Shared>, Query(q): Query<Up>, body: Bytes) -> impl IntoResponse {
    let (dir, ext) = match q.kind.as_str() {
        "nam" => ("nam", "nam"),
        "ir" => ("irs", "wav"),
        _ => return (StatusCode::BAD_REQUEST, "kind must be nam or ir".to_string()),
    };
    let base: String = std::path::Path::new(&q.name)
        .file_stem()
        .map(|x| x.to_string_lossy().chars().filter(|c| c.is_alphanumeric() || " -_.".contains(*c)).collect())
        .unwrap_or_default();
    if base.trim().is_empty() || body.len() > 64 << 20 {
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
