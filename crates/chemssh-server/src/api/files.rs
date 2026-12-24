use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Multipart, Query, RawQuery, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_SECURITY_POLICY, CONTENT_TYPE,
};
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

use crate::error::{AppError, AppResult};
use crate::services::archive_service::{
    build_zip_bytes, compress_entries, extract_archive, normalize_upload_rel_path,
    probe_archive_tools,
};
use crate::services::file_service::{
    build_file_item, collect_zip_entries, copy_paths_with_options, create_directory,
    create_directory_named, delete_path, directory_versions, list_directory,
    move_paths_with_options, read_image_bytes, read_text_file, rename_path, tail_file,
    write_text_file, TransferItemSpec,
};
use crate::state::AppState;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/list", get(list_files))
        .route("/versions", post(versions))
        .route("/read", get(read_file))
        .route("/image", get(read_image))
        .route("/write", post(write_file))
        .route("/delete", delete(delete_entry))
        .route("/rename", post(rename_entry))
        .route("/move", post(move_entries))
        .route("/copy", post(copy_entries))
        .route("/archive-tools", get(archive_tools))
        .route("/compress", post(compress))
        .route("/extract", post(extract))
        .route("/mkdir", post(mkdir))
        .route("/upload", post(upload))
        .route("/download", get(download))
        .route("/download-archive", get(download_archive).post(download_selection))
        .route(
            "/download-selection",
            get(download_selection_query).post(download_selection),
        )
        .route("/tail", get(tail))
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    #[serde(default)]
    path: Option<String>,
    #[serde(default = "default_true")]
    include_hidden: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct PathQuery {
    path: String,
}

