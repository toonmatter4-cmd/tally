'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { toPhysicalRects, scrollbarStripRect } = require('../shared/geometry.js');

const box = (left, top, width, height) => ({ left, top, width, height });

test('scales CSS pixels by the device pixel ratio', () => {
  assert.deepEqual(toPhysicalRects([box(10, 20, 100, 50)], 1.5), [{ x: 15, y: 30, w: 150, h: 75 }]);
});

test('missing or invalid dpr falls back to 1', () => {
  const expected = [{ x: 1, y: 2, w: 3, h: 4 }];
  assert.deepEqual(toPhysicalRects([box(1, 2, 3, 4)]), expected);
  assert.deepEqual(toPhysicalRects([box(1, 2, 3, 4)], 0), expected);
  assert.deepEqual(toPhysicalRects([box(1, 2, 3, 4)], NaN), expected);
});

test('drops empty and non-finite rectangles', () => {
  const out = toPhysicalRects([box(0, 0, 0, 10), box(0, 0, 10, 0), box(NaN, 0, 5, 5), box(0, 0, 5, 5)], 1);
  assert.deepEqual(out, [{ x: 0, y: 0, w: 5, h: 5 }]);
});

test('empty input gives an empty list', () => {
  assert.deepEqual(toPhysicalRects([], 2), []);
});

test('scrollbarStripRect returns narrow strip on right (default) or left only on overflow', () => {
  assert.deepEqual(scrollbarStripRect(box(8, 56, 404, 460), 800, 460, 12), {
    left: 400,
    top: 56,
    width: 12,
    height: 460
  });
  assert.deepEqual(scrollbarStripRect(box(8, 56, 404, 460), 800, 460, 12, 'left'), {
    left: 8,
    top: 56,
    width: 12,
    height: 460
  });
  assert.equal(scrollbarStripRect(box(8, 56, 404, 460), 460, 460, 12, 'left'), null);
  assert.equal(scrollbarStripRect(box(8, 56, 404, 460), 461, 460, 12), null);
  assert.equal(scrollbarStripRect(box(0, 0, 0, 0), 800, 460, 12), null);
});
