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
    spawn_server_with(token, |_| {}).await
}

async fn spawn_server_with(token: &str, configure: impl FnOnce(&mut Settings)) -> TestServer {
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
    configure(&mut settings);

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
    let raw_body = &raw[sep + 4..];
    let is_chunked = head.lines().any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let body_bytes = if is_chunked {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos < raw_body.len() {
            let Some(rel_end) = raw_body[pos..].windows(2).position(|w| w == b"\r\n") else {
                break;
            };
            let size_line = std::str::from_utf8(&raw_body[pos..pos + rel_end]).unwrap_or("");
            let size_hex = size_line.split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(size_hex, 16).unwrap_or(0);
            pos += rel_end + 2;
            if size == 0 {
                break;
            }
            let end = (pos + size).min(raw_body.len());
            out.extend_from_slice(&raw_body[pos..end]);
            pos = end + 2;
        }
        out
    } else {
        raw_body.to_vec()
    };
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
    assert_eq!(v["error"]["code"], "AUTH_REQUIRED");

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
    assert_eq!(v["project_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["strucio_version"], "0.1.1");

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

    // versions returns {mtime (RFC3339), size} matching /api/files/list
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/files/list?path=.",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let list_json: Value = serde_json::from_slice(&body).unwrap();
    let hello_item = list_json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == "hello.txt")
        .unwrap();
    let dir_item = list_json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == "extracted_here")
        .unwrap();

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
    assert_eq!(vers["hello.txt"]["mtime"], hello_item["mtime"]);
    assert_eq!(vers["hello.txt"]["size"], hello_item["size"]);
    assert_eq!(vers["extracted_here"]["mtime"], dir_item["mtime"]);
    assert_eq!(vers["extracted_here"]["size"], dir_item["size"]);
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
    assert_eq!(v["initial_frame_index"], 1);

    // Metrics via ?points=50 alias (Python compatibility)
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/metrics?path=water.extxyz&points=50",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200, "metrics: {}", String::from_utf8_lossy(&body));
    let mv: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(mv["n_frames"], 2);
    assert_eq!(mv["available"], true);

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
    assert_eq!(meta["format"], json!("cube"));
    assert_eq!(meta["periodic"], json!(false));
    assert_eq!(meta["shape"], json!([2, 2, 2]));
    assert_eq!(meta["axes"], json!([[0.0, 0.5], [0.0, 0.5], [0.0, 0.5]]));
    // The fixture has one Bohr voxel spacing. Reconstruct the last sample in Å.
    for axis in 0..3 {
        let spacing = meta["axes"][axis][1].as_f64().unwrap()
            * meta["cell"][axis][axis].as_f64().unwrap();
        assert!((spacing - 0.529177).abs() < 1e-5);
    }
    assert_eq!(meta["symbols"], json!(["H"]));
    assert_eq!(body.len() - 4 - meta_len, 8 * 4);

    // CHGCAR_diff volume contract: detected as vasp-density, periodic +1 wrap, divided by cell volume
    let chg = "\
diff density
1.0
2.0 0.0 0.0
0.0 2.0 0.0
0.0 0.0 2.0
H
1
Direct
0.0 0.0 0.0

2 2 2
8.0 16.0 24.0 32.0 40.0
48.0 56.0 64.0
";
    fs::write(srv.root.path().join("CHGCAR_diff"), chg).unwrap();
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/volume?path=CHGCAR_diff",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200, "CHGCAR_diff volume: {}", String::from_utf8_lossy(&body));
    let meta_len = u32::from_le_bytes(body[0..4].try_into().unwrap()) as usize;
    let meta: Value = serde_json::from_slice(&body[4..4 + meta_len]).unwrap();
    assert_eq!(meta["format"], json!("vasp-density"));
    assert_eq!(meta["periodic"], json!(true));
    assert_eq!(meta["source_shape"], json!([2, 2, 2]));
    assert_eq!(meta["shape"], json!([3, 3, 3]));
    assert_eq!(body.len() - 4 - meta_len, 27 * 4);
    assert!((meta["min"].as_f64().unwrap() - 1.0).abs() < 1e-5);
    assert!((meta["max"].as_f64().unwrap() - 8.0).abs() < 1e-5);

    // Variable-topology extxyz: preview flags topology_stable=false, frames.bin returns variable-atoms-v1
    let var_xyz = "\
2
Properties=species:S:1:pos:R:3:REF_forces:R:3 REF_energy=-10.0 pbc=\"F F F\"
H 0 0 0 0.1 0.0 0.0
O 1 0 0 0.0 0.2 0.0
1
Properties=species:S:1:pos:R:3:REF_forces:R:3 REF_energy=-5.0 pbc=\"F F F\"
C 0 0 0 0.0 0.0 0.3
";
    fs::write(srv.root.path().join("var.extxyz"), var_xyz).unwrap();
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/preview?path=var.extxyz",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let pv: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(pv["topology_stable"], json!(false));
    assert_eq!(pv["frame"]["energy"], json!(-5.0));
    assert!((pv["frame"]["fmax"].as_f64().unwrap() - 0.3).abs() < 1e-5);

    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/frames.bin?path=var.extxyz&start=0&count=2",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200, "var frames.bin failed");
    assert!(body.starts_with(b"CWB1"));
    let hlen = u32::from_le_bytes(body[4..8].try_into().unwrap()) as usize;
    let vh: Value = serde_json::from_slice(&body[8..8 + hlen]).unwrap();
    assert_eq!(vh["frame_encoding"], json!("variable-atoms-v1"));
    assert_eq!(vh["n_atoms"], json!(0));
    assert_eq!(vh["topology_stable"], json!(false));

    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/frames.bin-stream?path=var.extxyz&start=0&count=2&chunk_frames=2",
        &[("Authorization", &auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    assert!(body.starts_with(b"CWS1"));
    assert_eq!(body[4], 1, "first CWS1 record should be CHUNK (1), not ERROR");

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
    assert_eq!(status, 404);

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

    // Missing cwd falls back to workspace root
    let missing_req =
        serde_json::to_vec(&json!({ "cwd": "deleted/subdir", "rows": 24, "cols": 80 })).unwrap();
    let (status, _, body) = raw_http(
        srv.addr,
        "POST",
        "/api/terminal/sessions",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("X-ChemSSH-Client-Id", "term_client_1"),
        ],
        &missing_req,
    )
    .await;
    assert_eq!(status, 200);
    let fallback: Value = serde_json::from_slice(&body).unwrap();
    let expected_root = chemssh_server::config::resolve_lexical_or_real(srv.root.path())
        .to_string_lossy()
        .into_owned();
    assert_eq!(fallback["cwd"].as_str(), Some(expected_root.as_str()));
    let fallback_sid = fallback["session_id"].as_str().unwrap();
    let (status, _, _) = raw_http(
        srv.addr,
        "DELETE",
        &format!("/api/terminal/sessions/{fallback_sid}"),
        &[
            ("Authorization", &auth),
            ("X-ChemSSH-Client-Id", "term_client_1"),
        ],
        &[],
    )
    .await;
    assert_eq!(status, 200);

    // Existing regular file as cwd returns 400 NOT_A_DIRECTORY
    let file_req =
        serde_json::to_vec(&json!({ "cwd": "water.extxyz", "rows": 24, "cols": 80 })).unwrap();
    let (status, _, body) = raw_http(
        srv.addr,
        "POST",
        "/api/terminal/sessions",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("X-ChemSSH-Client-Id", "term_client_1"),
        ],
        &file_req,
    )
    .await;
    assert_eq!(status, 400);
    let err_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(err_json["error"]["code"].as_str(), Some("NOT_A_DIRECTORY"));
}

