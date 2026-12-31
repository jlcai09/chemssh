use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use flate2::read::MultiGzDecoder;
use lzma_rust2::XzReader;
use serde::Serialize;
use tar::Archive as TarArchive;
use zip::ZipArchive;

use crate::error::{AppError, AppResult};
use crate::services::file_service::rename_noreplace;
use crate::services::scheduler::command_exists;

pub const ARCHIVE_PREFIX: &str = "archive";
pub const ARCHIVE_NEW_STEM: &str = "_new";
pub const ZSTD_LEVEL: &str = "-1";
pub const MAX_ARCHIVE_ENTRIES: usize = 100_000;
pub const MAX_ARCHIVE_EXPANDED_BYTES: u64 = 10 * 1024 * 1024 * 1024;
pub const MAX_ARCHIVE_PATH_DEPTH: usize = 64;
pub const MAX_TAR_STREAM_OVERHEAD_BYTES: u64 = 128 * 1024 * 1024;
pub const COMPRESS_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_DIAGNOSTIC_BYTES: usize = 500;
const MAX_7Z_LIST_BYTES: u64 = 64 * 1024 * 1024;

pub const EXTRACT_SUFFIXES: &[&str] = &[
    ".tar.zst", ".tzst", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar", ".zst", ".gz", ".xz",
    ".zip", ".7z",
];

pub const FORMAT_SUFFIXES: &[(&str, &str)] = &[
    ("tar.zst", ".tar.zst"),
    ("tar.gz", ".tar.gz"),
    ("tar.xz", ".tar.xz"),
    ("tar", ".tar"),
    ("zip", ".zip"),
    ("7z", ".7z"),
];

pub const FORMAT_TOOLS: &[(&str, &[&str])] = &[
    ("tar.zst", &["tar", "zstd"]),
    ("tar.gz", &["tar", "gzip"]),
    ("tar.xz", &["tar", "xz"]),
    ("tar", &["tar"]),
    ("zip", &["zip"]),
    ("7z", &["7z"]),
];

pub const PROBE_TOOLS: &[&str] = &["tar", "zstd", "gzip", "xz", "zip", "unzip", "7z"];

#[derive(Debug, Clone, Serialize)]
pub struct ArchiveToolsResponse {
    pub tar: bool,
    pub zstd: bool,
    pub gzip: bool,
    pub xz: bool,
    pub zip: bool,
    pub unzip: bool,
    pub seven_zip: bool,
    pub formats: Vec<String>,
    pub extract_suffixes: Vec<String>,
}

pub fn probe_archive_tools() -> ArchiveToolsResponse {
    let mut tools = BTreeMap::new();
    for tool in PROBE_TOOLS {
        tools.insert((*tool).to_string(), command_exists(tool));
    }
    let has = |name: &str| tools.get(name).copied().unwrap_or(false);
    let formats = FORMAT_TOOLS
        .iter()
        .filter(|(_, reqs)| reqs.iter().all(|t| has(t)))
        .map(|(fmt, _)| (*fmt).to_string())
        .collect();
    let has_7z = has("7z");
    let extract_suffixes = EXTRACT_SUFFIXES
        .iter()
        .filter(|suf| **suf != ".7z" || has_7z)
        .map(|s| (*s).to_string())
        .collect();
    ArchiveToolsResponse {
        tar: has("tar"),
        zstd: has("zstd"),
        gzip: has("gzip"),
        xz: has("xz"),
        zip: has("zip"),
        unzip: has("unzip"),
        seven_zip: has_7z,
        formats,
        extract_suffixes,
    }
}

pub fn format_suffix(format: &str) -> Option<&'static str> {
    FORMAT_SUFFIXES
        .iter()
        .find(|(k, _)| *k == format)
        .map(|(_, v)| *v)
}

pub fn extract_suffix(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    EXTRACT_SUFFIXES
        .iter()
        .copied()
        .find(|suf| lower.ends_with(suf) && lower.len() > suf.len())
}

pub fn unique_target_path(dir: &Path, stem: &str, suffix: &str) -> PathBuf {
    let mut candidate = dir.join(format!("{stem}{suffix}"));
    let mut n = 0usize;
    while candidate.exists() || fs::symlink_metadata(&candidate).is_ok() {
        n += 1;
        let extra = ARCHIVE_NEW_STEM.repeat(n);
        candidate = dir.join(format!("{stem}{extra}{suffix}"));
    }
    candidate
}

