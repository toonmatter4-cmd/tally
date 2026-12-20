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

  var api = { toPhysicalRects: toPhysicalRects };
  if (typeof module !== 'undefined' && module.exports) {
    module.exports = api;
  } else {
    root.TallyGeometry = api;
  }
})(typeof window !== 'undefined' ? window : globalThis);
