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
        if raw.trim().is_empty() {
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
) -> AppResult<FileItem> {
    let path = security.resolve_path_with_symlink(Some(raw_path), false)?;
    if let Ok(sym_meta) = fs::symlink_metadata(&path) {
        if sym_meta.file_type().is_symlink() {
            return Err(AppError::bad_request(
                "UNSUPPORTED_TYPE",
                format!("Not a regular file: {}", path.display()),
            ));
        }
        if sym_meta.is_dir() {
            return Err(AppError::bad_request(
                "NOT_A_FILE",
                format!("Path is a directory: {}", path.display()),
            ));
        }
    }
    let parent = path
        .parent()
        .ok_or_else(|| AppError::bad_request("INVALID_PATH", "Path has no parent"))?;
    if !parent.exists() {
        return Err(AppError::not_found(
            "DIRECTORY_NOT_FOUND",
            format!("Parent directory not found: {}", parent.display()),
        ));
    }
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = opts.open(&path).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return AppError::bad_request(
                "UNSUPPORTED_TYPE",
                format!("Not a regular file: {}", path.display()),
            );
        }
        AppError::from(e)
    })?;
    if !file.metadata()?.is_file() {
        return Err(AppError::bad_request(
            "UNSUPPORTED_TYPE",
            format!("Not a regular file: {}", path.display()),
        ));
    }
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    drop(file);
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
        return Err(AppError::conflict(
            "PATH_EXISTS",
            format!("Path already exists: {}", path.display()),
        ));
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
            "Delete is disabled by configuration",
        ));
    }
    let path = security.resolve_path_with_symlink(Some(raw_path), false)?;
    if path == security.root {
        return Err(AppError::bad_request(
            "DELETE_WORKSPACE_ROOT",
            "Cannot delete workspace root",
        ));
    }
    let meta = fs::symlink_metadata(&path)
        .map_err(|_| AppError::not_found("FILE_NOT_FOUND", format!("Path not found: {}", path.display())))?;
    if meta.file_type().is_symlink() || meta.is_file() {
        fs::remove_file(&path)?;
    } else if meta.is_dir() {
        fs::remove_dir_all(&path)?;
    }
    Ok(())
}

