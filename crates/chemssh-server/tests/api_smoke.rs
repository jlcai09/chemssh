use std::fs;
use std::net::SocketAddr;

use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use chemssh_server::build_app;
use chemssh_server::config::Settings;

struct TestServer {
    addr: SocketAddr,
    root: TempDir,
    _cache: TempDir,
    token: String,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn spawn_server(token: &str) -> TestServer {
    let root = TempDir::new().unwrap();
    let cache = TempDir::new().unwrap();
    let mut settings = Settings::default();
    settings.workspace.root = root.path().to_path_buf();
    settings.workspace.allow_outside_root = false;
    settings.security.enable_token = true;
    settings.security.token = token.to_string();
    settings.client_cache.directory = Some(cache.path().to_path_buf());
    settings.compression.brotli.enabled = false;
    settings.server.idle_shutdown_seconds = 0;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (app, _state) = build_app(settings, addr.port());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    TestServer {
        addr,
        root,
        _cache: cache,
        token: token.to_string(),
        handle,
    }
}

async fn raw_http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH") {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    if !body.is_empty() {
        stream.write_all(body).await.unwrap();
    }
    stream.flush().await.unwrap();

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("valid HTTP response");
    let head = String::from_utf8_lossy(&raw[..sep]).to_string();
    let body_bytes = raw[sep + 4..].to_vec();
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, head, body_bytes)
}

