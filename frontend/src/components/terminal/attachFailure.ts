export type AttachFailureAction = 'retry' | 'pause' | 'recover'

export function getAttachFailureAction(code: number, attempt: number, retryLimit: number): AttachFailureAction {
  if (code !== 1013) return 'recover'
  return attempt <= retryLimit ? 'retry' : 'pause'
}
