use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use image::ImageReader;
use serde::Serialize;

use crate::config::Settings;
use crate::error::{AppError, AppResult};
use crate::file_types::{
    detect_structure_kind, image_content_type, is_flashtraj_dir, is_image_name, is_structure_name,
    is_text_name, is_tiff_name,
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
    pub size: u64,
    pub modified_at: f64,
    pub is_symlink: bool,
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
    let meta = fs::metadata(path).unwrap_or(sym_meta);
    let name = path.file_name()?.to_string_lossy().to_string();
    let flashtraj = meta.is_dir() && is_flashtraj_dir(path);
    let is_dir = meta.is_dir();
    let is_structure = flashtraj || (!is_dir && is_structure_name(&name));
    let structure_kind = if flashtraj {
        Some("flashtraj")
    } else if !is_dir {
        detect_structure_kind(&name)
    } else {
        None
    };
    let ext = crate::file_types::file_extension(&name);
    let is_image = !is_dir && is_image_name(&name);
    let is_text = !is_dir && is_text_name(&name);
    let kind = if is_dir { "directory" } else { "file" };
    let preview_type = if is_structure {
        "structure"
    } else if is_dir {
        "directory"
    } else if is_image {
        "image"
    } else if is_text {
        "text"
    } else {
        "file"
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
        size: if is_dir { 0 } else { meta.len() },
        modified_at,
        permissions: permissions_string(&meta),
        extension: ext,
        is_symlink,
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
        return Err(AppError::not_found("FILE_NOT_FOUND", "Directory does not exist"));
    }
    if !dir.is_dir() {
        return Err(AppError::bad_request("NOT_A_DIRECTORY", "Path is not a directory"));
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
        if let Some(item) = build_file_item(&path) {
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
    pub size: u64,
}

pub fn directory_versions(
    security: &WorkspaceSecurity,
    raw_paths: &[String],
) -> BTreeMap<String, Option<FileVersion>> {
    let mut out = BTreeMap::new();
    for raw in raw_paths {
        let ver = security
            .resolve_path(Some(raw))
            .ok()
            .and_then(|p| fs::metadata(p).ok())
            .map(|m| FileVersion {
                mtime: modified_iso(&m),
                size: if m.is_dir() { 0 } else { m.len() },
            });
        out.insert(raw.clone(), ver);
    }
    out
}

pub fn read_text_file(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
) -> AppResult<FileReadResponse> {
    let path = security.resolve_path(Some(raw_path))?;
    if !path.is_file() {
        return Err(AppError::not_found("FILE_NOT_FOUND", "File does not exist"));
    }
    let meta = fs::metadata(&path)?;
    let max_bytes = settings.workspace.max_read_size_mb.saturating_mul(1024 * 1024);
    if meta.len() > max_bytes {
        return Err(AppError::payload_too_large(
            "FILE_TOO_LARGE",
            format!("File exceeds {} MB read limit", settings.workspace.max_read_size_mb),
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
) -> AppResult<(Vec<u8>, &'static str)> {
    let path = security.resolve_path(Some(raw_path))?;
    if !path.is_file() {
        return Err(AppError::not_found("FILE_NOT_FOUND", "Image file does not exist"));
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    if !is_image_name(&name) {
        return Err(AppError::unsupported_media_type(
            "NOT_AN_IMAGE",
            "File is not a supported image format",
        ));
    }
    let meta = fs::metadata(&path)?;
    let max_bytes = settings.viewer.max_file_size_mb.saturating_mul(1024 * 1024);
    if meta.len() > max_bytes {
        return Err(AppError::payload_too_large(
            "FILE_TOO_LARGE",
            format!("Image exceeds {} MB viewer limit", settings.viewer.max_file_size_mb),
        ));
    }
    let data = fs::read(&path)?;
    if is_tiff_name(&name) {
        let img = ImageReader::new(Cursor::new(&data))
            .with_guessed_format()
            .map_err(|e| AppError::bad_request("IMAGE_DECODE_ERROR", e.to_string()))?
            .decode()
            .map_err(|e| AppError::bad_request("IMAGE_DECODE_ERROR", e.to_string()))?;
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
) -> AppResult<FileItem> {
    let path = security.resolve_path(Some(raw_path))?;
    if path.is_dir() {
        return Err(AppError::bad_request("IS_A_DIRECTORY", "Cannot write to a directory"));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("chemssh-tmp.{}", uuid::Uuid::new_v4().simple()));
    let mut file = File::create(&tmp)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, &path)?;
    build_file_item(&path)
        .ok_or_else(|| AppError::internal("FILE_STAT_FAILED", "Failed to stat written file"))
}

pub fn tail_file(
    security: &WorkspaceSecurity,
    settings: &Settings,
    raw_path: &str,
    requested_lines: Option<usize>,
) -> AppResult<FileTailResponse> {
    let path = security.resolve_path(Some(raw_path))?;
    if !path.is_file() {
        return Err(AppError::not_found("FILE_NOT_FOUND", "File does not exist"));
    }
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if is_image_name(name) {
        return Err(AppError::unsupported_media_type(
            "IMAGE_NOT_TEXT",
            "Image files cannot be tailed as text",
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
    let count = all_lines.len();
    let content = all_lines.join("\n");
    Ok(FileTailResponse {
        path: path.to_string_lossy().to_string(),
        lines: count,
        content,
        total_bytes,
        truncated,
    })
}

pub fn create_directory(security: &WorkspaceSecurity, raw_path: &str) -> AppResult<FileItem> {
    let path = security.resolve_path(Some(raw_path))?;
    if path.exists() {
        return Err(AppError::conflict("ALREADY_EXISTS", "Path already exists"));
    }
    fs::create_dir_all(&path)?;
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
        return Err(AppError::conflict("ALREADY_EXISTS", "Path already exists"));
    }
    fs::create_dir_all(&path)?;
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
            "Deleting files is disabled in server config",
        ));
    }
    let path = security.resolve_path_with_symlink(Some(raw_path), false)?;
    if path == security.root {
        return Err(AppError::forbidden(
            "FORBIDDEN_PATH",
            "Cannot delete workspace root directory",
        ));
    }
    let meta = fs::symlink_metadata(&path)
        .map_err(|_| AppError::not_found("FILE_NOT_FOUND", "Path does not exist"))?;
    if meta.file_type().is_symlink() || meta.is_file() {
        fs::remove_file(&path)?;
    } else if meta.is_dir() {
        fs::remove_dir_all(&path)?;
    }
    Ok(())
}

pub fn rename_path(
    security: &WorkspaceSecurity,
    raw_path: &str,
    new_name: &str,
) -> AppResult<FileItem> {
    let src = security.resolve_path_with_symlink(Some(raw_path), false)?;
    if src == security.root {
        return Err(AppError::forbidden(
            "FORBIDDEN_PATH",
            "Cannot rename workspace root directory",
        ));
    }
    let clean_name = validate_single_name(new_name)?;
    let parent = src
        .parent()
        .ok_or_else(|| AppError::bad_request("INVALID_PATH", "Path has no parent"))?;
    let dst = parent.join(clean_name);
    if !security.is_allowed(&dst) {
        return Err(AppError::forbidden("FORBIDDEN_PATH", "Target outside workspace"));
    }
    if dst.exists() || fs::symlink_metadata(&dst).is_ok() {
        return Err(AppError::conflict("ALREADY_EXISTS", "Target name already exists"));
    }
    fs::rename(&src, &dst)?;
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
        || name.contains('\\')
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

fn remove_existing_target(target: &Path) -> AppResult<()> {
    let meta = fs::symlink_metadata(target)?;
    if meta.is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir_all(target)?;
    } else {
        fs::remove_file(target)?;
    }
    Ok(())
}

pub fn move_paths_with_options(
    security: &WorkspaceSecurity,
    items: &[TransferItemSpec],
    destination: &str,
) -> AppResult<Vec<BatchOpItemResult>> {
    let dest_dir = security.resolve_path(Some(destination))?;
    if !dest_dir.is_dir() {
        return Err(AppError::bad_request(
            "NOT_A_DIRECTORY",
            "Destination is not a directory",
        ));
    }
    let mut results = Vec::with_capacity(items.len());
    for spec in items {
        let res = move_one(security, &spec.path, &dest_dir, spec.target_name.as_deref(), spec.overwrite);
        match res {
            Ok(target) => results.push(BatchOpItemResult {
                path: spec.path.clone(),
                ok: true,
                target: Some(target.to_string_lossy().to_string()),
                error: None,
            }),
            Err(err) => results.push(BatchOpItemResult {
                path: spec.path.clone(),
                ok: false,
                target: None,
                error: Some(err.message),
            }),
        }
    }
    Ok(results)
}

pub fn move_paths(
    security: &WorkspaceSecurity,
    sources: &[String],
    destination: &str,
) -> AppResult<Vec<BatchOpItemResult>> {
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

fn move_one(
    security: &WorkspaceSecurity,
    raw_src: &str,
    dest_dir: &Path,
    target_name: Option<&str>,
    overwrite: bool,
) -> AppResult<PathBuf> {
    let src = security.resolve_path_with_symlink(Some(raw_src), false)?;
    if src == security.root {
        return Err(AppError::forbidden("FORBIDDEN_PATH", "Cannot move workspace root"));
    }
    if !src.exists() && fs::symlink_metadata(&src).is_err() {
        return Err(AppError::not_found("FILE_NOT_FOUND", "Source does not exist"));
    }
    let target = match target_name {
        Some(name) => dest_dir.join(validate_single_name(name)?),
        None => {
            let name = src
                .file_name()
                .ok_or_else(|| AppError::bad_request("INVALID_PATH", "Invalid source path"))?;
            dest_dir.join(name)
        }
    };
    if !security.is_allowed(&target) {
        return Err(AppError::forbidden("FORBIDDEN_PATH", "Target outside workspace"));
    }
    if src == target {
        return Ok(target);
    }
    if dest_dir.starts_with(&src) {
        return Err(AppError::bad_request(
            "INVALID_MOVE",
            "Cannot move a directory into itself",
        ));
    }
    if target.exists() || fs::symlink_metadata(&target).is_ok() {
        if overwrite {
            remove_existing_target(&target)?;
        } else {
            return Err(AppError::conflict("ALREADY_EXISTS", "Target already exists"));
        }
    }
    match fs::rename(&src, &target) {
        Ok(()) => Ok(target),
        Err(_) => {
            // Cross-device fallback: copy then remove.
            copy_recursive(&src, &target)?;
            let meta = fs::symlink_metadata(&src)?;
            if meta.is_dir() && !meta.file_type().is_symlink() {
                fs::remove_dir_all(&src)?;
            } else {
                fs::remove_file(&src)?;
            }
            Ok(target)
        }
    }
}

pub fn copy_paths_with_options(
    security: &WorkspaceSecurity,
    items: &[TransferItemSpec],
    destination: &str,
) -> AppResult<Vec<BatchOpItemResult>> {
    let dest_dir = security.resolve_path(Some(destination))?;
    if !dest_dir.is_dir() {
        return Err(AppError::bad_request(
            "NOT_A_DIRECTORY",
            "Destination is not a directory",
        ));
    }
    let mut results = Vec::with_capacity(items.len());
    for spec in items {
        let res = copy_one(security, &spec.path, &dest_dir, spec.target_name.as_deref(), spec.overwrite);
        match res {
            Ok(target) => results.push(BatchOpItemResult {
                path: spec.path.clone(),
                ok: true,
                target: Some(target.to_string_lossy().to_string()),
                error: None,
            }),
            Err(err) => results.push(BatchOpItemResult {
                path: spec.path.clone(),
                ok: false,
                target: None,
                error: Some(err.message),
            }),
        }
    }
    Ok(results)
}

pub fn copy_paths(
    security: &WorkspaceSecurity,
    sources: &[String],
    destination: &str,
) -> AppResult<Vec<BatchOpItemResult>> {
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

fn copy_one(
    security: &WorkspaceSecurity,
    raw_src: &str,
    dest_dir: &Path,
    target_name: Option<&str>,
    overwrite: bool,
) -> AppResult<PathBuf> {
    let src = security.resolve_path(Some(raw_src))?;
    if !src.exists() {
        return Err(AppError::not_found("FILE_NOT_FOUND", "Source does not exist"));
    }
    let name = match target_name {
        Some(n) => validate_single_name(n)?.to_string(),
        None => src
            .file_name()
            .ok_or_else(|| AppError::bad_request("INVALID_PATH", "Invalid source path"))?
            .to_string_lossy()
            .to_string(),
    };
    let mut target = dest_dir.join(&name);
    if !security.is_allowed(&target) {
        return Err(AppError::forbidden("FORBIDDEN_PATH", "Target outside workspace"));
    }
    if target_name.is_some() && (target.exists() || fs::symlink_metadata(&target).is_ok()) {
        if src == target {
            return Ok(target);
        }
        if overwrite {
            remove_existing_target(&target)?;
        } else {
            return Err(AppError::conflict("ALREADY_EXISTS", "Target already exists"));
        }
    } else if src == target || target.exists() {
        let (stem, ext) = match name.rfind('.') {
            Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
            _ => (name.as_str(), ""),
        };
        let mut n = 1usize;
        loop {
            let cand = if n == 1 {
                format!("{stem}_copy{ext}")
            } else {
                format!("{stem}_copy{n}{ext}")
            };
            target = dest_dir.join(cand);
            if !target.exists() {
                break;
            }
            n += 1;
        }
    }
    if src.is_dir() && dest_dir.starts_with(&src) {
        return Err(AppError::bad_request(
            "INVALID_COPY",
            "Cannot copy a directory into itself",
        ));
    }
    copy_recursive(&src, &target)?;
    Ok(target)
}

fn copy_recursive(src: &Path, dst: &Path) -> AppResult<()> {
    let meta = fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        #[cfg(unix)]
        {
            let link_target = fs::read_link(src)?;
            std::os::unix::fs::symlink(link_target, dst)?;
        }
        #[cfg(not(unix))]
        {
            fs::copy(src, dst)?;
        }
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let child_src = entry.path();
            let child_dst = dst.join(entry.file_name());
            copy_recursive(&child_src, &child_dst)?;
        }
    } else {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(src, dst)?;
    }
    Ok(())
}

pub fn collect_zip_entries(path: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) -> AppResult<()> {
    if path.is_file() {
        out.push((prefix.to_string(), path.to_path_buf()));
        return Ok(());
    }
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let child = entry.path();
            let meta = fs::symlink_metadata(&child)?;
            if meta.file_type().is_symlink() {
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
