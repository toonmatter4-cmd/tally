(function () {
  'use strict';

  var tauri = window.__TAURI__;
  var invoke = tauri.core.invoke;
  var listen = tauri.event.listen;

  function $(id) {
    return document.getElementById(id);
  }

  // ---- 1. Tell Rust where the interactive elements are -------------------------------------
  var pending = false;
  function reportRects() {
    if (pending) return;
    pending = true;
    window.requestAnimationFrame(function () {
      pending = false;
      var els = document.querySelectorAll('[data-interactive]');
      var boxes = Array.prototype.map.call(els, function (el) {
        return el.getBoundingClientRect();
      });
      var rects = window.TallyGeometry.toPhysicalRects(boxes, window.devicePixelRatio || 1);
      invoke('set_interactive_rects', { rects: rects }).catch(function () {});
    });
  }

  var observer = new ResizeObserver(reportRects);
  Array.prototype.forEach.call(document.querySelectorAll('[data-interactive]'), function (el) {
    observer.observe(el);
  });
  observer.observe(document.body);
  window.addEventListener('resize', reportRects);
  // Safety net: re-send every 2 s in case layout changed without a resize event.
  window.setInterval(reportRects, 2000);
  reportRects();

  $('quit').addEventListener('click', function () {
    invoke('quit_app').catch(function () {});
  });

  // ---- 2. Show the diagnostics sent by Rust ------------------------------------------------
  function set(id, text, cls) {
    var el = $(id);
    el.textContent = text;
    el.className = cls || '';
  }

  function yesNo(value, wantTrue) {
    return value === wantTrue ? 'ok' : 'bad';
  }

  function render(d) {
    var a = d.audio;
    var o = d.overlay;
    var h = d.hit;

    $('level').style.width = Math.round(Math.max(0, Math.min(1, a.level)) * 100) + '%';
    var dot = $('pill-dot');
    dot.className = 'dot ' + (a.state === 'capturing' ? 'ok' : a.state === 'starting' || a.state === 'recovering' ? 'warn' : 'bad');

    set('a-state', a.state, a.state === 'capturing' ? 'ok' : a.state === 'recovering' || a.state === 'starting' ? 'warn' : 'bad');
    set('a-device', a.device_name || '-');
    set('a-format', a.format ? a.format + ' -> 16000 Hz mono i16' : '-');
    set('a-buffer', a.buffer_seconds.toFixed(1) + ' s of ' + a.buffer_capacity_seconds.toFixed(0) + ' s');
    set('a-packets', a.packets + ' / ' + (a.silence_inserted_ms / 1000).toFixed(1) + ' s');
    set('a-since', (a.ms_since_data / 1000).toFixed(1) + ' s');
    set('a-changes', a.device_changes + ' / ' + a.recoveries, a.device_changes === a.recoveries ? '' : 'warn');
    set('a-error', a.last_error || 'none', a.last_error ? 'warn' : '');

    set('o-protected', o.protected ? 'yes (affinity ' + o.affinity + (o.affinity_forced ? ', forced' : '') + ')' : 'NO (affinity ' + o.affinity + ')', yesNo(o.protected, true));
    set('o-noactivate', o.no_activate ? 'yes' : 'NO', yesNo(o.no_activate, true));
    set('o-tool', o.tool_window ? 'yes' : 'NO', yesNo(o.tool_window, true));
    set('o-focused', o.focused ? 'YES (should be no)' : 'no', yesNo(o.focused, false));
    var ex = ' (tr=' + (o.ex_transparent ? '1' : '0') + ' lay=' + (o.ex_layered ? '1' : '0') + ')';
    set('h-ignoring', (h.ignoring ? 'yes' : 'no') + ex);
    set('h-toggles', String(h.toggles));
    set('h-rects', h.rect_count + ' (gap: ' + (h.see_through_gap ? 'yes' : 'no') + ')', h.rect_count > 0 ? '' : 'bad');
    set('h-tick', h.avg_tick_ms.toFixed(2) + ' / ' + h.max_tick_ms.toFixed(2) + ' ms', h.running ? '' : 'bad');
    set('h-errors', h.errors + ' / ' + h.restarts, h.errors === 0 && h.restarts === 0 ? '' : 'warn');
    set('h-last', h.last_error || 'none', h.last_error ? 'warn' : '');
  }

  listen('diag', function (event) {
    render(event.payload);
  });
})();
