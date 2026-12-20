(function () {
  'use strict';

  var tauri = window.__TAURI__;
  var invoke = tauri.core.invoke;
  var listen = tauri.event.listen;
  var H = window.TallyHotkeyAccel;

  function $(id) {
    return document.getElementById(id);
  }

  function showMsg(id, text, ok) {
    var el = $(id);
    if (!text) {
      el.hidden = true;
      el.textContent = '';
      return;
    }
    el.hidden = false;
    el.textContent = text;
    el.className = 'msg' + (ok ? ' ok' : '');
  }

  // ---- Tabs ----
  Array.prototype.forEach.call(document.querySelectorAll('.tab'), function (btn) {
    btn.addEventListener('click', function () {
      var target = btn.getAttribute('data-tab');
      Array.prototype.forEach.call(document.querySelectorAll('.tab'), function (b) {
        b.classList.toggle('active', b === btn);
      });
      Array.prototype.forEach.call(document.querySelectorAll('.panel'), function (p) {
        p.hidden = p.id !== 'tab-' + target;
      });
    });
  });

  $('close-btn').addEventListener('click', function () {
    invoke('hide_settings').catch(function () {});
  });

  // ---- Hotkeys tab ----
  function renderHotkeys(actions) {
    var list = $('hotkey-list');
    list.innerHTML = '';
    actions.forEach(function (item) {
      var row = document.createElement('div');
      row.className = 'hk-row';

      var label = document.createElement('span');
      label.textContent = item.label + ' ';
      var tip = document.createElement('span');
      tip.className = 'info';
      tip.setAttribute('data-tip', 'Default: ' + item.defaultCombo + '. Click the box and press a new combo.');
      tip.textContent = 'i';
      label.appendChild(tip);

      var box = document.createElement('input');
      box.type = 'text';
      box.readOnly = true;
      box.className = 'hk-box';
      box.value = item.combo;

      box.addEventListener('focus', function () {
        box.classList.add('recording');
        box.value = 'Press shortcut…';
      });
      box.addEventListener('blur', function () {
        box.classList.remove('recording');
        box.value = item.combo;
      });
      box.addEventListener('keydown', function (ev) {
        ev.preventDefault();
        ev.stopPropagation();
        if (ev.key === 'Escape') {
          box.blur();
          return;
        }
        var built = H.eventToAccelerator(ev);
        if (!built.ok) {
          showMsg('hotkey-msg', built.error, false);
          return;
        }
        invoke('rebind_hotkey', { actionId: item.id, combo: built.combo })
          .then(function (resp) {
            showMsg('hotkey-msg', item.label + ' set to ' + built.combo + '.', true);
            renderHotkeys(resp.actions);
            box.blur();
          })
          .catch(function (err) {
            showMsg('hotkey-msg', String(err), false);
            box.value = item.combo;
          });
      });

      var reset = document.createElement('button');
      reset.type = 'button';
      reset.className = 'secondary';
      reset.textContent = 'Reset';
      reset.addEventListener('click', function () {
        invoke('reset_hotkey', { actionId: item.id })
          .then(function (resp) {
            showMsg('hotkey-msg', item.label + ' reset to default.', true);
            renderHotkeys(resp.actions);
          })
          .catch(function (err) {
            showMsg('hotkey-msg', String(err), false);
          });
      });

      row.appendChild(label);
      row.appendChild(box);
      row.appendChild(reset);
      list.appendChild(row);
    });
    window.TallyTooltips.initTooltips(document);
  }

  $('reset-hotkeys').addEventListener('click', function () {
    invoke('reset_all_hotkeys')
      .then(function (resp) {
        showMsg('hotkey-msg', 'All hotkeys reset to defaults.', true);
        renderHotkeys(resp.actions);
      })
      .catch(function (err) {
        showMsg('hotkey-msg', String(err), false);
      });
  });

  // ---- Display tab ----
  function syncDisplayControls(display) {
    $('font-size').value = display.fontSizePx;
    $('font-size-val').textContent = display.fontSizePx;
    $('opacity').value = display.opacityPercent;
    $('opacity-val').textContent = display.opacityPercent;
    $('follow-cursor').checked = Boolean(display.followCursorScreen);
  }

  function pushDisplay() {
    var display = {
      fontSizePx: Number($('font-size').value),
      opacityPercent: Number($('opacity').value),
      followCursorScreen: Boolean($('follow-cursor').checked),
    };
    $('font-size-val').textContent = display.fontSizePx;
    $('opacity-val').textContent = display.opacityPercent;
    invoke('update_display_settings', { display: display })
      .then(function (saved) {
        syncDisplayControls(saved);
        showMsg('display-msg', 'Applied.', true);
      })
      .catch(function (err) {
        showMsg('display-msg', String(err), false);
      });
  }

  $('font-size').addEventListener('input', pushDisplay);
  $('opacity').addEventListener('input', pushDisplay);
  $('follow-cursor').addEventListener('change', pushDisplay);

  $('reset-position').addEventListener('click', function () {
    invoke('reset_overlay_position')
      .then(function () { showMsg('display-msg', 'Overlay moved back to top-right.', true); })
      .catch(function (err) { showMsg('display-msg', String(err), false); });
  });

  $('reset-display').addEventListener('click', function () {
    invoke('reset_display_settings')
      .then(function (saved) {
        syncDisplayControls(saved);
        showMsg('display-msg', 'Display settings reset.', true);
      })
      .catch(function (err) { showMsg('display-msg', String(err), false); });
  });

  // ---- Audio tab ----
  function syncAudioControls(audio) {
    $('buffer-secs').value = audio.bufferSecs;
    $('buffer-secs-val').textContent = audio.bufferSecs;
  }

  $('buffer-secs').addEventListener('input', function () {
    var val = Number($('buffer-secs').value);
    $('buffer-secs-val').textContent = val;
    invoke('update_audio_settings', { audio: { bufferSecs: val } })
      .then(function (saved) {
        syncAudioControls(saved);
        showMsg('audio-msg', 'Saved (applied in Phase 4).', true);
      })
      .catch(function (err) { showMsg('audio-msg', String(err), false); });
  });

  $('reset-audio').addEventListener('click', function () {
    invoke('reset_audio_settings')
      .then(function (saved) {
        syncAudioControls(saved);
        showMsg('audio-msg', 'Audio settings reset.', true);
      })
      .catch(function (err) { showMsg('audio-msg', String(err), false); });
  });

  listen('level', function (event) {
    var p = event.payload;
    if (!p) return;
    $('audio-level').style.width =
      Math.round(Math.max(0, Math.min(1, p.level || 0)) * 100) + '%';
    $('audio-state-note').textContent =
      p.meeting === 'buffering'
        ? 'Meeting mode is ON (' + Math.round(p.bufferSec || 0) + 's buffered).'
        : 'Meeting mode is ' + p.meeting + '.';
  });

  listen('status', function (event) {
    var p = event.payload;
    if (!p) return;
    if (p.meeting === 'off') {
      $('audio-level').style.width = '0%';
      $('audio-state-note').textContent = 'Turn on Meeting mode (Ctrl+Alt+M) to see live playback levels.';
    }
  });

  // ---- Logs tab ----
  var logFilter = 'ALL';
  var logEntries = [];

  function formatLogEntry(e) {
    var base = e.ts + ' ' + e.level + ' ' + e.target + ': ' + e.message;
    return e.fields ? base + ' [' + e.fields + ']' : base;
  }

  function renderLogs() {
    var list = $('log-list');
    list.textContent = logEntries.map(formatLogEntry).join('\n');
    list.scrollTop = list.scrollHeight;
  }

  function fetchLogs() {
    invoke('get_logs', { level: logFilter })
      .then(function (entries) {
        logEntries = Array.isArray(entries) ? entries : [];
        renderLogs();
      })
      .catch(function (err) {
        showMsg('logs-msg', String(err), false);
      });
  }

  function matchesFilter(filter, entryLevel) {
    if (filter === 'ALL') return true;
    if (filter === 'ERROR') return entryLevel === 'ERROR';
    if (filter === 'WARN') return entryLevel === 'WARN' || entryLevel === 'ERROR';
    if (filter === 'INFO') return entryLevel === 'INFO' || entryLevel === 'WARN' || entryLevel === 'ERROR';
    return true;
  }

  Array.prototype.forEach.call(document.querySelectorAll('.log-filters button'), function (btn) {
    btn.addEventListener('click', function () {
      logFilter = btn.getAttribute('data-level') || 'ALL';
      Array.prototype.forEach.call(document.querySelectorAll('.log-filters button'), function (b) {
        b.classList.toggle('active-filter', b === btn);
      });
      fetchLogs();
    });
  });

  $('logs-copy').addEventListener('click', function () {
    var text = logEntries.map(formatLogEntry).join('\n');
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text)
        .then(function () { showMsg('logs-msg', 'Copied ' + logEntries.length + ' lines.', true); })
        .catch(function () { showMsg('logs-msg', 'Copy failed.', false); });
    } else {
      showMsg('logs-msg', 'Clipboard unavailable.', false);
    }
  });

  $('logs-clear').addEventListener('click', function () {
    invoke('clear_logs')
      .then(function () {
        logEntries = [];
        renderLogs();
        showMsg('logs-msg', 'Logs cleared.', true);
      })
      .catch(function (err) { showMsg('logs-msg', String(err), false); });
  });

  listen('log_entry', function (event) {
    var e = event.payload;
    if (!e || !matchesFilter(logFilter, e.level)) return;
    logEntries.push(e);
    if (logEntries.length > 2000) logEntries.shift();
    renderLogs();
  });

  // ---- Load initial state ----
  function loadAll() {
    invoke('get_settings')
      .then(function (resp) {
        renderHotkeys(resp.actions);
        syncDisplayControls(resp.settings.display);
        syncAudioControls(resp.settings.audio);
        $('about-version').textContent = resp.version;
        $('about-affinity').textContent = resp.protectionAffinity === 17
          ? 'yes (affinity 17)'
          : 'affinity ' + resp.protectionAffinity;
        $('about-limitation').textContent = resp.limitation;
        $('logs-limitation').textContent = resp.limitation;
        window.TallyTooltips.initTooltips(document);
        fetchLogs();
      })
      .catch(function (err) {
        showMsg('hotkey-msg', String(err), false);
      });
  }

  loadAll();
})();
