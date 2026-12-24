'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const {
  createAutoScrollState,
  beginAnswer,
  onUserScrollUp,
  shouldAutoScroll,
  isScrollUpward
} = require('../shared/auto-scroll.js');

test('auto-scrolls during streaming when overflowing and not paused', () => {
  const s = createAutoScrollState();
  beginAnswer(s, 1);
  assert.equal(shouldAutoScroll(s, true), true);
  assert.equal(shouldAutoScroll(s, false), false);
});

test('pauses for the current answer when user scrolls upward and resumes on next answer', () => {
  const s = createAutoScrollState();
  beginAnswer(s, 1);
  assert.equal(shouldAutoScroll(s, true), true);

  onUserScrollUp(s);
  assert.equal(shouldAutoScroll(s, true), false);

  // Next answer resets pause state.
  beginAnswer(s, 2);
  assert.equal(shouldAutoScroll(s, true), true);
});

test('isScrollUpward detects upward movement with 1px tolerance', () => {
  assert.equal(isScrollUpward(200, 150), true);
  assert.equal(isScrollUpward(200, 199.5), false);
  assert.equal(isScrollUpward(200, 220), false);
  assert.equal(isScrollUpward(NaN, 10), false);
});
