import { withLauncherAuthScope } from './apiBase'
import { clearCache } from './requestCache'
import { reportBackendUnreachable } from './backendHealth'
import { t } from '../i18n'
import {
  API_BASE,
  ApiError,
  BACKEND_OFFLINE_CODE,
  authHeaders,
  cachedGet,
  isAuthRequiredError,
  promptForAuthToken,
  request,
  requestBlob
} from './http'

export type FileKind = 'file' | 'directory'
export type PreviewType = 'text' | 'structure' | 'image' | 'file' | 'directory'

export interface FileItem {
  name: string
  path: string
  type: FileKind
  size: number | null
  mtime: string
  extension: string
  preview_type: PreviewType
  format?: string | null
  is_symlink?: boolean
  link_target?: string | null
  link_broken?: boolean
}

export interface DirectoryListing {
  path: string
  parent?: string | null
  items: FileItem[]
}

export interface FileReadResponse {
  path: string
  name: string
  encoding: string
  content: string
  preview_type: PreviewType
  format?: string | null
  size: number
}

export interface FileOperationResponse {
  success: boolean
  path?: string | null
  message: string
}

export interface MovePathEntry {
  path: string
  targetName?: string
  overwrite?: boolean
}

export interface UploadProgress {
  loaded: number
  total: number
  lengthComputable: boolean
}

export interface TailResponse {
  path: string
  lines: number
  content: string
  truncated: boolean
}

export interface ListFilesOptions {
  refresh?: boolean
}

const FILE_LIST_CACHE_TTL_MS = 1000

function fileListPath(path?: string) {
  const query = path ? `?path=${encodeURIComponent(path)}` : ''
  return `/api/files/list${query}`
}

function clearRequestCacheAfter<T>(promise: Promise<T>): Promise<T> {
  return promise.then(result => {
    clearCache()
    return result
  })
}

export function listFiles(path?: string, options: ListFilesOptions = {}) {
  const requestPath = fileListPath(path)
  if (options.refresh) {
    clearCache(`GET:${requestPath}`)
    return request<DirectoryListing>(requestPath, { method: 'GET', cache: 'no-store' })
  }
  return cachedGet<DirectoryListing>(requestPath, FILE_LIST_CACHE_TTL_MS)
}

export type FileVersion = Pick<FileItem, 'mtime' | 'size'>

export function readFileVersions(paths: string[]) {
  return request<Record<string, FileVersion | null>>('/api/files/versions', {
    method: 'POST',
    body: JSON.stringify({ paths })
  })
}

export function readFile(path: string, force = false) {
  const query = new URLSearchParams({ path })
  if (force) query.set('force', 'true')
  return request<FileReadResponse>(`/api/files/read?${query.toString()}`, { cache: 'no-store' })
}

export function readImage(path: string, force = false) {
  const query = new URLSearchParams({ path })
  if (force) query.set('force', 'true')
  return requestBlob(`/api/files/image?${query.toString()}`, { cache: 'no-store' })
}

export function writeFile(path: string, content: string, options: { createNew?: boolean; encoding?: string } = {}) {
  return clearRequestCacheAfter(request<FileOperationResponse>('/api/files/write', {
    method: 'POST',
    body: JSON.stringify({ path, content, create_new: options.createNew || undefined, encoding: options.encoding })
  }))
}

export function deletePath(path: string) {
  return clearRequestCacheAfter(request<FileOperationResponse>(`/api/files/delete?path=${encodeURIComponent(path)}`, {
    method: 'DELETE'
  }))
}

export function renamePath(oldPath: string, newPath: string) {
  return clearRequestCacheAfter(request<FileOperationResponse>('/api/files/rename', {
    method: 'POST',
    body: JSON.stringify({ old_path: oldPath, new_path: newPath })
  }))
}

export function movePaths(paths: string[], targetDirectory: string, entries?: MovePathEntry[]) {
  return clearRequestCacheAfter(request<FileOperationResponse>('/api/files/move', {
    method: 'POST',
    body: JSON.stringify({ paths, target_directory: targetDirectory, items: entries?.map(entry => ({
      path: entry.path,
      target_name: entry.targetName,
      overwrite: entry.overwrite
    })) ?? [] })
  }))
}

export function copyPaths(paths: string[], targetDirectory: string, entries?: MovePathEntry[]) {
  return clearRequestCacheAfter(request<FileOperationResponse>('/api/files/copy', {
    method: 'POST',
    body: JSON.stringify({ paths, target_directory: targetDirectory, items: entries?.map(entry => ({
      path: entry.path,
      target_name: entry.targetName,
      overwrite: entry.overwrite
    })) ?? [] })
  }))
}

