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

  // ---- Keys tab ----
  var lastSlotMsgs = {};

  function makeInfoTip(text) {
    var tip = document.createElement('span');
    tip.className = 'info';
    tip.setAttribute('data-tip', text);
    tip.textContent = 'i';
    return tip;
  }

  function renderKeySlots(slots, storeError) {
    var errEl = $('keystore-error');
    if (storeError) {
      errEl.hidden = false;
      errEl.textContent = storeError;
    } else {
      errEl.hidden = true;
      errEl.textContent = '';
    }

    var list = $('key-slots-list');
    list.innerHTML = '';
    (slots || []).forEach(function (s) {
      var card = document.createElement('div');
      card.className = 'key-slot-card';

      var head = document.createElement('div');
      head.className = 'key-slot-head';

      var title = document.createElement('div');
      title.className = 'key-slot-title';
      title.textContent = 'Slot ' + s.slot;

      var stateBadge = document.createElement('span');
      stateBadge.className = 'badge' + (s.hasKey && !s.keyMismatch ? ' set' : s.keyMismatch ? ' re-enter' : '');
      stateBadge.textContent = s.keyMismatch
        ? s.keyState
        : s.hasKey
          ? 'set · ' + s.maskedTail
          : 'not set';
      title.appendChild(stateBadge);

      var healthBadge = document.createElement('span');
      healthBadge.className = 'badge ' + s.health;
      healthBadge.textContent = s.health;
      title.appendChild(healthBadge);

      var enabledLabel = document.createElement('label');
      enabledLabel.className = 'key-slot-meta-label';
      var enabledBox = document.createElement('input');
      enabledBox.type = 'checkbox';
      enabledBox.checked = Boolean(s.enabled);
      enabledLabel.appendChild(enabledBox);
      enabledLabel.appendChild(document.createTextNode('Enabled '));
      enabledLabel.appendChild(makeInfoTip('Turn off to skip this slot without deleting its key.'));

      head.appendChild(title);
      head.appendChild(enabledLabel);
      card.appendChild(head);

      var metaRow = document.createElement('div');
      metaRow.className = 'key-slot-row';

      var providerLabel = document.createElement('span');
      providerLabel.className = 'key-slot-meta-label';
      providerLabel.textContent = 'Provider ';
      providerLabel.appendChild(makeInfoTip('Choose Groq (primary: STT, chat, vision, web) or Gemini (optional chat/vision fallback).'));

      var providerSel = document.createElement('select');
      ['groq', 'gemini'].forEach(function (p) {
        var opt = document.createElement('option');
        opt.value = p;
        opt.textContent = p === 'groq' ? 'Groq' : 'Gemini';
        if (s.provider === p) opt.selected = true;
        providerSel.appendChild(opt);
      });

      var urlInput = document.createElement('input');
      urlInput.type = 'text';
      urlInput.placeholder = 'Optional base URL (leave blank for default)';
      urlInput.value = s.baseUrl || '';

      var saveMetaBtn = document.createElement('button');
      saveMetaBtn.type = 'button';
      saveMetaBtn.className = 'secondary';
      saveMetaBtn.textContent = 'Save slot';

      metaRow.appendChild(providerLabel);
      metaRow.appendChild(providerSel);
      metaRow.appendChild(urlInput);
      metaRow.appendChild(makeInfoTip('Optional custom endpoint for testing. Changing provider or base URL resets this slot\'s health.'));
      metaRow.appendChild(saveMetaBtn);
      card.appendChild(metaRow);

      var keyRow = document.createElement('div');
      keyRow.className = 'key-slot-row';

      var keyInput = document.createElement('input');
      keyInput.type = 'password';
      keyInput.autocomplete = 'off';
      keyInput.placeholder = s.hasKey ? 'Enter new key to replace saved key…' : 'Paste API key…';

      var saveKeyBtn = document.createElement('button');
      saveKeyBtn.type = 'button';
      saveKeyBtn.className = 'secondary';
      saveKeyBtn.textContent = 'Save key';

      var testBtn = document.createElement('button');
      testBtn.type = 'button';
      testBtn.className = 'secondary';
      testBtn.textContent = 'Test';
      testBtn.disabled = !s.hasKey || Boolean(s.keyMismatch);

      var removeBtn = document.createElement('button');
      removeBtn.type = 'button';
      removeBtn.className = 'danger';
      removeBtn.textContent = 'Remove key';
      removeBtn.disabled = !s.hasKey;

      keyRow.appendChild(keyInput);
      keyRow.appendChild(makeInfoTip('Stored only in Windows Credential Manager. Never saved to settings.json, never sent back here, and never logged.'));
      keyRow.appendChild(saveKeyBtn);
      keyRow.appendChild(testBtn);
      keyRow.appendChild(removeBtn);
      card.appendChild(keyRow);

      var slotMsg = document.createElement('p');
      var savedMsg = lastSlotMsgs[s.slot];
      var activeMsg = s.notice
        ? { text: s.notice, ok: false }
        : savedMsg;
      slotMsg.className = 'slot-msg' + (activeMsg ? (activeMsg.ok ? ' ok' : ' err') : '');
      slotMsg.hidden = !activeMsg;
      slotMsg.textContent = activeMsg ? activeMsg.text : '';
      card.appendChild(slotMsg);

      function setSlotMsg(text, ok) {
        if (text) {
          lastSlotMsgs[s.slot] = { text: text, ok: Boolean(ok) };
        } else {
          delete lastSlotMsgs[s.slot];
        }
        slotMsg.hidden = !text;
        slotMsg.textContent = text || '';
        slotMsg.className = 'slot-msg' + (ok ? ' ok' : ' err');
      }

      saveMetaBtn.addEventListener('click', function () {
        invoke('save_key_slot_meta', {
          slot: s.slot,
          provider: providerSel.value,
          enabled: Boolean(enabledBox.checked),
          baseUrl: urlInput.value.trim() || null,
        })
          .then(function (updated) {
            var match = (updated || []).find(function (x) { return x.slot === s.slot; });
            if (match && match.notice) {
              lastSlotMsgs[s.slot] = { text: match.notice, ok: false };
              showMsg('keys-msg', 'Slot ' + s.slot + ': ' + match.notice, false);
            } else {
              lastSlotMsgs[s.slot] = { text: 'Slot settings saved.', ok: true };
              showMsg('keys-msg', 'Slot ' + s.slot + ' settings saved.', true);
            }
            renderKeySlots(updated, null);
          })
          .catch(function (err) {
            setSlotMsg(String(err), false);
          });
      });

      enabledBox.addEventListener('change', function () {
        saveMetaBtn.click();
      });

      saveKeyBtn.addEventListener('click', function () {
        var val = keyInput.value;
        keyInput.value = '';
        if (!val || !val.trim()) {
          setSlotMsg('Paste an API key first.', false);
          return;
        }
        invoke('save_api_key', { slot: s.slot, apiKey: val })
          .then(function (updated) {
            lastSlotMsgs[s.slot] = { text: 'Saved to Windows Credential Manager (untested — click Test to verify).', ok: true };
            renderKeySlots(updated, null);
            showMsg('keys-msg', 'Slot ' + s.slot + ' key saved (untested). Click Test to verify.', true);
          })
          .catch(function (err) {
            setSlotMsg(String(err), false);
          });
      });

      removeBtn.addEventListener('click', function () {
        invoke('remove_api_key', { slot: s.slot })
          .then(function (updated) {
            lastSlotMsgs[s.slot] = { text: 'Key removed from Windows Credential Manager.', ok: true };
            renderKeySlots(updated, null);
            showMsg('keys-msg', 'Slot ' + s.slot + ' key removed from Windows Credential Manager.', true);
          })
          .catch(function (err) {
            setSlotMsg(String(err), false);
          });
      });

      testBtn.addEventListener('click', function () {
        testBtn.disabled = true;
        setSlotMsg('Checking key via models list…', true);
        invoke('test_key_slot', { slot: s.slot })
          .then(function (res) {
            lastSlotMsgs[s.slot] = { text: res.message, ok: res.ok };
            renderKeySlots(res.slots, null);
            showMsg('keys-msg', 'Slot ' + s.slot + ': ' + res.message, res.ok);
          })
          .catch(function (err) {
            testBtn.disabled = !s.hasKey || Boolean(s.keyMismatch);
            setSlotMsg(String(err), false);
          });
      });

      list.appendChild(card);
    });
    window.TallyTooltips.initTooltips(document);
  }

  $('reset-key-slots').addEventListener('click', function () {
    invoke('reset_key_slots_defaults')
      .then(function (updated) {
        var anyMismatch = (updated || []).some(function (x) { return Boolean(x.keyMismatch); });
        renderKeySlots(updated, null);
        showMsg(
          'keys-msg',
          anyMismatch
            ? 'Slot settings reset to defaults. Saved keys were kept — re-enter the key for any slot marked "re-enter".'
            : 'Slot settings reset to defaults. Saved keys were kept.',
          !anyMismatch
        );
      })
      .catch(function (err) {
        showMsg('keys-msg', String(err), false);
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
        renderKeySlots(resp.keySlots, resp.keystoreError);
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
