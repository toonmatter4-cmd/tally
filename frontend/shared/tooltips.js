// Tiny helper attaching plain-English (i) tooltip attributes to elements with data-tip.
(function (root) {
  'use strict';

  function initTooltips(doc) {
    var d = doc || document;
    var els = d.querySelectorAll('[data-tip]');
    Array.prototype.forEach.call(els, function (el) {
      var tip = el.getAttribute('data-tip') || '';
      if (!tip) return;
      el.setAttribute('title', tip);
      el.setAttribute('aria-label', tip);
    });
  }

  var api = { initTooltips: initTooltips };
  if (typeof module !== 'undefined' && module.exports) {
    module.exports = api;
  } else {
    root.TallyTooltips = api;
  }
})(typeof window !== 'undefined' ? window : globalThis);