#[derive(Debug, Deserialize)]
struct PreviewQuery {
    path: String,
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Deserialize)]
struct TailQuery {
    path: String,
    #[serde(default)]
    lines: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct VersionsReq {
    paths: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct WriteReq {
    path: String,
    content: String,
}

#[derive(Debug, Deserialize)]
struct RenameReq {
    old_path: String,
    new_path: String,
}

#[derive(Debug, Deserialize)]
struct BatchTransferItemReq {
    path: String,
    #[serde(default)]
    target_name: Option<String>,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Debug, Deserialize)]
struct BatchTransferReq {
    #[serde(default)]
    paths: Vec<String>,
    target_directory: String,
    #[serde(default)]
    items: Vec<BatchTransferItemReq>,
}

fn resolve_transfer_specs(req: BatchTransferReq) -> (Vec<TransferItemSpec>, String) {
    let specs = if !req.items.is_empty() {
        req.items
            .into_iter()
            .map(|i| TransferItemSpec {
                path: i.path,
                target_name: i.target_name.filter(|s| !s.is_empty()),
                overwrite: i.overwrite,
            })
            .collect()
    } else {
        req.paths
            .into_iter()
            .map(|path| TransferItemSpec {
                path,
                target_name: None,
                overwrite: false,
            })
            .collect()
    };
    (specs, req.target_directory)
}

#[derive(Debug, Deserialize)]
struct CompressReq {
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    target_directory: Option<String>,
    format: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ExtractReq {
    path: String,
    #[serde(default)]
    target_directory: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MkdirReq {
    path: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DownloadSelectionReq {
    paths: Vec<String>,
}

async fn list_files(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<Value>> {
    let resp = list_directory(&state.security, q.path.as_deref(), q.include_hidden)?;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}

async fn versions(
    State(state): State<Arc<AppState>>,
    Json(req): Json<VersionsReq>,
) -> Json<Value> {
    let map = directory_versions(&state.security, &req.paths);
    let mut out = serde_json::Map::new();
    for (k, v) in map {
        let entry = match v {
            Some(ver) => serde_json::to_value(ver).unwrap_or(Value::Null),
            None => Value::Null,
        };
        out.insert(k, entry);
    }
    Json(Value::Object(out))
}

async fn read_file(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PreviewQuery>,
) -> AppResult<Json<Value>> {
    let resp = read_text_file(&state.security, &state.settings, &q.path, q.force)?;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}

async fn read_image(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PreviewQuery>,
) -> AppResult<Response> {
    let (data, media_type) = read_image_bytes(&state.security, &state.settings, &q.path, q.force)?;
    let mut resp = Response::new(Body::from(data));
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(media_type));
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut()
        .insert(CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
    resp.headers_mut().insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    resp.headers_mut().insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(resp)
}

async fn write_file(
    State(state): State<Arc<AppState>>,
    Json(req): Json<WriteReq>,
) -> AppResult<Json<Value>> {
    let item = write_text_file(&state.security, &req.path, &req.content)?;
    Ok(Json(json!({
        "success": true,
        "path": item.path,
        "message": "File saved",
        "item": item,
    })))
}

async fn delete_entry(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PathQuery>,
) -> AppResult<Json<Value>> {
    delete_path(&state.security, &state.settings, &q.path)?;
    Ok(Json(json!({
        "success": true,
        "path": q.path,
        "message": "Path deleted",
    })))
}

async fn rename_entry(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RenameReq>,
) -> AppResult<Json<Value>> {
    let item = rename_path(&state.security, &req.old_path, &req.new_path)?;
    Ok(Json(json!({
        "success": true,
        "path": item.path,
        "message": "Path renamed",
        "item": item,
    })))
}

async fn move_entries(
    State(state): State<Arc<AppState>>,
    Json(req): Json<BatchTransferReq>,
) -> AppResult<Json<Value>> {
    let (specs, target_dir) = resolve_transfer_specs(req);
    let dest = move_paths_with_options(&state.security, &specs, &target_dir)?;
    Ok(Json(json!({
        "success": true,
        "path": dest.to_string_lossy(),
        "message": "Paths moved",
    })))
}

async fn copy_entries(
    State(state): State<Arc<AppState>>,
    Json(req): Json<BatchTransferReq>,
) -> AppResult<Json<Value>> {
    let (specs, target_dir) = resolve_transfer_specs(req);
    let dest = copy_paths_with_options(&state.security, &specs, &target_dir)?;
    Ok(Json(json!({
        "success": true,
        "path": dest.to_string_lossy(),
        "message": "Paths copied",
    })))
}

async fn archive_tools() -> Json<Value> {
    Json(serde_json::to_value(probe_archive_tools()).unwrap_or(json!({})))
}

async fn compress(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CompressReq>,
) -> AppResult<Json<Value>> {
    if req.paths.is_empty() {
        return Err(AppError::bad_request(
            "NO_PATHS",
            "没有选择要压缩的文件或文件夹",
        ));
    }
    let explicit_target = match req.target_directory.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            let dir = state.security.resolve_path(Some(raw))?;
            if !dir.exists() {
                return Err(AppError::not_found(
                    "DIRECTORY_NOT_FOUND",
                    format!("目标文件夹不存在：{}", dir.display()),
                ));
            }
            if !dir.is_dir() {
                return Err(AppError::bad_request(
                    "NOT_A_DIRECTORY",
                    format!("目标路径不是文件夹：{}", dir.display()),
                ));
            }
            Some(dir)
        }
        _ => None,
    };
    let mut parent_dir = explicit_target;
    let mut seen = std::collections::HashSet::new();
    let mut names = Vec::with_capacity(req.paths.len());
    for raw in &req.paths {
        let p = state.security.resolve_path(Some(raw))?;
        if !p.exists() {
            return Err(AppError::not_found(
                "PATH_NOT_FOUND",
                format!("源路径不存在：{}", p.display()),
            ));
        }
        if p == state.security.root {
            return Err(AppError::bad_request(
                "ARCHIVE_WORKSPACE_ROOT",
                "不能压缩工作区根目录",
            ));
        }
        let parent = p
            .parent()
            .ok_or_else(|| AppError::bad_request("INVALID_PATH", "Path has no parent"))?
            .to_path_buf();
        match &parent_dir {
            Some(prev) if prev != &parent => {
                return Err(AppError::bad_request(
                    "ARCHIVE_TARGET_MISMATCH",
                    format!("只能压缩当前文件夹内的项目：{}", p.display()),
                ));
            }
            None => parent_dir = Some(parent),
            _ => {}
        }
        if !seen.insert(p.clone()) {
            continue;
        }
        let name = p
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| AppError::bad_request("INVALID_NAME", "Invalid entry name"))?
            .to_string();
        names.push(name);
    }
    let parent = parent_dir.expect("non-empty");
    let fmt = req.format;
    let custom_name = req.name;
    let out = tokio::task::spawn_blocking(move || {
        compress_entries(&parent, &names, &fmt, custom_name.as_deref())
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    let item = build_file_item(&out);
    Ok(Json(json!({
        "success": true,
        "path": out.to_string_lossy(),
        "message": "Archive created",
        "item": item,
    })))
}

async fn extract(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ExtractReq>,
) -> AppResult<Json<Value>> {
    let archive_path = state
        .security
        .resolve_path_with_symlink(Some(&req.path), false)?;
    let sym_meta = std::fs::symlink_metadata(&archive_path).map_err(|_| {
        AppError::not_found(
            "FILE_NOT_FOUND",
            format!("File not found: {}", archive_path.display()),
        )
    })?;
    if sym_meta.file_type().is_symlink() || !sym_meta.is_file() {
        return Err(AppError::bad_request(
            "NOT_A_FILE",
            format!("只能解压文件：{}", archive_path.display()),
        ));
    }
    let target_dir = match req.target_directory.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            let dir = state.security.resolve_path(Some(raw))?;
            if !dir.exists() {
                return Err(AppError::not_found(
                    "DIRECTORY_NOT_FOUND",
                    format!("目标文件夹不存在：{}", dir.display()),
                ));
            }
            if !dir.is_dir() {
                return Err(AppError::bad_request(
                    "NOT_A_DIRECTORY",
                    format!("目标路径不是文件夹：{}", dir.display()),
                ));
            }
            Some(dir)
        }
        _ => None,
    };
    let out = tokio::task::spawn_blocking(move || {
        extract_archive(&archive_path, target_dir.as_deref())
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    let item = build_file_item(&out);
    Ok(Json(json!({
        "success": true,
        "path": out.to_string_lossy(),
        "message": "Archive extracted",
        "item": item,
    })))
}

async fn mkdir(
    State(state): State<Arc<AppState>>,
    Json(req): Json<MkdirReq>,
) -> AppResult<Json<Value>> {
    let item = match req.name.as_deref() {
        Some(name) if !name.is_empty() => {
            create_directory_named(&state.security, &req.path, name)?
        }
        _ => create_directory(&state.security, &req.path)?,
    };
    Ok(Json(json!({
        "success": true,
        "path": item.path,
        "message": "Directory created",
        "item": item,
    })))
}

async fn upload(
    State(state): State<Arc<AppState>>,
    mut multipart: Multipart,
) -> AppResult<Json<Value>> {
    let max_bytes = state
        .settings
        .workspace
        .max_upload_size_mb
        .saturating_mul(1024 * 1024);
    let mut target_dir_raw: Option<String> = None;
    let mut rel_path_raw: Option<String> = None;
    let mut staged_files: Vec<(String, tempfile::NamedTempFile)> = Vec::new();
    let mut total_uploaded = 0u64;

    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::bad_request("UPLOAD_ERROR", e.to_string()))?
    {
        let field_name = field.name().unwrap_or("").to_string();
        match field_name.as_str() {
            "path" | "directory" | "target_dir" => {
                target_dir_raw = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| AppError::bad_request("UPLOAD_ERROR", e.to_string()))?,
                );
            }
            "relative_path" => {
                rel_path_raw = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| AppError::bad_request("UPLOAD_ERROR", e.to_string()))?,
                );
            }
            "file" | "files" => {
                let fname = field
                    .file_name()
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| "upload.bin".to_string());
                let tmp = tempfile::NamedTempFile::new()?;
                let mut async_tmp = tokio::fs::File::from_std(tmp.reopen()?);
                while let Some(chunk) = field
                    .chunk()
                    .await
                    .map_err(|e| AppError::bad_request("UPLOAD_ERROR", e.to_string()))?
                {
                    total_uploaded = total_uploaded.saturating_add(chunk.len() as u64);
                    if total_uploaded > max_bytes {
                        return Err(AppError::payload_too_large(
                            "UPLOAD_TOO_LARGE",
                            format!(
                                "Upload exceeds {} MB limit",
                                state.settings.workspace.max_upload_size_mb
                            ),
                        ));
                    }
                    async_tmp.write_all(&chunk).await?;
                }
                async_tmp.flush().await?;
                drop(async_tmp);
                staged_files.push((fname, tmp));
            }
            _ => {}
        }
    }

    let target_dir = state.security.resolve_path(target_dir_raw.as_deref())?;
    if !target_dir.exists() {
        return Err(AppError::not_found(
            "DIRECTORY_NOT_FOUND",
            format!("Upload directory not found: {}", target_dir.display()),
        ));
    }
    if !target_dir.is_dir() {
        return Err(AppError::bad_request(
            "NOT_A_DIRECTORY",
            format!("Path is not a directory: {}", target_dir.display()),
        ));
    }

    let mut saved = Vec::new();
    for (fname, tmp) in staged_files {
        let rel_str = if let Some(rel) = rel_path_raw.as_deref().filter(|s| !s.trim().is_empty()) {
            rel
        } else {
            &fname
        };
        let rel = normalize_upload_rel_path(rel_str)?;
        let dst = target_dir.join(rel);
        if !state.security.is_allowed(&dst) {
            return Err(AppError::forbidden(
                "FORBIDDEN_PATH",
                "Upload path escapes workspace",
            ));
        }
        if let Ok(meta) = std::fs::symlink_metadata(&dst) {
            if meta.file_type().is_symlink() {
                return Err(AppError::bad_request(
                    "UNSUPPORTED_TYPE",
                    format!("Not a regular file: {}", dst.display()),
                ));
            }
            if meta.is_dir() {
                return Err(AppError::bad_request(
                    "NOT_A_FILE",
                    format!("Upload target is a directory: {}", dst.display()),
                ));
            }
        }
        if let Some(parent) = dst.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp_path = tmp.path().to_path_buf();
        let dst_clone = dst.clone();
        tokio::task::spawn_blocking(move || -> AppResult<()> {
            let mut src = std::fs::File::open(&tmp_path)?;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.custom_flags(libc::O_NOFOLLOW);
            }
            let mut out = opts.open(&dst_clone).map_err(|e| {
                #[cfg(unix)]
                if e.raw_os_error() == Some(libc::ELOOP) {
                    return AppError::bad_request(
                        "UNSUPPORTED_TYPE",
                        format!("Not a regular file: {}", dst_clone.display()),
                    );
                }
                AppError::from(e)
            })?;
            std::io::copy(&mut src, &mut out)?;
            out.sync_all()?;
            Ok(())
        })
        .await
        .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
        saved.push(dst.to_string_lossy().to_string());
    }
    let primary_path = saved.first().cloned();
    Ok(Json(json!({
        "success": true,
        "path": primary_path,
        "message": "File uploaded",
        "count": saved.len(),
        "paths": saved,
    })))
}

