use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use image::ImageReader;
use serde::Serialize;

use crate::config::Settings;
use crate::error::{AppError, AppResult};
use crate::file_types::{
    detect_structure_kind, grid_format, image_content_type, is_flashtraj_dir, is_image_name,
    is_structure_name, is_text_name, is_tiff_name,
};
use crate::security::WorkspaceSecurity;

#[derive(Debug, Clone, Serialize)]
pub struct FileItem {
    pub name: String,
    pub path: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub preview_type: &'static str,
    pub format: Option<&'static str>,
    pub mtime: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified_at: f64,
    pub is_symlink: bool,
    pub link_target: Option<String>,
    pub link_broken: bool,
    pub is_structure: bool,
    pub structure_kind: Option<&'static str>,
    pub is_image: bool,
    pub is_text: bool,
    pub extension: String,
    pub permissions: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileListResponse {
    pub path: String,
    pub parent: Option<String>,
    pub items: Vec<FileItem>,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileReadResponse {
    pub path: String,
    pub name: String,
    pub content: String,
    pub encoding: &'static str,
    pub preview_type: &'static str,
    pub format: Option<&'static str>,
    pub size: u64,
    pub modified_at: f64,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileTailResponse {
    pub path: String,
    pub lines: usize,
    pub content: String,
    pub total_bytes: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchOpItemResult {
    pub path: String,
    pub ok: bool,
    pub target: Option<String>,
    pub error: Option<String>,
}

fn modified_iso(meta: &fs::Metadata) -> String {
    meta.modified()
        .ok()
        .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
        .unwrap_or_default()
}

fn modified_secs(meta: &fs::Metadata) -> f64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(unix)]
fn permissions_string(meta: &fs::Metadata) -> String {
    use std::os::unix::fs::PermissionsExt;
    format!("{:o}", meta.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
fn permissions_string(_meta: &fs::Metadata) -> String {
    String::new()
}

pub fn build_file_item(path: &Path) -> Option<FileItem> {
    let sym_meta = fs::symlink_metadata(path).ok()?;
    let is_symlink = sym_meta.file_type().is_symlink();
    let (meta, link_broken) = match fs::metadata(path) {
        Ok(m) => (m, false),
        Err(_) => {
            if !is_symlink {
                return None;
            }
            (sym_meta, true)
        }
    };
    let link_target = if is_symlink {
        fs::read_link(path)
            .ok()
            .map(|p| p.to_string_lossy().to_string())
    } else {
        None
    };
    let name = path.file_name()?.to_string_lossy().to_string();
    let is_dir = !link_broken && meta.is_dir();
    let flashtraj = is_dir && is_flashtraj_dir(path);
    let grid = if !is_dir && !is_image_name(&name) {
        grid_format(&name)
    } else {
        None
    };
    let is_non_cube_grid = matches!(grid, Some(g) if g != "cube");
    let is_structure = flashtraj || (!is_dir && !is_non_cube_grid && is_structure_name(&name));
    let structure_kind = if flashtraj {
        Some("flashtraj")
    } else if !is_dir {
        detect_structure_kind(&name)
    } else {
        None
    };
    let ext = if !is_dir || flashtraj {
        crate::file_types::file_extension(&name)
    } else {
        String::new()
    };
    let is_image = !is_dir && is_image_name(&name);
    let is_text = !is_dir && !is_non_cube_grid && is_text_name(&name);
    let kind = if is_dir { "directory" } else { "file" };
    let preview_type = if is_structure {
        "structure"
    } else if is_dir {
        "directory"
    } else if is_image {
        "image"
    } else if is_non_cube_grid {
        "file"
    } else if is_text {
        "text"
    } else {
        "file"
    };
    let size = if flashtraj {
        fs::read_dir(path).ok().map(|entries| {
            entries
                .flatten()
                .filter_map(|e| {
                    let m = fs::symlink_metadata(e.path()).ok()?;
                    m.is_file().then_some(m.len())
                })
                .sum()
        })
    } else if is_dir || link_broken {
        None
    } else {
        Some(meta.len())
    };
    let modified_at = modified_secs(&meta);
    let mtime = modified_iso(&meta);
    Some(FileItem {
        kind,
        preview_type,
        format: structure_kind,
        mtime,
        is_image,
        is_text,
        is_structure,
        structure_kind,
        size,
        modified_at,
        permissions: permissions_string(&meta),
        extension: ext,
        is_symlink,
        link_target,
        link_broken,
        is_dir,
        name,
        path: path.to_string_lossy().to_string(),
    })
}

pub fn list_directory(
    security: &WorkspaceSecurity,
    raw_path: Option<&str>,
    include_hidden: bool,
) -> AppResult<FileListResponse> {
    let dir = security.resolve_path(raw_path)?;
    if !dir.exists() {
        return Err(AppError::not_found(
            "DIRECTORY_NOT_FOUND",
            format!("Directory not found: {}", dir.display()),
        ));
    }
    if !dir.is_dir() {
        return Err(AppError::bad_request(
            "NOT_A_DIRECTORY",
            format!("Path is not a directory: {}", dir.display()),
        ));
    }
    let mut items = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !include_hidden && name.starts_with('.') {
            continue;
        }
        if let Some(mut item) = build_file_item(&path) {
            if let Some(ref target) = item.link_target {
                let target_path = Path::new(target);
                let resolved_candidate = if target_path.is_absolute() {
                    target_path.to_path_buf()
                } else {
                    dir.join(target_path)
                };
                if !security.is_allowed(&resolved_candidate) {
                    item.link_target = None;
                }
            }
            items.push(item);
        }
    }
    items.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    let parent = dir
        .parent()
        .filter(|p| security.is_allowed(p))
        .map(|p| p.to_string_lossy().to_string());
    let total = items.len();
    Ok(FileListResponse {
        path: dir.to_string_lossy().to_string(),
        parent,
        items,
        total,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct FileVersion {
    pub mtime: String,
    pub size: Option<u64>,
}

pub fn directory_versions(
    security: &WorkspaceSecurity,
    raw_paths: &[String],
) -> BTreeMap<String, Option<FileVersion>> {
    let mut out = BTreeMap::new();
    for raw in raw_paths {
        if raw.is_empty() {
            out.insert(raw.clone(), None);
            continue;
        }
        let ver = security
            .resolve_path_with_symlink(Some(raw), false)
            .ok()
            .and_then(|p| {
                let m = fs::symlink_metadata(p).ok()?;
                if m.file_type().is_symlink() || (!m.is_file() && !m.is_dir()) {
                    return None;
                }
                Some(FileVersion {
                    mtime: modified_iso(&m),
                    size: if m.is_file() { Some(m.len()) } else { None },
                })
            });
        out.insert(raw.clone(), ver);
    }
    out
}

pub fn read_text_file(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    force: bool,
) -> AppResult<FileReadResponse> {
    let path = security.resolve_path(Some(raw_path))?;
    if !path.is_file() {
        return Err(AppError::not_found(
            "FILE_NOT_FOUND",
            format!("File not found: {}", path.display()),
        ));
    }
    let meta = fs::metadata(&path)?;
    let max_bytes = settings.workspace.max_read_size_mb.saturating_mul(1024 * 1024);
    if meta.len() > max_bytes && !force {
        return Err(AppError::payload_too_large(
            "FILE_TOO_LARGE",
            format!(
                "File is {} bytes; limit is {max_bytes} bytes. Pass force=true to override.",
                meta.len()
            ),
        ));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(&path)?.read_to_end(&mut bytes)?;
    // Reject obvious binary files containing null bytes in the initial sample.
    let sample = &bytes[..bytes.len().min(8192)];
    if sample.contains(&0) {
        return Err(AppError::unsupported_media_type(
            "BINARY_FILE",
            "Binary file cannot be displayed as text",
        ));
    }
    let (content, encoding) = match std::str::from_utf8(&bytes) {
        Ok(s) => (s.to_string(), "utf-8"),
        Err(_) => {
            // latin-1 fallback so scientific output with stray high bytes still opens cleanly.
            let decoded: String = bytes.iter().map(|&b| b as char).collect();
            (decoded, "latin-1")
        }
    };
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let format = detect_structure_kind(&name);
    let preview_type = if format.is_some() {
        "structure"
    } else {
        "text"
    };
    Ok(FileReadResponse {
        path: path.to_string_lossy().to_string(),
        name,
        content,
        encoding,
        preview_type,
        format,
        size: meta.len(),
        modified_at: modified_secs(&meta),
        truncated: false,
    })
}

pub fn read_image_bytes(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    force: bool,
) -> AppResult<(Vec<u8>, &'static str)> {
    let path = security.resolve_path(Some(raw_path))?;
    if !path.is_file() {
        return Err(AppError::not_found(
            "FILE_NOT_FOUND",
            format!("File not found: {}", path.display()),
        ));
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    if !is_image_name(&name) {
        return Err(AppError::unsupported_media_type(
            "UNSUPPORTED_IMAGE",
            "Unsupported image format",
        ));
    }
    let meta = fs::metadata(&path)?;
    let max_bytes = settings.workspace.max_read_size_mb.saturating_mul(1024 * 1024);
    if meta.len() > max_bytes && !force {
        return Err(AppError::payload_too_large(
            "IMAGE_TOO_LARGE",
            format!(
                "File is {} bytes; limit is {max_bytes} bytes. Pass force=true to override.",
                meta.len()
            ),
        ));
    }
    let data = fs::read(&path)?;
    if is_tiff_name(&name) {
        const MAX_TIFF_PIXELS: u64 = 32_000_000;
        let reader = ImageReader::with_format(Cursor::new(&data), image::ImageFormat::Tiff);
        let (w, h) = reader
            .into_dimensions()
            .map_err(|_| {
                AppError::new(
                    "INVALID_IMAGE",
                    "Cannot decode TIFF image",
                    axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                )
            })?;
        if (w as u64).saturating_mul(h as u64) > MAX_TIFF_PIXELS {
            return Err(AppError::payload_too_large(
                "IMAGE_TOO_MANY_PIXELS",
                "TIFF preview exceeds 32 megapixels",
            ));
        }
        let img = ImageReader::with_format(Cursor::new(&data), image::ImageFormat::Tiff)
            .decode()
            .map_err(|_| {
                AppError::new(
                    "INVALID_IMAGE",
                    "Cannot decode TIFF image",
                    axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                )
            })?;
        let mut png_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .map_err(|e| AppError::internal("IMAGE_ENCODE_ERROR", e.to_string()))?;
        return Ok((png_bytes, "image/png"));
    }
    Ok((data, image_content_type(&name)))
}

pub fn write_text_file(
    security: &WorkspaceSecurity,
    raw_path: &str,
    content: &str,
    create_new: bool,
    encoding: Option<&str>,
) -> AppResult<FileItem> {
    let bytes = match encoding {
        None | Some("utf-8") => std::borrow::Cow::Borrowed(content.as_bytes()),
        Some("latin-1") => std::borrow::Cow::Owned(
            content
                .chars()
                .map(|ch| {
                    u8::try_from(u32::from(ch)).map_err(|_| {
                        AppError::bad_request(
                            "INVALID_FILE_ENCODING",
                            "Text contains a character not representable in Latin-1",
                        )
                    })
                })
                .collect::<AppResult<Vec<u8>>>()?,
        ),
        _ => {
            return Err(AppError::bad_request(
                "INVALID_FILE_ENCODING",
                "Unsupported text encoding",
            ));
        }
    };
    let path = security.resolve_path_with_symlink(Some(raw_path), false)?;
    let parent = path
        .parent()
        .ok_or_else(|| AppError::bad_request("INVALID_PATH", "Path has no parent"))?;
    if !parent.exists() {
        return Err(AppError::not_found(
            "DIRECTORY_NOT_FOUND",
            format!("Parent directory not found: {}", parent.display()),
        ));
    }
    publish_regular_file(&path, create_new, |file| file.write_all(&bytes))?;
    build_file_item(&path)
        .ok_or_else(|| AppError::internal("FILE_STAT_FAILED", "Failed to stat written file"))
}

pub(crate) fn entry_metadata(path: &Path) -> AppResult<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn path_conflict(path: &Path) -> AppError {
    AppError::conflict("PATH_EXISTS", format!("Path already exists: {}", path.display()))
}

fn open_replacement_target(path: &Path) -> AppResult<File> {
    // A sibling rename can replace a read-only file if its parent is writable.
    // Preserve the existing write-access requirement without truncating the file.
    let mut opts = fs::OpenOptions::new();
    opts.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = opts.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(AppError::bad_request(
            "UNSUPPORTED_TYPE",
            format!("Not a regular file: {}", path.display()),
        ));
    }
    Ok(file)
}

#[cfg(windows)]
#[repr(C)]
struct WindowsFileInformation {
    attributes: u32,
    creation_time: [u32; 2],
    access_time: [u32; 2],
    write_time: [u32; 2],
    volume_serial_number: u32,
    file_size_high: u32,
    file_size_low: u32,
    number_of_links: u32,
    index_high: u32,
    index_low: u32,
}

#[cfg(windows)]
fn windows_file_information(file: &File) -> io::Result<WindowsFileInformation> {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(
            handle: RawHandle,
            information: *mut WindowsFileInformation,
        ) -> i32;
    }

    let mut information = std::mem::MaybeUninit::uninit();
    // SAFETY: the handle is held by file and the output layout matches
    // BY_HANDLE_FILE_INFORMATION. The result is initialized on success.
    unsafe {
        if GetFileInformationByHandle(file.as_raw_handle(), information.as_mut_ptr()) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(information.assume_init())
    }
}

/// Compare a pair of open handles, never their potentially reused paths.
fn same_regular_file(a: &File, b: &File) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let a = a.metadata()?;
        let b = b.metadata()?;
        return Ok((a.dev(), a.ino()) == (b.dev(), b.ino()));
    }
    #[cfg(windows)]
    {
        let a = windows_file_information(a)?;
        let b = windows_file_information(b)?;
        return Ok(
            (a.volume_serial_number, a.index_high, a.index_low)
                == (b.volume_serial_number, b.index_high, b.index_low),
        );
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (a, b);
        Err(io::ErrorKind::Unsupported.into())
    }
}

fn ensure_replaceable_link_count(file: &File, path: &Path) -> AppResult<()> {
    #[cfg(unix)]
    let links = {
        use std::os::unix::fs::MetadataExt;
        file.metadata()?.nlink()
    };
    #[cfg(windows)]
    let links = u64::from(windows_file_information(file)?.number_of_links);
    #[cfg(not(any(unix, windows)))]
    let links = { let _ = file; 1 };

    if links > 1 {
        return Err(AppError::conflict(
            "HARD_LINKED_FILE",
            format!("Cannot atomically overwrite a file with multiple hard links: {}. Save to a new path instead.", path.display()),
        ));
    }
    Ok(())
}

fn preserve_write_permissions(original: &File, destination: &File) -> io::Result<()> {
    let meta = original.metadata()?;
    #[cfg(unix)]
    let permissions = {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let current = destination.metadata()?;
        if (current.uid(), current.gid()) != (meta.uid(), meta.gid()) {
            // Failing is safer than silently changing ownership of a shared file.
            if unsafe { libc::fchown(destination.as_raw_fd(), meta.uid(), meta.gid()) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        fs::Permissions::from_mode(meta.mode() & 0o777)
    };
    #[cfg(not(unix))]
    let permissions = meta.permissions();
    destination.set_permissions(permissions)?;
    #[cfg(target_os = "linux")]
    preserve_linux_access_acl(original, destination)?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn preserve_linux_access_acl(original: &File, destination: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;

    let name = c"system.posix_acl_access".as_ptr();
    let src = original.as_raw_fd();
    let dst = destination.as_raw_fd();
    const ACL_CAPACITY: usize = 64 * 1024; // Linux xattr value limit.
    // Fast path for the common case without an ACL. If staging inherited a
    // directory default ACL, remove it to preserve *this* file's access rules.
    let size = unsafe { libc::fgetxattr(src, name, std::ptr::null_mut(), 0) };
    if size < 0 {
        let err = io::Error::last_os_error();
        if matches!(err.raw_os_error(), Some(libc::ENODATA | libc::ENOTSUP)) {
            if unsafe { libc::fremovexattr(dst, name) } != 0 {
                let err = io::Error::last_os_error();
                if !matches!(err.raw_os_error(), Some(libc::ENODATA | libc::ENOTSUP)) {
                    return Err(err);
                }
            }
            return Ok(());
        }
        return Err(err);
    }
    let mut acl = vec![0; (size as usize).min(ACL_CAPACITY)];
    let read = unsafe { libc::fgetxattr(src, name, acl.as_mut_ptr().cast(), acl.len()) };
    if read < 0 {
        return Err(io::Error::last_os_error());
    }
    if read as usize > acl.len() {
        return Err(io::Error::other("Access ACL changed while saving"));
    }
    if unsafe { libc::fsetxattr(dst, name, acl.as_ptr().cast(), read as usize, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn stage_regular_file(
    path: &Path,
    create_new: bool,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> AppResult<(tempfile::NamedTempFile, Option<File>)> {
    let original = if let Some(meta) = entry_metadata(path)? {
        if create_new {
            return Err(path_conflict(path));
        }
        if !meta.is_file() {
            return Err(AppError::bad_request(
                if meta.is_dir() { "NOT_A_FILE" } else { "UNSUPPORTED_TYPE" },
                format!("Not a regular file: {}", path.display()),
            ));
        }
        let file = open_replacement_target(path)?;
        ensure_replaceable_link_count(&file, path)?;
        Some(file)
    } else {
        None
    };
    let parent = path
        .parent()
        .ok_or_else(|| AppError::bad_request("INVALID_PATH", "Path has no parent"))?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".chemssh-write-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if original.is_none() {
            builder.permissions(fs::Permissions::from_mode(0o666));
        }
    }
    let mut staged = builder.tempfile_in(parent)?;
    write(staged.as_file_mut())?;
    if let Some(ref file) = original {
        preserve_write_permissions(file, staged.as_file())?;
    }
    staged.as_file().sync_all()?;
    Ok((staged, original))
}

/// Stage a regular file on its destination filesystem before publishing it.
pub(crate) fn publish_regular_file(
    path: &Path,
    create_new: bool,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> AppResult<()> {
    let (staged, original) = stage_regular_file(path, create_new, write)?;
    if let Some(file) = original {
        let current = open_replacement_target(path)?;
        if !same_regular_file(&file, &current)? {
            return Err(AppError::conflict(
                "DESTINATION_CHANGED",
                format!("Destination changed during save: {}", path.display()),
            ));
        }
        ensure_replaceable_link_count(&current, path)?;
        staged.persist(path).map_err(|err| AppError::from(err.error))?;
    } else {
        staged.persist_noclobber(path).map_err(|err| exclusive_publish_error(err.error, path))?;
    }
    Ok(())
}

pub(crate) fn publish_uploaded_files(
    uploads: Vec<(PathBuf, tempfile::NamedTempFile)>,
    overwrite: bool,
) -> AppResult<()> {
    if overwrite {
        let [(target, source)] = uploads.as_slice() else {
            return Err(AppError::bad_request(
                "INVALID_OVERWRITE",
                "An overwrite request must authorize a single file destination",
            ));
        };
        let mut source = source.reopen()?;
        create_upload_parent(target)?;
        return publish_regular_file(target, false, |out| io::copy(&mut source, out).map(|_| ()));
    }
    // Stage complete contents of every entry first. No file is published when
    // staging fails, including pre-existing targets hidden by filesystem aliases.
    let mut staged_entries = Vec::with_capacity(uploads.len());
    for (target, source) in uploads {
        let mut source = source.reopen()?;
        create_upload_parent(&target)?;
        let (staged, _) = stage_regular_file(&target, true, |out| io::copy(&mut source, out).map(|_| ()))?;
        staged_entries.push((target, staged));
    }
    publish_new_uploads(staged_entries)
}

fn create_upload_parent(path: &Path) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn publish_new_uploads(entries: Vec<(PathBuf, tempfile::NamedTempFile)>) -> AppResult<()> {
    let mut published = Vec::with_capacity(entries.len());
    for (path, staged) in entries {
        let result = staged.as_file().metadata().and_then(|meta| {
            staged.persist_noclobber(&path).map(|file| (file, meta)).map_err(|err| err.error)
        });
        match result {
            Ok((file, meta)) => published.push((path, file, meta)),
            Err(err) => {
                let original = exclusive_publish_error(err, &path);
                let mut remaining = Vec::new();
                for (path, original_file, original_meta) in published.into_iter().rev() {
                    if let Err(err) = rollback_uploaded_file(&path, &original_file, &original_meta) {
                        remaining.push(format!("{}: {err}", path.display()));
                    }
                }
                if remaining.is_empty() {
                    return Err(original);
                }
                return Err(AppError::internal(
                    "UPLOAD_ROLLBACK_FAILED",
                    format!("Upload failed ({original}); uploaded items left intact because cleanup could not be verified: {}", remaining.join("; ")),
                ));
            }
        }
    }
    Ok(())
}

fn rollback_uploaded_file(path: &Path, file: &File, original: &fs::Metadata) -> AppResult<()> {
    let Some(metadata) = entry_metadata(path)? else { return Ok(()); };
    if !metadata.is_file() {
        return Err(AppError::conflict("DESTINATION_CHANGED", "Uploaded path changed before rollback"));
    }
    let current = open_replacement_target(path)?;
    if !same_regular_file(file, &current)? || !unchanged_entry(original, &current.metadata()?) {
        return Err(AppError::conflict("DESTINATION_CHANGED", "Uploaded file changed before rollback"));
    }

    // Move the candidate into a private staging directory and confirm the
    // moved entry again. We must not unlink an external writer's file if the
    // destination changes between the preceding check and this operation.
    let parent = path
        .parent()
        .ok_or_else(|| AppError::bad_request("INVALID_PATH", "Path has no parent"))?;
    let recovery = tempfile::Builder::new().prefix(".chemssh-upload-rollback-").tempdir_in(parent)?;
    let held = recovery.path().join("file");
    rename_noreplace(path, &held)?;
    let unchanged = open_replacement_target(&held).and_then(|held_file| {
        Ok(same_regular_file(file, &held_file)? && unchanged_entry(original, &held_file.metadata()?))
    });
    if matches!(unchanged, Ok(true)) {
        return Ok(());
    }
    if let Err(err) = rename_noreplace(&held, path) {
        let backup = recovery.keep().join("file");
        return Err(AppError::internal(
            "UPLOAD_RECOVERY_REQUIRED",
            format!("Cannot restore the changed destination: {err}. Preserved contents at {}", backup.display()),
        ));
    }
    Err(AppError::conflict("DESTINATION_CHANGED", "Uploaded file changed before rollback"))
}

pub fn tail_file(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    requested_lines: Option<usize>,
) -> AppResult<FileTailResponse> {
    let path = security.resolve_path(Some(raw_path))?;
    if !path.is_file() {
        return Err(AppError::not_found(
            "FILE_NOT_FOUND",
            format!("File not found: {}", path.display()),
        ));
    }
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if is_image_name(name) || is_image_name(raw_path) {
        return Err(AppError::unsupported_media_type(
            "IMAGE_NOT_TAILABLE",
            "Use image preview instead of tail for images",
        ));
    }
    let lines_want = requested_lines
        .unwrap_or(settings.logs.default_tail_lines)
        .clamp(1, settings.logs.max_tail_lines.max(1));
    let max_bytes = settings.logs.max_tail_bytes_mb.saturating_mul(1024 * 1024);

    let mut file = File::open(&path)?;
    let total_bytes = file.metadata()?.len();
    let start = total_bytes.saturating_sub(max_bytes);
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let mut all_lines: Vec<String> = text.lines().map(ToOwned::to_owned).collect();
    let truncated = start > 0 || all_lines.len() > lines_want;
    if all_lines.len() > lines_want {
        let drop_n = all_lines.len() - lines_want;
        all_lines.drain(0..drop_n);
    }
    let content = all_lines.join("\n");
    Ok(FileTailResponse {
        path: path.to_string_lossy().to_string(),
        lines: lines_want,
        content,
        total_bytes,
        truncated,
    })
}

pub fn create_directory(security: &WorkspaceSecurity, raw_path: &str) -> AppResult<FileItem> {
    let path = security.resolve_path(Some(raw_path))?;
    if path.exists() || fs::symlink_metadata(&path).is_ok() {
        return Err(AppError::conflict(
            "PATH_EXISTS",
            format!("Path already exists: {}", path.display()),
        ));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir(&path).map_err(|err| exclusive_publish_error(err, &path))?;
    build_file_item(&path)
        .ok_or_else(|| AppError::internal("FILE_STAT_FAILED", "Failed to stat new directory"))
}

pub fn create_directory_named(
    security: &WorkspaceSecurity,
    parent_raw: &str,
    name: &str,
) -> AppResult<FileItem> {
    let parent = security.resolve_path(Some(parent_raw))?;
    let clean = validate_single_name(name)?;
    let path = parent.join(clean);
    if !security.is_allowed(&path) {
        return Err(AppError::forbidden("FORBIDDEN_PATH", "Target outside workspace"));
    }
    if path.exists() || fs::symlink_metadata(&path).is_ok() {
        return Err(AppError::conflict(
            "PATH_EXISTS",
            format!("Path already exists: {}", path.display()),
        ));
    }
    fs::create_dir(&path).map_err(|err| exclusive_publish_error(err, &path))?;
    build_file_item(&path)
        .ok_or_else(|| AppError::internal("FILE_STAT_FAILED", "Failed to stat new directory"))
}

pub fn delete_path(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
) -> AppResult<()> {
    if !settings.workspace.allow_delete {
        return Err(AppError::forbidden(
            "DELETE_DISABLED",
            "Delete is disabled by configuration",
        ));
    }
    let path = security.resolve_path_with_symlink(Some(raw_path), false)?;
    if same_entry(&path, &security.root) {
        return Err(AppError::bad_request(
            "DELETE_WORKSPACE_ROOT",
            "Cannot delete workspace root",
        ));
    }
    let meta = fs::symlink_metadata(&path)
        .map_err(|_| AppError::not_found("FILE_NOT_FOUND", format!("Path not found: {}", path.display())))?;
    if meta.is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir_all(&path)?;
    } else {
        fs::remove_file(&path)?;
    }
    Ok(())
}

pub fn rename_path(
    security: &WorkspaceSecurity,
    raw_old_path: &str,
    raw_new_path: &str,
) -> AppResult<FileItem> {
    let src = security.resolve_path_with_symlink(Some(raw_old_path), false)?;
    if same_entry(&src, &security.root) {
        return Err(AppError::bad_request(
            "RENAME_WORKSPACE_ROOT",
            "Cannot rename workspace root",
        ));
    }
    if fs::symlink_metadata(&src).is_err() {
        return Err(AppError::not_found(
            "FILE_NOT_FOUND",
            format!("Path not found: {}", src.display()),
        ));
    }
    let dst = security.resolve_path_with_symlink(Some(raw_new_path), false)?;
    if let Some(name) = dst.file_name().and_then(|s| s.to_str()) {
        validate_single_name(name)?;
    } else {
        return Err(AppError::bad_request("INVALID_NAME", "Invalid target name"));
    }
    if dst.exists() || fs::symlink_metadata(&dst).is_ok() {
        return Err(AppError::conflict(
            "PATH_EXISTS",
            format!("Target already exists: {}", dst.display()),
        ));
    }
    rename_noreplace(&src, &dst).map_err(|err| exclusive_publish_error(err, &dst))?;
    build_file_item(&dst)
        .ok_or_else(|| AppError::internal("FILE_STAT_FAILED", "Failed to stat renamed path"))
}

#[derive(Debug, Clone, Default)]
pub struct TransferItemSpec {
    pub path: String,
    pub target_name: Option<String>,
    pub overwrite: bool,
}

fn validate_single_name(name: &str) -> AppResult<&str> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || (cfg!(windows) && name.contains('\\'))
        || name.contains('\0')
    {
        return Err(AppError::bad_request("INVALID_NAME", "Invalid target name"));
    }
    #[cfg(windows)]
    if crate::security::is_windows_invalid_filename(name) {
        return Err(AppError::bad_request(
            "INVALID_NAME",
            format!("Invalid Windows file name: {name}"),
        ));
    }
    Ok(name)
}

pub(crate) fn path_key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    path.to_path_buf()
}

fn same_entry(src: &Path, dst: &Path) -> bool {
    if path_key(src) == path_key(dst) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(a), Ok(b)) = (fs::symlink_metadata(src), fs::symlink_metadata(dst)) {
            return (a.dev(), a.ino()) == (b.dev(), b.ino());
        }
    }
    #[cfg(windows)]
    if let (Ok(a), Ok(b)) = (fs::symlink_metadata(src), fs::symlink_metadata(dst))
        && !a.file_type().is_symlink()
        && !b.file_type().is_symlink()
        && let (Ok(a), Ok(b)) = (fs::canonicalize(src), fs::canonicalize(dst))
    {
        return path_key(&a) == path_key(&b);
    }
    false
}

fn same_or_descendant(path: &Path, ancestor: &Path) -> bool {
    path_key(path).starts_with(path_key(ancestor))
}

fn is_cross_device(err: &io::Error) -> bool {
    #[cfg(unix)]
    return err.raw_os_error() == Some(libc::EXDEV);
    #[cfg(windows)]
    return err.raw_os_error() == Some(17); // ERROR_NOT_SAME_DEVICE
    #[cfg(not(any(unix, windows)))]
    return err.kind() == io::ErrorKind::CrossesDevices;
}

/// Rename without the usual implicit replacement of an existing destination.
/// Never fall back to a check-then-overwrite rename on unsupported filesystems.
pub(crate) fn rename_noreplace(src: &Path, dst: &Path) -> io::Result<()> {
    let result = native_rename_noreplace(src, dst);
    if let Err(err) = &result {
        let unsupported = err.kind() == io::ErrorKind::Unsupported;
        #[cfg(unix)]
        let unsupported = unsupported
            || matches!(err.raw_os_error(), Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP));
        if unsupported && fs::symlink_metadata(src).is_ok_and(|m| m.is_file()) {
            fs::hard_link(src, dst)?;
            if let Err(err) = fs::remove_file(src) {
                // Both names still reference the complete file. Don't remove either name if
                // an external change has made the identity of the destination uncertain.
                if same_entry(src, dst) {
                    let _ = fs::remove_file(dst);
                }
                return Err(err);
            }
            return Ok(());
        }
    }
    result
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn native_rename_noreplace(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let src = std::ffi::CString::new(src.as_os_str().as_bytes())?;
    let dst = std::ffi::CString::new(dst.as_os_str().as_bytes())?;
    #[cfg(target_os = "linux")]
    let ret = unsafe {
        // Use the syscall so Linux-musl and older glibc deployment targets work too.
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            src.as_ptr(),
            libc::AT_FDCWD,
            dst.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let ret = unsafe { libc::renamex_np(src.as_ptr(), dst.as_ptr(), libc::RENAME_EXCL) };
    if ret == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(windows)]
fn native_rename_noreplace(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
    }
    // Canonicalize the parents for Win32 verbatim/long path handling, but keep
    // the original leaf. A symlink must itself be moved, never its target.
    fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
        let absolute = fs::canonicalize(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?
            .join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        let mut wide = absolute.as_os_str().encode_wide().collect::<Vec<_>>();
        if wide.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        wide.push(0);
        Ok(wide)
    }
    let src = wide_path(src)?;
    let dst = wide_path(dst)?;
    let ret = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) };
    if ret != 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn native_rename_noreplace(_src: &Path, _dst: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn exclusive_publish_error(err: io::Error, target: &Path) -> AppError {
    if err.kind() == io::ErrorKind::AlreadyExists {
        path_conflict(target)
    } else {
        err.into()
    }
}

fn copy_source_file(src: &Path) -> io::Result<File> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(src)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Source is not a regular file"));
    }
    Ok(file)
}

fn copy_regular_file(src: &Path, dst: &Path) -> AppResult<()> {
    let mut input = copy_source_file(src)?;
    let permissions = input.metadata()?.permissions();
    let mut output = fs::OpenOptions::new().write(true).create_new(true).open(dst)?;
    io::copy(&mut input, &mut output)?;
    output.set_permissions(permissions)?;
    output.sync_all()?;
    Ok(())
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.is_dir() && !m.file_type().is_symlink())
        .unwrap_or(false)
}

pub fn move_paths_with_options(
    security: &WorkspaceSecurity,
    items: &[TransferItemSpec],
    destination: &str,
) -> AppResult<PathBuf> {
    if items.is_empty() {
        return Err(AppError::bad_request(
            "NO_PATHS",
            "移动失败：没有选择要移动的文件或文件夹",
        ));
    }
    let dest_dir = security.resolve_path(Some(destination))?;
    if !dest_dir.exists() {
        return Err(AppError::not_found(
            "DIRECTORY_NOT_FOUND",
            format!("移动失败：目标文件夹不存在：{}", dest_dir.display()),
        ));
    }
    if !dest_dir.is_dir() {
        return Err(AppError::bad_request(
            "NOT_A_DIRECTORY",
            format!("移动失败：目标路径不是文件夹：{}", dest_dir.display()),
        ));
    }

    let mut moves: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
    let mut seen_paths = HashSet::new();
    let mut dest_paths = HashSet::new();
    for spec in items {
        let src = security.resolve_path_with_symlink(Some(&spec.path), false)?;
        if fs::symlink_metadata(&src).is_err() {
            return Err(AppError::not_found(
                "PATH_NOT_FOUND",
                format!("移动失败：源路径不存在：{}", src.display()),
            ));
        }
        if same_entry(&src, &security.root) {
            return Err(AppError::bad_request(
                "MOVE_WORKSPACE_ROOT",
                format!("移动失败：不能移动工作区根目录：{}", src.display()),
            ));
        }
        if seen_paths.contains(&path_key(&src)) {
            continue;
        }
        let is_src_dir = is_real_dir(&src);
        if same_entry(&src, &dest_dir) {
            return Err(AppError::bad_request(
                "MOVE_INTO_SELF",
                format!("移动失败：不能把文件夹移动到它自身：{}", src.display()),
            ));
        }
        if is_src_dir && same_or_descendant(&dest_dir, &src) {
            return Err(AppError::bad_request(
                "MOVE_INTO_SELF",
                format!(
                    "移动失败：不能把文件夹移动到它的子文件夹中。源路径：{}；目标文件夹：{}",
                    src.display(),
                    dest_dir.display()
                ),
            ));
        }
        let raw_name = match spec.target_name.as_deref() {
            Some(n) => validate_single_name(n)?.to_string(),
            None => src
                .file_name()
                .ok_or_else(|| AppError::bad_request("INVALID_PATH", "Invalid source path"))?
                .to_string_lossy()
                .to_string(),
        };
        let target = security.resolve_path_with_symlink(
            Some(&dest_dir.join(&raw_name).to_string_lossy()),
            false,
        )?;
        if same_entry(&src, &target) {
            return Err(AppError::bad_request(
                "MOVE_SAME_PATH",
                format!("移动失败：源位置和目标位置相同：{}", src.display()),
            ));
        }
        if is_src_dir && same_or_descendant(&target, &src) {
            return Err(AppError::bad_request(
                "MOVE_INTO_SELF",
                format!(
                    "移动失败：不能把文件夹移动到它自身或它的子文件夹中。源路径：{}；目标路径：{}",
                    src.display(),
                    target.display()
                ),
            ));
        }
        if !dest_paths.insert(path_key(&target)) {
            return Err(AppError::conflict(
                "PATH_EXISTS",
                format!("移动失败：多个源项目会移动成同一个目标名称：{raw_name}"),
            ));
        }
        let dest_exists = entry_metadata(&target)?.is_some();
        if dest_exists && !spec.overwrite {
            return Err(AppError::conflict(
                "PATH_EXISTS",
                format!("移动失败：目标位置已存在同名项目：{}", target.display()),
            ));
        }
        let overwrite = spec.overwrite && dest_exists;
        if overwrite && is_src_dir != is_real_dir(&target) {
            return Err(AppError::conflict(
                "MOVE_TYPE_CONFLICT",
                format!("移动失败：同名项目类型不同，不能覆盖：{}", target.display()),
            ));
        }
        seen_paths.insert(path_key(&src));
        moves.push((src, target, overwrite));
    }

    for (src, dst, _) in &moves {
        if dest_paths.contains(&path_key(src))
            || src
                .ancestors()
                .skip(1)
                .map(path_key)
                .any(|p| seen_paths.contains(&p) || dest_paths.contains(&p))
            || dst.ancestors().skip(1).any(|p| seen_paths.contains(&path_key(p)))
        {
            return Err(AppError::conflict(
                "MOVE_PATH_OVERLAP",
                format!("移动失败：源项目之间或源项目与目标之间存在重叠：{}", src.display()),
            ));
        }
    }

    let mut journal = MoveJournal::default();
    for (src, target, overwrite) in moves {
        let result = src
            .parent()
            .ok_or_else(|| AppError::bad_request("INVALID_PATH", "Source path has no parent"))
            .and_then(|backup_parent| move_entry_apply(&src, &target, overwrite, backup_parent, &mut journal));
        if let Err(err) = result {
            return Err(journal.rollback(err));
        }
    }
    Ok(dest_dir)
}

#[derive(Default)]
struct MoveJournal {
    actions: Vec<MoveUndo>,
    staging: HashMap<PathBuf, tempfile::TempDir>,
    next: usize,
}

enum MoveUndo {
    Rename { current: PathBuf, original: PathBuf, original_meta: fs::Metadata },
    RestoreDirectory { path: PathBuf, permissions: fs::Permissions },
}

impl MoveJournal {
    fn stage_path(&mut self, parent: &Path) -> AppResult<PathBuf> {
        if !self.staging.contains_key(parent) {
            let dir = tempfile::Builder::new().prefix(".chemssh-move-").tempdir_in(parent)?;
            self.staging.insert(parent.to_path_buf(), dir);
        }
        self.next += 1;
        Ok(self.staging[parent].path().join(self.next.to_string()))
    }

    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        let original_meta = fs::symlink_metadata(from)?;
        rename_noreplace(from, to)?;
        self.actions.push(MoveUndo::Rename {
            current: to.to_path_buf(),
            original: from.to_path_buf(),
            original_meta,
        });
        Ok(())
    }

    fn rollback(mut self, original_error: AppError) -> AppError {
        let mut failures = Vec::new();
        let mut directory_permissions = Vec::new();
        for action in self.actions.into_iter().rev() {
            match action {
                MoveUndo::RestoreDirectory { path, permissions } => {
                    match fs::create_dir(&path) {
                        Ok(()) => directory_permissions.push((path, permissions)),
                        Err(err) => failures.push(format!("{}: {err}", path.display())),
                    }
                }
                MoveUndo::Rename { current, original, original_meta } => {
                    let recovery = fs::symlink_metadata(&current).and_then(|meta| {
                        if !unchanged_entry(&original_meta, &meta) {
                            return Err(io::Error::other("Path changed after the move"));
                        }
                        rename_noreplace(&current, &original)
                    });
                    if let Err(err) = recovery {
                        failures.push(format!("{} -> {}: {err}", current.display(), original.display()));
                    }
                }
            }
        }
        for (path, permissions) in directory_permissions.into_iter().rev() {
            if let Err(err) = fs::set_permissions(&path, permissions) {
                failures.push(format!("{}: {err}", path.display()));
            }
        }
        if failures.is_empty() {
            return original_error;
        }
        let preserved = self.staging.drain().map(|(_, dir)| {
            dir.keep().to_string_lossy().into_owned()
        }).collect::<Vec<_>>();
        AppError::internal(
            "MOVE_ROLLBACK_FAILED",
            format!(
                "Move failed ({original_error}); rollback was incomplete: {}. Retained backups: {}",
                failures.join("; "),
                preserved.join(", "),
            ),
        )
    }
}

fn unchanged_entry(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
            return false;
        }
    }
    before.file_type() == after.file_type()
        && before.len() == after.len()
        && before.modified().ok() == after.modified().ok()
}

fn move_entry_apply(
    src: &Path,
    target: &Path,
    overwrite: bool,
    source_backup_parent: &Path,
    journal: &mut MoveJournal,
) -> AppResult<()> {
    if same_entry(src, target) {
        return Err(AppError::bad_request("MOVE_SAME_PATH", "Source and target are the same entry"));
    }
    let src_meta = fs::symlink_metadata(src)?;
    if let Some(dest_meta) = entry_metadata(target)? {
        if !overwrite {
            return Err(AppError::conflict(
                "PATH_EXISTS",
                format!("移动失败：目标位置已存在同名项目：{}", target.display()),
            ));
        }
        let src_is_dir = src_meta.is_dir();
        let dst_is_dir = dest_meta.is_dir();
        if src_is_dir != dst_is_dir {
            return Err(AppError::conflict(
                "MOVE_TYPE_CONFLICT",
                format!("移动失败：同名项目类型不同，不能覆盖：{}", target.display()),
            ));
        }
        if src_is_dir {
            for entry in fs::read_dir(src)? {
                let entry = entry?;
                move_entry_apply(
                    &entry.path(),
                    &target.join(entry.file_name()),
                    true,
                    source_backup_parent,
                    journal,
                )?;
            }
            fs::remove_dir(src)?;
            journal.actions.push(MoveUndo::RestoreDirectory {
                path: src.to_path_buf(),
                permissions: src_meta.permissions(),
            });
            return Ok(());
        }
        let backup = journal.stage_path(target.parent().expect("target under destination"))?;
        journal.rename(target, &backup)?;
    }
    match journal.rename(src, target) {
        Ok(()) => Ok(()),
        Err(err) if is_cross_device(&err) => {
            let staged = journal.stage_path(target.parent().expect("target under destination"))?;
            let source_backup = journal.stage_path(source_backup_parent)?;
            copy_tree(src, &staged, CopyTreePolicy::CrossDeviceMove {
                #[cfg(unix)]
                source_device: std::os::unix::fs::MetadataExt::dev(&src_meta),
            })?;
            // Keep the original intact until all items in the batch commit.
            journal.rename(src, &source_backup)?;
            journal.rename(&staged, target).map_err(|err| exclusive_publish_error(err, target))?;
            Ok(())
        }
        Err(err) => Err(exclusive_publish_error(err, target)),
    }
}

pub fn move_paths(
    security: &WorkspaceSecurity,
    sources: &[String],
    destination: &str,
) -> AppResult<PathBuf> {
    let specs: Vec<TransferItemSpec> = sources
        .iter()
        .map(|p| TransferItemSpec {
            path: p.clone(),
            target_name: None,
            overwrite: false,
        })
        .collect();
    move_paths_with_options(security, &specs, destination)
}

pub fn copy_paths_with_options(
    security: &WorkspaceSecurity,
    items: &[TransferItemSpec],
    destination: &str,
) -> AppResult<PathBuf> {
    if items.is_empty() {
        return Err(AppError::bad_request(
            "NO_PATHS",
            "复制失败：没有选择要复制的文件或文件夹",
        ));
    }
    let dest_dir = security.resolve_path(Some(destination))?;
    if !dest_dir.exists() {
        return Err(AppError::not_found(
            "DIRECTORY_NOT_FOUND",
            format!("复制失败：目标文件夹不存在：{}", dest_dir.display()),
        ));
    }
    if !dest_dir.is_dir() {
        return Err(AppError::bad_request(
            "NOT_A_DIRECTORY",
            format!("复制失败：目标路径不是文件夹：{}", dest_dir.display()),
        ));
    }

    let mut copies: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
    let mut seen_paths = HashSet::new();
    let mut dest_paths = HashSet::new();
    for spec in items {
        let src = security.resolve_path_with_symlink(Some(&spec.path), false)?;
        let src_meta = fs::symlink_metadata(&src).map_err(|_| {
            AppError::not_found(
                "PATH_NOT_FOUND",
                format!("复制失败：源路径不存在：{}", src.display()),
            )
        })?;
        if same_entry(&src, &security.root) {
            return Err(AppError::bad_request(
                "COPY_WORKSPACE_ROOT",
                format!("复制失败：不能复制工作区根目录：{}", src.display()),
            ));
        }
        if seen_paths.contains(&path_key(&src)) {
            continue;
        }
        if src_meta.file_type().is_symlink() {
            return Err(AppError::bad_request(
                "UNSUPPORTED_TYPE",
                format!("Cannot copy a link: {}", src.display()),
            ));
        }
        let is_src_dir = src_meta.is_dir();
        if is_src_dir && same_or_descendant(&dest_dir, &src) {
            return Err(AppError::bad_request(
                "COPY_INTO_SELF",
                format!(
                    "复制失败：不能把文件夹复制到它自身或它的子文件夹中。源路径：{}；目标文件夹：{}",
                    src.display(),
                    dest_dir.display()
                ),
            ));
        }
        let raw_name = match spec.target_name.as_deref() {
            Some(n) => validate_single_name(n)?.to_string(),
            None => src
                .file_name()
                .ok_or_else(|| AppError::bad_request("INVALID_PATH", "Invalid source path"))?
                .to_string_lossy()
                .to_string(),
        };
        let target = security.resolve_path_with_symlink(
            Some(&dest_dir.join(&raw_name).to_string_lossy()),
            false,
        )?;
        if same_entry(&src, &target) {
            return Err(AppError::bad_request(
                "COPY_SAME_PATH",
                format!("复制失败：源位置和目标位置相同：{}", src.display()),
            ));
        }
        if is_src_dir && same_or_descendant(&target, &src) {
            return Err(AppError::bad_request(
                "COPY_INTO_SELF",
                format!(
                    "复制失败：不能把文件夹复制到它自身或它的子文件夹中。源路径：{}；目标路径：{}",
                    src.display(),
                    target.display()
                ),
            ));
        }
        if !dest_paths.insert(path_key(&target)) {
            return Err(AppError::conflict(
                "PATH_EXISTS",
                format!("复制失败：多个源项目会复制成同一个目标名称：{raw_name}"),
            ));
        }
        let dest_exists = entry_metadata(&target)?.is_some();
        if dest_exists && !spec.overwrite {
            return Err(AppError::conflict(
                "PATH_EXISTS",
                format!("复制失败：目标位置已存在同名项目：{}", target.display()),
            ));
        }
        let overwrite = spec.overwrite && dest_exists;
        if overwrite && is_src_dir != is_real_dir(&target) {
            return Err(AppError::conflict(
                "COPY_TYPE_CONFLICT",
                format!("复制失败：同名项目类型不同，不能覆盖：{}", target.display()),
            ));
        }
        seen_paths.insert(path_key(&src));
        copies.push((src, target, overwrite));
    }

    for (src, target, _) in &copies {
        if src.ancestors().any(|p| dest_paths.contains(&path_key(p)))
            || target.ancestors().any(|p| seen_paths.contains(&path_key(p)))
        {
            return Err(AppError::conflict(
                "COPY_PATH_OVERLAP",
                format!("复制失败：源项目与目标之间存在重叠：{}", src.display()),
            ));
        }
    }
    for (src, target, overwrite) in copies {
        copy_entry_apply(&src, &target, overwrite)?;
    }
    Ok(dest_dir)
}

fn copy_entry_apply(src: &Path, target: &Path, overwrite: bool) -> AppResult<()> {
    if same_entry(src, target) {
        return Err(AppError::bad_request("COPY_SAME_PATH", "Source and target are the same entry"));
    }
    let src_meta = fs::symlink_metadata(src)?;
    if !src_meta.is_file() && !src_meta.is_dir() {
        return Err(AppError::bad_request(
            "UNSUPPORTED_TYPE",
            format!("Cannot copy a link or special file: {}", src.display()),
        ));
    }
    let target_meta = entry_metadata(target)?;
    if let Some(dest_meta) = &target_meta {
        if !overwrite {
            return Err(AppError::conflict(
                "PATH_EXISTS",
                format!("复制失败：目标位置已存在同名项目：{}", target.display()),
            ));
        }
        let src_is_dir = src_meta.is_dir();
        let dst_is_dir = dest_meta.is_dir();
        if src_is_dir != dst_is_dir {
            return Err(AppError::conflict(
                "COPY_TYPE_CONFLICT",
                format!("复制失败：同名项目类型不同，不能覆盖：{}", target.display()),
            ));
        }
        if src_is_dir {
            for entry in fs::read_dir(src)? {
                let entry = entry?;
                let child = entry.path();
                if fs::symlink_metadata(&child)?.file_type().is_symlink() {
                    continue;
                }
                copy_entry_apply(&child, &target.join(entry.file_name()), true)?;
            }
            return Ok(());
        }
    }
    let parent = target.parent().expect("target under destination");
    let dir = tempfile::Builder::new().prefix(".chemssh-copy-").tempdir_in(parent)?;
    let staged = dir.path().join("payload");
    copy_tree(src, &staged, CopyTreePolicy::Copy)?;
    if target_meta.is_some() {
        // A complete staged regular file replaces the old entry in a single rename.
        fs::rename(&staged, target)?;
    } else {
        rename_noreplace(&staged, target).map_err(|err| exclusive_publish_error(err, target))?;
    }
    Ok(())
}

pub fn copy_paths(
    security: &WorkspaceSecurity,
    sources: &[String],
    destination: &str,
) -> AppResult<PathBuf> {
    let specs: Vec<TransferItemSpec> = sources
        .iter()
        .map(|p| TransferItemSpec {
            path: p.clone(),
            target_name: None,
            overwrite: false,
        })
        .collect();
    copy_paths_with_options(security, &specs, destination)
}

#[derive(Clone, Copy)]
enum CopyTreePolicy {
    Copy,
    CrossDeviceMove {
        #[cfg(unix)]
        source_device: u64,
    },
}

fn copy_tree(src: &Path, dst: &Path, policy: CopyTreePolicy) -> AppResult<()> {
    let meta = fs::symlink_metadata(src)?;
    #[cfg(unix)]
    if let CopyTreePolicy::CrossDeviceMove { source_device } = policy {
        use std::os::unix::fs::MetadataExt;
        if meta.dev() != source_device {
            return Err(AppError::bad_request(
                "MOVE_UNSUPPORTED_TYPE",
                format!("Cross-device move cannot copy a nested mount: {}", src.display()),
            ));
        }
    }
    if !meta.is_file() && !meta.is_dir() {
        if matches!(policy, CopyTreePolicy::Copy) && meta.file_type().is_symlink() {
            return Ok(());
        }
        return Err(AppError::bad_request(
            "UNSUPPORTED_TYPE",
            format!("Cannot copy a symlink or special file: {}", src.display()),
        ));
    }
    if meta.is_dir() {
        fs::create_dir(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_tree(&entry.path(), &dst.join(entry.file_name()), policy)?;
        }
        if matches!(policy, CopyTreePolicy::CrossDeviceMove { .. }) {
            fs::set_permissions(dst, meta.permissions())?;
        }
    } else {
        copy_regular_file(src, dst)?;
    }
    Ok(())
}

pub fn collect_zip_entries(path: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) -> AppResult<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    if meta.is_file() || meta.is_dir() {
        if out.len() >= crate::services::archive_service::MAX_ARCHIVE_ENTRIES {
            return Err(AppError::payload_too_large(
                "ARCHIVE_LIMIT_EXCEEDED",
                "Too many files and directories for archive download",
            ));
        }
        out.push((prefix.to_string(), path.to_path_buf()));
    }
    if meta.is_file() {
        return Ok(());
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let child = entry.path();
            let child_meta = fs::symlink_metadata(&child)?;
            if child_meta.file_type().is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let arc = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            collect_zip_entries(&child, &arc, out)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod integrity_tests {
    use super::*;

    #[test]
    fn failed_staged_write_preserves_original_and_new_file_is_exclusive() {
        let root = tempfile::tempdir().unwrap();
        let security = WorkspaceSecurity::new(root.path(), false);
        let path = root.path().join("sample");
        fs::write(&path, b"original").unwrap();
        assert!(publish_regular_file(&path, false, |file| {
            file.write_all(b"partial replacement")?;
            Err(io::Error::other("simulated write failure"))
        }).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"original");
        let error = write_text_file(&security, "sample", "", true, None).unwrap_err();
        assert_eq!(error.code, "PATH_EXISTS");
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        write_text_file(&security, "new", "hi", true, None).unwrap();
        assert_eq!(fs::read(root.path().join("new")).unwrap(), b"hi");
    }

    #[test]
    fn no_clobber_rejects_target_created_after_stage_started() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("late");
        let error = publish_regular_file(&path, true, |out| {
            out.write_all(b"upload")?;
            fs::write(&path, b"concurrent creation")
        }).unwrap_err();
        assert_eq!(error.code, "PATH_EXISTS");
        assert_eq!(fs::read(&path).unwrap(), b"concurrent creation");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn upload_batch_rolls_back_completed_publish_on_late_conflict() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first");
        let late = root.path().join("late");
        let entries = [&first, &late].into_iter().map(|path| {
            let (staged, _) = stage_regular_file(path, true, |out| out.write_all(b"upload")).unwrap();
            (path.clone(), staged)
        }).collect();
        fs::write(&late, b"new destination").unwrap();
        let error = publish_new_uploads(entries).unwrap_err();
        assert_eq!(error.code, "PATH_EXISTS");
        assert!(!first.exists());
        assert_eq!(fs::read(&late).unwrap(), b"new destination");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn atomic_replacement_refuses_to_split_hard_linked_entries() {
        let root = tempfile::tempdir().unwrap();
        let security = WorkspaceSecurity::new(root.path(), false);
        let original = root.path().join("original");
        let alias = root.path().join("alias");
        fs::write(&original, b"linked contents").unwrap();
        fs::hard_link(&original, &alias).unwrap();
        let error = write_text_file(&security, "alias", "edited", false, None).unwrap_err();
        assert_eq!(error.code, "HARD_LINKED_FILE");
        assert_eq!(fs::read(&alias).unwrap(), b"linked contents");
        assert_eq!(fs::read(&original).unwrap(), b"linked contents");
        let error = publish_regular_file(&original, false, |out| out.write_all(b"file upload")).unwrap_err();
        assert_eq!(error.code, "HARD_LINKED_FILE");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_replacement_preserves_owner_group_and_mode() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sample");
        fs::write(&path, b"original").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let old = fs::metadata(&path).unwrap();
        publish_regular_file(&path, false, |out| out.write_all(b"new")).unwrap();
        let new = fs::metadata(&path).unwrap();
        assert_eq!((old.uid(), old.gid(), old.mode()), (new.uid(), new.gid(), new.mode()));
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn atomic_replacement_preserves_linux_access_acl() {
        use std::os::fd::AsRawFd;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sample");
        fs::write(&path, b"original").unwrap();
        let file = File::open(&path).unwrap();
        let mut acl = 2u32.to_le_bytes().to_vec(); // POSIX ACL xattr v2.
        let test_uid = if unsafe { libc::geteuid() } == 42_424 { 42_425 } else { 42_424 };
        for (tag, permissions, id) in [
            (0x01u16, 0o6u16, u32::MAX), // owner
            (0x02, 0o4, test_uid),      // an additional user
            (0x04, 0, u32::MAX),       // owning group
            (0x10, 0o4, u32::MAX),     // mask
            (0x20, 0, u32::MAX),       // others
        ] {
            acl.extend(tag.to_le_bytes());
            acl.extend(permissions.to_le_bytes());
            acl.extend(id.to_le_bytes());
        }
        let name = c"system.posix_acl_access".as_ptr();
        if unsafe { libc::fsetxattr(file.as_raw_fd(), name, acl.as_ptr().cast(), acl.len(), 0) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ENOTSUP) {
                return; // This test directory is on a filesystem without ACL support.
            }
            panic!("cannot set fixture ACL: {error}");
        }
        publish_regular_file(&path, false, |out| out.write_all(b"edited")).unwrap();
        let new = File::open(&path).unwrap();
        let mut actual = vec![0u8; acl.len()];
        let count = unsafe { libc::fgetxattr(new.as_raw_fd(), name, actual.as_mut_ptr().cast(), actual.len()) };
        assert_eq!(count, acl.len() as isize);
        assert_eq!(actual, acl);
        assert_eq!(fs::read(&path).unwrap(), b"edited");
    }

    #[test]
    fn latin1_save_round_trips_and_rejects_unrepresentable_text() {
        let root = tempfile::tempdir().unwrap();
        let security = WorkspaceSecurity::new(root.path(), false);
        let path = root.path().join("output");
        fs::write(&path, [0xE9]).unwrap();
        let preview = read_text_file(&security, &Settings::default(), "output", false).unwrap();
        assert_eq!(preview.encoding, "latin-1");
        write_text_file(&security, "output", &preview.content, false, Some(preview.encoding)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), [0xE9]);
        let error = write_text_file(&security, "output", "水", false, Some(preview.encoding)).unwrap_err();
        assert_eq!(error.code, "INVALID_FILE_ENCODING");
        assert_eq!(fs::read(&path).unwrap(), [0xE9]);
    }

    #[cfg(unix)]
    #[test]
    fn preserves_distinct_unix_names_with_spaces_and_backslashes() {
        let root = tempfile::tempdir().unwrap();
        let security = WorkspaceSecurity::new(root.path(), false);
        let mut settings = Settings::default();
        settings.workspace.allow_delete = true;
        fs::write(root.path().join("data"), b"keep").unwrap();
        fs::write(root.path().join("data "), b"delete this").unwrap();
        delete_path(&security, &settings, "data ").unwrap();
        assert!(!root.path().join("data ").exists());
        assert_eq!(fs::read(root.path().join("data")).unwrap(), b"keep");
        rename_path(&security, "data", "data\\").unwrap();
        assert_eq!(fs::read(root.path().join("data\\")).unwrap(), b"keep");
    }

    #[test]
    fn move_rolls_back_completed_overwrite_and_directory_merge() {
        let root = tempfile::tempdir().unwrap();
        let security = WorkspaceSecurity::new(root.path(), false);
        for path in ["out", "merged", "out/merged", "conflict", "out/conflict", "out/conflict/item"] {
            fs::create_dir(root.path().join(path)).unwrap();
        }
        for (path, data) in [
            ("file", "incoming"),
            ("out/file", "original"),
            ("merged/child", "moved child"),
            ("out/merged/child", "old child"),
            ("conflict/item", "a file cannot replace a directory"),
        ] {
            fs::write(root.path().join(path), data).unwrap();
        }
        let spec = |path: &str| TransferItemSpec {
            path: path.to_owned(),
            target_name: None,
            overwrite: true,
        };
        let err = move_paths_with_options(&security, &[spec("file"), spec("merged"), spec("conflict")], "out")
            .unwrap_err();
        assert_eq!(err.code, "MOVE_TYPE_CONFLICT");
        for (path, data) in [
            ("file", "incoming"),
            ("out/file", "original"),
            ("merged/child", "moved child"),
            ("out/merged/child", "old child"),
        ] {
            assert_eq!(fs::read_to_string(root.path().join(path)).unwrap(), data);
        }
        assert!(root.path().join("out/conflict/item").is_dir());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 4);
    }

