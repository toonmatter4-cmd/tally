// Pure auto-scroll decision logic for streaming answers.
// Kept free of DOM and Tauri calls so it can be tested with `node --test`.
(function (root) {
  'use strict';

  function createAutoScrollState() {
    return { paused: false, opId: null };
  }

  /** Resets pause state when a new operation starts (or on clear). */
  function beginAnswer(state, opId) {
    state.paused = false;
    state.opId = typeof opId === 'number' ? opId : null;
    return state;
  }

  /** Pauses auto-scroll for the current answer when the user scrolls/drags upward. */
  function onUserScrollUp(state) {
    state.paused = true;
    return state;
  }

  /** Returns true if a streaming delta should scroll the card to the bottom. */
  function shouldAutoScroll(state, hasOverflow) {
    return Boolean(hasOverflow) && !state.paused;
  }

  /**
   * Computes whether a scroll position change represents the user moving upward
   * (away from the bottom).
   */
  function isScrollUpward(prevScrollTop, nextScrollTop) {
    if (!Number.isFinite(prevScrollTop) || !Number.isFinite(nextScrollTop)) {
      return false;
    }
    return nextScrollTop < prevScrollTop - 1;
  }

  var api = {
    createAutoScrollState: createAutoScrollState,
    beginAnswer: beginAnswer,
    onUserScrollUp: onUserScrollUp,
    shouldAutoScroll: shouldAutoScroll,
    isScrollUpward: isScrollUpward
  };

  if (typeof module !== 'undefined' && module.exports) {
    module.exports = api;
  } else {
    root.TallyAutoScroll = api;
  }
})(typeof window !== 'undefined' ? window : globalThis);