fn sanitize_attachment_name(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if matches!(c, '"' | '\r' | '\n' | '/' | '\\') { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

async fn serve_single_file(path: &std::path::Path) -> AppResult<Response> {
    let name = sanitize_attachment_name(
        path.file_name().and_then(|s| s.to_str()).unwrap_or("download.bin"),
        "download.bin",
    );
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let std_file = opts.open(path).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return AppError::bad_request(
                "UNSUPPORTED_TYPE",
                format!("Cannot download a link: {}", path.display()),
            );
        }
        AppError::from(e)
    })?;
    let len = std_file.metadata()?.len();
    let file = tokio::fs::File::from_std(std_file);
    let stream = ReaderStream::new(file);
    let mut resp = Response::new(Body::from_stream(stream));
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(val) = HeaderValue::from_str(&len.to_string()) {
        resp.headers_mut().insert(CONTENT_LENGTH, val);
    }
    if let Ok(val) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        resp.headers_mut().insert(CONTENT_DISPOSITION, val);
    }
    Ok(resp)
}

async fn serve_zip_selection(
    state: &AppState,
    resolved: Vec<PathBuf>,
    fallback_filename: &str,
) -> AppResult<Response> {
    let filename = if resolved.len() == 1 {
        let raw = resolved[0]
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("archive");
        let safe = sanitize_attachment_name(raw, "archive");
        if safe.to_ascii_lowercase().ends_with(".zip") {
            safe
        } else {
            format!("{safe}.zip")
        }
    } else {
        fallback_filename.to_string()
    };
    let max_bytes = state
        .settings
        .workspace
        .max_upload_size_mb
        .max(100)
        .saturating_mul(1024 * 1024);
    let zip_bytes = tokio::task::spawn_blocking(move || {
        let mut entries = Vec::new();
        for p in resolved {
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("item")
                .to_string();
            collect_zip_entries(&p, &name, &mut entries)?;
        }
        build_zip_bytes(&entries, max_bytes)
    })
    .await
    .map_err(|e| AppError::internal("TASK_JOIN_ERROR", e.to_string()))??;
    let mut resp = Response::new(Body::from(zip_bytes));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    if let Ok(val) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        resp.headers_mut().insert(CONTENT_DISPOSITION, val);
    }
    Ok(resp)
}

