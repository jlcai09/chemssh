import { onBeforeUnmount } from 'vue'
import { readFileVersions } from '../api/files'
import { createPreviewMonitor, recordPreviewVersion, type TrackedPreview } from '../utils/previewFreshness'

const subscribe = createPreviewMonitor(readFileVersions)

export function usePreviewMonitor(source: () => TrackedPreview[]) {
  onBeforeUnmount(subscribe(source))
}

export async function resetPreviewVersion(target: TrackedPreview) {
  const path = target.path
  recordPreviewVersion(target, null)
  const versions = await readFileVersions([path]).catch(() => null)
  if (target.path === path && !target.fileVersion && versions?.[path]) recordPreviewVersion(target, versions[path])
}