pub fn rename_path(
    security: &WorkspaceSecurity,
    raw_old_path: &str,
    raw_new_path: &str,
) -> AppResult<FileItem> {
    let src = security.resolve_path_with_symlink(Some(raw_old_path), false)?;
    if src == security.root {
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
    let mut seen_paths: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut dest_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for spec in items {
        let src = security.resolve_path_with_symlink(Some(&spec.path), false)?;
        if fs::symlink_metadata(&src).is_err() {
            return Err(AppError::not_found(
                "PATH_NOT_FOUND",
                format!("移动失败：源路径不存在：{}", src.display()),
            ));
        }
        if src == security.root {
            return Err(AppError::bad_request(
                "MOVE_WORKSPACE_ROOT",
                format!("移动失败：不能移动工作区根目录：{}", src.display()),
            ));
        }
        if seen_paths.contains(&src) {
            continue;
        }
        let is_src_dir = is_real_dir(&src);
        if src == dest_dir {
            return Err(AppError::bad_request(
                "MOVE_INTO_SELF",
                format!("移动失败：不能把文件夹移动到它自身：{}", src.display()),
            ));
        }
        if is_src_dir && dest_dir.starts_with(&src) {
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
        if src == target {
            return Err(AppError::bad_request(
                "MOVE_SAME_PATH",
                format!("移动失败：源位置和目标位置相同：{}", src.display()),
            ));
        }
        if is_src_dir && target.starts_with(&src) {
            return Err(AppError::bad_request(
                "MOVE_INTO_SELF",
                format!(
                    "移动失败：不能把文件夹移动到它自身或它的子文件夹中。源路径：{}；目标路径：{}",
                    src.display(),
                    target.display()
                ),
            ));
        }
        if !dest_names.insert(raw_name.clone()) {
            return Err(AppError::conflict(
                "PATH_EXISTS",
                format!("移动失败：多个源项目会移动成同一个目标名称：{raw_name}"),
            ));
        }
        let dest_exists = fs::symlink_metadata(&target).is_ok();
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
        seen_paths.insert(src.clone());
        moves.push((src, target, overwrite));
    }

    let dest_set: std::collections::HashSet<PathBuf> =
        moves.iter().map(|(_, dst, _)| dst.clone()).collect();
    for (src, _, _) in &moves {
        if dest_set.contains(src)
            || src
                .ancestors()
                .skip(1)
                .any(|p| seen_paths.contains(p) || dest_set.contains(p))
        {
            return Err(AppError::conflict(
                "MOVE_PATH_OVERLAP",
                format!("移动失败：源项目之间或源项目与目标之间存在重叠：{}", src.display()),
            ));
        }
    }

    for (src, target, overwrite) in moves {
        move_entry_apply(&src, &target, overwrite)?;
    }
    Ok(dest_dir)
}

fn move_entry_apply(src: &Path, target: &Path, overwrite: bool) -> AppResult<()> {
    let dest_exists = fs::symlink_metadata(target).is_ok();
    if dest_exists {
        if !overwrite {
            return Err(AppError::conflict(
                "PATH_EXISTS",
                format!("移动失败：目标位置已存在同名项目：{}", target.display()),
            ));
        }
        let src_is_dir = is_real_dir(src);
        let dst_is_dir = is_real_dir(target);
        if src_is_dir != dst_is_dir {
            return Err(AppError::conflict(
                "MOVE_TYPE_CONFLICT",
                format!("移动失败：同名项目类型不同，不能覆盖：{}", target.display()),
            ));
        }
        if src_is_dir {
            for entry in fs::read_dir(src)? {
                let entry = entry?;
                move_entry_apply(&entry.path(), &target.join(entry.file_name()), true)?;
            }
            fs::remove_dir(src)?;
            return Ok(());
        }
        remove_existing_target(target)?;
    }
    match fs::rename(src, target) {
        Ok(()) => Ok(()),
        Err(err) => {
            #[cfg(unix)]
            let is_exdev = err.raw_os_error() == Some(libc::EXDEV);
            #[cfg(not(unix))]
            let is_exdev = false;
            if is_exdev {
                copy_recursive(src, target)?;
                remove_existing_target(src)?;
                Ok(())
            } else {
                Err(AppError::internal(
                    "MOVE_FAILED",
                    format!("移动失败：{}", err),
                ))
            }
        }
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
    let mut seen_paths: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut dest_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for spec in items {
        let src = security.resolve_path_with_symlink(Some(&spec.path), false)?;
        let src_meta = fs::symlink_metadata(&src).map_err(|_| {
            AppError::not_found(
                "PATH_NOT_FOUND",
                format!("复制失败：源路径不存在：{}", src.display()),
            )
        })?;
        if src == security.root {
            return Err(AppError::bad_request(
                "COPY_WORKSPACE_ROOT",
                format!("复制失败：不能复制工作区根目录：{}", src.display()),
            ));
        }
        if seen_paths.contains(&src) {
            continue;
        }
        if src_meta.file_type().is_symlink() {
            return Err(AppError::bad_request(
                "UNSUPPORTED_TYPE",
                format!("Cannot copy a link: {}", src.display()),
            ));
        }
        let is_src_dir = src_meta.is_dir();
        if is_src_dir && dest_dir.starts_with(&src) {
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
        if src == target {
            return Err(AppError::bad_request(
                "COPY_SAME_PATH",
                format!("复制失败：源位置和目标位置相同：{}", src.display()),
            ));
        }
        if is_src_dir && target.starts_with(&src) {
            return Err(AppError::bad_request(
                "COPY_INTO_SELF",
                format!(
                    "复制失败：不能把文件夹复制到它自身或它的子文件夹中。源路径：{}；目标路径：{}",
                    src.display(),
                    target.display()
                ),
            ));
        }
        if !dest_names.insert(raw_name.clone()) {
            return Err(AppError::conflict(
                "PATH_EXISTS",
                format!("复制失败：多个源项目会复制成同一个目标名称：{raw_name}"),
            ));
        }
        let dest_exists = fs::symlink_metadata(&target).is_ok();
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
        seen_paths.insert(src.clone());
        copies.push((src, target, overwrite));
    }

    for (src, target, overwrite) in copies {
        copy_entry_apply(&src, &target, overwrite)?;
    }
    Ok(dest_dir)
}

fn copy_entry_apply(src: &Path, target: &Path, overwrite: bool) -> AppResult<()> {
    let dest_exists = fs::symlink_metadata(target).is_ok();
    if dest_exists {
        if !overwrite {
            return Err(AppError::conflict(
                "PATH_EXISTS",
                format!("复制失败：目标位置已存在同名项目：{}", target.display()),
            ));
        }
        let src_is_dir = is_real_dir(src);
        let dst_is_dir = is_real_dir(target);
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
        remove_existing_target(target)?;
    }
    copy_recursive(src, target)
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

fn copy_recursive(src: &Path, dst: &Path) -> AppResult<()> {
    let meta = fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        return Err(AppError::bad_request(
            "UNSUPPORTED_TYPE",
            format!("Cannot copy a link: {}", src.display()),
        ));
    }
    if meta.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let child_src = entry.path();
            if fs::symlink_metadata(&child_src)?.file_type().is_symlink() {
                continue;
            }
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
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    if meta.is_file() {
        out.push((prefix.to_string(), path.to_path_buf()));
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