async fn download(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PathQuery>,
) -> AppResult<Response> {
    let path = state
        .security
        .resolve_path_with_symlink(Some(&q.path), false)?;
    let meta = std::fs::symlink_metadata(&path).map_err(|_| {
        AppError::not_found(
            "FILE_NOT_FOUND",
            format!("File not found: {}", path.display()),
        )
    })?;
    if meta.file_type().is_symlink() {
        return Err(AppError::bad_request(
            "UNSUPPORTED_TYPE",
            format!("Cannot download a link: {}", path.display()),
        ));
    }
    if !meta.is_file() {
        return Err(AppError::bad_request(
            "NOT_A_FILE",
            format!("Path is not a file: {}", path.display()),
        ));
    }
    serve_single_file(&path).await
}

async fn download_archive(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PathQuery>,
) -> AppResult<Response> {
    let path = state
        .security
        .resolve_path_with_symlink(Some(&q.path), false)?;
    let meta = std::fs::symlink_metadata(&path).map_err(|_| {
        AppError::not_found("FILE_NOT_FOUND", "Path not found")
    })?;
    if meta.file_type().is_symlink() {
        return Err(AppError::bad_request(
            "UNSUPPORTED_TYPE",
            format!("Cannot download a link: {}", path.display()),
        ));
    }
    serve_zip_selection(&state, vec![path], "archive.zip").await
}

