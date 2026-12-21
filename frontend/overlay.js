(function () {
  'use strict';

  var tauri = window.__TAURI__;
  var invoke = tauri.core.invoke;
  var listen = tauri.event.listen;
  var S = window.TallyStatus;

  var state = S.createInitialState();
  var debugDiag = false;

  function $(id) {
    return document.getElementById(id);
  }

  // ---- 1. Report interactive rectangles (visible elements only; pill is always included) ----
  var pending = false;
  function reportRects() {
    if (pending) return;
    pending = true;
    window.requestAnimationFrame(function () {
      pending = false;
      var els = document.querySelectorAll('[data-interactive]');
      var boxes = [];
      Array.prototype.forEach.call(els, function (el) {
        if (el.hidden) return;
        var rect = el.getBoundingClientRect();
        if (rect.width > 0 && rect.height > 0) {
          boxes.push(rect);
        }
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
  window.setInterval(reportRects, 2000);
  reportRects();

  // ---- 2. Buttons ----
  $('quit').addEventListener('click', function () {
    invoke('quit_app').catch(function () {});
  });

  $('heard-toggle').addEventListener('click', function () {
    S.toggleHeard(state);
    renderState();
  });

  // ---- 3. Render status & optional debug diagnostics ----
  function set(id, text, cls) {
    var el = $(id);
    if (!el) return;
    el.textContent = text;
    el.className = cls || '';
  }

  function yesNo(value, wantTrue) {
    return value === wantTrue ? 'ok' : 'bad';
  }

  function renderState() {
    var m = S.formatMeeting(state);
    $('pill-dot').className = 'dot ' + m.dot;
    $('meeting-label').textContent = m.text;
    $('level').style.width =
      Math.round(Math.max(0, Math.min(1, state.level)) * 100) + '%';

    var showCard = S.shouldShowCard(state);
    var card = $('card');
    var cardChanged = card.hidden === showCard;
    card.hidden = !showCard;

    var opInfo = S.formatOp(state.op);
    var opEl = $('op-label');
    opEl.textContent = opInfo.text;
    opEl.className = opInfo.cls;

    var msgEl = $('op-message');
    msgEl.hidden = !state.message;
    msgEl.textContent = state.message || '';

    var heardWrap = $('heard-wrap');
    heardWrap.hidden = !state.heard;
    $('heard-toggle').textContent = state.heardExpanded ? 'Heard \u25BE' : 'Heard \u25B8';
    var heardText = $('heard-text');
    heardText.hidden = !state.heardExpanded || !state.heard;
    heardText.textContent = state.heard;

    var answerEl = $('answer');
    answerEl.hidden = !state.answer;
    answerEl.innerHTML = '';
    if (state.answer) {
      state.answer
        .split(/\r?\n/)
        .map(function (line) { return line.trim(); })
        .filter(function (line) { return line.length > 0; })
        .forEach(function (line) {
          var p = document.createElement('p');
          p.className = 'answer-line';
          p.textContent = line;
          answerEl.appendChild(p);
        });
    }

    var tagsEl = $('tags');
    var tagParts = state.tags.concat(state.sources);
    tagsEl.hidden = tagParts.length === 0;
    tagsEl.textContent = tagParts.join(' · ');

    var metaText = S.formatStatusMeta(state);
    var metaEl = $('meta');
    metaEl.hidden = !metaText;
    metaEl.textContent = metaText;

    if (cardChanged) {
      reportRects();
    }
  }

  function renderDiag(d) {
    if (!debugDiag) return;
    var a = d.audio;
    var o = d.overlay;
    var h = d.hit;

    set('a-state', a.state, a.state === 'capturing' ? 'ok' : a.state === 'recovering' || a.state === 'starting' ? 'warn' : 'bad');
    set('a-device', a.device_name || '-');
    set('a-format', a.format ? a.format + ' -> 16k mono' : '-');
    set('a-buffer', a.buffer_seconds.toFixed(1) + ' s / ' + a.buffer_capacity_seconds.toFixed(0) + ' s');
    set('a-packets', a.packets + ' / ' + (a.silence_inserted_ms / 1000).toFixed(1) + ' s');
    set('a-since', (a.ms_since_data / 1000).toFixed(1) + ' s');
    set('a-changes', a.device_changes + ' / ' + a.recoveries, a.device_changes === a.recoveries ? '' : 'warn');
    set('a-error', a.last_error || 'none', a.last_error ? 'warn' : '');

    set('o-protected', o.protected ? 'yes (affinity ' + o.affinity + ')' : 'NO (affinity ' + o.affinity + ')', yesNo(o.protected, true));
    set('o-noactivate', o.no_activate ? 'yes' : 'NO', yesNo(o.no_activate, true));
    set('o-tool', o.tool_window ? 'yes' : 'NO', yesNo(o.tool_window, true));
    set('o-focused', o.focused ? 'YES (bad)' : 'no', yesNo(o.focused, false));
    var ex = ' (tr=' + (o.ex_transparent ? '1' : '0') + ' lay=' + (o.ex_layered ? '1' : '0') + ')';
    set('h-ignoring', (h.ignoring ? 'yes' : 'no') + ex);
    set('h-toggles', String(h.toggles));
    set('h-rects', h.rect_count + ' (gap: ' + (h.see_through_gap ? 'yes' : 'no') + ')', h.rect_count > 0 ? '' : 'bad');
    set('h-tick', h.avg_tick_ms.toFixed(2) + ' / ' + h.max_tick_ms.toFixed(2) + ' ms', h.running ? '' : 'bad');
    set('h-errors', h.errors + ' / ' + h.restarts, h.errors === 0 && h.restarts === 0 ? '' : 'warn');
    set('h-last', h.last_error || 'none', h.last_error ? 'warn' : '');
  }

  // ---- 4. Wire events & initial load ----
  listen('status', function (event) {
    if (S.applyStatus(state, event.payload)) {
      renderState();
    }
  });

  listen('level', function (event) {
    var p = event.payload;
    if (!p || state.meeting === 'off') return;
    state.meeting = p.meeting || state.meeting;
    if (typeof p.bufferSec === 'number') state.bufferSec = p.bufferSec;
    if (typeof p.level === 'number') state.level = p.level;
    var m = S.formatMeeting(state);
    $('pill-dot').className = 'dot ' + m.dot;
    $('meeting-label').textContent = m.text;
    $('level').style.width =
      Math.round(Math.max(0, Math.min(1, state.level)) * 100) + '%';
  });

  listen('heard', function (event) {
    if (S.applyHeard(state, event.payload)) {
      renderState();
    }
  });

  listen('answer_delta', function (event) {
    if (S.applyAnswerDelta(state, event.payload)) {
      renderState();
    }
  });

  listen('answer_done', function (event) {
    if (S.applyAnswerDone(state, event.payload)) {
      renderState();
    }
  });

  listen('clear', function () {
    S.applyClear(state);
    renderState();
  });

  listen('diag', function (event) {
    renderDiag(event.payload);
  });

  function applyDisplay(display) {
    if (!display) return;
    if (typeof display.fontSizePx === 'number') {
      document.documentElement.style.setProperty('--answer-font-size', display.fontSizePx + 'px');
    }
    if (typeof display.opacityPercent === 'number') {
      var a = Math.max(0.25, Math.min(1, display.opacityPercent / 100));
      document.documentElement.style.setProperty('--glass-opacity', String(a));
    }
    reportRects();
  }

  listen('display_changed', function (event) {
    applyDisplay(event.payload);
  });

  invoke('get_overlay_config')
    .then(function (cfg) {
      debugDiag = Boolean(cfg && cfg.debugDiag);
      $('diag-panel').hidden = !debugDiag;
      if (cfg && cfg.display) {
        applyDisplay(cfg.display);
      }
      if (cfg && cfg.status) {
        S.applyStatus(state, cfg.status);
      }
      renderState();
      reportRects();
    })
    .catch(function () {
      renderState();
      reportRects();
    });
})();