#[test]
fn flashtraj_real_fixture_reads_first_and_last_frame() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../idea/water_9999atoms_100k_fp32.ftraj");
    if !dir.is_dir() {
        return;
    }
    let t0 = std::time::Instant::now();
    let reader = chemssh_server::services::flashtraj::FlashTrajReader::open(&dir, 2, 32, 2).unwrap();
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(reader.len(), 100_000);
    let t1 = std::time::Instant::now();
    let first = reader.read_frame(0).unwrap();
    let last = reader.read_frame(99_999).unwrap();
    let decode_ms = t1.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(first.n_atoms(), 9_999);
    assert_eq!(last.n_atoms(), 9_999);
    assert!(first.positions.iter().all(|v| v.is_finite()));
    assert!(last.positions.iter().all(|v| v.is_finite()));
    assert!(first.cell.is_some());
    assert!(first.energy.is_some());
    let energies = reader.energies();
    assert_eq!(energies.len(), 100_000);
    assert!(energies[0].is_some());
    eprintln!(
        "FlashTraj 6.6GB open={open_ms:.2}ms decode(0+99999)={decode_ms:.2}ms E0={:?} E_last={:?}",
        first.energy, last.energy
    );
}

#[tokio::test]
async fn download_selection_get_handles_file_dir_and_multiple() {
    let srv = spawn_server("dl-tok").await;
    let auth = format!("Bearer {}", srv.token);
    let sample = srv.root.path().join("sample.txt");
    let dir = srv.root.path().join("traj_r1.tmp.ftraj");
    fs::write(&sample, b"hello-world").unwrap();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("header.bin"), b"FTRAJ001").unwrap();

    // Single regular file -> raw octet-stream download
    let q_file = format!(
        "/api/files/download-selection?path={}",
        urlencoding::encode(sample.to_str().unwrap())
    );
    let (status, hdrs, body) =
        raw_http(srv.addr, "GET", &q_file, &[("Authorization", &auth)], &[]).await;
    assert_eq!(status, 200);
    assert!(hdrs.to_ascii_lowercase().contains("application/octet-stream"));
    assert_eq!(body, b"hello-world");

    // Single directory -> named <dir>.zip with clean entry names
    let q_dir = format!(
        "/api/files/download-selection?path={}",
        urlencoding::encode(dir.to_str().unwrap())
    );
    let (status, hdrs, body) =
        raw_http(srv.addr, "GET", &q_dir, &[("Authorization", &auth)], &[]).await;
    assert_eq!(status, 200);
    let hdrs_lc = hdrs.to_ascii_lowercase();
    assert!(hdrs_lc.contains("application/zip"));
    assert!(hdrs_lc.contains("filename=\"traj_r1.tmp.ftraj.zip\""));
    let mut za = zip::ZipArchive::new(std::io::Cursor::new(body)).unwrap();
    let names: Vec<String> = (0..za.len())
        .map(|i| za.by_index(i).unwrap().name().to_string())
        .collect();
    assert!(names.iter().any(|n| n == "traj_r1.tmp.ftraj/header.bin"));

    // Multiple paths -> chemssh-selection.zip
    let q_multi = format!(
        "/api/files/download-selection?path={}&path={}",
        urlencoding::encode(sample.to_str().unwrap()),
        urlencoding::encode(dir.to_str().unwrap())
    );
    let (status, hdrs, body) =
        raw_http(srv.addr, "GET", &q_multi, &[("Authorization", &auth)], &[]).await;
    assert_eq!(status, 200);
    assert!(hdrs
        .to_ascii_lowercase()
        .contains("filename=\"chemssh-selection.zip\""));
    let mut za = zip::ZipArchive::new(std::io::Cursor::new(body)).unwrap();
    let names: Vec<String> = (0..za.len())
        .map(|i| za.by_index(i).unwrap().name().to_string())
        .collect();
    assert!(names.iter().any(|n| n == "sample.txt"));
    assert!(names.iter().any(|n| n == "traj_r1.tmp.ftraj/header.bin"));
}

#[tokio::test]
async fn preview_rejects_zip_disguised_ftraj_file() {
    let srv = spawn_server("ftraj-tok").await;
    let auth = format!("Bearer {}", srv.token);
    let fake_ftraj = srv.root.path().join("packed.tmp.ftraj");
    fs::write(&fake_ftraj, b"PK\x03\x04fake-zip").unwrap();

    let q = format!(
        "/api/structures/ase/preview?path={}",
        urlencoding::encode(fake_ftraj.to_str().unwrap())
    );
    let (status, _, body) = raw_http(srv.addr, "GET", &q, &[("Authorization", &auth)], &[]).await;
    assert_eq!(status, 400);
    let payload: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["error"]["code"], "FTRAJ_INVALID");
    assert!(payload["error"]["message"]
        .as_str()
        .unwrap_or("")
        .contains("ZIP archive"));
}