fn safe_member_parts(name: &str, is_dir: bool) -> AppResult<Vec<String>> {
    let normalized = name.replace('\\', "/");
    if normalized.is_empty() || normalized.starts_with('/') || normalized.contains('\0') {
        return Err(AppError::bad_request(
            "INVALID_ARCHIVE_PATH",
            "Archive contains an invalid path",
        ));
    }
    let normalized = normalized.strip_prefix("./").unwrap_or(&normalized);
    let normalized = if is_dir {
        normalized.trim_end_matches('/')
    } else {
        normalized
    };
    if (normalized.is_empty() || normalized == ".") && is_dir {
        return Ok(Vec::new());
    }
    let parts: Vec<String> = normalized
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .map(ToOwned::to_owned)
        .collect();
    if parts.is_empty()
        || parts.len() > MAX_ARCHIVE_PATH_DEPTH
        || parts.iter().any(|p| p == ".." || p.contains(':'))
    {
        return Err(AppError::bad_request(
            "UNSAFE_ARCHIVE_PATH",
            "Archive contains an unsafe path",
        ));
    }
    Ok(parts)
}

fn join_parts(root: &Path, parts: &[String]) -> PathBuf {
    let mut out = root.to_path_buf();
    for p in parts {
        out.push(p);
    }
    out
}

fn open_member_exclusive(target: &Path) -> AppResult<File> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(|e| AppError::bad_request("ARCHIVE_EXTRACT_FAILED", e.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

fn copy_bounded(
    src: &mut impl Read,
    dst: &mut impl Write,
    remaining: &mut u64,
    expected_max: Option<u64>,
) -> AppResult<u64> {
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = src
            .read(&mut buf)
            .map_err(|e| AppError::bad_request("ARCHIVE_EXTRACT_FAILED", e.to_string()))?;
        if n == 0 {
            break;
        }
        let chunk = n as u64;
        if chunk > *remaining {
            return Err(AppError::payload_too_large(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Archive expanded size limit exceeded",
            ));
        }
        *remaining -= chunk;
        total += chunk;
        if let Some(max) = expected_max
            && total > max
        {
            return Err(AppError::payload_too_large(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Archive member exceeded declared size",
            ));
        }
        dst.write_all(&buf[..n])?;
    }
    Ok(total)
}

/// Compress selected entries inside `parent_dir` using argv-only external tools (no shell).
pub fn compress_entries(
    parent_dir: &Path,
    entry_names: &[String],
    format: &str,
    archive_name: Option<&str>,
) -> AppResult<PathBuf> {
    let fmt = format.trim().to_ascii_lowercase();
    let suffix = format_suffix(&fmt).ok_or_else(|| {
        AppError::bad_request(
            "UNSUPPORTED_ARCHIVE_FORMAT",
            format!("Unsupported archive format: {format}"),
        )
    })?;
    let reqs = FORMAT_TOOLS
        .iter()
        .find(|(k, _)| *k == fmt)
        .map(|(_, v)| *v)
        .unwrap_or(&[]);
    for tool in reqs {
        if !command_exists(tool) {
            return Err(AppError::bad_request(
                "ARCHIVE_TOOL_UNAVAILABLE",
                format!("Required tool '{tool}' is not installed"),
            ));
        }
    }
    if entry_names.is_empty() {
        return Err(AppError::bad_request(
            "EMPTY_SELECTION",
            "No entries selected for compression",
        ));
    }
    for name in entry_names {
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
            || name.contains('\0')
        {
            return Err(AppError::bad_request(
                "INVALID_NAME",
                format!("Invalid entry name: {name}"),
            ));
        }
    }

    let base_stem = if let Some(custom) = archive_name.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = custom.to_ascii_lowercase();
        let stripped = if lower.ends_with(suffix) {
            &custom[..custom.len() - suffix.len()]
        } else {
            custom
        };
        if stripped.is_empty()
            || stripped.contains('/')
            || stripped.contains('\\')
            || stripped.contains('\0')
        {
            return Err(AppError::bad_request("INVALID_NAME", "Invalid archive name"));
        }
        stripped.to_string()
    } else if entry_names.len() == 1 {
        entry_names[0].clone()
    } else {
        ARCHIVE_PREFIX.to_string()
    };

    let target = unique_target_path(parent_dir, &base_stem, suffix);
    let stage_dir = tempfile::Builder::new()
        .prefix(".chemssh-compress-")
        .tempdir_in(parent_dir)?;
    let staged_archive = stage_dir.path().join(format!("output{suffix}"));

    run_compress_command(parent_dir, entry_names, &fmt, &staged_archive)?;

    // The preliminary name selection is advisory; concurrent creation must be rejected
    // by the publish operation rather than clobbered.
    publish_noreplace(&staged_archive, &target)?;
    Ok(target)
}

