// Pure state-reduction and formatting helpers for the overlay view.
// Kept free of DOM and Tauri calls so they can be tested with `node --test`.
(function (root) {
  'use strict';

  function createInitialState() {
    return {
      meeting: 'off',
      bufferSec: 0,
      level: 0,
      opId: 0,
      minOpId: 0,
      op: 'idle',
      opSince: 0,
      profile: 'Default',
      key: { slot: 0, total: 0, provider: 'fake', health: 'ok' },
      lastLatencyMs: null,
      message: null,
      heard: '',
      heardExpanded: false,
      answer: '',
      sources: [],
      tags: [],
    };
  }

  function isStaleOp(state, opId) {
    if (opId === 0) return false;
    if (opId <= state.minOpId) return true;
    return state.opId !== 0 && opId < state.opId;
  }

  function applyStatus(state, payload) {
    if (!payload) return false;
    var nextOpId = typeof payload.opId === 'number' ? payload.opId : 0;
    // Drop stale status events from an older or pre-Panic operation.
    if (isStaleOp(state, nextOpId)) {
      return false;
    }
    state.meeting = payload.meeting || 'off';
    state.bufferSec = typeof payload.bufferSec === 'number' ? payload.bufferSec : 0;
    state.level = typeof payload.level === 'number' ? payload.level : 0;
    state.opId = nextOpId;
    state.op = payload.op || 'idle';
    state.opSince = typeof payload.opSince === 'number' ? payload.opSince : 0;
    state.profile = payload.profile || 'Default';
    if (payload.key) {
      state.key = payload.key;
    }
    state.lastLatencyMs = typeof payload.lastLatencyMs === 'number' ? payload.lastLatencyMs : null;
    state.message = payload.message || null;
    return true;
  }

  function applyHeard(state, event) {
    if (!event || typeof event.opId !== 'number') return false;
    if (isStaleOp(state, event.opId)) return false;
    state.opId = event.opId;
    state.heard = event.text || '';
    return true;
  }

  function applyAnswerDelta(state, event) {
    if (!event || typeof event.opId !== 'number') return false;
    if (isStaleOp(state, event.opId)) return false;
    if (event.opId > state.opId) {
      state.opId = event.opId;
      state.answer = '';
      state.sources = [];
      state.tags = [];
    }
    state.answer += event.delta || '';
    return true;
  }

  function applyAnswerDone(state, event) {
    if (!event || typeof event.opId !== 'number') return false;
    if (isStaleOp(state, event.opId)) return false;
    state.opId = event.opId;
    state.sources = Array.isArray(event.sources) ? event.sources.slice() : [];
    state.tags = Array.isArray(event.tags) ? event.tags.slice() : [];
    return true;
  }

  function applyClear(state) {
    // Remember the cleared opId so late in-flight events from before Panic are dropped forever.
    if (state.opId > state.minOpId) {
      state.minOpId = state.opId;
    }
    state.meeting = 'off';
    state.bufferSec = 0;
    state.level = 0;
    state.opId = 0;
    state.op = 'idle';
    state.opSince = 0;
    state.message = null;
    state.heard = '';
    state.heardExpanded = false;
    state.answer = '';
    state.sources = [];
    state.tags = [];
    state.lastLatencyMs = null;
  }

  function toggleHeard(state) {
    state.heardExpanded = !state.heardExpanded;
    return state.heardExpanded;
  }

  function formatMeeting(state) {
    if (state.meeting === 'buffering') {
      return { text: 'BUFFERING ' + Math.round(state.bufferSec) + 's', dot: 'ok' };
    }
    if (state.meeting === 'starting') {
      return { text: 'STARTING', dot: 'warn' };
    }
    if (state.meeting === 'device_lost') {
      return { text: 'DEVICE LOST', dot: 'warn' };
    }
    return { text: 'OFF', dot: 'off' };
  }

  function formatOp(op) {
    switch (op) {
      case 'capturing':
        return { text: 'Capturing…', cls: 'warn' };
      case 'transcribing':
        return { text: 'Transcribing…', cls: 'warn' };
      case 'searching':
        return { text: 'Searching the web…', cls: 'info' };
      case 'thinking':
        return { text: 'Thinking…', cls: 'info' };
      case 'streaming':
        return { text: 'Answering…', cls: 'ok' };
      case 'error':
        return { text: 'Error', cls: 'bad' };
      case 'cancelled':
        return { text: 'Cancelled', cls: 'muted' };
      default:
        return { text: '', cls: '' };
    }
  }

  function capitalize(s) {
    if (!s) return '';
    return s.charAt(0).toUpperCase() + s.slice(1);
  }

  function formatStatusMeta(state) {
    var parts = [];
    if (state.key && state.key.total > 0) {
      parts.push('Key ' + state.key.slot + '/' + state.key.total);
      parts.push(capitalize(state.key.provider));
      parts.push(String(state.key.health || 'ok').toUpperCase());
    } else if (state.key && state.key.provider) {
      parts.push('Key -/-');
      parts.push(capitalize(state.key.provider));
      parts.push(String(state.key.health || 'ok').toUpperCase());
    }
    if (typeof state.lastLatencyMs === 'number') {
      parts.push((state.lastLatencyMs / 1000).toFixed(1) + 's');
    }
    return parts.join(' · ');
  }

  function shouldShowCard(state) {
    return (
      state.op !== 'idle' ||
      Boolean(state.message) ||
      Boolean(state.answer) ||
      Boolean(state.heard)
    );
  }

  var api = {
    createInitialState: createInitialState,
    applyStatus: applyStatus,
    applyHeard: applyHeard,
    applyAnswerDelta: applyAnswerDelta,
    applyAnswerDone: applyAnswerDone,
    applyClear: applyClear,
    toggleHeard: toggleHeard,
    formatMeeting: formatMeeting,
    formatOp: formatOp,
    formatStatusMeta: formatStatusMeta,
    shouldShowCard: shouldShowCard,
  };

  if (typeof module !== 'undefined' && module.exports) {
    module.exports = api;
  } else {
    root.TallyStatus = api;
  }
})(typeof window !== 'undefined' ? window : globalThis);
