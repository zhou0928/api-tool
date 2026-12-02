// 接口调试桌面版：把 server.mjs 的 HTTP API 用 axum 原样搬进 Tauri 进程，
// 前端 index.html 编译期嵌入、零改动。数据落在应用数据目录，首次启动用项目内 data.json 播种。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use axum::{
    extract::{DefaultBodyLimit, State},
    http::{header, StatusCode},
    middleware::{self},
    response::{Html, IntoResponse},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::Mutex};
use tokio_util::sync::CancellationToken;

const INDEX_HTML: &str = include_str!("../../../index.html");
const SEED_DATA: &str = include_str!("../../../data.example.json");
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const SKIP: [&str; 7] = ["host", "content-length", "connection", "accept-encoding", "origin", "referer", "user-agent"];

struct AppState {
    cancels: Mutex<HashMap<String, CancellationToken>>,
    data_path: PathBuf,
    state_write: Mutex<()>,
}

fn client() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| reqwest::Client::builder().build().expect("reqwest client"))
}

// 只允许本机访问：防浏览器里恶意网页把本机当内网跳板
fn local_authority(host: &str, port: u16) -> bool {
    ["127.0.0.1", "localhost"].iter().any(|local|
        if port == 80 { host == *local } else { host == format!("{local}:{port}") }
    )
}

/// 耗时统计：返回 (avg, min, p95, max)；空样本全为 0
fn stats(mut ms: Vec<u64>) -> (u64, u64, u64, u64) {
    if ms.is_empty() {
        return (0, 0, 0, 0);
    }
    ms.sort_unstable();
    let avg = (ms.iter().sum::<u64>() as f64 / ms.len() as f64).round() as u64;
    let idx = ((ms.len() as f64 * 0.95) as usize).min(ms.len() - 1);   // 夹紧，防越界
    (avg, ms[0], ms[idx], ms[ms.len() - 1])
}

async fn local_guard(State(port): State<u16>, req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default().to_ascii_lowercase();
    let origin_ok = req.headers().get(header::ORIGIN)
        .is_none_or(|origin| origin.as_bytes() == format!("http://{host}").as_bytes());
    let mut response = if local_authority(&host, port) && origin_ok {
        next.run(req).await
    } else {
        (StatusCode::FORBIDDEN, Json(json!({"error": "非法来源，仅允许同源访问"}))).into_response()
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff"));
    headers.insert(header::X_FRAME_OPTIONS, header::HeaderValue::from_static("DENY"));
    response
}

fn default_state() -> Value {
    json!({"env": {}, "envs": null, "envActive": "", "draft": null, "collections": [], "history": []})
}

async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn read_state(path: &Path) -> Result<Value, ()> {
    let mut state = default_state();
    match tokio::fs::read_to_string(path).await {
        Ok(content) => {
            let saved: Value = serde_json::from_str(&content).map_err(|_| ())?;
            for (key, value) in saved.as_object().ok_or(())? {
                state[key] = value.clone();
            }
            if !state["collections"].is_array() || !state["history"].is_array() {
                return Err(());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(_) => return Err(()),
    }
    Ok(state)
}

type StateError = (StatusCode, Json<Value>);

fn state_error() -> StateError {
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "无法读写本地数据，请检查数据文件和权限"})))
}

async fn state_get(State(st): State<Arc<AppState>>) -> Result<Json<Value>, StateError> {
    read_state(&st.data_path).await.map(Json).map_err(|_| state_error())
}