fn publish_noreplace(source: &Path, target: &Path) -> AppResult<()> {
    // Hard links provide atomic no-replace publication for files on filesystems
    // where the platform's exclusive rename is not implemented.
    if fs::symlink_metadata(source)?.is_file() {
        match fs::hard_link(source, target) {
            Ok(()) => {
                // The stage directory is private and its owner will remove it.
                let _ = fs::remove_file(source);
                return Ok(());
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                return Err(AppError::conflict(
                    "PATH_EXISTS",
                    format!("Archive target already exists: {}", target.display()),
                ));
            }
            Err(_) => {}
        }
    }
    rename_noreplace(source, target).map_err(|err| {
        if err.kind() == io::ErrorKind::AlreadyExists {
            AppError::conflict("PATH_EXISTS", format!("Archive target already exists: {}", target.display()))
        } else {
            let unsupported = err.kind() == io::ErrorKind::Unsupported;
            #[cfg(unix)]
            let unsupported = unsupported
                || matches!(err.raw_os_error(), Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP));
            if unsupported {
                AppError::internal(
                    "ARCHIVE_PUBLISH_UNSUPPORTED",
                    "This filesystem does not support exclusive archive publication",
                )
            } else {
                err.into()
            }
        }
    })
}

struct ArchiveChild {
    child: std::process::Child,
    diagnostic: Option<std::thread::JoinHandle<Vec<u8>>>,
    finished: bool,
}

