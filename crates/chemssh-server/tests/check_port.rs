use std::net::TcpListener;
use std::process::{Command, Output};

fn check_port(dir: &std::path::Path, host: &str, port: u16, reuse: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_chemssh"))
        .current_dir(dir)
        .args(["--check-port", "--workspace-root"])
        .arg(dir)
        .args([
            "--host",
            host,
            "--port",
            &port.to_string(),
            "--reuse-existing",
            reuse,
        ])
        .output()
        .expect("run chemssh --check-port")
}

#[test]
fn check_port_emits_json_with_consistent_exit_status() {
    let workspace = tempfile::tempdir().unwrap();
    let out = check_port(workspace.path(), "127.0.0.1", 0, "auto");
    assert!(out.status.success());
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["status"], "available");
    assert_eq!(report["in_use"], false);
    assert_eq!(report["reusable"], false);

    let use_port = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = use_port.local_addr().unwrap().port();
    let out = check_port(workspace.path(), "127.0.0.1", port, "never");
    assert_eq!(out.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["status"], "occupied");
    assert_eq!(report["in_use"], true);
    assert_eq!(report["reusable"], false);
    assert!(report["detail"].is_string());
}

#[cfg(any(unix, windows))]
#[test]
fn protected_instance_proves_tcp_identity_and_only_matching_owner_stops_it() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;
    use std::process::{Child, Stdio};
    use std::time::{Duration, Instant};

    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let workspace = tempfile::tempdir().unwrap();
    let config = workspace.path().join("instance-test.yaml");
    std::fs::write(
        &config,
        "security:\n  enable_token: true\n  token: 'disposable-test-token'\n",
    )
    .unwrap();
    let reserve = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = reserve.local_addr().unwrap();
    let port = address.port().to_string();
    drop(reserve);
    let base = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chemssh"));
        command
            .current_dir(workspace.path())
            .arg("--config")
            .arg(&config)
            .args(["--host", "127.0.0.1", "--port", &port, "--workspace-root"])
            .arg(workspace.path())
            .env_remove("CHEMSSH_LAUNCHER_TARGET")
            .env_remove("CHEMSSH_LAUNCHER_STOP");
        command
    };
    let mut server = ChildGuard(
        base()
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let end = Instant::now() + Duration::from_secs(5);
    let proof = loop {
        let request = base()
            .arg("--check-port")
            .env("CHEMSSH_LAUNCHER_TARGET", address.to_string())
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&request.stdout).unwrap();
        if let Some(key) = report["connection_key"].as_str() {
            assert_eq!(report["dial_address"], address.to_string());
            assert_eq!(report["existing_auth_required"], true);
            assert_eq!(report["existing_pid"], server.0.id());
            break key.to_owned();
        }
        assert!(Instant::now() < end, "ChemSSH test child did not register");
        std::thread::sleep(Duration::from_millis(20));
    };
    // Exercise the same TCP connection as a local Launcher: first validate
    // the challenge and only then send the token. A no-token request still
    // receives an authentication challenge, not a successful identity result.
    let mut peer = BufReader::new(TcpStream::connect(address).unwrap());
    peer.get_mut()
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut read_head = |request: &str| {
        peer.get_mut().write_all(request.as_bytes()).unwrap();
        let mut head = String::new();
        loop {
            let mut line = String::new();
            assert_ne!(
                peer.read_line(&mut line).unwrap(),
                0,
                "truncated HTTP reply"
            );
            if line == "\r\n" {
                return head;
            }
            head.push_str(&line);
        }
    };
    let nonce = [17u8; 32];
    let challenge = read_head(&format!(
        "HEAD /__chemssh_launcher_proof HTTP/1.1\r\nHost: {address}\r\nX-ChemSSH-Launcher-Nonce: {}\r\n\r\n",
        URL_SAFE_NO_PAD.encode(nonce)
    ));
    assert!(challenge.starts_with("HTTP/1.1 204"), "{challenge}");
    let signature = challenge
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("x-chemssh-launcher-signature")
                .then(|| value.trim())
        })
        .expect("instance proof signature");
    let key = URL_SAFE_NO_PAD.decode(&proof).unwrap();
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).unwrap();
    mac.update(b"chemssh-proxy-connection-v1\x00");
    mac.update(&nonce);
    mac.verify_slice(&URL_SAFE_NO_PAD.decode(signature).unwrap())
        .unwrap();
    let unauthenticated = read_head(&format!(
        "HEAD /api/system/identity HTTP/1.1\r\nHost: {address}\r\n\r\n"
    ));
    assert!(
        unauthenticated.starts_with("HTTP/1.1 401"),
        "{unauthenticated}"
    );
    let authenticated = read_head(&format!(
        "HEAD /api/system/identity HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer disposable-test-token\r\n\r\n"
    ));
    assert!(authenticated.starts_with("HTTP/1.1 200"), "{authenticated}");
    drop(peer);

    let ask_stop = |key: &str| {
        let mut child = base()
            .arg("--check-port")
            .env("CHEMSSH_LAUNCHER_TARGET", address.to_string())
            .env("CHEMSSH_LAUNCHER_STOP", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{key}").unwrap();
        child.wait_with_output().unwrap()
    };
    let bad = ask_stop("not-the-owner-key");
    assert!(!bad.status.success());
    assert!(server.0.try_wait().unwrap().is_none());
    let confirmed = ask_stop(&proof);
    assert!(
        confirmed.status.success(),
        "{}",
        String::from_utf8_lossy(&confirmed.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&confirmed.stdout).trim(),
        "ChemSSH instance acknowledged stop."
    );
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = server.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(Instant::now() < end, "verified test instance did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
}
