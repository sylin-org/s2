// Sylin personal screen settings controller for S².
//
// Keeps browser-local screen preferences (`s2.screen` in localStorage) and
// stream defaults (`s2.streams` in localStorage). Never phones home and never
// fails if storage is restricted.
(function installS2Settings(root, factory) {
  const api = factory();
  root.S2Settings = api;
  if (typeof module !== "undefined" && module.exports) module.exports = api;
})(globalThis, function createS2SettingsApi() {
  "use strict";

  const STORAGE_KEY = "s2.screen";
  const STREAMS_STORAGE_KEY = "s2.streams";

  const PERSONAL = Object.freeze({
    density: Object.freeze({
      values: Object.freeze(["comfortable", "compact"]),
      classes: Object.freeze({ compact: "density-compact" })
    }),
    text: Object.freeze({
      values: Object.freeze(["standard", "large"]),
      classes: Object.freeze({ large: "text-large" })
    }),
    motion: Object.freeze({
      values: Object.freeze(["system", "reduced"]),
      classes: Object.freeze({ reduced: "motion-reduced" })
    })
  });

  const STREAMS = Object.freeze({
    every: Object.freeze(["1s", "2s", "5s"]),
    maxFrames: Object.freeze(["50", "200"])
  });

  function describePersonal(p) {
    const density = p.density === "compact" ? "Compact" : "Comfortable";
    const text = p.text === "large" ? "large text" : "standard text";
    const motion = p.motion === "reduced" ? "reduced motion" : "motion follows the system";
    return `${density}, ${text}, ${motion}`;
  }

  function describeStreams(s) {
    return `Every ${s.every} · max ${s.maxFrames} frames`;
  }

  function create({ document: doc = globalThis.document, storage = null, onStreamChange = null } = {}) {
    const store = storage || (() => {
      try { return globalThis.localStorage; } catch (_) { return null; }
    })();

    const personal = {
      density: PERSONAL.density.values[0],
      text: PERSONAL.text.values[0],
      motion: PERSONAL.motion.values[0]
    };

    const streams = {
      every: STREAMS.every[0],
      maxFrames: STREAMS.maxFrames[1]
    };

    let wired = false;

    function load() {
      try {
        const raw = JSON.parse(store?.getItem(STORAGE_KEY) ?? "null");
        if (raw && typeof raw === "object") {
          for (const [name, spec] of Object.entries(PERSONAL)) {
            if (spec.values.includes(raw[name])) personal[name] = raw[name];
          }
        }
      } catch (_) {
        // Defaults stand when storage is unavailable.
      }
      try {
        const rawStreams = JSON.parse(store?.getItem(STREAMS_STORAGE_KEY) ?? "null");
        if (rawStreams && typeof rawStreams === "object") {
          if (STREAMS.every.includes(String(rawStreams.every))) {
            streams.every = String(rawStreams.every);
          }
          if (STREAMS.maxFrames.includes(String(rawStreams.maxFrames))) {
            streams.maxFrames = String(rawStreams.maxFrames);
          }
        }
      } catch (_) {
        // Defaults stand when storage is unavailable.
      }
    }

    function savePersonal() {
      try {
        store?.setItem(STORAGE_KEY, JSON.stringify(personal));
      } catch (_) {
        // Still applies for the current session.
      }
    }

    function saveStreams() {
      try {
        store?.setItem(STREAMS_STORAGE_KEY, JSON.stringify(streams));
      } catch (_) {
        // Still applies for the current session.
      }
    }

    function setRailState(id, text) {
      const node = doc?.getElementById(id);
      if (!node) return;
      node.textContent = text;
      node.title = text;
    }

    function dress() {
      const classes = doc?.body?.classList;
      if (classes) {
        for (const [name, spec] of Object.entries(PERSONAL)) {
          for (const [val, cls] of Object.entries(spec.classes)) {
            classes.toggle(cls, personal[name] === val);
          }
        }
      }

      if (doc) {
        for (const btn of doc.querySelectorAll("[data-personal]")) {
          const chosen = personal[btn.dataset.personal] === btn.dataset.value;
          btn.setAttribute("aria-pressed", String(chosen));
          btn.classList.toggle("chosen", chosen);
        }
        for (const btn of doc.querySelectorAll("[data-stream-pref]")) {
          const chosen = streams[btn.dataset.streamPref] === btn.dataset.value;
          btn.setAttribute("aria-pressed", String(chosen));
          btn.classList.toggle("chosen", chosen);
        }
      }

      setRailState("rail-screen-state", describePersonal(personal));
      setRailState("rail-streams-state", describeStreams(streams));
    }

    function choosePersonal(name, value) {
      if (!PERSONAL[name]?.values.includes(value) || personal[name] === value) return;
      personal[name] = value;
      savePersonal();
      dress();
    }

    function chooseStream(name, value) {
      const v = String(value);
      if (!STREAMS[name]?.includes(v) || streams[name] === v) return;
      streams[name] = v;
      saveStreams();
      dress();
      if (typeof onStreamChange === "function") onStreamChange({ ...streams });
    }

    function onClick(event) {
      const target = event.target;
      if (!target || typeof target.closest !== "function") return;
      const personalBtn = target.closest("[data-personal]");
      if (personalBtn) {
        choosePersonal(personalBtn.dataset.personal, personalBtn.dataset.value);
        return;
      }
      const streamBtn = target.closest("[data-stream-pref]");
      if (streamBtn) {
        chooseStream(streamBtn.dataset.streamPref, streamBtn.dataset.value);
      }
    }

    function wire() {
      if (wired) return;
      wired = true;
      load();
      dress();
      doc?.addEventListener("click", onClick);
    }

    return Object.freeze({
      wire,
      personal: () => ({ ...personal }),
      streams: () => ({ ...streams, maxFramesNum: Number(streams.maxFrames) }),
      choosePersonal,
      chooseStream
    });
  }

  return Object.freeze({
    create,
    STORAGE_KEY,
    STREAMS_STORAGE_KEY,
    PERSONAL,
    STREAMS
  });
});