impl ArchiveChild {
    fn spawn(command: &mut Command) -> AppResult<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.stderr(Stdio::piped()).spawn()?;
        let diagnostic = std::thread::spawn({
            let mut stderr = child.stderr.take().expect("piped archive stderr");
            move || {
                let mut prefix = Vec::with_capacity(MAX_DIAGNOSTIC_BYTES);
                let mut buf = [0u8; 8192];
                while let Ok(n) = stderr.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let keep = n.min(MAX_DIAGNOSTIC_BYTES - prefix.len());
                    prefix.extend_from_slice(&buf[..keep]);
                }
                prefix
            }
        });
        Ok(Self { child, diagnostic: Some(diagnostic), finished: false })
    }

    fn wait_until(&mut self, deadline: Instant, label: &str) -> AppResult<()> {
        let status = loop {
            if let Some(status) = self.child.try_wait()? {
                self.finished = true;
                break status;
            }
            if Instant::now() >= deadline {
                return Err(Self::timeout(label));
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        while self.diagnostic.as_ref().is_some_and(|task| !task.is_finished()) {
            if Instant::now() >= deadline {
                // The process exited, but one of its descendants retained the pipe.
                self.terminate_group();
                return Err(Self::timeout(label));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let stderr = self.diagnostic.take().and_then(|task| task.join().ok()).unwrap_or_default();
        if !status.success() {
            return Err(AppError::internal(
                "ARCHIVE_COMPRESS_FAILED",
                format!("{label} failed ({status}): {}", String::from_utf8_lossy(&stderr).trim()),
            ));
        }
        Ok(())
    }

    fn timeout(label: &str) -> AppError {
        AppError::new(
            "ARCHIVE_TIMEOUT",
            format!("{label} timed out"),
            axum::http::StatusCode::GATEWAY_TIMEOUT,
        )
    }

    fn terminate_group(&self) {
        #[cfg(unix)]
        {
            // spawn created a separate process group; do not signal the server's group.
            if let Ok(pgid) = i32::try_from(self.child.id()) {
                unsafe { libc::kill(-pgid, libc::SIGKILL); }
            }
        }
    }
}

impl Drop for ArchiveChild {
    fn drop(&mut self) {
        if !self.finished {
            self.terminate_group();
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        // Never join a drainer on a timeout when an inherited pipe might still be open.
    }
}

fn run_timed(command: &mut Command, label: &str) -> AppResult<()> {
    ArchiveChild::spawn(command)?.wait_until(Instant::now() + COMPRESS_TIMEOUT, label)
}

fn run_compress_command(
    parent_dir: &Path,
    entry_names: &[String],
    fmt: &str,
    out_path: &Path,
) -> AppResult<()> {
    let members: Vec<String> = entry_names
        .iter()
        .map(|name| {
            if name.starts_with("./") {
                name.clone()
            } else {
                format!("./{name}")
            }
        })
        .collect();
    match fmt {
        "tar" => {
            let mut command = Command::new("tar");
            command
                .current_dir(parent_dir)
                .arg("-cf")
                .arg(out_path)
                .arg("--")
                .args(&members)
                .stdout(Stdio::null());
            run_timed(&mut command, "tar")
        }
        "tar.gz" => {
            let mut command = Command::new("tar");
            command
                .current_dir(parent_dir)
                .arg("-czf")
                .arg(out_path)
                .arg("--")
                .args(&members)
                .stdout(Stdio::null());
            run_timed(&mut command, "tar.gz")
        }
        "tar.xz" => {
            let mut command = Command::new("tar");
            command
                .current_dir(parent_dir)
                .arg("-cJf")
                .arg(out_path)
                .arg("--")
                .args(&members)
                .stdout(Stdio::null());
            run_timed(&mut command, "tar.xz")
        }
        "tar.zst" => {
            let deadline = Instant::now() + COMPRESS_TIMEOUT;
            let mut tar_child = ArchiveChild::spawn(Command::new("tar")
                .current_dir(parent_dir)
                .arg("-cf")
                .arg("-")
                .arg("--")
                .args(&members)
                .stdout(Stdio::piped()))?;
            let tar_stdout = tar_child.child
                .stdout
                .take()
                .ok_or_else(|| AppError::internal("ARCHIVE_COMPRESS_FAILED", "missing tar stdout"))?;
            let mut zstd_child = ArchiveChild::spawn(Command::new("zstd")
                .args([ZSTD_LEVEL, "-T0", "-q", "-o"])
                .arg(out_path)
                .stdin(tar_stdout)
                .stdout(Stdio::null()))?;
            // Both stderr streams are already being drained. The entire pipeline
            // has one deadline, and either child is reaped on early return.
            zstd_child.wait_until(deadline, "zstd")?;
            tar_child.wait_until(deadline, "tar")
        }
        "zip" => {
            let mut command = Command::new("zip");
            command
                .current_dir(parent_dir)
                .arg("-q")
                .arg("-r")
                .arg(out_path)
                .arg("--")
                .args(&members)
                .stdout(Stdio::null());
            run_timed(&mut command, "zip")
        }
        "7z" => {
            let mut command = Command::new("7z");
            command
                .current_dir(parent_dir)
                .arg("a")
                .arg("-bd")
                .arg(out_path)
                .arg("--")
                .args(&members)
                .stdout(Stdio::null());
            run_timed(&mut command, "7z")
        }
        other => Err(AppError::bad_request(
            "UNSUPPORTED_ARCHIVE_FORMAT",
            format!("Unsupported archive format: {other}"),
        )),
    }
}

/// Extract an archive into a new folder inside `target_directory` (or next to the archive).
pub fn extract_archive(archive_path: &Path, target_directory: Option<&Path>) -> AppResult<PathBuf> {
    let file_name = archive_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| AppError::bad_request("INVALID_ARCHIVE", "Invalid archive filename"))?;
    let suffix = extract_suffix(file_name).ok_or_else(|| {
        AppError::bad_request(
            "UNSUPPORTED_ARCHIVE_FORMAT",
            format!("Unsupported archive extension: {file_name}"),
        )
    })?;
    let parent = match target_directory {
        Some(dir) => dir,
        None => archive_path
            .parent()
            .ok_or_else(|| AppError::bad_request("INVALID_ARCHIVE", "Archive has no parent dir"))?,
    };
    if !parent.is_dir() {
        return Err(AppError::bad_request(
            "NOT_A_DIRECTORY",
            "Target directory does not exist or is not a directory",
        ));
    }
    let stem = &file_name[..file_name.len() - suffix.len()];

    let stage_dir = tempfile::Builder::new()
        .prefix(".chemssh-extract-")
        .tempdir_in(parent)?;
    let extract_root = stage_dir.path().join("payload");
    fs::create_dir_all(&extract_root)?;

    let lower_suffix = suffix.to_ascii_lowercase();
    match lower_suffix.as_str() {
        ".zip" => extract_zip(archive_path, &extract_root)?,
        ".tar" => extract_tar(File::open(archive_path)?, &extract_root)?,
        ".tar.gz" | ".tgz" => extract_tar(MultiGzDecoder::new(File::open(archive_path)?), &extract_root)?,
        ".tar.zst" | ".tzst" => {
            let dec = zstd::stream::Decoder::new(File::open(archive_path)?)
                .map_err(|e| AppError::bad_request("ARCHIVE_EXTRACT_FAILED", e.to_string()))?;
            extract_tar(dec, &extract_root)?;
        }
        ".tar.xz" | ".txz" => {
            let dec = XzReader::new(File::open(archive_path)?, false);
            extract_tar(dec, &extract_root)?;
        }
        ".gz" => {
            let mut dec = MultiGzDecoder::new(File::open(archive_path)?);
            let mut remaining = MAX_ARCHIVE_EXPANDED_BYTES;
            let mut out = open_member_exclusive(&extract_root.join(stem))?;
            copy_bounded(&mut dec, &mut out, &mut remaining, None)?;
        }
        ".zst" => {
            let mut dec = zstd::stream::Decoder::new(File::open(archive_path)?)
                .map_err(|e| AppError::bad_request("ARCHIVE_EXTRACT_FAILED", e.to_string()))?;
            let mut remaining = MAX_ARCHIVE_EXPANDED_BYTES;
            let mut out = open_member_exclusive(&extract_root.join(stem))?;
            copy_bounded(&mut dec, &mut out, &mut remaining, None)?;
        }
        ".xz" => {
            let mut dec = XzReader::new(File::open(archive_path)?, false);
            let mut remaining = MAX_ARCHIVE_EXPANDED_BYTES;
            let mut out = open_member_exclusive(&extract_root.join(stem))?;
            copy_bounded(&mut dec, &mut out, &mut remaining, None)?;
        }
        ".7z" => {
            if !command_exists("7z") {
                return Err(AppError::bad_request(
                    "ARCHIVE_TOOL_UNAVAILABLE",
                    "7z tool is not installed",
                ));
            }
            prevalidate_7z_archive(archive_path)?;
            let out_arg = format!("-o{}", extract_root.display());
            let mut command = Command::new("7z");
            command
                .arg("x")
                .arg("-y")
                .arg("-bd")
                .arg(&out_arg)
                .arg("--")
                .arg(archive_path)
                .stdout(Stdio::null());
            run_timed(&mut command, "7z extract")?;
            validate_extracted_tree(&extract_root)?;
        }
        _ => {
            return Err(AppError::bad_request(
                "UNSUPPORTED_ARCHIVE_FORMAT",
                format!("Unsupported archive format: {suffix}"),
            ));
        }
    }

    publish_staged_tree(&extract_root, parent)?;
    Ok(parent.to_path_buf())
}

fn publish_staged_tree(source: &Path, destination: &Path) -> AppResult<()> {
    let mut items: Vec<PathBuf> = fs::read_dir(source)?
        .map(|e| e.map(|e| e.path()))
        .collect::<io::Result<_>>()?;
    items.sort_by(|a, b| a.file_name().cmp(&b.file_name()));

    for item in &items {
        let Some(name) = item.file_name() else {
            continue;
        };
        let target = destination.join(name);
        if fs::symlink_metadata(&target).is_ok() {
            return Err(AppError::conflict(
                "PATH_EXISTS",
                format!("Archive extraction target already exists: {}", target.display()),
            ));
        }
        let meta = fs::symlink_metadata(item)?;
        if meta.file_type().is_symlink() {
            return Err(AppError::bad_request(
                "UNSAFE_ARCHIVE_ENTRY",
                format!("Archive contains symbolic links: {}", name.to_string_lossy()),
            ));
        }
    }

    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for item in items {
        let Some(name) = item.file_name() else {
            continue;
        };
        let target = destination.join(name);
        if let Err(err) = publish_noreplace(&item, &target) {
            let mut rollback_errs = Vec::new();
            for (orig_src, orig_dst) in moved.into_iter().rev() {
                if let Err(re) = rename_noreplace(&orig_dst, &orig_src) {
                    rollback_errs.push(format!("{}: {re}", orig_dst.display()));
                }
            }
            if !rollback_errs.is_empty() {
                return Err(AppError::internal(
                    "ARCHIVE_ROLLBACK_FAILED",
                    format!(
                        "Archive publish failed and rollback was incomplete: {}",
                        rollback_errs.join("; ")
                    ),
                ));
            }
            return Err(err);
        }
        moved.push((item, target));
    }
    Ok(())
}

fn prevalidate_7z_archive(archive_path: &Path) -> AppResult<()> {
    let mut capture = tempfile::tempfile()?;
    run_timed(
        Command::new("7z")
            .arg("l")
            .arg("-slt")
            .arg("-bd")
            .arg("--")
            .arg(archive_path)
            .stdout(Stdio::from(capture.try_clone()?)),
        "7z list",
    )?;
    capture.seek(SeekFrom::Start(0))?;
    let mut output = Vec::new();
    capture.take(MAX_7Z_LIST_BYTES + 1).read_to_end(&mut output)?;
    if output.len() as u64 > MAX_7Z_LIST_BYTES {
        return Err(AppError::payload_too_large(
            "ARCHIVE_LIMIT_EXCEEDED",
            "Archive listing exceeded size limit",
        ));
    }
    let stdout = String::from_utf8_lossy(&output);
    let mut in_entries = false;
    let mut entries_count = 0usize;
    let mut total_bytes = 0u64;
    let mut seen: HashSet<String> = HashSet::new();

    let mut cur_path: Option<String> = None;
    let mut cur_is_dir = false;
    let mut cur_size: u64 = 0;
    let mut cur_mode: Option<String> = None;
    let mut cur_attrs: Option<String> = None;
    let mut cur_symlink = false;
    let mut cur_encrypted = false;

    let mut flush = |path: &mut Option<String>,
                     is_dir: &mut bool,
                     size: &mut u64,
                     mode: &mut Option<String>,
                     attrs: &mut Option<String>,
                     symlink: &mut bool,
                     encrypted: &mut bool|
     -> AppResult<()> {
        let Some(raw_path) = path.take() else {
            return Ok(());
        };
        let entry_is_dir = *is_dir;
        let entry_size = *size;
        let entry_mode = mode.take();
        let entry_attrs = attrs.take();
        let entry_symlink = *symlink;
        let entry_encrypted = *encrypted;
        *is_dir = false;
        *size = 0;
        *symlink = false;
        *encrypted = false;

        if entry_encrypted {
            return Err(AppError::bad_request(
                "ARCHIVE_ENCRYPTED",
                "Encrypted archives are not supported",
            ));
        }
        if entry_symlink {
            return Err(AppError::bad_request(
                "UNSAFE_ARCHIVE_ENTRY",
                "Archive contains symbolic or hard links",
            ));
        }
        if let Some(m) = entry_mode.as_deref() {
            if let Some(first) = m.trim().chars().next()
                && matches!(first, 'l' | 'b' | 'c' | 'p' | 's')
            {
                return Err(AppError::bad_request(
                    "UNSAFE_ARCHIVE_ENTRY",
                    "Archive contains symbolic link or special file",
                ));
            }
        }
        if let Some(a) = entry_attrs.as_deref() {
            let trimmed = a.trim();
            if trimmed.contains('l') || trimmed.contains('L') {
                return Err(AppError::bad_request(
                    "UNSAFE_ARCHIVE_ENTRY",
                    "Archive contains symbolic link or reparse point",
                ));
            }
        }

        entries_count += 1;
        if entries_count > MAX_ARCHIVE_ENTRIES {
            return Err(AppError::payload_too_large(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Archive entry limit exceeded",
            ));
        }

        let parts = safe_member_parts(&raw_path, entry_is_dir)?;
        if parts.is_empty() {
            return Ok(());
        }
        let key = parts.join("/");
        if !seen.insert(key) {
            return Err(AppError::bad_request(
                "ARCHIVE_EXTRACT_FAILED",
                "Archive contains duplicate members",
            ));
        }
        if entry_is_dir && entry_size > 0 {
            return Err(AppError::bad_request(
                "UNSAFE_ARCHIVE_ENTRY",
                "Archive directory contains unexpected data",
            ));
        }
        total_bytes = total_bytes.saturating_add(entry_size);
        if total_bytes > MAX_ARCHIVE_EXPANDED_BYTES {
            return Err(AppError::payload_too_large(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Archive expanded size limit exceeded",
            ));
        }
        Ok(())
    };

    for line in stdout.lines() {
        let trimmed = line.trim();
        if !in_entries {
            if trimmed == "----------" {
                in_entries = true;
            }
            continue;
        }
        if trimmed.is_empty() {
            flush(
                &mut cur_path,
                &mut cur_is_dir,
                &mut cur_size,
                &mut cur_mode,
                &mut cur_attrs,
                &mut cur_symlink,
                &mut cur_encrypted,
            )?;
            continue;
        }
        if let Some((key, val)) = trimmed.split_once('=') {
            let k = key.trim();
            let v = val.trim();
            match k {
                "Path" => cur_path = Some(v.to_string()),
                "Folder" => cur_is_dir = v == "+",
                "Size" => {
                    if !v.is_empty() {
                        cur_size = v.parse::<u64>().map_err(|_| {
                            AppError::bad_request("ARCHIVE_EXTRACT_FAILED", "Invalid 7z entry size")
                        })?;
                    }
                }
                "Mode" => cur_mode = Some(v.to_string()),
                "Attributes" => cur_attrs = Some(v.to_string()),
                "Symbolic Link" | "Hard Link" => {
                    if !v.is_empty() {
                        cur_symlink = true;
                    }
                }
                "Encrypted" => {
                    if v == "+" {
                        cur_encrypted = true;
                    }
                }
                _ => {}
            }
        }
    }
    flush(
        &mut cur_path,
        &mut cur_is_dir,
        &mut cur_size,
        &mut cur_mode,
        &mut cur_attrs,
        &mut cur_symlink,
        &mut cur_encrypted,
    )?;
    Ok(())
}

fn extract_zip(archive_path: &Path, dest: &Path) -> AppResult<()> {
    let file = File::open(archive_path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| AppError::bad_request("ARCHIVE_EXTRACT_FAILED", e.to_string()))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(AppError::payload_too_large(
            "ARCHIVE_LIMIT_EXCEEDED",
            "Archive entry limit exceeded",
        ));
    }
    let mut remaining = MAX_ARCHIVE_EXPANDED_BYTES;
    let mut seen = HashSet::new();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| AppError::bad_request("ARCHIVE_EXTRACT_FAILED", e.to_string()))?;
        let is_dir = entry.is_dir();
        let parts = safe_member_parts(entry.name(), is_dir)?;
        if parts.is_empty() {
            continue;
        }
        // Reject symlinks in zip archives.
        if let Some(mode) = entry.unix_mode()
            && (mode & 0o170000) == 0o120000
        {
            return Err(AppError::bad_request(
                "UNSAFE_ARCHIVE_ENTRY",
                "Archive contains symbolic links",
            ));
        }
        let target = join_parts(dest, &parts);
        if is_dir {
            fs::create_dir_all(&target)?;
            continue;
        }
        if !seen.insert(parts.join("/")) {
            return Err(AppError::bad_request(
                "ARCHIVE_EXTRACT_FAILED",
                "Archive contains duplicate members",
            ));
        }
        let declared = entry.size();
        let mut out = open_member_exclusive(&target)?;
        copy_bounded(&mut entry, &mut out, &mut remaining, Some(declared))?;
    }
    Ok(())
}

