export type ContextMenuPosition = {
  left: number
  top: number
  maxHeight: number
}

/** Keep a context menu inside the viewport using its measured dimensions. */
export function clampContextMenuPosition(
  anchorX: number,
  anchorY: number,
  menuWidth: number,
  menuHeight: number,
  viewportWidth: number,
  viewportHeight: number,
  gap = 8
): ContextMenuPosition {
  const maxLeft = Math.max(gap, viewportWidth - Math.min(menuWidth, viewportWidth - gap * 2) - gap)
  const left = Math.min(Math.max(gap, anchorX), maxLeft)
  const maxTop = Math.max(gap, viewportHeight - Math.min(menuHeight, viewportHeight - gap * 2) - gap)
  const top = Math.min(Math.max(gap, anchorY), maxTop)
  return {
    left,
    top,
    maxHeight: Math.max(0, viewportHeight - top - gap)
  }
}