#[tokio::test]
async fn health_auth_and_files_roundtrip() {
    let srv = spawn_server("secret-123").await;
    let auth = format!("Bearer {}", srv.token);

    // Health is auth-exempt
    let (status, _, body) = raw_http(srv.addr, "GET", "/api/system/health", &[], &[]).await;
    assert_eq!(status, 200);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["status"], "ok");

    // Protected route rejects unauthenticated
    let (status, _, body) = raw_http(srv.addr, "GET", "/api/system/info", &[], &[]).await;
    assert_eq!(status, 401);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["success"], false);
    assert_eq!(v["error"]["code"], "UNAUTHORIZED");

    // Protected route accepts Bearer token
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/system/info",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["project_version"], "0.4.0");

    // Write / read / list / tail / rename / delete
    let write_body = serde_json::to_vec(&json!({
        "path": "hello.txt",
        "content": "line1\nline2\nline3\n",
    }))
    .unwrap();
    let (status, _, _) = raw_http(
        srv.addr,
        "POST",
        "/api/files/write",
        &[("Authorization", &auth), ("Content-Type", "application/json")],
        &write_body,
    )
    .await;
    assert_eq!(status, 200);

    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/files/read?path=hello.txt",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["content"], "line1\nline2\nline3\n");

    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/files/tail?path=hello.txt&lines=2",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert!(v["content"].as_str().unwrap().contains("line3"));

    // Path traversal blocked
    let (status, _, _) = raw_http(
        srv.addr,
        "GET",
        "/api/files/read?path=../../etc/passwd",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 403);

    // Client cache matches frontend headers
    let prefs = serde_json::to_vec(&json!({ "theme": "dark" })).unwrap();
    let (status, _, body) = raw_http(
        srv.addr,
        "PUT",
        "/api/client-cache/preferences",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("X-ChemSSH-Client-Id", "client_abc123"),
            ("X-ChemSSH-Cache-Scope", "ws1"),
        ],
        &prefs,
    )
    .await;
    assert_eq!(status, 200);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["preferences"]["theme"], "dark");

    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/client-cache",
        &[
            ("Authorization", &auth),
            ("X-ChemSSH-Client-Id", "client_abc123"),
            ("X-ChemSSH-Cache-Scope", "ws1"),
        ],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["preferences"]["theme"], "dark");

    // Archive roundtrip
    let compress_body = serde_json::to_vec(&json!({
        "paths": ["hello.txt"],
        "target_directory": ".",
        "format": "zip",
    }))
    .unwrap();
    let (status, _, body) = raw_http(
        srv.addr,
        "POST",
        "/api/files/compress",
        &[("Authorization", &auth), ("Content-Type", "application/json")],
        &compress_body,
    )
    .await;
    assert_eq!(status, 200, "compress failed: {}", String::from_utf8_lossy(&body));
    let comp: Value = serde_json::from_slice(&body).unwrap();
    let archive_path = comp["path"].as_str().unwrap().to_string();

    // Archive tools flat schema
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/files/archive-tools",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let tools: Value = serde_json::from_slice(&body).unwrap();
    assert!(tools["tar"].is_boolean());
    assert!(tools["seven_zip"].is_boolean());
    assert!(tools["formats"].is_array());
    assert!(tools["extract_suffixes"].is_array());

    // mkdir with {path, name}
    let mkdir_body = serde_json::to_vec(&json!({ "path": ".", "name": "extracted_here" })).unwrap();
    let (status, _, body) = raw_http(
        srv.addr,
        "POST",
        "/api/files/mkdir",
        &[("Authorization", &auth), ("Content-Type", "application/json")],
        &mkdir_body,
    )
    .await;
    assert_eq!(status, 200, "mkdir failed: {}", String::from_utf8_lossy(&body));
    assert!(srv.root.path().join("extracted_here").is_dir());

    // extract honoring target_directory
    let extract_body = serde_json::to_vec(&json!({
        "path": archive_path,
        "target_directory": "extracted_here",
    }))
    .unwrap();
    let (status, _, body) = raw_http(
        srv.addr,
        "POST",
        "/api/files/extract",
        &[("Authorization", &auth), ("Content-Type", "application/json")],
        &extract_body,
    )
    .await;
    assert_eq!(status, 200, "extract failed: {}", String::from_utf8_lossy(&body));
    let ext: Value = serde_json::from_slice(&body).unwrap();
    assert!(ext["path"].as_str().unwrap().contains("extracted_here"));

    // versions returns {mtime, size} for files and directories
    let ver_body = serde_json::to_vec(&json!({ "paths": ["hello.txt", "extracted_here", "missing.txt"] })).unwrap();
    let (status, _, body) = raw_http(
        srv.addr,
        "POST",
        "/api/files/versions",
        &[("Authorization", &auth), ("Content-Type", "application/json")],
        &ver_body,
    )
    .await;
    assert_eq!(status, 200);
    let vers: Value = serde_json::from_slice(&body).unwrap();
    assert!(vers["hello.txt"]["mtime"].is_f64());
    assert!(vers["hello.txt"]["size"].as_u64().unwrap() > 0);
    assert!(vers["extracted_here"]["mtime"].is_f64());
    assert!(vers["missing.txt"].is_null());

    // copy/move per-item target_name & overwrite
    let copy_body = serde_json::to_vec(&json!({
        "paths": [],
        "target_directory": "extracted_here",
        "items": [{ "path": "hello.txt", "target_name": "renamed_copy.txt", "overwrite": true }],
    }))
    .unwrap();
    let (status, _, body) = raw_http(
        srv.addr,
        "POST",
        "/api/files/copy",
        &[("Authorization", &auth), ("Content-Type", "application/json")],
        &copy_body,
    )
    .await;
    assert_eq!(status, 200, "copy failed: {}", String::from_utf8_lossy(&body));
    assert!(srv.root.path().join("extracted_here/renamed_copy.txt").is_file());

    let move_body = serde_json::to_vec(&json!({
        "paths": [],
        "target_directory": ".",
        "items": [{ "path": "extracted_here/renamed_copy.txt", "target_name": "moved_ok.txt", "overwrite": true }],
    }))
    .unwrap();
    let (status, _, body) = raw_http(
        srv.addr,
        "POST",
        "/api/files/move",
        &[("Authorization", &auth), ("Content-Type", "application/json")],
        &move_body,
    )
    .await;
    assert_eq!(status, 200, "move failed: {}", String::from_utf8_lossy(&body));
    assert!(srv.root.path().join("moved_ok.txt").is_file());
    assert!(!srv.root.path().join("extracted_here/renamed_copy.txt").exists());
}