fn extract_tar<R: Read>(reader: R, dest: &Path) -> AppResult<()> {
    let bounded = reader.take(MAX_ARCHIVE_EXPANDED_BYTES + MAX_TAR_STREAM_OVERHEAD_BYTES);
    let mut archive = TarArchive::new(bounded);
    let mut entries_count = 0usize;
    let mut remaining = MAX_ARCHIVE_EXPANDED_BYTES;
    let entries = archive
        .entries()
        .map_err(|e| AppError::bad_request("ARCHIVE_EXTRACT_FAILED", e.to_string()))?;
    for entry_res in entries {
        entries_count += 1;
        if entries_count > MAX_ARCHIVE_ENTRIES {
            return Err(AppError::payload_too_large(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Archive entry limit exceeded",
            ));
        }
        let mut entry = entry_res
            .map_err(|e| AppError::bad_request("ARCHIVE_EXTRACT_FAILED", e.to_string()))?;
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() || entry_type.is_block_special()
            || entry_type.is_character_special() || entry_type.is_fifo()
        {
            return Err(AppError::bad_request(
                "UNSAFE_ARCHIVE_ENTRY",
                "Archive contains unsupported special entry or link",
            ));
        }
        let raw_path = entry
            .path()
            .map_err(|e| AppError::bad_request("ARCHIVE_EXTRACT_FAILED", e.to_string()))?
            .to_string_lossy()
            .to_string();
        let is_dir = entry_type.is_dir();
        let parts = safe_member_parts(&raw_path, is_dir)?;
        if parts.is_empty() {
            continue;
        }
        let target = join_parts(dest, &parts);
        if is_dir {
            fs::create_dir_all(&target)?;
        } else if entry_type.is_file() {
            let mut out = open_member_exclusive(&target)?;
            copy_bounded(&mut entry, &mut out, &mut remaining, None)?;
        }
    }
    Ok(())
}

