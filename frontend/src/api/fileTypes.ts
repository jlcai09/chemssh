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
  '.gen',
  '.db',
  '.lammps',
  '.dump',
  '.gjf',
  '.com',
  '.fdf',
  '.pwi',
  '.ftraj'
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

export function isStructurePreviewItem(item: Pick<FileItem, 'name' | 'preview_type'>) {
  return item.preview_type === 'structure' || isForcedStructureName(item.name)
}

export function isStructureBundleDirectory(item: Pick<FileItem, 'type' | 'preview_type'>) {
  return item.type === 'directory' && item.preview_type === 'structure'
}

export function isStructurePreviewPath(path: string, previewType?: PreviewType | null) {
  if (previewType === 'structure') return true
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
