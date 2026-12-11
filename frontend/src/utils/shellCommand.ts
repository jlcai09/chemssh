export function buildCdCommand(path: string) {
  return `cd -- '${path.replace(/'/g, `'\\''`)}'\n`
}