fn validate_extracted_tree(root: &Path) -> AppResult<()> {
    let mut count = 0usize;
    let mut total_bytes = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)?;
            count += 1;
            if count > MAX_ARCHIVE_ENTRIES {
                return Err(AppError::payload_too_large(
                    "ARCHIVE_LIMIT_EXCEEDED",
                    "Archive entry limit exceeded",
                ));
            }
            if meta.file_type().is_symlink() {
                return Err(AppError::bad_request(
                    "UNSAFE_ARCHIVE_ENTRY",
                    "Archive contains symbolic links",
                ));
            }
            if meta.is_dir() {
                stack.push(path);
            } else {
                total_bytes = total_bytes.saturating_add(meta.len());
                if total_bytes > MAX_ARCHIVE_EXPANDED_BYTES {
                    return Err(AppError::payload_too_large(
                        "ARCHIVE_LIMIT_EXCEEDED",
                        "Archive expanded size limit exceeded",
                    ));
                }
            }
        }
    }
    Ok(())
}

pub fn normalize_upload_rel_path(raw: &str) -> AppResult<PathBuf> {
    let normalized = raw.replace('\\', "/");
    if normalized.is_empty() || normalized.starts_with('/') || normalized.contains('\0') {
        return Err(AppError::bad_request(
            "INVALID_UPLOAD_PATH",
            "Invalid upload relative path",
        ));
    }
    let mut out = PathBuf::new();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => {
                return Err(AppError::bad_request(
                    "INVALID_UPLOAD_PATH",
                    "Upload relative path must stay within target directory",
                ));
            }
        }
    }
    if out.as_os_str().is_empty() {
        return Err(AppError::bad_request(
            "INVALID_UPLOAD_PATH",
            "Upload relative path is empty",
        ));
    }
    Ok(out)
}

