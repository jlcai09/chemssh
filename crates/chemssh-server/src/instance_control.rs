//! Authenticate an existing instance to local CLI callers without sending a
//! configured bearer token to an as-yet untrusted TCP listener.
use std::net::SocketAddr;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct InstanceIdentity {
    pub app: String,
    pub address: SocketAddr,
    pub pid: u32,
    pub workspace_root: String,
    pub auth_required: bool,
    #[serde(default)]
    pub connection_key: Option<String>,
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::fs::{self, File, OpenOptions};
    use std::io;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::os::unix::fs::{
        DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt,
    };
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use nix::fcntl::{Flock, FlockArg};
    use nix::unistd::geteuid;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio_util::sync::CancellationToken;
    use tokio::net::{UnixListener, UnixStream};

    const MAX_IDENTITY_BYTES: usize = 64 * 1024;

    fn denied(message: &str) -> io::Error {
        io::Error::new(io::ErrorKind::PermissionDenied, message)
    }

    fn owner_directory(create: bool) -> io::Result<PathBuf> {
        let path = PathBuf::from(format!("/tmp/chemssh-control-{}", geteuid()));
        if create {
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_dir() || meta.uid() != geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return Err(denied(
                "ChemSSH instance directory is not private to the current user",
            ));
        }
        Ok(path)
    }

    fn socket_path(root: &Path, address: SocketAddr) -> Option<PathBuf> {
        let ip = match address {
            SocketAddr::V4(a) => format!("{:08x}", u32::from(*a.ip())),
            SocketAddr::V6(a) if a.scope_id() == 0 => format!("{:032x}", u128::from(*a.ip())),
            SocketAddr::V6(_) => return None,
        };
        Some(root.join(format!("tcp-{ip}-{}.sock", address.port())))
    }

    fn owner_socket(path: &Path) -> io::Result<fs::Metadata> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.file_type().is_socket() || meta.uid() != geteuid().as_raw() {
            return Err(denied("ChemSSH instance socket has invalid type or owner"));
        }
        Ok(meta)
    }

    pub(super) fn candidates(address: SocketAddr) -> Vec<SocketAddr> {
        let mut result = vec![address];
        let alternate = match address {
            SocketAddr::V4(a) if a.ip().is_unspecified() => Ipv4Addr::LOCALHOST.into(),
            SocketAddr::V6(a) if a.ip().is_unspecified() => Ipv6Addr::LOCALHOST.into(),
            SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            SocketAddr::V6(a) if a.scope_id() == 0 => Ipv6Addr::UNSPECIFIED.into(),
            SocketAddr::V6(_) => return result,
        };
        result.push(SocketAddr::new(alternate, address.port()));
        result
    }

    pub(super) async fn probe(address: SocketAddr) -> Option<InstanceIdentity> {
        let root = owner_directory(false).ok()?;
        for candidate in candidates(address) {
            let Some(path) = socket_path(&root, candidate) else {
                continue;
            };
            let Ok(meta) = owner_socket(&path) else {
                continue;
            };
            if meta.mode() & 0o077 != 0 {
                continue;
            }
            let result = tokio::time::timeout(Duration::from_millis(300), async {
                let stream = UnixStream::connect(path).await?;
                if stream.peer_cred()?.uid() != geteuid().as_raw() {
                    return Err(denied(
                        "ChemSSH instance socket peer is not the current user",
                    ));
                }
                let mut data = Vec::new();
                BufReader::new(stream)
                    .take((MAX_IDENTITY_BYTES + 1) as u64)
                    .read_until(b'\n', &mut data)
                    .await?;
                if data.len() > MAX_IDENTITY_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "instance reply too large",
                    ));
                }
                let identity: InstanceIdentity = serde_json::from_slice(&data)?;
                if identity.app != "chemssh"
                    || identity.address != candidate
                    || identity.pid == 0
                    || !Path::new(&identity.workspace_root).is_absolute()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid instance reply",
                    ));
                }
                Ok::<_, io::Error>(identity)
            })
            .await;
            if let Ok(Ok(identity)) = result {
                return Some(identity);
            }
        }
        None
    }

    pub(crate) struct Registration {
        task: tokio::task::JoinHandle<()>,
        socket: PathBuf,
        inode: u64,
        _lock: Flock<File>,
    }

    impl Drop for Registration {
        fn drop(&mut self) {
            self.task.abort();
            if owner_socket(&self.socket).is_ok_and(|meta| meta.ino() == self.inode) {
                let _ = fs::remove_file(&self.socket);
            }
        }
    }

    pub(super) async fn request_stop(address: SocketAddr, key: &str) -> io::Result<()> {
        let root = owner_directory(false)?;
        let path = socket_path(&root, address).ok_or_else(|| denied("unsupported stop address"))?;
        if owner_socket(&path)?.mode() & 0o077 != 0 {
            return Err(denied("ChemSSH instance socket is not private"));
        }
        tokio::time::timeout(Duration::from_secs(1), async {
            let stream = UnixStream::connect(path).await?;
            if stream.peer_cred()?.uid() != geteuid().as_raw() {
                return Err(denied("ChemSSH control socket owner changed"));
            }
            let mut peer = BufReader::new(stream);
            let mut line = Vec::new();
            (&mut peer).take((MAX_IDENTITY_BYTES + 1) as u64).read_until(b'\n', &mut line).await?;
            if line.len() > MAX_IDENTITY_BYTES {
                return Err(denied("oversized instance reply"));
            }
            let proof: InstanceIdentity = serde_json::from_slice(&line)?;
            if proof.app != "chemssh" || proof.address != address || proof.connection_key.as_deref() != Some(key) {
                return Err(denied("ChemSSH instance changed before stop"));
            }
            peer.get_mut().write_all(format!("stop {key}\n").as_bytes()).await?;
            line.clear();
            (&mut peer).take(16).read_until(b'\n', &mut line).await?;
            if line != b"stopping\n" { return Err(denied("ChemSSH did not acknowledge stop")); }
            Ok(())
        }).await.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "ChemSSH instance stop timed out"))?
    }

    pub(super) fn register(
        identity: InstanceIdentity,
        stop: CancellationToken,
    ) -> io::Result<Registration> {
        let mut reply = serde_json::to_vec(&identity)?;
        reply.push(b'\n');
        if reply.len() > MAX_IDENTITY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "instance reply too large",
            ));
        }
        let stop_request = identity.connection_key.as_ref().map(|key| format!("stop {key}\n"));
        let root = owner_directory(true)?;
        let socket = socket_path(&root, identity.address)
            .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "scoped IPv6 instance"))?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(socket.with_extension("lock"))?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.uid() != geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return Err(denied(
                "ChemSSH instance lock is not private to the current user",
            ));
        }
        let lock = Flock::lock(file, FlockArg::LockExclusiveNonblock)
            .map_err(|(_, err)| io::Error::from_raw_os_error(err as i32))?;
        // Registration starts only after owning the real TCP bind. The lock
        // allows recovery of this same user's socket after an abrupt exit.
        match owner_socket(&socket) {
            Ok(_) => fs::remove_file(&socket)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let listener = UnixListener::bind(&socket)?;
        if let Err(err) = fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(&socket);
            return Err(err);
        }
        let inode = owner_socket(&socket)?.ino();
        let task = tokio::spawn(async move {
            while let Ok((mut peer, _)) = listener.accept().await {
                if peer
                    .peer_cred()
                    .is_ok_and(|cred| cred.uid() == geteuid().as_raw())
                {
                    // The entire trusted, small reply fits in a socket buffer;
                    // the timeout prevents a stalled local reader blocking proof.
                    let _ = tokio::time::timeout(Duration::from_millis(180), async {
                        peer.write_all(&reply).await?;
                        if let Some(expected) = stop_request.as_ref() {
                            let mut request = Vec::new();
                            BufReader::new(&mut peer).take(64).read_until(b'\n', &mut request).await?;
                            if request == expected.as_bytes() {
                                peer.write_all(b"stopping\n").await?;
                                stop.cancel();
                            }
                        }
                        Ok::<_, io::Error>(())
                    }).await;
                }
            }
        });
        Ok(Registration {
            task,
            socket,
            inode,
            _lock: lock,
        })
    }
}

