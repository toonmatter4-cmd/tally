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
      if (target === 'models') {
        fetchModelsState();
      } else if (target === 'profiles') {
        fetchProfilesState();
      }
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

  // ---- Models tab ----
  var currentModelsState = null;

  function makeCapBadge(label, state) {
    var b = document.createElement('span');
    b.className = 'cap-badge ' + state;
    b.textContent = label + ':' + (state === 'yes' ? '✓' : state === 'no' ? '✗' : '?');
    return b;
  }

  function renderCapBadges(item) {
    var wrap = document.createElement('span');
    wrap.className = 'cap-badges';
    if (item.isPreview) {
      var prev = document.createElement('span');
      prev.className = 'cap-badge preview';
      prev.textContent = 'Preview';
      wrap.appendChild(prev);
    }
    wrap.appendChild(makeCapBadge('chat', item.chat));
    wrap.appendChild(makeCapBadge('vision', item.vision));
    wrap.appendChild(makeCapBadge('stt', item.stt));
    wrap.appendChild(makeCapBadge('stream', item.stream));
    wrap.appendChild(makeCapBadge('web', item.web));
    return wrap;
  }

  function saveSelectedForTask(taskId, value) {
    if (!currentModelsState || !currentModelsState.selected) return;
    var next = Object.assign({}, currentModelsState.selected);
    var cleaned = value && value.trim() ? value.trim() : null;
    if (taskId === 'chat_groq' && cleaned) next.chatGroq = cleaned;
    else if (taskId === 'vision_groq') next.visionGroq = cleaned;
    else if (taskId === 'stt_groq' && cleaned) next.sttGroq = cleaned;
    else if (taskId === 'web_groq' && cleaned) next.webGroq = cleaned;
    else if (taskId === 'gemini_fallback') next.geminiFallback = cleaned;
    invoke('save_model_selection', { models: next })
      .then(function (state) {
        renderModels(state);
        showMsg('models-msg', 'Model selection saved.', true);
      })
      .catch(function (err) {
        showMsg('models-msg', String(err), false);
      });
  }

  function renderModels(state) {
    currentModelsState = state;
    var warnBox = $('models-warnings');
    if (state.warnings && state.warnings.length) {
      warnBox.hidden = false;
      warnBox.textContent = state.warnings.join('\n');
    } else {
      warnBox.hidden = true;
      warnBox.textContent = '';
    }

    var noteBox = $('models-notes');
    if (state.notes && state.notes.length) {
      noteBox.hidden = false;
      noteBox.textContent = state.notes.join('\n');
    } else {
      noteBox.hidden = true;
      noteBox.textContent = '';
    }

    var list = $('models-list');
    list.innerHTML = '';
    (state.tasks || []).forEach(function (t) {
      var card = document.createElement('div');
      card.className = 'model-task-card';

      var head = document.createElement('div');
      head.className = 'model-task-head';
      var title = document.createElement('span');
      title.className = 'model-task-title';
      title.textContent = t.label + ' ';
      title.appendChild(makeInfoTip(t.tip));
      var prov = document.createElement('span');
      prov.className = 'badge';
      prov.textContent = t.provider === 'groq' ? 'Groq' : 'Gemini';
      head.appendChild(title);
      head.appendChild(prov);
      card.appendChild(head);

      if (t.note) {
        var note = document.createElement('p');
        note.className = 'note';
        note.style.marginBottom = '6px';
        note.textContent = t.note;
        card.appendChild(note);
      }

      var sel = document.createElement('select');
      if (t.optional) {
        var noneOpt = document.createElement('option');
        noneOpt.value = '';
        noneOpt.textContent = 'None (not set yet)';
        if (!t.selected) noneOpt.selected = true;
        sel.appendChild(noneOpt);
      }
      var hasSelectedInEligible = false;
      (t.eligible || []).forEach(function (m) {
        var opt = document.createElement('option');
        opt.value = m.id;
        opt.textContent = m.id + (m.isPreview ? ' (Preview)' : '');
        if (t.selected === m.id) {
          opt.selected = true;
          hasSelectedInEligible = true;
        }
        sel.appendChild(opt);
      });
      if (t.selected && !hasSelectedInEligible) {
        var curOpt = document.createElement('option');
        curOpt.value = t.selected;
        curOpt.textContent = t.selected + (t.taskKind === 'web_search' ? ' (web probe in Phase 5)' : ' (current — untested or unavailable)');
        curOpt.selected = true;
        sel.appendChild(curOpt);
      }
      sel.addEventListener('change', function () {
        saveSelectedForTask(t.taskId, sel.value);
      });
      card.appendChild(sel);

      if (t.eligible && t.eligible.length) {
        var curItem = t.eligible.find(function (m) { return m.id === t.selected; });
        if (curItem) {
          var badgeLine = document.createElement('div');
          badgeLine.style.marginTop = '6px';
          badgeLine.appendChild(renderCapBadges(curItem));
          card.appendChild(badgeLine);
        }
      }

      if (t.untested && t.untested.length) {
        var details = document.createElement('details');
        details.className = 'untested-details';
        if (t.taskId === 'vision_groq' || t.taskId === 'gemini_fallback') {
          details.open = true;
        }
        var summary = document.createElement('summary');
        summary.textContent = 'Untested models (' + t.untested.length + ')';
        details.appendChild(summary);

        t.untested.forEach(function (m) {
          var row = document.createElement('div');
          row.className = 'untested-row';

          var left = document.createElement('div');
          left.className = 'untested-id';
          var idSpan = document.createElement('span');
          idSpan.textContent = m.id;
          left.appendChild(idSpan);
          left.appendChild(renderCapBadges(m));

          var testBtn = document.createElement('button');
          testBtn.type = 'button';
          testBtn.className = 'secondary';
          testBtn.textContent = 'Test';
          var hasKey = t.provider === 'groq' ? state.hasGroqKey : state.hasGeminiKey;
          testBtn.disabled = !hasKey;
          testBtn.addEventListener('click', function () {
            testBtn.disabled = true;
            showMsg('models-msg', 'Testing ' + m.id + '…', true);
            invoke('probe_model', {
              provider: t.provider,
              modelId: m.id,
              task: t.taskKind,
            })
              .then(function (res) {
                renderModels(res.state);
                showMsg('models-msg', res.message, res.ok);
              })
              .catch(function (err) {
                testBtn.disabled = false;
                showMsg('models-msg', String(err), false);
              });
          });

          row.appendChild(left);
          row.appendChild(testBtn);
          details.appendChild(row);
        });
        card.appendChild(details);
      }

      if (t.failed && t.failed.length) {
        var fDetails = document.createElement('details');
        fDetails.className = 'untested-details';
        if (t.failed.some(function (m) { return Boolean(m.isPreview); })) {
          fDetails.open = true;
        }
        var fSummary = document.createElement('summary');
        fSummary.textContent = 'Previously failed — re-test (' + t.failed.length + ')';
        fDetails.appendChild(fSummary);

        t.failed.forEach(function (m) {
          var row = document.createElement('div');
          row.className = 'untested-row';

          var left = document.createElement('div');
          left.className = 'untested-id';
          var idSpan = document.createElement('span');
          idSpan.textContent = m.id;
          left.appendChild(idSpan);
          left.appendChild(renderCapBadges(m));

          var retestBtn = document.createElement('button');
          retestBtn.type = 'button';
          retestBtn.className = 'secondary';
          retestBtn.textContent = 'Test';
          var hasKey = t.provider === 'groq' ? state.hasGroqKey : state.hasGeminiKey;
          retestBtn.disabled = !hasKey || t.taskKind === 'web_search';
          retestBtn.addEventListener('click', function () {
            retestBtn.disabled = true;
            showMsg('models-msg', 'Re-testing ' + m.id + '…', true);
            invoke('probe_model', {
              provider: t.provider,
              modelId: m.id,
              task: t.taskKind,
            })
              .then(function (res) {
                renderModels(res.state);
                showMsg('models-msg', res.message, res.ok);
              })
              .catch(function (err) {
                retestBtn.disabled = false;
                showMsg('models-msg', String(err), false);
              });
          });

          row.appendChild(left);
          row.appendChild(retestBtn);
          fDetails.appendChild(row);
        });
        card.appendChild(fDetails);
      }

      list.appendChild(card);
    });
    window.TallyTooltips.initTooltips(document);
  }

  function fetchModelsState() {
    invoke('get_models_state')
      .then(renderModels)
      .catch(function (err) { showMsg('models-msg', String(err), false); });
  }

  $('refresh-models').addEventListener('click', function () {
    $('refresh-models').disabled = true;
    showMsg('models-msg', 'Refreshing live models lists…', true);
    invoke('refresh_live_models')
      .then(function (state) {
        $('refresh-models').disabled = false;
        renderModels(state);
        showMsg('models-msg', 'Live models refreshed.', true);
      })
      .catch(function (err) {
        $('refresh-models').disabled = false;
        showMsg('models-msg', String(err), false);
      });
  });

  $('reset-models').addEventListener('click', function () {
    invoke('reset_model_settings')
      .then(function (state) {
        renderModels(state);
        showMsg('models-msg', 'Model selections reset to defaults (Vision uses qwen/qwen3.8-27b; Gemini stays unset until approved).', true);
      })
      .catch(function (err) { showMsg('models-msg', String(err), false); });
  });

  $('test-prompt-send').addEventListener('click', function () {
    var input = $('test-prompt-input');
    var btn = $('test-prompt-send');
    var msgEl = $('test-prompt-msg');
    var prompt = input.value;
    if (!prompt || !prompt.trim()) {
      msgEl.hidden = false;
      msgEl.className = 'slot-msg err';
      msgEl.textContent = 'Type a short prompt first.';
      return;
    }
    btn.disabled = true;
    msgEl.hidden = false;
    msgEl.className = 'slot-msg ok';
    msgEl.textContent = 'Streaming to overlay… (Ctrl+Alt+X cancels, Ctrl+Alt+Z panics)';
    invoke('send_test_prompt', { prompt: prompt })
      .then(function (res) {
        btn.disabled = false;
        msgEl.className = 'slot-msg ' + (res.ok ? 'ok' : 'err');
        msgEl.textContent = res.message;
      })
      .catch(function (err) {
        btn.disabled = false;
        msgEl.className = 'slot-msg err';
        msgEl.textContent = String(err);
      });
  });

  $('test-prompt-input').addEventListener('keydown', function (ev) {
    if (ev.key === 'Enter') {
      ev.preventDefault();
      $('test-prompt-send').click();
    }
  });

  // ---- Display tab ----
  function syncDisplayControls(display) {
    $('font-size').value = display.fontSizePx;
    $('font-size-val').textContent = display.fontSizePx;
    $('opacity').value = display.opacityPercent;
    $('opacity-val').textContent = display.opacityPercent;
    $('scrollbar-side').value = display.scrollbarSide === 'left' ? 'left' : 'right';
    $('follow-cursor').checked = Boolean(display.followCursorScreen);
  }

  function pushDisplay() {
    var display = {
      fontSizePx: Number($('font-size').value),
      opacityPercent: Number($('opacity').value),
      followCursorScreen: Boolean($('follow-cursor').checked),
      scrollbarSide: $('scrollbar-side').value === 'left' ? 'left' : 'right',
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
  $('scrollbar-side').addEventListener('change', pushDisplay);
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

  // ---- Profiles tab ----
  var profilesState = { profiles: [], activeProfile: 'Default' };
  var selectedProfileIdx = 0;
  var pendingConfirmAction = null;

  function hideProfileConfirm() {
    pendingConfirmAction = null;
    $('profile-confirm').hidden = true;
    $('profile-confirm-text').textContent = '';
  }

  function showProfileConfirm(text, onConfirm) {
    pendingConfirmAction = onConfirm;
    $('profile-confirm-text').textContent = text;
    $('profile-confirm').hidden = false;
  }

  $('profile-confirm-no').addEventListener('click', hideProfileConfirm);
  $('profile-confirm-yes').addEventListener('click', function () {
    var fn = pendingConfirmAction;
    hideProfileConfirm();
    if (fn) fn();
  });

  function currentProfile() {
    return profilesState.profiles[selectedProfileIdx] || null;
  }

  function readFormIntoCurrentProfile() {
    var p = currentProfile();
    if (!p) return;
    p.name = ($('prof-name').value || '').trim() || 'Unnamed';
    p.output = p.output || {};
    p.output.format = $('prof-format').value === 'paragraph' ? 'paragraph' : 'bullets';
    p.output.maxBullets = Number($('prof-max-bullets').value) || 4;
    p.output.maxWordsPerBullet = Number($('prof-max-words').value) || 18;
    p.output.leadWithAnswer = $('prof-lead').checked;
    p.output.noIntro = $('prof-no-intro').checked;
    p.output.extraInstructions = $('prof-extra').value || '';
    p.web = p.web || {};
    p.web.mode = $('prof-web-mode').value || 'auto';
    p.web.preferRecent = $('prof-web-recent').checked;
    p.web.showSources = $('prof-web-sources').checked;
    p.see = p.see || {};
    if (typeof p.see.webFollowUp !== 'boolean') p.see.webFollowUp = false;
    p.see.preferScreenOverWeb = $('prof-see-prefer-screen').checked;
    p.context = $('prof-context').value || '';
  }

  function renderProfileSelect() {
    var sel = $('profile-select');
    sel.innerHTML = '';
    profilesState.profiles.forEach(function (p, idx) {
      var opt = document.createElement('option');
      opt.value = String(idx);
      opt.textContent = p.name + (p.name === profilesState.activeProfile ? ' (active)' : '');
      if (idx === selectedProfileIdx) opt.selected = true;
      sel.appendChild(opt);
    });
    $('profile-delete').disabled = profilesState.profiles.length <= 1;
  }

  function renderProfileForm() {
    var p = currentProfile();
    if (!p) return;
    var out = p.output || {};
    var web = p.web || {};
    var see = p.see || {};
    $('prof-name').value = p.name || '';
    $('prof-format').value = out.format === 'paragraph' ? 'paragraph' : 'bullets';
    var mb = Number(out.maxBullets) || 4;
    $('prof-max-bullets').value = String(mb);
    $('prof-max-bullets-val').textContent = String(mb);
    var mw = Number(out.maxWordsPerBullet) || 18;
    $('prof-max-words').value = String(mw);
    $('prof-max-words-val').textContent = String(mw);
    $('prof-lead').checked = out.leadWithAnswer !== false;
    $('prof-no-intro').checked = out.noIntro !== false;
    $('prof-extra').value = out.extraInstructions || '';
    $('prof-web-mode').value = web.mode || 'auto';
    $('prof-web-recent').checked = web.preferRecent !== false;
    $('prof-web-sources').checked = web.showSources !== false;
    $('prof-see-prefer-screen').checked = see.preferScreenOverWeb !== false;
    $('prof-context').value = p.context || '';
    renderProfileSelect();
  }

  function applyProfilesResp(resp) {
    profilesState.profiles = Array.isArray(resp.profiles) ? resp.profiles : [];
    profilesState.activeProfile = resp.activeProfile || 'Default';
    var idx = profilesState.profiles.findIndex(function (p) {
      return p.name === profilesState.activeProfile;
    });
    selectedProfileIdx = idx >= 0 ? idx : 0;
    renderProfileForm();
    window.TallyTooltips.initTooltips(document);
  }

  function fetchProfilesState() {
    hideProfileConfirm();
    invoke('get_profiles_state')
      .then(applyProfilesResp)
      .catch(function (err) {
        showMsg('profiles-msg', String(err), false);
      });
  }

  $('profile-select').addEventListener('change', function () {
    readFormIntoCurrentProfile();
    selectedProfileIdx = Math.max(0, Number($('profile-select').value) || 0);
    hideProfileConfirm();
    renderProfileForm();
  });

  $('prof-max-bullets').addEventListener('input', function () {
    $('prof-max-bullets-val').textContent = $('prof-max-bullets').value;
  });

  $('prof-max-words').addEventListener('input', function () {
    $('prof-max-words-val').textContent = $('prof-max-words').value;
  });

  $('profile-new').addEventListener('click', function () {
    readFormIntoCurrentProfile();
    hideProfileConfirm();
    var base = 'Custom';
    var n = 1;
    var name = base + ' ' + n;
    while (profilesState.profiles.some(function (p) { return p.name.toLowerCase() === name.toLowerCase(); })) {
      n += 1;
      name = base + ' ' + n;
    }
    profilesState.profiles.push({
      name: name,
      output: {
        format: 'bullets',
        maxBullets: 4,
        maxWordsPerBullet: 18,
        leadWithAnswer: true,
        noIntro: true,
        extraInstructions: ''
      },
      web: { mode: 'auto', preferRecent: true, showSources: true },
      see: { webFollowUp: false, preferScreenOverWeb: true },
      context: ''
    });
    selectedProfileIdx = profilesState.profiles.length - 1;
    renderProfileForm();
    showMsg('profiles-msg', 'Created "' + name + '". Click Save profiles to keep it.', true);
  });

  $('profile-dup').addEventListener('click', function () {
    readFormIntoCurrentProfile();
    hideProfileConfirm();
    var src = currentProfile();
    if (!src) return;
    var copy = JSON.parse(JSON.stringify(src));
    var n = 2;
    var name = src.name + ' ' + n;
    while (profilesState.profiles.some(function (p) { return p.name.toLowerCase() === name.toLowerCase(); })) {
      n += 1;
      name = src.name + ' ' + n;
    }
    copy.name = name;
    profilesState.profiles.push(copy);
    selectedProfileIdx = profilesState.profiles.length - 1;
    renderProfileForm();
    showMsg('profiles-msg', 'Duplicated as "' + name + '". Click Save profiles to keep it.', true);
  });

  $('profile-delete').addEventListener('click', function () {
    if (profilesState.profiles.length <= 1) return;
    var p = currentProfile();
    if (!p) return;
    showProfileConfirm('Delete profile "' + p.name + '"? Click Save profiles after to persist.', function () {
      profilesState.profiles.splice(selectedProfileIdx, 1);
      selectedProfileIdx = Math.max(0, selectedProfileIdx - 1);
      if (profilesState.activeProfile === p.name && profilesState.profiles[0]) {
        profilesState.activeProfile = profilesState.profiles[0].name;
      }
      renderProfileForm();
      showMsg('profiles-msg', 'Deleted "' + p.name + '". Click Save profiles to save changes.', true);
    });
  });

  $('profile-save').addEventListener('click', function () {
    readFormIntoCurrentProfile();
    hideProfileConfirm();
    var active = currentProfile();
    var activeName = active ? active.name : profilesState.activeProfile;
    invoke('save_profiles_state', {
      profiles: profilesState.profiles,
      activeProfile: activeName
    })
      .then(function (resp) {
        applyProfilesResp(resp);
        showMsg('profiles-msg', 'Profiles saved. Active profile: ' + resp.activeProfile + '.', true);
      })
      .catch(function (err) {
        showMsg('profiles-msg', String(err), false);
      });
  });

  $('profile-reset').addEventListener('click', function () {
    showProfileConfirm('Reset all profiles to defaults? Custom profiles you created will be removed.', function () {
      invoke('reset_profiles_defaults')
        .then(function (resp) {
          applyProfilesResp(resp);
          showMsg('profiles-msg', 'Profiles reset to defaults.', true);
        })
        .catch(function (err) {
          showMsg('profiles-msg', String(err), false);
        });
    });
  });

  // ---- Check tab & First-run wizard ----
  function renderCheckItems(containerId, items) {
    var el = $(containerId);
    el.innerHTML = '';
    (items || []).forEach(function (item) {
      var card = document.createElement('div');
      card.className = 'check-item';
      var head = document.createElement('div');
      head.className = 'check-item-head';
      var label = document.createElement('span');
      label.textContent = item.label;
      var badge = document.createElement('span');
      badge.className = 'badge ' + item.status;
      badge.textContent = item.status.toUpperCase();
      head.appendChild(label);
      head.appendChild(badge);
      card.appendChild(head);
      if (item.detail) {
        var det = document.createElement('div');
        det.className = 'check-detail';
        det.textContent = item.detail;
        card.appendChild(det);
      }
      if (item.fixHint) {
        var fix = document.createElement('div');
        fix.className = 'check-fix';
        fix.textContent = 'Fix: ' + item.fixHint;
        card.appendChild(fix);
      }
      el.appendChild(card);
    });
  }

  function runCheckInto(btnId, resultsId, msgId) {
    var btn = $(btnId);
    btn.disabled = true;
    btn.textContent = 'Running…';
    if (msgId) showMsg(msgId, '', true);
    $(resultsId).innerHTML = '';
    invoke('run_pre_meeting_check')
      .then(function (items) {
        renderCheckItems(resultsId, items);
        if (msgId) showMsg(msgId, 'Pre-meeting check finished.', true);
      })
      .catch(function (err) {
        if (msgId) showMsg(msgId, String(err), false);
      })
      .finally(function () {
        btn.disabled = false;
        btn.textContent = 'Run check';
      });
  }

  $('check-run').addEventListener('click', function () {
    runCheckInto('check-run', 'check-results', 'check-msg');
  });

  $('wiz-check-run').addEventListener('click', function () {
    runCheckInto('wiz-check-run', 'wiz-check-results', null);
  });

  var wizardStep = 1;
  var cachedHotkeyActions = [];

  function setWizardVisible(visible) {
    $('wizard-view').hidden = !visible;
    document.querySelector('.tabs').hidden = visible;
    Array.prototype.forEach.call(document.querySelectorAll('.panel'), function (p) {
      if (visible) {
        p.hidden = true;
      } else {
        var activeBtn = document.querySelector('.tab.active');
        var target = activeBtn ? activeBtn.getAttribute('data-tab') : 'hotkeys';
        p.hidden = p.id !== 'tab-' + target;
      }
    });
    if (visible) {
      renderWizardStep(1);
    }
  }

  function renderWizardStep(step) {
    wizardStep = Math.max(1, Math.min(5, step));
    $('wizard-step-num').textContent = String(wizardStep);
    Array.prototype.forEach.call(document.querySelectorAll('.wizard-step'), function (s) {
      s.hidden = Number(s.getAttribute('data-step')) !== wizardStep;
    });
    $('wizard-back').disabled = wizardStep === 1;
    $('wizard-next').hidden = wizardStep === 5;
    $('wizard-finish').hidden = wizardStep !== 5;
    if (wizardStep === 3) {
      var list = $('wiz-hotkeys-list');
      list.innerHTML = '';
      cachedHotkeyActions.forEach(function (a) {
        var lbl = document.createElement('span');
        lbl.textContent = a.label;
        var cmb = document.createElement('strong');
        cmb.textContent = a.combo;
        list.appendChild(lbl);
        list.appendChild(cmb);
      });
    }
  }

  $('wizard-back').addEventListener('click', function () { renderWizardStep(wizardStep - 1); });
  $('wizard-next').addEventListener('click', function () { renderWizardStep(wizardStep + 1); });

  function finishWizard() {
    invoke('complete_wizard')
      .then(function () { setWizardVisible(false); })
      .catch(function () { setWizardVisible(false); });
  }

  $('wizard-finish').addEventListener('click', finishWizard);
  $('wizard-skip').addEventListener('click', finishWizard);
  $('open-wizard-btn').addEventListener('click', function () { setWizardVisible(true); });

  $('wiz-key-save-test').addEventListener('click', function () {
    var provider = $('wiz-provider').value;
    var slot = provider === 'gemini' ? 3 : 1;
    var keyVal = ($('wiz-key-input').value || '').trim();
    var msg = $('wiz-key-msg');
    if (!keyVal) {
      msg.hidden = false;
      msg.className = 'slot-msg err';
      msg.textContent = 'Paste an API key first.';
      return;
    }
    msg.hidden = false;
    msg.className = 'slot-msg';
    msg.textContent = 'Saving and testing slot ' + slot + '…';
    invoke('save_key_slot_meta', { slot: slot, provider: provider, enabled: true, baseUrl: null })
      .then(function () {
        return invoke('save_api_key', { slot: slot, apiKey: keyVal });
      })
      .then(function () {
        $('wiz-key-input').value = '';
        return invoke('test_key_slot', { slot: slot });
      })
      .then(function (res) {
        msg.className = 'slot-msg ' + (res.ok ? 'ok' : 'err');
        msg.textContent = res.message + (provider === 'gemini' && res.ok ? ' With only a Gemini key you can use See, but Listen will not work until you add a Groq key.' : '');
        if (res.slots) renderKeySlots(res.slots, null);
      })
      .catch(function (err) {
        msg.className = 'slot-msg err';
        msg.textContent = String(err);
      });
  });

  // ---- Load initial state ----
  function loadAll() {
    invoke('get_settings')
      .then(function (resp) {
        cachedHotkeyActions = resp.actions || [];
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
        fetchModelsState();
        fetchProfilesState();
        fetchLogs();
        invoke('check_for_updates')
          .then(function (u) {
            if (u && u.latestVersion) {
              $('about-update').textContent = 'Update available: ' + u.latestVersion + ' (notify-only)';
            }
          })
          .catch(function () {});
        if (!resp.settings.wizardCompleted) {
          setWizardVisible(true);
        }
      })
      .catch(function (err) {
        showMsg('hotkey-msg', String(err), false);
      });
  }

  loadAll();
})();
