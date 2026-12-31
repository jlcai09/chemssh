import assert from 'node:assert/strict'
import { test } from 'node:test'
import { findTerminalMatches, MAX_TERMINAL_SEARCH_MATCHES } from '../src/utils/terminalSearchMatches.ts'

const line = (text: string) => ({
  length: text.length,
  translateToString: () => text,
  getCell: (col: number) => ({ getChars: () => text[col], getWidth: () => 1 })
})

test('a dense regex scans in linear time and caps the collected results', () => {
  const rows = { length: 3000, getLine: () => line('x'.repeat(80)) }
  const result = findTerminalMatches(rows, '.', { regex: true })
  assert.equal(result.length, MAX_TERMINAL_SEARCH_MATCHES)
  assert.deepEqual(result[0], { row: 0, col: 0, length: 1 })
  assert.equal(result.at(-1)?.row, 249)
})

test('a new buffer scan finds new output and ignores zero-width regex matches', () => {
  const output = ['simulation running']
  const buffer = { get length() { return output.length }, getLine: (row: number) => line(output[row]) }
  assert.deepEqual(findTerminalMatches(buffer, 'SCF_COMPLETE'), [])
  output.push('SCF_COMPLETE')
  assert.deepEqual(findTerminalMatches(buffer, 'scf_complete'), [{ row: 1, col: 0, length: 12 }])
  assert.deepEqual(findTerminalMatches(buffer, '^', { regex: true }), [])
})

test('match spans use terminal-cell coordinates for wide and combined glyphs', () => {
  const cells = [{ text: '中', width: 2 }, { text: '', width: 0 }, { text: 'é', width: 1 }, { text: 'x', width: 1 }]
  const row = {
    length: cells.length,
    translateToString: () => '中éx',
    getCell: (col: number) => ({ getChars: () => cells[col].text, getWidth: () => cells[col].width })
  }
  const buffer = { length: 1, getLine: () => row }
  assert.deepEqual(findTerminalMatches(buffer, '中é'), [{ row: 0, col: 0, length: 3 }])
  assert.deepEqual(findTerminalMatches(buffer, 'x'), [{ row: 0, col: 3, length: 1 }])
})
