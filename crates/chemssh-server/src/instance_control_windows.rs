//! Windows counterpart of the Unix owner-only instance socket.
use super::InstanceIdentity;
use std::ffi::c_void;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{from_mut, null_mut};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, ServerOptions};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_PIPE_BUSY, ERROR_PIPE_NOT_CONNECTED, HANDLE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows_sys::Win32::System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

const MAX_IDENTITY_BYTES: usize = 64 * 1024;

fn denied(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

struct LocalAllocation(*mut c_void);
impl Drop for LocalAllocation {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

fn user_sid(process: HANDLE) -> io::Result<String> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let token = token.as_raw_handle();
    let mut size = 0;
    let initial = unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &mut size) };
    if initial != 0
        || io::Error::last_os_error().raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
        || (size as usize) < size_of::<TOKEN_USER>()
        || size > 4096
    {
        return Err(denied("could not size the Windows process user token"));
    }
    // TOKEN_USER contains a pointer, so provide pointer-aligned storage.
    let mut storage = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
    let mut used = 0;
    if unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            storage.as_mut_ptr().cast(),
            size,
            &mut used,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }

    let info = unsafe { &*storage.as_ptr().cast::<TOKEN_USER>() };
    let mut string_sid = null_mut();
    if unsafe { ConvertSidToStringSidW(info.User.Sid, &mut string_sid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _allocation = LocalAllocation(string_sid.cast());
    // ConvertSidToStringSidW supplies a valid NUL-terminated UTF-16 string.
    let mut len = 0;
    while unsafe { *string_sid.add(len) } != 0 {
        len += 1;
    }
    String::from_utf16(unsafe { std::slice::from_raw_parts(string_sid, len) })
        .map_err(io::Error::other)
}

fn current_user_sid() -> io::Result<String> {
    user_sid(unsafe { GetCurrentProcess() })
}

fn pipe_peer_pid(pipe: HANDLE, server_end: bool, own_sid: &str) -> io::Result<u32> {
    let read_pid = || -> io::Result<u32> {
        let mut pid = 0;
        let ok = unsafe {
            if server_end {
                GetNamedPipeClientProcessId(pipe, &mut pid)
            } else {
                GetNamedPipeServerProcessId(pipe, &mut pid)
            }
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if pid == 0 {
            return Err(denied("Windows instance pipe peer has no process ID"));
        }
        Ok(pid)
    };
    let pid = read_pid()?;
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    if user_sid(process.as_raw_handle())? != own_sid || read_pid()? != pid {
        return Err(denied("Windows instance pipe peer is not the current user"));
    }
    Ok(pid)
}

fn pipe_name(sid: &str, address: SocketAddr) -> io::Result<String> {
    let ip = match address {
        SocketAddr::V4(a) => format!("{:08x}", u32::from(*a.ip())),
        SocketAddr::V6(a) if a.scope_id() == 0 => format!("{:032x}", u128::from(*a.ip())),
        SocketAddr::V6(_) => return Err(denied("unsupported scoped IPv6 instance address")),
    };
    Ok(format!(
        r"\\.\pipe\chemssh-control-v1-{sid}-tcp-{ip}-{}",
        address.port()
    ))
}

fn candidates(address: SocketAddr) -> impl Iterator<Item = SocketAddr> {
    let alternate = match address {
        SocketAddr::V4(a) if a.ip().is_unspecified() => Some(Ipv4Addr::LOCALHOST.into()),
        SocketAddr::V4(_) => Some(Ipv4Addr::UNSPECIFIED.into()),
        SocketAddr::V6(a) if a.scope_id() != 0 => None,
        SocketAddr::V6(a) if a.ip().is_unspecified() => Some(Ipv6Addr::LOCALHOST.into()),
        SocketAddr::V6(_) => Some(Ipv6Addr::UNSPECIFIED.into()),
    };
    std::iter::once(address).chain(alternate.map(|ip| SocketAddr::new(ip, address.port())))
}

async fn connect(
    sid: &str,
    address: SocketAddr,
) -> io::Result<(BufReader<NamedPipeClient>, InstanceIdentity)> {
    let name = pipe_name(sid, address)?;
    let pipe = loop {
        // The server needs to identify our process, not impersonate our token.
        match ClientOptions::new()
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(&name)
        {
            Ok(pipe) => break pipe,
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(err) => return Err(err),
        }
    };
    let pid = pipe_peer_pid(pipe.as_raw_handle(), false, sid)?;
    let mut peer = BufReader::new(pipe);
    let mut line = Vec::new();
    (&mut peer)
        .take((MAX_IDENTITY_BYTES + 1) as u64)
        .read_until(b'\n', &mut line)
        .await?;
    if line.len() > MAX_IDENTITY_BYTES || !line.ends_with(b"\n") {
        return Err(denied("invalid Windows instance reply length"));
    }
    let identity: InstanceIdentity = serde_json::from_slice(&line)?;
    if identity.app != "chemssh"
        || identity.address != address
        || identity.pid != pid
        || !Path::new(&identity.workspace_root).is_absolute()
    {
        return Err(denied("invalid Windows instance reply"));
    }
    Ok((peer, identity))
}

pub(super) async fn probe(address: SocketAddr) -> Option<InstanceIdentity> {
    let sid = current_user_sid().ok()?;
    for candidate in candidates(address) {
        if let Ok(Ok((_, identity))) =
            tokio::time::timeout(Duration::from_millis(500), connect(&sid, candidate)).await
        {
            return Some(identity);
        }
    }
    None
}

pub(super) async fn request_stop(address: SocketAddr, key: &str) -> io::Result<()> {
    let sid = current_user_sid()?;
    tokio::time::timeout(Duration::from_secs(1), async {
        let (mut peer, identity) = connect(&sid, address).await?;
        if identity.connection_key.as_deref() != Some(key) {
            return Err(denied("ChemSSH instance changed before stop"));
        }

        peer.get_mut()
            .write_all(format!("stop {key}\n").as_bytes())
            .await?;
        let mut reply = Vec::new();
        (&mut peer).take(16).read_until(b'\n', &mut reply).await?;
        if reply != b"stopping\n" {
            return Err(denied("ChemSSH did not acknowledge stop"));
        }
        Ok(())
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "ChemSSH instance stop timed out"))?
}

pub(crate) struct Registration(tokio::task::JoinHandle<()>);
impl Drop for Registration {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) fn register(
    identity: InstanceIdentity,
    stop: CancellationToken,
) -> io::Result<Registration> {
    let mut reply = serde_json::to_vec(&identity)?;
    reply.push(b'\n');
    if reply.len() > MAX_IDENTITY_BYTES {
        return Err(denied("oversized Windows instance reply"));
    }
    let own_sid = current_user_sid()?;
    let name = pipe_name(&own_sid, identity.address)?;
    let expected = identity.connection_key.map(|key| format!("stop {key}\n"));
    // A protected DACL grants access only to this user. A first-instance
    // reservation prevents silently joining somebody else's pipe listeners.
    let sddl = wide(&format!("D:P(A;;GA;;;{own_sid})"));
    let mut descriptor = null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let _descriptor = LocalAllocation(descriptor);
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // SECURITY_ATTRIBUTES and the descriptor remain valid for the CreateNamedPipeW call.
    let mut pipe = unsafe {
        ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .max_instances(1)
            .out_buffer_size(MAX_IDENTITY_BYTES as u32)
            .create_with_security_attributes_raw(name, from_mut(&mut attributes).cast())?
    };
    let task = tokio::spawn(async move {
        // Reuse this server handle after each request. Closing and recreating
        // the last instance would leave a race to claim its pipe name.
        while pipe.connect().await.is_ok() {
            if pipe_peer_pid(pipe.as_raw_handle(), true, &own_sid).is_ok() {
                let request = tokio::time::timeout(Duration::from_millis(500), async {
                    pipe.write_all(&reply).await?;
                    let Some(expected) = expected.as_ref() else {
                        return Ok(false);
                    };
                    let mut request = Vec::new();
                    BufReader::new(&mut pipe)
                        .take(64)
                        .read_until(b'\n', &mut request)
                        .await?;
                    if request != expected.as_bytes() {
                        return Ok::<_, io::Error>(false);
                    }
                    pipe.write_all(b"stopping\n").await?;
                    Ok(true)
                })
                .await;
                if matches!(request, Ok(Ok(true))) {
                    // Don't disconnect immediately: Windows can discard the
                    // acknowledgement before the client reads it. The normal
                    // client closes after it receives the complete reply.
                    let _ =
                        tokio::time::timeout(Duration::from_millis(250), pipe.read(&mut [0; 1]))
                            .await;
                    stop.cancel();
                    break;
                }
            }
            if let Err(err) = pipe.disconnect() {
                if err.raw_os_error() != Some(ERROR_PIPE_NOT_CONNECTED as i32) {
                    break;
                }
            }
        }
    });
    Ok(Registration(task))
}
