// Converts DOM rectangles (CSS pixels) to the physical-pixel rectangles that the Rust click-through
// loop expects. Kept free of DOM and Tauri calls so it can be tested with `node --test`.
(function (root) {
  'use strict';

  function toPhysicalRects(domRects, dpr) {
    var scale = Number.isFinite(dpr) && dpr > 0 ? dpr : 1;
    var out = [];
    for (var i = 0; i < domRects.length; i++) {
      var r = domRects[i];
      var x = r.left * scale;
      var y = r.top * scale;
      var w = r.width * scale;
      var h = r.height * scale;
      if (Number.isFinite(x) && Number.isFinite(y) && Number.isFinite(w) && Number.isFinite(h) && w > 0 && h > 0) {
        out.push({ x: x, y: y, w: w, h: h });
      }
    }
    return out;
  }

  function scrollbarStripRect(cardRect, scrollHeight, clientHeight, widthPx, side) {
    if (!cardRect || !Number.isFinite(scrollHeight) || !Number.isFinite(clientHeight)) {
      return null;
    }
    if (cardRect.width <= 0 || cardRect.height <= 0 || scrollHeight <= clientHeight + 1) {
      return null;
    }
    var w = Number.isFinite(widthPx) && widthPx > 0 ? Math.min(widthPx, cardRect.width) : 12;
    var left = side === 'left' ? cardRect.left : cardRect.left + cardRect.width - w;
    return {
      left: left,
      top: cardRect.top,
      width: w,
      height: cardRect.height
    };
  }

  var api = {
    toPhysicalRects: toPhysicalRects,
    scrollbarStripRect: scrollbarStripRect
  };
  if (typeof module !== 'undefined' && module.exports) {
    module.exports = api;
  } else {
    root.TallyGeometry = api;
  }
})(typeof window !== 'undefined' ? window : globalThis);