async fn state_post(State(st): State<Arc<AppState>>, Json(body): Json<Value>) -> Result<Json<Value>, StateError> {
    let mut next = default_state();
    for k in ["env", "envs", "envActive", "draft", "collections", "history"] {
        if let Some(val) = body.get(k) {
            next[k] = val.clone();
        }
    }
    if !body.is_object() || !next["collections"].is_array() || !next["history"].is_array() {
        return Err((StatusCode::BAD_REQUEST, Json(json!({"error": "状态数据格式不正确"}))));
    }
    next["history"].as_array_mut().unwrap().truncate(200);
    next["savedAt"] = json!(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    );
    // 让事务持锁写完，不因浏览器提前断开而和下一次保存交错。
    tokio::spawn(async move {
        let _lock = st.state_write.lock().await;
        read_state(&st.data_path).await.map_err(|_| state_error())?;
        let tmp = st.data_path.with_extension(format!("json.{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec_pretty(&next).map_err(|_| state_error())?;
        if tokio::fs::write(&tmp, bytes).await.is_err() || tokio::fs::rename(&tmp, &st.data_path).await.is_err() {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(state_error());
        }
        Ok(Json(next))
    }).await.map_err(|_| state_error())?
}

async fn abort_req(State(st): State<Arc<AppState>>, Json(body): Json<Value>) -> Json<Value> {
    if let Some(id) = body["id"].as_str() {
        if let Some(t) = st.cancels.lock().await.remove(id) {
            t.cancel();
        }
    }
    Json(json!({"ok": true}))
}

#[axum::debug_handler]
async fn api_send(State(st): State<Arc<AppState>>, Json(body): Json<Value>) -> Json<Value> {
    Json(send_once(&st, &body, None).await)
}

#[axum::debug_handler]
async fn api_batch(State(st): State<Arc<AppState>>, Json(body): Json<Value>) -> Json<Value> {
    Json(send_batch(st, &body).await)
}

#[derive(Default)]
struct BatchResponses {
    ms: Vec<u64>,
    fail: usize,
    errors: Vec<String>,
    status_classes: [usize; 5],
    truncated_responses: usize,
    last: Value,
}

impl BatchResponses {
    fn record(&mut self, result: Value) {
        if let Some(error) = result["error"].as_str() {
            self.fail += 1;
            if self.errors.len() < 3 && !self.errors.iter().any(|e| e == error) {
                self.errors.push(error.to_owned());
            }
        } else {
            let class = result["status"].as_u64().unwrap_or(0) / 100;
            self.status_classes[match class { 2..=5 => (class - 2) as usize, _ => 4 }] += 1;
            self.ms.push(result["ms"].as_u64().unwrap_or(0));
            if result["truncated"] == true {
                self.truncated_responses += 1;
            }
            self.last = result;
        }
    }
}

// 批量发送：在服务端扇出，绕开浏览器「同源最多 6 个并发连接」的限制
async fn send_batch(st: Arc<AppState>, body: &Value) -> Value {
    let times = body["times"].as_u64().unwrap_or(1).clamp(1, 1000);
    let conc = body["concurrency"].as_u64().unwrap_or(1).clamp(1, 200);
    let id = body["id"].as_str().unwrap_or_default().to_string();
    let token = CancellationToken::new();
    if !id.is_empty() {
        st.cancels.lock().await.insert(id.clone(), token.clone());
    }
    let t0 = Instant::now();
    let counter = Arc::new(Mutex::new(0u64));
    let results = Arc::new(Mutex::new(BatchResponses::default()));
    let mut handles = Vec::new();
    for _ in 0..conc.min(times) {
        let stc = st.clone();
        let b = body.clone();
        let tk = token.clone();
        let c = counter.clone();
        let rs = results.clone();
        let idc = id.clone();
        handles.push(tauri::async_runtime::spawn(async move {
            loop {
                if tk.is_cancelled() {
                    return;
                }
                let i = {
                    let mut g = c.lock().await;
                    if *g >= times {
                        return;
                    }
                    *g += 1;
                    *g
                };
                let mut one = b.clone();
                if let Some(o) = one.as_object_mut() {
                    o.insert("id".into(), json!(format!("{idc}:{i}")));
                }
                let r = send_once(&stc, &one, Some(tk.clone())).await;
                rs.lock().await.record(r);
            }
        }));
    }
    for h in handles {
        let _ = h.await;
    }
    if !id.is_empty() {
        st.cancels.lock().await.remove(&id);
    }
    let mut results = results.lock().await;
    let ok = results.ms.len();
    let (avg, min, p95, max) = stats(std::mem::take(&mut results.ms));
    let [http2, http3, http4, http5, other] = results.status_classes;
    json!({
        "aborted": token.is_cancelled(),
        "times": times,
        "concurrency": conc,
        "wall": t0.elapsed().as_millis() as u64,
        "ok": ok,
        "fail": results.fail,
        "statusClasses": {"2xx": http2, "3xx": http3, "4xx": http4, "5xx": http5, "other": other},
        "truncatedResponses": results.truncated_responses,
        "avg": avg,
        "min": min,
        "p95": p95,
        "max": max,
        "errors": std::mem::take(&mut results.errors),
        "last": std::mem::take(&mut results.last),
    })
}

async fn send_once(st: &AppState, body: &Value, ext: Option<CancellationToken>) -> Value {
    let t0 = Instant::now();
    let err = |e: String| json!({ "error": e });

    let url = match body["url"].as_str() {
        Some(u) if u.starts_with("http://") || u.starts_with("https://") => u,
        _ => return err("URL 必须是 http/https 绝对地址".into()),
    };
    let method = body["method"].as_str().unwrap_or("GET").to_uppercase();
    let m: reqwest::Method = match method.parse() {
        Ok(m) => m,
        Err(_) => return err(format!("不支持的 method：{method}")),
    };
    let secs = body["timeout"].as_f64().unwrap_or(30.0).clamp(0.05, 600.0);
    let id = body["id"].as_str().unwrap_or_default().to_string();

    let token = ext.map(|parent| parent.child_token()).unwrap_or_default();

    let mut req = client().request(m, url).timeout(Duration::from_secs_f64(secs));
    let mut header_err: Option<String> = None;
    if let Some(hs) = body["headers"].as_object() {
        let mut hmap = reqwest::header::HeaderMap::new();
        for (k, v) in hs {
            if SKIP.contains(&k.to_lowercase().as_str()) {
                continue;
            }
            let val = v.as_str().unwrap_or_default();
            match (
                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                reqwest::header::HeaderValue::from_str(val),
            ) {
                (Ok(a), Ok(b)) => {
                    hmap.insert(a, b);
                }
                _ => {
                    header_err = Some(format!(
                        "请求头「{k}」含非法字符，HTTP 头名称只能是 ASCII，值只能是 Latin-1"
                    ));
                    break;
                }
            }
        }
        req = req.headers(hmap);
    }
    if let Some(e) = header_err {
        return err(e);
    }
    if !["GET", "HEAD"].contains(&method.as_str()) {
        let b = body["body"].as_str().unwrap_or_default();
        if !b.is_empty() {
            req = req.body(b.to_string());
        }
    }

    if !id.is_empty() {
        st.cancels.lock().await.insert(id.clone(), token.clone());
    }
    let request = async {
        let mut res = req.send().await?;
        let status = res.status().as_u16();
        let status_text = res.status().canonical_reason().unwrap_or("").to_string();
        let final_url = res.url().to_string();
        let ct = res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let mut headers = serde_json::Map::new();
        for (k, v) in res.headers() {
            headers.insert(k.to_string(), json!(v.to_str().unwrap_or("")));
        }
        let mut bytes = Vec::new();
        let mut size = 0;
        while let Some(chunk) = res.chunk().await? {
            size += chunk.len();
            if size > MAX_RESPONSE_BYTES {
                break;
            }
            bytes.extend_from_slice(&chunk);
        }
        drop(res);
        let truncated = size > MAX_RESPONSE_BYTES;
        let media = ct.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        let subtype = media.split_once('/').map(|(_, sub)| sub).unwrap_or_default();
        let is_text = media.starts_with("text/")
            || matches!(subtype, "json" | "xml" | "javascript" | "x-javascript" | "html" | "csv")
            || subtype.ends_with("+json")
            || subtype.ends_with("+xml");
        let body_s = if truncated {
            format!("响应体超过 {} MiB，已停止读取，无法下载完整内容。", MAX_RESPONSE_BYTES / (1024 * 1024))
        } else if is_text || bytes.is_empty() {
            String::from_utf8_lossy(&bytes).to_string()
        } else {
            format!("[二进制 {} 字节，content-type: {ct}]", bytes.len())
        };
        let mut response = json!({
            "status": status,
            "statusText": status_text,
            "headers": headers,
            "body": body_s,
            "size": size,
            "ms": t0.elapsed().as_millis() as u64,
            "finalUrl": final_url,
        });
        if truncated {
            // size 是已读字节数，不是总长度。
            response["truncated"] = json!(true);
            response["bodyEncoding"] = json!("unavailable");
        } else if !is_text && !bytes.is_empty() {
            response["bodyEncoding"] = json!("base64");
            response["bodyBase64"] = Value::String(STANDARD.encode(&bytes));
        }
        Ok::<_, reqwest::Error>(response)
    };
    let result = tokio::select! {
        _ = token.cancelled() => err("已取消".into()),
        result = request => match result {
            Ok(response) => response,
            Err(e) if e.is_timeout() => err(format!("请求超过 {secs}s，已中断。可在发送按钮左侧调整超时秒数")),
            Err(e) if e.is_connect() => err("连不上目标（检查地址/端口/网络）".into()),
            Err(e) => err(e.without_url().to_string()),
        },
    };
    if !id.is_empty() {
        st.cancels.lock().await.remove(&id);
    }
    result
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            use tauri::Manager;

            let app_data = app.path().app_data_dir()?;
            std::fs::create_dir_all(&app_data)?;
            // 开发模式直接用项目里的 data.json（和 node 版共享数据）；打包版用应用数据目录
            let mut data_path = app_data.join("data.json");
            if cfg!(debug_assertions) {
                let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data.json");
                if dev.exists() {
                    data_path = dev;
                }
            }
            if !data_path.exists() {
                std::fs::write(&data_path, SEED_DATA)?;
            }
            let state = Arc::new(AppState {
                cancels: Mutex::new(HashMap::new()),
                data_path,
                state_write: Mutex::new(()),
            });

            // 8799 被占（比如 node 版在跑）就退到随机端口，两者可并存
            let listener = match tauri::async_runtime::block_on(TcpListener::bind("127.0.0.1:8799")) {
                Ok(l) => l,
                Err(_) => tauri::async_runtime::block_on(TcpListener::bind("127.0.0.1:0"))
                    .map_err(|e| e.to_string())?,
            };
            let port = listener.local_addr().map_err(|e| e.to_string())?.port();

            let router = Router::new()
                .route("/", get(index))
                .route("/api/send", post(api_send))
                .route("/api/batch", post(api_batch))
                .route("/api/abort", post(abort_req))
                .route("/api/state", get(state_get).post(state_post))
                .with_state(state)
                .layer(DefaultBodyLimit::max(20 * 1024 * 1024))
                .layer(middleware::from_fn_with_state(port, local_guard));
            tauri::async_runtime::spawn(async move {
                let _ = axum::serve(listener, router).await;
            });

            let url = tauri::Url::parse(&format!("http://127.0.0.1:{port}")).expect("本地地址解析失败");
            let win = tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::External(url))
                .title("接口调试")
                .inner_size(1200.0, 760.0)
                .min_inner_size(960.0, 600.0)
                .transparent(true)
                .build()?;

            // macOS 毛玻璃：让窗口底色透出系统模糊，CSS 那边用半透明面板配合
            #[cfg(target_os = "macos")]
            {
                use window_vibrancy::{apply_vibrancy, NSVisualEffectMaterial};
                let _ = apply_vibrancy(&win, NSVisualEffectMaterial::UnderWindowBackground, None, Some(11.0));
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn batch_and_single_return_expected_response_details() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let counter = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route("/", get(move || {
            let pos = counter.fetch_add(1, Ordering::Relaxed);
            async move {
                let code = [200, 304, 404, 503][pos % 4];
                (StatusCode::from_u16(code).unwrap(), [(header::CONTENT_TYPE, "application/octet-stream")], vec![0u8, 1, 127, 128, 255])
            }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let upstream = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
        let st = Arc::new(AppState { cancels: Mutex::new(HashMap::new()), data_path: PathBuf::new(), state_write: Mutex::new(()) });
        let batch = send_batch(st.clone(), &json!({"url": url, "times": 4, "concurrency": 1, "timeout": 2})).await;
        let single = send_once(&st, &json!({"url": url, "timeout": 2}), None).await;
        upstream.abort();
        assert_eq!(batch["statusClasses"], json!({"2xx": 1, "3xx": 1, "4xx": 1, "5xx": 1, "other": 0}));
        assert_eq!(batch["last"]["status"], 503);
        assert_eq!(batch["last"]["bodyBase64"], "AAF/gP8=");
        assert_eq!(single["bodyEncoding"], "base64");
        assert_eq!(single["bodyBase64"], "AAF/gP8=");
    }

    #[tokio::test]
    async fn bounds_response_body_with_and_without_content_length() {
        let app = Router::new().route("/exact", get(|| async {
            ([(header::CONTENT_TYPE, "application/octet-stream")], vec![1u8; 8 * 1024 * 1024])
        }));
        let streaming = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stream_url = format!("http://{}", streaming.local_addr().unwrap());
        let stream_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            for _ in 0..2 {
                let (mut socket, _) = streaming.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut request = [0; 1024];
                    socket.read(&mut request).await.unwrap();
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\n\r\n").await.unwrap();
                    let chunk = [b'x'; 64 * 1024];
                    for _ in 0..129 {
                        socket.write_all(b"10000\r\n").await?;
                        socket.write_all(&chunk).await?;
                        socket.write_all(b"\r\n").await?;
                    }
                    // 不发送最后一帧，验证客户端会在超限时主动返回。
                    socket.read(&mut request).await?;
                    Ok::<_, std::io::Error>(())
                });
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let upstream = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
        let st = Arc::new(AppState { cancels: Mutex::new(HashMap::new()), data_path: PathBuf::new(), state_write: Mutex::new(()) });
        let exact = send_once(&st, &json!({"url": format!("{url}/exact"), "timeout": 3}), None).await;
        let batch = send_batch(st, &json!({"url": stream_url, "timeout": 2, "times": 2, "concurrency": 2})).await;
        upstream.abort();
        stream_task.abort();
        assert_eq!(exact["bodyEncoding"], "base64");
        assert_eq!(STANDARD.decode(exact["bodyBase64"].as_str().unwrap()).unwrap().len(), 8 * 1024 * 1024);
        assert_eq!(batch["statusClasses"]["2xx"], 2);
        assert_eq!(batch["truncatedResponses"], 2);
        let over = &batch["last"];
        assert_eq!(over["status"], 200);
        assert_eq!(over["headers"]["content-type"], "text/plain");
        assert_eq!(over["truncated"], true);
        assert_eq!(over["bodyEncoding"], "unavailable");
        assert!(over.get("bodyBase64").is_none());
    }

    #[tokio::test]
    async fn corrupt_state_is_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("api-tool-state-test-{}", std::process::id()));
        tokio::fs::create_dir(&dir).await.unwrap();
        let path = dir.join("data.json");
        tokio::fs::write(&path, "{").await.unwrap();
        let st = Arc::new(AppState { cancels: Mutex::new(HashMap::new()), data_path: path.clone(), state_write: Mutex::new(()) });
        let read = state_get(State(st.clone())).await.into_response().status();
        let write = state_post(State(st), Json(json!({"env": {"name": "sample"}}))).await.into_response().status();
        let saved = tokio::fs::read_to_string(&path).await.unwrap();
        tokio::fs::remove_dir_all(dir).await.unwrap();
        assert_eq!(read.as_u16(), 500);
        assert_eq!(write.as_u16(), 500);
        assert_eq!(saved, "{");
    }

    #[tokio::test]
    async fn cancels_after_response_headers() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (started, sent) = tokio::sync::oneshot::channel();
        let upstream = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut data = [0; 1024];
            socket.read(&mut data).await.unwrap();
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 100\r\n\r\nstart").await.unwrap();
            started.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        let state = Arc::new(AppState { cancels: Mutex::new(HashMap::new()), data_path: PathBuf::new(), state_write: Mutex::new(()) });
        let st = state.clone();
        let task = tokio::spawn(async move {
            send_once(&st, &json!({"id": "slow-body", "timeout": 2, "url": format!("http://{addr}")}), None).await
        });
        tokio::time::timeout(Duration::from_secs(2), sent).await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let _ = abort_req(State(state), Json(json!({"id": "slow-body"}))).await;
        let result = tokio::time::timeout(Duration::from_secs(3), task).await.unwrap().unwrap();
        upstream.abort();
        assert_eq!(result["error"], "已取消");
    }

    #[test]
    fn validates_listener_authority() {
        assert!(local_authority("127.0.0.1:8799", 8799));
        assert!(local_authority("localhost:8799", 8799));
        assert!(local_authority("localhost", 80));
        assert!(!local_authority("localhost:3000", 8799));
        assert!(!local_authority("example.com:8799", 8799));
    }

    #[test]
    fn stats_handles_empty_and_single() {
        assert_eq!(stats(vec![]), (0, 0, 0, 0));
        assert_eq!(stats(vec![42]), (42, 42, 42, 42));
    }

    #[test]
    fn stats_percentile_never_out_of_bounds() {
        // 索引 floor(len*0.95) 在 len=20 时正好落在最后一个元素，不能再 +1
        let twenty: Vec<u64> = (1..=20).collect();
        assert_eq!(stats(twenty), (11, 1, 20, 20));

        let hundred: Vec<u64> = (1..=100).collect();
        assert_eq!(stats(hundred), (51, 1, 96, 100));

        let two = vec![10, 90];
        assert_eq!(stats(two), (50, 10, 90, 90));
    }

    #[test]
    fn stats_sorts_input() {
        assert_eq!(stats(vec![300, 100, 200]), (200, 100, 300, 300));
    }
}