    #[test]
    fn copy_batch_rejects_source_replacement_before_changes() {
        let root = tempfile::tempdir().unwrap();
        let security = WorkspaceSecurity::new(root.path(), false);
        fs::write(root.path().join("A"), b"first").unwrap();
        fs::write(root.path().join("B"), b"second").unwrap();
        let specs = [
            TransferItemSpec { path: "A".into(), target_name: Some("B".into()), overwrite: true },
            TransferItemSpec { path: "B".into(), target_name: Some("C".into()), overwrite: true },
        ];
        let err = copy_paths_with_options(&security, &specs, ".").unwrap_err();
        assert_eq!(err.code, "COPY_PATH_OVERLAP");
        assert_eq!(fs::read(root.path().join("B")).unwrap(), b"second");
        assert!(!root.path().join("C").exists());
    }

    #[cfg(unix)]
    #[test]
    fn cross_device_copy_refuses_to_drop_nested_link() {
        use std::os::unix::fs::{MetadataExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("file"), b"content").unwrap();
        symlink("file", src.join("link")).unwrap();
        let result = copy_tree(&src, &root.path().join("stage"), CopyTreePolicy::CrossDeviceMove {
            source_device: fs::metadata(&src).unwrap().dev(),
        });
        assert_eq!(result.unwrap_err().code, "UNSUPPORTED_TYPE");
        assert_eq!(fs::read_link(src.join("link")).unwrap(), PathBuf::from("file"));
        assert_eq!(fs::read(src.join("file")).unwrap(), b"content");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cross_device_move_rolls_back_and_then_publishes_without_data_loss() {
        use std::os::unix::fs::MetadataExt;
        let source = tempfile::tempdir().unwrap();
        // Linux CI without a separate writable tmpfs can still exercise the
        // staged copy validation and move journal independently above.
        let Ok(destination) = tempfile::tempdir_in("/dev/shm") else { return };
        if fs::metadata(source.path()).unwrap().dev() == fs::metadata(destination.path()).unwrap().dev() {
            return;
        }
        let security = WorkspaceSecurity::new(source.path(), true);
        let incoming = source.path().join("file");
        let replaced = destination.path().join("file");
        fs::write(&incoming, b"new").unwrap();
        fs::write(&replaced, b"old").unwrap();
        fs::create_dir(source.path().join("conflict")).unwrap();
        fs::write(source.path().join("conflict/error"), b"file").unwrap();
        fs::create_dir(destination.path().join("conflict")).unwrap();
        fs::create_dir(destination.path().join("conflict/error")).unwrap();
        let spec = |path: &str| TransferItemSpec {
            path: path.to_owned(),
            target_name: None,
            overwrite: true,
        };
        let dest = destination.path().to_str().unwrap();
        let err = move_paths_with_options(&security, &[spec("file"), spec("conflict")], dest).unwrap_err();
        assert_eq!(err.code, "MOVE_TYPE_CONFLICT");
        assert_eq!(fs::read(&incoming).unwrap(), b"new");
        assert_eq!(fs::read(&replaced).unwrap(), b"old");
        move_paths_with_options(&security, &[spec("file")], dest).unwrap();
        assert!(!incoming.exists());
        assert_eq!(fs::read(&replaced).unwrap(), b"new");
    }
}
