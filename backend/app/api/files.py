from __future__ import annotations

from typing import Optional

from fastapi import APIRouter, Depends, File, Form, Query, UploadFile
from fastapi.responses import FileResponse, Response
from starlette.background import BackgroundTask

from backend.app.dependencies import get_file_service
from backend.app.core.errors import AppError
from backend.app.models.file import (
    ArchiveTools,
    CompressRequest,
    CopyRequest,
    CreateDirectoryRequest,
    DirectoryListing,
    DownloadArchiveRequest,
    ExtractRequest,
    FileOperationResponse,
    FileReadResponse,
    FileVersion,
    FileVersionsRequest,
    MoveRequest,
    RenameRequest,
    TailResponse,
    WriteFileRequest,
)
from backend.app.services.file_service import FileService


router = APIRouter(prefix="/files", tags=["files"])


@router.get("/list", response_model=DirectoryListing)
def list_files(
    path: Optional[str] = Query(default=None),
    service: FileService = Depends(get_file_service),
) -> DirectoryListing:
    return service.list_dir(path)


@router.post("/versions")
def file_versions(
    payload: FileVersionsRequest,
    service: FileService = Depends(get_file_service),
) -> dict[str, FileVersion | None]:
    return service.file_versions(payload.paths)


@router.get("/read", response_model=FileReadResponse)
def read_file(
    path: str,
    force: bool = Query(default=False),
    service: FileService = Depends(get_file_service),
) -> FileReadResponse:
    return service.read_file(path, force=force)


@router.get("/image", response_class=Response)
def read_image(
    path: str,
    force: bool = Query(default=False),
    service: FileService = Depends(get_file_service),
) -> Response:
    data, media_type = service.read_image(path, force=force)
    return Response(data, media_type=media_type, headers={
        "Cache-Control": "no-store",
        "Content-Disposition": "attachment",
        "Content-Security-Policy": "sandbox; default-src 'none'",
        "X-Content-Type-Options": "nosniff",
    })


@router.post("/write", response_model=FileOperationResponse)
def write_file(
    payload: WriteFileRequest,
    service: FileService = Depends(get_file_service),
) -> FileOperationResponse:
    return service.write_file(payload.path, payload.content)


@router.delete("/delete", response_model=FileOperationResponse)
def delete_file(path: str, service: FileService = Depends(get_file_service)) -> FileOperationResponse:
    return service.delete_path(path)


@router.post("/rename", response_model=FileOperationResponse)
def rename_file(
    payload: RenameRequest,
    service: FileService = Depends(get_file_service),
) -> FileOperationResponse:
    return service.rename_path(payload.old_path, payload.new_path)


@router.post("/move", response_model=FileOperationResponse)
def move_files(
    payload: MoveRequest,
    service: FileService = Depends(get_file_service),
) -> FileOperationResponse:
    return service.move_paths(payload.paths, payload.target_directory, items=payload.items)


@router.post("/copy", response_model=FileOperationResponse)
def copy_files(
    payload: CopyRequest,
    service: FileService = Depends(get_file_service),
) -> FileOperationResponse:
    return service.copy_paths(payload.paths, payload.target_directory, items=payload.items)


@router.get("/archive-tools", response_model=ArchiveTools)
def archive_tools(service: FileService = Depends(get_file_service)) -> ArchiveTools:
    return service.archive_tools()


@router.post("/compress", response_model=FileOperationResponse)
def compress_paths(
    payload: CompressRequest,
    service: FileService = Depends(get_file_service),
) -> FileOperationResponse:
    return service.compress_paths(payload.paths, payload.target_directory, payload.format)


@router.post("/extract", response_model=FileOperationResponse)
def extract_archive(
    payload: ExtractRequest,
    service: FileService = Depends(get_file_service),
) -> FileOperationResponse:
    return service.extract_archive(payload.path, payload.target_directory)


@router.post("/mkdir", response_model=FileOperationResponse)
def create_directory(
    payload: CreateDirectoryRequest,
    service: FileService = Depends(get_file_service),
) -> FileOperationResponse:
    return service.make_directory(payload.path, payload.name)


@router.post("/upload", response_model=FileOperationResponse)
async def upload_file(
    path: str = Form(...),
    relative_path: Optional[str] = Form(default=None),
    file: UploadFile = File(...),
    service: FileService = Depends(get_file_service),
) -> FileOperationResponse:
    return await service.save_upload(path, file, relative_path)


@router.get("/download")
def download_file(path: str, service: FileService = Depends(get_file_service)) -> FileResponse:
    target = service.resolve_download(path)
    return FileResponse(target, filename=target.name)


def _archive_download_filename(raw_paths: list[str], service: FileService) -> str:
    if len(raw_paths) == 1:
        try:
            resolved = service.security.resolve_path(raw_paths[0], follow_final_symlink=False)
            name = resolved.name.strip()
            if name:
                return name if name.lower().endswith(".zip") else f"{name}.zip"
        except AppError:
            pass
    return "chemssh-selection.zip"


@router.post("/download-archive")
def download_archive(
    payload: DownloadArchiveRequest,
    service: FileService = Depends(get_file_service),
) -> FileResponse:
    archive = service.create_download_archive(payload.paths)
    filename = _archive_download_filename(payload.paths, service)
    return FileResponse(
        archive,
        media_type="application/zip",
        filename=filename,
        background=BackgroundTask(lambda: archive.unlink(missing_ok=True)),
    )


@router.get("/download-selection")
def download_selection(
    path: list[str] = Query(...),
    service: FileService = Depends(get_file_service),
) -> FileResponse:
    if len(path) == 1:
        try:
            target = service.resolve_download(path[0])
            return FileResponse(target, filename=target.name)
        except AppError as exc:
            if exc.code != "NOT_A_FILE":
                raise

    archive = service.create_download_archive(path)
    filename = _archive_download_filename(path, service)
    return FileResponse(
        archive,
        media_type="application/zip",
        filename=filename,
        background=BackgroundTask(lambda: archive.unlink(missing_ok=True)),
    )


@router.get("/tail", response_model=TailResponse)
def tail_file(
    path: str,
    lines: Optional[int] = Query(default=None, ge=1),
    service: FileService = Depends(get_file_service),
) -> TailResponse:
    return service.tail_file(path, lines)
