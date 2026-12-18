import type { FileItem, PreviewType } from './files'

const STRUCTURE_FALLBACK_EXTENSIONS = new Set([
  '.xyz',
  '.pdb',
  '.mol',
  '.sdf',
  '.cif',
  '.traj',
  '.extxyz',
  '.vasp',
  '.xsf',
  '.xsd',
  '.xtd',
  '.arc',
  '.cube',
  '.cub',
  '.gen',
  '.db',
  '.lammps',
  '.dump',
  '.gjf',
  '.com',
  '.pwi',
  '.ftraj'
])
const IMAGE_FALLBACK_EXTENSIONS = new Set([
  '.png', '.apng', '.jpg', '.jpeg', '.jfif', '.gif', '.webp', '.avif', '.bmp', '.ico', '.svg', '.tif', '.tiff'
])

const STRUCTURE_FALLBACK_NAMES = new Set(['vasp.xml', 'vasprun.xml'])
const VASP_STRUCTURE_NAME_TOKENS = ['POSCAR', 'CONTCAR', 'XDATCAR', 'OUTCAR']
const BINARY_STRUCTURE_EXTENSIONS = new Set([
  '.traj',
  '.ftraj',
  '.db',
  '.sqlite',
  '.sqlite3',
  '.dcd',
  '.xtc',
  '.trr',
  '.h5',
  '.hdf5',
  '.nc',
  '.netcdf',
  '.npy',
  '.npz'
])
const BINARY_STRUCTURE_FORMATS = new Set(['traj', 'flashtraj', 'db', 'sqlite', 'dcd', 'xtc', 'trr', 'h5', 'hdf5'])

export function pathBaseName(path: string) {
  return path.split(/[\\/]/).pop() ?? path
}

export function extensionFromName(name: string) {
  const index = name.lastIndexOf('.')
  return index >= 0 ? name.slice(index).toLowerCase() : ''
}

export function isForcedStructureName(name: string) {
  const upper = name.toUpperCase()
  return VASP_STRUCTURE_NAME_TOKENS.some(token => upper.includes(token))
}

export type ScientificPreviewKind = 'frequencies' | 'volume'

export function scientificPreviewKind(path: string, previewType?: PreviewType | null, format?: string | null): ScientificPreviewKind | null {
  if (!path || isImagePreviewPath(path, previewType)) return null
  if (format && ['cube', 'vasp-density', 'vasp-elf', 'vasp-potential'].includes(format)) return 'volume'
  const name = pathBaseName(path).toUpperCase()
  if (name.includes('OUTCAR')) return 'frequencies'
  if (previewType === 'text') return null
  return /\.CUBE?$|^CHG(?:\.|$)|CHGCAR|CHG[_-]?DIFF|DIFFCHG|PARCHG|AECCAR|ELFCAR|LOCPOT/.test(name) ? 'volume' : null
}

export function isStructurePreviewItem(item: Pick<FileItem, 'name' | 'preview_type'>) {
  return item.preview_type === 'structure' || (!isImagePreviewItem(item) && isForcedStructureName(item.name))
}

export function isStructureBundleDirectory(item: Pick<FileItem, 'type' | 'preview_type'>) {
  return item.type === 'directory' && item.preview_type === 'structure'
}

export function isStructurePreviewPath(path: string, previewType?: PreviewType | null) {
  if (previewType === 'structure') return true
  if (isImagePreviewPath(path, previewType)) return false
  const name = pathBaseName(path).toLowerCase()
  return (
    isForcedStructureName(name) ||
    STRUCTURE_FALLBACK_NAMES.has(name) ||
    STRUCTURE_FALLBACK_EXTENSIONS.has(extensionFromName(name))
  )
}

export function isBinaryStructureFile(path: string, format?: string | null) {
  if (format && BINARY_STRUCTURE_FORMATS.has(format.toLowerCase())) return true
  return BINARY_STRUCTURE_EXTENSIONS.has(extensionFromName(pathBaseName(path)))
}

export function isImagePreviewItem(item: Pick<FileItem, 'name' | 'preview_type'>) {
  return item.preview_type === 'image' || IMAGE_FALLBACK_EXTENSIONS.has(extensionFromName(item.name))
}

export function isImagePreviewPath(path: string, previewType?: PreviewType | null) {
  return previewType === 'image' || IMAGE_FALLBACK_EXTENSIONS.has(extensionFromName(pathBaseName(path)))
}

export function isTailCandidate(item: Pick<FileItem, 'type' | 'name' | 'preview_type'>) {
  return item.type === 'file' && !isImagePreviewItem(item)
}