#[tokio::test]
async fn sse_and_streaming_brotli_cws_contracts() {
    use base64::Engine as _;
    use std::io::Read as _;

    let root = TempDir::new().unwrap();
    let cache = TempDir::new().unwrap();
    let mut settings = Settings::default();
    settings.workspace.root = root.path().to_path_buf();
    settings.workspace.allow_outside_root = false;
    settings.security.enable_token = true;
    settings.security.token = "stream-tok".to_string();
    settings.client_cache.directory = Some(cache.path().to_path_buf());
    settings.compression.brotli.enabled = true;
    settings.server.idle_shutdown_seconds = 0;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (app, _state) = build_app(settings, addr.port());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let xyz = "\
2
Lattice=\"10 0 0 0 10 0 0 0 10\" Properties=species:S:1:pos:R:3 energy=-1.0 pbc=\"T T T\"
H 0.0 0.0 0.0
H 0.74 0.0 0.0
2
Lattice=\"10 0 0 0 10 0 0 0 10\" Properties=species:S:1:pos:R:3 energy=-0.9 pbc=\"T T T\"
H 0.0 0.0 0.0
H 0.76 0.0 0.0
";
    fs::write(root.path().join("h2.extxyz"), xyz).unwrap();
    let auth = "Bearer stream-tok";

    // SSE frames.stream must emit raw base64 CWB1 in `chunk` and `{"n_frames": N}` in `done`.
    let (status, hdrs, body) = raw_http(
        addr,
        "GET",
        "/api/structures/ase/frames.stream?path=h2.extxyz&start=0&count=2&chunk=1",
        &[("Authorization", auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    assert!(hdrs.to_ascii_lowercase().contains("text/event-stream"));
    let text = String::from_utf8(body).unwrap();
    let mut chunk_count = 0usize;
    let mut done_n_frames: Option<u64> = None;
    for block in text.split("\n\n").filter(|b| !b.trim().is_empty()) {
        let mut event = "";
        let mut data = "";
        for line in block.lines() {
            if let Some(v) = line.strip_prefix("event: ") {
                event = v.trim();
            } else if let Some(v) = line.strip_prefix("data: ") {
                data = v.trim();
            }
        }
        match event {
            "chunk" => {
                let raw = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .expect("SSE chunk data must be raw base64 CWB1");
                assert!(raw.starts_with(b"CWB1"), "decoded SSE chunk must start with CWB1");
                chunk_count += 1;
            }
            "done" => {
                let v: Value = serde_json::from_str(data).unwrap();
                done_n_frames = v["n_frames"].as_u64();
            }
            other => panic!("unexpected SSE event: {other}"),
        }
    }
    assert_eq!(chunk_count, 2);
    assert_eq!(done_n_frames, Some(2));

    // Streaming CWS1 raw codec must NOT apply brotli (matches Python parity).
    let (status, raw_hdrs, _) = raw_http(
        addr,
        "GET",
        "/api/structures/ase/frames.bin-stream?path=h2.extxyz&start=0&count=2&chunk_frames=1",
        &[("Authorization", auth), ("Accept-Encoding", "br")],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    assert!(
        !raw_hdrs.to_ascii_lowercase().contains("content-encoding: br"),
        "raw codec must not emit content-encoding: br, got:\n{raw_hdrs}"
    );
    assert!(raw_hdrs.to_ascii_lowercase().contains("x-chemssh-stream-codec: raw"));

    // Streaming CWS1 with codec=qdelta16 and Accept-Encoding: br must return valid brotli-compressed CWS1.
    let (status, hdrs, body) = raw_http(
        addr,
        "GET",
        "/api/structures/ase/frames.bin-stream?path=h2.extxyz&start=0&count=2&chunk_frames=1&codec=qdelta16",
        &[("Authorization", auth), ("Accept-Encoding", "br")],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    assert!(
        hdrs.to_ascii_lowercase().contains("x-chemssh-stream-codec: qdelta16"),
        "expected x-chemssh-stream-codec: qdelta16, got:\n{hdrs}"
    );
    assert!(
        hdrs.to_ascii_lowercase().contains("content-encoding: br"),
        "expected content-encoding: br, got:\n{hdrs}"
    );
    let mut decoded = Vec::new();
    brotli::Decompressor::new(body.as_slice(), 4096)
        .read_to_end(&mut decoded)
        .expect("valid streaming brotli payload");
    assert!(decoded.starts_with(b"CWS1"), "decompressed stream must start with CWS1");
    let mut pos = 4usize;
    let mut cws_chunks = 0usize;
    let mut cws_done = 0usize;
    while pos < decoded.len() {
        let rec_type = decoded[pos];
        let rec_len = u32::from_le_bytes(decoded[pos + 1..pos + 5].try_into().unwrap()) as usize;
        pos += 5;
        let payload = &decoded[pos..pos + rec_len];
        pos += rec_len;
        match rec_type {
            1 => {
                assert!(payload.starts_with(b"CWB1"));
                cws_chunks += 1;
            }
            2 => cws_done += 1,
            other => panic!("unexpected CWS1 record type: {other}"),
        }
    }
    assert_eq!(cws_chunks, 2);
    assert_eq!(cws_done, 1);

    handle.abort();
}

#[tokio::test]
async fn large_preview_errors_and_force_override_contracts() {
    let root = TempDir::new().unwrap();
    let cache = TempDir::new().unwrap();
    fs::write(root.path().join("big.txt"), "hello world\n").unwrap();
    fs::write(
        root.path().join("big.xyz"),
        "1\ntest\nH 0.0 0.0 0.0\n",
    )
    .unwrap();
    // Minimal valid 1x1 PNG
    let png_bytes: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
        0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
        0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
        0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
        0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    fs::write(root.path().join("big.png"), png_bytes).unwrap();

    let mut settings = Settings::default();
    settings.workspace.root = root.path().to_path_buf();
    settings.workspace.allow_outside_root = false;
    settings.workspace.max_read_size_mb = 0;
    settings.viewer.max_file_size_mb = 0;
    settings.security.enable_token = true;
    settings.security.token = "tok".to_string();
    settings.client_cache.directory = Some(cache.path().to_path_buf());
    settings.compression.brotli.enabled = false;
    settings.server.idle_shutdown_seconds = 0;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (app, _state) = build_app(settings, addr.port());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let auth = "Bearer tok";

    for (path, expected_code) in [
        ("/api/files/read?path=big.txt", "FILE_TOO_LARGE"),
        ("/api/files/image?path=big.png", "IMAGE_TOO_LARGE"),
        ("/api/structures/ase/preview?path=big.xyz", "STRUCTURE_FILE_TOO_LARGE"),
    ] {
        let (status, _, body) = raw_http(addr, "GET", path, &[("Authorization", auth)], &[]).await;
        assert_eq!(status, 413, "{path} expected 413, got {status}: {}", String::from_utf8_lossy(&body));
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["error"]["code"], expected_code, "{path} code mismatch: {v}");
        let msg = v["error"]["message"].as_str().unwrap_or("");
        assert!(
            msg.starts_with("File is ") && msg.contains(" bytes; limit is 0 bytes"),
            "{path} message format mismatch: {msg}"
        );

        let forced = format!("{path}&force=true");
        let (status, _, body) = raw_http(addr, "GET", &forced, &[("Authorization", auth)], &[]).await;
        assert_eq!(status, 200, "{forced} expected 200, got {status}: {}", String::from_utf8_lossy(&body));
    }

    handle.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn archive_downloads_reject_or_skip_top_level_symlinks() {
    let root = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let cache = TempDir::new().unwrap();
    let secret = outside.path().join("secret.txt");
    fs::write(&secret, "top-secret-value").unwrap();
    fs::write(root.path().join("ok.txt"), "hello").unwrap();
    std::os::unix::fs::symlink(&secret, root.path().join("link.txt")).unwrap();

    let mut settings = Settings::default();
    settings.workspace.root = root.path().to_path_buf();
    settings.workspace.allow_outside_root = true;
    settings.security.enable_token = true;
    settings.security.token = "tok".to_string();
    settings.client_cache.directory = Some(cache.path().to_path_buf());
    settings.compression.brotli.enabled = false;
    settings.server.idle_shutdown_seconds = 0;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (app, _state) = build_app(settings, addr.port());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let auth = "Bearer tok";

    for path in [
        "/api/files/download-archive?path=link.txt",
        "/api/files/download-selection?path=link.txt",
    ] {
        let (status, _, body) = raw_http(addr, "GET", path, &[("Authorization", auth)], &[]).await;
        assert_eq!(status, 400, "{path} expected 400, got {status}: {}", String::from_utf8_lossy(&body));
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["error"]["code"], "UNSUPPORTED_TYPE");
    }

    let post_only_link = serde_json::to_vec(&json!({ "paths": ["link.txt"] })).unwrap();
    let (status, _, body) = raw_http(
        addr,
        "POST",
        "/api/files/download-selection",
        &[("Authorization", auth), ("Content-Type", "application/json")],
        &post_only_link,
    )
    .await;
    assert_eq!(status, 400, "POST link.txt expected 400, got {status}: {}", String::from_utf8_lossy(&body));
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["error"]["code"], "UNSUPPORTED_TYPE");

    let post_mixed = serde_json::to_vec(&json!({ "paths": ["link.txt", "ok.txt"] })).unwrap();
    let (status, _, body) = raw_http(
        addr,
        "POST",
        "/api/files/download-selection",
        &[("Authorization", auth), ("Content-Type", "application/json")],
        &post_mixed,
    )
    .await;
    assert_eq!(status, 200, "POST mixed expected 200, got {status}");
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(body)).unwrap();
    let names: Vec<String> = (0..z.len()).map(|i| z.by_index(i).unwrap().name().to_string()).collect();
    assert_eq!(names, vec!["ok.txt".to_string()]);

    handle.abort();
}

fn parse_cws1_chunk_spans(body: &[u8]) -> (Vec<(u64, u64)>, Option<u64>) {
    assert!(body.starts_with(b"CWS1"), "expected CWS1 magic");
    let mut pos = 4usize;
    let mut spans = Vec::new();
    let mut done_n_frames = None;
    while pos < body.len() {
        let rec_type = body[pos];
        let rec_len = u32::from_le_bytes(body[pos + 1..pos + 5].try_into().unwrap()) as usize;
        pos += 5;
        let payload = &body[pos..pos + rec_len];
        pos += rec_len;
        match rec_type {
            1 => {
                assert!(payload.starts_with(b"CWB1"), "expected CWB1 chunk");
                let hdr_len = u32::from_le_bytes(payload[4..8].try_into().unwrap()) as usize;
                let hdr: Value = serde_json::from_slice(&payload[8..8 + hdr_len]).unwrap();
                spans.push((
                    hdr["start"].as_u64().unwrap(),
                    hdr["count"].as_u64().unwrap(),
                ));
            }
            2 => {
                let done: Value = serde_json::from_slice(payload).unwrap();
                done_n_frames = done["n_frames"].as_u64();
            }
            other => panic!("unexpected CWS1 record type: {other}"),
        }
    }
    (spans, done_n_frames)
}

#[tokio::test]
async fn frames_bin_stream_first_chunk_warmup_contract() {
    let srv = spawn_server("tok-warmup").await;
    let auth = "Bearer tok-warmup";

    // Build a 35-frame x 3000-atom XYZ trajectory (~840 KB).
    // With chunk_frames=30, normal chunk_size is 30 while warmup_chunk_count(3000, 30) is 21.
    let n_atoms = 3000usize;
    let n_frames = 35usize;
    let mut frame_body = String::with_capacity(n_atoms * 8 + 32);
    frame_body.push_str(&format!("{n_atoms}\nframe\n"));
    for _ in 0..n_atoms {
        frame_body.push_str("H 0 0 0\n");
    }
    let mut traj = String::with_capacity(frame_body.len() * n_frames);
    for _ in 0..n_frames {
        traj.push_str(&frame_body);
    }
    fs::write(srv.root.path().join("dense.xyz"), traj).unwrap();

    // 1. Multi-chunk raw stream from start=0, stride=1 uses warmup chunk 0 (21 frames), then normal chunk size.
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/frames.bin-stream?path=dense.xyz&chunk=30",
        &[("Authorization", auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let (spans, done) = parse_cws1_chunk_spans(&body);
    assert_eq!(spans, vec![(0, 21), (21, 14)]);
    assert_eq!(done, Some(35));

    // 2. qdelta16 stream does NOT shrink chunk 0 (larger chunks compress better).
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/frames.bin-stream?path=dense.xyz&chunk=30&codec=qdelta16",
        &[("Authorization", auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let (spans, done) = parse_cws1_chunk_spans(&body);
    assert_eq!(spans, vec![(0, 30), (30, 5)]);
    assert_eq!(done, Some(35));

    // 3. Resumed raw stream (start > 0) does NOT shrink chunk 0.
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/frames.bin-stream?path=dense.xyz&chunk=30&start=2",
        &[("Authorization", auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let (spans, done) = parse_cws1_chunk_spans(&body);
    assert_eq!(spans, vec![(2, 30), (32, 3)]);
    assert_eq!(done, Some(35));

    // 4. Single-chunk raw request (count <= chunk_size) is never split.
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/frames.bin-stream?path=dense.xyz&chunk=30&count=25",
        &[("Authorization", auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let (spans, done) = parse_cws1_chunk_spans(&body);
    assert_eq!(spans, vec![(0, 25)]);
    assert_eq!(done, Some(25));
}

fn parse_cwb1_frame_indices(payload: &[u8]) -> Vec<i32> {
    assert!(payload.starts_with(b"CWB1"), "expected CWB1 chunk");
    let hdr_len = u32::from_le_bytes(payload[4..8].try_into().unwrap()) as usize;
    let hdr: Value = serde_json::from_slice(&payload[8..8 + hdr_len]).unwrap();
    let data_start = 8 + hdr_len.div_ceil(4) * 4;
    let entry = &hdr["arrays"]["frame_indices"];
    let offset = entry["offset"].as_u64().unwrap() as usize;
    let byte_len = entry["byte_length"].as_u64().unwrap() as usize;
    let slice = &payload[data_start + offset..data_start + offset + byte_len];
    slice
        .chunks_exact(4)
        .map(|b| i32::from_le_bytes(b.try_into().unwrap()))
        .collect()
}

fn parse_cws1_sparse_indices(body: &[u8]) -> (Vec<Vec<i32>>, Option<u64>) {
    assert!(body.starts_with(b"CWS1"), "expected CWS1 magic");
    let mut pos = 4usize;
    let mut chunks = Vec::new();
    let mut done_n_frames = None;
    while pos < body.len() {
        let rec_type = body[pos];
        let rec_len = u32::from_le_bytes(body[pos + 1..pos + 5].try_into().unwrap()) as usize;
        pos += 5;
        let payload = &body[pos..pos + rec_len];
        pos += rec_len;
        match rec_type {
            1 => chunks.push(parse_cwb1_frame_indices(payload)),
            2 => {
                let done: Value = serde_json::from_slice(payload).unwrap();
                done_n_frames = done["n_frames"].as_u64();
            }
            other => panic!("unexpected CWS1 record type: {other}"),
        }
    }
    (chunks, done_n_frames)
}

#[tokio::test]
async fn sparse_streams_include_final_frame_and_sse_done_count_contract() {
    use base64::Engine;

    let srv = spawn_server("tok-sparse").await;
    let auth = "Bearer tok-sparse";

    // 10-frame trajectory: with stride=4, stepped frames are [0, 4, 8], plus final frame 9.
    let mut traj = String::new();
    for i in 0..10 {
        traj.push_str(&format!("1\nframe {i}\nH {i} 0 0\n"));
    }
    fs::write(srv.root.path().join("ten.xyz"), traj).unwrap();

    // 1. Binary stream single chunk includes final frame 9.
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/frames.bin-stream?path=ten.xyz&stride=4&chunk=16",
        &[("Authorization", auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let (chunks, done) = parse_cws1_sparse_indices(&body);
    assert_eq!(chunks, vec![vec![0, 4, 8, 9]]);
    assert_eq!(done, Some(10));

    // 2. Binary stream split at exact stepped boundary (chunk=3 -> [0,4,8] then [9]).
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/frames.bin-stream?path=ten.xyz&stride=4&chunk=3",
        &[("Authorization", auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let (chunks, done) = parse_cws1_sparse_indices(&body);
    assert_eq!(chunks, vec![vec![0, 4, 8], vec![9]]);
    assert_eq!(done, Some(10));

    // 3. SSE stream unbounded sparse: includes final frame 9 and reports total frames (10) in done.
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/frames.stream?path=ten.xyz&stride=4&chunk=3",
        &[("Authorization", auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let text = String::from_utf8(body).unwrap();
    let mut sse_indices = Vec::new();
    let mut sse_done = None;
    for block in text.split("\n\n").filter(|b| !b.trim().is_empty()) {
        let mut evt = "";
        let mut data = "";
        for line in block.lines() {
            if let Some(v) = line.strip_prefix("event: ") {
                evt = v.trim();
            } else if let Some(v) = line.strip_prefix("data: ") {
                data = v.trim();
            }
        }
        match evt {
            "chunk" => {
                let raw = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
                sse_indices.push(parse_cwb1_frame_indices(&raw));
            }
            "done" => {
                let v: Value = serde_json::from_str(data).unwrap();
                sse_done = v["n_frames"].as_u64();
            }
            other => panic!("unexpected SSE event: {other}"),
        }
    }
    assert_eq!(sse_indices, vec![vec![0, 4, 8], vec![9]]);
    assert_eq!(sse_done, Some(10));

    // 4. SSE stream bounded count=2: emits 2 frames and reports sent count (2) in done.
    let (status, _, body) = raw_http(
        srv.addr,
        "GET",
        "/api/structures/ase/frames.stream?path=ten.xyz&stride=4&count=2&chunk=16",
        &[("Authorization", auth)],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let text = String::from_utf8(body).unwrap();
    let mut sse_indices = Vec::new();
    let mut sse_done = None;
    for block in text.split("\n\n").filter(|b| !b.trim().is_empty()) {
        let mut evt = "";
        let mut data = "";
        for line in block.lines() {
            if let Some(v) = line.strip_prefix("event: ") {
                evt = v.trim();
            } else if let Some(v) = line.strip_prefix("data: ") {
                data = v.trim();
            }
        }
        match evt {
            "chunk" => {
                let raw = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
                sse_indices.push(parse_cwb1_frame_indices(&raw));
            }
            "done" => {
                let v: Value = serde_json::from_str(data).unwrap();
                sse_done = v["n_frames"].as_u64();
            }
            other => panic!("unexpected SSE event: {other}"),
        }
    }
    assert_eq!(sse_indices, vec![vec![0, 4]]);
    assert_eq!(sse_done, Some(2));
}

#[tokio::test]
async fn binary_stream_qdelta16_uses_v2_escape_table_for_pbc_wraps() {
    let root = TempDir::new().unwrap();
    let cache = TempDir::new().unwrap();
    let mut settings = Settings::default();
    settings.workspace.root = root.path().to_path_buf();
    settings.workspace.allow_outside_root = false;
    settings.security.enable_token = true;
    settings.security.token = "tok-qdelta-v2".to_string();
    settings.client_cache.directory = Some(cache.path().to_path_buf());
    settings.compression.brotli.enabled = true;
    settings.server.idle_shutdown_seconds = 0;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (app, _state) = build_app(settings, addr.port());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let auth = "Bearer tok-qdelta-v2";

    // 3 atoms x 4 frames with a >52 A PBC wrap on atom 0 x between frame 0 and frame 1.
    let traj = concat!(
        "3\nLattice=\"52.73 0 0 0 42.18 0 0 0 60.0\" Properties=species:S:1:pos:R:3 pbc=\"T T T\"\n",
        "O 52.500 10.000 20.000\n",
        "O 1.000 2.000 3.000\n",
        "O 15.000 16.000 17.000\n",
        "3\nLattice=\"52.73 0 0 0 42.18 0 0 0 60.0\" Properties=species:S:1:pos:R:3 pbc=\"T T T\"\n",
        "O 0.100 10.050 19.980\n",
        "O 1.020 2.010 2.990\n",
        "O 15.010 15.990 17.020\n",
        "3\nLattice=\"52.73 0 0 0 42.18 0 0 0 60.0\" Properties=species:S:1:pos:R:3 pbc=\"T T T\"\n",
        "O 0.140 10.080 19.950\n",
        "O 1.030 2.015 2.985\n",
        "O 15.020 15.980 17.040\n",
        "3\nLattice=\"52.73 0 0 0 42.18 0 0 0 60.0\" Properties=species:S:1:pos:R:3 pbc=\"T T T\"\n",
        "O 0.180 10.100 19.910\n",
        "O 1.040 2.020 2.980\n",
        "O 15.030 15.970 59.800\n",
    );
    fs::write(root.path().join("pbc_wrap.extxyz"), traj).unwrap();

    let (status, hdrs, body) = raw_http(
        addr,
        "GET",
        "/api/structures/ase/frames.bin-stream?path=pbc_wrap.extxyz&chunk=16&codec=qdelta16",
        &[("Authorization", auth), ("Accept-Encoding", "br")],
        &[],
    )
    .await;
    handle.abort();
    assert_eq!(status, 200);
    assert!(
        hdrs.to_ascii_lowercase().contains("content-encoding: br"),
        "expected brotli Content-Encoding, got:\n{hdrs}"
    );
    let mut decompressed = Vec::new();
    brotli::BrotliDecompress(&mut std::io::Cursor::new(&body), &mut decompressed).unwrap();
    assert!(decompressed.starts_with(b"CWS1"));
    assert_eq!(decompressed[4], 1);
    let chunk_len = u32::from_le_bytes(decompressed[5..9].try_into().unwrap()) as usize;
    let cwb1 = &decompressed[9..9 + chunk_len];
    assert!(cwb1.starts_with(b"CWB1"));
    let hdr_len = u32::from_le_bytes(cwb1[4..8].try_into().unwrap()) as usize;
    let hdr: Value = serde_json::from_slice(&cwb1[8..8 + hdr_len]).unwrap();
    assert_eq!(hdr["positions_encoding"].as_str(), Some("qdelta16-split-v2"));
    assert_eq!(hdr["arrays"]["positions_qdelta_escapes"]["shape"], json!([2]));
    assert!(hdr["arrays"]["positions"].is_null());
}

#[tokio::test]
async fn frames_bin_brotli_applies_only_to_qdelta16_and_honors_vary_and_q_zero() {
    let root = TempDir::new().unwrap();
    let cache = TempDir::new().unwrap();
    let mut settings = Settings::default();
    settings.workspace.root = root.path().to_path_buf();
    settings.workspace.allow_outside_root = false;
    settings.security.enable_token = true;
    settings.security.token = "tok-frames-bin-br".to_string();
    settings.client_cache.directory = Some(cache.path().to_path_buf());
    settings.compression.brotli.enabled = true;
    settings.server.idle_shutdown_seconds = 0;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (app, _state) = build_app(settings, addr.port());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let auth = "Bearer tok-frames-bin-br";

    // Generate a 20-frame x 30-atom trajectory (> 1 KiB payload so Brotli triggers for qdelta16).
    let mut traj = String::new();
    for f in 0..20 {
        traj.push_str("30\nLattice=\"20 0 0 0 20 0 0 0 20\" Properties=species:S:1:pos:R:3 pbc=\"T T T\"\n");
        for a in 0..30 {
            let x = (a as f64) * 0.5 + (f as f64) * 0.01;
            let y = ((a % 5) as f64) * 1.1 + (f as f64) * 0.005;
            let z = ((a / 5) as f64) * 1.2 - (f as f64) * 0.004;
            traj.push_str(&format!("C {x:.4} {y:.4} {z:.4}\n"));
        }
    }
    fs::write(root.path().join("chunk_br.extxyz"), traj).unwrap();

    // 1) codec=raw with Accept-Encoding: br must NOT be Brotli-compressed.
    let (status_raw, hdrs_raw, body_raw) = raw_http(
        addr,
        "GET",
        "/api/structures/ase/frames.bin?path=chunk_br.extxyz&start=0&count=20",
        &[("Authorization", auth), ("Accept-Encoding", "br")],
        &[],
    )
    .await;
    assert_eq!(status_raw, 200);
    assert!(
        !hdrs_raw.to_ascii_lowercase().contains("content-encoding: br"),
        "raw frames.bin should skip Brotli, got:\n{hdrs_raw}"
    );
    assert!(body_raw.starts_with(b"CWB1"));

    // 2) codec=qdelta16 with Accept-Encoding: br MUST be Brotli-compressed + Vary: Accept-Encoding.
    let (status_qd, hdrs_qd, body_qd) = raw_http(
        addr,
        "GET",
        "/api/structures/ase/frames.bin?path=chunk_br.extxyz&start=0&count=20&codec=qdelta16",
        &[("Authorization", auth), ("Accept-Encoding", "br")],
        &[],
    )
    .await;
    assert_eq!(status_qd, 200);
    let hdrs_qd_lc = hdrs_qd.to_ascii_lowercase();
    assert!(hdrs_qd_lc.contains("content-encoding: br"), "got:\n{hdrs_qd}");
    assert!(hdrs_qd_lc.contains("vary: accept-encoding"), "got:\n{hdrs_qd}");
    let mut decompressed = Vec::new();
    brotli::BrotliDecompress(&mut std::io::Cursor::new(&body_qd), &mut decompressed).unwrap();
    assert!(decompressed.starts_with(b"CWB1"));
    assert!(body_qd.len() < body_raw.len());

    // 3) codec=qdelta16 with explicit br;q=0 overriding *;q=1 must NOT compress, but still emit Vary.
    let (status_q0, hdrs_q0, body_q0) = raw_http(
        addr,
        "GET",
        "/api/structures/ase/frames.bin?path=chunk_br.extxyz&start=0&count=20&codec=qdelta16",
        &[("Authorization", auth), ("Accept-Encoding", "br;q=0, *;q=1")],
        &[],
    )
    .await;
    handle.abort();
    assert_eq!(status_q0, 200);
    let hdrs_q0_lc = hdrs_q0.to_ascii_lowercase();
    assert!(!hdrs_q0_lc.contains("content-encoding: br"), "got:\n{hdrs_q0}");
    assert!(hdrs_q0_lc.contains("vary: accept-encoding"), "got:\n{hdrs_q0}");
    assert!(body_q0.starts_with(b"CWB1"));
}

#[tokio::test]
async fn dynamic_display_supports_static_atoms_rules_in_stack_order() {
    let srv = spawn_server("tok-display-rules").await;
    // 5 atoms: H2O (atoms 0, 1, 2) + Pt2 dimer (atoms 3, 4) far apart.
    let xyz = concat!(
        "5\n",
        "Lattice=\"20 0 0 0 20 0 0 0 20\" Properties=species:S:1:pos:R:3 pbc=\"T T T\"\n",
        "O 0.0000 0.0000 0.0000\n",
        "H 0.7570 0.5860 0.0000\n",
        "H -0.7570 0.5860 0.0000\n",
        "Pt 10.0000 10.0000 10.0000\n",
        "Pt 12.6000 10.0000 10.0000\n",
    );
    fs::write(srv.root.path().join("water_pt.extxyz"), xyz).unwrap();

    let payload = serde_json::to_vec(&json!({
        "path": "water_pt.extxyz",
        "frame_index": 0,
        "default_style": "stick",
        "rules": [
            {
                "id": "r_water",
                "enabled": true,
                "type": "formula",
                "formulas": ["H2O"],
                "style": "hidden"
            },
            {
                "id": "r_pin_o",
                "enabled": true,
                "type": "atoms",
                "atom_indices": [0, 99],
                "outside": false,
                "style": "sphere"
            },
            {
                "id": "r_outside",
                "enabled": true,
                "type": "atoms",
                "atom_indices": [0, 3],
                "outside": true,
                "style": "dim"
            },
            {
                "id": "r_disabled",
                "enabled": false,
                "type": "atoms",
                "atom_indices": [0, 1, 2, 3, 4],
                "outside": false,
                "style": "line"
            }
        ]
    }))
    .unwrap();

    let auth = format!("Bearer {}", srv.token);
    let (status, _hdrs, body) = raw_http(
        srv.addr,
        "POST",
        "/api/structures/ase/dynamic-display",
        &[
            ("Authorization", auth.as_str()),
            ("Content-Type", "application/json"),
        ],
        &payload,
    )
    .await;
    assert_eq!(status, 200, "body: {}", String::from_utf8_lossy(&body));
    let parsed: Value = serde_json::from_slice(&body).unwrap();
    // Atom 0: H2O(4) -> pin_o(1) -> kept by outside => 1 (sphere)
    // Atom 1,2: H2O(4) -> outside(3) => 3 (dim)
    // Atom 3: default(0) -> kept by outside => 0 (stick)
    // Atom 4: default(0) -> outside(3) => 3 (dim)
    assert_eq!(parsed["atom_modes"], json!([1, 3, 3, 0, 3]));
    assert_eq!(parsed["rule_match_counts"]["r_water"], json!(3));
    assert_eq!(parsed["rule_match_counts"]["r_pin_o"], json!(1));
    assert_eq!(parsed["rule_match_counts"]["r_outside"], json!(3));
    assert!(parsed["rule_match_counts"].get("r_disabled").is_none());
}

#[tokio::test]
async fn dynamic_display_batch_and_slice_coordination_options() {
    let srv = spawn_server("tok-display-batch").await;
    // Two frames: frame 0 has H2O at z=1 + Pt2 at z=10; frame 1 moves H2O to z=12 and dissociates one H.
    let xyz = concat!(
        "5\n",
        "Lattice=\"20 0 0 0 20 0 0 0 20\" Properties=species:S:1:pos:R:3 pbc=\"T T T\"\n",
        "O 1.0000 1.0000 1.0000\n",
        "H 1.7570 1.5860 1.0000\n",
        "H 0.8500 1.0000 1.8500\n",
        "Pt 10.0000 10.0000 10.0000\n",
        "Pt 12.6000 10.0000 10.0000\n",
        "5\n",
        "Lattice=\"20 0 0 0 20 0 0 0 20\" Properties=species:S:1:pos:R:3 pbc=\"T T T\"\n",
        "O 1.0000 1.0000 12.0000\n",
        "H 1.7570 1.5860 12.0000\n",
        "H 5.0000 5.0000 12.0000\n",
        "Pt 10.0000 10.0000 10.0000\n",
        "Pt 12.6000 10.0000 10.0000\n",
    );
    fs::write(srv.root.path().join("batch_traj.extxyz"), xyz).unwrap();

    // 1) Batch request over [0, 1] with slice (z in [0, 1.5], expand_fragments=true, outside=false)
    // Frame 0: O(z=1.0) & H1(z=1.0) inside slice, H2(z=2.1) bonded to O -> expanded to all 3 H2O atoms!
    // Frame 1: no atoms inside z <= 1.5 -> 0 matched.
    let payload = serde_json::to_vec(&json!({
        "path": "batch_traj.extxyz",
        "frame_indices": [0, 1],
        "default_style": "stick",
        "rules": [
            {
                "id": "r_slice_expand",
                "enabled": true,
                "type": "slice",
                "axis": "z",
                "min_val": 0.0,
                "max_val": 1.5,
                "fractional": false,
                "outside": false,
                "expand_fragments": true,
                "style": "dim"
            },
            {
                "id": "r_coord_oh",
                "enabled": true,
                "type": "coordination",
                "elements": ["O"],
                "operator": "eq",
                "count": 1,
                "expand_fragments": true,
                "style": "sphere"
            }
        ]
    }))
    .unwrap();

    let auth = format!("Bearer {}", srv.token);
    let (status, _hdrs, body) = raw_http(
        srv.addr,
        "POST",
        "/api/structures/ase/dynamic-display-batch",
        &[
            ("Authorization", auth.as_str()),
            ("Content-Type", "application/json"),
        ],
        &payload,
    )
    .await;
    assert_eq!(status, 200, "body: {}", String::from_utf8_lossy(&body));
    let parsed: Value = serde_json::from_slice(&body).unwrap();
    let frames = parsed["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 2);

    // Frame 0: atoms 0,1,2 matched by slice+expand -> dim(3), Pt(3,4) -> stick(0).
    assert_eq!(frames[0]["frame_index"], json!(0));
    assert_eq!(frames[0]["atom_modes"], json!([3, 3, 3, 0, 0]));
    assert_eq!(frames[0]["rule_match_counts"]["r_slice_expand"], json!(3));
    assert_eq!(frames[0]["rule_match_counts"]["r_coord_oh"], json!(0));

    // Frame 1: slice matches 0; O has CN=1 (bonded only to H1), expand_fragments=true matches {0, 1} -> sphere(1)!
    assert_eq!(frames[1]["frame_index"], json!(1));
    assert_eq!(frames[1]["atom_modes"], json!([1, 1, 0, 0, 0]));
    assert_eq!(frames[1]["rule_match_counts"]["r_slice_expand"], json!(0));
    assert_eq!(frames[1]["rule_match_counts"]["r_coord_oh"], json!(2));

    // 2) Duplicate frame_indices should be deduplicated preserving first-seen order.
    let dedup_payload = serde_json::to_vec(&json!({
        "path": "batch_traj.extxyz",
        "frame_indices": [1, 0, 1, 0],
        "default_style": "stick",
        "rules": [
            {
                "id": "r_atoms",
                "enabled": true,
                "type": "atoms",
                "atom_indices": [0],
                "style": "dim"
            }
        ]
    }))
    .unwrap();
    let (status_d, _hdrs_d, body_d) = raw_http(
        srv.addr,
        "POST",
        "/api/structures/ase/dynamic-display-batch",
        &[
            ("Authorization", auth.as_str()),
            ("Content-Type", "application/json"),
        ],
        &dedup_payload,
    )
    .await;
    assert_eq!(status_d, 200, "body: {}", String::from_utf8_lossy(&body_d));
    let parsed_d: Value = serde_json::from_slice(&body_d).unwrap();
    let frames_d = parsed_d["frames"].as_array().unwrap();
    assert_eq!(frames_d.len(), 2);
    assert_eq!(frames_d[0]["frame_index"], json!(1));
    assert_eq!(frames_d[1]["frame_index"], json!(0));

    // 3) Rank-2 skewed slab with zero Z vector: periodic bond & shell across in-plane boundary!
    let slab_xyz = concat!(
        "3\n",
        "Lattice=\"10 0 0 9 1 0 0 0 0\" Properties=species:S:1:pos:R:3 pbc=\"T T F\"\n",
        "O 0.0000 0.0000 5.0000\n",
        "H 9.3100 0.4900 5.0000\n",
        "H 0.0000 0.0000 15.0000\n",
    );
    fs::write(srv.root.path().join("slab_2d.extxyz"), slab_xyz).unwrap();
    let slab_payload = serde_json::to_vec(&json!({
        "path": "slab_2d.extxyz",
        "frame_index": 0,
        "use_pbc": true,
        "default_style": "stick",
        "rules": [
            {
                "id": "r_oh",
                "enabled": true,
                "type": "formula",
                "formulas": ["HO"],
                "style": "hidden"
            }
        ]
    }))
    .unwrap();
    let (status_s, _hdrs_s, body_s) = raw_http(
        srv.addr,
        "POST",
        "/api/structures/ase/dynamic-display",
        &[
            ("Authorization", auth.as_str()),
            ("Content-Type", "application/json"),
        ],
        &slab_payload,
    )
    .await;
    assert_eq!(status_s, 200, "body: {}", String::from_utf8_lossy(&body_s));
    let parsed_s: Value = serde_json::from_slice(&body_s).unwrap();
    // Atom 0 (O) + Atom 1 (H across acute 2D periodic boundary) form HO -> hidden(4); Atom 2 (z=15) stays stick(0).
    assert_eq!(parsed_s["atom_modes"], json!([4, 4, 0]));
    assert_eq!(parsed_s["rule_match_counts"]["r_oh"], json!(2));

    // 2) Reject empty frame_indices with 400
    let empty_payload = serde_json::to_vec(&json!({
        "path": "batch_traj.extxyz",
        "frame_indices": [],
        "default_style": "stick",
        "rules": []
    }))
    .unwrap();
    let (bad_status, _, bad_body) = raw_http(
        srv.addr,
        "POST",
        "/api/structures/ase/dynamic-display-batch",
        &[
            ("Authorization", auth.as_str()),
            ("Content-Type", "application/json"),
        ],
        &empty_payload,
    )
    .await;
    assert_eq!(bad_status, 400, "body: {}", String::from_utf8_lossy(&bad_body));
}

#[tokio::test]
async fn wildcard_cors_and_case_insensitive_bearer_and_required_terminal_client() {
    let srv = spawn_server_with("test-token", |settings| {
        settings.server.cors_origins = vec!["*".into()];
    }).await;
    let (status, headers, _) = raw_http(
        srv.addr, "GET", "/api/system/identity",
        &[("Authorization", "BEARER test-token"), ("Origin", "https://client.example")], &[],
    ).await;
    assert_eq!(status, 200);
    assert!(headers.to_ascii_lowercase().contains("access-control-allow-origin: https://client.example"));

    let (status, _, body) = raw_http(
        srv.addr, "POST", "/api/terminal/sessions",
        &[("Authorization", "Bearer test-token"), ("Content-Type", "application/json")], b"{}",
    ).await;
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, 400);
    assert_eq!(error["error"]["code"], "INVALID_CLIENT_ID");
}

#[tokio::test]
async fn xdatcar_uses_compatible_poscar_constraints_and_invalidates_cached_reader() {
    let srv = spawn_server("test-token").await;
    let lattice = "sample\n1.0\n2 0 0\n0 2 0\n0 0 2\nH O\n1 1\n";
    fs::write(srv.root.path().join("XDATCAR"), format!(
        "{lattice}Direct configuration=     1\n0 0 0\n0.5 0.5 0.5\nDirect configuration=     2\n0.1 0 0\n0.6 0.5 0.5\n"
    )).unwrap();
    let poscar = srv.root.path().join("POSCAR");
    fs::write(&poscar, format!("{lattice}Selective dynamics\nDirect\n0 0 0 F F F\n0.5 0.5 0.5 T T T\n")).unwrap();

    let frame = |addr| async move {
        let (status, _, body) = raw_http(
            addr, "GET", "/api/structures/ase/frame?path=XDATCAR&frame_index=0",
            &[("Authorization", "Bearer test-token")], &[],
        ).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        serde_json::from_slice::<Value>(&body).unwrap()
    };
    assert_eq!(frame(srv.addr).await["fixed_indices"], json!([0]));
    fs::write(&poscar, format!("{lattice}Selective dynamics\nDirect\n0 0 0 T T T\n0.50 0.5 0.5 F F F\n")).unwrap();
    assert_eq!(frame(srv.addr).await["fixed_indices"], json!([1]));
}

#[tokio::test]
async fn variable_frame_stream_splits_on_chunk_budget_without_skipping_frames() {
    let srv = spawn_server_with("test-token", |settings| {
        settings.viewer.ase.max_chunk_size_mb = 1;
    }).await;
    let mut fixture = String::new();
    for atoms in [1, 12_000, 12_000, 1, 1] {
        fixture.push_str(&format!("{atoms}\nunit test\n"));
        for atom in 0..atoms {
            fixture.push_str(&format!("H {atom} 0 0\n"));
        }
    }
    fs::write(srv.root.path().join("variable.xyz"), fixture).unwrap();

    let (status, _, body) = raw_http(
        srv.addr, "GET", "/api/structures/ase/frames.bin-stream?path=variable.xyz&chunk=5",
        &[("Authorization", "Bearer test-token")], &[],
    ).await;
    assert_eq!(status, 200);
    let (spans, done) = parse_cws1_chunk_spans(&body);
    assert_eq!(spans, vec![(0, 2), (2, 3)]);
    assert_eq!(done, Some(5));

    let (status, _, body) = raw_http(
        srv.addr, "GET", "/api/structures/ase/frames.bin?path=variable.xyz&count=0",
        &[("Authorization", "Bearer test-token")], &[],
    ).await;
    assert_eq!(status, 400);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["error"]["code"], "INVALID_FRAME_RANGE");
}