pub fn build_zip_bytes(entries: &[(String, PathBuf)], max_bytes: u64) -> AppResult<Vec<u8>> {
    let cursor = io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut total = 0u64;
    if entries.len() > MAX_ARCHIVE_ENTRIES {
        return Err(AppError::payload_too_large(
            "ARCHIVE_LIMIT_EXCEEDED",
            "Too many files and directories for archive download",
        ));
    }
    let mut buf = vec![0u8; 64 * 1024];
    for (arc_name, path) in entries {
        let meta = fs::symlink_metadata(path)?;
        if meta.is_dir() {
            writer
                .add_directory(arc_name, options)
                .map_err(|e| AppError::internal("ZIP_ERROR", e.to_string()))?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let mut opts = fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut file = match opts.open(path) {
            Ok(f) => f,
            Err(e) => {
                #[cfg(unix)]
                if e.raw_os_error() == Some(libc::ELOOP) {
                    continue;
                }
                return Err(AppError::from(e));
            }
        };
        if !file.metadata()?.is_file() {
            continue;
        }
        writer
            .start_file(arc_name, options)
            .map_err(|e| AppError::internal("ZIP_ERROR", e.to_string()))?;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > max_bytes {
                return Err(AppError::payload_too_large(
                    "ARCHIVE_LIMIT_EXCEEDED",
                    "Archive download exceeded size limit",
                ));
            }
            writer.write_all(&buf[..n])?;
        }
    }
    let cursor = writer
        .finish()
        .map_err(|e| AppError::internal("ZIP_ERROR", e.to_string()))?;
    Ok(cursor.into_inner())
}