async fn download_selection_query(
    State(state): State<Arc<AppState>>,
    RawQuery(raw_query): RawQuery,
) -> AppResult<Response> {
    let mut raw_paths = Vec::new();
    if let Some(q) = raw_query {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            if k == "path" && !v.is_empty() {
                raw_paths.push(v.into_owned());
            }
        }
    }
    if raw_paths.is_empty() {
        return Err(AppError::bad_request("EMPTY_SELECTION", "No paths selected"));
    }
    let mut resolved = Vec::with_capacity(raw_paths.len());
    let mut saw_symlink = false;
    for raw in &raw_paths {
        let p = state.security.resolve_path_with_symlink(Some(raw), false)?;
        let meta = std::fs::symlink_metadata(&p).map_err(|_| {
            AppError::not_found("FILE_NOT_FOUND", format!("Path not found: {raw}"))
        })?;
        if meta.file_type().is_symlink() {
            saw_symlink = true;
            continue;
        }
        resolved.push((p, meta.is_file()));
    }
    if resolved.is_empty() {
        return if saw_symlink {
            Err(AppError::bad_request(
                "UNSUPPORTED_TYPE",
                "Cannot download symlinks",
            ))
        } else {
            Err(AppError::not_found("FILE_NOT_FOUND", "Selected paths not found"))
        };
    }
    if resolved.len() == 1 && resolved[0].1 {
        return serve_single_file(&resolved[0].0).await;
    }
    let paths = resolved.into_iter().map(|(p, _)| p).collect();
    serve_zip_selection(&state, paths, "chemssh-selection.zip").await
}

async fn download_selection(
    State(state): State<Arc<AppState>>,
    Json(req): Json<DownloadSelectionReq>,
) -> AppResult<Response> {
    if req.paths.is_empty() {
        return Err(AppError::bad_request("EMPTY_SELECTION", "No paths selected"));
    }
    let mut resolved = Vec::new();
    let mut saw_symlink = false;
    for raw in &req.paths {
        let p = state.security.resolve_path_with_symlink(Some(raw), false)?;
        if let Ok(meta) = std::fs::symlink_metadata(&p) {
            if meta.file_type().is_symlink() {
                saw_symlink = true;
                continue;
            }
            resolved.push(p);
        }
    }
    if resolved.is_empty() {
        return if saw_symlink {
            Err(AppError::bad_request(
                "UNSUPPORTED_TYPE",
                "Cannot download symlinks",
            ))
        } else {
            Err(AppError::not_found("FILE_NOT_FOUND", "Selected paths not found"))
        };
    }
    serve_zip_selection(&state, resolved, "chemssh-selection.zip").await
}

async fn tail(
    State(state): State<Arc<AppState>>,
    Query(q): Query<TailQuery>,
) -> AppResult<Json<Value>> {
    let resp = tail_file(&state.security, &state.settings, &q.path, q.lines)?;
    Ok(Json(serde_json::to_value(resp).unwrap_or(json!({}))))
}
