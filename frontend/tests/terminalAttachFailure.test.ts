import assert from 'node:assert/strict'
import { test } from 'node:test'
import { getAttachFailureAction } from '../src/components/terminal/attachFailure.ts'

test('1013 retry exhaustion pauses instead of deleting a live session', () => {
  assert.equal(getAttachFailureAction(1013, 1, 5), 'retry')
  assert.equal(getAttachFailureAction(1013, 5, 5), 'retry')
  assert.equal(getAttachFailureAction(1013, 6, 5), 'pause')
  assert.equal(getAttachFailureAction(1006, 1, 5), 'recover')
})
