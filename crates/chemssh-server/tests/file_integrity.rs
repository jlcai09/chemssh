use std::fs;
use std::net::SocketAddr;

use chemssh_server::{build_app, config::Settings};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct Server {
    address: SocketAddr,
    root: tempfile::TempDir,
    process: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.process.abort();
    }
}

impl Server {
    async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut settings = Settings::default();
        settings.workspace.root = root.path().to_path_buf();
        settings.workspace.allow_outside_root = false;
        settings.workspace.max_upload_size_mb = 16;
        settings.server.idle_shutdown_seconds = 0;
        settings.security.enable_token = false;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (app, _) = build_app(settings, address.port());
        let process = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { address, root, process }
    }

    async fn post(&self, path: &str, content_type: &str, body: &[u8]) -> (u16, String) {
        let mut conn = TcpStream::connect(self.address).await.unwrap();
        let headers = format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.address,
            body.len(),
        );
        conn.write_all(headers.as_bytes()).await.unwrap();
        conn.write_all(body).await.unwrap();
        let mut response = Vec::new();
        conn.read_to_end(&mut response).await.unwrap();
        let response = String::from_utf8(response).unwrap();
        let status = response.lines().next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, response)
    }
}

#[tokio::test]
async fn create_only_write_rejects_stale_listing_conflict() {
    let server = Server::start().await;
    fs::write(server.root.path().join("result.txt"), b"previous calculation").unwrap();
    let request = br#"{"path":"result.txt","content":"","create_new":true}"#;
    let (status, response) = server.post("/api/files/write", "application/json", request).await;
    assert_eq!(status, 409, "{response}");
    assert!(response.contains("PATH_EXISTS"), "{response}");
    assert_eq!(fs::read(server.root.path().join("result.txt")).unwrap(), b"previous calculation");
}

const FORM: &str = "multipart/form-data; boundary=CShIntegrity";

fn multipart_file(name: &str, content: &[u8], output: &mut Vec<u8>) {
    write_header(output, &format!("name=\"file\"; filename=\"{name}\""));
    output.extend(content);
    output.extend(b"\r\n");
}

fn write_header(output: &mut Vec<u8>, disposition: &str) {
    output.extend(format!("--CShIntegrity\r\nContent-Disposition: form-data; {disposition}\r\n\r\n").as_bytes());
}

#[tokio::test]
async fn multipart_empty_batch_and_duplicate_targets_do_not_change_files() {
    let server = Server::start().await;
    fs::write(server.root.path().join("same.txt"), b"original").unwrap();
    let mut no_files = Vec::new();
    write_header(&mut no_files, "name=\"path\"");
    no_files.extend(b".\r\n--CShIntegrity--\r\n");
    let (status, response) = server.post("/api/files/upload", FORM, &no_files).await;
    assert_eq!(status, 400, "{response}");
    assert!(response.contains("MISSING_FILE"), "{response}");
    let mut duplicate = Vec::new();
    multipart_file("same.txt", b"first", &mut duplicate);
    multipart_file("same.txt", b"second", &mut duplicate);
    duplicate.extend(b"--CShIntegrity--\r\n");
    let (status, response) = server.post("/api/files/upload", FORM, &duplicate).await;
    assert_eq!(status, 409, "{response}");
    assert!(response.contains("PATH_EXISTS"), "{response}");
    assert_eq!(fs::read(server.root.path().join("same.txt")).unwrap(), b"original");
}

#[tokio::test]
async fn multipart_existing_file_requires_explicit_overwrite() {
    let server = Server::start().await;
    let target = server.root.path().join("same.txt");
    fs::write(&target, b"original").unwrap();
    for (policy, expected_status) in [(None, 409), (Some("false"), 409), (Some("invalid"), 400), (Some("true"), 200)] {
        let mut body = Vec::new();
        multipart_file("same.txt", b"replacement", &mut body);
        if let Some(policy) = policy {
            write_header(&mut body, "name=\"overwrite\"");
            body.extend(format!("{policy}\r\n").as_bytes());
        }
        body.extend(b"--CShIntegrity--\r\n");
        let (status, response) = server.post("/api/files/upload", FORM, &body).await;
        assert_eq!(status, expected_status, "{response}");
        if expected_status == 409 {
            assert!(response.contains("PATH_EXISTS"), "{response}");
        }
        let expected = if expected_status == 200 { &b"replacement"[..] } else { &b"original"[..] };
        assert_eq!(fs::read(&target).unwrap(), expected);
    }
}

#[tokio::test]
async fn multipart_rejects_case_aliases_before_writing_any_file() {
    let server = Server::start().await;
    let mut body = Vec::new();
    multipart_file("Run.in", b"first", &mut body);
    multipart_file("run.in", b"second", &mut body);
    body.extend(b"--CShIntegrity--\r\n");
    let (status, response) = server.post("/api/files/upload", FORM, &body).await;
    assert_eq!(status, 409, "{response}");
    assert!(response.contains("PATH_EXISTS"), "{response}");
    assert_eq!(fs::read_dir(server.root.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn multipart_late_list_conflict_preserves_all_original_files() {
    let server = Server::start().await;
    let existing = server.root.path().join("existing.txt");
    fs::write(&existing, b"preserve").unwrap();
    let mut body = Vec::new();
    multipart_file("fresh.txt", b"first", &mut body);
    multipart_file("existing.txt", b"second", &mut body);
    body.extend(b"--CShIntegrity--\r\n");
    let (status, response) = server.post("/api/files/upload", FORM, &body).await;
    assert_eq!(status, 409, "{response}");
    assert!(!server.root.path().join("fresh.txt").exists());
    assert_eq!(fs::read(&existing).unwrap(), b"preserve");
}

#[tokio::test]
async fn multipart_body_allows_overhead_but_enforces_file_limit() {
    let server = Server::start().await;
    let limit = 16 * 1024 * 1024;
    for (size, filename, expected_status) in [(limit, "exact.dat", 200), (limit + 1, "over.dat", 413)] {
        let mut body = Vec::with_capacity(size + 256);
        write_header(&mut body, &format!("name=\"file\"; filename=\"{filename}\""));
        body.resize(body.len() + size, b'x');
        body.extend(b"\r\n--CShIntegrity--\r\n");
        let (status, response) = server.post("/api/files/upload", FORM, &body).await;
        assert_eq!(status, expected_status, "{response}");
    }
    assert_eq!(fs::metadata(server.root.path().join("exact.dat")).unwrap().len(), limit as u64);
    assert!(!server.root.path().join("over.dat").exists());
}