#[tokio::test]
async fn structures_and_volume_and_terminal_contracts() {
    let srv = spawn_server("tok-xyz").await;
    let auth = format!("Bearer {}", srv.token);

    let extxyz = "\
2
Lattice=\"10.0 0.0 0.0 0.0 10.0 0.0 0.0 0.0 10.0\" Properties=species:S:1:pos:R:3:forces:R:3 energy=-10.5 pbc=\"T T T\"
O 0.0 0.0 0.0 0.0 0.0 0.1
H 0.0 0.0 0.96 0.0 0.0 -0.1
2
Lattice=\"10.0 0.0 0.0 0.0 10.0 0.0 0.0 0.0 10.0\" Properties=species:S:1:pos:R:3:forces:R:3 energy=-10.8 pbc=\"T T T\"
O 0.0 0.0 0.0 0.0 0.0 0.05
H 0.0 0.0 0.97 0.0 0.0 -0.05
";
    fs::write(srv.root.path().join("water.extxyz"), extxyz).unwrap();

    // Preview
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/preview?path=water.extxyz",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200, "preview: {}", String::from_utf8_lossy(&body));
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["n_frames"], 2);
    assert_eq!(v["n_atoms"], 2);

    // Frame via ?index=1 alias (matches frontend)
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/frame?path=water.extxyz&index=1",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200, "frame: {}", String::from_utf8_lossy(&body));
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["frame_index"], 1);

    // Binary CWB1 chunk
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/frames.bin?path=water.extxyz&start=0&count=2",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    assert!(body.starts_with(b"CWB1"), "expected CWB1 magic");

    // Binary CWS1 stream
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/frames.bin-stream?path=water.extxyz&start=0&count=2&chunk_frames=1",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    assert!(body.starts_with(b"CWS1"), "expected CWS1 magic");

    // Cube volumetric blob contract: [u32 LE meta_len][json][f32 LE data...]
    let cube = "\
Comment 1
Comment 2
1 0.0 0.0 0.0
2 1.0 0.0 0.0
2 0.0 1.0 0.0
2 0.0 0.0 1.0
1 1.0 0.0 0.0 0.0
0.1 0.2 0.3 0.4 0.5 0.6 0.7 0.8
";
    fs::write(srv.root.path().join("rho.cube"), cube).unwrap();
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/volume?path=rho.cube",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200, "volume: {}", String::from_utf8_lossy(&body));
    let meta_len = u32::from_le_bytes(body[0..4].try_into().unwrap()) as usize;
    let meta: Value = serde_json::from_slice(&body[4..4 + meta_len]).unwrap();
    assert_eq!(meta["shape"], json!([2, 2, 2]));
    assert_eq!(meta["symbols"], json!(["H"]));
    assert_eq!(body.len() - 4 - meta_len, 8 * 4);

    // Terminal session lifecycle via X-ChemSSH-Client-Id header
    let term_req = serde_json::to_vec(&json!({ "cwd": ".", "rows": 24, "cols": 80 })).unwrap();
    let (status, _, body) = raw_http(
        srv.addr,
        "POST",
        "/api/terminal/sessions",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("X-ChemSSH-Client-Id", "term_client_1"),
        ],
        &term_req,
    )
    .await;
    assert_eq!(status, 200);
    let created: Value = serde_json::from_slice(&body).unwrap();
    let sid = created["session_id"].as_str().unwrap().to_string();
    assert_eq!(created["alive"], true);

    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/terminal/sessions",
        &[
            ("Authorization", &auth),
            ("X-ChemSSH-Client-Id", "term_client_1"),
        ],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let list: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(list["items"].as_array().unwrap().len(), 1);

    // Another client cannot delete this session
    let (status, _, _) = raw_http(
        srv.addr,
        "DELETE",
        &format!("/api/terminal/sessions/{sid}"),
        &[
            ("Authorization", &auth),
            ("X-ChemSSH-Client-Id", "other_client_9"),
        ],
        &[],
    )
    .await;
    assert_eq!(status, 403);

    // Owner can delete
    let (status, _, _) = raw_http(
        srv.addr,
        "DELETE",
        &format!("/api/terminal/sessions/{sid}"),
        &[
            ("Authorization", &auth),
            ("X-ChemSSH-Client-Id", "term_client_1"),
        ],
        &[],
    )
    .await;
    assert_eq!(status, 200);
}
