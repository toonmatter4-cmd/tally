'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const H = require('../shared/hotkey-accel.js');

test('builds Ctrl+Alt+L from lowercase key', () => {
  const res = H.eventToAccelerator({ ctrlKey: true, altKey: true, shiftKey: false, metaKey: false, key: 'l' });
  assert.deepEqual(res, { ok: true, combo: 'Ctrl+Alt+L' });
});

test('handles punctuation like comma and Space', () => {
  assert.deepEqual(
    H.eventToAccelerator({ ctrlKey: true, altKey: true, key: ',' }),
    { ok: true, combo: 'Ctrl+Alt+,' }
  );
  assert.deepEqual(
    H.eventToAccelerator({ ctrlKey: true, shiftKey: true, key: ' ' }),
    { ok: true, combo: 'Ctrl+Shift+Space' }
  );
});

test('rejects missing modifier and bare modifier keys', () => {
  assert.equal(H.eventToAccelerator({ key: 'a' }).ok, false);
  assert.equal(H.eventToAccelerator({ ctrlKey: true, key: 'Control' }).ok, false);
});

test('keeps modifier order Ctrl+Alt+Shift+Win', () => {
  const res = H.eventToAccelerator({ ctrlKey: true, altKey: true, shiftKey: true, metaKey: true, key: 'F9' });
  assert.deepEqual(res, { ok: true, combo: 'Ctrl+Alt+Shift+Win+F9' });
});
