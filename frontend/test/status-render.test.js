'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const S = require('../shared/status-render.js');

test('formats all meeting mode states', () => {
  const s = S.createInitialState();
  assert.deepEqual(S.formatMeeting(s), { text: 'OFF', dot: 'off' });

  S.applyStatus(s, { meeting: 'starting', bufferSec: 0, level: 0, opId: 0, op: 'idle' });
  assert.deepEqual(S.formatMeeting(s), { text: 'STARTING', dot: 'warn' });

  S.applyStatus(s, { meeting: 'buffering', bufferSec: 31.4, level: 0.4, opId: 0, op: 'idle' });
  assert.deepEqual(S.formatMeeting(s), { text: 'BUFFERING 31s', dot: 'ok' });

  S.applyStatus(s, { meeting: 'device_lost', bufferSec: 12, level: 0, opId: 0, op: 'idle' });
  assert.deepEqual(S.formatMeeting(s), { text: 'DEVICE LOST', dot: 'warn' });
});

test('formats all operation states and hides card when idle', () => {
  const s = S.createInitialState();
  assert.equal(S.shouldShowCard(s), false);

  assert.equal(S.formatOp('capturing').text, 'Capturing…');
  assert.equal(S.formatOp('transcribing').text, 'Transcribing…');
  assert.equal(S.formatOp('searching').text, 'Searching the web…');
  assert.equal(S.formatOp('thinking').text, 'Thinking…');
  assert.equal(S.formatOp('streaming').text, 'Answering…');
  assert.equal(S.formatOp('error').text, 'Error');
  assert.equal(S.formatOp('cancelled').text, 'Cancelled');
  assert.equal(S.formatOp('idle').text, '');

  S.applyStatus(s, { meeting: 'buffering', bufferSec: 5, level: 0.1, opId: 1, op: 'thinking' });
  assert.equal(S.shouldShowCard(s), true);
});

test('ignores stale opId across status, heard, delta, and done events', () => {
  const s = S.createInitialState();
  assert.equal(S.applyStatus(s, { meeting: 'buffering', opId: 5, op: 'streaming' }), true);
  assert.equal(S.applyAnswerDelta(s, { opId: 5, delta: 'NEW' }), true);

  assert.equal(S.applyStatus(s, { meeting: 'buffering', opId: 4, op: 'error', message: 'OLD' }), false);
  assert.equal(S.applyHeard(s, { opId: 4, text: 'OLD_HEARD' }), false);
  assert.equal(S.applyAnswerDelta(s, { opId: 4, delta: 'OLD' }), false);
  assert.equal(S.applyAnswerDone(s, { opId: 4, sources: ['old.com'], tags: ['old'] }), false);

  assert.equal(s.opId, 5);
  assert.equal(s.op, 'streaming');
  assert.equal(s.message, null);
  assert.equal(s.heard, '');
  assert.equal(s.answer, 'NEW');
  assert.deepEqual(s.sources, []);
});

test('toggles Heard expanded state', () => {
  const s = S.createInitialState();
  assert.equal(s.heardExpanded, false);
  assert.equal(S.toggleHeard(s), true);
  assert.equal(s.heardExpanded, true);
  assert.equal(S.toggleHeard(s), false);
});

test('clear wipes answer, heard, sources, tags, message, and meeting state on Panic', () => {
  const s = S.createInitialState();
  S.applyStatus(s, {
    meeting: 'buffering',
    bufferSec: 40,
    level: 0.8,
    opId: 3,
    op: 'streaming',
    message: 'err',
    lastLatencyMs: 1800,
    key: { slot: 2, total: 3, provider: 'groq', health: 'ok' },
  });
  S.applyHeard(s, { opId: 3, text: 'Question text' });
  S.applyAnswerDelta(s, { opId: 3, delta: '- Bullet one' });
  S.applyAnswerDone(s, { opId: 3, sources: ['example.com'], tags: ['from web'] });
  S.toggleHeard(s);

  assert.equal(S.formatStatusMeta(s), 'Key 2/3 · Groq · OK · 1.8s');
  assert.equal(S.shouldShowCard(s), true);

  const fake = S.createInitialState();
  fake.lastLatencyMs = 1200;
  assert.equal(S.formatStatusMeta(fake), 'Key -/- · Fake · OK · 1.2s');

  S.applyClear(s);
  assert.equal(s.meeting, 'off');
  assert.equal(s.bufferSec, 0);
  assert.equal(s.level, 0);
  assert.equal(s.opId, 0);
  assert.equal(s.op, 'idle');
  assert.equal(s.heard, '');
  assert.equal(s.heardExpanded, false);
  assert.equal(s.answer, '');
  assert.deepEqual(s.sources, []);
  assert.deepEqual(s.tags, []);
  assert.equal(s.message, null);
  assert.equal(s.lastLatencyMs, null);
  assert.equal(S.shouldShowCard(s), false);

  // Late in-flight events from opId 3 (before Panic) must still be dropped after clear.
  assert.equal(S.applyStatus(s, { meeting: 'buffering', opId: 3, op: 'streaming' }), false);
  assert.equal(S.applyHeard(s, { opId: 3, text: 'LATE' }), false);
  assert.equal(S.applyAnswerDelta(s, { opId: 3, delta: 'LATE' }), false);
  assert.equal(S.applyAnswerDone(s, { opId: 3, sources: ['bad.com'], tags: [] }), false);
  assert.equal(s.answer, '');

  // A brand-new operation after Panic (opId 4) is accepted normally.
  assert.equal(S.applyAnswerDelta(s, { opId: 4, delta: 'FRESH' }), true);
  assert.equal(s.answer, 'FRESH');
});