#[cfg(test)]
mod integrity_tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};

    #[test]
    fn archive_publication_refuses_to_replace_a_file_or_directory() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("stage");
        let dst = root.path().join("target");
        fs::write(&src, b"new").unwrap();
        fs::write(&dst, b"original").unwrap();
        assert_eq!(publish_noreplace(&src, &dst).unwrap_err().code, "PATH_EXISTS");
        assert_eq!(fs::read(&dst).unwrap(), b"original");
        assert_eq!(fs::read(&src).unwrap(), b"new");
        fs::create_dir(root.path().join("srcdir")).unwrap();
        fs::create_dir(root.path().join("dstdir")).unwrap();
        assert_eq!(
            publish_noreplace(&root.path().join("srcdir"), &root.path().join("dstdir")).unwrap_err().code,
            "PATH_EXISTS",
        );
    }

    #[cfg(unix)]
    #[test]
    fn archive_child_drains_and_bounds_verbose_stderr() {
        let mut child = ArchiveChild::spawn(Command::new("sh")
            .args(["-c", "printf 'test diagnostic\\n' >&2; dd if=/dev/zero bs=4096 count=64 1>&2 2>/dev/null; exit 7"])
            .stdout(Stdio::null())).unwrap();
        let err = child.wait_until(Instant::now() + Duration::from_secs(4), "test tool").unwrap_err();
        assert_eq!(err.code, "ARCHIVE_COMPRESS_FAILED");
        assert!(err.message.contains("test diagnostic"));
        assert!(err.message.len() <= MAX_DIAGNOSTIC_BYTES + 80);
    }

    #[test]
    fn gzip_extraction_preserves_all_members() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("data.gz");
        let mut archive = File::create(&path).unwrap();
        for part in [b"first".as_slice(), b"second".as_slice()] {
            let mut encoder = GzEncoder::new(&mut archive, Compression::default());
            encoder.write_all(part).unwrap();
            encoder.finish().unwrap();
        }
        drop(archive);
        extract_archive(&path, None).unwrap();
        assert_eq!(fs::read(root.path().join("data")).unwrap(), b"firstsecond");
    }

    #[test]
    fn zip_download_includes_empty_directory_members() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("empty")).unwrap();
        let mut entries = Vec::new();
        crate::services::file_service::collect_zip_entries(&root.path().join("empty"), "empty", &mut entries).unwrap();
        let bytes = build_zip_bytes(&entries, 1024).unwrap();
        let mut archive = ZipArchive::new(io::Cursor::new(bytes)).unwrap();
        assert!(archive.by_name("empty/").unwrap().is_dir());
    }
}
