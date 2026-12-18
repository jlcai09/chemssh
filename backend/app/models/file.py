from __future__ import annotations

from typing import Literal, Optional

from pydantic import BaseModel, Field


FileKind = Literal["file", "directory"]
PreviewType = Literal["text", "structure", "image", "file", "directory"]


class FileItem(BaseModel):
    name: str
    path: str
    type: FileKind
    size: Optional[int] = None
    mtime: str
    extension: str = ""
    preview_type: PreviewType = "file"
    format: Optional[str] = None
    # Symlinks are listed with their raw target so the file manager can badge
    # them; a broken link keeps the type of the entry that could be listed.
    is_symlink: bool = False
    link_target: Optional[str] = None
    link_broken: bool = False


class DirectoryListing(BaseModel):
    path: str
    parent: Optional[str] = None
    items: list[FileItem]


class FileVersionsRequest(BaseModel):
    paths: list[str] = Field(min_length=1, max_length=128)


class FileVersion(BaseModel):
    mtime: str
    size: Optional[int] = None


class FileReadResponse(BaseModel):
    path: str
    name: str
    encoding: str
    content: str
    preview_type: PreviewType
    format: Optional[str] = None
    size: int


class WriteFileRequest(BaseModel):
    path: str
    content: str


class RenameRequest(BaseModel):
    old_path: str
    new_path: str


class MoveItemRequest(BaseModel):
    path: str
    target_name: Optional[str] = None
    overwrite: bool = False


class MoveRequest(BaseModel):
    paths: list[str] = []
    target_directory: str
    items: list[MoveItemRequest] = []


class CopyRequest(BaseModel):
    paths: list[str] = []
    target_directory: str
    items: list[MoveItemRequest] = []


class CreateDirectoryRequest(BaseModel):
    path: str
    name: str


class DownloadArchiveRequest(BaseModel):
    paths: list[str]


class FileOperationResponse(BaseModel):
    success: bool = True
    path: Optional[str] = None
    message: str


class TailResponse(BaseModel):
    path: str
    lines: int
    content: str
    truncated: bool = False


class ArchiveTools(BaseModel):
    """Which archive utilities exist on this host, and the formats they enable."""

    tar: bool = False
    zstd: bool = False
    gzip: bool = False
    xz: bool = False
    zip: bool = False
    unzip: bool = False
    seven_zip: bool = False
    formats: list[str] = []
    extract_suffixes: list[str] = []


class CompressRequest(BaseModel):
    paths: list[str] = []
    target_directory: str
    format: str


class ExtractRequest(BaseModel):
    path: str
    target_directory: Optional[str] = None
