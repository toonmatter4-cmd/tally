// Pure helper turning a browser KeyboardEvent-like object into a hotkey accelerator string
// (e.g. "Ctrl+Alt+L", "Ctrl+Alt+,"). Kept DOM-free for `node --test`.
(function (root) {
  'use strict';

  var MODIFIER_KEYS = {
    Control: true,
    Alt: true,
    Shift: true,
    Meta: true,
  };

  function normalizeKey(key) {
    if (!key) return '';
    if (key === ' ') return 'Space';
    if (key.length === 1) {
      return /[a-z]/.test(key) ? key.toUpperCase() : key;
    }
    return key;
  }

  function eventToAccelerator(ev) {
    if (!ev) return { ok: false, error: 'Press a key combination.' };
    if (MODIFIER_KEYS[ev.key]) {
      return { ok: false, error: 'Hold a modifier and press another key.' };
    }
    var mods = [];
    if (ev.ctrlKey) mods.push('Ctrl');
    if (ev.altKey) mods.push('Alt');
    if (ev.shiftKey) mods.push('Shift');
    if (ev.metaKey) mods.push('Win');
    if (mods.length === 0) {
      return { ok: false, error: 'Include at least one modifier (Ctrl, Alt, Shift, or Win).' };
    }
    var key = normalizeKey(ev.key);
    if (!key) {
      return { ok: false, error: 'Press a valid key.' };
    }
    return { ok: true, combo: mods.concat([key]).join('+') };
  }

  var api = { eventToAccelerator: eventToAccelerator };
  if (typeof module !== 'undefined' && module.exports) {
    module.exports = api;
  } else {
    root.TallyHotkeyAccel = api;
  }
})(typeof window !== 'undefined' ? window : globalThis);