export function makeDirectory(path: string, name: string) {
  return clearRequestCacheAfter(request<FileOperationResponse>('/api/files/mkdir', {
    method: 'POST',
    body: JSON.stringify({ path, name })
  }))
}

export interface UploadFileOptions {
  relativePath?: string
  /** Only set for a user-confirmed replacement of this exact target. */
  overwrite?: boolean
  onProgress?: (progress: UploadProgress) => void
}

export function uploadFile(
  path: string,
  file: File,
  optionsOrProgress?: UploadFileOptions | ((progress: UploadProgress) => void)
) {
  const options = typeof optionsOrProgress === 'function'
    ? { onProgress: optionsOrProgress }
    : (optionsOrProgress ?? {})
  const form = new FormData()
  form.set('path', path)
  if (options.relativePath) form.set('relative_path', options.relativePath)
  form.set('overwrite', options.overwrite === true ? 'true' : 'false')
  form.set('file', file)

  if (!options.onProgress) {
    return clearRequestCacheAfter(request<FileOperationResponse>('/api/files/upload', {
      method: 'POST',
      body: form
    }))
  }

  async function uploadWithProgress(): Promise<FileOperationResponse> {
    for (;;) {
      try {
        return await uploadWithProgressOnce()
      } catch (error) {
        if (!isAuthRequiredError(error)) throw error
        await promptForAuthToken()
      }
    }
  }

  function uploadWithProgressOnce() {
    return new Promise<FileOperationResponse>((resolve, reject) => {
      const xhr = new XMLHttpRequest()
      xhr.open('POST', withLauncherAuthScope(`${API_BASE}/api/files/upload`))
      xhr.withCredentials = true
      const headers = authHeaders()
      headers.forEach((value, key) => xhr.setRequestHeader(key, value))
      xhr.upload.onprogress = event => {
        options.onProgress?.({
          loaded: event.loaded,
          total: event.lengthComputable ? event.total : file.size,
          lengthComputable: event.lengthComputable
        })
      }
      xhr.onload = () => {
        let data: unknown = null
        if (xhr.responseText) {
          try {
            data = JSON.parse(xhr.responseText) as unknown
          } catch {
            data = null
          }
        }
        if (xhr.status >= 200 && xhr.status < 300) {
          clearCache()
          resolve(data as FileOperationResponse)
          return
        }
        const error = data && typeof data === 'object' ? (data as { error?: { code?: string; message?: string } }).error : null
        reject(new ApiError(error?.code ?? 'HTTP_ERROR', error?.message ?? xhr.statusText, xhr.status))
      }
      xhr.onerror = () => {
        reportBackendUnreachable()
        reject(new ApiError(BACKEND_OFFLINE_CODE, t('service.stoppedMessage')))
      }
      xhr.onabort = () => reject(new ApiError('UPLOAD_ABORTED', 'Upload aborted'))
      xhr.send(form)
    })
  }

  return uploadWithProgress()
}

export function tailFile(path: string, lines?: number) {
  const query = new URLSearchParams({ path })
  if (lines !== undefined) query.set('lines', String(lines))
  return request<TailResponse>(`/api/files/tail?${query.toString()}`)
}

export function downloadArchive(paths: string[]) {
  return requestBlob('/api/files/download-archive', {
    method: 'POST',
    body: JSON.stringify({ paths })
  })
}

export type ArchiveFormat = 'tar.zst' | 'tar.gz' | 'tar.xz' | 'tar' | 'zip' | '7z'
export interface ArchiveTools {
  tar: boolean
  zstd: boolean
  gzip: boolean
  xz: boolean
  zip: boolean
  unzip: boolean
  seven_zip: boolean
  formats: ArchiveFormat[]
  extract_suffixes: string[]
}

export function getArchiveTools() {
  return request<ArchiveTools>('/api/files/archive-tools')
}

/** True when the server can safely extract this archive suffix. */
export function canExtractName(name: string, tools: ArchiveTools | null) {
  const lower = name.toLowerCase()
  return tools?.extract_suffixes?.some(suffix => lower.length > suffix.length && lower.endsWith(suffix)) ?? false
}

export function compressPaths(paths: string[], targetDirectory: string, format: ArchiveFormat) {
  return clearRequestCacheAfter(request<FileOperationResponse>('/api/files/compress', {
    method: 'POST',
    body: JSON.stringify({ paths, target_directory: targetDirectory, format })
  }))
}

export function extractArchive(path: string, targetDirectory: string) {
  return clearRequestCacheAfter(request<FileOperationResponse>('/api/files/extract', {
    method: 'POST',
    body: JSON.stringify({ path, target_directory: targetDirectory })
  }))
}