#[cfg(windows)]
#[path = "instance_control_windows.rs"]
mod windows;

#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

#[cfg(any(unix, windows))]
pub(super) async fn probe(address: SocketAddr) -> Option<InstanceIdentity> {
    platform::probe(address).await
}

#[cfg(not(any(unix, windows)))]
pub(super) async fn probe(_address: SocketAddr) -> Option<InstanceIdentity> {
    // No owner-authenticated probe is implemented here. Fail closed.
    None
}

#[cfg(any(unix, windows))]
pub(super) fn register(
    identity: InstanceIdentity,
    stop: tokio_util::sync::CancellationToken,
) -> std::io::Result<platform::Registration> {
    platform::register(identity, stop)
}

#[cfg(any(unix, windows))]
pub(super) async fn request_stop(address: SocketAddr, key: &str) -> std::io::Result<()> {
    platform::request_stop(address, key).await
}

// The key is generated per process and shared only over the owner socket.
// A fresh keep-alive connection must prove possession before the launcher
// forwards credentials on that *same* connection.
pub(super) const PROOF_PATH: &str = "/__chemssh_launcher_proof";
pub(super) const PROOF_NONCE: &str = "x-chemssh-launcher-nonce";
pub(super) const PROOF_SIGNATURE: &str = "x-chemssh-launcher-signature";

pub(super) fn connection_key() -> std::io::Result<[u8; 32]> {
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|error| std::io::Error::other(error.to_string()))?;
    Ok(key)
}

pub(super) fn with_connection_proof(app: axum::Router, key: [u8; 32]) -> axum::Router {
    use axum::http::{HeaderMap, HeaderValue, StatusCode};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;

    app.route(PROOF_PATH, axum::routing::head(move |headers: HeaderMap| async move {
        let Some(nonce) = headers.get(PROOF_NONCE)
            .and_then(|value| URL_SAFE_NO_PAD.decode(value.as_bytes()).ok())
            .filter(|value| value.len() == 32)
        else {
            return (StatusCode::BAD_REQUEST, HeaderMap::new());
        };
        let mut mac = Hmac::<Sha256>::new_from_slice(&key).expect("valid HMAC key");
        mac.update(b"chemssh-proxy-connection-v1\0");
        mac.update(&nonce);
        let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        let mut response = HeaderMap::new();
        response.insert(PROOF_SIGNATURE, HeaderValue::from_str(&signature).expect("base64 header"));
        response.insert(axum::http::header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        (StatusCode::NO_CONTENT, response)
    }))
}
