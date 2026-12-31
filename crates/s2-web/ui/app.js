// S² Semantic Substrate — Sylin "Night Garden" Web Console.
//
// Zero-dependency vanilla JS. All dynamic strings are mounted via DOM nodes
// and `textContent` (never unsafe innerHTML interpolation).
(() => {
  "use strict";

  const SEED_PROMPT =
    "Use S2 via s2_discover (help/describe/ask) then s2_exec (this, card, doctor, peer.inventory, or Shell-Native LINQ); preview actions with plan before using do.";

  const VIEWS = ["cards", "live", "workbench", "connect", "ask", "settings", "about"];

  const SUBLENSES = [
    { id: "overview", label: "Overview" },
    { id: "capabilities", label: "Capabilities", domain: "capability.inventory where has_gap=true select namespace,gap,explanation,remediation details" },
    { id: "operations", label: "Operations", domain: "power" },
    { id: "packages", label: "Packages", domain: "package.inventory" },
    { id: "controls", label: "Controls", domain: "capability.inventory" },
    { id: "console", label: "Console", domain: "console.screen" },
    { id: "devices", label: "Devices", domain: "system.device.inventory" },
    { id: "services", label: "Services", domain: "system.service.inventory" },
    { id: "processes", label: "Processes", domain: "system.process.inventory" },
    { id: "sockets", label: "Sockets", domain: "system.network.socket.inventory" },
    { id: "diff", label: "Diff" }
  ];

  // ---------------------------- Safe DOM Helpers ----------------------------

  const $ = (id) => document.getElementById(id);

  function el(tag, attrs, ...children) {
    const node = document.createElement(tag);
    if (attrs && typeof attrs === "object") {
      for (const [k, v] of Object.entries(attrs)) {
        if (v === undefined || v === null || v === false) continue;
        if (k === "class") node.className = String(v);
        else if (k === "text") node.textContent = String(v);
        else if (k === "dataset" && typeof v === "object") {
          for (const [dk, dv] of Object.entries(v)) {
            if (dv !== undefined && dv !== null) node.dataset[dk] = String(dv);
          }
        } else if (k === "on" && typeof v === "object") {
          for (const [ev, fn] of Object.entries(v)) {
            node.addEventListener(ev, fn);
          }
        } else if (k === "style" && typeof v === "object") {
          Object.assign(node.style, v);
        } else if (v === true) {
          node.setAttribute(k, "");
        } else {
          node.setAttribute(k, String(v));
        }
      }
    }
    for (const child of children) {
      if (child === undefined || child === null || child === false) continue;
      if (Array.isArray(child)) {
        for (const nested of child) {
          if (nested === undefined || nested === null || nested === false) continue;
          node.appendChild(typeof nested === "string" || typeof nested === "number"
            ? document.createTextNode(String(nested))
            : nested);
        }
      } else {
        node.appendChild(typeof child === "string" || typeof child === "number"
          ? document.createTextNode(String(child))
          : child);
      }
    }
    return node;
  }

  function clearNode(node) {
    while (node.firstChild) node.removeChild(node.firstChild);
  }

  // ---------------------------- Formatters ---------------------------------

  function fmtPct(ratio) {
    return `${(Number(ratio || 0) * 100).toFixed(1)}%`;
  }

  function fmtMb(mb) {
    const n = Number(mb || 0);
    if (!Number.isFinite(n) || n <= 0) return "0 MB";
    return n >= 1024 ? `${(n / 1024).toFixed(1)} GiB` : `${Math.round(n)} MB`;
  }

  function fmtDeltaMb(delta) {
    const n = Number(delta || 0);
    return `${n > 0 ? "+" : ""}${n} MB`;
  }

  function fmtUptime(secs) {
    const s = Math.max(0, Math.floor(Number(secs || 0)));
    const d = Math.floor(s / 86400);
    const h = Math.floor((s % 86400) / 3600);
    const m = Math.floor((s % 3600) / 60);
    return `${d ? `${d}d ` : ""}${h}h ${m}m`;
  }

  function ratioClass(r) {
    if (r >= 0.9) return "crit";
    if (r >= 0.75) return "warn";
    return "ok";
  }

  function shortCpu(brand) {
    return String(brand || "").replace(/\(R\)|\(TM\)/g, "").replace(/\s+/g, " ").trim();
  }

  function shortGpu(gpu) {
    const s = String(gpu || "").trim();
    if (!s || s.toLowerCase() === "none") return "no GPU";
    return s.length > 22 ? `${s.slice(0, 21)}…` : s;
  }

  function majorMinor(ver) {
    const m = String(ver || "0.1").match(/^(\d+\.\d+)/);
    return m ? m[1] : "0.1";
  }

  function formatCellValue(v) {
    if (v === null || v === undefined) return "—";
    if (typeof v === "object") return JSON.stringify(v);
    return String(v);
  }

  function stripS2Prefix(cmd) {
    return String(cmd || "").trim().replace(/^s2\s+/i, "");
  }

  function prefixCmd(targetPrefix, cmd) {
    const clean = String(cmd || "").trim();
    return targetPrefix ? `${targetPrefix} ${clean}`.trim() : clean;
  }

  // Resolve what the user sees and clicks together. A peer cannot redirect
  // a follow-up to another member or turn one operation into a batch.
  function subjectCommand(prefix, hint) {
    const body = stripS2Prefix(hint).replace(/^this(?:\s+|$)/i, "");
    if (!prefix) return body || "this";
    if (!/^fleet\/(?!all$)[a-z0-9_.-]+$/i.test(prefix) ||
        /^(?:watch\b|fleet\/|lan\/)|[\r\n]|(?:^|\s)(?:then|also)(?:\s|$)/i.test(body)) return "";
    return prefixCmd(prefix, body);
  }

  function safeTileUrl(raw) {
    return /^\/api\/v1\/member\/[a-z0-9-]+\/s2\?/.test(raw) ? raw : safeHttpUrl(raw);
  }

  function safeHttpUrl(raw) {
    const s = String(raw || "").trim();
    return /^https?:\/\//i.test(s) ? s : "";
  }

  function formatKoiSpaceLabel(koi) {
    const space = String(koi?.space_name || "").trim();
    const suffix = String(koi?.suffix || "").trim().replace(/^\.+/, "");
    if (space && suffix) return `${space}.${suffix}`;
    return space || suffix || "connected";
  }

  function svgEl(tag, attrs = {}) {
    const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const [k, v] of Object.entries(attrs)) {
      if (v != null) node.setAttribute(k, String(v));
    }
    return node;
  }

  function buildMetaIcon(kind, { compact = false, title = "" } = {}) {
    const svg = svgEl("svg", {
      viewBox: "0 0 16 16",
      fill: "none",
      "aria-hidden": "true"
    });
    let tone = "muted";
    let defaultTitle = "";

    if (kind === "verified") {
      tone = "ok";
      defaultTitle = "Verified host identity (signed mesh roster & trusted HTTPS)";
      svg.appendChild(svgEl("path", {
        d: "M8 1.75L13 3.85V7.7C13 10.95 10.9 13.45 8 14.35C5.1 13.45 3 10.95 3 7.7V3.85L8 1.75Z",
        fill: "currentColor",
        "fill-opacity": "0.14",
        stroke: "currentColor",
        "stroke-width": "1.35",
        "stroke-linejoin": "round"
      }));
      svg.appendChild(svgEl("path", {
        d: "M5.75 8.1L7.3 9.65L10.4 6.45",
        stroke: "currentColor",
        "stroke-width": "1.45",
        "stroke-linecap": "round",
        "stroke-linejoin": "round"
      }));
    } else if (kind === "ambient") {
      tone = "muted";
      defaultTitle = "Ambient LAN peer (unverified mDNS)";
      svg.appendChild(svgEl("path", {
        d: "M8 1.75L13 3.85V7.7C13 10.95 10.9 13.45 8 14.35C5.1 13.45 3 10.95 3 7.7V3.85L8 1.75Z",
        stroke: "currentColor",
        "stroke-width": "1.25",
        "stroke-dasharray": "2.2 1.6",
        "stroke-linejoin": "round"
      }));
    } else if (kind === "local") {
      tone = "muted";
      defaultTitle = "This machine (local host)";
      svg.appendChild(svgEl("rect", {
        x: "2",
        y: "2.5",
        width: "12",
        height: "8.5",
        rx: "1.5",
        stroke: "currentColor",
        "stroke-width": "1.35"
      }));
      svg.appendChild(svgEl("path", {
        d: "M5.5 13.5H10.5M8 11V13.5",
        stroke: "currentColor",
        "stroke-width": "1.35",
        "stroke-linecap": "round"
      }));
    } else if (kind === "ok") {
      tone = "ok";
      defaultTitle = "Healthy";
      svg.appendChild(svgEl("circle", {
        cx: "8",
        cy: "8",
        r: "6",
        fill: "currentColor",
        "fill-opacity": "0.12",
        stroke: "currentColor",
        "stroke-width": "1.35"
      }));
      svg.appendChild(svgEl("path", {
        d: "M5.4 8.2L7.2 10L10.8 6.3",
        stroke: "currentColor",
        "stroke-width": "1.45",
        "stroke-linecap": "round",
        "stroke-linejoin": "round"
      }));
    } else if (kind === "warn") {
      tone = "warn";
      defaultTitle = "Attention";
      svg.appendChild(svgEl("path", {
        d: "M8 2.1L14.1 13.1C14.3 13.5 14 14 13.5 14H2.5C2 14 1.7 13.5 1.9 13.1L8 2.1Z",
        fill: "currentColor",
        "fill-opacity": "0.14",
        stroke: "currentColor",
        "stroke-width": "1.3",
        "stroke-linejoin": "round"
      }));
      svg.appendChild(svgEl("path", {
        d: "M8 6.2V9.4",
        stroke: "currentColor",
        "stroke-width": "1.45",
        "stroke-linecap": "round"
      }));
      svg.appendChild(svgEl("circle", {
        cx: "8",
        cy: "11.5",
        r: "0.75",
        fill: "currentColor"
      }));
    } else if (kind === "crit") {
      tone = "crit";
      defaultTitle = "Critical";
      svg.appendChild(svgEl("circle", {
        cx: "8",
        cy: "8",
        r: "6",
        fill: "currentColor",
        "fill-opacity": "0.14",
        stroke: "currentColor",
        "stroke-width": "1.35"
      }));
      svg.appendChild(svgEl("path", {
        d: "M8 4.9V8.6",
        stroke: "currentColor",
        "stroke-width": "1.45",
        "stroke-linecap": "round"
      }));
      svg.appendChild(svgEl("circle", {
        cx: "8",
        cy: "11.1",
        r: "0.8",
        fill: "currentColor"
      }));
    } else if (kind === "info") {
      tone = "muted";
      defaultTitle = "Advisory";
      svg.appendChild(svgEl("circle", {
        cx: "8",
        cy: "8",
        r: "6",
        stroke: "currentColor",
        "stroke-width": "1.3"
      }));
      svg.appendChild(svgEl("path", {
        d: "M8 7.3V11",
        stroke: "currentColor",
        "stroke-width": "1.35",
        "stroke-linecap": "round"
      }));
      svg.appendChild(svgEl("circle", {
        cx: "8",
        cy: "5.2",
        r: "0.75",
        fill: "currentColor"
      }));
    } else if (kind === "unknown") {
      tone = "muted";
      defaultTitle = "Unknown";
      svg.appendChild(svgEl("circle", {
        cx: "8",
        cy: "8",
        r: "6",
        stroke: "currentColor",
        "stroke-width": "1.25",
        "stroke-dasharray": "2.2 1.6"
      }));
      svg.appendChild(svgEl("circle", {
        cx: "8",
        cy: "8",
        r: "1.1",
        fill: "currentColor"
      }));
    } else if (kind === "loopback") {
      tone = "ok";
      defaultTitle = "Loopback only";
      svg.appendChild(svgEl("rect", {
        x: "3.2",
        y: "7.2",
        width: "9.6",
        height: "6.4",
        rx: "1.5",
        stroke: "currentColor",
        "stroke-width": "1.3"
      }));
      svg.appendChild(svgEl("path", {
        d: "M5.4 7.2V5.4C5.4 3.9 6.5 2.8 8 2.8C9.5 2.8 10.6 3.9 10.6 5.4V7.2",
        stroke: "currentColor",
        "stroke-width": "1.3",
        "stroke-linecap": "round"
      }));
    } else if (kind === "audio") {
      tone = "muted";
      defaultTitle = "Audio";
      svg.appendChild(svgEl("path", {
        d: "M2.5 6.3H5.1L8.4 3.4V12.6L5.1 9.7H2.5V6.3Z",
        stroke: "currentColor",
        "stroke-width": "1.3",
        "stroke-linejoin": "round"
      }));
      svg.appendChild(svgEl("path", {
        d: "M10.7 5.7C11.5 6.4 11.9 7.2 11.9 8C11.9 8.8 11.5 9.6 10.7 10.3M12.6 4.1C13.8 5.1 14.4 6.5 14.4 8C14.4 9.5 13.8 10.9 12.6 11.9",
        stroke: "currentColor",
        "stroke-width": "1.25",
        "stroke-linecap": "round"
      }));
    } else if (kind === "muted") {
      tone = "warn";
      defaultTitle = "Muted";
      svg.appendChild(svgEl("path", {
        d: "M2.5 6.3H5.1L8.4 3.4V12.6L5.1 9.7H2.5V6.3Z",
        stroke: "currentColor",
        "stroke-width": "1.3",
        "stroke-linejoin": "round"
      }));
      svg.appendChild(svgEl("path", {
        d: "M10.6 6L14 9.4M14 6L10.6 9.4",
        stroke: "currentColor",
        "stroke-width": "1.35",
        "stroke-linecap": "round"
      }));
    } else if (kind === "appearance") {
      tone = "muted";
      defaultTitle = "Appearance";
      svg.appendChild(svgEl("circle", {
        cx: "8",
        cy: "8",
        r: "5.6",
        stroke: "currentColor",
        "stroke-width": "1.3"
      }));
      svg.appendChild(svgEl("path", {
        d: "M8 2.4V13.6C11.1 13.6 13.6 11.1 13.6 8C13.6 4.9 11.1 2.4 8 2.4Z",
        fill: "currentColor",
        "fill-opacity": "0.22"
      }));
    } else if (kind === "clock") {
      tone = "muted";
      defaultTitle = "Clock";
      svg.appendChild(svgEl("circle", {
        cx: "8",
        cy: "8",
        r: "5.7",
        stroke: "currentColor",
        "stroke-width": "1.3"
      }));
      svg.appendChild(svgEl("path", {
        d: "M8 4.8V8.2L10.4 9.6",
        stroke: "currentColor",
        "stroke-width": "1.35",
        "stroke-linecap": "round",
        "stroke-linejoin": "round"
      }));
    } else if (kind === "clipboard") {
      tone = "muted";
      defaultTitle = "Clipboard";
      svg.appendChild(svgEl("rect", {
        x: "3.2",
        y: "3.4",
        width: "9.6",
        height: "10.6",
        rx: "1.5",
        stroke: "currentColor",
        "stroke-width": "1.3"
      }));
      svg.appendChild(svgEl("path", {
        d: "M6 2.2H10V4.4H6V2.2Z",
        fill: "var(--bg)",
        stroke: "currentColor",
        "stroke-width": "1.25",
        "stroke-linejoin": "round"
      }));
    }

    const label = title || defaultTitle;
    const span = el("span", {
      class: `meta-icon ${tone}${compact ? " compact" : ""}`,
      title: label,
      "aria-label": label,
      role: "img"
    });
    span.appendChild(svg);
    return span;
  }

  function buildHealthSignal(healthy, anomalies, { compact = false, healthLabel = "attention" } = {}) {
    const labelLow = String(healthLabel || "").toLowerCase();
    if (healthy && labelLow !== "indeterminate") {
      return buildMetaIcon("ok", { compact, title: "Healthy · 0 anomalies" });
    }
    const count = Number(anomalies || 0);
    const tip = labelLow === "indeterminate"
      ? "indeterminate · incomplete observation coverage"
      : `${healthLabel} · ${count} ${count === 1 ? "anomaly" : "anomalies"}`;
    const node = el("span", {
      class: labelLow === "indeterminate" ? "signal-inline info" : "signal-inline warn",
      title: tip,
      "aria-label": tip
    });
    node.appendChild(buildMetaIcon(labelLow === "indeterminate" ? "info" : "warn", { compact, title: tip }));
    if (count > 0) {
      node.appendChild(el("span", { text: String(count) }));
    } else if (labelLow === "indeterminate") {
      node.appendChild(el("span", { text: "?" }));
    }
    return node;
  }

  function buildCellSignal(text, tone = "", iconKind = "") {
    const node = el("span", { class: tone ? `signal-inline ${tone}` : "signal-inline" });
    if (iconKind) {
      node.appendChild(buildMetaIcon(iconKind, { compact: true, title: text }));
    } else {
      node.appendChild(el("span", { class: "signal-dot", "aria-hidden": "true" }));
    }
    node.appendChild(el("span", { text }));
    return node;
  }

  function buildTrustIndicator(trust, { compact = false, httpsUrl = "", withLabel = false } = {}) {
    const norm = String(trust || "").toLowerCase();
    if (withLabel) {
      if (norm === "verified") {
        return buildCellSignal("verified", "ok", "verified");
      }
      if (norm === "local") {
        return buildCellSignal("local", "", "local");
      }
      return buildCellSignal("ambient", "", "ambient");
    }

    if (norm === "verified") {
      const tip = httpsUrl
        ? `Verified host identity (signed mesh roster · ${httpsUrl})`
        : "Verified host identity (signed mesh roster)";
      return buildMetaIcon("verified", { compact, title: tip });
    }
    if (norm === "local") {
      return compact ? null : buildMetaIcon("local", { compact });
    }
    return buildMetaIcon("ambient", { compact });
  }

  function explainStatusTone(status) {
    const low = String(status || "").toLowerCase();
    if (["ok", "up", "listening", "resolved", "healthy", "active", "verified", "found"].includes(low)) {
      return "ok";
    }
    if (["missing", "down", "error", "unreachable", "failed", "crashed", "blocked"].includes(low)) {
      return "crit";
    }
    if (["degraded", "warn", "warning", "ambient", "partial", "unknown", "skipped"].includes(low)) {
      return "warn";
    }
    return "";
  }

  // ---------------------------- App State ----------------------------------

  const state = {
    view: "cards",
    settingsSection: "screen",
    offline: false,
    activeFetches: 0,
    manifest: null,
    overview: null,
    thisRollup: null,
    thisCard: null,
    thisDoctor: null,
    lanPeers: [],
    lanAvailable: true,
    koi: null,
    policyState: null, // { policy, read_only_clamp, locked, effective_read_only, caller_ring, policy_path }
    policyError: null,
    policyBusy: false,
    readOnlyClamp: false,
    locked: false,
    readOnly: false,
    lockBusy: false,
    codecInfo: null, // { descriptor, stats, display_encoders }
    codecError: null,
    codecLoading: false,

    // Cards view state
    selectedMachine: "this", // "this" | "all" | "peer:<id>" | "uninstrumented:<name>"
    machineFilter: "",
    uninstrumentedOpen: false,
    activeSublens: "overview", // overview | operations | packages | controls | console | devices | services | processes | sockets | diff
    peerCache: new Map(), // peerId -> { doctor, rollup, lenses: Map, controls, operations, packages, console, lastDiff, lastSnapshot }
    thisLenses: new Map(), // domain -> response
    thisControls: null, // { loading, error, capabilities, audio, playbackDevices, recordingDevices, appearance, clock, clipboardMimes, lastReceipt }
    thisOperations: null, // { loading, loaded, error, power, session, substrate, update, wolCache, activeAction, lastReceipt }
    thisPackages: null, // { loading, loaded, error, managers, packages, updates, filter, tab, upgradeDrawerOpen, busy, receipt }
    fleetUpdate: {
      open: false,
      scope: "all",
      busy: false,
      lastCmd: "",
      lastDryRun: true,
      result: null,
      error: null
    },
    wolCache: [],
    wolCacheLoaded: false,
    wolCacheLoading: false,
    wolUninstrumentedStatus: new Map(), // machineName -> { busy, receipt }
    thisSnapshot: null,
    thisDiff: null,
    fleetQueryOutput: null,
    fleetQueryMeta: "",
    fleetQueryError: null,
    workloadProfile: "inference",
    workloadVram: "12GiB",
    workloadRam: "16GiB",
    workloadDuration: "",
    workloadLoading: false,
    workloadReport: null,
    workloadError: null,
    fleetWall: {
      tiles: new Map(), // targetKey -> { loading, tile, error, fetchedAt }
      loadedOnce: false,
      loading: false,
      autoRefresh: false,
      timer: null,
      generation: 0,
      lastUpdatedAt: 0
    },

    // Workbench view state
    domainFilter: "",
    expandedDomain: null,
    domainSchemas: new Map(), // domain -> DomainDescriptor
    wbMode: "table", // table | json | schema
    wbLastData: null,
    wbLastError: null,
    watchOpen: false,
    sseSource: null,
    sseFrames: [],

    // Connect view state
    selectedClient: "antigravity"
  };

  let settingsCtrl = null;
  let toastTimer = null;

  // Demand-activated async update job poller (2.5s only while job is checking/downloading/applying; 0% idle load)
  const updatePollState = {
    timer: null,
    machineKey: null,
    inFlight: false
  };

  // Demand-activated Audio Spectrum Visualizer state (0% CPU while idle)
  const spectrumState = {
    es: null,
    raf: null,
    active: false,
    bins: 24,
    layout: "mono",
    devicePath: "playback.spectrum",
    current: [],
    peaks: [],
    left: [],
    right: [],
    leftPeaks: [],
    rightPeaks: [],
    channels: new Map(),
    lastFrame: null,
    lastFrameTs: 0,
    lastRafTs: 0,
    beatUntil: 0,
    beatVisualOn: false,
    canvas: null,
    readoutEl: null,
    panelEl: null,
    stageEl: null,
    dotEl: null,
    statusEl: null,
    toggleBtn: null
  };

  // Demand-activated Cards Console Lens SSE state (0% idle load)
  const cardsConsoleState = {
    es: null,
    active: false,
    vtId: "",
    diffsTotal: 0,
    buffer: null,
    vts: [],
    vtsLoaded: false,
    vtsLoading: false,
    loading: false,
    loaded: false,
    errorInfo: null,
    statusLabel: "IDLE",
    termHostEl: null,
    statusBarEl: null,
    dotEl: null,
    statusBadgeEl: null,
    toggleBtn: null,
    pngLink: null,
    copyBtn: null
  };

  // ---------------------------- Shared ANSI 16-Color Console Renderer ------

  function buildConsoleReadUrl(vtId) {
    const clean = String(vtId || "").trim();
    const cmd = (!clean || clean === "active") ? "console.screen" : `console[${clean}].screen`;
    return `/api/v1/s2?c=${encodeURIComponent(cmd)}`;
  }

  function buildConsolePngUrl(vtId) {
    const clean = String(vtId || "").trim();
    const cmd = (!clean || clean === "active")
      ? "get console.screen as image/png"
      : `get console[${clean}].screen as image/png`;
    return `/api/v1/s2?c=${encodeURIComponent(cmd)}`;
  }

  function buildConsoleWatchUrl(vtId, cadence = "250ms") {
    const clean = String(vtId || "").trim();
    const target = (!clean || clean === "active") ? "console.screen" : `console[${clean}].screen`;
    const cmd = cadence ? `watch ${target} every ${cadence}` : `watch ${target}`;
    return `/api/v1/s2?c=${encodeURIComponent(cmd)}`;
  }

  function classifyConsoleError(err) {
    const kind = String(err?.kind || err?.code || "").toLowerCase();
    const msg = String(err?.error || err?.message || (typeof err === "string" ? err : "") || "").trim();
    const hint = String(err?.hint || "").trim();
    const combined = `${kind} ${msg} ${hint}`.toLowerCase();

    if (kind === "policy_denied" || isPolicyDenialError(msg, kind)) {
      return {
        category: "policy",
        statusLabel: "LOCAL-ONLY",
        title: "Local-only privacy ring (policy_denied)",
        message: "system.console defaults to TrustRing::Local to protect local login and terminal sessions.",
        detail: msg || hint
      };
    }

    if (
      combined.includes("priv-tty-console") ||
      combined.includes("tty group") ||
      combined.includes("usermod") ||
      combined.includes("permission denied") ||
      combined.includes("eacces") ||
      (combined.includes("tty") && combined.includes("privilege")) ||
      (combined.includes("/dev/vcs") && (combined.includes("denied") || combined.includes("readable") || combined.includes("permission") || combined.includes("group")))
    ) {
      return {
        category: "permission",
        statusLabel: "PERMISSION NEEDED",
        title: "TTY console privilege needed (priv-tty-console)",
        message: "Add your user to the `tty` group (or inspect privileges with s2 setup) to read Linux virtual consoles (/dev/vcsa + /dev/vcsu).",
        detail: msg || hint,
        commands: [
          "s2 setup privileges plan",
          "sudo usermod -aG tty $USER"
        ]
      };
    }

    if (
      kind === "capability_unavailable" ||
      combined.includes("no kernel virtual console") ||
      combined.includes("not supported") ||
      combined.includes("unsupported") ||
      combined.includes("windows") ||
      combined.includes("freebsd") ||
      combined.includes("vt(4)") ||
      combined.includes("unavailable")
    ) {
      return {
        category: "unsupported",
        statusLabel: "UNSUPPORTED",
        title: "Text-mode virtual consoles unavailable",
        message: "No kernel virtual consoles on this OS (available on Linux hosts via /dev/vcsa+/dev/vcsu).",
        detail: msg || hint
      };
    }

    return {
      category: "error",
      statusLabel: "ERROR",
      title: "Console read failed",
      message: msg || "Unable to read text-mode console.",
      detail: hint
    };
  }

  function normalizeConsoleBuffer(raw) {
    const src = raw && typeof raw === "object" ? raw : {};
    const lines = Array.isArray(src.lines) ? src.lines.map((l) => String(l ?? "")) : [];
    const ansiLines = Array.isArray(src.ansi_lines) ? src.ansi_lines.map((l) => String(l ?? "")) : [];
    const rowCount = Math.max(Number(src.rows || 0), lines.length, ansiLines.length);
    while (lines.length < rowCount) lines.push("");
    while (ansiLines.length < rowCount) ansiLines.push(lines[ansiLines.length] || "");

    return {
      id: String(src.id || "tty1"),
      index: Number(src.index || 0),
      active: src.active !== false,
      cols: Number(src.cols || 80),
      rows: rowCount,
      cursor_x: Math.max(0, Number(src.cursor_x ?? 0)),
      cursor_y: Math.max(0, Number(src.cursor_y ?? 0)),
      unicode: Boolean(src.unicode),
      has_color: Boolean(src.has_color) || ansiLines.some((l) => l.includes("\x1b[")),
      lines,
      ansi_lines: ansiLines,
      observed_at_ms: Number(src.observed_at_ms || 0),
      seq: Number(src.seq || 0)
    };
  }

  function applyConsoleDiff(existingState, diffEvent) {
    const ev = diffEvent && typeof diffEvent === "object" ? diffEvent : {};
    const buf = existingState
      ? existingState
      : normalizeConsoleBuffer({
          id: ev.id || "tty1",
          cols: ev.cols || 80,
          rows: ev.rows || 0,
          cursor_x: ev.cursor_x ?? 0,
          cursor_y: ev.cursor_y ?? 0,
          unicode: true,
          has_color: false,
          lines: [],
          ansi_lines: [],
          observed_at_ms: ev.timestamp_ms || Date.now()
        });

    const prevId = buf.id;
    const prevRows = buf.rows;
    const prevCursorX = buf.cursor_x;
    const prevCursorY = buf.cursor_y;

    if (ev.id) buf.id = String(ev.id);
    if (Number.isFinite(Number(ev.cols)) && Number(ev.cols) > 0) buf.cols = Number(ev.cols);
    const nextRows = Number.isFinite(Number(ev.rows)) && Number(ev.rows) > 0
      ? Number(ev.rows)
      : buf.rows;
    buf.cursor_x = Math.max(0, Number(ev.cursor_x ?? buf.cursor_x ?? 0));
    buf.cursor_y = Math.max(0, Number(ev.cursor_y ?? buf.cursor_y ?? 0));
    buf.observed_at_ms = Number(ev.timestamp_ms || Date.now());
    buf.seq = Number(ev.seq ?? (buf.seq + 1));

    const changed = Array.isArray(ev.changed_lines) ? ev.changed_lines : [];
    const needFull = Boolean(ev.full) || !existingState || prevRows !== nextRows || prevId !== buf.id;

    if (needFull) {
      let maxRow = nextRows;
      for (const item of changed) {
        const r = Number(item?.row);
        if (Number.isInteger(r) && r + 1 > maxRow) maxRow = r + 1;
      }
      buf.rows = maxRow;
      buf.lines = new Array(maxRow).fill("");
      buf.ansi_lines = new Array(maxRow).fill("");
      buf.has_color = false;
      for (const item of changed) {
        const r = Number(item?.row);
        if (!Number.isInteger(r) || r < 0) continue;
        const text = typeof item.text === "string" ? item.text : "";
        const ansi = typeof item.ansi === "string" ? item.ansi : text;
        buf.lines[r] = text;
        buf.ansi_lines[r] = ansi;
        if (ansi.includes("\x1b[")) buf.has_color = true;
      }
      return { state: buf, full: true, dirtyRows: null };
    }

    const dirtyRows = new Set();
    if (prevCursorX !== buf.cursor_x || prevCursorY !== buf.cursor_y) {
      if (prevCursorY >= 0 && prevCursorY < buf.rows) dirtyRows.add(prevCursorY);
      if (buf.cursor_y >= 0 && buf.cursor_y < buf.rows) dirtyRows.add(buf.cursor_y);
    }

    for (const item of changed) {
      const r = Number(item?.row);
      if (!Number.isInteger(r) || r < 0) continue;
      while (buf.lines.length <= r) buf.lines.push("");
      while (buf.ansi_lines.length <= r) buf.ansi_lines.push("");
      if (r + 1 > buf.rows) buf.rows = r + 1;
      const text = typeof item.text === "string" ? item.text : "";
      const ansi = typeof item.ansi === "string" ? item.ansi : text;
      buf.lines[r] = text;
      buf.ansi_lines[r] = ansi;
      if (ansi.includes("\x1b[")) buf.has_color = true;
      dirtyRows.add(r);
    }

    return { state: buf, full: false, dirtyRows };
  }

  function parseAnsiLineSegments(ansiLine, plainLine) {
    const raw = typeof ansiLine === "string" && ansiLine.length > 0
      ? ansiLine
      : String(plainLine ?? "");
    if (!raw) return [];

    // Safe SGR parser: splits on ANSI CSI escape sequences without ever touching innerHTML.
    const csiRe = /\x1b\[([0-9;?]*)([A-Za-z])/g;
    const segments = [];
    let fg = null;
    let bg = null;
    let bold = false;
    let lastIndex = 0;
    let match;

    while ((match = csiRe.exec(raw)) !== null) {
      if (match.index > lastIndex) {
        segments.push({ text: raw.slice(lastIndex, match.index), fg, bg, bold });
      }
      if (match[2] === "m") {
        const paramStr = match[1];
        const codes = paramStr === "" ? [0] : paramStr.split(";").map((s) => Number(s || 0));
        for (const code of codes) {
          if (code === 0) {
            fg = null;
            bg = null;
            bold = false;
          } else if (code === 1) {
            bold = true;
          } else if (code === 22) {
            bold = false;
          } else if ((code >= 30 && code <= 37) || (code >= 90 && code <= 97)) {
            fg = code;
          } else if (code === 39) {
            fg = null;
          } else if ((code >= 40 && code <= 47) || (code >= 100 && code <= 107)) {
            bg = code;
          } else if (code === 49) {
            bg = null;
          }
        }
      }
      lastIndex = csiRe.lastIndex;
    }

    if (lastIndex < raw.length) {
      segments.push({ text: raw.slice(lastIndex), fg, bg, bold });
    }
    return segments;
  }

  function ansiSegmentClassName(seg) {
    const cls = [];
    if (seg.bold) cls.push("ansi-bold");
    if (seg.fg !== null) cls.push(`ansi-fg-${seg.fg}`);
    if (seg.bg !== null) cls.push(`ansi-bg-${seg.bg}`);
    return cls.join(" ");
  }

  function appendAnsiSpan(parent, text, cls) {
    if (!text) return;
    if (cls) {
      const span = document.createElement("span");
      span.className = cls;
      span.textContent = text;
      parent.appendChild(span);
    } else {
      parent.appendChild(document.createTextNode(text));
    }
  }

  function buildAnsiTerminalLineNode(rowIndex, ansiLine, plainLine, cursorX, cursorY, cols, showCursor) {
    const lineEl = document.createElement("div");
    lineEl.className = "console-term-line";
    lineEl.setAttribute("data-row", String(rowIndex));

    const segments = parseAnsiLineSegments(ansiLine, plainLine);
    const hasCursor = Boolean(showCursor) && rowIndex === cursorY;
    const clampedCursorX = Math.max(0, Math.min(Number(cursorX || 0), Math.max(Number(cols || 80), 256)));

    if (!hasCursor) {
      if (segments.length === 0) {
        lineEl.textContent = "\u00a0";
        return lineEl;
      }
      let hasAnyText = false;
      for (const seg of segments) {
        if (!seg.text) continue;
        hasAnyText = true;
        appendAnsiSpan(lineEl, seg.text, ansiSegmentClassName(seg));
      }
      if (!hasAnyText) lineEl.textContent = "\u00a0";
      return lineEl;
    }

    // Cursor is on this line — split by Unicode code points so cursor lands on exact cell
    let col = 0;
    let cursorPlaced = false;
    for (const seg of segments) {
      if (!seg.text) continue;
      const chars = Array.from(seg.text);
      const segStart = col;
      const segEnd = col + chars.length;
      const cls = ansiSegmentClassName(seg);

      if (!cursorPlaced && clampedCursorX >= segStart && clampedCursorX < segEnd) {
        const rel = clampedCursorX - segStart;
        const before = chars.slice(0, rel).join("");
        const ch = chars[rel] || " ";
        const after = chars.slice(rel + 1).join("");
        appendAnsiSpan(lineEl, before, cls);
        const curSpan = document.createElement("span");
        curSpan.className = cls ? `console-cursor ${cls}` : "console-cursor";
        curSpan.textContent = ch;
        lineEl.appendChild(curSpan);
        appendAnsiSpan(lineEl, after, cls);
        cursorPlaced = true;
      } else {
        appendAnsiSpan(lineEl, seg.text, cls);
      }
      col = segEnd;
    }

    if (!cursorPlaced) {
      if (clampedCursorX > col) {
        lineEl.appendChild(document.createTextNode(" ".repeat(clampedCursorX - col)));
      }
      const curSpan = document.createElement("span");
      curSpan.className = "console-cursor";
      curSpan.textContent = " ";
      lineEl.appendChild(curSpan);
    }

    return lineEl;
  }

  function renderAnsiConsoleTerminal(container, consoleState, opts = {}) {
    if (!container) return null;
    const buf = consoleState ? consoleState : normalizeConsoleBuffer({});
    const compact = Boolean(opts.compact);
    const showCursor = opts.showCursor !== false;
    const rowCount = Math.max(buf.rows || 0, (buf.lines || []).length, (buf.ansi_lines || []).length);
    const patchRows = opts.patchRows instanceof Set ? opts.patchRows : null;

    const existing = container._consoleTermMeta;
    if (
      patchRows &&
      existing &&
      existing.root &&
      existing.root.parentNode === container &&
      existing.rowNodes.length === rowCount &&
      existing.compact === compact
    ) {
      for (const r of patchRows) {
        if (r < 0 || r >= rowCount) continue;
        const nextLine = buildAnsiTerminalLineNode(
          r,
          buf.ansi_lines ? buf.ansi_lines[r] : "",
          buf.lines ? buf.lines[r] : "",
          buf.cursor_x,
          buf.cursor_y,
          buf.cols,
          showCursor
        );
        const prevNode = existing.rowNodes[r];
        if (prevNode && prevNode.parentNode === existing.root) {
          existing.root.replaceChild(nextLine, prevNode);
        }
        existing.rowNodes[r] = nextLine;
      }
      return existing.root;
    }

    const prevScrollTop = existing?.root?.parentNode === container ? existing.root.scrollTop : 0;
    const prevScrollLeft = existing?.root?.parentNode === container ? existing.root.scrollLeft : 0;

    clearNode(container);
    const term = document.createElement("div");
    term.className = compact ? "console-terminal compact" : "console-terminal";
    term.setAttribute("role", "region");
    term.setAttribute("aria-label", `Virtual console ${buf.id || "tty"}`);

    const rowNodes = [];
    if (rowCount === 0) {
      const emptyLine = document.createElement("div");
      emptyLine.className = "console-term-line";
      emptyLine.textContent = "(empty console buffer)";
      term.appendChild(emptyLine);
    } else {
      const frag = document.createDocumentFragment();
      for (let r = 0; r < rowCount; r += 1) {
        const lineNode = buildAnsiTerminalLineNode(
          r,
          buf.ansi_lines ? buf.ansi_lines[r] : "",
          buf.lines ? buf.lines[r] : "",
          buf.cursor_x,
          buf.cursor_y,
          buf.cols,
          showCursor
        );
        rowNodes.push(lineNode);
        frag.appendChild(lineNode);
      }
      term.appendChild(frag);
    }

    container.appendChild(term);
    if (prevScrollTop) term.scrollTop = prevScrollTop;
    if (prevScrollLeft) term.scrollLeft = prevScrollLeft;
    container._consoleTermMeta = { root: term, rowNodes, compact };
    return term;
  }

  function getConsolePlainText(consoleState) {
    if (!consoleState || !Array.isArray(consoleState.lines)) return "";
    return consoleState.lines.join("\n");
  }

  function renderConsoleStatusBar(statusBarEl, consoleState, extra = {}) {
    if (!statusBarEl) return;
    clearNode(statusBarEl);
    if (!consoleState) {
      statusBarEl.appendChild(el("span", { text: extra.idleText || "No console frame captured yet" }));
      return;
    }
    const left = el("span", { class: "console-statusbar-group" },
      el("span", null, "VT ", el("strong", { text: consoleState.id || "tty1" })),
      el("span", { text: `${consoleState.cols || 0}×${consoleState.rows || 0}` }),
      el("span", { text: `cursor (${consoleState.cursor_x ?? 0}, ${consoleState.cursor_y ?? 0})` }),
      el("span", { text: consoleState.has_color ? "16-color ANSI" : "plain text" }),
      consoleState.unicode ? el("span", { text: "UTF-8" }) : null
    );

    const rightItems = [];
    if (typeof extra.diffsTotal === "number" && extra.diffsTotal > 0) {
      rightItems.push(el("span", { text: `${extra.diffsTotal} ${extra.diffsTotal === 1 ? "diff" : "diffs"}` }));
    }
    if (extra.fpsText) {
      rightItems.push(el("span", { text: extra.fpsText }));
    }
    if (consoleState.observed_at_ms > 0) {
      rightItems.push(el("span", { text: formatClockHms(new Date(consoleState.observed_at_ms)) }));
    }
    const right = el("span", { class: "console-statusbar-group" }, rightItems);
    statusBarEl.appendChild(left);
    statusBarEl.appendChild(right);
  }

  function buildConsoleCalloutNode(errInfo, opts = {}) {
    const info = errInfo && errInfo.category ? errInfo : classifyConsoleError(errInfo);
    const toneClass = info.category === "permission" || info.category === "policy"
      ? "is-amber"
      : info.category === "unsupported"
        ? "is-muted"
        : "is-error";

    const box = el("div", { class: `console-callout ${toneClass}` },
      el("div", { class: "console-callout-title", text: info.title }),
      el("p", { class: "console-callout-body", text: info.message })
    );

    if (Array.isArray(info.commands) && info.commands.length > 0) {
      const cmdRow = el("div", { class: "console-callout-cmds" });
      for (const cmd of info.commands) {
        cmdRow.appendChild(el("span", { class: "console-callout-cmd" },
          el("code", { text: cmd }),
          el("button", {
            class: "link-button",
            type: "button",
            text: "Copy",
            on: { click: () => copyText(cmd, "Copied command") }
          })
        ));
      }
      box.appendChild(cmdRow);
    }

    if (info.category === "policy" && opts.allowPolicyLink) {
      box.appendChild(el("div", { class: "console-callout-cmds" },
        el("button", {
          class: "link-button",
          type: "button",
          text: "Open Settings → Policy",
          on: {
            click: () => {
              navigate("settings");
              switchSettingsSection("policy");
            }
          }
        })
      ));
    }

    if (info.detail && info.detail !== info.message) {
      box.appendChild(el("div", { class: "console-callout-detail", text: info.detail }));
    }

    return box;
  }

  // ---------------------------- Toast & Clipboard --------------------------

  function showToast(message, isError = false) {
    const host = $("notices");
    if (!host) return;
    clearNode(host);
    const toast = el("div", {
      class: isError ? "toast error" : "toast",
      role: isError ? "alert" : "status",
      text: message
    });
    host.appendChild(toast);
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => clearNode(host), 3200);
  }

  async function copyText(text, label = "Copied to clipboard") {
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(text);
      } else {
        const ta = el("textarea", {
          style: { position: "fixed", opacity: "0", pointerEvents: "none" }
        });
        ta.value = text;
        document.body.appendChild(ta);
        ta.select();
        document.execCommand("copy");
        document.body.removeChild(ta);
      }
      showToast(label);
    } catch (_) {
      showToast("Clipboard access unavailable in this browser context", true);
    }
  }

  // ---------------------------- Lamp & Top Ribbon --------------------------

  function updateLampAndRibbon() {
    const body = document.body;
    body.classList.remove(
      "runtime-ready",
      "runtime-working",
      "runtime-attention",
      "runtime-critical",
      "runtime-offline"
    );

    const anoms = Number(state.thisDoctor?.anomaly_count ?? state.thisCard?.anomalies ?? 0);
    const hasCritical = (state.thisDoctor?.findings || []).some(
      (f) => String(f.severity || "").toLowerCase() === "critical"
    );
    const wordEl = $("state-word");

    if (state.sseSource || spectrumState.active || cardsConsoleState.active || hasAnyLiveStreamActive()) {
      body.classList.add("runtime-working");
      wordEl.textContent = "Watching";
    } else if (state.activeFetches > 0) {
      body.classList.add("runtime-working");
      wordEl.textContent = state.thisRollup ? "Working" : "Loading";
    } else if (state.offline) {
      body.classList.add("runtime-offline");
      wordEl.textContent = "Offline";
    } else if (anoms > 0) {
      body.classList.add(hasCritical ? "runtime-critical" : "runtime-attention");
      wordEl.textContent = "Attention";
    } else {
      body.classList.add("runtime-ready");
      wordEl.textContent = "Ready";
    }

    // Inline mono facts
    const hostEl = $("fact-host");
    const lanEl = $("fact-lan");
    const anomsEl = $("fact-anoms");
    const svcEl = $("fact-services");

    if (state.thisRollup || state.thisCard) {
      const hostname = state.thisRollup?.hostname || state.thisCard?.id || "this";
      hostEl.textContent = hostname;
      hostEl.hidden = false;

      const peerCount = state.lanPeers.length;
      lanEl.textContent = `${peerCount} LAN ${peerCount === 1 ? "card" : "cards"}`;
      lanEl.hidden = false;

      anomsEl.textContent = anoms === 0
        ? "0 anomalies"
        : `${anoms} ${anoms === 1 ? "anomaly" : "anomalies"}`;
      anomsEl.hidden = false;

      if (state.thisRollup) {
        svcEl.textContent = `${state.thisRollup.services_up}/${state.thisRollup.services_total} services up`;
        svcEl.hidden = false;
      } else {
        svcEl.hidden = true;
      }
    } else if (state.offline) {
      hostEl.textContent = "Daemon unreachable";
      lanEl.hidden = true;
      anomsEl.hidden = true;
      svcEl.hidden = true;
    }

    // Mode chip (forced --read-only clamp vs localhost-only runtime safety lock)
    const modeChip = $("mode-chip");
    if (modeChip && (state.manifest || state.policyState)) {
      const remoteCaller = Boolean(
        state.policyState?.caller_ring && state.policyState.caller_ring !== "local"
      );
      if (state.readOnlyClamp) {
        modeChip.dataset.mode = "ro-forced";
        modeChip.textContent = "Read-only (forced)";
        modeChip.disabled = true;
        modeChip.title = "Started with --read-only clamp — mutations cannot be enabled at runtime";
      } else if (state.locked) {
        modeChip.dataset.mode = "locked";
        modeChip.textContent = "Locked (ro)";
        modeChip.disabled = state.lockBusy || remoteCaller;
        modeChip.title = remoteCaller
          ? "Safety lock engaged — unlock from localhost only"
          : "Safety lock engaged — click to unlock live read-write mode (localhost only)";
      } else {
        modeChip.dataset.mode = "rw";
        modeChip.textContent = "Live (rw)";
        modeChip.disabled = state.lockBusy || remoteCaller;
        modeChip.title = remoteCaller
          ? "Live read-write mode — safety lock can only be toggled from localhost"
          : "Live read-write mode — click to engage safety lock (blocks mutations)";
      }
      modeChip.hidden = false;
    }

    // Trusted mesh space chip
    const koiChip = $("koi-chip");
    if (koiChip) {
      if (state.koi?.connected) {
        const spaceLabel = formatKoiSpaceLabel(state.koi);
        clearNode(koiChip);
        koiChip.appendChild(buildMetaIcon("verified", { compact: true, title: spaceLabel }));
        koiChip.appendChild(document.createTextNode(spaceLabel));
        const httpsUrl = safeHttpUrl(state.koi.s2_https_url);
        if (httpsUrl) {
          koiChip.href = httpsUrl;
          koiChip.target = "_blank";
          koiChip.rel = "noopener noreferrer";
          koiChip.title = `Open trusted HTTPS console (${httpsUrl})`;
          koiChip.onclick = null;
        } else {
          koiChip.href = "#connect";
          koiChip.removeAttribute("target");
          koiChip.removeAttribute("rel");
          koiChip.title = `Mesh space ${spaceLabel} — view connection details`;
          koiChip.onclick = (ev) => {
            ev.preventDefault();
            state.selectedClient = "koi-mcp";
            renderConnectView();
            navigate("connect");
          };
        }
        koiChip.hidden = false;
      } else {
        koiChip.hidden = true;
      }
    }
  }

  // ---------------------------- Network Layer ------------------------------

  async function apiJson(url, opts = {}) {
    const controller = new AbortController();
    const timeoutMs = opts.timeoutMs || 15000;
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    state.activeFetches += 1;
    updateLampAndRibbon();
    try {
      const res = await fetch(url, {
        ...opts,
        signal: controller.signal,
        headers: {
          Accept: "application/json",
          ...(opts.headers || {})
        }
      });
      const data = await res.json().catch(() => ({
        error: `Invalid JSON response (HTTP ${res.status})`,
        kind: "client"
      }));
      if (!res.ok) throw data;
      state.offline = false;
      return data;
    } catch (err) {
      if (err && err.name === "AbortError") {
        throw { kind: "timeout", error: `Request timed out after ${timeoutMs}ms` };
      }
      if (err instanceof TypeError) {
        state.offline = true;
        throw { kind: "offline", error: "Unable to reach the S² web daemon" };
      }
      throw err;
    } finally {
      clearTimeout(timer);
      state.activeFetches = Math.max(0, state.activeFetches - 1);
      updateLampAndRibbon();
    }
  }

  async function bootstrap() {
    const results = await Promise.allSettled([
      apiJson("/", { headers: { Accept: "application/json" } }),
      s2Get("describe"),
      s2Get("this"),
      s2Get("card"),
      s2Get("doctor"),
      s2Get("peer.inventory"),
      apiJson("/api/v1/koi"),
      apiJson("/api/v1/policy"),
      apiJson("/api/v1/codec")
    ]);

    if (results[0].status === "fulfilled") state.manifest = results[0].value;
    if (results[1].status === "fulfilled") state.overview = results[1].value;
    if (results[2].status === "fulfilled") state.thisRollup = results[2].value;
    if (results[3].status === "fulfilled") {
      state.thisCard = results[3].value;
      // WinGet cannot pin dependency closure. Scope the preview explicitly to Windows Update.
      const chip = document.querySelector("#wb-presets [data-windows-cmd]");
      if (chip && state.thisCard?.os === "windows") {
        chip.dataset.cmd = chip.dataset.windowsCmd;
        chip.textContent = "Preview Windows Update (WUA)";
      }
    }
    if (results[4].status === "fulfilled") state.thisDoctor = results[4].value;

    if (results[5].status === "fulfilled" && Array.isArray(results[5].value?.rows)) {
      state.lanPeers = results[5].value.rows;
      state.lanAvailable = true;
    } else {
      state.lanPeers = [];
      state.lanAvailable = false;
    }

    if (results[6].status === "fulfilled" && results[6].value && typeof results[6].value === "object") {
      state.koi = results[6].value;
    } else {
      state.koi = null;
    }

    if (results[7].status === "fulfilled" && results[7].value && typeof results[7].value === "object") {
      applyPolicyResponse(results[7].value);
      state.policyError = null;
    } else {
      syncSafetyLockState();
      if (results[7].status === "rejected") {
        state.policyError = results[7].reason?.error || null;
      }
    }

    if (results[8].status === "fulfilled" && results[8].value && typeof results[8].value === "object") {
      state.codecInfo = results[8].value;
      state.codecError = null;
    } else {
      state.codecInfo = null;
      state.codecError = results[8]?.reason?.error || null;
    }

    const allFailed = results.slice(0, 8).every((r) => r.status === "rejected");
    state.offline = allFailed;

    updateLampAndRibbon();
    renderCardsRail();
    renderCardsPane();
    renderWorkbenchRail();
    renderConnectView();
    renderDaemonSettings();
    renderSettingsPolicy();
    renderAboutFacts();
    if (liveState.mounted) {
      updateLiveScreenFoot();
    }

    // Preload default schema for Workbench
    if (state.overview?.domains?.length && !state.expandedDomain) {
      const def = state.overview.domains.find((d) => d.domain === "system.service.inventory")?.domain
        || state.overview.domains[0].domain;
      loadDomainSchema(def, false);
    }
  }

  // ---------------------------- Navigation ---------------------------------

  function navigate(viewName, updateHash = true) {
    const target = VIEWS.includes(viewName) ? viewName : "cards";
    if (target !== "cards") {
      leaveTransitions();
      stopSpectrum();
      stopCardsConsoleStream();
      stopUpdateJobPoll();
      stopFleetWallAutoRefresh();
    }
    if (target !== "live") {
      stopAllLiveStreams();
    }
    state.view = target;

    for (const btn of document.querySelectorAll(".tabs .tab")) {
      const active = btn.dataset.view === target;
      btn.classList.toggle("active", active);
      if (active) btn.setAttribute("aria-current", "page");
      else btn.removeAttribute("aria-current");
    }

    for (const sec of document.querySelectorAll(".view")) {
      sec.classList.toggle("active", sec.dataset.page === target);
    }

    if (updateHash && window.location.hash !== `#${target}`) {
      history.replaceState(null, "", `#${target}`);
    }

    if (target === "live") {
      onEnterLiveView();
    } else if (target === "ask") {
      const askInput = $("ask-query");
      if (askInput) {
        askInput.focus();
      }
    }
  }

  function readHashView() {
    const raw = (window.location.hash || "").replace(/^#/, "").toLowerCase();
    return VIEWS.includes(raw) ? raw : "cards";
  }

  function switchSettingsSection(sectionName) {
    state.settingsSection = sectionName;
    for (const btn of document.querySelectorAll("[data-settings-section]")) {
      const active = btn.dataset.settingsSection === sectionName;
      btn.classList.toggle("active", active);
      if (active) btn.setAttribute("aria-current", "true");
      else btn.removeAttribute("aria-current");
    }
    for (const sec of document.querySelectorAll(".settings-section")) {
      sec.hidden = sec.dataset.section !== sectionName;
    }
    if (sectionName === "policy") {
      loadPolicyState();
    } else if (sectionName === "daemon") {
      loadCodecInfo();
    }
  }

  // ---------------------------- Shared Table Renderer ----------------------

  function renderExpandableTable(rows, opts = {}) {
    const {
      emptyMessage = "No matching rows.",
      domain = "",
      targetPrefix = "",
      caption = "Query results"
    } = opts;

    if (!Array.isArray(rows) || rows.length === 0) {
      return el("p", { class: "muted-note", text: emptyMessage });
    }

    const cols = [];
    const seen = new Set();
    for (const row of rows) {
      if (row && typeof row === "object" && !Array.isArray(row)) {
        for (const k of Object.keys(row)) {
          if (!seen.has(k)) {
            seen.add(k);
            cols.push(k);
          }
        }
      }
    }

    // Prioritize high-signal columns when rows are wide
    const preferredOrder = [
      "id", "trust", "name", "status", "health", "category", "exposure", "port", "protocol",
      "state", "pid", "working_set_mb", "dependents_running", "bus", "binding",
      "os", "arch", "dram_mb", "vram_mb", "anomalies"
    ];
    cols.sort((a, b) => {
      const ia = preferredOrder.indexOf(a);
      const ib = preferredOrder.indexOf(b);
      if (ia === -1 && ib === -1) return 0;
      if (ia === -1) return 1;
      if (ib === -1) return -1;
      return ia - ib;
    });

    const visibleCols = cols.slice(0, 6);
    const tbody = el("tbody");

    rows.forEach((row) => {
      const isBottlenecked = Boolean(
        row?.bus?.bottlenecked || row?.["bus.bottlenecked"] === true
      );
      const tr = el("tr", {
        class: isBottlenecked ? "data-row bottlenecked" : "data-row",
        tabindex: "0",
        "aria-expanded": "false"
      });

      for (const col of visibleCols) {
        const val = row[col];
        const td = el("td");

        if (col === "bus" && val && typeof val === "object") {
          const speed = val.negotiated_mbps != null && val.rated_mbps != null
            ? `${val.negotiated_mbps}/${val.rated_mbps} Mbps`
            : val.family || "bus";
          if (val.bottlenecked) {
            td.appendChild(buildCellSignal(`bottleneck · ${speed}`, "warn", "warn"));
          } else {
            td.textContent = `${val.family || ""} ${speed}`.trim();
          }
        } else if (col === "status" || col === "health") {
          const low = String(val || "").toLowerCase();
          const cls = (low === "up" || low === "ok" || low === "running" || low === "healthy")
            ? "ok"
            : (low === "down" || low === "stopped" || low === "degraded" || low === "attention")
              ? "warn"
              : (low === "crashed" || low === "critical" || low === "failed")
                ? "crit"
                : "";
          td.appendChild(buildCellSignal(String(val ?? "—"), cls));
        } else if (col === "exposure") {
          const low = String(val || "").toLowerCase();
          const cls = low === "wildcard" ? "warn" : low === "loopback" ? "ok" : "";
          td.appendChild(buildCellSignal(String(val ?? "—"), cls));
        } else if (col === "trust") {
          td.appendChild(buildTrustIndicator(val, { withLabel: true }));
        } else {
          const txt = formatCellValue(val);
          td.textContent = txt;
          td.title = txt;
        }
        tr.appendChild(td);
      }

      let detailTr = null;
      const toggleExpand = () => {
        if (detailTr) {
          detailTr.remove();
          detailTr = null;
          tr.classList.remove("expanded");
          tr.setAttribute("aria-expanded", "false");
          return;
        }
        tr.classList.add("expanded");
        tr.setAttribute("aria-expanded", "true");

        const grid = el("div", { class: "row-detail-grid" });
        for (const k of cols) {
          const val = row[k];
          const formatted = val && typeof val === "object"
            ? JSON.stringify(val, null, 2)
            : String(val ?? "—");
          grid.appendChild(
            el("div", { class: "row-detail-kv" },
              el("div", { class: "row-detail-k", text: k }),
              el("div", { class: "row-detail-v", text: formatted })
            )
          );
        }

        const acts = el("div", { class: "row-detail-actions" });
        acts.appendChild(el("button", {
          class: "ghost-button sm",
          type: "button",
          text: "Copy row JSON",
          on: { click: () => copyText(JSON.stringify(row, null, 2), "Row JSON copied") }
        }));

        if (domain === "system.service.inventory" && row.id) {
          const dryCmd = prefixCmd(targetPrefix, `${quoteShellArg(instancePath("service", row.id))} plan stop`);
          acts.appendChild(el("button", {
            class: "ghost-button sm",
            type: "button",
            text: "Preview stop (blast radius)",
            on: { click: () => openWorkbenchAndRun(dryCmd) }
          }));
        }
        if (domain === "system.device.inventory" && row.id) {
          const devCmd = prefixCmd(targetPrefix, quoteShellArg(instancePath("device", row.id)));
          acts.appendChild(el("button", {
            class: "ghost-button sm",
            type: "button",
            text: "Inspect in Workbench",
            on: { click: () => openWorkbenchAndRun(devCmd) }
          }));
        }

        detailTr = el("tr", { class: "data-detail-row" },
          el("td", { colspan: String(visibleCols.length) }, grid, acts)
        );
        tr.after(detailTr);
      };

      tr.addEventListener("click", toggleExpand);
      tr.addEventListener("keydown", (ev) => {
        if (ev.key === "Enter" || ev.key === " ") {
          ev.preventDefault();
          toggleExpand();
        }
      });

      tbody.appendChild(tr);
    });

    const thead = el("thead", null,
      el("tr", null, visibleCols.map((c) => el("th", { scope: "col", text: c })))
    );

    const table = el("table", { class: "data-table" },
      el("caption", { class: "sr-only", text: caption }),
      thead,
      tbody
    );

    return el("div", {
      class: "table-wrap",
      tabindex: "0",
      role: "region",
      "aria-label": caption
    }, table);
  }

  // ---------------------------- View 1: Cards ------------------------------

  function compactMachineSub(card) {
    if (!card) return "loading…";
    const os = card.os || "?";
    const ram = fmtMb(card.dram_mb);
    const gpu = Number(card.vram_mb || 0) > 0 ? `${fmtMb(card.vram_mb)} VRAM` : shortGpu(card.gpu);
    const anoms = Number(card.anomalies || 0);
    return `${os} · ${ram} · ${gpu} · ${anoms} anom`;
  }

  function cardStatusTone(card, doctor) {
    const anoms = Number(doctor?.anomaly_count ?? card?.anomalies ?? 0);
    const health = String(card?.health || "ok").toLowerCase();
    if (anoms > 0 || (health !== "ok" && health !== "healthy")) {
      const hasCrit = (doctor?.findings || []).some(
        (f) => String(f.severity || "").toLowerCase() === "critical"
      );
      return hasCrit ? "crit" : "warn";
    }
    return "ok";
  }

  function renderCardsRail() {
    const list = $("cards-rail-list");
    clearNode(list);

    const needle = state.machineFilter.trim().toLowerCase();

    // ALL LAN overview entry
    const totalPeers = state.lanPeers.length;
    const attnPeers = state.lanPeers.filter(
      (p) => String(p.health || "ok").toLowerCase() !== "ok" || Number(p.anomalies || 0) > 0
    ).length;

    const allBtn = el("button", {
      class: `rail-entry${state.selectedMachine === "all" ? " active" : ""}`,
      type: "button",
      "aria-current": state.selectedMachine === "all" ? "true" : undefined,
      on: {
        click: () => {
          stopSpectrum();
          stopCardsConsoleStream();
          stopUpdateJobPoll();
          state.selectedMachine = "all";
          renderCardsRail();
          renderCardsPane();
        }
      }
    },
      el("span", { class: `status-dot ${attnPeers > 0 ? "warn" : totalPeers > 0 ? "ok" : "muted"}` }),
      el("span", { class: "rail-entry-text" },
        el("span", { class: "rail-entry-name" },
          el("span", { text: "ALL LAN" }),
          el("span", { class: "tag", text: `${totalPeers}` })
        ),
        el("span", {
          class: "rail-entry-sub",
          text: totalPeers
            ? `${totalPeers} discovered${attnPeers ? ` · ${attnPeers} attention` : " · all clear"}`
            : "_s2._tcp.local. · 0 peers"
        })
      )
    );
    list.appendChild(allBtn);

    // THIS MACHINE group
    const thisHost = state.thisCard?.id || state.thisRollup?.hostname || "this";
    const thisMatches = !needle || thisHost.toLowerCase().includes(needle)
      || String(state.thisCard?.os || "").toLowerCase().includes(needle)
      || String(state.thisCard?.distro || "").toLowerCase().includes(needle);

    if (thisMatches) {
      const thisGroup = el("div", { class: "rail-group" },
        el("div", { class: "rail-group-head" },
          el("span", { text: "This machine" })
        )
      );
      const tone = state.offline ? "muted" : cardStatusTone(state.thisCard, state.thisDoctor);
      const sub = state.thisCard
        ? compactMachineSub(state.thisCard)
        : state.thisRollup
          ? `${state.thisRollup.arch} · ${fmtMb(state.thisRollup.dram_total_mb)}`
          : "Loading…";

      thisGroup.appendChild(el("button", {
        class: `rail-entry${state.selectedMachine === "this" ? " active" : ""}`,
        type: "button",
        "aria-current": state.selectedMachine === "this" ? "true" : undefined,
        on: {
          click: () => {
            stopUpdateJobPoll();
            state.selectedMachine = "this";
            renderCardsRail();
            renderCardsPane();
          }
        }
      },
        el("span", { class: `status-dot ${tone}` }),
        el("span", { class: "rail-entry-text" },
          el("span", { class: "rail-entry-name" },
            el("span", { text: thisHost }),
            el("span", { class: "meta-icon-group" },
              buildMetaIcon("local", { compact: true }),
              state.thisCard?.trust === "verified"
                ? buildTrustIndicator("verified", { compact: true, httpsUrl: state.koi?.s2_https_url || "" })
                : null
            )
          ),
          el("span", { class: "rail-entry-sub", text: sub, title: sub })
        )
      ));
      list.appendChild(thisGroup);
    }

    // ON THIS LAN group
    const filteredPeers = state.lanPeers.filter((p) => {
      if (p.id === state.thisCard?.id && p.trust === "verified" && state.thisCard?.trust === "verified") return false;
      if (!needle) return true;
      const hay = `${p.id || ""} ${p.os || ""} ${p.distro || ""} ${p.gpu || ""} ${p.address || ""}`.toLowerCase();
      return hay.includes(needle);
    });

    const lanGroup = el("div", { class: "rail-group" },
      el("div", { class: "rail-group-head" },
        el("span", { text: "On this LAN" }),
        el("span", { text: String(filteredPeers.length) })
      )
    );

    if (!filteredPeers.length) {
      lanGroup.appendChild(el("div", {
        class: "rail-empty",
        text: state.lanPeers.length
          ? "No LAN machines match this filter."
          : "No peers discovered yet via _s2._tcp.local."
      }));
    } else {
      for (const peer of filteredPeers) {
        const key = `peer:${peer.id}`;
        const active = state.selectedMachine === key;
        const sub = compactMachineSub(peer);
        lanGroup.appendChild(el("button", {
          class: `rail-entry${active ? " active" : ""}`,
          type: "button",
          "aria-current": active ? "true" : undefined,
          on: {
            click: () => {
              stopSpectrum();
              stopCardsConsoleStream();
              stopUpdateJobPoll();
              state.selectedMachine = key;
              renderCardsRail();
              renderCardsPane();
              ensurePeerDoctor(peer.id);
            }
          }
        },
          el("span", { class: `status-dot ${cardStatusTone(peer, null)}` }),
          el("span", { class: "rail-entry-text" },
            el("span", { class: "rail-entry-name" },
              el("span", { text: peer.id || "peer" }),
              buildTrustIndicator(peer.trust, { compact: true, httpsUrl: peer.https_url || "" })
            ),
            el("span", { class: "rail-entry-sub", text: sub, title: sub })
          )
        ));
      }
    }

    list.appendChild(lanGroup);

    // Uninstrumented Koi Space Fold (Ghostlight-style collapsible row at bottom of rail)
    const allUninst = Array.isArray(state.koi?.uninstrumented_machines)
      ? state.koi.uninstrumented_machines
      : [];
    const filteredUninst = allUninst.filter((m) => {
      if (!needle) return true;
      const hay = `${m.name || ""} ${m.address || ""}`.toLowerCase();
      return hay.includes(needle);
    });

    if (allUninst.length > 0 && (!needle || filteredUninst.length > 0)) {
      const selectedIsUninst = state.selectedMachine.startsWith("uninstrumented:");
      const isOpen = state.uninstrumentedOpen || Boolean(needle && filteredUninst.length) || selectedIsUninst;
      const count = allUninst.length;
      const spaceLabel = formatKoiSpaceLabel(state.koi);
      const foldLabel = `${count} more ${count === 1 ? "machine" : "machines"} on ${spaceLabel}`;

      const fold = el("div", { class: "rail-fold" },
        el("button", {
          class: "rail-fold-toggle",
          type: "button",
          "aria-expanded": String(isOpen),
          on: {
            click: () => {
              state.uninstrumentedOpen = !isOpen;
              renderCardsRail();
            }
          }
        },
          el("span", { class: "rail-fold-caret", "aria-hidden": "true", text: isOpen ? "▾" : "▸" }),
          el("span", { text: foldLabel })
        )
      );

      if (isOpen) {
        const body = el("div", { class: "rail-fold-body" });
        for (const stub of filteredUninst) {
          const key = `uninstrumented:${stub.name}`;
          const active = state.selectedMachine === key;
          const sub = stub.address || "Not running S² yet";
          body.appendChild(el("button", {
            class: `rail-entry${active ? " active" : ""}`,
            type: "button",
            "aria-current": active ? "true" : undefined,
            on: {
              click: () => {
                stopSpectrum();
                stopCardsConsoleStream();
                stopUpdateJobPoll();
                state.selectedMachine = key;
                state.uninstrumentedOpen = true;
                renderCardsRail();
                renderCardsPane();
              }
            }
          },
            el("span", { class: "status-dot muted" }),
            el("span", { class: "rail-entry-text" },
              el("span", { class: "rail-entry-name" },
                el("span", { text: stub.name || "machine" }),
                buildMetaIcon("verified", { compact: true, title: `Verified on ${spaceLabel} · not running S² yet` })
              ),
              el("span", { class: "rail-entry-sub", text: sub, title: sub })
            )
          ));
        }
        fold.appendChild(body);
      }

      list.appendChild(fold);
    }
  }

  function getPeerEntry(peerId) {
    if (!state.peerCache.has(peerId)) {
      state.peerCache.set(peerId, {
        doctor: null,
        doctorLoading: false,
        doctorError: null,
        rollup: null,
        lenses: new Map(),
        controls: null,
        operations: null,
        packages: null,
        console: null,
        snapshot: null,
        diff: null
      });
    }
    return state.peerCache.get(peerId);
  }

  async function ensurePeerDoctor(peerId) {
    const entry = getPeerEntry(peerId);
    if (entry.doctor || entry.doctorLoading) return;
    entry.doctorLoading = true;
    entry.doctorError = null;
    try {
      const resp = await s2Get(`fleet/${peerId} doctor`);
      const first = resp?.kind === "fleet_result" && Array.isArray(resp.results)
        ? resp.results[0]?.response
        : resp;
      entry.doctor = first || null;
    } catch (e) {
      entry.doctorError = e?.error || "Could not fetch remote doctor audit";
    } finally {
      entry.doctorLoading = false;
      if (state.selectedMachine === `peer:${peerId}`) renderCardsPane();
    }
  }

  async function loadSublensData(machineKey, lens) {
    if (lens === "overview" || lens === "capabilities" || lens === "diff") return;
    if (lens === "operations") {
      await loadOperationsData(machineKey, false);
      return;
    }
    if (lens === "packages") {
      await loadPackagesData(machineKey, false);
      return;
    }
    if (lens === "controls") {
      await loadControlsData(machineKey, false);
      return;
    }
    if (lens === "console") {
      await loadCardsConsoleData(machineKey, false);
      return;
    }
    const resource = SUBLENSES.find((item) => item.id === lens)?.domain;
    if (!resource) return;
    const cache = machineKey === "this" ? state.thisLenses : getPeerEntry(machineKey.slice(5)).lenses;
    if (cache.get(lens)?.loading) return;
    cache.set(lens, { loading: true });
    if (machineKey === "this") {
      try {
        const resp = await s2Get(resource);
        state.thisLenses.set(lens, { data: resp, error: null });
      } catch (e) {
        state.thisLenses.set(lens, { data: null, error: e?.error || "Failed to load lens" });
      }
      if (state.selectedMachine === "this" && state.activeSublens === lens) {
        renderCardsPane();
      }
    } else if (machineKey.startsWith("peer:")) {
      const peerId = machineKey.slice(5);
      const entry = getPeerEntry(peerId);
      try {
        const resp = await s2Get(`fleet/${peerId} ${resource}`);
        const inner = resp?.kind === "fleet_result" && Array.isArray(resp.results)
          ? resp.results[0]?.response
          : resp;
        if (resp?.failures?.length && !inner) {
          entry.lenses.set(lens, { data: null, error: resp.failures[0].error });
        } else {
          entry.lenses.set(lens, { data: inner || resp, error: null });
        }
      } catch (e) {
        entry.lenses.set(lens, { data: null, error: e?.error || "Failed to query remote peer" });
      }
      if (state.selectedMachine === machineKey && state.activeSublens === lens) {
        renderCardsPane();
      }
    }
  }

  async function runMachineSnapshotOrDiff(machineKey, action) {
    state.activeSublens = "diff";
    renderCardsPane();
    try {
      // File-backed diff requires a CLI path. Keep both dashboard snapshots in memory.
      const peer = machineKey === "this" ? null : getPeerEntry(machineKey.slice(5));
      const baseline = peer ? peer.snapshot : state.thisSnapshot;
      const capture = action === "snapshot" || !baseline;
      const response = await s2ExecForMachine(machineKey, "snapshot");
      if (!response?.snapshot) throw new Error("Snapshot unavailable");
      if (peer) {
        if (capture) peer.snapshot = response;
        peer.diff = capture ? null : response;
      } else {
        if (capture) state.thisSnapshot = response;
        state.thisDiff = capture ? null : response;
      }
      showToast(capture ? "Baseline captured. Choose Diff to compare a fresh snapshot." : "Fresh snapshot captured");
    } catch (e) {
      showToast(e?.error || e?.message || `Action failed: ${action}`, true);
    }
    renderCardsPane();
  }

  function buildDoctorTriageNode(doctor, loading, errorMsg, targetPrefix) {
    const wrap = el("div", { class: "triage-strip" });
    const count = Number(doctor?.anomaly_count || 0);
    const checks = Number(doctor?.total_checks_evaluated || 0);
    const health = String(doctor?.health || (count === 0 ? "ok" : "attention")).toLowerCase();
    const covState = String(doctor?.coverage?.state || "available").toLowerCase();
    const gaps = Array.isArray(doctor?.coverage?.sources)
      ? doctor.coverage.sources.filter((s) => String(s.state || "").toLowerCase() !== "available")
      : [];

    wrap.appendChild(el("div", { class: "triage-head" },
      el("span", { class: "kicker", text: "Doctor & health triage" }),
      doctor
        ? (health === "ok"
            ? buildCellSignal(`all clear · ${checks} checks`, "ok", "ok")
            : health === "indeterminate"
              ? buildCellSignal(`indeterminate · ${gaps.length} gap${gaps.length === 1 ? "" : "s"} · ${checks} checks`, "info", "info")
              : el("span", { class: "results-meta", text: `${count} ${count === 1 ? "finding" : "findings"} · ${checks} checks${gaps.length ? ` · ${gaps.length} gap${gaps.length === 1 ? "" : "s"}` : ""}` }))
        : null
    ));

    if (loading) {
      wrap.appendChild(el("p", { class: "muted-note", text: "Evaluating compiled LinqR #[rules]…" }));
      return wrap;
    }

    if (errorMsg) {
      wrap.appendChild(el("div", { class: "error-strip", text: errorMsg }));
      return wrap;
    }

    if (!doctor) {
      wrap.appendChild(el("p", { class: "muted-note", text: "Doctor audit not loaded yet." }));
      return wrap;
    }

    if (health === "ok" && count === 0 && gaps.length === 0) {
      wrap.appendChild(el("div", { class: "triage-clear" },
        el("span", { text: `All clear — zero anomalies across ${checks} audited entities.` }),
        el("span", { class: "badge ok", text: "Healthy" })
      ));
      return wrap;
    }

    if (gaps.length > 0) {
      const gapBox = el("div", { class: "triage-list" });
      for (const gap of gaps) {
        gapBox.appendChild(el("div", { class: "triage-item advisory" },
          el("div", { class: "triage-row" },
            el("span", { class: "badge info", text: String(gap.state || covState).toUpperCase() }),
            el("strong", { text: `Coverage gap: ${gap.domain || "domain"}` }),
            el("span", { class: "muted-note", text: gap.reason || "observation unavailable" })
          )
        ));
      }
      wrap.appendChild(gapBox);
    }

    if (count === 0) {
      return wrap;
    }

    const list = el("div", { class: "triage-list" });
    for (const finding of doctor.findings || []) {
      const sevRaw = String(finding.severity || "warning").toLowerCase();
      const iconKind = sevRaw === "critical" ? "crit" : sevRaw === "advisory" ? "info" : "warn";
      const sevTip = sevRaw === "critical"
        ? "Critical (must)"
        : sevRaw === "advisory"
          ? "Advisory (should)"
          : "Warning (should)";
      const item = el("div", { class: `triage-item ${sevRaw}` });
      const inspect = finding.inspect_cmd && subjectCommand(targetPrefix, finding.inspect_cmd);
      const details = el("div", { class: "triage-expand", hidden: true },
        el("p", { class: "triage-summary", text: finding.summary || "" }),
        el("div", { class: "triage-expand-foot" },
          el("span", { class: "triage-cmd", text: inspect ? `s2 ${inspect}` : "" }),
          inspect
            ? el("button", {
                class: "ghost-button sm",
                type: "button",
                text: "Inspect in Workbench",
                on: {
                  click: () => {
                    openWorkbenchAndRun(inspect);
                  }
                }
              })
            : null
        )
      );

      const rowBtn = el("button", {
        class: "triage-row-btn",
        type: "button",
        "aria-expanded": "false",
        on: {
          click: () => {
            const open = !details.hidden;
            details.hidden = open;
            rowBtn.setAttribute("aria-expanded", String(!open));
          }
        }
      },
        buildMetaIcon(iconKind, { compact: true, title: sevTip }),
        el("span", { class: "triage-code", text: finding.code || "RULE" }),
        el("span", {
          class: "triage-entity",
          text: `${finding.domain || ""}/${finding.entity_id || ""}`
        }),
        el("span", { class: "triage-chevron", "aria-hidden": "true", text: "▸" })
      );

      item.appendChild(rowBtn);
      item.appendChild(details);
      list.appendChild(item);
    }

    wrap.appendChild(list);
    return wrap;
  }

  function renderSnapshotNode(resp, label = "Baseline") {
    if (!resp || !resp.snapshot) return null;
    const s = resp.snapshot;
    const svcCount = s.services ? Object.keys(s.services).length : 0;
    const procCount = s.process_names ? Object.keys(s.process_names).length : 0;
    const sockCount = Array.isArray(s.sockets) ? s.sockets.length : 0;
    const anoms = Array.isArray(s.anomaly_keys) ? s.anomaly_keys : [];
    const ts = s.timestamp_ms ? new Date(Number(s.timestamp_ms)).toLocaleString() : "";

    return el("div", { class: "machine-hero" },
      el("div", { class: "machine-hero-top" },
        el("div", { class: "machine-title-block" },
          el("div", { class: "machine-host" },
            el("h3", { text: `${label} snapshot: ${s.hostname || "this"}` }),
            el("span", { class: "badge ok", text: resp.saved_to ? `saved: ${resp.saved_to}` : "ephemeral" })
          ),
          el("div", { class: "machine-meta", text: ts })
        )
      ),
      el("div", { class: "metric-strip" },
        el("div", { class: "metric-cell" },
          el("div", { class: "metric-label", text: "DRAM Used" }),
          el("div", { class: "metric-val", text: fmtMb(s.dram_used_mb) })
        ),
        el("div", { class: "metric-cell" },
          el("div", { class: "metric-label", text: "VRAM Used" }),
          el("div", { class: "metric-val", text: fmtMb(s.vram_used_mb) })
        ),
        el("div", { class: "metric-cell" },
          el("div", { class: "metric-label", text: "Services / Procs" }),
          el("div", { class: "metric-val", text: `${svcCount} · ${procCount}` })
        ),
        el("div", { class: "metric-cell" },
          el("div", { class: "metric-label", text: "Sockets / Anoms" }),
          el("div", { class: "metric-val", text: `${sockCount} · ${anoms.length}` })
        )
      )
    );
  }

  function renderDiffNode(d) {
    if (!d) return null;
    const svcs = Array.isArray(d.services_changed) ? d.services_changed : [];
    const sockAdd = Array.isArray(d.sockets_added) ? d.sockets_added : [];
    const sockRem = Array.isArray(d.sockets_removed) ? d.sockets_removed : [];
    const procAdd = Array.isArray(d.processes_added) ? d.processes_added : [];
    const procRem = Array.isArray(d.processes_removed) ? d.processes_removed : [];
    const anomAdd = Array.isArray(d.anomalies_added) ? d.anomalies_added : [];
    const anomRem = Array.isArray(d.anomalies_removed) ? d.anomalies_removed : [];

    const deltaSection = (label, added, removed) => {
      if (!added.length && !removed.length) return null;
      return el("div", null,
        el("div", { class: "kicker", style: { marginBottom: "6px" }, text: label }),
        el("div", { class: "delta-list" },
          added.map((x) => el("div", { class: "delta-add", text: `+ ${x}` })),
          removed.map((x) => el("div", { class: "delta-rem", text: `- ${x}` }))
        )
      );
    };

    return el("div", { class: "diff-box" },
      el("div", { class: "machine-hero" },
        el("div", { class: "machine-hero-top" },
          el("div", { class: "machine-title-block" },
            el("div", { class: "machine-host" },
              el("h3", { text: `Drift diff: ${d.baseline_hostname || "this"}` }),
              el("span", {
                class: `badge ${d.clean ? "ok" : "warn"}`,
                text: d.clean ? "clean · no structural drift" : "drift detected"
              })
            )
          )
        ),
        el("div", { class: "metric-strip" },
          el("div", { class: "metric-cell" },
            el("div", { class: "metric-label", text: "DRAM Delta" }),
            el("div", { class: "metric-val", text: fmtDeltaMb(d.dram_delta_mb) })
          ),
          el("div", { class: "metric-cell" },
            el("div", { class: "metric-label", text: "VRAM Delta" }),
            el("div", { class: "metric-val", text: fmtDeltaMb(d.vram_delta_mb) })
          ),
          el("div", { class: "metric-cell" },
            el("div", { class: "metric-label", text: "Services Changed" }),
            el("div", { class: "metric-val", text: String(svcs.length) })
          ),
          el("div", { class: "metric-cell" },
            el("div", { class: "metric-label", text: "Sock / Proc / Anom Δ" }),
            el("div", {
              class: "metric-val",
              text: `${sockAdd.length + sockRem.length} · ${procAdd.length + procRem.length} · ${anomAdd.length + anomRem.length}`
            })
          )
        ),
        svcs.length ? renderExpandableTable(svcs, { caption: "Changed services" }) : null,
        deltaSection("Sockets", sockAdd, sockRem),
        deltaSection("Processes", procAdd, procRem),
        deltaSection("Anomalies", anomAdd, anomRem)
      )
    );
  }

  function isValidRfc1123Hostname(raw) {
    const trimmed = String(raw || "").trim();
    if (!trimmed || trimmed.length > 63) return false;
    if (trimmed.startsWith("-") || trimmed.endsWith("-")) return false;
    return /^[A-Za-z0-9-]+$/.test(trimmed);
  }

  function buildPencilIconSvg() {
    const svg = svgEl("svg", {
      viewBox: "0 0 16 16",
      width: "13",
      height: "13",
      fill: "none",
      "aria-hidden": "true"
    });
    svg.appendChild(svgEl("path", {
      d: "M11.35 2.15a1.5 1.5 0 0 1 2.12 2.12L6.1 11.64 2.75 12.5l.86-3.35 7.74-7.0Z",
      stroke: "currentColor",
      "stroke-width": "1.35",
      "stroke-linecap": "round",
      "stroke-linejoin": "round"
    }));
    svg.appendChild(svgEl("path", {
      d: "M9.9 3.6l2.5 2.5",
      stroke: "currentColor",
      "stroke-width": "1.35",
      "stroke-linecap": "round"
    }));
    return svg;
  }

  function buildHostRenameControls({ hostname, isThis, peerId, readOnly }) {
    const drawer = el("div", { class: "host-rename-drawer", hidden: true });
    const input = el("input", {
      class: "host-rename-input",
      type: "text",
      value: hostname,
      maxlength: "63",
      autocomplete: "off",
      spellcheck: "false",
      placeholder: "new-hostname (RFC-1123)",
      "aria-label": `New hostname for ${hostname}`
    });
    const statusBox = el("div", { class: "host-rename-status", hidden: true });

    const setStatus = (tone, titleText, detailText, nativeCmd) => {
      clearNode(statusBox);
      statusBox.hidden = false;
      statusBox.className = `host-rename-status is-${tone}`;
      statusBox.appendChild(el("div", { class: "host-rename-status-title", text: titleText }));
      if (detailText) {
        statusBox.appendChild(el("div", { class: "host-rename-status-detail", text: detailText }));
      }
      if (nativeCmd) {
        statusBox.appendChild(el("code", { class: "host-rename-native", text: nativeCmd }));
      }
    };

    const previewBtn = el("button", {
      class: "ghost-button sm",
      type: "button",
      text: "Preview"
    });
    const applyBtn = el("button", {
      class: "primary-button sm",
      type: "button",
      text: "Apply rename",
      disabled: readOnly,
      title: readOnly
        ? "Daemon is in read-only mode (preview is still available)"
        : "Apply hostname change via set system.host.name"
    });
    const cancelBtn = el("button", {
      class: "ghost-button sm",
      type: "button",
      text: "Cancel"
    });

    const runRename = async (dryRun) => {
      const nextName = input.value.trim();
      if (!isValidRfc1123Hostname(nextName)) {
        setStatus(
          "error",
          "Invalid RFC-1123 hostname",
          "Use 1..63 ASCII letters, digits, or hyphens (`-`), and do not start or end with `-`."
        );
        return;
      }
      previewBtn.disabled = true;
      applyBtn.disabled = true;
      setStatus("muted", dryRun ? "Planning rename…" : "Applying hostname change…", `${hostname} → ${nextName}`);
      try {
        let receipt = null;
        if (isThis) {
          const cmd = dryRun
            ? `plan set system.host.name ${nextName}`
            : `set system.host.name ${nextName}`;
          const resp = dryRun ? await s2Get(cmd) : await s2Post(cmd);
          receipt = resp?.kind === "namespace_receipt" ? resp : resp;
        } else {
          const cmd = dryRun
            ? `fleet/${peerId} plan set system.host.name ${nextName}`
            : `fleet/${peerId} set system.host.name ${nextName}`;
          const resp = dryRun ? await s2Get(cmd) : await s2Post(cmd);
          if (resp?.kind === "fleet_result") {
            const fail = (resp.failures || [])[0];
            if (fail) {
              throw new Error(fail.error || `Remote rename failed on ${peerId}`);
            }
            const first = (resp.results || [])[0];
            receipt = first?.response || resp;
          } else {
            receipt = resp;
          }
        }
        const outcome = requireReceipt(receipt, dryRun);
        const msg = receipt?.message || `${hostname} → ${nextName}`;
        const nativeAction = receipt?.native_action || "";
        setStatus(
          dryRun ? "plan" : "ok",
          dryRun ? `Preview (${outcome})` : `Rename result (${outcome})`,
          msg,
          nativeAction
        );
        if (!dryRun) {
          showToast(`Rename requested for ${hostname} → ${nextName}`);
          setTimeout(() => {
            if (typeof refreshOverview === "function") refreshOverview();
          }, 500);
        }
      } catch (err) {
        const kind = err?.kind ? ` (${err.kind})` : "";
        const msg = err?.error || err?.message || err?.detail || (typeof err === "string" ? err : JSON.stringify(err));
        const hint = err?.hint || "";
        setStatus("error", `Rename request declined or failed${kind}`, msg, hint);
      } finally {
        previewBtn.disabled = false;
        applyBtn.disabled = readOnly;
      }
    };

    previewBtn.addEventListener("click", () => runRename(true));
    applyBtn.addEventListener("click", () => runRename(false));
    cancelBtn.addEventListener("click", () => {
      drawer.hidden = true;
      button.setAttribute("aria-expanded", "false");
    });
    input.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter") {
        ev.preventDefault();
        runRename(true);
      } else if (ev.key === "Escape") {
        drawer.hidden = true;
        button.setAttribute("aria-expanded", "false");
      }
    });

    const row = el("div", { class: "host-rename-row" },
      el("span", { class: "host-rename-label", text: "system.host.name" }),
      input,
      previewBtn,
      applyBtn,
      cancelBtn
    );
    drawer.appendChild(row);
    if (readOnly) {
      drawer.appendChild(el("div", {
        class: "host-rename-note",
        text: "Host is serving in read-only mode — Preview works safely; live Apply requires read-write mode."
      }));
    }
    drawer.appendChild(statusBox);

    const button = el("button", {
      class: "rename-pencil-btn",
      type: "button",
      title: `Rename ${hostname} (set system.host.name)`,
      "aria-label": `Rename ${hostname}`,
      "aria-expanded": "false",
      on: {
        click: () => {
          const opening = drawer.hidden;
          drawer.hidden = !opening;
          button.setAttribute("aria-expanded", opening ? "true" : "false");
          if (opening) {
            input.value = hostname;
            input.focus();
            input.select();
          }
        }
      }
    }, buildPencilIconSvg());

    return { button, drawer };
  }

  function renderCardsPane() {
    if (state.activeSublens !== "capabilities" || state.selectedMachine !== transitionWatch?.key || state.offline) {
      leaveTransitions();
    }
    if (state.selectedMachine !== "this" || state.activeSublens !== "controls") {
      stopSpectrum();
    }
    if (state.activeSublens !== "operations" || updatePollState.machineKey !== state.selectedMachine) {
      stopUpdateJobPoll();
    }
    if (state.selectedMachine !== "all") {
      stopFleetWallAutoRefresh();
    }
    const pane = $("cards-pane");
    clearNode(pane);
    const inner = el("div", { class: "pane-in" });
    pane.appendChild(inner);

    if (state.offline && !state.thisCard && !state.thisRollup) {
      inner.appendChild(el("div", {
        class: "error-strip",
        text: "Unable to reach the S² daemon. Ensure `s2 serve` is running and click Refresh."
      }));
      return;
    }

    if (state.selectedMachine === "all") {
      renderAllLanPane(inner);
      return;
    }

    if (state.selectedMachine.startsWith("uninstrumented:")) {
      renderUninstrumentedPane(inner, state.selectedMachine.slice("uninstrumented:".length));
      return;
    }

    const isThis = state.selectedMachine === "this";
    const peerId = isThis ? null : state.selectedMachine.slice(5);
    const peerCard = isThis ? state.thisCard : state.lanPeers.find((p) => p.id === peerId);
    const rollup = isThis ? state.thisRollup : null;
    const peerEntry = isThis ? null : getPeerEntry(peerId);
    const doctor = isThis ? state.thisDoctor : peerEntry?.doctor;
    const targetPrefix = isThis ? "" : `fleet/${peerId}`;

    if (!peerCard && !rollup) {
      inner.appendChild(el("p", { class: "muted-note", text: "Machine card unavailable." }));
      return;
    }

    const hostname = peerCard?.id || rollup?.hostname || peerId || "this";
    const osLabel = peerCard
      ? `${peerCard.distro || peerCard.os || "?"} (${peerCard.arch || "?"})`
      : `${rollup?.os_version || "?"} (${rollup?.arch || "?"})`;
    const initLabel = peerCard?.init ? ` · init ${peerCard.init}` : "";
    const addrLabel = peerCard?.address
      ? ` · ${peerCard.address}${peerCard.port ? `:${peerCard.port}` : ""}`
      : isThis && rollup?.caller_user
        ? ` · user ${rollup.caller_user}`
        : "";

    const anoms = Number(doctor?.anomaly_count ?? peerCard?.anomalies ?? 0);
    const healthy = anoms === 0 && String(peerCard?.health || "ok").toLowerCase() === "ok";
    const healthSignal = buildHealthSignal(healthy, anoms, {
      healthLabel: peerCard?.health || "attention"
    });

    // Metric strip
    const metrics = el("div", { class: "metric-strip" });

    // 1. CPU
    const cpuVal = rollup
      ? `${fmtPct(rollup.cpu_usage_ratio)}`
      : `${peerCard?.cpu_cores ?? 0}C / ${peerCard?.cpu_threads ?? 0}T`;
    const cpuSub = rollup
      ? `${rollup.physical_cores}C/${rollup.logical_cpus}T · ${shortCpu(rollup.cpu_brand)}`
      : shortCpu(peerCard?.cpu_brand) || "CPU cores / threads";
    const cpuCell = el("div", { class: "metric-cell", title: cpuSub },
      el("div", { class: "metric-label", text: "CPU" }),
      el("div", { class: "metric-val", text: cpuVal }),
      el("div", { class: "metric-sub", text: cpuSub })
    );
    if (rollup) {
      cpuCell.appendChild(el("div", { class: "meter" },
        el("i", {
          class: ratioClass(rollup.cpu_usage_ratio),
          style: { width: `${Math.min(100, (rollup.cpu_usage_ratio || 0) * 100)}%` }
        })
      ));
    }
    metrics.appendChild(cpuCell);

    // 2. DRAM
    const dramVal = rollup
      ? `${fmtMb(rollup.dram_available_mb)} free`
      : fmtMb(peerCard?.dram_mb);
    const dramSub = rollup
      ? `of ${fmtMb(rollup.dram_total_mb)} (${fmtPct(rollup.dram_usage_ratio)} used)`
      : `${peerCard?.dram_mb ?? 0} MB physical DRAM`;
    const dramCell = el("div", { class: "metric-cell", title: dramSub },
      el("div", { class: "metric-label", text: "DRAM" }),
      el("div", { class: "metric-val", text: dramVal }),
      el("div", { class: "metric-sub", text: dramSub })
    );
    if (rollup) {
      dramCell.appendChild(el("div", { class: "meter" },
        el("i", {
          class: ratioClass(rollup.dram_usage_ratio),
          style: { width: `${Math.min(100, (rollup.dram_usage_ratio || 0) * 100)}%` }
        })
      ));
    }
    metrics.appendChild(dramCell);

    // 3. GPU / VRAM
    const vramTotal = rollup ? Number(rollup.vram_total_mb || 0) : Number(peerCard?.vram_mb || 0);
    const vramRatio = rollup && vramTotal > 0
      ? (vramTotal - Number(rollup.vram_available_mb || 0)) / vramTotal
      : 0;
    const gpuVal = vramTotal > 0
      ? (rollup ? `${fmtMb(rollup.vram_available_mb)} free` : fmtMb(vramTotal))
      : "None";
    const gpuSub = rollup
      ? (vramTotal > 0 ? `of ${fmtMb(vramTotal)} · ${rollup.gpu_primary || ""}` : rollup.gpu_primary || "No discrete GPU")
      : (peerCard?.gpu || "No discrete GPU");
    const gpuCell = el("div", { class: "metric-cell", title: gpuSub },
      el("div", { class: "metric-label", text: "GPU / VRAM" }),
      el("div", { class: "metric-val", text: gpuVal }),
      el("div", { class: "metric-sub", text: gpuSub })
    );
    if (rollup && vramTotal > 0) {
      gpuCell.appendChild(el("div", { class: "meter" },
        el("i", {
          class: ratioClass(vramRatio),
          style: { width: `${Math.min(100, vramRatio * 100)}%` }
        })
      ));
    }
    metrics.appendChild(gpuCell);

    // 4. Storage
    const storTotal = rollup ? Number(rollup.storage_total_gb || 0) : Number(peerCard?.storage_gb || 0);
    const storAvail = rollup ? Number(rollup.storage_available_gb || 0) : null;
    const storRatio = rollup && storTotal > 0 ? (storTotal - storAvail) / storTotal : 0;
    const storVal = rollup
      ? `${storAvail.toFixed(0)} / ${storTotal.toFixed(0)} GB`
      : `${storTotal} GB`;
    const storSub = rollup
      ? `free across ${rollup.storage_volumes} vol`
      : `buses: ${peerCard?.storage_buses || "unknown"}`;
    const storCell = el("div", { class: "metric-cell", title: storSub },
      el("div", { class: "metric-label", text: "Storage" }),
      el("div", { class: "metric-val", text: storVal }),
      el("div", { class: "metric-sub", text: storSub })
    );
    if (rollup && storTotal > 0) {
      storCell.appendChild(el("div", { class: "meter" },
        el("i", {
          class: ratioClass(storRatio),
          style: { width: `${Math.min(100, storRatio * 100)}%` }
        })
      ));
    }
    metrics.appendChild(storCell);

    // 5. Uptime / Anomalies
    const fifthLabel = rollup ? "Uptime" : "Health";
    const fifthVal = rollup ? fmtUptime(rollup.uptime_secs) : `${anoms} anom`;
    const fifthSub = rollup
      ? `${rollup.services_up}/${rollup.services_total} svc · ${rollup.listening_sockets} sock`
      : `${peerCard?.mode || "lan"} · ${peerCard?.init || "host"}`;
    metrics.appendChild(el("div", { class: "metric-cell", title: fifthSub },
      el("div", { class: "metric-label", text: fifthLabel }),
      el("div", { class: "metric-val", text: fifthVal }),
      el("div", { class: "metric-sub", text: fifthSub })
    ));

    // Capabilities
    const capsList = rollup?.capabilities?.length
      ? rollup.capabilities
      : String(peerCard?.caps || "").split(",").map((s) => s.trim()).filter(Boolean);

    const cardHttpsUrl = safeHttpUrl(
      peerCard?.https_url || (isThis ? state.koi?.s2_https_url : "")
    );
    const isLocalMode = isThis || String(peerCard?.mode || "").toLowerCase() === "local";
    const localIcon = isLocalMode ? buildMetaIcon("local") : null;
    const trustIcon = peerCard?.trust && !(isLocalMode && String(peerCard.trust).toLowerCase() === "local")
      ? buildTrustIndicator(peerCard.trust, { httpsUrl: cardHttpsUrl || "" })
      : null;
    const modeSuffix = !isLocalMode && peerCard?.mode ? ` · ${peerCard.mode}` : "";

    const renameControls = buildHostRenameControls({
      hostname,
      isThis,
      peerId,
      readOnly: Boolean(isThis ? state.readOnly : String(peerCard?.mode || "").toLowerCase() === "ro")
    });

    const hero = el("article", { class: "machine-hero" },
      el("div", { class: "machine-hero-top" },
        el("div", { class: "machine-title-block" },
          el("div", { class: "machine-host" },
            el("h2", { text: hostname }),
            renameControls.button,
            el("span", { class: "meta-icon-group" }, localIcon, trustIcon, healthSignal)
          ),
          el("div", { class: "machine-meta", text: `${osLabel}${initLabel}${addrLabel}${modeSuffix}` }),
          renameControls.drawer
        ),
        el("div", { class: "machine-actions" },
          !isThis && peerCard?.trust === "verified" && state.policyState?.caller_ring === "local"
            ? el("a", {
                class: "ghost-button sm",
                href: `/?member=${encodeURIComponent(peerCard.id.toLowerCase())}#live`,
                target: "_blank",
                rel: "noopener noreferrer",
                text: "Live via Koi"
              })
            : null,
          cardHttpsUrl
            ? el("a", {
                class: "ghost-button sm",
                href: cardHttpsUrl,
                target: "_blank",
                rel: "noopener noreferrer",
                text: "Open HTTPS"
              })
            : null,
          el("button", {
            class: "ghost-button sm",
            type: "button",
            text: "Copy card",
            on: {
              click: () => copyText(
                JSON.stringify(peerCard || rollup, null, 2),
                `Copied card for ${hostname}`
              )
            }
          }),
          el("button", {
            class: "ghost-button sm",
            type: "button",
            text: "Snapshot",
            on: { click: () => runMachineSnapshotOrDiff(state.selectedMachine, "snapshot") }
          }),
          el("button", {
            class: "ghost-button sm",
            type: "button",
            text: "Diff",
            on: { click: () => runMachineSnapshotOrDiff(state.selectedMachine, "diff") }
          })
        )
      ),
      metrics,
      el("div", { class: "gap-head" },
            el("details", { class:"gap-native" },
              el("summary",{text:"Native providers · "+capsList.length}),
              el("div",{class:"cap-row"},capsList.map(c=>el("span",{class:"cap-tag",text:c})))) ,
            el("button", { class: "link-button", type: "button", text: "Suggested packages",
              on: { click: () => {
                stopSpectrum();
                stopCardsConsoleStream();
                stopUpdateJobPoll();
                const slot = getPackagesSlot(state.selectedMachine);
                slot.tab = "suggested";
                slot.upgradeDrawerOpen = false;
                slot.filter = "";
                state.activeSublens = "packages";
                renderCardsPane();
                loadPackagesData(state.selectedMachine, true);
              } }
            }))
    );

    inner.appendChild(hero);

    // Doctor & Health Triage strip
    inner.appendChild(buildDoctorTriageNode(
      doctor,
      Boolean(peerEntry?.doctorLoading),
      peerEntry?.doctorError,
      targetPrefix
    ));

    // In-pane Sub-Lenses
    const segRow = el("div", { class: "seg-row", role: "tablist", "aria-label": "Machine lenses" });
    for (const l of SUBLENSES) {
      const active = state.activeSublens === l.id;
      segRow.appendChild(el("button", {
        class: `seg-btn${active ? " active" : ""}`,
        type: "button",
        role: "tab",
        "aria-selected": String(active),
        text: l.label,
        on: {
          click: () => {
            if (l.id !== "controls") {
              stopSpectrum();
            }
            if (l.id !== "console") {
              stopCardsConsoleStream();
            }
            if (l.id !== "operations") {
              stopUpdateJobPoll();
            }
            state.activeSublens = l.id;
            renderCardsPane();
            loadSublensData(state.selectedMachine, l.id);
          }
        }
      }));
    }

    const activeLensDef = SUBLENSES.find((l) => l.id === state.activeSublens);
    const subBar = el("div", { class: "sublens-bar" },
      segRow,
      el("button", {
        class: "link-button",
        type: "button",
        text: "Query in Workbench",
        on: {
          click: () => {
            const cmd = state.activeSublens === "overview"
              ? (isThis ? "card" : `fleet/${peerId} this`)
              : prefixCmd(targetPrefix, activeLensDef?.domain || "snapshot");
            openWorkbenchAndRun(cmd);
          }
        }
      })
    );
    inner.appendChild(subBar);

    const lensBody = el("div", { class: "sublens-body" });
    inner.appendChild(lensBody);

    if (state.activeSublens === "overview") {
      powerStrip(lensBody, state.selectedMachine, assessment(state.selectedMachine,false), false);
      renderOverviewSublens(lensBody, rollup, peerCard, targetPrefix);
    } else if (state.activeSublens === "capabilities") {
      capabilityLens(lensBody,state.selectedMachine);
    } else if (state.activeSublens === "operations") {
      renderOperationsSublens(lensBody, state.selectedMachine, peerCard, rollup, targetPrefix);
    } else if (state.activeSublens === "packages") {
      renderPackagesSublens(lensBody, state.selectedMachine, peerCard, rollup, targetPrefix);
    } else if (state.activeSublens === "controls") {
      renderControlsSublens(lensBody, state.selectedMachine, peerCard, targetPrefix);
    } else if (state.activeSublens === "console") {
      renderConsoleSublens(lensBody, state.selectedMachine, peerCard, targetPrefix);
    } else if (state.activeSublens === "diff") {
      const snap = isThis ? state.thisSnapshot : peerEntry?.snapshot;
      const diff = isThis ? state.thisDiff : peerEntry?.diff;
      if (!snap && !diff) {
        lensBody.appendChild(el("p", {
          class: "muted-note",
          text: "Capture a Snapshot baseline or use Diff to compare services, sockets, processes, and anomalies."
        }));
      } else {
        if (snap) lensBody.appendChild(renderSnapshotNode(snap));
        if (diff) {
          lensBody.appendChild(renderSnapshotNode(diff, "Current"));
          for (const key of ["coverage", "services", "sockets", "process_names", "anomaly_keys"]) {
            const before = JSON.stringify(snap.snapshot[key], null, 2);
            const after = JSON.stringify(diff.snapshot[key], null, 2);
            lensBody.appendChild(el("details", null,
              el("summary", { text: key + (before === after ? " · identical" : " · differs") }),
              el("pre", { class: "json-pre", text: "Baseline\n" + before + "\nCurrent\n" + after })));
          }
        }
      }
    } else {
      const cache = isThis ? state.thisLenses : peerEntry.lenses;
      const cached = cache.get(state.activeSublens);
      if (!cached || cached.loading) {
        lensBody.appendChild(el("p", {
          class: "muted-note",
          text: `Querying ${prefixCmd(targetPrefix, state.activeSublens)}…`
        }));
        if (!cached) loadSublensData(state.selectedMachine, state.activeSublens);
      } else if (cached.error) {
        lensBody.appendChild(el("div", { class: "error-strip", text: cached.error }));
      } else if (Array.isArray(cached.data?.rows)) {
        lensBody.appendChild(renderExpandableTable(cached.data.rows, {
          domain: state.activeSublens,
          targetPrefix,
          caption: `${hostname} ${state.activeSublens}`,
          emptyMessage: `0 rows returned for ${state.activeSublens}.`
        }));
      } else {
        lensBody.appendChild(el("pre", {
          class: "json-pre",
          text: JSON.stringify(cached.data, null, 2)
        }));
      }
    }
  }

  // Capability evidence belongs to one target and caller. No background polling.
  const assessments = new Map();
  const capQuery = "capability.inventory select namespace,status,basis,confidence,evidence_source,observed_at_ms,last_known,last_known_source,has_gap,gap,explanation,remediation,suggestion_ids details";
  const fleetGapQuery = "fleet/all capability.inventory where has_gap=true select namespace,gap details";
  function gapGroup(row) {
    if (!row.has_gap) return "other";
    if (row.gap === "policy") return "policy";
    if (row.gap === "provider") return "provider";
    return "evidence";
  }
  function gapLabel(value) {
    return value == null || value === "" ? "Unknown" : String(value).replaceAll("_", " ");
  }
  function openCapabilities(key) {
    stopUpdateJobPoll();
    stopCardsConsoleStream();
    stopSpectrum();
    state.selectedMachine = key;
    state.activeSublens = "capabilities";
    renderCardsRail();
    renderCardsPane();
    $("cards-pane").querySelector(".sublens-bar")?.scrollIntoView({block:"nearest"});
  }
  function refreshAssessment(key) {
    assessments.delete(key);
    renderCardsPane();
  }
  function assessment(key, detailed) {
    let s = assessments.get(key);
    if (!s) {
      s = { filter:"evidence", search:"" };
      assessments.set(key,s);
    }
    const requests = {
      readiness:"power.readiness select supply,sleep,wake,workload,continuity,unclean_recent,reboot_required",
      battery:"battery select supported,support_basis,present,charge,runtime,firmware_nodes,bound_drivers"
    };
    if (detailed) requests.catalog = capQuery;
    const pending = [];
    for (const [name,cmd] of Object.entries(requests)) {
      if (s[name]) continue;
      s[name] = { loading:true };
      pending.push(s2ExecForMachine(key,cmd,{timeoutMs:22000}).then(data => {
        if (!Array.isArray(data?.rows) || !data.rows.length) throw new Error("No rows returned");
        s[name] = { rows:data.rows, at:new Date() };
      }).catch(err => { s[name] = { error:formatOpsError(err).message }; }));
    }
    if (pending.length) Promise.all(pending).then(() => {
      if (assessments.get(key) === s && key === state.selectedMachine &&
          ["overview","capabilities"].includes(state.activeSublens)) renderCardsPane();
    });
    return s;
  }
  function gapButton(text,click) {
    return el("button",{type:"button",class:"ghost-button sm",text,on:{click}});
  }
  function powerStrip(container,key,s,detailed) {
    const b=s.battery.rows?.[0], r=s.readiness.rows?.[0];
    const field=(title,value,sub,tone="")=>el("div",{class:"gap-stat"},
      el("span",{text:title}),el("strong",{class:tone,text:value}),el("small",{text:sub}));
    const charge=b?.charge == null ? "" : " · "+b.charge+"%";
    const presence=b?.present === true ? "Present"+charge : b?.present === false ? "Absent" : "Unconfirmed";
    const observed=s.readiness.at || s.battery.at;
    const section=el("section",{class:"gap-strip","aria-label":"Power and readiness"},
      el("div",{class:"gap-head"},
        el("h3",{text:"Power & readiness"}),
        el("div",{class:"gap-tools"},
          observed ? el("small",{text:"Checked "+observed.toLocaleTimeString()}) : null,
          detailed ? null : gapButton("Inspect capabilities",()=>openCapabilities(key)),
          gapButton("Refresh checks",()=>refreshAssessment(key)))),
      el("div",{class:"gap-stats"},
        field("Workload",r ? gapLabel(r.workload) : s.readiness.loading?"Checking…":"Unavailable",
          r?.reboot_required?"Reboot required":"Continuity · "+gapLabel(r?.continuity),r?.workload==="clear"?"gap-ok":r?.workload==="hold"?"gap-stop":r?.workload==="review"?"gap-warn":""),
        field("Supply",gapLabel(r?.supply),r?.unclean_recent==null?"History unknown":r.unclean_recent+" recent unclean endings"),
        field("Battery",b ? presence : s.battery.loading?"Checking…":"Unavailable",
          b?.support_basis==="firmware_only"?"Firmware only":b?.support_basis==="driver_bound"?"Driver bound":b?.runtime!=null?Math.round(b.runtime/60)+" min remaining":"Support · "+gapLabel(b?.support_basis)),
        field("Sleep",gapLabel(r?.sleep),"Wake · "+gapLabel(r?.wake))));
    for (const [name,v] of [["Power",s.readiness],["Battery",s.battery]]) {
      if (v.error) section.appendChild(el("p",{class:"error-strip",text:name+" · "+v.error}));
    }
    container.appendChild(section);
  }
  function inspectSuggestions(key) {
    const slot = getPackagesSlot(key);
    slot.tab="suggested";
    slot.upgradeDrawerOpen=false;
    slot.filter="";
    state.activeSublens="packages";
    renderCardsPane();
    loadPackagesData(key,true);
  }
  // A feed belongs to exactly one visible card. Navigation tears it down.
  let transitionWatch = null;
  function transitionPath(key) {
    const query = "/s2?c=" + encodeURIComponent("watch capability.transitions");
    if (key === "this") return "/api/v1" + query;
    const peer = key.startsWith("peer:") ? key.slice(5) : "";
    if (state.policyState?.caller_ring !== "local" ||
        !/^[a-z0-9][a-z0-9-]{0,62}$/.test(peer) ||
        !state.lanPeers.some(p=>p.id===peer && p.trust==="verified")) return null;
    return "/api/v1/member/" + peer + query;
  }
  function leaveTransitions() {
    transitionWatch?.source?.close();
    transitionWatch = null;
  }
  function transitionPanel(container,key) {
    const panel = el("section",{class:"gap-strip transition-panel","aria-label":"Capability transitions"});
    container.appendChild(panel);
    const path = transitionPath(key);
    if (!transitionWatch || transitionWatch.key !== key) {
      leaveTransitions();
      transitionWatch = {key, rows:[], total:0};
    }
    const w = transitionWatch;
    if (!path && w.source) {
      w.source.close();
      w.source=null;
      w.rows=[];
      w.total=0;
    }
    w.draw = () => {
      if (transitionWatch!==w) return;
      clearNode(panel);
      const bar = el("div",{class:"gap-tools"});
      const running=!!w.source;
      if (path) {
        if (w.rows.length) bar.appendChild(gapButton("Clear",()=>{w.rows=[];w.draw();}));
        bar.appendChild(gapButton(running?"Stop watching":"Watch changes",()=>{
          if (w.source) {
            w.source.close();
            w.source=null;
            w.message="Stopped";
            w.draw();
            return;
          }
          const url=transitionPath(key);
          if (!url || transitionWatch!==w) return;
          w.message="Establishing baseline…";
          w.ready=null;
          w.total=0;
          w.rows=[];
          const source=new EventSource(url);
          w.source=source;
          const close=message=>{
            if (w.source!==source) return;
            source.close();
            w.source=null;
            w.message=message;
            w.draw();
          };
          const receive=ev=>{
            if (w.source!==source || transitionWatch!==w) return;
            let frame;
            try {frame=JSON.parse(ev.data);} catch {close("Invalid stream data");return;}
            const r=frame?.row;
            if (frame?.domain!=="system.capability.transitions" || !r?.event) {
              close("Unexpected stream data");return;
            }
            if (r.event==="ready") {
              w.ready=new Date(frame.timestamp_ms).toLocaleTimeString();
              w.message="Watching";
            } else {
              w.rows.unshift(r);
              if (w.rows.length>50) w.rows.pop();
              w.total++;
            }
            w.counts=r.resources+" resources · "+r.conditions+" conditions";
            w.draw();
          };
          source.addEventListener("snapshot",receive);
          source.addEventListener("changed",receive);
          source.addEventListener("done",()=>close("Stream ended"));
          source.addEventListener("s2_error",()=>close("Stream ended · check host policy and reconnect"));
          source.onerror=()=>close("Connection lost or denied · reconnect for a new baseline");
          w.draw();
        }));
      }
      panel.appendChild(el("div",{class:"gap-head"},el("h3",{text:"Capability transitions"}),bar));
      const info = !path ? "Use the local console with a verified peer to watch remote changes."
        : !w.message ? "Compare evidence, power and conditions every 10 seconds. Watching stops when you leave this card."
        : [w.message,w.ready && "Baseline "+w.ready,w.ready && w.counts,w.ready && (w.total+" changes")].filter(Boolean).join(" · ");
      panel.appendChild(el("div",{role:"status",class:running&&w.ready?"gap-ok":"gap-tools-note",text:info}));
      if (w.total) panel.appendChild(el("p",{class:"gap-tools-note",text:"Refresh the assessment above for current values. This feed keeps the latest 50 changes."}));
      const list=el("div",{class:"transition-list"});
      for (const r of w.rows) {
        const tone=r.event==="gap_closed"?"gap-ok":r.gap || r.severity==="warning"?"gap-warn":"";
        const edge=r.previous!==r.current ? gapLabel(r.previous)+" → "+gapLabel(r.current)
          : r.previous_gap!==r.gap ? gapLabel(r.previous_gap||"clear")+" → "+gapLabel(r.gap||"clear") : gapLabel(r.current);
        list.appendChild(el("article",{class:"transition-row"},
          el("div",{class:"gap-head"},el("code",{text:r.namespace.replace(/^system\./,"")}),
            el("small",{text:new Date(r.ts_ms).toLocaleTimeString()})),
          el("strong",{class:tone,text:gapLabel(r.event)+" · "+edge}),
          el("p",{text:r.explanation}),
          r.remediation ? el("p",{class:"gap-next",text:"Optional · "+r.remediation}):null,
          r.suggestion_ids ? el("p",{text:"Suggested features · "+r.suggestion_ids}):null,
          el("small",{text:r.source+" · "+gapLabel(r.confidence)+" confidence"})));
      }
      if (w.rows.length) panel.appendChild(list);
    };
    w.draw();
  }


  function capabilityLens(container,key) {
    const s=assessment(key,true);
    powerStrip(container,key,s,true);
    transitionPanel(container,key);
    if (!s.catalog.rows) {
      container.appendChild(el("p",{class:s.catalog.error?"error-strip":"muted-note",text:s.catalog.error || "Checking the host catalog…"}));
      return;
    }
    const rows=s.catalog.rows;
    const probes=el("div",{class:"gap-diagnostics"});
    const diagnose=gapButton(s.probes ? "Recheck diagnostics" : "Check drive & GPU data",async()=>{
      diagnose.disabled=true;
      diagnose.textContent="Checking…";
      const requests=[["Drive health","storage.drive.health"],["Graphics acceleration","gpu.acceleration"]];
      s.probes=await Promise.all(requests.map(async ([label,cmd])=>{
        try {
          const response=await s2ExecForMachine(key,cmd+" select state details",{timeoutMs:30000});
          const evidence=response?.evidence;
          return {label,text:evidence?.gap?.explanation || gapLabel(evidence?.basis),next:evidence?.gap?.remediation};
        }catch(err){return {label,text:formatOpsError(err).message};}
      }));
      if (assessments.get(key)===s && state.selectedMachine===key && state.activeSublens==="capabilities") renderCardsPane();
    });
    for (const probe of s.probes||[]) probes.appendChild(el("div",{class:"gap-body"},
       el("strong",{text:probe.label}),el("p",{text:probe.text}),
       probe.next ? el("p",{class:"gap-next",text:"Optional · "+probe.next}):null));
    const withTools=rows.filter(r=>r.suggestion_ids);
    const list=el("div",{class:"gap-list"});
    const controls=el("div",{class:"gap-tools",role:"group","aria-label":"Filter capability checks"});
    const input=el("input",{type:"search",class:"gap-search",placeholder:"Find a resource or reason","aria-label":"Find a resource or reason",value:s.search});
    const tabs=[["evidence","Evidence gaps"],["provider","No provider"],["policy","Restricted"],["other","Other"],["all","All"]];
    const render=()=>{
      clearNode(list);
      const needle=s.search.trim().toLowerCase();
      const matches=rows.filter(r=>(s.filter==="all" || gapGroup(r)===s.filter) &&
        [r.namespace,r.explanation,r.gap,r.basis,r.suggestion_ids].join(" ").toLowerCase().includes(needle));
      if (!matches.length) list.appendChild(el("p",{class:"muted-note",text:needle?"No matching resources in this filter.":"No resources in this group."}));
      for (const r of matches) {
        const entry=el("details",{class:"gap-entry"},
          el("summary",{},
            el("code",{text:String(r.namespace).replace(/^system\./,"")}),
            el("span",{class:gapGroup(r)==="evidence"?"gap-warn":"",text:gapLabel(r.gap || r.basis)})),
          el("div",{class:"gap-body"},
            el("p",{text:r.explanation || (r.basis==="declared"?"Registered by the provider. No live test was performed.":"No gap identified for this observation.")}),
            r.remediation?el("p",{class:"gap-next",text:"Optional · "+r.remediation}):null,
            r.suggestion_ids?el("p",{text:"Suggested features · "+r.suggestion_ids}):null,
            el("small",{text:[r.status,r.basis,r.evidence_source,r.confidence==="unknown"?"Confidence unknown":r.confidence+" confidence",
              r.last_known?"Previous "+r.last_known+" ("+r.last_known_source+")":"",
              r.observed_at_ms?new Date(r.observed_at_ms).toLocaleString():""].filter(Boolean).map(gapLabel).join(" · ")})));
        entry.open=s.filter==="evidence" || matches.length===1;
        list.appendChild(entry);
      }
    };
    for (const [id,title] of tabs) {
      const count=rows.filter(r=>id==="all" || gapGroup(r)===id).length;
      const btn=gapButton(title+" "+count,()=>{
        s.filter=id;
        for (const other of controls.children) other.setAttribute("aria-pressed",String(other===btn));
        render();
      });
      btn.setAttribute("aria-pressed",String(id===s.filter));
      controls.appendChild(btn);
    }
    input.addEventListener("input",()=>{s.search=input.value;render();});
    container.appendChild(el("section",{class:"gap-catalog"},
      el("div",{class:"gap-head"},el("h3",{text:"Capability checks"}),el("div",{class:"gap-tools"},diagnose,gapButton("Suggested packages",()=>inspectSuggestions(key)))),
      el("p",{class:"muted-note",text:"These checks explain limits for the current caller. Optional steps are advisory. Other includes resources that have only been declared."}),
      s.probes ? probes : null,
      withTools.length?el("p",{class:"gap-tools-note",text:"Optional features · "+withTools.map(r=>r.suggestion_ids).join(", ")}):null,
      el("div",{class:"gap-head"},controls,input),list));
    render();
  }
  function fleetGapPanel() {
    const s=assessments.get("all");
    const section=el("section",{class:"gap-catalog"});
    const check=gapButton(s?.loading?"Checking…":s?"Refresh gaps":"Check capability gaps",async()=>{
      const pending={loading:true};
      assessments.set("all",pending);
      renderCardsPane();
      try {
        const v=await s2Get(fleetGapQuery,{timeoutMs:35000});
        if (!Array.isArray(v?.results)) throw new Error("Fleet did not return a host list.");
        pending.data=v;
      }catch(e){pending.error=formatOpsError(e).message;}
      pending.loading=false;
      if (state.selectedMachine==="all" && assessments.get("all")===pending) renderCardsPane();
    });
    check.disabled=!!s?.loading;
    section.appendChild(el("div",{class:"gap-head"},el("h3",{text:"Fleet capabilities"}),check));
    if (!s?.data) {
      section.appendChild(el("p",{class:s?.error?"error-strip":"muted-note",text:s?.error || "Compare missing evidence, adapter coverage and policy across the fleet. No changes will be made."}));
      return section;
    }
    const v=s.data;
    section.appendChild(el("p",{class:"muted-note",text:v.results.length+" replies · "+(v.failures||[]).length+" failed · "+(v.skipped_hosts||[]).length+" skipped"}));
    for (const f of v.failures||[]) section.appendChild(el("p",{class:"error-strip",text:f.host+" · "+f.error}));
    for (const f of v.skipped_hosts||[]) section.appendChild(el("p",{class:"muted-note",text:"Skipped · "+(f.host||f)}));
    for (const item of v.results) {
      const rows=item.response?.rows;
      const key=item.host===state.thisCard?.id?"this":"peer:"+item.host;
      const group=type=>rows.filter(r=>gapGroup({...r,has_gap:true})===type);
      const label=Array.isArray(rows) ? group("evidence").length+" evidence gaps · "+group("provider").length+" without provider · "+group("policy").length+" restricted" : "No assessment";
      const row=el("div",{class:"gap-fleet-row"},el("code",{text:item.host}),el("span",{text:label}));
      if (key==="this" || state.lanPeers.some(p=>p.id===item.host)) row.appendChild(gapButton("Inspect",()=>openCapabilities(key)));
      section.appendChild(row);
    }
    return section;
  }


  function renderOverviewSublens(container, rollup, card, targetPrefix) {
    const facts = el("div", { class: "connect-facts", style: { marginTop: "0" } });
    const rows = rollup
      ? [
          ["OS & Kernel", `${rollup.os_version} (${rollup.arch})`],
          ["Processor", `${rollup.physical_cores} physical cores / ${rollup.logical_cpus} logical threads — ${shortCpu(rollup.cpu_brand)}`],
          ["Memory", `${fmtMb(rollup.dram_available_mb)} available of ${fmtMb(rollup.dram_total_mb)} (${fmtPct(rollup.dram_usage_ratio)} used)`],
          ["Graphics", rollup.vram_total_mb ? `${rollup.gpu_primary || "Discrete GPU"} — ${fmtMb(rollup.vram_available_mb)} / ${fmtMb(rollup.vram_total_mb)} free` : (rollup.gpu_primary || "No discrete GPU")],
          ["Runtime", `${rollup.services_up}/${rollup.services_total} services up · ${rollup.processes_total} processes · ${rollup.listening_sockets} listening sockets (${rollup.wildcard_sockets} wildcard)`],
          ["Caller", `${rollup.caller_user} · uptime ${fmtUptime(rollup.uptime_secs)}`]
        ]
      : [
          ["Machine ID", `${card.id} (${card.os}/${card.arch})`],
          ["Distribution", `${card.distro || card.os} · init ${card.init || "unknown"}`],
          ["Processor", `${card.cpu_cores ?? 0}C / ${card.cpu_threads ?? 0}T — ${shortCpu(card.cpu_brand)}`],
          ["Memory & VRAM", `${fmtMb(card.dram_mb)} DRAM · ${Number(card.vram_mb || 0) > 0 ? fmtMb(card.vram_mb) : "0 MB"} VRAM (${card.gpu || "none"})`],
          ["Storage", `${card.storage_gb ?? 0} GB (${card.storage_buses || "unknown buses"})`],
          ["Endpoint", card.address ? `${card.address}${card.port ? `:${card.port}` : ""}` : "mDNS peer"]
        ];

    for (const [k, v] of rows) {
      facts.appendChild(el("div", { class: "connect-fact" },
        el("span", { class: "connect-fact-k", text: k }),
        el("span", { class: "connect-fact-v", text: v })
      ));
    }

    container.appendChild(facts);

    // Horizontal routes on this metal (Koi) — only when viewing `this` machine
    const localRoutes = !targetPrefix && state.koi?.connected && Array.isArray(state.koi.local_routes)
      ? state.koi.local_routes
      : [];
    if (localRoutes.length > 0) {
      const routesList = el("div", { class: "koi-routes-list" });
      for (const route of localRoutes) {
        const prefix = String(route.prefix || route.fqdn || "route");
        const routeUrl = safeHttpUrl(route.url);
        const upstream = String(route.upstream || "—");
        const subText = route.source
          ? `upstream ${upstream} · ${route.source}`
          : `upstream ${upstream}`;

        routesList.appendChild(el("div", { class: "koi-route-row" },
          el("div", { class: "koi-route-main" },
            el("div", { class: "koi-route-head" },
              el("span", { class: "koi-route-prefix", text: prefix }),
              routeUrl
                ? el("a", {
                    class: "koi-route-link",
                    href: routeUrl,
                    target: "_blank",
                    rel: "noopener noreferrer",
                    text: routeUrl
                  })
                : (route.fqdn ? el("span", { class: "koi-route-sub", text: route.fqdn }) : null),
              route.loopback_only
                ? buildMetaIcon("loopback", { compact: true, title: "Loopback only" })
                : null
            ),
            el("div", { class: "koi-route-sub", text: subText })
          ),
          el("button", {
            class: "ghost-button sm",
            type: "button",
            text: "Explain",
            on: { click: () => openWorkbenchAndRun(`explain ${prefix}`) }
          })
        ));
      }

      container.appendChild(el("div", { class: "koi-routes-section" },
        el("div", { class: "triage-head" },
          el("span", { class: "kicker", text: "PUBLISHED HTTPS ROUTES" }),
          el("span", {
            class: "results-meta",
            text: `${localRoutes.length} ${localRoutes.length === 1 ? "route" : "routes"}`
          })
        ),
        routesList
      ));
    }

    container.appendChild(el("div", { class: "chip-row", style: { marginTop: "14px" } },
      [
        "device.inventory where bus.bottlenecked",
        "service.inventory where status=up and exposure=wildcard",
        "memory.inventory"
      ].map((q) => {
        const fullCmd = prefixCmd(targetPrefix, q);
        return el("button", {
          class: "preset-chip",
          type: "button",
          text: fullCmd,
          on: { click: () => openWorkbenchAndRun(fullCmd) }
        });
      })
    ));
  }

  // ---------------------------- Console Sub-Tab (This & Remote Peers) ------

  function getPeerConsoleSlot(peerId) {
    const entry = getPeerEntry(peerId);
    if (!entry.console) {
      entry.console = {
        loading: false,
        loaded: false,
        vtId: "",
        vts: [],
        vtsLoaded: false,
        buffer: null,
        errorInfo: null
      };
    }
    return entry.console;
  }

  function consoleBadgeTone(statusLabel, active) {
    if (active) return "ok";
    const upper = String(statusLabel || "").toUpperCase();
    if (upper === "PERMISSION NEEDED" || upper === "LOCAL-ONLY") return "warn";
    if (upper === "ERROR") return "crit";
    return "";
  }

  function consoleDotTone(statusLabel, active) {
    if (active) return "live-console";
    const upper = String(statusLabel || "").toUpperCase();
    if (upper === "PERMISSION NEEDED" || upper === "LOCAL-ONLY") return "warn";
    if (upper === "ERROR") return "crit";
    return "muted";
  }

  function syncCardsConsoleControls() {
    const cs = cardsConsoleState;
    const active = cs.active;
    const label = active ? "LIVE" : (cs.statusLabel || "IDLE");
    if (cs.dotEl) {
      cs.dotEl.className = `status-dot ${consoleDotTone(label, active)}`;
    }
    if (cs.statusBadgeEl) {
      const tone = consoleBadgeTone(label, active);
      cs.statusBadgeEl.className = tone ? `badge ${tone}` : "badge";
      cs.statusBadgeEl.textContent = label;
    }
    if (cs.toggleBtn) {
      cs.toggleBtn.className = active ? "ghost-button sm" : "primary-button sm";
      cs.toggleBtn.textContent = active ? "Stop" : "Start";
      cs.toggleBtn.setAttribute("aria-pressed", String(active));
    }
    if (cs.pngLink) {
      cs.pngLink.href = buildConsolePngUrl(cs.vtId);
    }
    if (cs.copyBtn) {
      cs.copyBtn.disabled = !cs.buffer;
    }
  }

  function stopCardsConsoleStream(statusLabel = "IDLE", errorInfo = null) {
    const cs = cardsConsoleState;
    if (cs.es) {
      cs.es.close();
      cs.es = null;
    }
    const wasActive = cs.active;
    cs.active = false;
    if (errorInfo) {
      cs.errorInfo = errorInfo;
      cs.statusLabel = errorInfo.statusLabel || statusLabel;
    } else if (statusLabel) {
      cs.statusLabel = statusLabel;
    }
    syncCardsConsoleControls();
    if (errorInfo && cs.termHostEl?.isConnected) {
      clearNode(cs.termHostEl);
      cs.termHostEl._consoleTermMeta = null;
      cs.termHostEl.appendChild(buildConsoleCalloutNode(errorInfo, { allowPolicyLink: true }));
    }
    if (cs.statusBarEl?.isConnected) {
      renderConsoleStatusBar(cs.statusBarEl, cs.buffer, {
        diffsTotal: cs.diffsTotal,
        idleText: errorInfo ? errorInfo.title : "Idle (0% load) — click Start for live SSE or Snapshot for one-shot"
      });
    }
    if (wasActive) {
      updateLampAndRibbon();
    }
  }

  function startCardsConsoleStream() {
    const cs = cardsConsoleState;
    if (cs.es) {
      cs.es.close();
      cs.es = null;
    }
    cs.active = true;
    cs.errorInfo = null;
    cs.statusLabel = "LIVE";
    cs.diffsTotal = 0;

    const url = buildConsoleWatchUrl(cs.vtId, "250ms");
    const es = new EventSource(url);
    cs.es = es;
    let receivedDiff = false;

    es.addEventListener("console_diff", (ev) => {
      if (!cs.active || cs.es !== es) return;
      let parsed = null;
      try {
        parsed = JSON.parse(ev.data);
      } catch (_) {
        return;
      }
      receivedDiff = true;
      cs.diffsTotal += 1;
      const applied = applyConsoleDiff(cs.buffer, parsed);
      cs.buffer = applied.state;
      cs.errorInfo = null;
      if (cs.termHostEl?.isConnected) {
        renderAnsiConsoleTerminal(cs.termHostEl, cs.buffer, {
          showCursor: true,
          patchRows: applied.full ? null : applied.dirtyRows
        });
      }
      if (cs.statusBarEl?.isConnected) {
        renderConsoleStatusBar(cs.statusBarEl, cs.buffer, { diffsTotal: cs.diffsTotal });
      }
      if (cs.copyBtn) cs.copyBtn.disabled = false;
    });

    es.addEventListener("s2_error", (ev) => {
      if (cs.es !== es) return;
      let parsed = {};
      try { parsed = JSON.parse(ev.data); } catch (_) { /* ignore */ }
      const info = classifyConsoleError(parsed);
      stopCardsConsoleStream(info.statusLabel, info);
    });

    es.addEventListener("done", () => {
      if (cs.es === es) stopCardsConsoleStream("IDLE");
    });

    es.onerror = () => {
      if (!cs.active || cs.es !== es) return;
      if (!receivedDiff) {
        const probeVt = cs.vtId;
        stopCardsConsoleStream("ERROR");
        apiJson(buildConsoleReadUrl(probeVt)).catch((err) => {
          const info = classifyConsoleError(err);
          cs.errorInfo = info;
          cs.statusLabel = info.statusLabel;
          syncCardsConsoleControls();
          if (cs.termHostEl?.isConnected) {
            clearNode(cs.termHostEl);
            cs.termHostEl._consoleTermMeta = null;
            cs.termHostEl.appendChild(buildConsoleCalloutNode(info, { allowPolicyLink: true }));
          }
          if (cs.statusBarEl?.isConnected) {
            renderConsoleStatusBar(cs.statusBarEl, cs.buffer, { idleText: info.title });
          }
        });
      } else {
        stopCardsConsoleStream("IDLE");
      }
    };

    syncCardsConsoleControls();
    updateLampAndRibbon();
  }

  async function fetchCardsConsoleSnapshot(machineKey, vtId = "") {
    if (machineKey === "this") {
      const cs = cardsConsoleState;
      cs.loading = true;
      cs.vtId = vtId;
      cs.errorInfo = null;
      if (state.selectedMachine === "this" && state.activeSublens === "console") {
        renderCardsPane();
      }
      try {
        const report = await apiJson(buildConsoleReadUrl(vtId));
        if (report?.value?.type === "console_screen") {
          cs.buffer = normalizeConsoleBuffer(report.value);
          cs.statusLabel = cs.active ? "LIVE" : "IDLE";
          cs.errorInfo = null;
        } else {
          cs.errorInfo = classifyConsoleError({ error: "Unexpected console payload" });
          cs.statusLabel = cs.errorInfo.statusLabel;
        }
      } catch (err) {
        cs.errorInfo = classifyConsoleError(err);
        cs.statusLabel = cs.errorInfo.statusLabel;
      } finally {
        cs.loading = false;
        cs.loaded = true;
        if (state.selectedMachine === "this" && state.activeSublens === "console") {
          renderCardsPane();
        }
      }
      return;
    }

    if (machineKey.startsWith("peer:")) {
      const peerId = machineKey.slice(5);
      const slot = getPeerConsoleSlot(peerId);
      slot.loading = true;
      slot.vtId = vtId;
      slot.errorInfo = null;
      if (state.selectedMachine === machineKey && state.activeSublens === "console") {
        renderCardsPane();
      }
      const cmd = vtId && vtId !== "active" ? `console[${vtId}].screen` : "console.screen";
      try {
        const resp = await s2Get(`fleet/${peerId} ${cmd}`);
        const inner = unwrapFleetResponse(resp);
        if (inner?.value?.type === "console_screen") {
          slot.buffer = normalizeConsoleBuffer(inner.value);
          slot.errorInfo = null;
        } else if (inner?.error) {
          slot.errorInfo = classifyConsoleError(inner);
        } else {
          slot.errorInfo = classifyConsoleError({ error: "Remote peer did not return a console_screen report" });
        }
      } catch (err) {
        slot.errorInfo = classifyConsoleError(err);
      } finally {
        slot.loading = false;
        slot.loaded = true;
        if (state.selectedMachine === machineKey && state.activeSublens === "console") {
          renderCardsPane();
        }
      }
    }
  }

  async function loadCardsConsoleData(machineKey, force = false) {
    if (machineKey === "this") {
      if (noKernelConsole(state.thisCard)) return;
      const cs = cardsConsoleState;
      if (!cs.vtsLoaded || force) {
        cs.vtsLoading = true;
        try {
          const vtsResp = await s2Get("console.inventory");
          cs.vts = Array.isArray(vtsResp?.rows) ? vtsResp.rows : [];
        } catch (_) {
          cs.vts = [];
        } finally {
          cs.vtsLoading = false;
          cs.vtsLoaded = true;
        }
      }
      if (!cs.loaded || force) {
        await fetchCardsConsoleSnapshot("this", cs.vtId);
      } else if (state.selectedMachine === "this" && state.activeSublens === "console") {
        renderCardsPane();
      }
      return;
    }

    if (machineKey.startsWith("peer:")) {
      const peerId = machineKey.slice(5);
      const slot = getPeerConsoleSlot(peerId);
      if (!slot.vtsLoaded || force) {
        try {
          const vtsResp = await s2Get(`fleet/${peerId} console.inventory`);
          const innerVts = unwrapFleetResponse(vtsResp);
          slot.vts = Array.isArray(innerVts?.rows) ? innerVts.rows : [];
        } catch (_) {
          slot.vts = [];
        } finally {
          slot.vtsLoaded = true;
        }
      }
      if (!slot.loaded || force) {
        await fetchCardsConsoleSnapshot(machineKey, slot.vtId);
      } else if (state.selectedMachine === machineKey && state.activeSublens === "console") {
        renderCardsPane();
      }
    }
  }

  function buildConsoleVtOptions(selectEl, vts, currentVtId) {
    clearNode(selectEl);
    selectEl.appendChild(el("option", { value: "", text: "Active VT" }));
    for (const vt of vts || []) {
      const id = String(vt.id || "").trim();
      if (!id) continue;
      const suffix = vt.active ? " (active)" : "";
      const dim = vt.cols && vt.rows ? ` · ${vt.cols}×${vt.rows}` : "";
      selectEl.appendChild(el("option", { value: id, text: `${id}${suffix}${dim}` }));
    }
    selectEl.value = currentVtId || "";
  }

  function noKernelConsole(card) {
    return ["windows", "freebsd"].includes(String(card?.os || "").toLowerCase());
  }

  function renderConsoleSublens(container, machineKey, peerCard, targetPrefix) {
    if (machineKey === "this" && noKernelConsole(state.thisCard)) {
      container.appendChild(el("p", { class: "muted-note", text: "Kernel virtual consoles require a Linux host." }));
      return;
    }
    const isThis = machineKey === "this";
    const shell = el("div", { class: "console-shell" });

    if (isThis) {
      const cs = cardsConsoleState;
      const dotEl = el("span", {
        class: `status-dot ${consoleDotTone(cs.statusLabel, cs.active)}`,
        "aria-hidden": "true"
      });
      const label = cs.active ? "LIVE" : (cs.statusLabel || "IDLE");
      const tone = consoleBadgeTone(label, cs.active);
      const statusBadgeEl = el("span", {
        class: tone ? `badge ${tone}` : "badge",
        text: label
      });

      const vtSelect = el("select", {
        class: "live-select",
        "aria-label": "Virtual console terminal",
        on: {
          change: (ev) => {
            cs.vtId = ev.target.value;
            if (cs.pngLink) cs.pngLink.href = buildConsolePngUrl(cs.vtId);
            if (cs.active) {
              cs.buffer = null;
              startCardsConsoleStream();
            } else {
              fetchCardsConsoleSnapshot("this", cs.vtId);
            }
          }
        }
      });
      buildConsoleVtOptions(vtSelect, cs.vts, cs.vtId);

      const toggleBtn = el("button", {
        class: cs.active ? "ghost-button sm" : "primary-button sm",
        type: "button",
        "aria-pressed": String(cs.active),
        text: cs.active ? "Stop" : "Start",
        on: {
          click: () => {
            if (cs.active) stopCardsConsoleStream("IDLE");
            else startCardsConsoleStream();
          }
        }
      });

      const snapBtn = el("button", {
        class: "ghost-button sm",
        type: "button",
        text: cs.loading ? "Reading…" : "Snapshot",
        disabled: cs.loading,
        on: { click: () => fetchCardsConsoleSnapshot("this", cs.vtId) }
      });

      const copyBtn = el("button", {
        class: "ghost-button sm",
        type: "button",
        text: "Copy",
        disabled: !cs.buffer,
        on: {
          click: () => {
            if (!cs.buffer) return;
            copyText(getConsolePlainText(cs.buffer), `Copied ${cs.buffer.id || "console"} text`);
          }
        }
      });

      const pngLink = el("a", {
        class: "ghost-button sm",
        href: buildConsolePngUrl(cs.vtId),
        target: "_blank",
        rel: "noopener noreferrer",
        download: `${cs.vtId || "console"}.png`,
        text: "PNG"
      });

      const toolbar = el("div", { class: "console-toolbar" },
        el("div", { class: "console-toolbar-group" },
          dotEl,
          el("strong", { text: "system.console" }),
          statusBadgeEl
        ),
        el("div", { class: "console-toolbar-group" },
          vtSelect,
          toggleBtn,
          snapBtn,
          copyBtn,
          pngLink
        )
      );

      const termHostEl = el("div", null);
      if (cs.loading && !cs.buffer && !cs.errorInfo) {
        termHostEl.appendChild(el("div", { class: "console-callout is-muted" },
          el("div", { class: "console-callout-title", text: "Reading virtual console…" }),
          el("p", { class: "console-callout-body", text: "Fetching one-shot snapshot from GET /api/v1/s2?c=console.screen." })
        ));
      } else if (cs.errorInfo) {
        termHostEl.appendChild(buildConsoleCalloutNode(cs.errorInfo, { allowPolicyLink: true }));
      } else if (cs.buffer) {
        renderAnsiConsoleTerminal(termHostEl, cs.buffer, { showCursor: true });
      } else {
        termHostEl.appendChild(el("div", { class: "console-callout is-muted" },
          el("div", { class: "console-callout-title", text: "Idle (0% load)" }),
          el("p", { class: "console-callout-body", text: "Click Snapshot for a one-shot capture or Start to stream live console diffs over SSE." })
        ));
      }

      const statusBarEl = el("div", { class: "console-statusbar" });
      renderConsoleStatusBar(statusBarEl, cs.buffer, {
        diffsTotal: cs.diffsTotal,
        idleText: cs.errorInfo ? cs.errorInfo.title : "Idle (0% load) · GET /api/v1/s2?c=console.screen"
      });

      const frame = el("div", { class: "console-terminal-frame" }, termHostEl, statusBarEl);
      shell.appendChild(toolbar);
      shell.appendChild(frame);
      container.appendChild(shell);

      cs.termHostEl = termHostEl;
      cs.statusBarEl = statusBarEl;
      cs.dotEl = dotEl;
      cs.statusBadgeEl = statusBadgeEl;
      cs.toggleBtn = toggleBtn;
      cs.pngLink = pngLink;
      cs.copyBtn = copyBtn;
      return;
    }

    // Remote peer console lens via GET /api/v1/s2?c=fleet/{host} console
    const peerId = machineKey.slice(5);
    const slot = getPeerConsoleSlot(peerId);
    const statusLabel = slot.loading
      ? "LOADING"
      : slot.errorInfo
        ? slot.errorInfo.statusLabel
        : slot.buffer
          ? "SNAPSHOT"
          : "IDLE";
    const badgeTone = consoleBadgeTone(statusLabel, false);

    const vtSelect = el("select", {
      class: "live-select",
      "aria-label": `Virtual console on ${peerId}`,
      on: {
        change: (ev) => {
          slot.vtId = ev.target.value;
          fetchCardsConsoleSnapshot(machineKey, slot.vtId);
        }
      }
    });
    buildConsoleVtOptions(vtSelect, slot.vts, slot.vtId);

    const refreshBtn = el("button", {
      class: "primary-button sm",
      type: "button",
      text: slot.loading ? "Fetching…" : "Refresh",
      disabled: slot.loading,
      on: { click: () => loadCardsConsoleData(machineKey, true) }
    });

    const copyBtn = el("button", {
      class: "ghost-button sm",
      type: "button",
      text: "Copy",
      disabled: !slot.buffer,
      on: {
        click: () => {
          if (!slot.buffer) return;
          copyText(getConsolePlainText(slot.buffer), `Copied ${peerId} ${slot.buffer.id || "console"} text`);
        }
      }
    });

    const toolbar = el("div", { class: "console-toolbar" },
      el("div", { class: "console-toolbar-group" },
        el("span", { class: `status-dot ${consoleDotTone(statusLabel, false)}`, "aria-hidden": "true" }),
        el("strong", { text: `${peerId} · system.console` }),
        el("span", { class: badgeTone ? `badge ${badgeTone}` : "badge", text: statusLabel })
      ),
      el("div", { class: "console-toolbar-group" },
        vtSelect,
        refreshBtn,
        copyBtn
      )
    );

    const termHostEl = el("div", null);
    if (slot.loading && !slot.buffer && !slot.errorInfo) {
      termHostEl.appendChild(el("div", { class: "console-callout is-muted" },
        el("div", { class: "console-callout-title", text: `Querying ${peerId} console…` }),
        el("p", { class: "console-callout-body", text: `GET /api/v1/s2?c=fleet/${peerId} console.screen` })
      ));
    } else if (slot.errorInfo) {
      termHostEl.appendChild(buildConsoleCalloutNode(slot.errorInfo, { allowPolicyLink: false }));
    } else if (slot.buffer) {
      renderAnsiConsoleTerminal(termHostEl, slot.buffer, { showCursor: true });
    } else {
      termHostEl.appendChild(el("div", { class: "console-callout is-muted" },
        el("div", { class: "console-callout-title", text: "Remote console ready" }),
        el("p", { class: "console-callout-body", text: `Click Refresh to fetch ${peerId}'s virtual console snapshot.` })
      ));
    }

    const statusBarEl = el("div", { class: "console-statusbar" });
    renderConsoleStatusBar(statusBarEl, slot.buffer, {
      idleText: slot.errorInfo
        ? slot.errorInfo.title
        : `GET /api/v1/s2?c=fleet/${peerId} console.screen`
    });

    const frame = el("div", { class: "console-terminal-frame" }, termHostEl, statusBarEl);
    shell.appendChild(toolbar);
    shell.appendChild(frame);
    container.appendChild(shell);
  }

  // ---------------------------- Operations Sub-Tab (Power/Session/WoL) -----

  const OPS_DELAY_OPTIONS = ["2s", "15s", "60s", "5m"];

  function actionCommand(namespace, preview) {
    const path = namespace.replace(/^system\./, "");
    const split = path.lastIndexOf(".");
    if (split < 1) throw new Error("Missing action subject");
    return `${path.slice(0, split)} ${preview ? "plan" : "do"} ${path.slice(split + 1)}`;
  }

  function commandPair(liveCmd) {
    return el("div", { class: "action-commands" },
      el("code", { class: "ops-confirm-cmd", text: "Preview  " + liveCmd.replace(" do ", " plan ") }),
      el("code", { class: "ops-confirm-cmd", text: "Live  " + liveCmd }));
  }

  const OPS_ACTIONS = [
    {
      id: "reboot",
      label: "Restart (Reboot)",
      confirmLabel: "Confirm Restart",
      ns: "system.power.reboot",
      supportsDelay: true,
      danger: true,
      desc: "Gracefully restart the operating system after a receipt-safe handoff delay."
    },
    {
      id: "shutdown",
      label: "Shutdown",
      confirmLabel: "Confirm Shutdown",
      ns: "system.power.shutdown",
      supportsDelay: true,
      danger: true,
      desc: "Gracefully power off the host after a receipt-safe handoff delay."
    },
    {
      id: "suspend",
      label: "Suspend",
      confirmLabel: "Confirm Suspend",
      ns: "system.power.suspend",
      supportsDelay: false,
      danger: false,
      desc: "Place the host into low-power sleep / suspend state.",
      visible: (power) => power?.supports_suspend !== false
    },
    {
      id: "cancel",
      label: "Cancel Pending",
      confirmLabel: "Confirm Cancel Pending",
      ns: "system.power.cancel",
      supportsDelay: false,
      danger: false,
      desc: "Abort any currently scheduled reboot, shutdown, or suspend countdown."
    },
    {
      id: "lock",
      label: "Lock Session",
      confirmLabel: "Confirm Lock Session",
      ns: "system.session.lock",
      supportsDelay: false,
      danger: false,
      desc: "Lock the active interactive workstation session.",
      visible: (_power, session) => session?.lock_supported === true
    },
    {
      id: "substrate_restart",
      label: "Restart Substrate",
      confirmLabel: "Confirm Restart Substrate",
      ns: "system.substrate.restart",
      supportsDelay: false,
      danger: false,
      desc: "Cleanly restart the S² substrate daemon via its init supervisor.",
      visible: (_power, _session, substrate) => substrate?.restart_supported === true
    }
  ];

  function normalizeWolHostKey(raw) {
    return String(raw || "")
      .trim()
      .toLowerCase()
      .replace(/\.(local|internal)\.?$/, "");
  }

  function extractWolEntries(resp) {
    if (Array.isArray(resp)) return resp;
    if (Array.isArray(resp?.value?.entries?.entries)) return resp.value.entries.entries;
    if (Array.isArray(resp?.entries)) return resp.entries;
    if (Array.isArray(resp?.rows)) return resp.rows;
    if (Array.isArray(resp?.hosts)) return resp.hosts;
    if (Array.isArray(resp?.value?.entries)) return resp.value.entries;
    return [];
  }

  function findWolEntry(entries, hostname) {
    const key = normalizeWolHostKey(hostname);
    if (!key || !Array.isArray(entries)) return null;
    return entries.find((e) => normalizeWolHostKey(e?.hostname) === key) || null;
  }

  function extractNamespaceEntries(resp) {
    if (!resp || typeof resp !== "object") return null;
    if (resp.value && typeof resp.value === "object" && resp.value.entries && typeof resp.value.entries === "object") {
      return resp.value.entries;
    }
    if (resp.entries && typeof resp.entries === "object" && !Array.isArray(resp.entries)) {
      return resp.entries;
    }
    if (!resp.kind) return resp;
    return null;
  }

  const UPDATE_SCOPES = [
    { id: "all", label: "All" },
    { id: "software", label: "Software" },
    { id: "security", label: "Security" },
    { id: "firmware", label: "Firmware" }
  ];

  const UPDATE_REBOOT_OPTIONS = [
    { id: "never", label: "Never auto-reboot" },
    { id: "if_needed", label: "Reboot if needed" }
  ];

  const UPDATE_ACTIVE_JOB_STATES = new Set(["checking", "downloading", "applying"]);
  const PKG_ROW_CAP = 200;

  function s2Get(cmd, opts = {}) {
    return apiJson(`/api/v1/s2?c=${encodeURIComponent(cmd)}`, opts);
  }

  // This selects the transport only. The engine independently admits every request.
  function commandMethod(command) {
    const words = stripS2Prefix(command).replace(/"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'/g, "literal");
    return /(?:^|\s)do\s+\S|(?:^|\s(?:then|also)\s+)(?:(?:this|(?:fleet|lan)\/\S+)\s+)?(?:set|snapshot)\s+(?!then\b|also\b)\S/i.test(words.trim())
      ? "POST" : "GET";
  }

  function submitCommand(command) {
    if (typeof command === "string") {
      const cmd = stripS2Prefix(command);
      return commandMethod(cmd) === "POST" ? s2Post(cmd) : s2Get(cmd, { timeoutMs: 60000 });
    }
    if (typeof command?.cmd === "string" && Object.keys(command).length === 1) {
      return submitCommand(command.cmd);
    }
    // Structured wire queries require a JSON body.
    return apiJson("/api/v1/s2", {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(command)
    });
  }

  function s2Post(cmd, opts = {}) {
    const { headers, ...rest } = opts;
    return apiJson("/api/v1/s2", {
      method: "POST",
      headers: { "Content-Type": "application/json", ...(headers || {}) },
      body: JSON.stringify({ cmd }),
      ...rest
    });
  }

  function s2CommandForMachine(machineKey, innerCmd) {
    if (machineKey === "this") return innerCmd;
    const peerId = machineKey.slice(5);
    return `fleet/${peerId} ${innerCmd}`;
  }

  async function s2ExecForMachine(machineKey, innerCmd, { method = "GET", timeoutMs } = {}) {
    const fullCmd = s2CommandForMachine(machineKey, innerCmd);
    const reqOpts = timeoutMs ? { timeoutMs } : {};
    const raw = method === "POST"
      ? await s2Post(fullCmd, reqOpts)
      : await s2Get(fullCmd, reqOpts);
    if (machineKey === "this") return raw;
    return unwrapOpsFleetResponse(raw, machineKey.slice(5));
  }

  function unwrapOpsFleetResponse(resp, peerId) {
    if (resp && resp.kind === "fleet_result") {
      const fail = (resp.failures || [])[0];
      if (fail) {
        throw {
          kind: fail.kind || "fleet",
          error: fail.error || `Remote command failed on ${peerId}`,
          hint: fail.hint || ""
        };
      }
      const first = (resp.results || [])[0];
      if (!first && Array.isArray(resp.skipped_hosts) && resp.skipped_hosts.length > 0) {
        throw {
          kind: "capability_unavailable",
          error: `${peerId} skipped this query (capability unavailable on host)`,
          hint: ""
        };
      }
      return first?.response || null;
    }
    return resp;
  }

  function formatOpsError(err) {
    const kind = err?.kind ? String(err.kind) : "";
    const message = err?.error || err?.message || err?.detail
      || (typeof err === "string" ? err : "Operation failed");
    const hint = err?.hint ? String(err.hint) : "";
    return { kind, message: String(message), hint };
  }

  function formatEpochMsRelative(ms) {
    const num = Number(ms || 0);
    if (!Number.isFinite(num) || num <= 0) return "unknown";
    const diffSec = Math.max(0, Math.floor((Date.now() - num) / 1000));
    let rel;
    if (diffSec < 15) rel = "just now";
    else if (diffSec < 60) rel = `${diffSec}s ago`;
    else if (diffSec < 3600) rel = `${Math.floor(diffSec / 60)}m ago`;
    else if (diffSec < 86400) rel = `${Math.floor(diffSec / 3600)}h ago`;
    else rel = `${Math.floor(diffSec / 86400)}d ago`;
    try {
      const d = new Date(num);
      const stamp = d.toLocaleString(undefined, {
        month: "short",
        day: "numeric",
        hour: "2-digit",
        minute: "2-digit"
      });
      return `${rel} (${stamp})`;
    } catch {
      return rel;
    }
  }

  function formatPendingCountdown(pending) {
    if (!pending) return "";
    const execMs = Number(pending.executes_at_ms || 0);
    const parts = [];
    if (Number.isFinite(execMs) && execMs > 0) {
      const remSec = Math.ceil((execMs - Date.now()) / 1000);
      if (remSec > 0) {
        parts.push(remSec >= 60 ? `in ${Math.floor(remSec / 60)}m ${remSec % 60}s` : `in ${remSec}s`);
      } else {
        parts.push("imminent");
      }
      try {
        parts.push(`target ${new Date(execMs).toLocaleTimeString()}`);
      } catch {
        // ignore locale formatting errors
      }
    } else if (pending.delay_secs != null) {
      parts.push(`delay ${pending.delay_secs}s`);
    }
    return parts.join(" · ");
  }

  function buildOpsReceiptBox(receipt, onDismiss) {
    if (!receipt) return null;
    const tone = receipt.tone || "muted";
    const box = el("div", { class: `ops-receipt is-${tone}`, role: "status" });
    const head = el("div", { class: "ops-receipt-head" },
      el("div", { class: "ops-receipt-title", text: receipt.title || "Result" }),
      receipt.outcome
        ? el("span", {
            class: tone === "ok" ? "ops-badge-ok" : tone === "error" ? "badge crit" : "ops-badge-warn",
            text: receipt.outcome
          })
        : null,
      onDismiss
        ? el("button", {
            class: "ghost-button sm ops-receipt-close",
            type: "button",
            text: "Dismiss",
            on: { click: onDismiss }
          })
        : null
    );
    box.appendChild(head);
    if (receipt.message) {
      box.appendChild(el("div", { class: "ops-receipt-detail", text: receipt.message }));
    }
    if (receipt.nativeAction) {
      box.appendChild(el("code", { class: "ops-receipt-native", text: receipt.nativeAction }));
    }
    if (receipt.hint) {
      box.appendChild(el("div", { class: "ops-receipt-hint", text: `Hint: ${receipt.hint}` }));
    }
    return box;
  }

  function createEmptyOperationsSlot() {
    return {
      loading: false,
      loaded: false,
      error: null,
      power: null,
      session: null,
      substrate: null,
      update: null,
      powerError: null,
      sessionError: null,
      substrateError: null,
      updateError: null,
      wolCache: [],
      activeAction: null,
      delay: "2s",
      busy: false,
      lastReceipt: null,
      updateDrawerOpen: false,
      updateScope: "all",
      updateReboot: "never",
      updateBusy: false,
      updateReceipt: null,
      wolBusy: false,
      wolReceipt: null
    };
  }

  function isUpdateJobActive(updateData) {
    const st = String(updateData?.active_job?.state || "").trim().toLowerCase();
    return UPDATE_ACTIVE_JOB_STATES.has(st);
  }

  function stopUpdateJobPoll() {
    if (updatePollState.timer) {
      clearInterval(updatePollState.timer);
      updatePollState.timer = null;
    }
    updatePollState.machineKey = null;
    updatePollState.inFlight = false;
  }

  function syncUpdateJobPoll(machineKey, updateData) {
    const viewingOps = state.view === "cards"
      && state.selectedMachine === machineKey
      && state.activeSublens === "operations";
    if (!viewingOps || !isUpdateJobActive(updateData)) {
      if (updatePollState.machineKey === machineKey || !viewingOps) {
        stopUpdateJobPoll();
      }
      return;
    }
    if (updatePollState.timer && updatePollState.machineKey === machineKey) {
      return;
    }
    stopUpdateJobPoll();
    updatePollState.machineKey = machineKey;
    updatePollState.timer = setInterval(() => {
      if (
        state.view !== "cards"
        || state.selectedMachine !== machineKey
        || state.activeSublens !== "operations"
      ) {
        stopUpdateJobPoll();
        return;
      }
      refreshUpdateStatusOnly(machineKey);
    }, 2500);
  }

  async function refreshUpdateStatusOnly(machineKey) {
    if (updatePollState.inFlight) return;
    const slot = getOperationsSlot(machineKey);
    const wasActive = isUpdateJobActive(slot.update);
    updatePollState.inFlight = true;
    try {
      const raw = await s2ExecForMachine(machineKey, "get update", { method: "GET", timeoutMs: 20000 });
      slot.update = extractNamespaceEntries(raw);
      slot.updateError = null;
      const nowActive = isUpdateJobActive(slot.update);
      syncUpdateJobPoll(machineKey, slot.update);
      if (wasActive && !nowActive) {
        // Refresh full operations snapshot once the background update finishes (e.g. reboot_required)
        loadOperationsData(machineKey, true);
      } else if (state.selectedMachine === machineKey && state.activeSublens === "operations") {
        renderCardsPane();
      }
    } catch (err) {
      slot.updateError = formatOpsError(err).message;
      stopUpdateJobPoll();
      if (state.selectedMachine === machineKey && state.activeSublens === "operations") {
        renderCardsPane();
      }
    } finally {
      updatePollState.inFlight = false;
    }
  }

  function getOperationsSlot(machineKey) {
    if (machineKey === "this") {
      if (!state.thisOperations) {
        state.thisOperations = createEmptyOperationsSlot();
      }
      return state.thisOperations;
    }
    const peerId = machineKey.slice(5);
    const entry = getPeerEntry(peerId);
    if (!entry.operations) {
      entry.operations = createEmptyOperationsSlot();
    }
    return entry.operations;
  }

  async function ensureWolCacheLoaded(force = false) {
    if (state.wolCacheLoading) return;
    if (state.wolCacheLoaded && !force) return;
    state.wolCacheLoading = true;
    try {
      const resp = await s2Get("get power.wake_on_lan.cache");
      state.wolCache = extractWolEntries(resp);
    } catch {
      // Keep existing cache cleanly if get power.wake_on_lan.cache is unavailable
    } finally {
      state.wolCacheLoading = false;
      state.wolCacheLoaded = true;
      if (state.selectedMachine.startsWith("uninstrumented:")) {
        renderCardsPane();
      }
    }
  }

  async function loadOperationsData(machineKey, force = false) {
    const slot = getOperationsSlot(machineKey);
    if (slot.loading || slot.policyBusy) return;
    if (slot.loaded && !force) return;

    slot.policyPreview = null;
    slot.loading = true;
    slot.error = null;
    if (state.selectedMachine === machineKey && state.activeSublens === "operations") {
      renderCardsPane();
    }

    const fetchLocalOrRemote = async () => {
      if (machineKey === "this") {
        return Promise.allSettled([
          s2Get("get system.power"),
          s2Get("get system.session"),
          s2Get("get system.substrate"),
          s2Get("get power.wake_on_lan.cache"),
          s2Get("get power.policy"),
          s2ExecForMachine("this", "get update", { method: "GET", timeoutMs: 25000 })
        ]);
      }
      const peerId = machineKey.slice(5);
      const execRemote = async (cmd) => {
        const raw = await s2Get(`fleet/${peerId} ${cmd}`);
        return unwrapOpsFleetResponse(raw, peerId);
      };
      return Promise.allSettled([
        execRemote("get power"),
        execRemote("get session"),
        execRemote("get substrate"),
        s2Get("get power.wake_on_lan.cache"),
        execRemote("get power.policy"),
        s2ExecForMachine(machineKey, "get update", { method: "GET", timeoutMs: 25000 })
      ]);
    };

    try {
      const [powerRes, sessionRes, substrateRes, wolRes, policyRes, updateRes] = await fetchLocalOrRemote();
      slot.policy = policyRes.status === "fulfilled" ? extractNamespaceEntries(policyRes.value) : null;
      slot.policyError = policyRes.status === "rejected" ? formatOpsError(policyRes.reason).message : null;

      if (powerRes.status === "fulfilled") {
        slot.power = extractNamespaceEntries(powerRes.value);
        slot.powerError = null;
      } else {
        slot.power = null;
        slot.powerError = formatOpsError(powerRes.reason).message;
      }

      if (sessionRes.status === "fulfilled") {
        slot.session = extractNamespaceEntries(sessionRes.value);
        slot.sessionError = null;
      } else {
        slot.session = null;
        slot.sessionError = formatOpsError(sessionRes.reason).message;
      }

      if (substrateRes.status === "fulfilled") {
        slot.substrate = extractNamespaceEntries(substrateRes.value);
        slot.substrateError = null;
      } else {
        slot.substrate = null;
        slot.substrateError = formatOpsError(substrateRes.reason).message;
      }

      if (wolRes.status === "fulfilled") {
        const list = extractWolEntries(wolRes.value);
        slot.wolCache = list;
        state.wolCache = list;
        state.wolCacheLoaded = true;
      } else {
        slot.wolCache = Array.isArray(state.wolCache) ? state.wolCache : [];
      }

      if (updateRes.status === "fulfilled") {
        slot.update = extractNamespaceEntries(updateRes.value);
        slot.updateError = null;
      } else {
        slot.update = null;
        slot.updateError = formatOpsError(updateRes.reason).message;
      }

      if (!slot.power && !slot.session && !slot.substrate && !slot.update) {
        slot.error = slot.powerError || slot.sessionError || slot.substrateError || slot.updateError || "Failed to load operations telemetry";
      }
      slot.loaded = true;
      syncUpdateJobPoll(machineKey, slot.update);
    } catch (err) {
      slot.error = formatOpsError(err).message;
      slot.loaded = true;
    } finally {
      slot.loading = false;
      if (state.selectedMachine === machineKey && state.activeSublens === "operations") {
        renderCardsPane();
      }
    }
  }

  async function executeUpdateCheck(machineKey) {
    const slot = getOperationsSlot(machineKey);
    if (slot.updateBusy) return;
    slot.updateBusy = true;
    const innerCmd = "update do check";
    slot.updateReceipt = {
      tone: "muted",
      title: "Checking for software & firmware updates…",
      outcome: "",
      message: s2CommandForMachine(machineKey, innerCmd),
      nativeAction: "",
      hint: ""
    };
    if (state.selectedMachine === machineKey && state.activeSublens === "operations") {
      renderCardsPane();
    }
    try {
      const receipt = await s2ExecForMachine(machineKey, innerCmd, { method: "POST", timeoutMs: 45000 });
      const { outcome, accepted } = receiptDisposition(receipt, false);
      const message = receipt?.message || outcome;
      const nativeAction = receipt?.native_action || "";
      slot.updateReceipt = {
        tone: accepted ? "ok" : "error",
        title: `Update check ${outcome}`,
        outcome,
        message,
        nativeAction,
        hint: ""
      };
      showToast(`Check updates: ${outcome}`, !accepted);
      await refreshUpdateStatusOnly(machineKey);
    } catch (err) {
      const parsed = formatOpsError(err);
      const kindSuffix = parsed.kind ? ` (${parsed.kind})` : "";
      slot.updateReceipt = {
        tone: "error",
        title: `Update check failed${kindSuffix}`,
        outcome: parsed.kind || "error",
        message: parsed.message,
        nativeAction: "",
        hint: parsed.hint
      };
      showToast(parsed.message, true);
    } finally {
      slot.updateBusy = false;
      if (state.selectedMachine === machineKey && state.activeSublens === "operations") {
        renderCardsPane();
      }
    }
  }

  async function executeSystemUpdateRun(machineKey, { scope = "all", reboot = "never", dryRun = true } = {}) {
    const slot = getOperationsSlot(machineKey);
    if (slot.updateBusy) return;
    slot.updateBusy = true;
    const innerCmd = `update ${dryRun ? "plan" : "do"} install scope=${scope} reboot=${reboot}`;
    slot.updateReceipt = {
      tone: "muted",
      title: dryRun ? "Planning system update…" : "Starting system update…",
      outcome: "",
      message: s2CommandForMachine(machineKey, innerCmd),
      nativeAction: "",
      hint: ""
    };
    if (state.selectedMachine === machineKey && state.activeSublens === "operations") {
      renderCardsPane();
    }
    try {
      const receipt = await s2ExecForMachine(machineKey, innerCmd, {
        method: dryRun ? "GET" : "POST",
        timeoutMs: 45000
      });
      const { outcome, accepted } = receiptDisposition(receipt, dryRun);
      const message = receipt?.message || outcome;
      const nativeAction = receipt?.native_action || "";
      slot.updateReceipt = {
        tone: accepted ? (dryRun ? "plan" : "ok") : "error",
        title: `System update (${scope}) ${outcome}`,
        outcome,
        message,
        nativeAction,
        hint: ""
      };
      if (!dryRun) {
        showToast(`System update (${scope}): ${outcome}`, !accepted);
        if (!accepted) return;
        setTimeout(() => {
          refreshUpdateStatusOnly(machineKey);
        }, 350);
      }
    } catch (err) {
      const parsed = formatOpsError(err);
      const kindSuffix = parsed.kind ? ` (${parsed.kind})` : "";
      slot.updateReceipt = {
        tone: "error",
        title: `System update declined or failed${kindSuffix}`,
        outcome: parsed.kind || "error",
        message: parsed.message,
        nativeAction: "",
        hint: parsed.hint
      };
      showToast(parsed.message, true);
    } finally {
      slot.updateBusy = false;
      if (state.selectedMachine === machineKey && state.activeSublens === "operations") {
        renderCardsPane();
      }
    }
  }

  function updateOutcomeBadgeClass(outcome) {
    const v = String(outcome || "").trim().toLowerCase();
    if (!v || v === "unknown" || v === "never" || v === "none") return "badge";
    if (v.includes("fail") || v.includes("err")) return "badge crit";
    if (v.includes("ok") || v.includes("success") || v.includes("up_to_date") || v.includes("completed") || v.includes("clean")) {
      return "ops-badge-ok";
    }
    return "ops-badge-warn";
  }

  function buildSystemUpdateCard(machineKey, hostname, slot, hostReadOnly, hostReadOnlyReason) {
    const update = slot.update;
    syncUpdateJobPoll(machineKey, update);

    const card = el("section", { class: "ops-section ops-update-card" });
    const runBtnActive = Boolean(slot.updateDrawerOpen);
    card.appendChild(el("div", { class: "ops-section-head" },
      el("span", { class: "kicker", text: "System Updates & Firmware" }),
      el("div", { class: "ops-update-head-actions" },
        el("button", {
          class: "ghost-button sm",
          type: "button",
          disabled: slot.updateBusy || hostReadOnly,
          title: hostReadOnly ? hostReadOnlyReason : `Check for updates on ${hostname}`,
          text: slot.updateBusy ? "Working…" : "Check Updates",
          on: { click: () => executeUpdateCheck(machineKey) }
        }),
        el("button", {
          class: `primary-button sm${runBtnActive ? " active" : ""}`,
          type: "button",
          "aria-expanded": String(runBtnActive),
          text: "Install System Updates",
          on: {
            click: () => {
              slot.updateDrawerOpen = !slot.updateDrawerOpen;
              renderCardsPane();
            }
          }
        })
      )
    ));

    if (!update) {
      card.appendChild(el("div", {
        class: "ops-stat-sub",
        text: slot.updateError || "System update telemetry unavailable on this host."
      }));
    } else {
      // Badges row: Auto-update + schedule, Last outcome, Tracks pills
      const autoLabel = update.auto_update_enabled === true
        ? "Auto-update: On"
        : update.auto_update_enabled === false
          ? "Auto-update: Off"
          : "Auto-update: Unknown";
      const autoClass = update.auto_update_enabled === true
        ? "ops-badge-ok"
        : update.auto_update_enabled === false
          ? "ops-badge-warn"
          : "badge";
      const lastOutcome = String(update.last_outcome || update.state || "unknown");
      const tracks = Array.isArray(update.tracks) ? update.tracks : [];

      const badgesRow = el("div", { class: "ops-update-badges" },
        el("span", {
          class: autoClass,
          text: update.auto_update_schedule ? `${autoLabel} · ${update.auto_update_schedule}` : autoLabel
        }),
        el("span", {
          class: updateOutcomeBadgeClass(lastOutcome),
          title: update.last_run_at_ms ? `Last check ${formatEpochMsRelative(update.last_run_at_ms)}` : "",
          text: `Last: ${lastOutcome}`
        }),
        update.last_run_at_ms
          ? el("span", { class: "ops-update-meta-note", text: formatEpochMsRelative(update.last_run_at_ms) })
          : null,
        update.reboot_required
          ? el("span", { class: "ops-badge-warn", text: "Reboot required" })
          : null
      );
      if (tracks.length > 0) {
        const tracksWrap = el("div", { class: "ops-update-tracks", "aria-label": "Update tracks" },
          tracks.map((t) => el("span", { class: "ops-track-pill", text: String(t) }))
        );
        badgesRow.appendChild(tracksWrap);
      }
      card.appendChild(badgesRow);

      // Pending counts strip: Software, Security (amber if >0), Firmware (amber if >0)
      const swCount = update.pending_software_count ?? "Unknown";
      const secCount = update.pending_security_count ?? "Unknown";
      const fwCount = update.pending_firmware_count ?? "Unknown";

      card.appendChild(el("div", { class: "ops-update-counts" },
        el("div", { class: `ops-update-count-cell${swCount > 0 ? " is-active" : ""}` },
          el("span", { class: "ops-stat-label", text: "Software" }),
          el("span", { class: "ops-update-count-val", text: String(swCount) })
        ),
        el("div", { class: `ops-update-count-cell${secCount > 0 ? " is-warn" : ""}` },
          el("span", { class: "ops-stat-label", text: "Security" }),
          el("span", { class: "ops-update-count-val", text: String(secCount) })
        ),
        el("div", { class: `ops-update-count-cell${fwCount > 0 ? " is-warn" : ""}` },
          el("span", { class: "ops-stat-label", text: "Firmware" }),
          el("span", { class: "ops-update-count-val", text: String(fwCount) })
        )
      ));

      // Pending firmware updates list when non-empty
      const fwList = Array.isArray(update.firmware_updates) ? update.firmware_updates : [];
      if (fwList.length > 0) {
        const fwBox = el("div", { class: "ops-fw-list" },
          el("span", { class: "ops-stat-label", text: `Pending firmware capsules (${fwList.length})` }),
          el("ul", { class: "ops-fw-items" },
            fwList.map((fw) => el("li", { class: "ops-fw-item" },
              el("div", { class: "ops-fw-item-head" },
                el("strong", { text: fw.device || "Firmware device" }),
                el("code", {
                  class: "ops-mono",
                  text: `${fw.current_version || "?"} → ${fw.available_version || "?"}`
                })
              ),
              fw.summary ? el("div", { class: "ops-stat-sub", text: fw.summary }) : null
            ))
          )
        );
        card.appendChild(fwBox);
      }

      if (update.detail) {
        card.appendChild(el("div", { class: "ops-stat-sub", text: String(update.detail) }));
      }

      // Active / Recent Async Job Progress Box
      const job = update.active_job;
      if (job && typeof job === "object") {
        const jobState = String(job.state || "unknown");
        const jobActive = UPDATE_ACTIVE_JOB_STATES.has(jobState.toLowerCase());
        const hasPct = job.progress_pct !== null && job.progress_pct !== undefined && Number.isFinite(Number(job.progress_pct));
        const pct = hasPct ? Math.max(0, Math.min(100, Number(job.progress_pct))) : (jobState.toLowerCase() === "completed" ? 100 : null);
        const logLines = Array.isArray(job.log_tail) ? job.log_tail : [];

        const jobBox = el("div", { class: `ops-job-box${jobActive ? " is-running" : ""}` },
          el("div", { class: "ops-job-head" },
            el("div", { class: "ops-job-title-row" },
              el("span", {
                class: jobActive ? "ops-badge-warn" : updateOutcomeBadgeClass(jobState),
                text: jobState
              }),
              el("code", { class: "ops-mono", text: job.job_id || "update-job" }),
              job.scope ? el("span", { class: "ops-track-pill", text: `scope=${job.scope}` }) : null
            ),
            el("div", { class: "ops-job-meta" },
              job.phase ? el("span", { class: "ops-job-phase", text: job.phase }) : null,
              pct !== null ? el("span", { class: "ops-mono", text: `${pct}%` }) : null,
              jobActive ? el("span", { class: "ops-job-live", text: "Live · 2.5s" }) : null
            )
          ),
          el("div", {
            class: "ops-progress-track",
            role: "progressbar",
            "aria-valuemin": "0",
            "aria-valuemax": "100",
            "aria-valuenow": pct !== null ? String(pct) : undefined
          },
            el("div", {
              class: `ops-progress-fill${jobActive && pct === null ? " is-indeterminate" : ""}${jobState.toLowerCase().includes("fail") ? " is-error" : ""}`,
              style: pct !== null ? { width: `${pct}%` } : undefined
            })
          ),
          job.error ? el("div", { class: "ops-receipt-hint", text: `Error: ${job.error}` }) : null,
          logLines.length > 0
            ? el("div", { class: "ops-log-tail", role: "log", "aria-label": "Update job log tail" },
                logLines.map((line) => el("div", { class: "ops-log-line", text: String(line) }))
              )
            : null
        );
        card.appendChild(jobBox);
      }
    }

    // Safe 2-step Inline Confirm Drawer for Install System Updates
    if (slot.updateDrawerOpen) {
      const liveCmd = `update do install scope=${slot.updateScope} reboot=${slot.updateReboot}`;
      const runUnsupported = update?.supports_run === false;
      const startDisabled = slot.updateBusy || hostReadOnly || runUnsupported;
      const startTitle = hostReadOnly
        ? hostReadOnlyReason
        : runUnsupported
          ? "This host reports supports_run=false (declarative or unmanaged update pipeline)."
          : `Execute ${liveCmd} on ${hostname}`;

      const drawer = el("div", { class: "ops-confirm-drawer" },
        el("div", { class: "ops-confirm-head" },
          el("div", { class: "ops-confirm-title-wrap" },
            el("strong", { class: "ops-confirm-title", text: `Install System Updates — ${hostname}` }),
            commandPair(liveCmd)
          ),
          el("span", {
            class: "ops-confirm-desc",
            text: "Preview shows the exact native command without modifying the host."
          })
        ),
        el("div", { class: "ops-delay-row" },
          el("span", { class: "ops-delay-label", text: "Scope" }),
          el("div", { class: "ops-delay-pills", role: "group", "aria-label": "Update scope" },
            UPDATE_SCOPES.map((opt) => {
              const chosen = slot.updateScope === opt.id;
              return el("button", {
                class: `ops-delay-pill${chosen ? " active" : ""}`,
                type: "button",
                "aria-pressed": String(chosen),
                disabled: slot.updateBusy,
                text: opt.label,
                on: {
                  click: () => {
                    slot.updateScope = opt.id;
                    renderCardsPane();
                  }
                }
              });
            })
          )
        ),
        el("div", { class: "ops-delay-row" },
          el("span", { class: "ops-delay-label", text: "Reboot" }),
          el("div", { class: "ops-delay-pills", role: "group", "aria-label": "Reboot policy" },
            UPDATE_REBOOT_OPTIONS.map((opt) => {
              const chosen = slot.updateReboot === opt.id;
              return el("button", {
                class: `ops-delay-pill${chosen ? " active" : ""}`,
                type: "button",
                "aria-pressed": String(chosen),
                disabled: slot.updateBusy,
                text: opt.label,
                on: {
                  click: () => {
                    slot.updateReboot = opt.id;
                    renderCardsPane();
                  }
                }
              });
            })
          )
        ),
        el("div", { class: "ops-confirm-actions" },
          el("button", {
            class: "ghost-button sm",
            type: "button",
            disabled: slot.updateBusy,
            text: "Preview",
            on: {
              click: () => executeSystemUpdateRun(machineKey, {
                scope: slot.updateScope,
                reboot: slot.updateReboot,
                dryRun: true
              })
            }
          }),
          el("button", {
            class: "primary-button sm",
            type: "button",
            disabled: startDisabled,
            title: startTitle,
            text: slot.updateBusy ? "Starting…" : "Start Update",
            on: {
              click: () => executeSystemUpdateRun(machineKey, {
                scope: slot.updateScope,
                reboot: slot.updateReboot,
                dryRun: false
              })
            }
          }),
          el("button", {
            class: "ghost-button sm",
            type: "button",
            disabled: slot.updateBusy,
            text: "Cancel",
            on: {
              click: () => {
                slot.updateDrawerOpen = false;
                renderCardsPane();
              }
            }
          })
        ),
        hostReadOnly
          ? el("div", { class: "ops-confirm-ro-note", text: hostReadOnlyReason })
          : runUnsupported
            ? el("div", { class: "ops-confirm-ro-note", text: "Live update execution is disabled on this host (supports_run=false). Preview remains available." })
            : null
      );

      if (slot.updateReceipt) {
        drawer.appendChild(buildOpsReceiptBox(slot.updateReceipt, () => {
          slot.updateReceipt = null;
          renderCardsPane();
        }));
      }
      card.appendChild(drawer);
    } else if (slot.updateReceipt) {
      card.appendChild(buildOpsReceiptBox(slot.updateReceipt, () => {
        slot.updateReceipt = null;
        renderCardsPane();
      }));
    }

    return card;
  }

  async function executeOperationsAction(machineKey, actionDef, { dryRun = true, delay = "2s" } = {}) {
    const slot = getOperationsSlot(machineKey);
    if (slot.busy) return;
    slot.busy = true;
    const isThis = machineKey === "this";
    const peerId = isThis ? null : machineKey.slice(5);
    const delayPart = actionDef.supportsDelay && delay ? ` delay=${delay}` : "";
    const cmd = actionCommand(actionDef.ns, dryRun) + delayPart;

    slot.lastReceipt = {
      tone: "muted",
      title: dryRun ? `Planning ${actionDef.label}…` : `Executing ${actionDef.label}…`,
      outcome: "",
      message: cmd,
      nativeAction: "",
      hint: ""
    };
    if (state.selectedMachine === machineKey && state.activeSublens === "operations") {
      renderCardsPane();
    }

    try {
      const fullCmd = isThis ? cmd : `fleet/${peerId} ${cmd}`;
      const raw = dryRun ? await s2Get(fullCmd) : await s2Post(fullCmd);
      const receipt = isThis ? raw : unwrapOpsFleetResponse(raw, peerId);

      const outcome = requireReceipt(receipt, dryRun);
      const message = receipt?.message || outcome;
      const nativeAction = receipt?.native_action || "";
      slot.lastReceipt = {
        tone: dryRun ? "plan" : "ok",
        title: dryRun ? `Preview — ${actionDef.label}` : `${actionDef.label} accepted`,
        outcome,
        message,
        nativeAction,
        hint: ""
      };
      if (!dryRun) {
        showToast(`${actionDef.label}: ${outcome}`);
        setTimeout(() => {
          loadOperationsData(machineKey, true);
        }, 450);
      }
    } catch (err) {
      const parsed = formatOpsError(err);
      const kindSuffix = parsed.kind ? ` (${parsed.kind})` : "";
      slot.lastReceipt = {
        tone: "error",
        title: `${actionDef.label} declined or failed${kindSuffix}`,
        outcome: parsed.kind || "error",
        message: parsed.message,
        nativeAction: "",
        hint: parsed.hint
      };
      showToast(parsed.message, true);
    } finally {
      slot.busy = false;
      if (state.selectedMachine === machineKey && state.activeSublens === "operations") {
        renderCardsPane();
      }
    }
  }

  async function sendWakePacket(targetHost, dryRun) {
    try {
      const safeTarget = quoteShellArg(targetHost);
      const resp = dryRun
        ? await s2Get(`power plan wake ${safeTarget}`)
        : await s2Post(`power do wake ${safeTarget}`);
      const outcome = requireReceipt(resp, dryRun);
      const message = resp?.message || (dryRun
        ? `Would send Wake-on-LAN magic packet to ${targetHost}`
        : `Sent Wake-on-LAN magic packet to ${targetHost}`);
      const nativeAction = resp?.native_action || "";
      if (!dryRun) {
        showToast(`Wake packet sent to ${targetHost}`);
      }
      return {
        tone: dryRun ? "plan" : "ok",
        title: dryRun ? `Preview — Wake ${targetHost}` : `Wake packet sent — ${targetHost}`,
        outcome,
        message,
        nativeAction,
        hint: ""
      };
    } catch (err) {
      const parsed = formatOpsError(err);
      const kindSuffix = parsed.kind ? ` (${parsed.kind})` : "";
      showToast(parsed.message, true);
      return {
        tone: "error",
        title: `Wake-on-LAN failed${kindSuffix}`,
        outcome: parsed.kind || "error",
        message: parsed.message,
        nativeAction: "",
        hint: parsed.hint
      };
    }
  }

  function confirmedPolicyPreview(receipt, op) {
    return receipt?.namespace === "system.power.policy." + op && receiptDisposition(receipt, true).accepted
      && receipt.current?.operation === op && receipt.current.blockers?.length === 0
      && receipt.current.changes?.length > 0;
  }

  async function applyPowerPolicy(key, slot, op, preview) {
    if (slot.loading || slot.policyBusy || (!preview && (state.readOnly || slot.policyPreview !== op))) return;
    slot.policyBusy = true;
    slot.policyPreview = slot.policyReceipt = slot.policyActionError = null;
    renderCardsPane();
    try {
      const cmd = actionCommand("system.power.policy." + op, preview);
      const receipt = await s2ExecForMachine(key, cmd, { method: preview ? "GET" : "POST", timeoutMs: 30000 });
      slot.policyReceipt = receipt;
      if (preview && confirmedPolicyPreview(receipt, op)) slot.policyPreview = op;
    } catch (err) {
      slot.policyActionError = formatOpsError(err).message;
    } finally {
      slot.policyBusy = false;
      if (!preview) await loadOperationsData(key, true);
      if (key === state.selectedMachine && state.activeSublens === "operations") renderCardsPane();
    }
  }

  function buildPolicyCard(key, slot, readOnly, reason) {
    const policy = slot.policy;
    const panel = el("section", { class: "ops-section policy-panel" }, el("h3", { text: "Power policy" }));
    if (policy) {
      panel.appendChild(el("details", null,
        el("summary", { text: `${policy.provider} · ${policy.checkpoint ? "Restore checkpoint available" : "No restore checkpoint"}` }),
        Object.entries(policy.settings || {}).map(([name, value]) => el("code", { text: `${name} = ${value}` }))));
      for (const op of ["awake", "restore"]) {
        const busy = slot.policyBusy || slot.loading;
        const ready = slot.policyPreview === op;
        panel.appendChild(el("div", { class: "ops-confirm-actions" },
          el("button", { class: "ghost-button sm", type: "button", "data-preview-policy": op, text: "Preview " + op,
            disabled: busy, title: "power.policy plan " + op, on: { click: () => applyPowerPolicy(key, slot, op, true) } }),
          el("button", { class: "primary-button sm", type: "button", text: "Apply " + op,
            title: readOnly ? reason : ready ? "power.policy do " + op : "Preview unblocked changes first",
            disabled: busy || readOnly || !ready, on: { click: () => applyPowerPolicy(key, slot, op, false) } })));
      }
    }
    const report = slot.policyReceipt?.current || policy;
    for (const c of report?.changes || []) panel.appendChild(el("code", { text: `${c.setting}: ${c.from} → ${c.to}` }));
    for (const text of report?.warnings || []) panel.appendChild(el("p", { class: "muted-note", text }));
    for (const text of [...(report?.blockers || []), slot.policyError, slot.policyActionError]) {
      if (text) panel.appendChild(el("p", { class: "error-strip", text }));
    }
    if (slot.policyReceipt) panel.appendChild(renderNamespaceReceiptNode(slot.policyReceipt));
    return panel;
  }

  function renderOperationsSublens(container, machineKey, peerCard, rollup, _targetPrefix) {
    const isThis = machineKey === "this";
    const peerId = isThis ? null : machineKey.slice(5);
    const hostname = peerCard?.id || rollup?.hostname || peerId || "this";
    const hostReadOnly = state.readOnly || (!isThis && String(peerCard?.mode || "").toLowerCase() === "ro");
    const hostReadOnlyReason = isThis || state.readOnly
      ? (state.readOnlyClamp
          ? "Daemon was started with --read-only — live execution is disabled (Preview remains available)."
          : "Safety lock is engaged — unlock from localhost to execute live operations (Preview remains available).")
      : "Remote peer is serving in read-only mode — Preview works safely; live execution requires read-write mode.";

    const slot = getOperationsSlot(machineKey);
    if (!slot.loaded && !slot.loading) {
      container.appendChild(el("p", {
        class: "muted-note",
        text: `Loading power, session, and substrate status for ${hostname}…`
      }));
      loadOperationsData(machineKey, false);
      return;
    }

    if (slot.loading && !slot.loaded) {
      container.appendChild(el("p", {
        class: "muted-note",
        text: `Querying operations telemetry for ${hostname}…`
      }));
      return;
    }

    const wrap = el("div", { class: "ops-wrap" });

    // Top bar with refresh
    wrap.appendChild(el("div", { class: "ops-head" },
      el("span", { class: "kicker", text: `HOST OPERATIONS · ${hostname.toUpperCase()}` }),
      el("button", {
        class: "ghost-button sm",
        type: "button",
        disabled: slot.loading,
        text: slot.loading ? "Refreshing…" : "Refresh",
        on: { click: () => loadOperationsData(machineKey, true) }
      })
    ));

    if (slot.error) {
      wrap.appendChild(el("div", { class: "error-strip", text: slot.error }));
      container.appendChild(wrap);
      return;
    }

    const power = slot.power;
    const session = slot.session;
    const substrate = slot.substrate;

    // Prominent amber banner when a delayed power action is pending
    if (power?.pending_action) {
      const pending = power.pending_action;
      const cancelDef = OPS_ACTIONS.find((a) => a.id === "cancel");
      const countdown = formatPendingCountdown(pending);
      wrap.appendChild(el("div", { class: "ops-pending-banner", role: "alert" },
        el("div", { class: "ops-pending-info" },
          el("div", { class: "ops-pending-title-row" },
            el("span", { class: "ops-badge-warn", text: "Pending action" }),
            el("strong", { text: `Scheduled ${pending.action || "power action"}` }),
            countdown ? el("span", { class: "ops-pending-countdown", text: countdown }) : null
          ),
          pending.native_action
            ? el("code", { class: "ops-receipt-native", text: pending.native_action })
            : null
        ),
        el("button", {
          class: "danger-button sm",
          type: "button",
          disabled: slot.busy || hostReadOnly,
          title: hostReadOnly ? hostReadOnlyReason : "Immediately cancel the scheduled power action",
          text: slot.busy ? "Cancelling…" : "Cancel Pending",
          on: {
            click: () => executeOperationsAction(machineKey, cancelDef, { dryRun: false })
          }
        })
      ));
    }

    // ---- Top Status Strip (3 cards) ----
    const grid = el("div", { class: "ops-grid" });

    // Card 1: Uptime (System vs Session)
    const sysUptimeVal = rollup?.uptime_secs != null
      ? fmtUptime(rollup.uptime_secs)
      : (peerCard?.uptime_secs != null ? fmtUptime(peerCard.uptime_secs) : "—");
    const activeSessionCount = Number(session?.active_count || 0);
    const sessionUser = session?.primary_user || session?.user || "";
    const sessionUptimeVal = !session
      ? (slot.sessionError ? "Unavailable" : "—")
      : (activeSessionCount === 0
          ? "No active session"
          : (session.uptime_human || (session.uptime_secs != null ? fmtUptime(session.uptime_secs) : "Active")));
    const sessionSubParts = [];
    if (session && activeSessionCount > 0) {
      if (sessionUser) sessionSubParts.push(sessionUser);
      if (activeSessionCount > 1) sessionSubParts.push(`${activeSessionCount} sessions`);
    } else if (slot.sessionError) {
      sessionSubParts.push(slot.sessionError);
    }

    const uptimeCard = el("section", { class: "ops-stat-card" },
      el("div", { class: "ops-stat-head" },
        el("span", { class: "kicker", text: "Uptime" }),
        session?.locked === true
          ? el("span", { class: "ops-badge-warn", text: "Locked" })
          : (session && activeSessionCount > 0
              ? el("span", { class: "ops-badge-ok", text: "Active" })
              : null)
      ),
      el("div", { class: "ops-uptime-split" },
        el("div", { class: "ops-uptime-col" },
          el("span", { class: "ops-stat-label", text: "System uptime" }),
          el("span", { class: "ops-stat-value", text: sysUptimeVal }),
          el("span", { class: "ops-stat-sub", text: isThis ? "Kernel boot clock" : "Host uptime" })
        ),
        el("div", { class: "ops-uptime-col" },
          el("span", { class: "ops-stat-label", text: "Session uptime" }),
          el("span", { class: "ops-stat-value", text: sessionUptimeVal }),
          el("span", {
            class: "ops-stat-sub",
            text: sessionSubParts.length ? sessionSubParts.join(" · ") : (activeSessionCount === 0 && session ? "No interactive login" : "—")
          })
        )
      )
    );
    grid.appendChild(uptimeCard);

    // Card 2: Reboot Status
    const rebootRequired = Boolean(power?.reboot_required);
    const rebootReasons = Array.isArray(power?.reboot_reasons) ? power.reboot_reasons : [];
    const rebootBody = el("div", { class: "ops-stat-body" });
    if (!power) {
      rebootBody.appendChild(el("span", {
        class: "ops-stat-sub",
        text: slot.powerError || "Power telemetry unavailable on this host."
      }));
    } else if (rebootRequired) {
      if (rebootReasons.length > 0) {
        const list = el("ul", { class: "ops-reason-list" },
          rebootReasons.map((r) => el("li", { text: String(r) }))
        );
        rebootBody.appendChild(list);
      } else {
        rebootBody.appendChild(el("span", {
          class: "ops-stat-sub",
          text: "Host reports a pending reboot is required."
        }));
      }
    } else {
      rebootBody.appendChild(el("span", {
        class: "ops-stat-sub",
        text: "No pending kernel updates or host rename reboots detected."
      }));
    }
    if (power?.pending_action) {
      rebootBody.appendChild(el("div", {
        class: "ops-stat-pending-note",
        text: `Scheduled: ${power.pending_action.action} (${formatPendingCountdown(power.pending_action)})`
      }));
    }

    const rebootCard = el("section", { class: "ops-stat-card" },
      el("div", { class: "ops-stat-head" },
        el("span", { class: "kicker", text: "Reboot status" }),
        power
          ? (rebootRequired
              ? el("span", { class: "ops-badge-warn", text: "Reboot required" })
              : el("span", { class: "ops-badge-ok", text: "Up to date" }))
          : el("span", { class: "badge", text: "Unavailable" })
      ),
      rebootBody
    );
    grid.appendChild(rebootCard);

    // Card 3: Substrate Daemon
    const hostModeText = isThis
      ? (state.readOnlyClamp ? "Read-only (--read-only)" : (state.locked ? "Locked (ro)" : "Read-write (rw)"))
      : (String(peerCard?.mode || "").toLowerCase() === "ro" ? "Read-only (ro)" : (peerCard?.mode || "rw"));

    const substrateFacts = el("dl", { class: "ops-kv-list" });
    if (substrate) {
      const subUptime = substrate.uptime_human
        || (substrate.uptime_secs != null ? fmtUptime(substrate.uptime_secs) : "—");
      const kvRows = [
        ["Version", `v${substrate.version || "?"}${substrate.pid ? ` · pid ${substrate.pid}` : ""}`],
        ["Daemon uptime", subUptime],
        ["Supervisor", substrate.init_supervisor || "—"],
        ["Elevation", substrate.elevation ? `${substrate.elevation}${substrate.caller_user ? ` (${substrate.caller_user})` : ""}` : "—"],
        ["Host mode", hostModeText]
      ];
      for (const [k, v] of kvRows) {
        substrateFacts.appendChild(el("div", { class: "ops-kv-row" },
          el("dt", { text: k }),
          el("dd", { text: v })
        ));
      }
    } else {
      substrateFacts.appendChild(el("div", { class: "ops-stat-sub", text: slot.substrateError || "Substrate telemetry unavailable." }));
    }

    const substrateCard = el("section", { class: "ops-stat-card" },
      el("div", { class: "ops-stat-head" },
        el("span", { class: "kicker", text: "Substrate daemon" }),
        el("span", {
          class: hostReadOnly ? "ops-badge-warn" : "ops-badge-ok",
          text: hostReadOnly ? "Locked / RO" : "Ready"
        })
      ),
      substrateFacts
    );
    grid.appendChild(substrateCard);

    wrap.appendChild(grid);

    // ---- System Updates & Firmware Card ----
    wrap.appendChild(buildPolicyCard(machineKey, slot, hostReadOnly, hostReadOnlyReason));
    wrap.appendChild(buildSystemUpdateCard(machineKey, hostname, slot, hostReadOnly, hostReadOnlyReason));

    // ---- Admin Actions Grid + 2-step Inline Confirmation Drawer ----
    const actionsSection = el("section", { class: "ops-section" });
    actionsSection.appendChild(el("div", { class: "ops-section-head" },
      el("span", { class: "kicker", text: "Admin actions" }),
      el("span", {
        class: "ops-section-note",
        text: hostReadOnly
          ? "Read-only / locked: Preview enabled; live confirm disabled."
          : "All actions require 2-step confirmation below."
      })
    ));

    const visibleActions = OPS_ACTIONS.filter((a) => !a.visible || a.visible(power, session, substrate));
    const actionsGrid = el("div", { class: "ops-actions-grid" });
    for (const act of visibleActions) {
      const isSelected = slot.activeAction === act.id;
      const btnClass = act.danger
        ? `danger-button ops-action-btn${isSelected ? " active" : ""}`
        : `ghost-button ops-action-btn${isSelected ? " active" : ""}`;
      actionsGrid.appendChild(el("button", {
        class: btnClass,
        type: "button",
        "aria-expanded": String(isSelected),
        text: act.label,
        on: {
          click: () => {
            slot.activeAction = isSelected ? null : act.id;
            renderCardsPane();
          }
        }
      }));
    }
    actionsSection.appendChild(actionsGrid);

    const activeDef = visibleActions.find((a) => a.id === slot.activeAction) || null;
    if (activeDef) {
      const drawer = el("div", { class: `ops-confirm-drawer${activeDef.danger ? " is-danger" : ""}` });
      const liveCmd = `${actionCommand(activeDef.ns, false)}${activeDef.supportsDelay ? ` delay=${slot.delay}` : ""}`;
      drawer.appendChild(el("div", { class: "ops-confirm-head" },
        el("div", { class: "ops-confirm-title-wrap" },
          el("strong", { class: "ops-confirm-title", text: `${activeDef.label} — ${hostname}` }),
          commandPair(liveCmd)
        ),
        el("span", { class: "ops-confirm-desc", text: activeDef.desc })
      ));

      if (activeDef.supportsDelay) {
        const delayRow = el("div", { class: "ops-delay-row" },
          el("span", { class: "ops-delay-label", text: "Handoff delay" }),
          el("div", { class: "ops-delay-pills", role: "group", "aria-label": "Handoff delay" },
            OPS_DELAY_OPTIONS.map((opt) => {
              const chosen = slot.delay === opt;
              return el("button", {
                class: `ops-delay-pill${chosen ? " active" : ""}`,
                type: "button",
                "aria-pressed": String(chosen),
                disabled: slot.busy,
                text: opt,
                on: {
                  click: () => {
                    slot.delay = opt;
                    renderCardsPane();
                  }
                }
              });
            })
          )
        );
        drawer.appendChild(delayRow);
      }

      const btnRow = el("div", { class: "ops-confirm-actions" },
        el("button", {
          class: "ghost-button sm",
          type: "button",
          disabled: slot.busy,
          text: "Preview",
          on: {
            click: () => executeOperationsAction(machineKey, activeDef, { dryRun: true, delay: slot.delay })
          }
        }),
        el("button", {
          class: activeDef.danger ? "danger-button sm" : "primary-button sm",
          type: "button",
          disabled: slot.busy || hostReadOnly,
          title: hostReadOnly ? hostReadOnlyReason : `Execute ${liveCmd} on ${hostname}`,
          text: activeDef.confirmLabel || `Confirm ${activeDef.label}`,
          on: {
            click: () => executeOperationsAction(machineKey, activeDef, { dryRun: false, delay: slot.delay })
          }
        }),
        el("button", {
          class: "ghost-button sm",
          type: "button",
          disabled: slot.busy,
          text: "Cancel",
          on: {
            click: () => {
              slot.activeAction = null;
              renderCardsPane();
            }
          }
        })
      );
      drawer.appendChild(btnRow);

      if (hostReadOnly) {
        drawer.appendChild(el("div", { class: "ops-confirm-ro-note", text: hostReadOnlyReason }));
      }

      if (slot.lastReceipt) {
        drawer.appendChild(buildOpsReceiptBox(slot.lastReceipt, () => {
          slot.lastReceipt = null;
          renderCardsPane();
        }));
      }

      actionsSection.appendChild(drawer);
    } else if (slot.lastReceipt) {
      actionsSection.appendChild(buildOpsReceiptBox(slot.lastReceipt, () => {
        slot.lastReceipt = null;
        renderCardsPane();
      }));
    }

    wrap.appendChild(actionsSection);

    // ---- Wake-on-LAN (WoL) Card ----
    const wolNics = Array.isArray(power?.wol_nics) ? power.wol_nics : [];
    const cachedWol = findWolEntry(slot.wolCache, hostname);
    const canWakeTarget = wolNics.length > 0 || Boolean(cachedWol);
    const localReadOnly = Boolean(state.readOnly);

    const wolSection = el("section", { class: "ops-section" });
    wolSection.appendChild(el("div", { class: "ops-section-head" },
      el("span", { class: "kicker", text: "Wake-on-LAN (WoL)" }),
      el("div", { class: "ops-wol-actions" },
        el("button", {
          class: "ghost-button sm",
          type: "button",
          disabled: slot.wolBusy,
          text: "Preview",
          on: {
            click: async () => {
              slot.wolBusy = true;
              renderCardsPane();
              slot.wolReceipt = await sendWakePacket(hostname, true);
              slot.wolBusy = false;
              renderCardsPane();
            }
          }
        }),
        el("button", {
          class: "primary-button sm",
          type: "button",
          disabled: slot.wolBusy || localReadOnly,
          title: localReadOnly
            ? "Local daemon is in read-only/locked mode — Preview works safely"
            : `Send 102-byte UDP Wake-on-LAN magic packet for ${hostname}`,
          text: slot.wolBusy ? "Sending…" : "Send Wake Packet (WoL)",
          on: {
            click: async () => {
              slot.wolBusy = true;
              renderCardsPane();
              slot.wolReceipt = await sendWakePacket(hostname, false);
              slot.wolBusy = false;
              renderCardsPane();
            }
          }
        })
      )
    ));

    if (wolNics.length > 0) {
      const table = el("table", { class: "ops-wol-table" },
        el("thead", null,
          el("tr", null,
            el("th", { text: "Interface" }),
            el("th", { text: "MAC address" }),
            el("th", { text: "IPv4 broadcast" }),
            el("th", { text: "WoL status" })
          )
        ),
        el("tbody", null,
          wolNics.map((nic) => {
            let statusBadge;
            if (nic.wol_enabled === true) {
              statusBadge = el("span", { class: "ops-badge-ok", text: "Enabled" });
            } else if (nic.wol_enabled === false) {
              statusBadge = el("span", { class: "ops-badge-warn", text: "Disabled" });
            } else {
              statusBadge = el("span", { class: "badge", text: "Unknown" });
            }
            return el("tr", { title: nic.detail || "" },
              el("td", { class: "ops-mono", text: nic.interface || "—" }),
              el("td", { class: "ops-mono", text: nic.mac || "—" }),
              el("td", { class: "ops-mono", text: nic.ipv4_broadcast || "255.255.255.255" }),
              el("td", null, statusBadge, nic.detail ? el("span", { class: "ops-wol-detail", text: nic.detail }) : null)
            );
          })
        )
      );
      wolSection.appendChild(el("div", { class: "table-wrap ops-wol-wrap" }, table));
    } else if (cachedWol) {
      wolSection.appendChild(el("div", { class: "ops-stat-sub", text: `Cached WoL target: ${cachedWol.mac} (${cachedWol.broadcast_ip || "255.255.255.255"}) · last seen ${formatEpochMsRelative(cachedWol.last_seen_ms)}` }));
    } else {
      wolSection.appendChild(el("p", {
        class: "muted-note",
        text: canWakeTarget
          ? "Wake-on-LAN ready."
          : "No Wake-on-LAN NICs reported for this host."
      }));
    }

    if (slot.wolReceipt) {
      wolSection.appendChild(buildOpsReceiptBox(slot.wolReceipt, () => {
        slot.wolReceipt = null;
        renderCardsPane();
      }));
    }

    wrap.appendChild(wolSection);
    container.appendChild(wrap);
  }

  // ---------------------------- Packages Sub-Tab ---------------------------

  function createEmptyPackagesSlot() {
    return {
      loading: false,
      loaded: false,
      error: null,
      managers: [],
      managersError: null,
      packages: [],
      packagesError: null,
      suggestions: [],
      suggestionError: null,
      selectedIds: new Set(),
      previewedIds: null,
      updates: [],
      updatesError: null,
      filter: "",
      tab: "all",
      upgradeDrawerOpen: false,
      busy: false,
      receipt: null
    };
  }

  function getPackagesSlot(machineKey) {
    if (machineKey === "this") {
      if (!state.thisPackages) {
        state.thisPackages = createEmptyPackagesSlot();
      }
      return state.thisPackages;
    }
    const peerId = machineKey.slice(5);
    const entry = getPeerEntry(peerId);
    if (!entry.packages) {
      entry.packages = createEmptyPackagesSlot();
    }
    return entry.packages;
  }

  function extractPackageRows(resp) {
    if (!resp) return [];
    if (Array.isArray(resp.rows)) return resp.rows;
    if (Array.isArray(resp)) return resp;
    return [];
  }

  function extractPackageManagers(resp) {
    const entries = extractNamespaceEntries(resp);
    if (Array.isArray(entries?.managers)) return entries.managers;
    if (Array.isArray(resp?.managers)) return resp.managers;
    if (Array.isArray(resp?.rows)) return resp.rows;
    return [];
  }

  async function loadPackagesData(machineKey, force = false) {
    const slot = getPackagesSlot(machineKey);
    if (slot.loading || slot.busy) return;
    if (slot.loaded && !force) return;

    slot.selectedIds.clear();
    slot.updatePreview = null;
    slot.previewedIds = null;
    slot.loading = true;
    slot.error = null;
    if (state.selectedMachine === machineKey && state.activeSublens === "packages") {
      renderCardsPane();
    }

    try {
      const [mgrRes, pkgRes, updRes, suggested] = await Promise.allSettled([
        s2ExecForMachine(machineKey, "package.manager.inventory", { method: "GET", timeoutMs: 25000 }),
        s2ExecForMachine(machineKey, "package.inventory", { method: "GET", timeoutMs: 30000 }),
        s2ExecForMachine(machineKey, "package.updates details", { timeoutMs: 60000 }),
        s2ExecForMachine(machineKey, "package.suggestion.inventory", { timeoutMs: 15000 })
      ]);

      slot.suggestions = suggested.status === "fulfilled" ? extractPackageRows(suggested.value) : [];
      slot.suggestionError = suggested.status === "rejected"
        ? formatOpsError(suggested.reason).message
        : !Array.isArray(suggested.value?.rows) ? "Suggestions unavailable on this host." : null;
      if (mgrRes.status === "fulfilled") {
        slot.managers = extractPackageManagers(mgrRes.value);
        slot.managersError = null;
      } else {
        slot.managers = [];
        slot.managersError = formatOpsError(mgrRes.reason).message;
      }

      if (pkgRes.status === "fulfilled") {
        slot.packages = extractPackageRows(pkgRes.value);
        slot.packagesError = null;
      } else {
        slot.packages = [];
        slot.packagesError = formatOpsError(pkgRes.reason).message;
      }

      if (updRes.status === "fulfilled") {
        slot.updates = extractPackageRows(updRes.value);
        slot.updatesError = null;
      } else {
        slot.updates = [];
        slot.updatesError = formatOpsError(updRes.reason).message;
      }

      if (mgrRes.status === "rejected" && pkgRes.status === "rejected" && updRes.status === "rejected" && slot.suggestionError) {
        slot.error = slot.packagesError || slot.managersError || slot.updatesError || "Failed to load package inventory";
      }
      slot.loaded = true;
    } catch (err) {
      slot.error = formatOpsError(err).message;
      slot.loaded = true;
    } finally {
      slot.loading = false;
      if (state.selectedMachine === machineKey && state.activeSublens === "packages") {
        renderCardsPane();
      }
    }
  }

  async function executePackageAction(machineKey, action, { dryRun = false } = {}) {
    const slot = getPackagesSlot(machineKey);
    if (slot.busy) return;
    slot.busy = true;
    slot.updatePreview = slot.packageEvidence = null;
    const installing = action === "suggestions.install";
    const ids = [...slot.selectedIds].sort().join(" ");
    if (installing && (!ids || slot.loading || (!dryRun && slot.previewedIds !== ids))) {
      slot.busy = false;
      return;
    }
    slot.previewedIds = null;
    const label = installing ? "Install selected packages" : action === "refresh" ? "Refresh Index" : "Upgrade Packages";
    const innerCmd = `${actionCommand(installing ? "package.suggestion.install" : `package.${action}`, dryRun)}${installing ? " " + [...slot.selectedIds].sort().map(quoteShellArg).join(" ") : ""}`;
    slot.receipt = {
      tone: "muted",
      title: dryRun ? `Planning ${label}…` : `Running ${label}…`,
      outcome: "",
      message: s2CommandForMachine(machineKey, innerCmd),
      nativeAction: "",
      hint: ""
    };
    if (state.selectedMachine === machineKey && state.activeSublens === "packages") {
      renderCardsPane();
    }

    try {
      const receipt = await s2ExecForMachine(machineKey, innerCmd, {
        method: dryRun ? "GET" : "POST",
        timeoutMs: installing ? 310000 : 60000
      });
      if (installing) {
        if (receipt?.namespace !== "system.package.suggestion.install" || receipt.dry_run !== dryRun) {
          throw new Error("No matching package receipt. Refresh before trying again.");
        }
        slot.packageEvidence = receipt;
        if (dryRun && receiptDisposition(receipt, true).accepted && receipt.outcome === "planned_dry_run" &&
            Array.isArray(receipt.current?.suggestion_ids) &&
            [...receipt.current.suggestion_ids].sort().join(" ") === ids) {
          slot.previewedIds = ids;
        }
      }
      const outcome = requireReceipt(receipt, dryRun);
      if (installing && !dryRun) slot.selectedIds.clear();
      const message = receipt?.message || outcome;
      const nativeAction = receipt?.native_action || "";
      slot.receipt = {
        tone: dryRun ? "plan" : "ok",
        title: dryRun ? `Preview — ${label}` : `${label} ${outcome}`,
        outcome,
        message,
        nativeAction,
        hint: ""
      };
      if (!dryRun) {
        showToast(`${label}: ${outcome}`);
        setTimeout(() => {
          loadPackagesData(machineKey, true);
        }, 450);
      }
    } catch (err) {
      const parsed = formatOpsError(err);
      const kindSuffix = parsed.kind ? ` (${parsed.kind})` : "";
      slot.receipt = {
        tone: "error",
        title: `${label} declined or failed${kindSuffix}`,
        outcome: parsed.kind || "error",
        message: parsed.message,
        nativeAction: "",
        hint: parsed.hint
      };
      showToast(parsed.message, true);
    } finally {
      slot.busy = false;
      if (state.selectedMachine === machineKey && state.activeSublens === "packages") {
        renderCardsPane();
      }
    }
  }

  function pkgParadigmBadgeClass(paradigm) {
    const p = String(paradigm || "").toLowerCase();
    if (p === "declarative") return "ops-badge-warn";
    if (p === "image_atomic") return "badge action";
    return "ops-badge-ok";
  }

  function renderSuggestions(host, slot, machineKey, readOnly, reason) {
    if (slot.suggestionError || !slot.suggestions.length) {
      host.appendChild(el("p", { class: slot.suggestionError ? "error-strip" : "muted-note",
        text: slot.suggestionError || "No optional packages suggested for this machine." }));
      return;
    }
    const busy = slot.loading || slot.busy;
    const count = slot.selectedIds.size;
    const ready = count && slot.previewedIds === [...slot.selectedIds].sort().join(" ");
    const controls = el("div", { class: "ops-confirm-actions" },
      el("span", { class: "ops-section-note", text: `${count} selected · All optional` }),
      el("button", { type: "button", class: "ghost-button sm", text: "Preview install",
        disabled: busy || !count,
        on: { click: () => executePackageAction(machineKey, "suggestions.install", { dryRun: true }) } }),
      el("button", { type: "button", class: "primary-button sm", text: "Install selected",
        disabled: busy || readOnly || !ready,
        title: readOnly ? reason : ready ? "Install the previewed packages" : "Preview your selection first",
        on: { click: () => executePackageAction(machineKey, "suggestions.install") } })
    );
    host.appendChild(controls);
    if (readOnly) host.appendChild(el("p", { class: "ops-confirm-ro-note", text: reason }));
    const query = slot.filter.trim().toLowerCase();
    const matches = slot.suggestions.filter(s =>
      [s.id, s.name, s.category, s.capability, s.reason, s.benefit, s.helper, s.manager].join(" ").toLowerCase().includes(query));
    for (const s of matches) {
      const eligible = s.installable === true && /^[a-z][a-z0-9-]*$/.test(s.id);
      host.appendChild(el("label", { class: "pkg-suggestion" },
        el("input", { type: "checkbox", checked: slot.selectedIds.has(s.id), disabled: busy || !eligible,
          "aria-label": `Select ${s.name}`, on: { change: ev => {
            if (ev.target.checked) slot.selectedIds.add(s.id);
            else slot.selectedIds.delete(s.id);
            slot.packageEvidence = slot.receipt = null;
            slot.previewedIds = null;
            renderCardsPane();
          } } }),
        el("span", { class: "pkg-suggestion-detail" },
          el("strong", { text: s.name }),
          el("span", { text: s.reason }),
          el("code", { text: `${s.category} · ${s.manager} · ${s.helper} · ${s.capability}` })),
        el("span", { class: "cap-tag", text: eligible ? s.benefit : "Manual setup" })
      ));
    }
    if (!matches.length) host.appendChild(el("p", { class: "muted-note", text: "No suggestions match this filter." }));
    if (count) host.appendChild(el("p", { class: "muted-note",
      text: "Selected packages · " + slot.suggestions.filter(s => slot.selectedIds.has(s.id)).map(s => s.name).join(", ") }));
  }

  function pinnedSelector(row) {
    if (!["apt", "wua"].includes(row.manager) || !row.update_available || row.version === row.available_version) return null;
    // WUA UpdateIDs have no architecture dimension. APT must supply one.
    const fields = ["manager", "name", "origin", "version", "available_version"];
    if (row.manager === "apt" || row.arch) fields.push("arch");
    if (!fields.every(k => typeof row[k] === "string" && /^[a-zA-Z0-9][a-zA-Z0-9._:+\x7e-]*$/.test(row[k]))) return null;
    return "updates where " + fields.map(k => k + "=" + JSON.stringify(row[k])).join(" and ");
  }

  function matchesUpdatePreview(r, row) {
    const tx = r?.transaction_receipt;
    const plan = tx?.current;
    const t = plan?.targets?.[0];
    return r?.action === "system.package.updates.install" && r.matched_count === 1 &&
      r.disposition === "preview" && r.mode === "plan" && r.items?.length === 1 && r.items[0].outcome === "preview" &&
      !r.failed_count && !r.unattempted_count && tx?.namespace === r.action && tx.dry_run === true && tx.outcome === "planned_dry_run" &&
      plan?.blocked?.length === 0 && plan.targets?.length === 1 && plan.proof?.length === 1 && !!plan.proof[0] &&
      ["manager", "name", "arch", "origin"].every(k => t[k] === row[k]) &&
      t.installed_version === row.version && t.candidate_version === row.available_version;
  }

  async function installCandidate(key, slot, row, preview) {
    const selector = pinnedSelector(row);
    if (!selector || slot.busy || slot.loading || (!preview && (state.readOnly || slot.updatePreview !== selector))) return;
    slot.updatePreview = slot.previewedIds = slot.packageEvidence = slot.receipt = null;
    slot.busy = true;
    renderCardsPane();
    try {
      const cmd = selector + (preview ? " plan install" : " do install");
      const r = await s2ExecForMachine(key, cmd, { method: preview ? "GET" : "POST", timeoutMs: 310000 });
      if (r?.kind !== "selection_action_receipt") throw new Error("Missing selection receipt");
      slot.packageEvidence = r;
      if (preview && matchesUpdatePreview(r, row)) slot.updatePreview = selector;
    } catch (err) {
      const error = formatOpsError(err);
      slot.receipt = { tone: "error", title: "Candidate install unavailable", message: error.message, hint: error.hint };
    } finally {
      slot.busy = false;
      if (!preview) await loadPackagesData(key, true);
      if (state.selectedMachine === key && state.activeSublens === "packages") renderCardsPane();
    }
  }

  function candidateControls(key, slot, row, readOnly, reason) {
    const selector = pinnedSelector(row);
    if (!selector) return el("td", { class: "muted-note", text: ["apt", "wua"].includes(row.manager)
      ? "Incomplete candidate identity" : "unsupported_backend · Exact versions and dependencies cannot be proven." });
    const busy = slot.busy || slot.loading;
    const ready = slot.updatePreview === selector;
    return el("td", null, el("div", { class: "ops-confirm-actions" },
      el("button", { class: "ghost-button sm", type: "button", text: "Preview", disabled: busy,
        title: selector + " plan install", on: { click: () => installCandidate(key, slot, row, true) } }),
      el("button", { class: "primary-button sm", type: "button", text: "Install", disabled: readOnly || busy || !ready,
        title: readOnly ? reason : ready ? selector + " do install" : "Preview this exact version first",
        on: { click: () => installCandidate(key, slot, row, false) } })));
  }

  function renderPackagesTableInto(hostNode, slot, machineKey, readOnly, reason) {
    clearNode(hostNode);
    if (slot.tab === "suggested") return renderSuggestions(hostNode, slot, machineKey, readOnly, reason);

    const updateByKey = new Map();
    for (const u of slot.updates) {
      if (u?.id) updateByKey.set(String(u.id), u);
      const mk = `${u?.manager || ""}:${u?.name || ""}`;
      if (u?.name) updateByKey.set(mk, u);
    }

    const sourceRows = slot.tab === "updates"
      ? slot.updates
      : slot.packages.map((p) => {
          const matchedUpd = updateByKey.get(String(p?.id || "")) || updateByKey.get(`${p?.manager || ""}:${p?.name || ""}`);
          if (!matchedUpd) return p;
          return {
            ...p,
            available_version: p.available_version || matchedUpd.available_version,
            update_available: Boolean(p.update_available || matchedUpd.update_available || matchedUpd.available_version),
            security: Boolean(p.security || matchedUpd.security)
          };
        });

    const needle = String(slot.filter || "").trim().toLowerCase();
    const matched = needle
      ? sourceRows.filter((pkg) => {
          const hay = [
            pkg?.name,
            pkg?.version,
            pkg?.available_version,
            pkg?.manager,
            pkg?.origin,
            pkg?.summary,
            pkg?.arch
          ].filter(Boolean).join(" ").toLowerCase();
          return hay.includes(needle);
        })
      : sourceRows;

    const activeErr = slot.tab === "updates" ? slot.updatesError : slot.packagesError;
    if (activeErr && sourceRows.length === 0) {
      hostNode.appendChild(el("div", { class: "error-strip", text: activeErr }));
      return;
    }

    if (matched.length === 0) {
      hostNode.appendChild(el("p", {
        class: "muted-note",
        text: needle
          ? `No packages match "${slot.filter}".`
          : (slot.tab === "updates" ? "No pending package updates detected." : "0 packages returned for this host.")
      }));
      return;
    }

    const capped = matched.slice(0, PKG_ROW_CAP);
    const table = el("table", { class: "pkg-table" },
      el("thead", null,
        el("tr", null,
          el("th", { text: "Name" }),
          el("th", { text: "Version" }),
          el("th", { text: "Available" }),
          el("th", { text: "Manager" }),
          el("th", { text: "Origin" }),
          el("th", { text: "Summary" }),
          slot.tab === "updates" ? el("th", { text: "Pinned install" }) : null
        )
      ),
      el("tbody", null,
        capped.map((pkg) => {
          const hasUpdate = Boolean(pkg.update_available || pkg.available_version);
          const isSec = Boolean(pkg.security);
          return el("tr", null,
            el("td", { class: "pkg-name-cell" },
              el("span", { class: "pkg-name-text", text: pkg.name || pkg.id || "—" }),
              isSec ? el("span", { class: "pkg-badge-sec", text: "security" }) : null,
              hasUpdate && !isSec ? el("span", { class: "pkg-badge-upd", text: "update" }) : null
            ),
            el("td", { class: "ops-mono pkg-ver-cell", text: pkg.version || "—" }),
            el("td", {
              class: `ops-mono pkg-ver-cell${hasUpdate ? " pkg-avail-highlight" : ""}`,
              text: pkg.available_version || "—"
            }),
            el("td", null,
              pkg.manager ? el("span", { class: "ops-track-pill", text: pkg.manager }) : el("span", { text: "—" })
            ),
            el("td", { class: "pkg-origin-cell", text: pkg.origin || "—" }),
            el("td", { class: "pkg-summary-cell", text: pkg.summary || "—", title: pkg.summary || "" }),
            slot.tab === "updates" ? candidateControls(machineKey, slot, pkg, readOnly, reason) : null
          );
        })
      )
    );

    hostNode.appendChild(el("div", { class: "table-wrap pkg-table-wrap" }, table));

    const footerText = matched.length > PKG_ROW_CAP
      ? `Showing ${PKG_ROW_CAP} of ${matched.length} matches — refine search`
      : `Showing ${matched.length} of ${sourceRows.length} ${slot.tab === "updates" ? "pending updates" : "packages"}`;
    hostNode.appendChild(el("div", { class: "pkg-table-footer", text: footerText }));
  }

  function renderPackagesSublens(container, machineKey, peerCard, rollup, _targetPrefix) {
    const isThis = machineKey === "this";
    const peerId = isThis ? null : machineKey.slice(5);
    const hostname = peerCard?.id || rollup?.hostname || peerId || "this";
    const hostReadOnly = state.readOnly || (!isThis && String(peerCard?.mode || "").toLowerCase() === "ro");
    const hostReadOnlyReason = isThis || state.readOnly
      ? (state.readOnlyClamp
          ? "Daemon was started with --read-only — live package mutations are disabled (Preview remains available)."
          : "Safety lock is engaged — unlock from localhost to refresh or upgrade packages (Preview remains available).")
      : "Remote peer is serving in read-only mode — Preview works safely; live upgrades require read-write mode.";

    const slot = getPackagesSlot(machineKey);
    if (!slot.loaded && !slot.loading) {
      container.appendChild(el("p", {
        class: "muted-note",
        text: `Loading package managers and installed packages for ${hostname}…`
      }));
      loadPackagesData(machineKey, false);
      return;
    }

    if (slot.loading && !slot.loaded) {
      container.appendChild(el("p", {
        class: "muted-note",
        text: `Querying package inventory for ${hostname}…`
      }));
      return;
    }

    const wrap = el("div", { class: "ops-wrap pkg-wrap" });

    // Top bar
    wrap.appendChild(el("div", { class: "ops-head" },
      el("span", { class: "kicker", text: `SOFTWARE PACKAGES · ${hostname.toUpperCase()}` }),
      el("span", {
        class: "ops-section-note",
        text: `${slot.packages.length} installed · ${slot.updates.length} updates`
      })
    ));

    if (slot.error) {
      wrap.appendChild(el("div", { class: "error-strip", text: slot.error }));
      container.appendChild(wrap);
      return;
    }

    // ---- Managers Strip ----
    const managersRow = el("div", { class: "pkg-managers-row" });
    if (slot.managers.length > 0) {
      for (const mgr of slot.managers) {
        const paradigm = String(mgr.paradigm || "imperative");
        managersRow.appendChild(el("div", {
          class: "pkg-manager-pill",
          title: mgr.detail || `${mgr.name} (${paradigm})`
        },
          el("strong", { class: "pkg-manager-name", text: mgr.name || "manager" }),
          el("span", { class: pkgParadigmBadgeClass(paradigm), text: paradigm }),
          mgr.detail ? el("span", { class: "pkg-manager-detail", text: mgr.detail }) : null
        ));
      }
    } else {
      managersRow.appendChild(el("span", {
        class: "ops-stat-sub",
        text: slot.managersError || "No native package managers reported on this host."
      }));
    }
    wrap.appendChild(managersRow);

    // ---- Toolbar ----
    const tableHost = el("div", { class: "pkg-table-host" });
    const allDeclarative = slot.managers.length > 0
      && slot.managers.every((m) => String(m.paradigm || "").toLowerCase() === "declarative");
    const anySupportsUpgrade = slot.managers.length === 0
      || slot.managers.some((m) => m.supports_upgrade !== false);
    const anySupportsRefresh = slot.managers.length === 0
      || slot.managers.some((m) => m.supports_updates_check !== false);

    const filterInput = el("input", {
      class: "composer-input pkg-filter-input",
      type: "search",
      value: slot.filter,
      placeholder: "Filter packages…",
      "aria-label": "Filter packages",
      autocomplete: "off",
      spellcheck: "false",
      on: {
        input: (ev) => {
          slot.filter = ev.target.value;
          renderPackagesTableInto(tableHost, slot, machineKey, hostReadOnly || state.readOnly, hostReadOnlyReason);
        }
      }
    });

    const toolbar = el("div", { class: "pkg-toolbar" },
      filterInput,
      el("div", { class: "seg-row pkg-tab-toggle", role: "tablist", "aria-label": "Package view" },
        el("button", {
          class: `seg-btn${slot.tab === "all" ? " active" : ""}`,
          type: "button",
          role: "tab",
          "aria-selected": String(slot.tab === "all"),
          text: `All (${slot.packages.length})`,
          on: {
            click: () => {
              slot.tab = "all";
              renderCardsPane();
            }
          }
        }),
        el("button", {
          class: `seg-btn${slot.tab === "updates" ? " active" : ""}`,
          type: "button",
          role: "tab",
          "aria-selected": String(slot.tab === "updates"),
          text: `Updates (${slot.updates.length})`,
          on: {
            click: () => {
              slot.tab = "updates";
              renderCardsPane();
            }
          }
        }),
        el("button", {
          class: `seg-btn${slot.tab === "suggested" ? " active" : ""}`,
          type: "button", role: "tab", "aria-selected": String(slot.tab === "suggested"),
          text: slot.suggestionError ? "Suggested" : `Suggested (${slot.suggestions.length})`,
          on: { click: () => {
            slot.tab = "suggested";
            slot.upgradeDrawerOpen = false;
            renderCardsPane();
          } }
        })
      ),
      el("div", { class: "pkg-toolbar-actions" },
        el("button", {
          class: "ghost-button sm",
          type: "button",
          disabled: slot.loading || slot.busy,
          text: slot.loading ? "Refreshing…" : "Refresh",
          on: { click: () => loadPackagesData(machineKey, true) }
        }),
        slot.tab === "all" ? el("button", {
          class: `primary-button sm${slot.upgradeDrawerOpen ? " active" : ""}`,
          type: "button",
          "aria-expanded": String(slot.upgradeDrawerOpen),
          text: "Upgrade",
          on: {
            click: () => {
              slot.upgradeDrawerOpen = !slot.upgradeDrawerOpen;
              renderCardsPane();
            }
          }
        }) : null
      )
    );
    wrap.appendChild(toolbar);

    // ---- Upgrade Inline Action Drawer ----
    if (slot.tab === "all" && slot.upgradeDrawerOpen) {
      const declarativeReason = "All detected package managers are declarative (e.g. NixOS). Imperative package upgrades are honestly disabled — update your declarative configuration and rebuild the host.";
      const drawer = el("div", { class: "ops-confirm-drawer" },
        el("div", { class: "ops-confirm-head" },
          el("div", { class: "ops-confirm-title-wrap" },
            el("strong", { class: "ops-confirm-title", text: `Package Maintenance — ${hostname}` }),
            commandPair("package do upgrade")
          ),
          el("span", {
            class: "ops-confirm-desc",
            text: "Preview inspects the upgrade plan safely before applying package changes."
          })
        ),
        allDeclarative
          ? el("div", { class: "ops-confirm-ro-note", text: declarativeReason })
          : null,
        el("div", { class: "ops-confirm-actions" },
          el("button", {
            class: "ghost-button sm",
            type: "button",
            disabled: slot.busy || allDeclarative,
            title: allDeclarative ? declarativeReason : `Preview package.upgrade on ${hostname}`,
            text: "Preview",
            on: { click: () => executePackageAction(machineKey, "upgrade", { dryRun: true }) }
          }),
          el("button", {
            class: "ghost-button sm",
            type: "button",
            disabled: slot.busy || hostReadOnly || allDeclarative || !anySupportsRefresh,
            title: allDeclarative
              ? declarativeReason
              : hostReadOnly
                ? hostReadOnlyReason
                : `Refresh package metadata index on ${hostname}`,
            text: "Refresh Index",
            on: { click: () => executePackageAction(machineKey, "refresh", { dryRun: false }) }
          }),
          el("button", {
            class: "primary-button sm",
            type: "button",
            disabled: slot.busy || hostReadOnly || allDeclarative || !anySupportsUpgrade,
            title: allDeclarative
              ? declarativeReason
              : hostReadOnly
                ? hostReadOnlyReason
                : !anySupportsUpgrade
                  ? "No detected package manager supports imperative upgrades on this host."
                  : `Upgrade packages on ${hostname}`,
            text: slot.busy ? "Working…" : "Upgrade Packages",
            on: { click: () => executePackageAction(machineKey, "upgrade", { dryRun: false }) }
          }),
          el("button", {
            class: "ghost-button sm",
            type: "button",
            disabled: slot.busy,
            text: "Close",
            on: {
              click: () => {
                slot.upgradeDrawerOpen = false;
                renderCardsPane();
              }
            }
          })
        ),
        !allDeclarative && hostReadOnly
          ? el("div", { class: "ops-confirm-ro-note", text: hostReadOnlyReason })
          : null
      );

      if (slot.receipt) {
        drawer.appendChild(buildOpsReceiptBox(slot.receipt, () => {
          slot.receipt = null;
          renderCardsPane();
        }));
      }
      wrap.appendChild(drawer);
    } else if (slot.receipt) {
      wrap.appendChild(buildOpsReceiptBox(slot.receipt, () => {
        slot.receipt = null;
        renderCardsPane();
      }));
    }

    if (slot.packageEvidence) {
      const r = slot.packageEvidence;
      if (slot.tab === "updates" && r.kind === "selection_action_receipt") wrap.appendChild(renderSelectionReceipt(r));
      if (slot.tab === "suggested" && r.namespace === "system.package.suggestion.install") {
        wrap.appendChild(renderNamespaceReceiptNode(r));
      }
    }
    // ---- Packages Table ----
    renderPackagesTableInto(tableHost, slot, machineKey, hostReadOnly || state.readOnly, hostReadOnlyReason);
    wrap.appendChild(tableHost);

    container.appendChild(wrap);
  }

  // ---------------------------- Controls Sub-Tab (Auto-Rendered) -----------

  function unwrapFleetResponse(resp) {
    if (resp && resp.kind === "fleet_result") {
      if (Array.isArray(resp.results) && resp.results.length > 0) {
        return resp.results[0].response || null;
      }
      if (Array.isArray(resp.failures) && resp.failures.length > 0) {
        throw { kind: "fleet", error: resp.failures[0].error || "Remote peer execution failed" };
      }
    }
    return resp;
  }

  function quoteShellArg(raw) {
    const s = String(raw ?? "");
    if (!s || /^(?:and|or|then|also|as|plan|do|watch)$/i.test(s) || /[\s"'()\\]/.test(s)) {
      return `"${s.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`;
    }
    return s;
  }

  function formatByteSize(bytes) {
    const n = Number(bytes || 0);
    if (!Number.isFinite(n) || n <= 0) return "0 B";
    if (n < 1024) return `${Math.round(n)} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KiB`;
    return `${(n / (1024 * 1024)).toFixed(2)} MiB`;
  }

  function normalizeHexColor(raw, fallback = "#1e1e2e") {
    const s = String(raw || "").trim().toLowerCase();
    if (/^#[0-9a-f]{6}$/.test(s)) return s;
    if (/^[0-9a-f]{6}$/.test(s)) return `#${s}`;
    if (/^#[0-9a-f]{3}$/.test(s)) {
      return `#${s[1]}${s[1]}${s[2]}${s[2]}${s[3]}${s[3]}`;
    }
    return fallback;
  }

  function getControlsSlot(machineKey) {
    if (machineKey === "this") {
      if (!state.thisControls) {
        state.thisControls = {
          loading: false,
          loaded: false,
          error: null,
          capabilities: [],
          audio: null,
          playbackDevices: [],
          recordingDevices: [],
          appearance: null,
          clock: null,
          clipboardMimes: [],
          lastReceipt: null
        };
      }
      return state.thisControls;
    }
    const peerId = machineKey.slice(5);
    const entry = getPeerEntry(peerId);
    if (!entry.controls) {
      entry.controls = {
        loading: false,
        loaded: false,
        error: null,
        capabilities: [],
        audio: null,
        playbackDevices: [],
        recordingDevices: [],
        appearance: null,
        clock: null,
        clipboardMimes: [],
        lastReceipt: null
      };
    }
    return entry.controls;
  }

  async function fetchNamespaceForMachine(machineKey, nsPath) {
    if (machineKey === "this") {
      return s2Get(`get ${nsPath}`);
    }
    const peerId = machineKey.slice(5);
    const resp = await s2Get(`fleet/${peerId} get ${nsPath}`);
    return unwrapFleetResponse(resp);
  }

  async function loadControlsData(machineKey, force = false) {
    const slot = getControlsSlot(machineKey);
    if (slot.loading) return;
    if (slot.loaded && !force) return;

    slot.loading = true;
    slot.error = null;
    if (state.selectedMachine === machineKey && state.activeSublens === "controls") {
      renderCardsPane();
    }

    try {
      const capResp = machineKey === "this"
        ? await s2Get("capability.inventory")
        : unwrapFleetResponse(await s2Get(`fleet/${machineKey.slice(5)} capability.inventory`));

      const caps = Array.isArray(capResp?.rows) ? capResp.rows : [];
      slot.capabilities = caps.filter(c=>c.implemented!==false && c.caller_permitted!==false);
      const capNames = new Set(caps.filter(c=>c.implemented!==false && c.caller_permitted!==false).map((c) => String(c.namespace || "").toLowerCase()));
      const hasPrefix = (prefix) => [...capNames].some((n) => n === prefix || n.startsWith(`${prefix}.`));

      const tasks = [];
      const addTask = (key, nsPath) => {
        tasks.push(
          fetchNamespaceForMachine(machineKey, nsPath)
            .then((data) => ({ key, data }))
            .catch(() => ({ key, data: null }))
        );
      };

      if (hasPrefix("system.audio")) {
        addTask("audio", "system.audio.playback");
        if (capNames.has("system.audio.playback.inventory")) {
          addTask("playbackDevices", "system.audio.playback.inventory");
        }
        if (capNames.has("system.audio.recording.inventory")) {
          addTask("recordingDevices", "system.audio.recording.inventory");
        }
      }
      if (hasPrefix("system.appearance")) {
        addTask("appearance", "system.appearance");
      }
      if (hasPrefix("system.clock")) {
        addTask("clock", "system.clock");
      }
      if (hasPrefix("system.clipboard") && capNames.has("system.clipboard.formats")) {
        addTask("clipboardMimes", "system.clipboard.formats");
      }

      const settled = await Promise.all(tasks);
      const map = new Map(settled.map((item) => [item.key, item.data]));

      slot.audio = map.get("audio") || null;
      slot.playbackDevices = Array.isArray(map.get("playbackDevices")?.rows)
        ? map.get("playbackDevices").rows
        : [];
      slot.recordingDevices = Array.isArray(map.get("recordingDevices")?.rows)
        ? map.get("recordingDevices").rows
        : [];
      slot.appearance = map.get("appearance") || null;
      slot.clock = map.get("clock") || null;
      const mimeResp = map.get("clipboardMimes");
      slot.clipboardMimes = Array.isArray(mimeResp?.rows)
        ? mimeResp.rows
        : (Array.isArray(mimeResp?.value?.entries) ? mimeResp.value.entries : []);
      slot.loaded = true;
    } catch (e) {
      slot.error = e?.error || "Failed to load host capability controls";
      slot.loaded = true;
    } finally {
      slot.loading = false;
      if (state.selectedMachine === machineKey && state.activeSublens === "controls") {
        renderCardsPane();
      }
    }
  }

  async function executeControlMutation(machineKey, opts) {
    const {
      verb = "set",
      nsPath,
      value,
      fit,
      args = [],
      isReadOnly = false,
      refreshAfter = true
    } = opts;
    const slot = getControlsSlot(machineKey);
    const dryRun = Boolean(isReadOnly);

    try {
      const parts = [];
      if (machineKey !== "this") {
        parts.push(`fleet/${machineKey.slice(5)}`);
      }
      if (verb === "set") {
        if (dryRun) parts.push("plan");
        parts.push("set", nsPath);
      } else {
        parts.push(actionCommand(nsPath, dryRun));
      }
      if (value !== undefined) parts.push(quoteShellArg(value));
      if (fit !== undefined && fit !== "") parts.push(quoteShellArg(fit));
      for (const a of args) parts.push(quoteShellArg(a));
      const cmd = parts.join(" ");
      const raw = dryRun ? await s2Get(cmd) : await s2Post(cmd);
      const resp = machineKey === "this" ? raw : unwrapFleetResponse(raw);

      slot.lastReceipt = resp;
      showToast(resp?.message || (dryRun ? `Preview for ${nsPath}` : `Updated ${nsPath}`));
      if (state.selectedMachine === machineKey && state.activeSublens === "controls") {
        renderCardsPane();
      }
      if (!dryRun && refreshAfter) {
        await loadControlsData(machineKey, true);
      }
    } catch (e) {
      showToast(e?.error || `Failed to ${verb} ${nsPath}`, true);
    }
  }

  function instancePath(resource, id) {
    return String(id).includes(".") ? resource + "[" + id + "]" : resource + "/" + id;
  }

  function renderAudioDeviceRows(title, dirNamespace, devices, machineKey, isReadOnly) {
    if (!Array.isArray(devices) || devices.length === 0) return null;
    const list = el("div", { class: "ctrl-dev-list" });
    for (const dev of devices) {
      const pct = Math.max(0, Math.min(100, Math.round(Number(dev.volume ?? 0) * 100)));
      const muted = Boolean(dev.muted);
      const readout = el("span", { class: "ctrl-readout", text: `${pct}%` });
      const slider = el("input", {
        class: "ctrl-range",
        type: "range",
        min: "0",
        max: "100",
        step: "1",
        value: String(pct),
        "aria-label": `${dev.name || dev.id} volume`,
        on: {
          input: (ev) => { readout.textContent = `${ev.target.value}%`; },
          change: (ev) => {
            const level = Number((Number(ev.target.value) / 100).toFixed(2));
            executeControlMutation(machineKey, {
              verb: "set",
              nsPath: instancePath(dirNamespace, dev.id) + ".volume",
              value: level,
              isReadOnly
            });
          }
        }
      });

      const muteBtn = el("button", {
        class: `ctrl-mute-btn${muted ? " is-muted" : ""}`,
        type: "button",
        "aria-pressed": String(muted),
        title: muted ? "Unmute device" : "Mute device",
        on: {
          click: () => executeControlMutation(machineKey, {
            verb: "set",
            nsPath: instancePath(dirNamespace, dev.id) + ".muted",
            value: !muted,
            isReadOnly
          })
        }
      },
        buildMetaIcon(muted ? "muted" : "audio", { compact: true, title: muted ? "Muted" : "Active" }),
        el("span", { text: muted ? "Muted" : "Mute" })
      );

      const metaParts = [dev.id];
      if (dev.is_default) metaParts.push("default");
      if (dev.connected === false) metaParts.push("disconnected");

      list.appendChild(el("div", { class: "ctrl-dev-row" },
        el("div", { class: "ctrl-dev-info" },
          el("div", { class: "ctrl-dev-name" },
            el("span", {
              class: `status-dot ${dev.connected === false ? "muted" : dev.is_default ? "ok" : ""}`,
              "aria-hidden": "true"
            }),
            el("span", { text: dev.name || dev.id })
          ),
          el("div", { class: "ctrl-dev-id", text: metaParts.join(" · ") })
        ),
        el("div", { class: "ctrl-dev-controls" }, slider, readout, muteBtn)
      ));
    }

    return el("div", null,
      el("div", { class: "ctrl-subhead", text: title }),
      list
    );
  }

  // ---------------------------- Live Night-Garden Audio Spectrum -----------

  const SPECTRUM_BINS_OPTIONS = [3, 8, 16, 24, 32];
  const SPECTRUM_LAYOUT_OPTIONS = ["mono", "stereo", "native"];
  const SPECTRUM_CHANNEL_ORDER = ["fl", "fr", "fc", "lfe", "rl", "rr", "sl", "sr", "left", "right"];

  function buildWaveformIcon() {
    const svg = svgEl("svg", {
      class: "spectrum-icon",
      viewBox: "0 0 16 16",
      fill: "none",
      "aria-hidden": "true"
    });
    const bars = [
      [2.5, 6.2, 9.8],
      [5.25, 3.6, 12.4],
      [8, 2.2, 13.8],
      [10.75, 4.4, 11.6],
      [13.5, 6.5, 9.5]
    ];
    for (const [x, y1, y2] of bars) {
      svg.appendChild(svgEl("path", {
        d: `M${x} ${y1}V${y2}`,
        stroke: "currentColor",
        "stroke-width": "1.5",
        "stroke-linecap": "round"
      }));
    }
    return svg;
  }

  function buildSpectrumWatchCmd(devicePath, bins, layout) {
    const target = quoteShellArg(String(devicePath || "playback.spectrum"));
    return `watch ${target} bins=${bins} layout=${layout} every 33ms`;
  }

  function buildSpectrumSseUrl(absolute = false) {
    const cmd = buildSpectrumWatchCmd(spectrumState.devicePath, spectrumState.bins, spectrumState.layout);
    const rel = `/api/v1/s2?c=${encodeURIComponent(cmd)}`;
    if (!absolute) return rel;
    const koiBase = state.koi?.connected
      ? safeHttpUrl(state.koi.s2_https_url).replace(/\/+$/, "")
      : "";
    return `${koiBase || window.location.origin}${rel}`;
  }

  function resetSpectrumBuffers() {
    spectrumState.current = [];
    spectrumState.peaks = [];
    spectrumState.left = [];
    spectrumState.right = [];
    spectrumState.leftPeaks = [];
    spectrumState.rightPeaks = [];
    spectrumState.channels.clear();
    spectrumState.lastFrame = null;
    spectrumState.lastFrameTs = 0;
    spectrumState.beatUntil = 0;
    spectrumState.beatVisualOn = false;
  }

  function syncSpectrumUiState(statusLabel) {
    const active = spectrumState.active;
    const label = statusLabel || (active ? "live" : "idle");

    if (spectrumState.panelEl) {
      spectrumState.panelEl.classList.toggle("is-live", active);
    }
    if (spectrumState.stageEl) {
      spectrumState.stageEl.classList.toggle("is-live", active);
      if (!active) spectrumState.stageEl.classList.remove("is-beat");
    }
    if (spectrumState.dotEl) {
      spectrumState.dotEl.className = `status-dot ${active ? "live" : label === "error" ? "crit" : "muted"}`;
    }
    if (spectrumState.statusEl) {
      spectrumState.statusEl.textContent = label;
    }
    if (spectrumState.toggleBtn) {
      spectrumState.toggleBtn.className = active ? "ghost-button sm" : "primary-button sm";
      spectrumState.toggleBtn.textContent = active ? "Stop" : "Visualize";
      spectrumState.toggleBtn.setAttribute("aria-pressed", String(active));
    }
  }

  function updateSpectrumReadout(frame) {
    const host = spectrumState.readoutEl;
    if (!host) return;
    clearNode(host);

    if (!spectrumState.active) {
      host.appendChild(el("span", {
        text: `Idle · 0% CPU · ${spectrumState.bins} bins · ${spectrumState.layout}`
      }));
      host.appendChild(el("span", {
        class: "spectrum-readout-state",
        text: "click Visualize to stream"
      }));
      return;
    }

    if (!frame) {
      host.appendChild(el("span", {
        text: `Connecting to watch ${spectrumState.devicePath} · ${spectrumState.bins} bins · ${spectrumState.layout}`
      }));
      host.appendChild(el("span", { class: "spectrum-readout-state", text: "waiting" }));
      return;
    }

    const rms = Number(frame.rms || 0);
    const peak = Number(frame.peak || 0);
    const centroid = Math.round(Number(frame.centroid_hz || 0));
    const bins = Number(frame.bins || spectrumState.bins);
    const layout = String(frame.layout || spectrumState.layout);
    const playing = rms >= 0.002 || peak >= 0.005;

    host.appendChild(el("span", {
      text: `RMS ${rms.toFixed(2)} · PEAK ${peak.toFixed(2)} · CENTROID ${centroid} Hz · ${bins} bins · ${layout}`
    }));
    host.appendChild(el("span", {
      class: `spectrum-readout-state${playing ? " playing" : ""}`,
      text: playing ? "playing" : "silent"
    }));
  }

  function lerpSpectrumBands(curArr, peakArr, targetArr, count, dt) {
    while (curArr.length < count) curArr.push(0);
    while (peakArr.length < count) peakArr.push(0);
    if (curArr.length > count) curArr.length = count;
    if (peakArr.length > count) peakArr.length = count;

    const attack = dt > 0 ? (1 - Math.exp(-dt * 28)) : 1;
    const decay = dt > 0 ? (1 - Math.exp(-dt * 9)) : 1;
    const peakFall = dt > 0 ? dt * 0.42 : 0;

    for (let i = 0; i < count; i += 1) {
      const raw = Number(targetArr?.[i] || 0);
      const target = Number.isFinite(raw) ? Math.max(0, Math.min(1, raw)) : 0;
      const prev = curArr[i] || 0;
      const next = target >= prev
        ? prev + (target - prev) * attack
        : prev + (target - prev) * decay;
      curArr[i] = next < 0.001 ? 0 : next;

      const prevPeak = peakArr[i] || 0;
      peakArr[i] = next >= prevPeak ? next : Math.max(next, prevPeak - peakFall);
    }
  }

  function fillRoundedTopRect(ctx, x, y, w, h, radius) {
    if (w <= 0 || h <= 0) return;
    const r = Math.min(radius, w / 2, h);
    ctx.beginPath();
    ctx.moveTo(x, y + h);
    ctx.lineTo(x, y + r);
    ctx.quadraticCurveTo(x, y, x + r, y);
    ctx.lineTo(x + w - r, y);
    ctx.quadraticCurveTo(x + w, y, x + w, y + r);
    ctx.lineTo(x + w, y + h);
    ctx.closePath();
    ctx.fill();
  }

  function drawSpectrumSeries(ctx, x, y, w, h, curArr, peakArr, opts = {}) {
    const {
      mirrored = false,
      labels = null,
      cornerLabel = "",
      cornerAlign = "left",
      theme = "copper"
    } = opts;

    const count = Math.max(1, curArr.length);
    const labelReserve = labels ? 16 : 0;
    const topReserve = cornerLabel ? 14 : 4;
    const plotY = y + topReserve;
    const plotH = Math.max(16, h - topReserve - labelReserve);
    const gap = count <= 3 ? 14 : count <= 8 ? 6 : count <= 16 ? 4 : 3;
    const maxBarW = count <= 3 ? 64 : 28;
    const rawBarW = (w - gap * (count - 1)) / count;
    const barW = Math.max(2, Math.min(maxBarW, rawBarW));
    const totalW = count * barW + (count - 1) * gap;
    const startX = x + (w - totalW) / 2;

    if (cornerLabel) {
      ctx.save();
      ctx.font = "500 9.5px 'Cascadia Code', 'JetBrains Mono', ui-monospace, Consolas, monospace";
      ctx.fillStyle = "rgba(161, 161, 170, 0.56)";
      ctx.textBaseline = "top";
      ctx.textAlign = cornerAlign === "right" ? "right" : "left";
      ctx.fillText(cornerLabel, cornerAlign === "right" ? x + w - 2 : x + 2, y + 1);
      ctx.restore();
    }

    const grad = ctx.createLinearGradient(0, plotY + plotH, 0, plotY);
    if (theme === "emerald") {
      grad.addColorStop(0, "rgba(74, 222, 128, 0.64)");
      grad.addColorStop(0.55, "#4ade80");
      grad.addColorStop(1, "#2dd4bf");
    } else {
      grad.addColorStop(0, "rgba(251, 146, 60, 0.68)");
      grad.addColorStop(0.55, "#fb923c");
      grad.addColorStop(1, "#fbbf24");
    }
    const peakCapColor = theme === "emerald"
      ? "rgba(167, 243, 208, 0.94)"
      : "rgba(253, 230, 138, 0.92)";

    for (let i = 0; i < count; i += 1) {
      const idx = mirrored ? (count - 1 - i) : i;
      const val = curArr[idx] || 0;
      const pk = peakArr[idx] || 0;
      const bx = startX + i * (barW + gap);

      // Quiet baseline tick even at silence so bars read as tactile Night-Garden wells
      ctx.fillStyle = "rgba(255, 255, 255, 0.05)";
      ctx.fillRect(bx, plotY + plotH - 1.5, barW, 1.5);

      if (val > 0.002) {
        const bh = Math.max(2, val * plotH);
        const by = plotY + plotH - bh;
        ctx.fillStyle = grad;
        fillRoundedTopRect(ctx, bx, by, barW, bh, Math.min(3, barW * 0.35));
      }

      if (pk > 0.015) {
        const py = Math.max(plotY, plotY + plotH - pk * plotH - 2);
        ctx.fillStyle = peakCapColor;
        ctx.fillRect(bx, py, barW, 2);
      }

      if (labels && labels[idx]) {
        ctx.save();
        ctx.font = "500 9.5px 'Cascadia Code', 'JetBrains Mono', ui-monospace, Consolas, monospace";
        ctx.fillStyle = "rgba(161, 161, 170, 0.72)";
        ctx.textAlign = "center";
        ctx.textBaseline = "bottom";
        ctx.fillText(labels[idx], bx + barW / 2, y + h);
        ctx.restore();
      }
    }
  }

  function renderSpectrumCanvas(spec, dt, theme = "copper") {
    const canvas = spec.canvas;
    if (!canvas || !canvas.isConnected) return;
    const rect = canvas.getBoundingClientRect();
    if (rect.width < 12 || rect.height < 12) return;

    const dpr = Math.min(window.devicePixelRatio || 1, 3);
    const targetW = Math.round(rect.width * dpr);
    const targetH = Math.round(rect.height * dpr);
    if (canvas.width !== targetW || canvas.height !== targetH) {
      canvas.width = targetW;
      canvas.height = targetH;
    }

    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const w = rect.width;
    const h = rect.height;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    // Subtle horizontal hairline gridlines (-12 dB and -24 dB)
    const padX = 4;
    const padY = 4;
    const innerW = w - padX * 2;
    const innerH = h - padY * 2;

    ctx.save();
    ctx.strokeStyle = "rgba(255, 255, 255, 0.055)";
    ctx.lineWidth = 1;
    const gridLevels = [
      { frac: 0.50, label: "-12 dB" },
      { frac: 0.75, label: "-24 dB" }
    ];
    ctx.font = "400 9px 'Cascadia Code', 'JetBrains Mono', ui-monospace, Consolas, monospace";
    ctx.fillStyle = "rgba(161, 161, 170, 0.34)";
    ctx.textAlign = "right";
    ctx.textBaseline = "bottom";
    for (const g of gridLevels) {
      const gy = Math.round(padY + innerH * g.frac) + 0.5;
      ctx.beginPath();
      ctx.moveTo(padX, gy);
      ctx.lineTo(w - padX, gy);
      ctx.stroke();
      ctx.fillText(g.label, w - padX - 2, gy - 2);
    }
    ctx.restore();

    const now = performance.now();
    const frame = spec.lastFrame;
    const stale = !spec.active || !frame || (now - spec.lastFrameTs > 350);
    const count = Math.max(1, Number(frame?.bins || spec.bins || 24));
    const layout = String(spec.layout || "mono").toLowerCase();

    // Sync beat visual pulse without DOM thrashing
    const liveDotCls = theme === "emerald" ? "live-emerald" : "live";
    const beatDotCls = theme === "emerald" ? "beat-emerald" : "beat";
    const beatOn = spec.active && now < spec.beatUntil;
    if (beatOn !== spec.beatVisualOn) {
      spec.beatVisualOn = beatOn;
      if (spec.stageEl) spec.stageEl.classList.toggle("is-beat", beatOn);
      if (spec.dotEl) {
        spec.dotEl.className = `status-dot ${beatOn ? beatDotCls : spec.active ? liveDotCls : "muted"}`;
      }
      if (spec.statusEl && spec.active) {
        spec.statusEl.textContent = beatOn ? "beat" : "live";
      }
    }

    if (layout === "stereo") {
      const chMap = frame?.channels && typeof frame.channels === "object" ? frame.channels : null;
      const targetLeft = stale ? [] : (chMap?.left || chMap?.fl || frame?.bands || []);
      const targetRight = stale ? [] : (chMap?.right || chMap?.fr || frame?.bands || []);
      lerpSpectrumBands(spec.left, spec.leftPeaks, targetLeft, count, dt);
      lerpSpectrumBands(spec.right, spec.rightPeaks, targetRight, count, dt);

      const midX = w / 2;
      const halfW = innerW / 2 - 6;

      // Subtle center divider
      ctx.save();
      ctx.strokeStyle = "rgba(255, 255, 255, 0.08)";
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(Math.round(midX) + 0.5, padY + 2);
      ctx.lineTo(Math.round(midX) + 0.5, h - padY - 2);
      ctx.stroke();
      ctx.restore();

      const stereoLabels = count === 3 && halfW >= 145 ? ["BASS", "MID", "TREBLE"] : null;
      drawSpectrumSeries(ctx, padX, padY, halfW, innerH, spec.left, spec.leftPeaks, {
        mirrored: true,
        labels: stereoLabels,
        cornerLabel: "L",
        cornerAlign: "left",
        theme
      });
      drawSpectrumSeries(ctx, midX + 6, padY, halfW, innerH, spec.right, spec.rightPeaks, {
        mirrored: false,
        labels: stereoLabels,
        cornerLabel: "R",
        cornerAlign: "right",
        theme
      });
      return;
    }

    if (layout === "native") {
      const chMap = frame?.channels && typeof frame.channels === "object" ? frame.channels : null;
      const rawKeys = chMap ? Object.keys(chMap) : [];
      const orderedKeys = [];
      for (const k of SPECTRUM_CHANNEL_ORDER) {
        if (rawKeys.includes(k)) orderedKeys.push(k);
      }
      for (const k of rawKeys) {
        if (!orderedKeys.includes(k)) orderedKeys.push(k);
      }

      if (orderedKeys.length > 1) {
        const gap = 8;
        const panelW = (innerW - gap * (orderedKeys.length - 1)) / orderedKeys.length;
        orderedKeys.forEach((chKey, idx) => {
          let chBuf = spec.channels.get(chKey);
          if (!chBuf) {
            chBuf = { current: [], peaks: [] };
            spec.channels.set(chKey, chBuf);
          }
          const target = stale ? [] : (chMap?.[chKey] || []);
          lerpSpectrumBands(chBuf.current, chBuf.peaks, target, count, dt);

          const px = padX + idx * (panelW + gap);
          if (idx > 0) {
            ctx.save();
            ctx.strokeStyle = "rgba(255, 255, 255, 0.07)";
            ctx.lineWidth = 1;
            const divX = Math.round(px - gap / 2) + 0.5;
            ctx.beginPath();
            ctx.moveTo(divX, padY + 2);
            ctx.lineTo(divX, h - padY - 2);
            ctx.stroke();
            ctx.restore();
          }

          drawSpectrumSeries(ctx, px, padY, panelW, innerH, chBuf.current, chBuf.peaks, {
            cornerLabel: chKey.toUpperCase(),
            cornerAlign: "left",
            theme
          });
        });
        return;
      }
    }

    // Mono mode (or single-channel native fallback)
    const targetBands = stale ? [] : (frame?.bands || []);
    lerpSpectrumBands(spec.current, spec.peaks, targetBands, count, dt);
    drawSpectrumSeries(ctx, padX, padY, innerW, innerH, spec.current, spec.peaks, {
      labels: count === 3 ? ["BASS", "MID", "TREBLE"] : null,
      theme
    });
  }

  function drawSpectrumCanvas(dt) {
    renderSpectrumCanvas(spectrumState, dt, "copper");
  }

  function spectrumTick(ts) {
    if (!spectrumState.active) {
      spectrumState.raf = null;
      return;
    }
    const dt = spectrumState.lastRafTs ? Math.min(0.1, Math.max(0.001, (ts - spectrumState.lastRafTs) / 1000)) : 0.016;
    spectrumState.lastRafTs = ts;
    drawSpectrumCanvas(dt);
    spectrumState.raf = requestAnimationFrame(spectrumTick);
  }

  function stopSpectrum(statusLabel = "idle") {
    if (spectrumState.es) {
      spectrumState.es.close();
      spectrumState.es = null;
    }
    if (spectrumState.raf) {
      cancelAnimationFrame(spectrumState.raf);
      spectrumState.raf = null;
    }
    const wasActive = spectrumState.active;
    spectrumState.active = false;
    spectrumState.lastRafTs = 0;
    resetSpectrumBuffers();

    syncSpectrumUiState(statusLabel);
    updateSpectrumReadout(null);
    drawSpectrumCanvas(0);

    if (wasActive) {
      updateLampAndRibbon();
    }
  }

  function startSpectrum() {
    if (spectrumState.es) {
      spectrumState.es.close();
      spectrumState.es = null;
    }
    if (spectrumState.raf) {
      cancelAnimationFrame(spectrumState.raf);
      spectrumState.raf = null;
    }

    resetSpectrumBuffers();
    spectrumState.active = true;
    spectrumState.lastRafTs = 0;

    const url = buildSpectrumSseUrl(false);
    const es = new EventSource(url);
    spectrumState.es = es;

    const onFrameEvent = (ev) => {
      if (!spectrumState.active || spectrumState.es !== es) return;
      let parsed = null;
      try {
        parsed = JSON.parse(ev.data);
      } catch (_) {
        return;
      }
      const frame = parsed?.row || parsed?.rows?.[0] || parsed;
      if (!frame || typeof frame !== "object") return;
      if (!Array.isArray(frame.bands) && !(frame.channels && typeof frame.channels === "object")) {
        return;
      }
      spectrumState.lastFrame = frame;
      spectrumState.lastFrameTs = performance.now();
      if (frame.beat === true) {
        spectrumState.beatUntil = spectrumState.lastFrameTs + 180;
      }
      updateSpectrumReadout(frame);
    };

    for (const evName of ["snapshot", "changed", "added", "message"]) {
      es.addEventListener(evName, onFrameEvent);
    }

    es.addEventListener("s2_error", (ev) => {
      let msg = "Audio spectrum stream denied or unavailable";
      try {
        const parsed = JSON.parse(ev.data);
        msg = parsed?.error || parsed?.message || msg;
      } catch (_) {
        // Use fallback error message.
      }
      stopSpectrum("error");
      showToast(msg, true);
    });

    es.addEventListener("done", () => {
      if (spectrumState.es === es) stopSpectrum("idle");
    });

    es.onerror = () => {
      if (spectrumState.active && spectrumState.es === es) {
        stopSpectrum("error");
        showToast("Audio spectrum stream disconnected", true);
      }
    };

    syncSpectrumUiState("live");
    updateSpectrumReadout(null);
    updateLampAndRibbon();
    spectrumState.raf = requestAnimationFrame(spectrumTick);
  }

  function buildAudioSpectrumPanel(slot) {
    const sourceOptions = [
      { value: "playback.spectrum", label: "Default playback" }
    ];
    for (const d of slot.playbackDevices || []) {
      sourceOptions.push({
        value: instancePath("playback", d.id) + ".spectrum",
        label: `Out · ${d.name || d.id}`
      });
    }
    for (const d of slot.recordingDevices || []) {
      sourceOptions.push({
        value: instancePath("recording", d.id) + ".spectrum",
        label: `Mic · ${d.name || d.id}`
      });
    }
    if (!sourceOptions.some((o) => o.value === spectrumState.devicePath)) {
      spectrumState.devicePath = "playback.spectrum";
    }

    const dotEl = el("span", {
      class: `status-dot ${spectrumState.active ? "live" : "muted"}`,
      "aria-hidden": "true"
    });
    const statusEl = el("span", { text: spectrumState.active ? "live" : "idle" });

    const sourceSelect = el("select", {
      class: "ctrl-select spectrum-select",
      "aria-label": "Spectrum audio source",
      on: {
        change: (ev) => {
          spectrumState.devicePath = ev.target.value;
          if (spectrumState.active) startSpectrum();
          else updateSpectrumReadout(null);
        }
      }
    },
      sourceOptions.map((o) => el("option", {
        value: o.value,
        selected: o.value === spectrumState.devicePath ? true : undefined,
        text: o.label
      }))
    );

    const binsSelect = el("select", {
      class: "ctrl-select spectrum-select-sm",
      "aria-label": "Spectrum bins",
      on: {
        change: (ev) => {
          spectrumState.bins = Number(ev.target.value) || 24;
          if (spectrumState.active) {
            startSpectrum();
          } else {
            resetSpectrumBuffers();
            updateSpectrumReadout(null);
            drawSpectrumCanvas(0);
          }
        }
      }
    },
      SPECTRUM_BINS_OPTIONS.map((n) => el("option", {
        value: String(n),
        selected: n === spectrumState.bins ? true : undefined,
        text: `${n} bins`
      }))
    );

    const layoutSelect = el("select", {
      class: "ctrl-select spectrum-select-sm",
      "aria-label": "Spectrum channel layout",
      on: {
        change: (ev) => {
          spectrumState.layout = ev.target.value || "mono";
          if (spectrumState.active) {
            startSpectrum();
          } else {
            resetSpectrumBuffers();
            updateSpectrumReadout(null);
            drawSpectrumCanvas(0);
          }
        }
      }
    },
      SPECTRUM_LAYOUT_OPTIONS.map((mode) => el("option", {
        value: mode,
        selected: mode === spectrumState.layout ? true : undefined,
        text: mode
      }))
    );

    const toggleBtn = el("button", {
      class: spectrumState.active ? "ghost-button sm" : "primary-button sm",
      type: "button",
      "aria-pressed": String(spectrumState.active),
      text: spectrumState.active ? "Stop" : "Visualize",
      on: {
        click: () => {
          if (spectrumState.active) stopSpectrum("idle");
          else startSpectrum();
        }
      }
    });

    const copyBtn = el("button", {
      class: "ghost-button sm",
      type: "button",
      text: "Copy SSE URL",
      on: {
        click: () => copyText(buildSpectrumSseUrl(true), "Copied SSE spectrum URL")
      }
    });

    const canvas = el("canvas", {
      class: "spectrum-canvas",
      role: "img",
      "aria-label": "Live audio spectrum visualizer"
    });
    const stageEl = el("div", {
      class: `spectrum-stage${spectrumState.active ? " is-live" : ""}`
    }, canvas);
    const readoutEl = el("div", { class: "spectrum-readout" });

    const panelEl = el("div", {
      class: `spectrum-panel${spectrumState.active ? " is-live" : ""}`
    },
      el("div", { class: "spectrum-head" },
        el("div", { class: "spectrum-title" },
          buildWaveformIcon(),
          el("span", { text: "Live Spectrum" }),
          el("span", { class: "spectrum-status" }, dotEl, statusEl)
        ),
        el("div", { class: "spectrum-controls" },
          sourceSelect,
          binsSelect,
          layoutSelect,
          toggleBtn,
          copyBtn
        )
      ),
      stageEl,
      readoutEl
    );

    spectrumState.panelEl = panelEl;
    spectrumState.stageEl = stageEl;
    spectrumState.canvas = canvas;
    spectrumState.readoutEl = readoutEl;
    spectrumState.dotEl = dotEl;
    spectrumState.statusEl = statusEl;
    spectrumState.toggleBtn = toggleBtn;

    updateSpectrumReadout(spectrumState.active ? spectrumState.lastFrame : null);

    // One-shot paint after DOM attachment when idle (zero recurring CPU)
    if (!spectrumState.active) {
      requestAnimationFrame(() => {
        if (!spectrumState.active && spectrumState.canvas === canvas) {
          drawSpectrumCanvas(0);
        }
      });
    }

    return panelEl;
  }

  function renderControlsSublens(container, machineKey, peerCard, targetPrefix) {
    const isThis = machineKey === "this";
    const isReadOnly = isThis
      ? Boolean(state.readOnly)
      : (Boolean(state.readOnly) || String(peerCard?.mode || "").toLowerCase() === "ro");

    const slot = getControlsSlot(machineKey);
    if (!slot.loaded && !slot.loading) {
      container.appendChild(el("p", {
        class: "muted-note",
        text: `Discovering active capabilities for ${isThis ? "this host" : peerCard?.id || "peer"}…`
      }));
      loadControlsData(machineKey, false);
      return;
    }

    if (slot.loading && !slot.loaded) {
      container.appendChild(el("p", {
        class: "muted-note",
        text: "Loading host capability controls…"
      }));
      return;
    }

    if (slot.error) {
      container.appendChild(el("div", { class: "error-strip", text: slot.error }));
      return;
    }

    const caps = Array.isArray(slot.capabilities) ? slot.capabilities : [];
    const capMap = new Map(caps.map((c) => [String(c.namespace || "").toLowerCase(), c]));
    const hasCap = (ns) => capMap.has(ns);
    const hasFamily = (prefix) => [...capMap.keys()].some((k) => k === prefix || k.startsWith(`${prefix}.`));
    const backendFor = (prefix, fallbackData) => {
      if (fallbackData?.backend) return fallbackData.backend;
      const hit = caps.find((c) => {
        const ns = String(c.namespace || "").toLowerCase();
        return ns === prefix || ns.startsWith(`${prefix}.`);
      });
      return hit?.backend || "";
    };

    const stack = el("div", { class: "controls-stack" });

    if (isReadOnly) {
      const roBannerText = (isThis && state.locked && !state.readOnlyClamp)
        ? "Safety lock engaged — controls preview plans"
        : "Read-only mode — controls preview plans";
      stack.appendChild(el("div", { class: "controls-ro-banner", role: "status" },
        buildMetaIcon("info", { compact: true, title: "Read-only mode" }),
        el("span", { text: roBannerText })
      ));
    }

    let renderedCount = 0;

    // 1. Audio (system.audio)
    if (hasFamily("system.audio")) {
      renderedCount += 1;
      const audioEntries = slot.audio?.value?.entries || {};
      const audioBody = el("div", { class: "ctrl-body" });

      if (hasCap("system.audio.playback.volume") || hasCap("system.audio.playback.muted")) {
        const masterPct = Math.max(0, Math.min(100, Math.round(Number(audioEntries.volume ?? 0) * 100)));
        const masterMuted = Boolean(audioEntries.muted);
        const masterReadout = el("span", { class: "ctrl-readout", text: `${masterPct}%` });
        const sliderWrap = el("div", { class: "ctrl-slider-wrap" });

        if (hasCap("system.audio.playback.volume") && audioEntries.volume != null) {
          sliderWrap.appendChild(el("input", {
            class: "ctrl-range",
            type: "range",
            min: "0",
            max: "100",
            step: "1",
            value: String(masterPct),
            "aria-label": "Master volume",
            on: {
              input: (ev) => { masterReadout.textContent = `${ev.target.value}%`; },
              change: (ev) => {
                const level = Number((Number(ev.target.value) / 100).toFixed(2));
                executeControlMutation(machineKey, {
                  verb: "set",
                  nsPath: "system.audio.playback.volume",
                  value: level,
                  isReadOnly
                });
              }
            }
          }));
          sliderWrap.appendChild(masterReadout);
        }

        if (hasCap("system.audio.playback.muted") && audioEntries.muted != null) {
          sliderWrap.appendChild(el("button", {
            class: `ctrl-mute-btn${masterMuted ? " is-muted" : ""}`,
            type: "button",
            "aria-pressed": String(masterMuted),
            on: {
              click: () => executeControlMutation(machineKey, {
                verb: "set",
                nsPath: "system.audio.playback.muted",
                value: !masterMuted,
                isReadOnly
              })
            }
          },
            buildMetaIcon(masterMuted ? "muted" : "audio", { compact: true, title: masterMuted ? "Muted" : "Unmuted" }),
            el("span", { text: masterMuted ? "Muted" : "Mute" })
          ));
        }

        audioBody.appendChild(el("div", { class: "ctrl-row" },
          el("span", { class: "ctrl-label", text: "Master volume" }),
          sliderWrap
        ));
      }

      if (hasCap("system.audio.playback.default") && slot.playbackDevices.length > 0) {
        const defaults = slot.playbackDevices.filter((d) => d.is_default);
        const currentPlayback = defaults.length === 1 ? defaults[0].id : "";
        const sel = el("select", {
          class: "ctrl-select",
          "aria-label": "Default playback device",
          on: {
            change: (ev) => executeControlMutation(machineKey, {
              verb: "set",
              nsPath: "system.audio.playback.default",
              value: ev.target.value,
              isReadOnly
            })
          }
        },
          !currentPlayback ? el("option", { value: "", selected: true, disabled: true, text: "No default selected" }) : null,
          slot.playbackDevices.map((d) => el("option", {
            value: d.id,
            selected: d.id === currentPlayback ? true : undefined,
            text: `${d.name || d.id}${d.connected === false ? " (disconnected)" : ""}`
          }))
        );
        audioBody.appendChild(el("div", { class: "ctrl-row" },
          el("span", { class: "ctrl-label", text: "Default playback" }),
          el("div", { class: "ctrl-field" }, sel)
        ));
      }

      if (hasCap("system.audio.recording.default") && slot.recordingDevices.length > 0) {
        const defaults = slot.recordingDevices.filter((d) => d.is_default);
        const currentRec = defaults.length === 1 ? defaults[0].id : "";
        const sel = el("select", {
          class: "ctrl-select",
          "aria-label": "Default recording device",
          on: {
            change: (ev) => executeControlMutation(machineKey, {
              verb: "set",
              nsPath: "system.audio.recording.default",
              value: ev.target.value,
              isReadOnly
            })
          }
        },
          !currentRec ? el("option", { value: "", selected: true, disabled: true, text: "No default selected" }) : null,
          slot.recordingDevices.map((d) => el("option", {
            value: d.id,
            selected: d.id === currentRec ? true : undefined,
            text: `${d.name || d.id}${d.connected === false ? " (disconnected)" : ""}`
          }))
        );
        audioBody.appendChild(el("div", { class: "ctrl-row" },
          el("span", { class: "ctrl-label", text: "Default recording" }),
          el("div", { class: "ctrl-field" }, sel)
        ));
      }

      const playbackList = renderAudioDeviceRows(
        "Playback endpoints",
        "playback",
        slot.playbackDevices,
        machineKey,
        isReadOnly
      );
      if (playbackList) audioBody.appendChild(playbackList);

      const recordingList = renderAudioDeviceRows(
        "Recording endpoints",
        "recording",
        slot.recordingDevices,
        machineKey,
        isReadOnly
      );
      if (recordingList) audioBody.appendChild(recordingList);

      if (isThis && hasCap("system.audio.playback.spectrum")) {
        audioBody.appendChild(buildAudioSpectrumPanel(slot));
      } else if (spectrumState.active) {
        stopSpectrum();
      }

      stack.appendChild(el("section", { class: "ctrl-card", "aria-label": "Audio controls" },
        el("div", { class: "ctrl-head" },
          el("div", { class: "ctrl-head-title" },
            buildMetaIcon("audio", { compact: true, title: "Audio" }),
            el("h3", { text: "Audio" }),
            el("span", { class: "ctrl-backend", text: backendFor("system.audio", slot.audio) })
          ),
          el("div", { class: "ctrl-head-acts" },
            el("button", {
              class: "ghost-button sm",
              type: "button",
              text: "Refresh",
              on: { click: () => loadControlsData(machineKey, true) }
            })
          )
        ),
        audioBody
      ));
    }

    // 2. Appearance (system.appearance)
    if (hasFamily("system.appearance")) {
      renderedCount += 1;
      const appEntries = slot.appearance?.value?.entries || {};
      const appBody = el("div", { class: "ctrl-body" });

      if (hasCap("system.appearance.theme")) {
        const curTheme = String(appEntries.theme || "dark").toLowerCase();
        const themeToggle = el("div", { class: "seg-row", role: "group", "aria-label": "Desktop theme" },
          ["dark", "light"].map((mode) => el("button", {
            class: `seg-btn${curTheme === mode ? " active" : ""}`,
            type: "button",
            "aria-pressed": String(curTheme === mode),
            text: mode === "dark" ? "Dark" : "Light",
            on: {
              click: () => executeControlMutation(machineKey, {
                verb: "set",
                nsPath: "system.appearance.theme",
                value: mode,
                isReadOnly
              })
            }
          }))
        );
        appBody.appendChild(el("div", { class: "ctrl-row" },
          el("span", { class: "ctrl-label", text: "Theme" }),
          el("div", { class: "ctrl-field" }, themeToggle)
        ));
      }

      if (hasCap("system.appearance.background.image")) {
        const bgImg = appEntries["background.image"] ?? appEntries.background_image;
        const initialPath = typeof bgImg === "object" && bgImg !== null
          ? String(bgImg.value || "")
          : String(bgImg || "");
        const initialFit = typeof bgImg === "object" && bgImg !== null && bgImg.fit
          ? String(bgImg.fit).toLowerCase()
          : String(appEntries["background.fit"] ?? appEntries.background_fit ?? "cover").toLowerCase();

        const pathInput = el("input", {
          class: "ctrl-input",
          type: "text",
          value: initialPath,
          placeholder: "/path/to/wallpaper.jpg",
          autocomplete: "off",
          spellcheck: "false",
          "aria-label": "Background image path"
        });
        const fitSelect = el("select", {
          class: "ctrl-select",
          "aria-label": "Background image fit"
        },
          ["cover", "contain", "fill", "tile", "center", "span"].map((fitMode) => el("option", {
            value: fitMode,
            selected: fitMode === initialFit ? true : undefined,
            text: fitMode
          }))
        );
        const applyImgBtn = el("button", {
          class: "primary-button sm",
          type: "button",
          text: isReadOnly ? "Preview" : "Apply",
          on: {
            click: () => {
              const p = pathInput.value.trim();
              if (!p) {
                showToast("Enter a wallpaper image path first", true);
                return;
              }
              executeControlMutation(machineKey, {
                verb: "set",
                nsPath: "system.appearance.background.image",
                value: p,
                fit: fitSelect.value,
                isReadOnly
              });
            }
          }
        });

        appBody.appendChild(el("div", { class: "ctrl-row" },
          el("span", { class: "ctrl-label", text: "Background image" }),
          el("div", { class: "ctrl-field" }, pathInput, fitSelect, applyImgBtn)
        ));
      }

      const buildColorControlRow = (label, nsPath, currentRaw, fallbackHex) => {
        const hex = normalizeHexColor(currentRaw, fallbackHex);
        const hexLabel = el("span", { class: "ctrl-color-hex", text: hex });
        const colorInput = el("input", {
          class: "ctrl-color-swatch",
          type: "color",
          value: hex,
          "aria-label": label,
          on: {
            input: (ev) => { hexLabel.textContent = String(ev.target.value || hex).toLowerCase(); }
          }
        });
        const applyBtn = el("button", {
          class: "ghost-button sm",
          type: "button",
          text: isReadOnly ? "Preview" : "Apply",
          on: {
            click: () => executeControlMutation(machineKey, {
              verb: "set",
              nsPath,
              value: colorInput.value,
              isReadOnly
            })
          }
        });
        return el("div", { class: "ctrl-row" },
          el("span", { class: "ctrl-label", text: label }),
          el("div", { class: "ctrl-field" },
            el("div", { class: "ctrl-color-wrap" }, colorInput, hexLabel, applyBtn)
          )
        );
      };

      if (hasCap("system.appearance.background.color")) {
        appBody.appendChild(buildColorControlRow(
          "Background color",
          "system.appearance.background.color",
          appEntries["background.color"] ?? appEntries.background_color,
          "#000000"
        ));
      }

      if (hasCap("system.appearance.foreground.color")) {
        appBody.appendChild(buildColorControlRow(
          "Foreground color",
          "system.appearance.foreground.color",
          appEntries["foreground.color"] ?? appEntries.foreground_color,
          "#ffffff"
        ));
      }

      stack.appendChild(el("section", { class: "ctrl-card", "aria-label": "Appearance controls" },
        el("div", { class: "ctrl-head" },
          el("div", { class: "ctrl-head-title" },
            buildMetaIcon("appearance", { compact: true, title: "Appearance" }),
            el("h3", { text: "Appearance" }),
            el("span", { class: "ctrl-backend", text: backendFor("system.appearance", slot.appearance) })
          )
        ),
        appBody
      ));
    }

    // 3. Clock (system.clock)
    if (hasFamily("system.clock")) {
      renderedCount += 1;
      const clockEntries = slot.clock?.value?.entries || {};
      const clockBody = el("div", { class: "ctrl-body" });

      const ntpSyncedVal = clockEntries["ntp.synced"] ?? clockEntries.ntp_synced;
      const ntpServerVal = clockEntries["ntp.server"] ?? clockEntries.ntp_server;
      const clockFacts = [
        ["UTC", clockEntries.utc],
        ["Local", clockEntries.local],
        ["Timezone", clockEntries.timezone],
        ["NTP Synced", ntpSyncedVal != null ? String(ntpSyncedVal) : "—"],
        ["NTP Server", ntpServerVal]
      ];

      clockBody.appendChild(el("div", { class: "ctrl-kv-grid" },
        clockFacts.map(([k, v]) => el("div", { class: "ctrl-kv-cell" },
          el("div", { class: "ctrl-kv-k", text: k }),
          el("div", { class: "ctrl-kv-v", text: formatCellValue(v) })
        ))
      ));

      if (hasCap("system.clock.sync")) {
        const ntpInput = el("input", {
          class: "ctrl-input",
          type: "text",
          placeholder: String(ntpServerVal || "ntp.service.org (optional)"),
          autocomplete: "off",
          spellcheck: "false",
          "aria-label": "Optional NTP server"
        });
        const syncBtn = el("button", {
          class: "primary-button sm",
          type: "button",
          text: isReadOnly ? "Preview sync" : "Sync",
          on: {
            click: () => {
              const server = ntpInput.value.trim();
              executeControlMutation(machineKey, {
                verb: "action",
                nsPath: "system.clock.sync",
                args: server ? [server] : [],
                isReadOnly
              });
            }
          }
        });
        clockBody.appendChild(el("div", { class: "ctrl-row" },
          el("span", { class: "ctrl-label", text: "NTP resync" }),
          el("div", { class: "ctrl-field" }, ntpInput, syncBtn)
        ));
      }

      stack.appendChild(el("section", { class: "ctrl-card", "aria-label": "Clock controls" },
        el("div", { class: "ctrl-head" },
          el("div", { class: "ctrl-head-title" },
            buildMetaIcon("clock", { compact: true, title: "Clock" }),
            el("h3", { text: "Clock" }),
            el("span", { class: "ctrl-backend", text: backendFor("system.clock", slot.clock) })
          )
        ),
        clockBody
      ));
    }

    // 4. Clipboard (system.clipboard)
    if (hasFamily("system.clipboard")) {
      renderedCount += 1;
      const clipBody = el("div", { class: "ctrl-body" });
      const mimes = Array.isArray(slot.clipboardMimes) ? slot.clipboardMimes : [];

      if (mimes.length === 0) {
        clipBody.appendChild(el("p", {
          class: "muted-note",
          style: { padding: "4px 0" },
          text: "No active clipboard formats advertised."
        }));
      } else {
        const rows = mimes.map((m) => ({
          mime: m.mime,
          kind: m.kind,
          bytes: formatByteSize(m.bytes)
        }));
        clipBody.appendChild(renderExpandableTable(rows, {
          caption: "Active clipboard MIME formats",
          emptyMessage: "Clipboard is empty."
        }));
      }

      const clipActs = el("div", { class: "ctrl-head-acts" },
        el("button", {
          class: "ghost-button sm",
          type: "button",
          text: "Refresh",
          on: { click: () => loadControlsData(machineKey, true) }
        })
      );
      if (hasCap("system.clipboard.clear")) {
        clipActs.appendChild(el("button", {
          class: "danger-button sm",
          type: "button",
          text: isReadOnly ? "Preview clear" : "Clear",
          on: {
            click: () => executeControlMutation(machineKey, {
              verb: "action",
              nsPath: "system.clipboard.clear",
              args: [],
              isReadOnly
            })
          }
        }));
      }

      stack.appendChild(el("section", { class: "ctrl-card", "aria-label": "Clipboard controls" },
        el("div", { class: "ctrl-head" },
          el("div", { class: "ctrl-head-title" },
            buildMetaIcon("clipboard", { compact: true, title: "Clipboard" }),
            el("h3", { text: "Clipboard" }),
            el("span", { class: "ctrl-backend", text: backendFor("system.clipboard", null) })
          ),
          clipActs
        ),
        clipBody
      ));
    }

    if (renderedCount === 0) {
      stack.appendChild(el("p", {
        class: "muted-note",
        text: "No active capability control families are advertised on this host."
      }));
    }

    // Inline receipt strip right below the controls
    if (slot.lastReceipt) {
      stack.appendChild(renderNamespaceReceiptNode(slot.lastReceipt, targetPrefix, {
        onDismiss: () => {
          slot.lastReceipt = null;
          renderCardsPane();
        }
      }));
    }

    container.appendChild(stack);
  }

  function renderUninstrumentedPane(container, machineName) {
    const stubs = Array.isArray(state.koi?.uninstrumented_machines)
      ? state.koi.uninstrumented_machines
      : [];
    const stub = stubs.find((m) => m.name === machineName);
    if (!stub) {
      container.appendChild(el("p", {
        class: "muted-note",
        text: `Mesh machine "${machineName}" is no longer listed as uninstrumented.`
      }));
      return;
    }

    const suffix = String(state.koi?.suffix || "internal").replace(/^\.+/, "");
    const spaceLabel = formatKoiSpaceLabel(state.koi);
    const pondUrl = safeHttpUrl(stub.koi_url) || `https://koi.${stub.name}.${suffix}`;
    const setupCmd = "s2 serve --read-only";

    container.appendChild(el("article", { class: "machine-hero" },
      el("div", { class: "machine-hero-top" },
        el("div", { class: "machine-title-block" },
          el("div", { class: "machine-host" },
            el("h2", { text: stub.name }),
            buildMetaIcon("verified", { title: `Verified on ${spaceLabel}` }),
            el("span", { class: "results-meta", text: "no S² agent" })
          ),
          el("div", {
            class: "machine-meta",
            text: `${stub.address || "Mesh peer"} · Trusted on ${spaceLabel}, not running S² yet`
          })
        ),
        el("div", { class: "machine-actions" },
          el("a", {
            class: "ghost-button sm",
            href: pondUrl,
            target: "_blank",
            rel: "noopener noreferrer",
            text: "Open host page"
          })
        )
      )
    ));

    const facts = el("div", { class: "connect-facts" },
      el("div", { class: "connect-fact" },
        el("span", { class: "connect-fact-k", text: "Machine" }),
        el("span", { class: "connect-fact-v", text: stub.name })
      ),
      el("div", { class: "connect-fact" },
        el("span", { class: "connect-fact-k", text: "Address" }),
        el("span", { class: "connect-fact-v", text: stub.address || "—" })
      ),
      el("div", { class: "connect-fact" },
        el("span", { class: "connect-fact-k", text: "Host URL" }),
        el("span", { class: "connect-fact-v" },
          el("a", {
            class: "koi-route-link",
            href: pondUrl,
            target: "_blank",
            rel: "noopener noreferrer",
            text: pondUrl
          })
        )
      ),
      el("div", { class: "connect-fact" },
        el("span", { class: "connect-fact-k", text: "Onboarding" }),
        el("span", {
          class: "connect-fact-v",
          text: "Start S² on this machine to advertise a VERIFIED MachineCard and enable fleet queries."
        })
      )
    );
    container.appendChild(facts);

    // Offline / Uninstrumented Wake-on-LAN support (check local get power.wake_on_lan.cache)
    if (!state.wolCacheLoaded && !state.wolCacheLoading) {
      ensureWolCacheLoaded(false);
    }
    const wolEntry = findWolEntry(state.wolCache, stub.name);
    if (wolEntry) {
      const wolKey = stub.name;
      const wolState = state.wolUninstrumentedStatus.get(wolKey) || { busy: false, receipt: null };
      const localReadOnly = Boolean(state.readOnly);

      const runOfflineWake = async (dryRun) => {
        const cur = { busy: true, receipt: wolState.receipt };
        state.wolUninstrumentedStatus.set(wolKey, cur);
        renderCardsPane();
        const receipt = await sendWakePacket(stub.name, dryRun);
        state.wolUninstrumentedStatus.set(wolKey, { busy: false, receipt });
        renderCardsPane();
      };

      const wolBadge = wolEntry.wol_enabled === true
        ? el("span", { class: "ops-badge-ok", text: "WoL enabled" })
        : wolEntry.wol_enabled === false
          ? el("span", { class: "ops-badge-warn", text: "WoL disabled" })
          : el("span", { class: "badge", text: "MAC cached" });

      const wolCard = el("section", { class: "ops-section ops-offline-wol" },
        el("div", { class: "ops-section-head" },
          el("div", { class: "ops-offline-wol-title" },
            el("span", { class: "kicker", text: "Wake Machine (WoL)" }),
            wolBadge
          ),
          el("div", { class: "ops-wol-actions" },
            el("button", {
              class: "ghost-button sm",
              type: "button",
              disabled: wolState.busy,
              text: "Preview",
              on: { click: () => runOfflineWake(true) }
            }),
            el("button", {
              class: "primary-button sm",
              type: "button",
              disabled: wolState.busy || localReadOnly,
              title: localReadOnly
                ? "Local daemon is in read-only/locked mode — Preview works safely"
                : `Send Wake-on-LAN magic packet to ${stub.name} (${wolEntry.mac})`,
              text: wolState.busy ? "Sending…" : "Send Wake Packet",
              on: { click: () => runOfflineWake(false) }
            })
          )
        ),
        el("dl", { class: "ops-kv-list ops-offline-wol-kv" },
          el("div", { class: "ops-kv-row" },
            el("dt", { text: "Cached MAC" }),
            el("dd", { class: "ops-mono", text: wolEntry.mac })
          ),
          el("div", { class: "ops-kv-row" },
            el("dt", { text: "Broadcast" }),
            el("dd", { class: "ops-mono", text: wolEntry.broadcast_ip || "255.255.255.255" })
          ),
          wolEntry.interface
            ? el("div", { class: "ops-kv-row" },
                el("dt", { text: "Interface" }),
                el("dd", { class: "ops-mono", text: wolEntry.interface })
              )
            : null,
          el("div", { class: "ops-kv-row" },
            el("dt", { text: "Last seen" }),
            el("dd", { text: formatEpochMsRelative(wolEntry.last_seen_ms) })
          )
        ),
        wolState.receipt
          ? buildOpsReceiptBox(wolState.receipt, () => {
              state.wolUninstrumentedStatus.delete(wolKey);
              renderCardsPane();
            })
          : null
      );
      container.appendChild(wolCard);
    } else if (state.wolCacheLoading) {
      container.appendChild(el("p", {
        class: "muted-note",
        text: "Checking local Wake-on-LAN cache…"
      }));
    }

    container.appendChild(el("div", { class: "snippet-card" },
      el("div", { class: "snippet-head" },
        el("span", { class: "kicker", text: `ONE-LINE SETUP ON ${stub.name.toUpperCase()}` }),
        el("button", {
          class: "primary-button sm",
          type: "button",
          text: "Copy",
          on: { click: () => copyText(setupCmd, `Copied setup command for ${stub.name}`) }
        })
      ),
      el("pre", { class: "code-block", text: setupCmd })
    ));
  }

  async function executeFleetUpdate({ scope = "all", dryRun = true } = {}) {
    const fu = state.fleetUpdate;
    if (fu.busy) return;
    fu.busy = true;
    fu.error = null;
    fu.lastDryRun = Boolean(dryRun);
    const cmd = `fleet/all update ${dryRun ? "plan" : "do"} install scope=${scope}`;
    fu.lastCmd = cmd;
    if (state.selectedMachine === "all") renderCardsPane();

    try {
      const resp = dryRun
        ? await s2Get(cmd, { timeoutMs: 45000 })
        : await s2Post(cmd, { timeoutMs: 60000 });
      fu.result = resp;
      fu.error = null;
      if (!dryRun) {
        const counts = updateCounts(resp, false);
        showToast(`Fleet update (${scope}): ${counts.ok} accepted, ${counts.failed} failed, ${counts.skipped} skipped`,
          counts.failed > 0 || counts.ok === 0);
      }
    } catch (err) {
      const parsed = formatOpsError(err);
      fu.result = null;
      fu.error = parsed.hint ? `${parsed.message} — ${parsed.hint}` : parsed.message;
      showToast(parsed.message, true);
    } finally {
      fu.busy = false;
      if (state.selectedMachine === "all") renderCardsPane();
    }
  }

  function receiptDisposition(receipt, preview) {
    const outcome = receipt?.outcome || "unknown";
    const status = receipt?.disposition;
    const accepted = receipt?.dry_run === preview && (preview
      ? status === "preview"
      : ["accepted", "complete", "pending_reboot"].includes(status));
    return { outcome, accepted };
  }

  function requireReceipt(receipt, preview) {
    const { outcome, accepted } = receiptDisposition(receipt, preview);
    if (!accepted) {
      throw { kind: outcome, message: receipt?.message || "Unconfirmed action result", receipt };
    }
    return outcome;
  }

  function updateCounts(response, preview) {
    const results = response?.results ?? [];
    const ok = results.filter(item => receiptDisposition(item?.response, preview).accepted).length;
    return {
      ok,
      failed: (response?.failures?.length ?? 0) + results.length - ok,
      skipped: response?.skipped_hosts?.length ?? 0
    };
  }

  function buildFleetUpdateResultsNode(fu) {
    if (fu.error) {
      return el("div", { class: "error-strip", text: fu.error });
    }
    const resp = fu.result;
    if (!resp || typeof resp !== "object") return null;

    const results = Array.isArray(resp.results) ? resp.results : [];
    const failures = Array.isArray(resp.failures) ? resp.failures : [];
    const skipped = Array.isArray(resp.skipped_hosts) ? resp.skipped_hosts : [];

    // Fallback when a single non-fleet receipt comes back
    if (resp.kind !== "fleet_result" && !results.length && !failures.length) {
      const { outcome, accepted } = receiptDisposition(resp, fu.lastDryRun);
      return buildOpsReceiptBox({
        tone: accepted ? (fu.lastDryRun ? "plan" : "ok") : "error",
        title: fu.lastDryRun ? "Fleet update preview" : "Fleet update receipt",
        outcome,
        message: resp.message || outcome,
        nativeAction: resp.native_action || "",
        hint: ""
      });
    }

    const counts = updateCounts(resp, fu.lastDryRun);
    const box = el("div", { class: "fleet-update-results" });
    box.appendChild(el("div", { class: "fleet-update-summary" },
      el("strong", {
        text: fu.lastDryRun ? "Preview across fleet" : "Fleet update dispatch"
      }),
      el("span", { class: counts.ok ? "ops-badge-ok" : "badge", text: `${counts.ok} ok` }),
      counts.failed > 0 ? el("span", { class: "badge crit", text: `${counts.failed} failed` }) : null,
      skipped.length > 0 ? el("span", { class: "badge", text: `${skipped.length} skipped` }) : null,
      el("button", {
        class: "ghost-button sm ops-receipt-close",
        type: "button",
        text: "Clear",
        on: {
          click: () => {
            fu.result = null;
            fu.error = null;
            renderCardsPane();
          }
        }
      })
    ));

    if (results.length > 0) {
      const list = el("div", { class: "fleet-update-host-list" });
      for (const item of results) {
        const host = item?.host || "host";
        const r = item?.response || {};
        const { outcome, accepted } = receiptDisposition(r, fu.lastDryRun);
        list.appendChild(el("div", { class: "fleet-update-host-row" },
          el("div", { class: "fleet-update-host-head" },
            el("strong", { class: "ops-mono", text: host }),
            el("span", {
              class: !accepted ? "badge crit" : fu.lastDryRun ? "ops-badge-warn" : "ops-badge-ok",
              text: outcome
            })
          ),
          r.message ? el("div", { class: "ops-receipt-detail", text: r.message }) : null,
          r.native_action ? el("code", { class: "ops-receipt-native", text: r.native_action }) : null
        ));
      }
      box.appendChild(list);
    }

    if (failures.length > 0) {
      const failList = el("div", { class: "fleet-update-host-list" });
      for (const fail of failures) {
        failList.appendChild(el("div", { class: "fleet-update-host-row is-error" },
          el("div", { class: "fleet-update-host-head" },
            el("strong", { class: "ops-mono", text: fail?.host || "host" }),
            el("span", { class: "badge crit", text: fail?.kind || "error" })
          ),
          el("div", { class: "ops-receipt-detail", text: fail?.error || "Remote update call failed" }),
          fail?.hint ? el("div", { class: "ops-receipt-hint", text: `Hint: ${fail.hint}` }) : null
        ));
      }
      box.appendChild(failList);
    }

    if (skipped.length > 0) {
      box.appendChild(el("div", {
        class: "ops-stat-sub",
        text: `Skipped (capability unavailable): ${skipped.join(", ")}`
      }));
    }

    if (results.length === 0 && failures.length === 0 && skipped.length === 0) {
      box.appendChild(el("div", {
        class: "ops-stat-sub",
        text: "No hosts responded to fleet/all."
      }));
    }

    return box;
  }

  function buildFleetUpdateDrawer() {
    const fu = state.fleetUpdate;
    const localReadOnly = Boolean(state.readOnly);
    const localReadOnlyReason = state.readOnlyClamp
      ? "Local daemon was started with --read-only — live fleet updates are disabled (Preview remains available)."
      : "Local safety lock is engaged — unlock from localhost to dispatch live fleet updates (Preview remains available).";
    const liveCmd = `fleet/all update do install scope=${fu.scope}`;

    const drawer = el("section", {
      class: "ops-confirm-drawer fleet-update-drawer",
      "aria-label": "Fleet-wide system update"
    },
      el("div", { class: "ops-confirm-head" },
        el("div", { class: "ops-confirm-title-wrap" },
          el("strong", { class: "ops-confirm-title", text: "Fleet Update — All LAN Hosts" }),
          commandPair(liveCmd)
        ),
        el("span", {
          class: "ops-confirm-desc",
          text: "Fans out system.update.install across this machine and every reachable LAN peer. Preview shows each host's exact native plan first."
        })
      ),
      el("div", { class: "ops-delay-row" },
        el("span", { class: "ops-delay-label", text: "Scope" }),
        el("div", { class: "ops-delay-pills", role: "group", "aria-label": "Fleet update scope" },
          UPDATE_SCOPES.map((opt) => {
            const chosen = fu.scope === opt.id;
            return el("button", {
              class: `ops-delay-pill${chosen ? " active" : ""}`,
              type: "button",
              "aria-pressed": String(chosen),
              disabled: fu.busy,
              text: opt.label,
              on: {
                click: () => {
                  fu.scope = opt.id;
                  renderCardsPane();
                }
              }
            });
          })
        )
      ),
      el("div", { class: "ops-confirm-actions" },
        el("button", {
          class: "ghost-button sm",
          type: "button",
          disabled: fu.busy,
          text: fu.busy && fu.lastDryRun ? "Previewing…" : "Preview",
          on: { click: () => executeFleetUpdate({ scope: fu.scope, dryRun: true }) }
        }),
        el("button", {
          class: "primary-button sm",
          type: "button",
          disabled: fu.busy || localReadOnly,
          title: localReadOnly ? localReadOnlyReason : `Dispatch ${liveCmd} to all hosts`,
          text: fu.busy && !fu.lastDryRun ? "Dispatching…" : "Start Fleet Update",
          on: { click: () => executeFleetUpdate({ scope: fu.scope, dryRun: false }) }
        }),
        el("button", {
          class: "ghost-button sm",
          type: "button",
          disabled: fu.busy,
          text: "Close",
          on: {
            click: () => {
              fu.open = false;
              renderCardsPane();
            }
          }
        })
      ),
      localReadOnly ? el("div", { class: "ops-confirm-ro-note", text: localReadOnlyReason }) : null,
      buildFleetUpdateResultsNode(fu)
    );
    return drawer;
  }

  function renderAllLanPane(container) {
    const fu = state.fleetUpdate;
    container.appendChild(el("div", { class: "fleet-bar" },
      el("div", { class: "fleet-bar-head" },
        el("span", { class: "kicker", text: "LAN fleet query (_s2._tcp.local.)" }),
        el("button", {
          class: `ghost-button sm${fu.open ? " active" : ""}`,
          type: "button",
          "aria-expanded": String(fu.open),
          text: "Fleet Update",
          on: {
            click: () => {
              fu.open = !fu.open;
              renderCardsPane();
            }
          }
        })
      ),
      fu.open ? buildFleetUpdateDrawer() : null,
      (() => {
        const input = el("input", {
          class: "composer-input",
          type: "text",
          value: "peer.inventory where dram_mb lt 8192",
          placeholder: "peer.inventory where dram_mb lt 8192 — or fleet/all doctor",
          autocomplete: "off",
          spellcheck: "false"
        });
        const form = el("form", {
          class: "composer-form",
          on: {
            submit: (ev) => {
              ev.preventDefault();
              runFleetQuery(input.value);
            }
          }
        },
          input,
          el("button", { class: "primary-button", type: "submit", text: "Submit fleet query" })
        );
        return form;
      })(),
      el("div", { class: "chip-row" },
        [
          "peer.inventory where dram_mb lt 8192",
          "peer.inventory where vram_mb gt 0",
          "fleet/all doctor",
          "fleet/all package.suggestion.inventory",
          "fleet/all condition.inventory where severity=critical select id,state,evidence",
          "fleet/all condition.inventory where state=unknown select id,evidence",
          "fleet/all condition.inventory where domain=thermal",
          "fleet/all power.readiness select sleep,wake,workload,unclean_recent,reboot_required",
          "fleet/all power select source,plan,battery.charge,battery.runtime",
          "fleet/all power.coverage select os,capability,state,backend",
          "fleet/all thermal.readings",
          "fleet/all battery.inventory",
          "fleet/all power.inhibitors",
          "fleet/all power.history take 5",
          "fleet/all system.diagnostics where category=storage",
          "fleet/all memory.inventory where medium=vram",
          "fleet/all suitable inference vram=12GiB ram=16GiB"
        ].map((cmd) => el("button", {
          class: "preset-chip",
          type: "button",
          text: cmd,
          on: { click: () => runFleetQuery(cmd) }
        }))
      )
    ));

    container.appendChild(fleetGapPanel());
    // Compact read-only Workload Suitability panel (GET /api/v1/s2?c=fleet/all suitable ...)
    container.appendChild(buildWorkloadSuitabilityPanel());

    // Fleet Control Plane Wall (demand-activated, auto-refresh OFF by default)
    container.appendChild(buildFleetWallSection());

    if (state.fleetQueryError) {
      container.appendChild(el("div", { class: "error-strip", text: state.fleetQueryError }));
    } else if (state.fleetQueryOutput) {
      container.appendChild(el("div", { style: { marginBottom: "18px" } },
        el("div", { class: "results-meta", style: { marginBottom: "8px" }, text: state.fleetQueryMeta }),
        renderVisualExecResponse(state.fleetQueryOutput)
      ));
    }

    container.appendChild(el("div", { class: "kicker", style: { marginBottom: "10px" }, text: `Discovered machines (${state.lanPeers.length})` }));

    if (!state.lanPeers.length) {
      container.appendChild(el("p", {
        class: "muted-note",
        text: "No LAN peers discovered yet — run `s2 serve` on other hosts on this subnet to see their pull-out MachineCards over zero-TCP mDNS (_s2._tcp.local.)."
      }));
      return;
    }

    const grid = el("div", { class: "fleet-grid" });
    for (const p of state.lanPeers) {
      const anoms = Number(p.anomalies || 0);
      const ok = String(p.health || "ok").toLowerCase() === "ok" && anoms === 0;
      const addr = p.address ? `${p.address}${p.port ? `:${p.port}` : ""}` : "mDNS";
      grid.appendChild(el("button", {
        class: "fleet-card",
        type: "button",
        on: {
          click: () => {
            stopSpectrum();
            stopCardsConsoleStream();
            stopUpdateJobPoll();
            state.selectedMachine = `peer:${p.id}`;
            state.activeSublens = "overview";
            renderCardsRail();
            renderCardsPane();
            ensurePeerDoctor(p.id);
          }
        }
      },
        el("div", { class: "fleet-card-head" },
          el("div", null,
            el("div", { class: "fleet-card-name", text: p.id || "peer" }),
            el("div", { class: "fleet-card-sub", text: `${p.distro || p.os || "?"} · ${p.arch || "?"}` })
          ),
          buildHealthSignal(ok, anoms, { compact: true, healthLabel: p.health || "attention" })
        ),
        el("div", { class: "fleet-specs" },
          el("div", { class: "fleet-spec" },
            el("div", { class: "fleet-spec-k", text: "CPU" }),
            el("div", { class: "fleet-spec-v", text: `${p.cpu_cores ?? 0}C/${p.cpu_threads ?? 0}T` })
          ),
          el("div", { class: "fleet-spec" },
            el("div", { class: "fleet-spec-k", text: "DRAM" }),
            el("div", { class: "fleet-spec-v", text: fmtMb(p.dram_mb) })
          ),
          el("div", { class: "fleet-spec" },
            el("div", { class: "fleet-spec-k", text: "VRAM" }),
            el("div", { class: "fleet-spec-v", text: Number(p.vram_mb || 0) > 0 ? fmtMb(p.vram_mb) : "None" })
          ),
          el("div", { class: "fleet-spec" },
            el("div", { class: "fleet-spec-k", text: "Storage" }),
            el("div", { class: "fleet-spec-v", text: `${p.storage_gb ?? 0} GB` })
          )
        ),
        el("div", { class: "fleet-card-foot" },
          el("span", { text: addr }),
          buildTrustIndicator(p.trust, { compact: true, httpsUrl: p.https_url || "" })
        )
      ));
    }
    container.appendChild(grid);
  }

  async function runWorkloadEvaluation() {
    state.workloadLoading = true;
    state.workloadError = null;
    if (state.selectedMachine === "all") renderCardsPane();

    const parts = ["fleet/all", "suitable", state.workloadProfile || "inference"];
    const vram = String(state.workloadVram || "").trim();
    const ram = String(state.workloadRam || "").trim();
    if (vram) parts.push(`vram=${vram}`);
    if (ram) parts.push(`ram=${ram}`);
    const duration = state.workloadDuration.trim();
    if (duration) parts.push("duration=" + duration);

    try {
      const data = await s2Get(parts.join(" "));
      state.workloadReport = data;
      state.workloadError = null;
    } catch (e) {
      state.workloadReport = null;
      state.workloadError = e?.error || "Workload suitability evaluation failed";
    } finally {
      state.workloadLoading = false;
      if (state.selectedMachine === "all") renderCardsPane();
    }
  }

  function workloadDecisionTone(decision) {
    const d = String(decision || "").toLowerCase();
    if (d === "recommend" || d === "eligible") return "ok";
    if (d === "busy" || d === "insufficient_per_device" || d === "unsupported") return "warn";
    if (d === "unknown" || d === "excluded") return "crit";
    return "";
  }

  function renderWorkloadRecommendationNode(report) {
    if (!report || typeof report !== "object") {
      return el("p", { class: "muted-note", text: "No workload evaluation available." });
    }

    const wrap = el("div", { class: "diff-box" });
    const winner = report.recommended_host;
    const cov = report.fleet_coverage || {};
    const completed = Number(cov.completed_domains ?? 0);
    const total = Array.isArray(cov.sources)
      ? cov.sources.length
      : completed + Number(cov.degraded_domains ?? 0);
    const covState = String(cov.state || "unknown");
    const obsTs = report.observed_at_ms
      ? new Date(Number(report.observed_at_ms)).toLocaleTimeString()
      : "—";

    const verdictBanner = el("div", { class: "machine-hero", style: { marginBottom: "10px" } },
      el("div", { class: "machine-hero-top" },
        el("div", { class: "machine-title-block" },
          el("div", { class: "machine-host" },
            el("h3", {
              text: winner ? `RECOMMENDED: ${winner}` : "No eligible candidate"
            }),
            el("span", {
              class: `badge ${winner ? "ok" : "warn"}`,
              text: winner ? "eligible" : "none"
            }),
            el("span", { class: "badge action", text: "read-only" }),
            el("span", {
              class: `badge ${covState === "available" ? "ok" : "warn"}`,
              text: `coverage: ${covState} (${completed}/${total})`
            })
          ),
          el("div", {
            class: "machine-meta",
            text: `${report.summary || ""} · observed_at_ms=${report.observed_at_ms ?? 0} (${obsTs})`
          })
        )
      )
    );
    wrap.appendChild(verdictBanner);

    const candidates = Array.isArray(report.candidates) ? report.candidates : [];
    if (candidates.length === 0) {
      wrap.appendChild(el("p", { class: "muted-note", text: "No candidate hosts discovered to evaluate." }));
      return wrap;
    }

    const tbody = el("tbody");
    for (const c of candidates) {
      const dec = String(c.decision || "unknown");
      const tone = workloadDecisionTone(dec);
      const rankLabel = c.rank != null ? `#${c.rank}` : "—";
      let gpuText = "—";
      if (c.best_gpu_adapter) {
        if (c.best_gpu_available_mb != null && c.best_gpu_total_mb != null) {
          gpuText = `${c.best_gpu_adapter} (${fmtMb(c.best_gpu_available_mb)} / ${fmtMb(c.best_gpu_total_mb)})`;
        } else if (c.best_gpu_total_mb != null) {
          gpuText = `${c.best_gpu_adapter} (${fmtMb(c.best_gpu_total_mb)} unmeasured)`;
        } else {
          gpuText = String(c.best_gpu_adapter);
        }
      }
      const dramText = c.dram_available_mb != null && c.dram_total_mb != null
        ? `${fmtMb(c.dram_available_mb)} / ${fmtMb(c.dram_total_mb)}`
        : c.dram_total_mb != null
          ? fmtMb(c.dram_total_mb)
          : "—";
      const reasonsText = Array.isArray(c.reason_codes) && c.reason_codes.length
        ? c.reason_codes.join(", ")
        : "—";

      const explainCell = el("td");
      explainCell.appendChild(el("div", { text: c.explanation || "" }));
      if (c.power?.workload_conditions) {
        explainCell.appendChild(el("div", { class: "muted-note", text: c.power.workload_conditions.split(",").join(" · ") }));
      }
      if (c.thermal) {
        const t = c.thermal;
        const margin = t.headroom_c == null ? "" : ' · ' + t.headroom_c.toFixed(1) + ' °C to limit';
        explainCell.appendChild(el("div", { class: "muted-note", text: t.component.toUpperCase() + ' ' + t.temperature_c.toFixed(1) + ' °C · ' + t.state + margin }));
      }
      if (c.power?.battery_present) {
        const p = c.power;
        const charge = p.battery_percent == null ? "" : p.battery_percent + "%";
        const time = p.time_remaining_minutes == null ? "" : p.time_remaining_minutes + " min left";
        explainCell.appendChild(el("div", { class: "muted-note", text: ["Battery", charge, p.battery_state, time].filter(Boolean).join(" · ") }));
      }
      if (c.window?.reason && !c.explanation?.includes(c.window.reason)) {
        explainCell.appendChild(el("div", { class: "muted-note", text: c.window.reason }));
      }
      if (Array.isArray(c.unrelated_warnings) && c.unrelated_warnings.length > 0) {
        for (const w of c.unrelated_warnings) {
          explainCell.appendChild(el("div", {
            class: "signal-inline warn",
            style: { marginTop: "4px", whiteSpace: "normal" },
            text: `Warning: ${w}`
          }));
        }
      }

      tbody.appendChild(el("tr", { class: "data-row" },
        el("td", null, el("strong", { text: c.host || "host" })),
        el("td", null, el("span", { class: `badge ${tone}`, text: dec })),
        el("td", { text: rankLabel }),
        el("td", { text: c.power?.workload || "—", title: c.power?.workload_reason || "" }),
        el("td", { text: gpuText }),
        el("td", { text: dramText }),
        el("td", { text: reasonsText }),
        explainCell
      ));
    }

    const table = el("table", { class: "data-table" },
      el("caption", { class: "sr-only", text: "Workload suitability candidates" }),
      el("thead", null,
        el("tr", null, [
          "Host", "Decision", "Rank", "Power", "Best GPU", "DRAM", "Reason codes", "Explanation"
        ].map((h) => el("th", { scope: "col", text: h })))
      ),
      tbody
    );

    wrap.appendChild(el("div", {
      class: "table-wrap",
      tabindex: "0",
      role: "region",
      "aria-label": "Workload suitability candidates"
    }, table));

    return wrap;
  }

  function buildWorkloadSuitabilityPanel() {
    const profileSelect = el("select", {
      class: "ctrl-select",
      "aria-label": "Workload profile",
      on: {
        change: (ev) => {
          state.workloadProfile = ev.target.value || "inference";
          if (state.workloadProfile === "build") {
            state.workloadVram = "";
            if (!state.workloadRam) state.workloadRam = "16GiB";
          } else if (state.workloadProfile === "encoding") {
            state.workloadVram = "4GiB";
            if (!state.workloadRam) state.workloadRam = "8GiB";
          } else {
            state.workloadVram = "12GiB";
            state.workloadRam = "16GiB";
          }
          renderCardsPane();
        }
      }
    },
      ["inference", "encoding", "build"].map((p) => el("option", {
        value: p,
        selected: p === state.workloadProfile ? true : undefined,
        text: p
      }))
    );

    const vramInput = el("input", {
      class: "composer-input",
      type: "text",
      value: state.workloadVram,
      placeholder: "VRAM (e.g. 12GiB)",
      "aria-label": "Minimum free VRAM",
      autocomplete: "off",
      spellcheck: "false",
      style: { maxWidth: "130px" },
      on: { input: (ev) => { state.workloadVram = ev.target.value; } }
    });

    const ramInput = el("input", {
      class: "composer-input",
      type: "text",
      value: state.workloadRam,
      placeholder: "RAM (e.g. 16GiB)",
      "aria-label": "Minimum free RAM",
      autocomplete: "off",
      spellcheck: "false",
      style: { maxWidth: "130px" },
      on: { input: (ev) => { state.workloadRam = ev.target.value; } }
    });

    const durationInput = el("input", {
      class: "composer-input",
      type: "text",
      value: state.workloadDuration,
      placeholder: "Duration (2h)",
      "aria-label": "Expected job duration, for example 5m or 2h",
      pattern: "[0-9]+[sSmMhHdD]?",
      title: "Positive whole seconds, minutes, hours or days",
      autocomplete: "off",
      style: { maxWidth: "140px" },
      on: { input: (ev) => { state.workloadDuration = ev.target.value; } }
    });

    const evalBtn = el("button", {
      class: "primary-button",
      type: "submit",
      disabled: state.workloadLoading ? true : undefined,
      text: state.workloadLoading ? "Evaluating…" : "Evaluate Fleet (Read-Only)"
    });

    const form = el("form", {
      class: "composer-form",
      on: {
        submit: (ev) => {
          ev.preventDefault();
          runWorkloadEvaluation();
        }
      }
    },
      profileSelect,
      vramInput,
      ramInput,
      durationInput,
      evalBtn
    );

    const panel = el("section", {
      class: "fleet-bar",
      "aria-label": "Workload Suitability"
    },
      el("span", { class: "kicker", text: "Workload Suitability (read-only · GET /api/v1/s2)" }),
      form
    );

    if (state.workloadError) {
      panel.appendChild(el("div", { class: "error-strip", text: state.workloadError }));
    } else if (state.workloadReport) {
      panel.appendChild(renderWorkloadRecommendationNode(state.workloadReport));
    }

    return panel;
  }

  async function runFleetQuery(cmd) {
    const cleaned = stripS2Prefix(cmd);
    if (!cleaned) return;
    state.fleetQueryError = null;
    const t0 = performance.now();
    try {
      const data = await submitCommand(cleaned);
      state.fleetQueryOutput = data;
      state.fleetQueryMeta = `${cleaned} · ${(performance.now() - t0).toFixed(1)} ms`;
    } catch (e) {
      state.fleetQueryOutput = null;
      state.fleetQueryError = e?.error || "Fleet query failed";
    }
    if (state.selectedMachine === "all") renderCardsPane();
  }

  // ---------------------------- Fleet Control Plane Wall -------------------

  function stopFleetWallAutoRefresh() {
    if (state.fleetWall.timer !== null) {
      clearInterval(state.fleetWall.timer);
      state.fleetWall.timer = null;
    }
    state.fleetWall.autoRefresh = false;
    const cb = $("fleet-wall-auto");
    if (cb && cb.checked) {
      cb.checked = false;
    }
  }

  function startFleetWallAutoRefresh() {
    if (state.fleetWall.timer !== null) {
      clearInterval(state.fleetWall.timer);
      state.fleetWall.timer = null;
    }
    state.fleetWall.autoRefresh = true;
    refreshFleetWall();
    state.fleetWall.timer = setInterval(() => {
      if (state.view !== "cards" || state.selectedMachine !== "all" || !state.fleetWall.autoRefresh) {
        stopFleetWallAutoRefresh();
        return;
      }
      if (!state.fleetWall.loading) {
        refreshFleetWall();
      }
    }, 3000);
  }

  function fleetWallTargets() {
    const targets = [];
    const seen = new Set();
    const localId = state.thisCard?.id || state.thisRollup?.hostname || "this";
    targets.push({
      key: "this",
      displayHost: localId,
      card: state.thisCard || null,
      isLocal: true
    });
    seen.add("this");
    if (localId) seen.add(String(localId).toLowerCase());

    for (const peer of state.lanPeers) {
      const id = String(peer?.id || "").trim();
      if (!id) continue;
      const norm = id.toLowerCase();
      if (seen.has(norm)) continue;
      seen.add(norm);
      targets.push({
        key: id,
        displayHost: id,
        card: peer,
        isLocal: false
      });
    }
    return targets;
  }

  function buildFleetWallTelemetryNode(metrics, reasonText) {
    const stats = el("div", { class: "fleet-wall-stats" },
      el("div", { class: "fleet-spec" },
        el("div", { class: "fleet-spec-k", text: "CPU" }),
        el("div", { class: "fleet-spec-v", text: `${metrics.cpu_cores ?? 0} cores` })
      ),
      el("div", { class: "fleet-spec" },
        el("div", { class: "fleet-spec-k", text: "DRAM" }),
        el("div", { class: "fleet-spec-v", text: fmtMb(metrics.dram_mb) })
      ),
      el("div", { class: "fleet-spec" },
        el("div", { class: "fleet-spec-k", text: "VRAM" }),
        el("div", { class: "fleet-spec-v", text: Number(metrics.vram_mb || 0) > 0 ? fmtMb(metrics.vram_mb) : "None" })
      ),
      el("div", { class: "fleet-spec" },
        el("div", { class: "fleet-spec-k", text: "Anomalies" }),
        el("div", { class: "fleet-spec-v", text: String(metrics.anomalies ?? 0) })
      )
    );

    const wrap = el("div", { class: "fleet-wall-telemetry" }, stats);
    if (reasonText) {
      wrap.appendChild(el("div", { class: "fleet-wall-reason", text: reasonText }));
    }
    return wrap;
  }

  function buildFleetWallTileNode(target, entry) {
    const tile = entry?.tile || null;
    const card = target.card || null;
    const hostLabel = tile?.host || target.displayHost || target.key;
    const osLabel = tile?.distro || tile?.os || card?.distro || card?.os || "unknown OS";
    const trust = String(tile?.trust || card?.trust || (target.isLocal ? "local" : "ambient")).toLowerCase();
    const health = String(tile?.health || card?.health || "ok").toLowerCase();
    const coverage = String(tile?.coverage || card?.coverage || "available").toLowerCase();
    const metrics = {
      cpu_cores: tile?.cpu_cores ?? card?.cpu_cores ?? 0,
      dram_mb: tile?.dram_mb ?? card?.dram_mb ?? 0,
      vram_mb: tile?.vram_mb ?? card?.vram_mb ?? 0,
      anomalies: tile?.anomalies ?? card?.anomalies ?? 0
    };

    const trustTone = trust === "verified" ? "ok" : trust === "ambient" ? "warn" : "";
    const healthTone = health === "ok" ? "ok" : health === "attention" ? "warn" : "";

    const head = el("div", { class: "fleet-wall-tile-head" },
      el("div", { class: "fleet-wall-tile-ident" },
        el("div", { class: "fleet-wall-tile-host", text: hostLabel }),
        el("span", { class: "badge", text: osLabel })
      ),
      el("div", { class: "fleet-wall-tile-badges" },
        el("span", { class: trustTone ? `badge ${trustTone}` : "badge", text: trust }),
        el("span", { class: healthTone ? `badge ${healthTone}` : "badge", text: health })
      )
    );

    const body = el("div", { class: "fleet-wall-tile-body" });
    let kindLabel = tile?.kind || "telemetry";

    if (entry?.loading && !tile) {
      kindLabel = "loading";
      body.appendChild(el("div", { class: "fleet-wall-placeholder", text: "Capturing read-only tile…" }));
    } else if (entry?.error && !tile) {
      kindLabel = "telemetry";
      body.appendChild(buildFleetWallTelemetryNode(metrics, entry.error));
    } else if (!tile) {
      kindLabel = "idle";
      body.appendChild(buildFleetWallTelemetryNode(metrics, "idle — click Load Wall to inspect"));
    } else if (tile.kind === "pixel" && (tile.image_data_url || safeTileUrl(tile.image_url))) {
      let src = tile.image_data_url || "";
      if (!src) {
        const verifiedUrl = safeTileUrl(tile.image_url);
        const sep = verifiedUrl.includes("?") ? "&" : "?";
        src = `${verifiedUrl}${sep}_t=${entry?.fetchedAt || Date.now()}`;
      }
      const fallbackNode = buildFleetWallTelemetryNode(
        metrics,
        "display preview restricted by peer policy (local-only) or sleeping"
      );
      fallbackNode.hidden = true;

      const img = el("img", {
        class: "fleet-wall-img",
        src,
        alt: "",
        loading: "lazy"
      });
      img.addEventListener("error", () => {
        img.hidden = true;
        fallbackNode.hidden = false;
      });

      body.appendChild(el("div", { class: "fleet-wall-pixel-wrap" }, img, fallbackNode));
    } else if (tile.kind === "console" && tile.console) {
      const con = normalizeConsoleBuffer(tile.console);
      const metaLeft = `${con.id || "tty1"} · ${con.cols ?? 0}×${con.rows ?? 0}`;
      const metaRight = con.has_color ? "16-color ANSI" : (con.unicode ? "UTF-8" : "text");
      const termHost = el("div", null);
      renderAnsiConsoleTerminal(termHost, con, { compact: true, showCursor: true });
      body.appendChild(el("div", { class: "fleet-wall-console-wrap" },
        el("div", { class: "fleet-wall-console-meta" },
          el("span", { text: metaLeft }),
          el("span", { text: metaRight })
        ),
        termHost
      ));
    } else {
      body.appendChild(buildFleetWallTelemetryNode(
        metrics,
        tile.fallback_reason || "telemetry only"
      ));
    }

    const inspectBtn = el("button", {
      class: "link-button",
      type: "button",
      text: "Inspect",
      on: {
        click: () => {
          stopFleetWallAutoRefresh();
          stopSpectrum();
          stopCardsConsoleStream();
          stopUpdateJobPoll();
          state.selectedMachine = target.isLocal ? "this" : `peer:${target.key}`;
          state.activeSublens = "overview";
          renderCardsRail();
          renderCardsPane();
          if (!target.isLocal) ensurePeerDoctor(target.key);
        }
      }
    });

    const foot = el("div", { class: "fleet-wall-tile-foot" },
      el("span", { text: `${kindLabel} · coverage ${coverage}` }),
      inspectBtn
    );

    return el("article", { class: "fleet-wall-tile" }, head, body, foot);
  }

  function renderFleetWallGrid() {
    const grid = $("fleet-wall-grid");
    const statusEl = $("fleet-wall-status");
    const btn = $("fleet-wall-refresh");
    if (!grid) return;

    const targets = fleetWallTargets();
    if (btn) {
      btn.disabled = state.fleetWall.loading;
      btn.textContent = state.fleetWall.loading
        ? "Refreshing…"
        : state.fleetWall.loadedOnce
          ? "Refresh Wall"
          : "Load Wall";
    }
    if (statusEl) {
      if (state.fleetWall.loading) {
        statusEl.textContent = `Refreshing ${targets.length} ${targets.length === 1 ? "host" : "hosts"}…`;
      } else if (state.fleetWall.loadedOnce && state.fleetWall.lastUpdatedAt) {
        const ts = new Date(state.fleetWall.lastUpdatedAt).toLocaleTimeString();
        statusEl.textContent = `${targets.length} ${targets.length === 1 ? "host" : "hosts"} · updated ${ts}${state.fleetWall.autoRefresh ? " · auto 3s" : ""}`;
      } else {
        statusEl.textContent = `Idle (0% load) · ${targets.length} ${targets.length === 1 ? "host" : "hosts"} ready`;
      }
    }

    clearNode(grid);
    for (const target of targets) {
      const entry = state.fleetWall.tiles.get(target.key) || null;
      grid.appendChild(buildFleetWallTileNode(target, entry));
    }
  }

  async function refreshFleetWall() {
    const targets = fleetWallTargets();
    const gen = ++state.fleetWall.generation;
    state.fleetWall.loading = true;
    state.fleetWall.loadedOnce = true;

    for (const target of targets) {
      const prev = state.fleetWall.tiles.get(target.key);
      state.fleetWall.tiles.set(target.key, {
        loading: true,
        tile: prev?.tile || null,
        error: null,
        fetchedAt: prev?.fetchedAt || 0
      });
    }
    renderFleetWallGrid();

    await Promise.allSettled(targets.map(async (target) => {
      try {
        const tile = await apiJson(`/api/v1/tile/${encodeURIComponent(target.key)}`, {
          cache: "no-store",
          timeoutMs: 12000
        });
        if (state.fleetWall.generation !== gen) return;
        state.fleetWall.tiles.set(target.key, {
          loading: false,
          tile,
          error: null,
          fetchedAt: Date.now()
        });
      } catch (err) {
        if (state.fleetWall.generation !== gen) return;
        state.fleetWall.tiles.set(target.key, {
          loading: false,
          tile: null,
          error: err?.error || "tile request failed",
          fetchedAt: Date.now()
        });
      }
    }));

    if (state.fleetWall.generation !== gen) return;
    state.fleetWall.loading = false;
    state.fleetWall.lastUpdatedAt = Date.now();
    renderFleetWallGrid();
  }

  function buildFleetWallSection() {
    const refreshBtn = el("button", {
      id: "fleet-wall-refresh",
      class: "primary-button sm",
      type: "button",
      disabled: state.fleetWall.loading ? true : undefined,
      text: state.fleetWall.loading
        ? "Refreshing…"
        : state.fleetWall.loadedOnce
          ? "Refresh Wall"
          : "Load Wall",
      on: {
        click: () => refreshFleetWall()
      }
    });

    const autoCheck = el("input", {
      id: "fleet-wall-auto",
      type: "checkbox",
      checked: state.fleetWall.autoRefresh ? true : undefined,
      on: {
        change: (ev) => {
          if (ev.target.checked) {
            startFleetWallAutoRefresh();
          } else {
            stopFleetWallAutoRefresh();
            renderFleetWallGrid();
          }
        }
      }
    });

    const targets = fleetWallTargets();
    const statusText = state.fleetWall.loading
      ? `Refreshing ${targets.length} ${targets.length === 1 ? "host" : "hosts"}…`
      : state.fleetWall.loadedOnce && state.fleetWall.lastUpdatedAt
        ? `${targets.length} ${targets.length === 1 ? "host" : "hosts"} · updated ${new Date(state.fleetWall.lastUpdatedAt).toLocaleTimeString()}${state.fleetWall.autoRefresh ? " · auto 3s" : ""}`
        : `Idle (0% load) · ${targets.length} ${targets.length === 1 ? "host" : "hosts"} ready`;

    const grid = el("div", { id: "fleet-wall-grid", class: "fleet-wall-grid" });
    for (const target of targets) {
      const entry = state.fleetWall.tiles.get(target.key) || null;
      grid.appendChild(buildFleetWallTileNode(target, entry));
    }

    return el("section", {
      class: "fleet-bar fleet-wall-section",
      "aria-label": "Fleet Control Plane Wall"
    },
      el("div", { class: "fleet-wall-head" },
        el("div", null,
          el("span", { class: "kicker", text: "Fleet Control Plane Wall (read-only · GET /api/v1/tile/{target})" }),
          el("div", { id: "fleet-wall-status", class: "fleet-wall-status", text: statusText })
        ),
        el("div", { class: "fleet-wall-controls" },
          refreshBtn,
          el("label", { class: "fleet-wall-toggle", for: "fleet-wall-auto" },
            autoCheck,
            el("span", { text: "Auto-Refresh (3s)" })
          )
        )
      ),
      grid
    );
  }

  // ---------------------------- View 2: Workbench --------------------------

  async function loadDomainSchema(domain, expand = true) {
    if (expand) state.expandedDomain = domain;
    if (!state.domainSchemas.has(domain)) {
      try {
        const desc = await s2Get(`describe ${domain}`);
        state.domainSchemas.set(domain, desc);
      } catch (_) {
        // Ignore transient schema lookup failures.
      }
    }
    renderWorkbenchRail();
    if (state.wbMode === "schema") renderWorkbenchOutput();
  }

  function insertFieldAtCursor(fieldName) {
    const input = $("wb-input");
    if (!input) return;
    const start = input.selectionStart ?? input.value.length;
    const end = input.selectionEnd ?? input.value.length;
    const before = input.value.slice(0, start);
    const after = input.value.slice(end);
    const padBefore = before && !/[\s,=.(]$/.test(before) ? " " : "";
    const insertion = `${padBefore}${fieldName}`;
    input.value = `${before}${insertion}${after}`;
    const pos = start + insertion.length;
    input.focus();
    input.setSelectionRange(pos, pos);
  }

  function renderWorkbenchRail() {
    const list = $("wb-domain-list");
    clearNode(list);
    const domains = state.overview?.domains || [];
    if (!domains.length) {
      list.appendChild(el("div", { class: "rail-empty", text: "No domains available." }));
      return;
    }

    const needle = state.domainFilter.trim().toLowerCase();
    const filtered = domains.filter((d) => {
      if (!needle) return true;
      const name = String(d.domain || "").toLowerCase();
      const summary = String(d.summary || "").toLowerCase();
      const cached = state.domainSchemas.get(d.domain);
      const hasField = (cached?.fields || []).some((f) => String(f.name || "").toLowerCase().includes(needle));
      return name.includes(needle) || summary.includes(needle) || hasField;
    });

    if (!filtered.length) {
      list.appendChild(el("div", { class: "rail-empty", text: "No matching domains or fields." }));
      return;
    }

    for (const d of filtered) {
      const name = d.domain;
      const isExpanded = state.expandedDomain === name;
      const btn = el("button", {
        class: `rail-entry no-dot${isExpanded ? " active" : ""}`,
        type: "button",
        "aria-expanded": String(isExpanded),
        on: {
          click: () => {
            if (state.expandedDomain === name) {
              state.expandedDomain = null;
              renderWorkbenchRail();
            } else {
              loadDomainSchema(name, true);
            }
          }
        }
      },
        el("span", { class: "rail-entry-text" },
          el("span", { class: "rail-entry-name" },
            el("span", { text: name }),
            el("span", { class: "tag", text: d.archetype || "domain" })
          ),
          el("span", { class: "rail-entry-sub", text: d.summary || "" })
        )
      );
      list.appendChild(btn);

      if (isExpanded) {
        const schema = state.domainSchemas.get(name);
        const fieldsBox = el("div", { class: "domain-fields" });
        if (!schema) {
          fieldsBox.appendChild(el("span", { class: "rail-entry-sub", text: "Loading fields…" }));
        } else if (!schema.fields?.length) {
          fieldsBox.appendChild(el("span", { class: "rail-entry-sub", text: "No scalar fields." }));
        } else {
          for (const f of schema.fields) {
            if (needle && !String(name).toLowerCase().includes(needle)
              && !String(f.name || "").toLowerCase().includes(needle)) {
              continue;
            }
            fieldsBox.appendChild(el("button", {
              class: "field-btn",
              type: "button",
              title: `${f.description || ""}${f.variants?.length ? ` [${f.variants.join(" | ")}]` : ""}`,
              on: { click: () => insertFieldAtCursor(f.name) }
            },
              el("span", { text: f.name }),
              el("span", { class: "field-ty", text: f.ty || "" })
            ));
          }
        }
        list.appendChild(fieldsBox);
      }
    }
  }

  function openWorkbenchAndRun(cmd) {
    navigate("workbench");
    const input = $("wb-input");
    if (input) input.value = stripS2Prefix(cmd);
    runWorkbenchExec(cmd);
  }

  async function runWorkbenchExec(rawInput) {
    const text = String(rawInput ?? $("wb-input")?.value ?? "").trim();
    if (!text) return;
    if ($("wb-input")) $("wb-input").value = text;

    const errEl = $("wb-error");
    clearNode(errEl);
    errEl.hidden = true;
    state.wbLastError = null;

    const t0 = performance.now();
    try {
      const data = await submitCommand(text.startsWith("{") ? JSON.parse(text) : text);

      const ms = (performance.now() - t0).toFixed(1);
      state.wbLastData = data;
      $("wb-meta").textContent = summarizeExecResponse(data, ms);
      if (state.wbMode === "schema") setWorkbenchMode("table");
      else renderWorkbenchOutput();
    } catch (e) {
      state.wbLastData = null;
      state.wbLastError = e;
      errEl.hidden = false;
      errEl.appendChild(el("div", null,
        el("strong", { text: `${e?.kind || "error"}: ` }),
        el("span", { text: e?.error || e?.message || JSON.stringify(e) })
      ));
      if (e?.hint) {
        errEl.appendChild(el("div", { class: "hint", text: `Hint: ${e.hint}` }));
      }
      if (e?.kind === "watch_required" && e?.watch_url) {
        errEl.appendChild(el("div", { style: { marginTop: "8px" } },
          el("button", {
            class: "primary-button sm",
            type: "button",
            text: `Open SSE watch (${e.watch_url})`,
            on: { click: () => startSseFromUrl(e.watch_url) }
          })
        ));
      }
      clearNode($("wb-output"));
    }
  }

  function receiptCommand(receipt) {
    if (receipt.verb === "set" || !receipt.verb) {
      return [receipt.dry_run ? "plan set" : "set", receipt.namespace].join(" ");
    }
    if (!receipt.namespace?.includes(".")) return receipt.namespace || receipt.verb;
    return actionCommand(receipt.namespace, receipt.dry_run);
  }

  function isNamespaceReceiptResponse(data) {
    if (!data || typeof data !== "object") return false;
    return data.kind === "namespace_receipt"
      || (typeof data.namespace === "string" && typeof data.verb === "string" && typeof data.outcome === "string");
  }

  function isNamespaceReadResponse(data) {
    if (!data || typeof data !== "object") return false;
    return data.kind === "namespace_read"
      || (typeof data.namespace === "string" && data.value !== undefined && data.value !== null && typeof data.value === "object");
  }

  function isDescribeNamespaceResponse(data) {
    if (!data || typeof data !== "object") return false;
    return data.kind === "describe_namespace"
      || (typeof data.namespace === "string" && typeof data.value_type === "string" && typeof data.summary === "string" && data.value === undefined);
  }

  function formatDiffValue(val) {
    if (val === null || val === undefined) return "—";
    if (typeof val === "object") return JSON.stringify(val);
    return String(val);
  }

  function formatValueTypeSpec(vt) {
    if (!vt) return "—";
    if (typeof vt === "string") return vt;
    switch (vt.type) {
      case "float":
        return `float(${vt.min}..${vt.max})`;
      case "enum":
        return `enum(${(vt.values || []).join("|")})`;
      case "ref":
        return `ref(${vt.collection || ""})`;
      case "collection":
        return `collection<${vt.record_type || ""}>`;
      default:
        return vt.type || JSON.stringify(vt);
    }
  }

  function renderNamespaceReadNode(report, targetPrefix = "") {
    const val = report.value || {};
    const valType = String(val.type || "");
    const metaSignals = el("span", { class: "meta-icon-group" },
      report.access ? el("span", { class: "signal-inline", text: report.access }) : null,
      report.sensitivity ? el("span", { class: "signal-inline", text: `· ${report.sensitivity}` }) : null,
      report.backend ? el("span", { class: "ctrl-backend", text: `· ${report.backend}` }) : null
    );

    const body = el("div", { class: "ctrl-body" });

    if (valType === "console_screen") {
      const buf = normalizeConsoleBuffer(val);
      const isLocal = !targetPrefix;
      const toolbar = el("div", { class: "console-toolbar" },
        el("div", { class: "console-toolbar-group" },
          el("span", { class: "badge ok", text: buf.id || "tty1" }),
          el("span", { class: "badge", text: `${buf.cols}×${buf.rows}` }),
          buf.has_color ? el("span", { class: "badge", text: "16-color ANSI" }) : null
        ),
        el("div", { class: "console-toolbar-group" },
          el("button", {
            class: "ghost-button sm",
            type: "button",
            text: "Copy",
            on: { click: () => copyText(getConsolePlainText(buf), `Copied ${buf.id || "console"} text`) }
          }),
          isLocal
            ? el("a", {
                class: "ghost-button sm",
                href: buildConsolePngUrl(buf.id),
                target: "_blank",
                rel: "noopener noreferrer",
                download: `${buf.id || "console"}.png`,
                text: "PNG"
              })
            : null,
          isLocal
            ? el("button", {
                class: "primary-button sm",
                type: "button",
                text: "Watch live",
                on: { click: () => startSseFromUrl(buildConsoleWatchUrl(buf.id, "250ms")) }
              })
            : null
        )
      );

      const termHost = el("div", null);
      renderAnsiConsoleTerminal(termHost, buf, { showCursor: true });
      const statusBar = el("div", { class: "console-statusbar" });
      renderConsoleStatusBar(statusBar, buf);
      body.appendChild(el("div", { class: "console-shell" },
        toolbar,
        el("div", { class: "console-terminal-frame" }, termHost, statusBar)
      ));
    } else if (valType === "subtree" && val.entries && typeof val.entries === "object") {
      const entries = Object.entries(val.entries);
      if (entries.length === 0) {
        body.appendChild(el("p", { class: "muted-note", style: { padding: "4px 0" }, text: "Empty subtree." }));
      } else {
        body.appendChild(el("div", { class: "ctrl-kv-grid" },
          entries.map(([k, v]) => el("div", { class: "ctrl-kv-cell" },
            el("div", { class: "ctrl-kv-k", text: k }),
            el("div", { class: "ctrl-kv-v", text: formatCellValue(v) })
          ))
        ));
      }
    } else if (valType === "mime_list" && Array.isArray(val.entries)) {
      const rows = val.entries.map((m) => ({
        mime: m.mime,
        kind: m.kind,
        bytes: formatByteSize(m.bytes)
      }));
      body.appendChild(renderExpandableTable(rows, {
        caption: `${report.namespace} MIME entries`,
        emptyMessage: "No MIME entries."
      }));
    } else if (valType === "blob") {
      body.appendChild(el("div", { class: "ctrl-kv-grid" },
        el("div", { class: "ctrl-kv-cell" },
          el("div", { class: "ctrl-kv-k", text: "MIME" }),
          el("div", { class: "ctrl-kv-v", text: val.mime || "application/octet-stream" })
        ),
        el("div", { class: "ctrl-kv-cell" },
          el("div", { class: "ctrl-kv-k", text: "Size" }),
          el("div", { class: "ctrl-kv-v", text: formatByteSize(val.bytes) })
        ),
        el("div", { class: "ctrl-kv-cell" },
          el("div", { class: "ctrl-kv-k", text: "Preview" }),
          el("div", { class: "ctrl-kv-v", text: val.text || val.preview || "—" })
        )
      ));
    } else if (valType === "color") {
      const hex = String(val.value || "#000000");
      body.appendChild(el("div", { class: "ctrl-kv-cell" },
        el("div", { class: "ctrl-kv-k", text: "Color" }),
        el("div", { class: "ctrl-kv-v" },
          el("span", { class: "ns-color-chip" },
            el("span", { class: "ns-color-dot", style: { background: normalizeHexColor(hex, "#000000") } }),
            el("span", { text: hex })
          )
        )
      ));
    } else if (valType === "path") {
      const cells = [
        el("div", { class: "ctrl-kv-cell" },
          el("div", { class: "ctrl-kv-k", text: "Path" }),
          el("div", { class: "ctrl-kv-v", text: String(val.value ?? "—") })
        )
      ];
      if (val.fit) {
        cells.push(el("div", { class: "ctrl-kv-cell" },
          el("div", { class: "ctrl-kv-k", text: "Fit" }),
          el("div", { class: "ctrl-kv-v", text: String(val.fit) })
        ));
      }
      body.appendChild(el("div", { class: "ctrl-kv-grid" }, cells));
    } else if (valType === "null") {
      body.appendChild(el("p", { class: "muted-note", style: { padding: "4px 0" }, text: "null" }));
    } else {
      body.appendChild(el("div", { class: "ctrl-kv-cell" },
        el("div", { class: "ctrl-kv-k", text: valType || "value" }),
        el("div", { class: "ctrl-kv-v", text: formatCellValue(val.value) })
      ));
    }

    return el("article", { class: "ctrl-card" },
      el("div", { class: "ctrl-head" },
        el("div", { class: "ctrl-head-title" },
          el("h3", { text: report.namespace || "namespace" }),
          metaSignals
        )
      ),
      body
    );
  }

  function renderNamespaceReceiptNode(receipt, targetPrefix = "", opts = {}) {
    const { outcome, accepted } = receiptDisposition(receipt, !!receipt.dry_run);
    const complete = receipt.disposition === "complete" && accepted;
    const cardTone = complete ? "applied" : (accepted ? "" : "failed");
    const signalTone = complete ? "ok" : (accepted ? "warn" : "crit");
    const signalIcon = complete ? "ok" : (accepted ? "info" : "crit");

    const headRight = el("div", { class: "ctrl-head-acts" },
      buildCellSignal(
        `${outcome}${receipt.dry_run ? " · preview" : ""}`,
        signalTone,
        signalIcon
      ),
      opts.onDismiss
        ? el("button", {
            class: "link-button",
            type: "button",
            text: "Dismiss",
            on: { click: opts.onDismiss }
          })
        : null
    );

    const card = el("article", { class: `ns-receipt-card${cardTone ? ` ${cardTone}` : ""}` },
      el("div", { class: "ns-receipt-head" },
        el("div", { class: "ns-receipt-title" },
          el("span", { text: `${receiptCommand(receipt)}`.trim() }),
          receipt.backend
            ? el("span", { class: "ctrl-backend", text: `${receipt.backend} · ${receipt.elapsed_ms ?? 0}ms` })
            : null
        ),
        headRight
      ),
      receipt.message ? el("div", { class: "ns-receipt-msg" }, formatInlineCode(receipt.message)) : null
    );

    const current = receipt.current;
    if (Array.isArray(current?.suggestion_ids)) {
      card.appendChild(el("div", { class: "transaction-detail" },
        el("span", { text: "Selected: " + current.suggestion_ids.join(", ") }),
        el("span", { text: "Packages: " + (current.packages || []).join(", ") }),
        !receipt.dry_run ? el("span", { text: "Still suggested: " +
          (Array.isArray(current.remaining_ids) ? current.remaining_ids.join(", ") || "none" : "unknown") }) : null));
    } else if (Array.isArray(current?.targets)) {
      const reboot = current.readback ? current.readback.reboot_required : current.reboot_required;
      card.appendChild(el("div", { class: "transaction-detail" },
        el("strong", { text: "Pinned versions" }),
        current.targets.map((t, i) => el("code", {
          text: `${t.name} (${t.manager}, ${t.arch}) ${t.installed_version} → ${t.candidate_version}`
            + (current.readback ? " · observed " + (current.readback.versions?.[i] ?? "unknown") : "")
        })),
        el("span", { text: "Dependencies: " + (current.dependencies?.join(", ") || "none") }),
        el("span", { text: "Reboot required: " + (reboot == null ? "unknown" : reboot ? "yes" : "no") }),
        (current.blocked || []).map(text => el("p", { class: "error-strip", text }))));
    } else if (current && typeof current === "object") {
      card.appendChild(el("details", null, el("summary", { text: "Evidence and changes" }),
        el("pre", { class: "json-pre", text: JSON.stringify({ previous: receipt.previous, current }, null, 2) })));
    } else if (receipt.previous !== undefined || receipt.current !== undefined) {
      card.appendChild(el("div", { class: "ns-diff-strip" },
        el("span", { class: "ns-diff-prev", text: formatDiffValue(receipt.previous) }),
        el("span", { class: "ns-diff-arrow", "aria-hidden": "true", text: "→" }),
        el("span", { class: "ns-diff-curr", text: formatDiffValue(receipt.current) })
      ));
    }

    const inspect = receipt.inspect_cmd && subjectCommand(targetPrefix, receipt.inspect_cmd);
    if (receipt.native_action || inspect) {
      card.appendChild(el("div", { class: "ns-receipt-foot" },
        el("span", { text: receipt.native_action || "" }),
        inspect
          ? el("button", {
              class: "ghost-button sm",
              type: "button",
              text: "Inspect in Workbench",
              on: {
                click: () => openWorkbenchAndRun(inspect)
              }
            })
          : null
      ));
    }

    return card;
  }

  function renderDescribeNamespaceNode(desc, targetPrefix = "") {
    const body = el("div", { class: "ctrl-body" });

    if (desc.summary) {
      body.appendChild(el("div", { class: "ns-receipt-msg" }, formatInlineCode(desc.summary)));
    }

    const facts = [
      ["Value type", desc.value_type],
      ["Access", desc.access],
      ["Sensitivity", desc.sensitivity],
      ["Monikers", desc.monikers || "—"],
      ["Backend", desc.backend || "—"],
      ["Elevation", desc.elevation_required ? "required" : "standard"]
    ];
    body.appendChild(el("div", { class: "ctrl-kv-grid" },
      facts.map(([k, v]) => el("div", { class: "ctrl-kv-cell" },
        el("div", { class: "ctrl-kv-k", text: k }),
        el("div", { class: "ctrl-kv-v", text: formatCellValue(v) })
      ))
    ));

    if (desc.actions?.length) {
      body.appendChild(renderExpandableTable(desc.actions, { caption: "Actions (plan / do)" }));
    }
    if (Array.isArray(desc.params) && desc.params.length > 0) {
      body.appendChild(el("div", { class: "ctrl-subhead", text: "Parameters" }));
      const paramRows = desc.params.map((p) => ({
        pos: p.position,
        name: p.name,
        type: formatValueTypeSpec(p.value_type),
        required: p.required ? "yes" : "no",
        default: p.default ?? "—",
        description: p.description || ""
      }));
      body.appendChild(renderExpandableTable(paramRows, {
        caption: `${desc.namespace} parameters`
      }));
    }

    if (Array.isArray(desc.item_properties) && desc.item_properties.length > 0) {
      body.appendChild(el("div", { class: "ctrl-subhead", text: "Item properties" }));
      const itemRows = desc.item_properties.map((ip) => ({
        name: ip.name,
        access: ip.access,
        type: formatValueTypeSpec(ip.value_type),
        description: ip.description || ""
      }));
      body.appendChild(renderExpandableTable(itemRows, {
        caption: `${desc.namespace} item properties`
      }));
    }

    const example = desc.example && subjectCommand(targetPrefix, desc.example);
    if (example) {
      body.appendChild(el("div", { class: "ns-receipt-foot" },
        el("span", { text: `Example: s2 ${example}` }),
        el("button", {
          class: "ghost-button sm",
          type: "button",
          text: "Try example",
          on: {
            click: () => openWorkbenchAndRun(example)
          }
        })
      ));
    }

    return el("article", { class: "ctrl-card" },
      el("div", { class: "ctrl-head" },
        el("div", { class: "ctrl-head-title" },
          el("h3", { text: desc.namespace || "namespace" }),
          el("span", { class: "ctrl-backend", text: desc.kind || "descriptor" })
        )
      ),
      body
    );
  }

  function summarizeExecResponse(data, ms) {
    if (!data || typeof data !== "object") return `${ms} ms`;
    if (data.kind === "selection_action_receipt") {
      return `${data.source} ${data.mode} ${data.verb} | ${data.disposition} | ${data.summary} | ${ms} ms`;
    }
    if (isNamespaceReceiptResponse(data)) {
      return `${receiptCommand(data)} · ${data.outcome || "unknown"} (${data.dry_run ? "preview" : "live"}) · ${ms} ms`;
    }
    if (isNamespaceReadResponse(data)) {
      return `${data.namespace} · ${data.value?.type || data.kind || "read"}${data.backend ? ` (${data.backend})` : ""} · ${ms} ms`;
    }
    if (isDescribeNamespaceResponse(data)) {
      return `describe · ${data.namespace} (${data.access || "ro"}) · ${ms} ms`;
    }
    switch (data.kind) {
      case "query_result":
        return `${data.domain} · ${data.count}/${data.total_unfiltered} rows · ${ms} ms`;
      case "card":
        return `card · ${data.id} (${data.health}) · ${ms} ms`;
      case "fleet_result":
        return `fleet/${data.target} · ${(data.queried_hosts || []).length} queried, ${(data.skipped_hosts || []).length} skipped, ${(data.failures || []).length} failed · ${ms} ms`;
      case "workload_recommendation":
        return `workload/${data.spec?.profile || "inference"} · ${data.recommended_host ? `recommend ${data.recommended_host}` : "no eligible host"} · ${(data.candidates || []).length} evaluated · ${ms} ms`;
      case "snapshot":
        return `snapshot · ${data.snapshot?.hostname || "this"} · ${ms} ms`;
      case "diff":
        return `diff · ${data.clean ? "clean" : "drift detected"} · ${ms} ms`;
      case "doctor":
        return `doctor · ${data.anomaly_count || 0} findings · ${ms} ms`;
      case "explain":
        return `explain · ${data.target || "target"} (${(data.steps || []).length} steps) · ${ms} ms`;
      case "mutation":
        return `mutation · ${data.outcome || "unknown"} (${data.dry_run ? "preview" : "live"}) · ${ms} ms`;
      case "scalar_count":
        return `${data.domain} · count = ${data.count} · ${ms} ms`;
      case "scalar_exists":
        return `${data.domain} · exists = ${data.exists} · ${ms} ms`;
      default:
        return `${data.kind || "ok"} · ${ms} ms`;
    }
  }

  function selectionStatus(r) {
    const items = r.items || [];
    if (!items.length && r.matched_count === 0 && r.outcome === "no_change") return ["No matches", "warn"];
    if (items.some(i => i.outcome === "drift_detected")) return ["Selection drift", "crit"];
    if (r.transaction_receipt?.current?.blocked?.length) return ["Blocked", "crit"];
    if (r.disposition === "partial") return ["Partial", "warn"];
    if (items.length && items.length === r.matched_count && !r.failed_count && !r.unattempted_count) {
      if (r.mode === "plan" && r.disposition === "preview" && items.every(i => i.outcome === "preview")) {
        return ["Preview", "warn"];
      }
      if (r.mode === "do" && r.succeeded_count === items.length && items.every(i => i.outcome === "succeeded")) {
        if (r.disposition === "pending_reboot") return ["Pending reboot", "warn"];
        if (r.disposition === "accepted") return ["Accepted", "warn"];
        if (r.disposition === "complete") return [r.transaction_receipt?.outcome === "verified" ? "Verified" : "Complete", "ok"];
      }
    }
    return ["Failed or unconfirmed", "crit"];
  }

  function renderSelectionReceipt(r, targetPrefix = "") {
    const [label, tone] = selectionStatus(r);
    const card = el("section", { class: "ops-section selection-receipt" },
      el("div", { class: "ops-confirm-actions" },
        el("strong", { text: `${r.source} ${r.mode} ${r.verb}` }),
        buildCellSignal(label, tone, tone === "ok" ? "ok" : tone === "crit" ? "crit" : "info")),
      el("div", { class: "ops-confirm-actions", "aria-label": r.summary },
        ["matched", "attempted", "succeeded", "failed", "skipped", "unattempted"].map(key =>
          el("span", { class: "ops-track-pill", text: `${r[key + "_count"] ?? "?"} ${key}` }))));
    if (r.items?.length) {
      card.appendChild(el("div", { class: "table-wrap" }, el("table", { class: "pkg-table" },
        el("thead", null, el("tr", null, ["Target", "Outcome", "Details"].map(text => el("th", { text })))),
        el("tbody", null, r.items.map(i => el("tr", null,
          el("td", { text: i.key }), el("td", { text: i.outcome.replaceAll("_", " ") }),
          el("td", { text: [i.message, ...(i.steps || []).map(s => s.message || s.outcome)].filter(Boolean).join(" / ") || (i.attempted ? "Attempted" : "No execution") })))))));
    } else {
      card.appendChild(el("p", { text: "No matching items. No changes made." }));
    }
    const tx = r.transaction_receipt;
    // Only top-level response envelopes carry a derived disposition.
    if (tx) card.appendChild(renderNamespaceReceiptNode({ ...tx, disposition: r.disposition }, targetPrefix));
    return card;
  }

  function renderVisualExecResponse(data, targetPrefix = "") {
    if (!data || typeof data !== "object") {
      return el("pre", { class: "json-pre", text: JSON.stringify(data, null, 2) });
    }
    if (data.kind === "selection_action_receipt") {
      return renderSelectionReceipt(data, targetPrefix);
    }
    if (isNamespaceReceiptResponse(data)) {
      return renderNamespaceReceiptNode(data, targetPrefix);
    }
    if (isNamespaceReadResponse(data)) {
      return renderNamespaceReadNode(data, targetPrefix);
    }
    if (isDescribeNamespaceResponse(data)) {
      return renderDescribeNamespaceNode(data, targetPrefix);
    }
    switch (data.kind) {
      case "query_result":
        return renderExpandableTable(data.rows || [], {
          domain: data.domain || "",
          targetPrefix,
          caption: `${data.domain || "query"} results`,
          emptyMessage: `0 matching rows (of ${data.total_unfiltered ?? 0} total in ${data.domain || "domain"}).`
        });
      case "card":
        return renderExpandableTable([data], { targetPrefix, caption: `MachineCard ${data.id || ""}` });
      case "doctor":
        return buildDoctorTriageNode(data, false, null, targetPrefix);
      case "explain":
        return renderExplainNode(data, targetPrefix);
      case "snapshot":
        return renderSnapshotNode(data) || el("pre", { class: "json-pre", text: JSON.stringify(data, null, 2) });
      case "diff":
        return renderDiffNode(data) || el("pre", { class: "json-pre", text: JSON.stringify(data, null, 2) });
      case "scalar_count":
        return el("div", { class: "metric-cell", style: { display: "inline-block", minWidth: "180px" } },
          el("div", { class: "metric-label", text: `${data.domain} count` }),
          el("div", { class: "metric-val", text: String(data.count) })
        );
      case "scalar_exists":
        return el("div", { class: "metric-cell", style: { display: "inline-block", minWidth: "180px" } },
          el("div", { class: "metric-label", text: `${data.domain} exists` }),
          el("div", { class: "metric-val", text: String(data.exists) })
        );
      case "workload_recommendation":
        return renderWorkloadRecommendationNode(data);
      case "fleet_result": {
        const box = el("div", { class: "diff-box" });
        const summaryRow = el("div", { class: "cap-row" },
          el("span", { class: "badge action", text: `target: ${data.target}` }),
          el("span", { class: "badge ok", text: `queried: ${(data.queried_hosts || []).length}` }),
          (data.skipped_hosts || []).length
            ? el("span", { class: "badge warn", text: `skipped: ${data.skipped_hosts.join(", ")}` })
            : null,
          (data.failures || []).length
            ? el("span", { class: "badge crit", text: `failures: ${data.failures.length}` })
            : null
        );
        box.appendChild(summaryRow);
        for (const f of data.failures || []) {
          box.appendChild(el("div", { class: "error-strip", text: `${f.host}: ${f.error}` }));
        }
        for (const item of data.results || []) {
          box.appendChild(el("div", { class: "settings-section" },
            el("div", { class: "triage-head", style: { marginTop: "6px" } },
              el("strong", { text: item.host || "host" }),
              el("span", { class: "badge", text: item.response?.kind || "response" })
            ),
            renderVisualExecResponse(item.response, item.host ? `fleet/${item.host}` : "")
          ));
        }
        return box;
      }
      case "mutation": {
        const box = el("div", { class: "machine-hero" },
          el("div", { class: "machine-hero-top" },
            el("div", { class: "machine-title-block" },
              el("div", { class: "machine-host" },
                el("h3", { text: `${data.target || data.domain || "service"} ${data.verb || ""}`.trim() }),
                el("span", { class: `badge ${data.dry_run ? "action" : "warn"}`, text: data.dry_run ? "preview" : "live" }),
                el("span", { class: "badge", text: data.outcome || "unknown" })
              ),
              el("div", { class: "machine-meta", text: data.message || "" })
            )
          )
        );
        if (Array.isArray(data.blast_radius) && data.blast_radius.length) {
          box.appendChild(el("div", null,
            el("div", { class: "kicker", style: { marginBottom: "6px" }, text: `Transitive blast radius (${data.blast_radius_count ?? data.blast_radius.length})` }),
            el("div", { class: "cap-row" }, data.blast_radius.slice(0, 40).map((s) => el("span", { class: "badge warn", text: s })))
          ));
        }
        return box;
      }
      default:
        return el("pre", { class: "json-pre", text: JSON.stringify(data, null, 2) });
    }
  }

  function formatInlineCode(text) {
    const raw = String(text || "");
    if (!raw.includes("`")) return [document.createTextNode(raw)];
    const parts = raw.split("`");
    const nodes = [];
    for (let i = 0; i < parts.length; i += 1) {
      if (!parts[i]) continue;
      if (i % 2 === 1 && i < parts.length - 1) {
        nodes.push(el("code", { class: "inline-code", text: parts[i] }));
      } else {
        nodes.push(document.createTextNode(parts[i]));
      }
    }
    return nodes;
  }

  function renderExplainNode(report, targetPrefix = "") {
    const steps = Array.isArray(report.steps) ? report.steps : [];
    const horizontal = steps.filter((s) => String(s.axis || "").toLowerCase() === "horizontal");
    const vertical = steps.filter((s) => String(s.axis || "").toLowerCase() === "vertical");
    const other = steps.filter((s) => {
      const a = String(s.axis || "").toLowerCase();
      return a !== "horizontal" && a !== "vertical";
    });

    const hasCrit = steps.some((s) => explainStatusTone(s.status) === "crit");
    const hasWarn = steps.some((s) => explainStatusTone(s.status) === "warn");
    const verdictLow = String(report.verdict || "").toLowerCase();
    const verdictTone = (hasCrit || verdictLow.startsWith("unreachable") || verdictLow.includes("down"))
      ? "crit"
      : (hasWarn || verdictLow.includes("degraded") || verdictLow.includes("warn"))
        ? "warn"
        : (steps.length > 0 ? "ok" : "");

    const buildStepCard = (step) => {
      const tone = explainStatusTone(step.status);
      const statusIcon = tone === "ok"
        ? "ok"
        : tone === "crit"
          ? "crit"
          : tone === "warn"
            ? (String(step.status || "").toLowerCase() === "unknown" ? "unknown" : "warn")
            : "info";
      return el("div", { class: "explain-step" },
        el("div", { class: "explain-step-head" },
          el("span", { class: "explain-step-layer", text: step.layer || "layer" }),
          buildCellSignal(step.status || "info", tone, statusIcon)
        ),
        el("div", { class: "explain-step-detail" }, formatInlineCode(step.detail || ""))
      );
    };

    const trace = el("div", { class: "explain-trace" });
    if (horizontal.length > 0) {
      trace.appendChild(el("div", { class: "explain-axis horizontal" },
        el("span", { class: "kicker", text: "NETWORK & ROUTING" }),
        el("div", { class: "explain-steps" }, horizontal.map(buildStepCard))
      ));
    }
    if (vertical.length > 0) {
      trace.appendChild(el("div", { class: "explain-axis vertical" },
        el("span", { class: "kicker", text: "HOST & SUBSTRATE" }),
        el("div", { class: "explain-steps" }, vertical.map(buildStepCard))
      ));
    }
    if (other.length > 0) {
      trace.appendChild(el("div", { class: "explain-axis vertical" },
        el("span", { class: "kicker", text: "OTHER STEPS" }),
        el("div", { class: "explain-steps" }, other.map(buildStepCard))
      ));
    }
    if (!steps.length) {
      trace.appendChild(el("p", { class: "muted-note", text: "No diagnostic steps reported for this target." }));
    }

    const inspectCmds = (Array.isArray(report.inspect_cmds) ? report.inspect_cmds : []).map(cmd => subjectCommand(targetPrefix, cmd)).filter(Boolean);

    return el("article", { class: "machine-hero explain-card" },
      el("div", { class: "machine-hero-top" },
        el("div", { class: "machine-title-block" },
          el("div", { class: "machine-host" },
            el("h3", { text: `Explain: ${report.target || "target"}` }),
            buildCellSignal(
              report.koi_connected ? "mesh + host" : "host only",
              report.koi_connected ? "ok" : "",
              report.koi_connected ? "verified" : "local"
            )
          )
        )
      ),
      report.verdict
        ? el("div", {
            class: verdictTone ? `explain-verdict ${verdictTone}` : "explain-verdict"
          }, formatInlineCode(report.verdict))
        : null,
      trace,
      inspectCmds.length > 0
        ? el("div", { class: "explain-next" },
            el("span", { class: "kicker", text: "INSPECT NEXT" }),
            el("div", { class: "chip-row" },
              inspectCmds.map((cmd) => {
                return el("button", {
                  class: "preset-chip",
                  type: "button",
                  text: `s2 ${cmd}`,
                  on: { click: () => openWorkbenchAndRun(cmd) }
                });
              })
            )
          )
        : null
    );
  }

  function renderSchemaTab(container) {
    const domain = state.expandedDomain || state.overview?.domains?.[0]?.domain || "system.service.inventory";
    const desc = state.domainSchemas.get(domain);
    if (!desc) {
      container.appendChild(el("p", { class: "muted-note", text: `Loading schema for ${domain}…` }));
      loadDomainSchema(domain, true);
      return;
    }

    container.appendChild(el("div", { class: "triage-head" },
      el("div", { class: "machine-host" },
        el("h3", { text: desc.domain }),
        el("span", { class: "badge action", text: desc.archetype || "domain" })
      ),
      desc.aliases?.length
        ? el("span", { class: "results-meta", text: `aliases: ${desc.aliases.join(", ")}` })
        : null
    ));
    container.appendChild(el("p", { class: "connect-desc", style: { marginBottom: "12px" }, text: desc.summary || "" }));

    const actions = desc.actions || desc.verbs || [];
    if (actions.length) {
      container.appendChild(el("div", { class: "cap-row", style: { marginBottom: "12px" } },
        actions.map((v) => el("span", {
          class: "badge warn",
          text: `${v.verb}${v.provider_supported === false ? " (unsupported)" : v.caller_permitted === false ? " (restricted)" : " (plan / do)"}`
        }))
      ));
    }

    if (desc.fields?.length) {
      const rows = desc.fields.map((f) => ({
        field: f.name,
        type: f.ty,
        flags: [f.is_key ? "key" : "", f.synthetic ? "synth" : ""].filter(Boolean).join(", ") || "—",
        description: `${f.description || ""}${f.variants?.length ? ` [${f.variants.join(" | ")}]` : ""}`
      }));
      container.appendChild(renderExpandableTable(rows, { caption: `${desc.domain} schema fields` }));
    }

    if (desc.examples?.length) {
      container.appendChild(el("div", { class: "kicker", style: { margin: "14px 0 8px" }, text: "Examples" }));
      container.appendChild(el("div", { class: "chip-row" },
        desc.examples.map((ex) => el("button", {
          class: "preset-chip",
          type: "button",
          title: ex.intent || "",
          text: ex.cli,
          on: { click: () => openWorkbenchAndRun(ex.cli) }
        }))
      ));
    }
  }

  function setWorkbenchMode(mode) {
    state.wbMode = mode;
    for (const btn of document.querySelectorAll("[data-wb-mode]")) {
      const active = btn.dataset.wbMode === mode;
      btn.classList.toggle("active", active);
      btn.setAttribute("aria-selected", String(active));
    }
    renderWorkbenchOutput();
  }

  function renderWorkbenchOutput() {
    const out = $("wb-output");
    clearNode(out);

    if (state.wbMode === "schema") {
      renderSchemaTab(out);
      return;
    }
    if (!state.wbLastData) {
      out.appendChild(el("p", { class: "muted-note", text: "Enter a query or select a preset above to inspect results." }));
      return;
    }
    if (state.wbMode === "json") {
      out.appendChild(el("pre", {
        class: "json-pre",
        text: JSON.stringify(state.wbLastData, null, 2)
      }));
      return;
    }
    out.appendChild(renderVisualExecResponse(state.wbLastData));
  }

  // ---------------------------- Live SSE Watch -----------------------------

  function syncWatchDefaultsFromSettings() {
    if (!settingsCtrl) return;
    const prefs = settingsCtrl.streams();
    const everyInput = $("watch-every");
    if (everyInput && !state.sseSource) everyInput.value = prefs.every;
  }

  function toggleWatchPanel() {
    state.watchOpen = !state.watchOpen;
    $("wb-watch-bar").hidden = !state.watchOpen;
    $("wb-watch-box").hidden = !state.watchOpen;

    if (state.watchOpen) {
      // Infer domain from current query input if possible
      const raw = stripS2Prefix($("wb-input")?.value || "");
      const [resource, ...filters] = raw.replace(/^(?:this\s+)?(?:watch\s+)?/i, "").split(/\s+/);
      const domain = Array.from($("watch-domain").options).find(option => option.value === resource || option.value === "system." + resource);
      if (domain) {
        $("watch-domain").value = domain.value;
        const rest = filters.join(" ");
        if (rest && !$("watch-filter").value.trim()) $("watch-filter").value = rest;
      }
      syncWatchDefaultsFromSettings();
    }
  }

  function stopSse(reason) {
    if (state.sseSource) {
      state.sseSource.close();
      state.sseSource = null;
    }
    $("wb-watch-stop").disabled = true;
    $("watch-start-btn").disabled = false;
    if (reason) $("watch-status").textContent = reason;
    updateLampAndRibbon();
  }

  function parseConsoleWatchTargetFromUrl(url) {
    try {
      const u = new URL(url, window.location.origin);
      const cmd = (u.searchParams.get("c") || u.searchParams.get("cmd") || "").trim();
      const m = cmd.match(/^watch\s+(?:system\.)?console(?:\/([^\s]+))?\.screen(?:\s|$)/i);
      if (m) return { isConsole: true, vt: m[1] || "" };
    } catch (_) { /* ignore */ }
    return { isConsole: false, vt: "" };
  }

  function startSseFromControls() {
    const domain = $("watch-domain").value;
    const filter = $("watch-filter").value.trim();
    const every = $("watch-every").value.trim();
    const take = $("watch-take").value.trim();
    const changesOnly = $("watch-changes-only").checked;

    const parts = ["watch", domain];
    if (filter) parts.push(filter);
    if (every) parts.push("every", every);
    if (take) parts.push("take", take);
    if (changesOnly) parts.push("changes_only");

    const url = `/api/v1/s2?c=${encodeURIComponent(parts.join(" "))}`;
    startSseFromUrl(url);
  }

  function startSseFromUrl(url) {
    stopSse();
    state.watchOpen = true;
    $("wb-watch-bar").hidden = false;
    $("wb-watch-box").hidden = false;
    clearNode($("watch-stream"));
    state.sseFrames = [];

    $("watch-status").textContent = `Streaming ${url} …`;
    $("wb-watch-stop").disabled = false;
    $("watch-start-btn").disabled = true;

    const maxKeep = settingsCtrl ? settingsCtrl.streams().maxFramesNum : 200;
    let frameCount = 0;
    const consoleWatchInfo = parseConsoleWatchTargetFromUrl(url);
    const isConsoleWatch = consoleWatchInfo.isConsole;
    let wbConsoleBuf = null;
    let wbConsoleTermHost = null;
    let wbConsoleStatusBar = null;
    let wbConsolePngLink = null;
    let wbConsoleCopyBtn = null;
    let wbConsoleDiffs = 0;

    const es = new EventSource(url);
    state.sseSource = es;
    updateLampAndRibbon();

    const ensureWbConsolePanel = () => {
      if (wbConsoleTermHost && wbConsoleTermHost.isConnected) return;
      const box = $("watch-stream");
      wbConsoleCopyBtn = el("button", {
        class: "ghost-button sm",
        type: "button",
        text: "Copy",
        disabled: true,
        on: {
          click: () => {
            if (!wbConsoleBuf) return;
            copyText(getConsolePlainText(wbConsoleBuf), `Copied ${wbConsoleBuf.id || "console"} text`);
          }
        }
      });
      wbConsolePngLink = el("a", {
        class: "ghost-button sm",
        href: buildConsolePngUrl(""),
        target: "_blank",
        rel: "noopener noreferrer",
        text: "PNG"
      });
      wbConsoleTermHost = el("div", null);
      wbConsoleStatusBar = el("div", { class: "console-statusbar" });
      const wrap = el("div", { class: "console-shell console-wb-watch-wrap" },
        el("div", { class: "console-toolbar" },
          el("div", { class: "console-toolbar-group" },
            el("span", { class: "status-dot live-console", "aria-hidden": "true" }),
            el("strong", { text: "Live Console Stream" }),
            el("span", { class: "badge ok", text: "SSE console_diff" })
          ),
          el("div", { class: "console-toolbar-group" }, wbConsoleCopyBtn, wbConsolePngLink)
        ),
        el("div", { class: "console-terminal-frame" }, wbConsoleTermHost, wbConsoleStatusBar)
      );
      box.prepend(wrap);
    };

    const appendFrame = (kind, raw) => {
      frameCount += 1;
      $("watch-status").textContent = `Streaming ${url} · ${frameCount.toLocaleString()} frames`;
      let parsed = null;
      try { parsed = JSON.parse(raw); } catch (_) { /* keep raw string */ }

      const seq = parsed && parsed.seq != null ? `#${parsed.seq}` : "";
      const key = parsed?.key ? String(parsed.key) : "";
      const changed = Array.isArray(parsed?.changed_fields) && parsed.changed_fields.length
        ? `changed: [${parsed.changed_fields.join(", ")}]`
        : "";
      const payload = parsed?.row ? JSON.stringify(parsed.row) : raw;

      const frameEl = el("div", { class: "sse-frame" },
        el("div", { class: "sse-frame-head" },
          el("span", { class: `sse-kind ${kind}`, text: kind }),
          seq ? el("span", { style: { color: "var(--ink-4)" }, text: seq }) : null,
          key ? el("strong", { text: key }) : null,
          changed ? el("span", { style: { color: "var(--amber)" }, text: changed }) : null
        ),
        el("div", { class: "sse-payload", text: payload })
      );

      const box = $("watch-stream");
      box.prepend(frameEl);
      while (box.children.length > maxKeep) {
        box.removeChild(box.lastChild);
      }
    };

    es.addEventListener("console_diff", (ev) => {
      let parsed = null;
      try { parsed = JSON.parse(ev.data); } catch (_) { return; }
      wbConsoleDiffs += 1;
      frameCount += 1;
      ensureWbConsolePanel();
      const applied = applyConsoleDiff(wbConsoleBuf, parsed);
      wbConsoleBuf = applied.state;
      renderAnsiConsoleTerminal(wbConsoleTermHost, wbConsoleBuf, {
        showCursor: true,
        patchRows: applied.full ? null : applied.dirtyRows
      });
      renderConsoleStatusBar(wbConsoleStatusBar, wbConsoleBuf, { diffsTotal: wbConsoleDiffs });
      if (wbConsoleCopyBtn) wbConsoleCopyBtn.disabled = false;
      if (wbConsolePngLink) wbConsolePngLink.href = buildConsolePngUrl(wbConsoleBuf.id);
      $("watch-status").textContent = `Streaming ${url} · ${wbConsoleDiffs.toLocaleString()} diffs · ${wbConsoleBuf.id} (${wbConsoleBuf.cols}×${wbConsoleBuf.rows})`;
    });

    for (const evName of ["snapshot", "added", "changed", "removed", "heartbeat", "s2_error"]) {
      es.addEventListener(evName, (ev) => {
        if (evName === "s2_error" && isConsoleWatch) {
          let parsed = {};
          try { parsed = JSON.parse(ev.data); } catch (_) { /* ignore */ }
          ensureWbConsolePanel();
          clearNode(wbConsoleTermHost);
          wbConsoleTermHost._consoleTermMeta = null;
          const info = classifyConsoleError(parsed);
          wbConsoleTermHost.appendChild(buildConsoleCalloutNode(info, { allowPolicyLink: true }));
          renderConsoleStatusBar(wbConsoleStatusBar, wbConsoleBuf, { idleText: info.title });
        }
        appendFrame(evName === "s2_error" ? "error" : evName, ev.data);
      });
    }

    es.addEventListener("done", (ev) => {
      appendFrame("done", ev.data || '{"reason":"complete"}');
      stopSse(`Stream completed (${url})`);
    });

    es.onerror = () => {
      if (state.sseSource !== es) return;
      stopSse(`Stream closed (${url})`);
      if (isConsoleWatch && wbConsoleDiffs === 0) {
        const probeVt = consoleWatchInfo.vt;
        apiJson(buildConsoleReadUrl(probeVt)).catch((err) => {
          ensureWbConsolePanel();
          clearNode(wbConsoleTermHost);
          wbConsoleTermHost._consoleTermMeta = null;
          const info = classifyConsoleError(err);
          wbConsoleTermHost.appendChild(buildConsoleCalloutNode(info, { allowPolicyLink: true }));
          renderConsoleStatusBar(wbConsoleStatusBar, wbConsoleBuf, { idleText: info.title });
          $("watch-status").textContent = `${info.statusLabel} (${url})`;
        });
      }
    };
  }

  // ---------------------------- View 3: Connect ----------------------------

  function getConnectClients() {
    const origin = window.location.origin;
    const koi = state.koi;
    const koiConnected = Boolean(koi?.connected);
    const machineName = koi?.machine_name || state.thisCard?.id || state.thisRollup?.hostname || "this";
    const koiSuffix = String(koi?.suffix || "internal").replace(/^\.+/, "");
    const koiSpace = koiConnected ? formatKoiSpaceLabel(koi) : "Standalone (no local Koi daemon)";
    const koiHttpsBase = safeHttpUrl(koi?.s2_https_url)
      || (koiConnected ? `https://s2.${machineName}.${koiSuffix}` : "");
    const mcpHttpEndpoint = koiHttpsBase
      ? `${koiHttpsBase.replace(/\/+$/, "")}/mcp`
      : `${origin}/mcp`;

    const mcpJson = JSON.stringify({
      mcpServers: {
        s2: {
          command: "s2",
          args: ["mcp"]
        }
      }
    }, null, 2);

    return [
      {
        id: "koi-mcp",
        name: "Koi Mesh & HTTP MCP",
        transport: "HTTP MCP",
        summary: "Connect remote or browser-based MCP clients over Streamable HTTP JSON-RPC 2.0 (POST /mcp) using the same 2-tool surface (s2_discover, s2_exec) with Koi Mesh HTTPS identity when present.",
        facts: [
          ["Koi status", koiConnected
            ? `Connected · ${koiSpace}${koi.koi_version ? ` (Koi ${koi.koi_version})` : ""}`
            : "Standalone — start Koi on this machine to publish trusted Mesh HTTPS"],
          ["Trusted HTTPS", koiHttpsBase || `Standalone HTTP (${origin})`],
          ["HTTP MCP endpoint", mcpHttpEndpoint],
          ["Mesh posture", koiConnected
            ? `${(koi.verified_machines || []).length} verified · ${(koi.uninstrumented_machines || []).length} uninstrumented · ${(koi.local_routes || []).length} local routes`
            : `${state.lanPeers.length} ambient LAN peer(s) · honors --read-only`]
        ],
        snippetLabel: "Streamable HTTP MCP JSON-RPC curl test",
        snippet: [
          `# 1. Initialize MCP session`,
          `curl -s -X POST "${mcpHttpEndpoint}" \\`,
          `  -H "Content-Type: application/json" \\`,
          `  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"curl","version":"1.0"}}}'`,
          ``,
          `# 2. List tools (s2_discover, s2_exec)`,
          `curl -s -X POST "${mcpHttpEndpoint}" \\`,
          `  -H "Content-Type: application/json" \\`,
          `  -d '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'`,
          ``,
          `# 3. Run full-stack horizontal + vertical explain`,
          `curl -s -X POST "${mcpHttpEndpoint}" \\`,
          `  -H "Content-Type: application/json" \\`,
          `  -d '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"s2_exec","arguments":{"cmd":"explain s2"}}}'`
        ].join("\n")
      },
      {
        id: "antigravity",
        name: "Antigravity",
        transport: "MCP stdio",
        summary: "Attach S² as a local stdio MCP server so Antigravity inspects hardware, services, sockets, and LAN cards with only two tools (<250 tokens).",
        facts: [
          ["Transport", "Newline-delimited JSON-RPC 2.0 over stdio"],
          ["Tools exposed", "s2_discover (cold 0-I/O) & s2_exec"],
          ["Config file", "~/.gemini/antigravity/mcp_config.json"]
        ],
        snippetLabel: "mcp_config.json",
        snippet: mcpJson
      },
      {
        id: "claude-code",
        name: "Claude Code",
        transport: "MCP stdio",
        summary: "Register S² once via the Claude Code CLI so every session gets zero-quote system introspection and preview service planning.",
        facts: [
          ["Transport", "Local stdio MCP (`s2 mcp`)"],
          ["Context cost", "<250 tokens total schema"],
          ["Safety", "Preview blast radius receipts before mutations"]
        ],
        snippetLabel: "Shell command",
        snippet: "claude mcp add s2 -- s2 mcp"
      },
      {
        id: "claude-desktop",
        name: "Claude Desktop",
        transport: "MCP stdio",
        summary: "Add S² to Claude Desktop's MCP server map to query this workstation and any discovered LAN peer over natural conversation.",
        facts: [
          ["Windows path", "%APPDATA%\\Claude\\claude_desktop_config.json"],
          ["macOS path", "~/Library/Application Support/Claude/claude_desktop_config.json"],
          ["Tools exposed", "s2_discover, s2_exec"]
        ],
        snippetLabel: "claude_desktop_config.json",
        snippet: mcpJson
      },
      {
        id: "codex",
        name: "Codex",
        transport: "MCP stdio",
        summary: "Wire S² into OpenAI Codex's `config.toml` so autonomous terminal tasks inspect OS state natively without PowerShell or grep pipelines.",
        facts: [
          ["Config file", "~/.codex/config.toml"],
          ["Command", "s2 mcp"],
          ["Zero-daemon", "Stateless per-session stdio process"]
        ],
        snippetLabel: "config.toml",
        snippet: `[mcp_servers.s2]\ncommand = "s2"\nargs = ["mcp"]`
      },
      {
        id: "cursor",
        name: "Cursor",
        transport: "MCP stdio",
        summary: "Add S² to `.cursor/mcp.json` (workspace or global) to give Cursor agents deterministic hardware, service, and LAN visibility.",
        facts: [
          ["Config file", "~/.cursor/mcp.json or .cursor/mcp.json"],
          ["Tools exposed", "s2_discover, s2_exec"],
          ["Platforms", "Windows (Win32/DXGI/SCM) & Linux (/proc, /sys)"]
        ],
        snippetLabel: ".cursor/mcp.json",
        snippet: mcpJson
      },
      {
        id: "cli",
        name: "CLI / Shell",
        transport: "Direct binary",
        summary: "Use zero-quote Shell-Native LINQ identically across bash, zsh, fish, pwsh 7, Windows PowerShell, and cmd.exe.",
        facts: [
          ["Binary", "s2 (single static binary, zero daemon)"],
          ["Machine output", "--json or --compact (1-line NDJSON for watch)"],
          ["Cold discovery", "s2 describe · s2 ask \"gpu vram\""]
        ],
        snippetLabel: "Shell examples",
        snippet: [
          "s2 this",
          "s2 doctor",
          "s2 peer.inventory where dram_mb lt 8192",
          "s2 device.inventory where bus.bottlenecked",
          "s2 service/RpcSs plan stop",
          "s2 watch service.inventory where status=up --compact"
        ].join("\n")
      },
      {
        id: "http",
        name: "HTTP & SSE API",
        transport: "REST / SSE",
        summary: "Query this live S² daemon directly over HTTP/1.1 JSON or open reactive Server-Sent Events streams without polling loops.",
        facts: [
          ["Base URL", origin],
          ["Manifest", `GET ${origin}/ (Accept: application/json)`],
          ["Unified API", `GET ${origin}/api/v1/s2?c={cmd} · POST ${origin}/api/v1/s2`]
        ],
        snippetLabel: "curl examples",
        snippet: [
          `curl -s "${origin}/api/v1/s2?c=card"`,
          `curl -s "${origin}/api/v1/s2?c=peer.inventory%20where%20dram_mb%20lt%208192"`,
          `curl -s -X POST ${origin}/api/v1/s2 -H "Content-Type: application/json" -d '{"cmd":"device.inventory where bus.bottlenecked"}'`,
          `curl -N "${origin}/api/v1/s2?c=watch%20service.inventory%20every%201s%20changes_only"`
        ].join("\n")
      },
      {
        id: "rust",
        name: "Rust Crate",
        transport: "Library",
        summary: "Embed S² adapters and S2Engine directly in Rust applications (TUIs, local AI runners, build orchestrators) with zero subprocess forks.",
        facts: [
          ["Core safety", "#![forbid(unsafe_code)] across spec, engine, web, cli"],
          ["Crates", "s2-spec, s2-engine, s2-adapter-windows, s2-adapter-linux"],
          ["Query AST", "linqr-wire WireQuery"]
        ],
        snippetLabel: "Cargo.toml",
        snippet: `[dependencies]\ns2-spec = { git = "https://github.com/sylin-org/s2" }\ns2-engine = { git = "https://github.com/sylin-org/s2" }`
      }
    ];
  }

  function renderConnectView() {
    const clients = getConnectClients();
    const rail = $("connect-rail-list");
    const pane = $("connect-pane-in");
    clearNode(rail);
    clearNode(pane);

    for (const c of clients) {
      const active = state.selectedClient === c.id;
      rail.appendChild(el("button", {
        class: `rail-entry no-dot${active ? " active" : ""}`,
        type: "button",
        "aria-current": active ? "true" : undefined,
        on: {
          click: () => {
            state.selectedClient = c.id;
            renderConnectView();
          }
        }
      },
        el("span", { class: "rail-entry-text" },
          el("span", { class: "rail-entry-name" },
            el("span", { text: c.name }),
            el("span", { class: "tag", text: c.transport })
          )
        )
      ));
    }

    const chosen = clients.find((c) => c.id === state.selectedClient) || clients[0];

    pane.appendChild(el("div", { class: "connect-hero" },
      el("div", null,
        el("h2", { text: chosen.name }),
        el("p", { class: "connect-desc", text: chosen.summary })
      ),
      el("span", { class: "badge", text: chosen.transport })
    ));

    const facts = el("div", { class: "connect-facts" });
    for (const [k, v] of chosen.facts) {
      facts.appendChild(el("div", { class: "connect-fact" },
        el("span", { class: "connect-fact-k", text: k }),
        el("span", { class: "connect-fact-v", text: v })
      ));
    }
    pane.appendChild(facts);

    pane.appendChild(el("div", { class: "snippet-card" },
      el("div", { class: "snippet-head" },
        el("span", { class: "kicker", text: chosen.snippetLabel }),
        el("button", {
          class: "primary-button sm",
          type: "button",
          text: "Copy",
          on: { click: () => copyText(chosen.snippet, `Copied ${chosen.name} snippet`) }
        })
      ),
      el("pre", { class: "code-block", text: chosen.snippet })
    ));

    pane.appendChild(el("div", { class: "snippet-card" },
      el("div", { class: "snippet-head" },
        el("span", { class: "kicker", text: "25-token agent seed prompt" }),
        el("button", {
          class: "ghost-button sm",
          type: "button",
          text: "Copy prompt",
          on: { click: () => copyText(SEED_PROMPT, "Copied 25-token agent seed prompt") }
        })
      ),
      el("pre", { class: "code-block", text: SEED_PROMPT })
    ));

    // Calm 4-card live health strip
    const mode = state.readOnlyClamp
      ? "Read-only (forced)"
      : (state.locked ? "Locked (ro)" : "Live (rw)");
    const adapter = state.manifest?.adapter || state.overview?.adapter || "—";
    const elev = state.manifest?.elevation || state.overview?.elevation || "—";
    const peers = state.lanPeers.length;
    const anoms = Number(state.thisDoctor?.anomaly_count ?? 0);

    pane.appendChild(el("div", { class: "health-strip" },
      el("div", { class: "health-card" },
        el("div", { class: "kicker", text: "Adapter" }),
        el("div", { class: "health-card-val", text: adapter, title: adapter }),
        el("div", { class: "health-card-sub", text: state.manifest?.os_family || "native" })
      ),
      el("div", { class: "health-card" },
        el("div", { class: "kicker", text: "Daemon" }),
        el("div", { class: "health-card-val", text: state.offline ? "Offline" : `v${state.manifest?.version || "0.1"}` }),
        el("div", { class: "health-card-sub", text: window.location.host })
      ),
      el("div", { class: "health-card" },
        el("div", { class: "kicker", text: "Fleet mDNS" }),
        el("div", { class: "health-card-val", text: `${peers} ${peers === 1 ? "peer" : "peers"}` }),
        el("div", { class: "health-card-sub", text: "_s2._tcp.local." })
      ),
      el("div", { class: "health-card" },
        el("div", { class: "kicker", text: "Posture" }),
        el("div", { class: "health-card-val", text: `${mode} · ${elev}` }),
        el("div", { class: "health-card-sub", text: anoms === 0 ? "0 anomalies" : `${anoms} anomalies` })
      )
    ));
  }

  // ---------------------------- View 4: Settings ---------------------------

  function renderDaemonSettings() {
    const container = $("settings-daemon-rows");
    const railState = $("rail-daemon-state");
    clearNode(container);

    const m = state.manifest;
    if (!m) {
      container.appendChild(el("p", { class: "muted-note", text: "Daemon manifest unavailable." }));
      if (railState) railState.textContent = "Unavailable";
      return;
    }

    const modeText = state.readOnlyClamp
      ? "Read-only (forced)"
      : (state.locked ? "Locked (ro)" : "Live (rw)");
    const modeShort = state.readOnlyClamp
      ? "Read-only (forced)"
      : (state.locked ? "Locked" : "Live (rw)");
    const modeDetail = state.readOnlyClamp
      ? "Started with --read-only clamp; mutations cannot be enabled at runtime (previews remain available)."
      : (state.locked
        ? "Runtime safety lock is engaged; live mutations return 403 locked until unlocked from localhost (previews remain available)."
        : "Live mutations permitted when authorized by 4-ring policy and caller elevation.");
    if (railState) {
      const summary = `${modeShort} · ${m.adapter || "adapter"}`;
      railState.textContent = summary;
      railState.title = summary;
    }

    const rows = [
      ["Mode", modeText, modeDetail],
      ["Adapter", m.adapter || "—", `OS family: ${m.os_family || "—"}`],
      ["Elevation", m.elevation || "—", `Caller user: ${m.caller_user || "—"}`],
      ["Capabilities", (m.capabilities || []).join(", ") || "None advertised", "Native probes active in this binary."],
      ["Fleet discovery", "_s2._tcp.local.", `${state.lanPeers.length} peer card(s) currently visible on LAN.`]
    ];

    for (const [label, val, detail] of rows) {
      container.appendChild(el("div", { class: "settings-row" },
        el("span", { class: "settings-label", text: label }),
        el("span", { class: "settings-state" },
          el("b", { text: val }),
          el("small", { class: "settings-detail", text: detail })
        ),
        el("span", { class: "settings-acts" })
      ));
    }

    renderCodecSettings();
  }

  async function loadCodecInfo() {
    if (state.codecLoading) return;
    state.codecLoading = true;
    renderCodecSettings();
    try {
      const data = await apiJson("/api/v1/codec");
      if (data && typeof data === "object") {
        state.codecInfo = data;
        state.codecError = null;
      }
    } catch (e) {
      state.codecError = e?.error || "Hot codec telemetry unavailable";
    } finally {
      state.codecLoading = false;
      renderCodecSettings();
    }
  }

  const HW_ENCODER_RE = /-(amf|nvenc|vaapi|qsv|hw-h264)(?:$|[^a-z0-9])/i;

  function isHardwareEncoderName(name) {
    return HW_ENCODER_RE.test(String(name || ""));
  }

  function buildHwBadgeEl(titleText = "Hardware GPU-accelerated H.264 encoder") {
    return el("span", {
      class: "hw-gpu-pill",
      title: titleText,
      text: "HW"
    });
  }

  function renderCodecLadderChildren(host, codecs) {
    clearNode(host);
    if (!Array.isArray(codecs) || codecs.length === 0) {
      host.textContent = "None detected";
      return;
    }
    codecs.forEach((codec, idx) => {
      if (idx > 0) {
        host.appendChild(document.createTextNode(" → "));
      }
      if (isHardwareEncoderName(codec)) {
        host.appendChild(el("span", { class: "codec-item-hw" },
          buildHwBadgeEl(),
          document.createTextNode(` · ${codec}`)
        ));
      } else {
        host.appendChild(document.createTextNode(codec));
      }
    });
  }

  function formatCodecHitRate(stats) {
    const hits = Number(stats?.hits ?? 0);
    const misses = Number(stats?.misses ?? 0);
    const total = hits + misses;
    if (total === 0) return "0.0% (cold)";
    const raw = stats?.hit_rate;
    if (raw !== undefined && raw !== null && Number.isFinite(Number(raw))) {
      const n = Number(raw);
      const pct = n > 1 ? n : n * 100;
      return `${pct.toFixed(1)}% hit rate`;
    }
    return `${((hits / total) * 100).toFixed(1)}% hit rate`;
  }

  function renderCodecSettings() {
    const host = $("settings-daemon-codec");
    if (!host) return;
    clearNode(host);

    const refreshBtn = el("button", {
      class: "ghost-button sm",
      type: "button",
      disabled: state.codecLoading,
      text: state.codecLoading ? "Refreshing…" : "Refresh",
      on: { click: () => loadCodecInfo() }
    });

    host.appendChild(el("div", { class: "codec-panel-head" },
      el("div", { class: "codec-panel-title" },
        el("h3", { text: "Hot Query Codec" }),
        el("span", { class: "codec-panel-sub", text: "linqr-codec · GET /api/v1/codec" })
      ),
      refreshBtn
    ));

    const info = state.codecInfo;
    if (!info) {
      host.appendChild(el("p", {
        class: "muted-note",
        text: state.codecLoading
          ? "Loading hot query codec telemetry…"
          : "Hot query codec telemetry unavailable on this daemon."
      }));
      return;
    }

    const descriptor = info.descriptor || {};
    const stats = info.stats || {};
    const entitiesList = Array.isArray(descriptor.entities) ? descriptor.entities : [];
    const clausesList = Array.isArray(descriptor.clauses) ? descriptor.clauses : [];
    const entityCount = Number(stats.entities ?? entitiesList.length);
    const clauseCount = Number(stats.clauses ?? clausesList.length);

    const entityNames = entitiesList
      .map((item) => (typeof item === "string" ? item : (item?.name || item?.id || "")))
      .filter(Boolean);
    const entitySummary = entityNames.length > 0
      ? `Entities: ${entityNames.slice(0, 8).join(", ")}${entityNames.length > 8 ? ` (+${entityNames.length - 8} more)` : ""}`
      : "Compiled schema descriptors ready for binary encoding.";

    const entries = Number(stats.entries ?? 0);
    const capacity = Number(stats.capacity ?? 0);
    const hits = Number(stats.hits ?? 0);
    const misses = Number(stats.misses ?? 0);
    const cacheMain = capacity > 0
      ? `${entries} / ${capacity} entries · ${formatCodecHitRate(stats)}`
      : `${entries} entries · ${formatCodecHitRate(stats)}`;
    const cacheDetail = `${hits} hits · ${misses} misses`;

    const encoders = Array.isArray(info.display_encoders)
      ? info.display_encoders.map((e) => String(e)).filter(Boolean)
      : [];
    const encoderLadder = encoders.length > 0 ? encoders.join(" → ") : "None detected";

    const mediaCodecs = Array.isArray(info.media_codecs)
      ? info.media_codecs.map((c) => String(c)).filter(Boolean)
      : [];
    const mediaLadderEl = el("b", { class: "codec-ladder" });
    renderCodecLadderChildren(mediaLadderEl, mediaCodecs);

    const taps = info.active_taps && typeof info.active_taps === "object" ? info.active_taps : null;
    const audioTaps = Number(taps?.audio_taps ?? 0);
    const displayCaptures = Number(taps?.display_captures ?? 0);
    const mediaPipelines = Number(taps?.media_pipelines ?? 0);
    const totalSubscribers = Number(taps?.total_subscribers ?? 0);
    const activeTapCount = audioTaps + displayCaptures + mediaPipelines;
    const hasActiveTaps = activeTapCount > 0 || totalSubscribers > 0;
    const tapsMain = hasActiveTaps
      ? `${activeTapCount} active ${activeTapCount === 1 ? "tap" : "taps"}${totalSubscribers > 0 ? ` · ${totalSubscribers} ${totalSubscribers === 1 ? "subscriber" : "subscribers"}` : ""}`
      : "0 active · 0% idle";
    const tapsDetail = taps
      ? `${audioTaps} audio · ${displayCaptures} display · ${mediaPipelines} media · ${totalSubscribers} ${totalSubscribers === 1 ? "subscriber" : "subscribers"}`
      : "No active capture taps — zero background polling when idle.";

    host.appendChild(el("div", { class: "settings-row" },
      el("span", { class: "settings-label", text: "Schema registry" }),
      el("span", { class: "settings-state" },
        el("b", { text: `${entityCount} ${entityCount === 1 ? "entity" : "entities"} · ${clauseCount} ${clauseCount === 1 ? "clause" : "clauses"}` }),
        el("small", { class: "settings-detail", text: entitySummary })
      ),
      el("span", { class: "settings-acts" })
    ));

    host.appendChild(el("div", { class: "settings-row" },
      el("span", { class: "settings-label", text: "Plan cache" }),
      el("span", { class: "settings-state" },
        el("b", { text: cacheMain }),
        el("small", { class: "settings-detail", text: cacheDetail })
      ),
      el("span", { class: "settings-acts" })
    ));

    host.appendChild(el("div", { class: "settings-row" },
      el("span", { class: "settings-label", text: "Display encoders" }),
      el("span", { class: "settings-state" },
        el("b", { class: "codec-ladder", text: encoderLadder }),
        el("small", {
          class: "settings-detail",
          text: "Compression ladder: auto (lossless) · lossy (JPEG) · lossless (PNG) · none (raw)"
        })
      ),
      el("span", { class: "settings-acts" })
    ));

    host.appendChild(el("div", { class: "settings-row" },
      el("span", { class: "settings-label", text: "Media pipelines" }),
      el("span", { class: "settings-state" },
        mediaLadderEl,
        el("small", {
          class: "settings-detail",
          text: mediaCodecs.length > 0
            ? `${mediaCodecs.length} ${mediaCodecs.length === 1 ? "codec" : "codecs"} · live fMP4 H.264/AAC muxing & audio pipelines`
            : "No live media pipelines reported by this daemon."
        })
      ),
      el("span", { class: "settings-acts" })
    ));

    host.appendChild(el("div", { class: "settings-row" },
      el("span", { class: "settings-label", text: "Active taps" }),
      el("span", { class: "settings-state" },
        el("b", { class: hasActiveTaps ? "codec-taps-live" : undefined, text: tapsMain }),
        el("small", { class: "settings-detail", text: tapsDetail })
      ),
      el("span", { class: "settings-acts" })
    ));

    const protoPath = "/api/v1/proto/system.process.inventory";
    const protoFullUrl = buildLiveFullUrl(protoPath);
    const examples = [
      {
        code: "s2 process.inventory take 5 as protobuf",
        copyVal: "s2 process.inventory take 5 as protobuf",
        toast: "Copied Protobuf CLI example",
        btnLabel: "Copy"
      },
      {
        code: "s2 service.inventory where status=up as cbor",
        copyVal: "s2 service.inventory where status=up as cbor",
        toast: "Copied CBOR CLI example",
        btnLabel: "Copy"
      },
      {
        code: "s2 watch '.\\clip.mkv' as mp4",
        copyVal: "s2 watch '.\\clip.mkv' as mp4",
        toast: "Copied local media file CLI example",
        btnLabel: "Copy"
      },
      {
        code: "s2 watch display.capture width=1280 hw=auto bitrate=4M + playback.samples as mp4 --out clip.mp4",
        copyVal: "s2 watch display.capture width=1280 hw=auto bitrate=4M + playback.samples as mp4 --out clip.mp4",
        toast: "Copied MP4 live capture CLI example",
        btnLabel: "Copy"
      },
      {
        code: protoPath,
        copyVal: protoFullUrl,
        toast: "Copied Proto3 schema URL",
        btnLabel: "Copy URL",
        openHref: protoPath
      }
    ];

    const exampleRows = el("div", { class: "codec-examples" },
      examples.map((ex) => {
        const acts = el("span", { class: "codec-example-acts" });
        if (ex.openHref) {
          acts.appendChild(el("a", {
            class: "codec-example-link",
            href: ex.openHref,
            target: "_blank",
            rel: "noopener noreferrer",
            title: "Open raw .proto3 schema",
            text: ".proto3"
          }));
        }
        acts.appendChild(el("button", {
          class: "ghost-button sm",
          type: "button",
          text: ex.btnLabel,
          on: { click: () => copyText(ex.copyVal, ex.toast) }
        }));
        return el("div", { class: "codec-example-row" },
          el("code", { class: "codec-example-code", title: ex.code, text: ex.code }),
          acts
        );
      })
    );

    host.appendChild(el("div", { class: "settings-row" },
      el("span", { class: "settings-label", text: "Binary wire examples" }),
      el("span", { class: "settings-state" }, exampleRows),
      el("span", { class: "settings-acts" })
    ));
  }

  // ---------------------------- Settings → Policy (Ghostlight-style) -------

  const POLICY_POSTURES = [
    {
      id: "local_only",
      label: "Local only",
      desc: "Loopback only; mesh and LAN callers blocked."
    },
    {
      id: "trusted_mesh",
      label: "Trusted mesh",
      desc: "Mesh read & stream; writes and admin ops stay local."
    },
    {
      id: "trusted_mesh_ops",
      label: "Trusted Mesh Ops",
      desc: "Mesh read, stream, write & admin ops; strict Local privacy rings kept."
    },
    {
      id: "open_lan_read",
      label: "Open LAN (read)",
      desc: "Any subnet peer may read non-private domains."
    }
  ];

  const POLICY_RINGS = ["off", "local", "mesh", "lan"];
  const POLICY_VERBS = [
    { id: "read", label: "Read" },
    { id: "stream", label: "Stream" },
    { id: "write", label: "Write" },
    { id: "run", label: "Run" }
  ];

  const POLICY_NAMESPACES = [
    {
      ns: "system.audio.playback.spectrum",
      desc: "Playback audio visualizer stream",
      verbs: ["stream"]
    },
    {
      ns: "system.audio.recording",
      desc: "Microphones & recording taps",
      verbs: ["read", "stream", "write"]
    },
    {
      ns: "system.display.capture",
      desc: "Screen capture & live preview (syncs display.preview)",
      verbs: ["read", "stream"],
      alsoSync: ["system.display.preview"]
    },
    {
      ns: "system.clipboard",
      desc: "Clipboard contents & MIME",
      verbs: ["read", "stream", "write", "run"]
    },
    {
      ns: "system.audio",
      desc: "Master volume, mute & device switching",
      verbs: ["read", "write"]
    },
    {
      ns: "system.appearance",
      desc: "Theme, wallpaper & colors",
      verbs: ["read", "write"]
    },
    {
      ns: "system.clock",
      desc: "Time, timezone & NTP sync",
      verbs: ["read", "run"]
    },
    {
      ns: "system.power.reboot",
      desc: "Host reboot action",
      verbs: ["run"]
    }
  ];

  function postureDisplayLabel(posture) {
    const hit = POLICY_POSTURES.find((p) => p.id === String(posture || "").toLowerCase());
    return hit ? hit.label : "Trusted mesh";
  }

  function syncSafetyLockState() {
    const ps = state.policyState;
    const m = state.manifest;
    const clamp = Boolean(ps?.read_only_clamp || m?.read_only_clamp);
    const locked = ps && typeof ps.locked === "boolean"
      ? ps.locked
      : (m && typeof m.locked === "boolean" ? m.locked : clamp);
    state.readOnlyClamp = clamp;
    state.locked = clamp || locked;
    state.readOnly = Boolean(
      ps && typeof ps.effective_read_only === "boolean"
        ? ps.effective_read_only
        : (state.readOnlyClamp || state.locked || m?.mode === "ro")
    );
    if (state.manifest && typeof state.manifest === "object") {
      state.manifest.read_only_clamp = state.readOnlyClamp;
      state.manifest.locked = state.locked;
      state.manifest.effective_read_only = state.readOnly;
      state.manifest.mode = state.readOnly ? "ro" : "rw";
    }
  }

  function applyPolicyResponse(data) {
    if (!data || typeof data !== "object") return;
    if (data.policy && typeof data.policy === "object") {
      const readOnlyClamp = Boolean(data.read_only_clamp);
      const locked = typeof data.locked === "boolean" ? data.locked : readOnlyClamp;
      const effectiveReadOnly = typeof data.effective_read_only === "boolean"
        ? data.effective_read_only
        : (readOnlyClamp || locked);
      state.policyState = {
        policy: data.policy,
        effective_ceilings: data.effective_ceilings,
        read_only_clamp: readOnlyClamp,
        locked,
        effective_read_only: effectiveReadOnly,
        caller_ring: String(data.caller_ring || "local"),
        runtime_only: Boolean(data.runtime_only),
        policy_path: String(data.policy_path || "")
      };
    } else if (data.posture) {
      state.policyState = {
        ...(state.policyState || {
          read_only_clamp: Boolean(state.manifest?.read_only_clamp),
          locked: Boolean(state.manifest?.locked ?? state.manifest?.read_only_clamp),
          effective_read_only: Boolean(state.manifest?.effective_read_only ?? (state.manifest?.mode === "ro")),
          caller_ring: "local",
          policy_path: "~/.s2/policy.json"
        }),
        effective_ceilings: null,
        policy: data
      };
    }
    syncSafetyLockState();
  }

  async function toggleSafetyLock() {
    if (state.readOnlyClamp || state.lockBusy) return;
    const remoteCaller = Boolean(
      state.policyState?.caller_ring && state.policyState.caller_ring !== "local"
    );
    if (remoteCaller) {
      showToast("Safety lock can only be toggled from localhost", true);
      return;
    }

    const nextLocked = !state.locked;
    state.lockBusy = true;
    updateLampAndRibbon();
    try {
      const resp = await apiJson("/api/v1/policy", {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ locked: nextLocked })
      });
      applyPolicyResponse(resp);
      state.policyError = null;
      showToast(
        state.locked
          ? "Safety lock engaged — live mutations paused (previews still allowed)"
          : "Safety lock released — live read-write mode active"
      );
      updateLampAndRibbon();
      renderCardsPane();
      renderDaemonSettings();
      renderSettingsPolicy();
      renderConnectView();
      renderAboutFacts();
    } catch (e) {
      showToast(e?.error || "Failed to toggle runtime safety lock", true);
    } finally {
      state.lockBusy = false;
      updateLampAndRibbon();
    }
  }

  function displayedCeiling(response, namespace, verb) {
    return response?.effective_ceilings?.[namespace]?.[verb] ?? "off";
  }

  function hasExplicitOverride(policy, namespace, verb) {
    const key = String(namespace || "").trim().toLowerCase();
    const overrides = policy?.overrides || {};
    for (const [rawPrefix, rule] of Object.entries(overrides)) {
      if (String(rawPrefix).trim().toLowerCase() === key && rule?.[verb]) {
        return true;
      }
    }
    return false;
  }

  async function loadPolicyState() {
    try {
      const resp = await apiJson("/api/v1/policy");
      applyPolicyResponse(resp);
      state.policyError = null;
    } catch (e) {
      state.policyError = e?.error || "Unable to load capability policy";
    }
    renderSettingsPolicy();
  }

  async function updatePolicy(payload, toastMessage, extraPayloads = []) {
    if (state.policyBusy) return;
    state.policyBusy = true;
    renderSettingsPolicy();
    try {
      let resp = await apiJson("/api/v1/policy", {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload)
      });
      for (const extra of extraPayloads) {
        resp = await apiJson("/api/v1/policy", {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(extra)
        });
      }
      applyPolicyResponse(resp);
      state.policyError = null;
      showToast(toastMessage);
      if (liveState.mounted) {
        updateLiveScreenFoot();
      }

      // Invalidate local Controls & Operations so exposure badges and lock state stay in sync
      state.thisControls = null;
      state.thisOperations = null;
      if (state.selectedMachine === "this" && state.activeSublens === "controls") {
        loadControlsData("this", true);
      } else if (state.selectedMachine === "this" && state.activeSublens === "operations") {
        loadOperationsData("this", true);
      }
      s2Get("this").then((rollup) => {
        state.thisRollup = rollup;
        renderAboutFacts();
      }).catch(() => { /* ignore background refresh failure */ });
    } catch (e) {
      showToast(e?.error || "Failed to update capability policy", true);
      await loadPolicyState();
    } finally {
      state.policyBusy = false;
      renderSettingsPolicy();
    }
  }

  function renderSettingsPolicy() {
    const container = $("settings-policy-body");
    const railState = $("settings-policy-state");

    const ps = state.policyState;
    const policy = ps?.policy || null;
    const readOnlyClamp = Boolean(ps?.read_only_clamp);
    const runtimeLocked = Boolean(state.locked && !readOnlyClamp);

    if (railState) {
      if (policy) {
        const label = postureDisplayLabel(policy.posture);
        const summary = readOnlyClamp
          ? `${label} · ro clamp`
          : (runtimeLocked ? `${label} · locked` : label);
        railState.textContent = summary;
        railState.title = summary;
      } else if (state.policyError) {
        railState.textContent = "Unavailable";
      }
    }

    if (!container) return;
    clearNode(container);

    if (!policy) {
      if (state.policyError) {
        container.appendChild(el("div", { class: "error-strip", text: state.policyError }));
      } else {
        container.appendChild(el("p", { class: "muted-note", text: "Loading capability policy…" }));
      }
      return;
    }

    const stack = el("div", { class: "policy-stack" });

    // 1. Read-only clamp or runtime safety lock notice
    if (readOnlyClamp) {
      stack.appendChild(el("div", { class: "policy-notice", role: "status" },
        buildMetaIcon("info", { compact: true, title: "Read-only clamp active" }),
        el("span", null,
          "Running with ",
          el("code", { class: "inline-code", text: "--read-only" }),
          " — HTTP ",
          el("code", { class: "inline-code", text: "write" }),
          " and ",
          el("code", { class: "inline-code", text: "run" }),
          " ceilings are clamped to ",
          el("code", { class: "inline-code", text: "off" }),
          " while ",
          el("code", { class: "inline-code", text: "plan" }),
          " previews remain available."
        )
      ));
    } else if (runtimeLocked) {
      stack.appendChild(el("div", { class: "policy-notice", role: "status" },
        buildMetaIcon("info", { compact: true, title: "Runtime safety lock active" }),
        el("span", null,
          "Runtime safety lock is engaged — live ",
          el("code", { class: "inline-code", text: "write" }),
          " and ",
          el("code", { class: "inline-code", text: "run" }),
          " mutations return ",
          el("code", { class: "inline-code", text: "403 locked" }),
          " while ",
          el("code", { class: "inline-code", text: "plan" }),
          " previews remain available. Click the top-bar ",
          el("code", { class: "inline-code", text: "Locked (ro)" }),
          " chip from localhost to unlock."
        )
      ));
    }

    // 2. Posture segmented row
    const currentPosture = String(policy.posture || "trusted_mesh").toLowerCase();
    const activePostureDef = POLICY_POSTURES.find((p) => p.id === currentPosture);
    const postureRow = el("div", { class: "settings-row" },
      el("span", { class: "settings-label", text: "Posture" }),
      el("span", { class: "settings-choices", role: "group", "aria-label": "Capability policy posture" },
        POLICY_POSTURES.map((p) => {
          const chosen = p.id === currentPosture;
          return el("button", {
            class: `choice${chosen ? " chosen" : ""}`,
            type: "button",
            disabled: state.policyBusy,
            title: p.desc || p.label,
            "aria-pressed": String(chosen),
            text: p.label,
            on: {
              click: () => {
                if (chosen) return;
                updatePolicy({ posture: p.id }, `Policy posture set to ${p.label}`);
              }
            }
          });
        })
      ),
      el("span", { class: "settings-acts" })
    );
    stack.appendChild(postureRow);
    if (activePostureDef?.desc) {
      stack.appendChild(el("div", { class: "policy-posture-desc", text: activePostureDef.desc }));
    }

    // 3. Trust ring legend
    stack.appendChild(el("div", { class: "policy-legend", "aria-label": "Trust ring legend" },
      el("span", { class: "policy-legend-item" }, el("strong", { text: "off" }), " (disabled)"),
      el("span", { class: "policy-legend-item" }, el("strong", { text: "local" }), " (localhost)"),
      el("span", { class: "policy-legend-item" }, el("strong", { text: "mesh" }), " (verified Koi peers; collapses to local without Koi)"),
      el("span", { class: "policy-legend-item" }, el("strong", { text: "lan" }), " (any subnet peer / IoT)")
    ));

    // 4. Per-namespace overrides table
    const tbody = el("tbody");
    for (const item of POLICY_NAMESPACES) {
      const tr = el("tr", null,
        el("td", null,
          el("div", { class: "policy-ns", text: item.ns }),
          el("div", { class: "policy-ns-desc", text: item.desc })
        )
      );

      for (const verb of POLICY_VERBS) {
        const td = el("td");
        if (!item.verbs.includes(verb.id)) {
          td.appendChild(el("span", { class: "policy-na", "aria-label": "Not applicable", text: "—" }));
          tr.appendChild(td);
          continue;
        }

        const effective = displayedCeiling(ps, item.ns, verb.id);
        const clamped = readOnlyClamp && (verb.id === "write" || verb.id === "run");
        const overridden = hasExplicitOverride(policy, item.ns, verb.id);

        const sel = el("select", {
          class: `policy-select${overridden ? " is-override" : ""}`,
          disabled: clamped || state.policyBusy,
          dataset: { ring: effective },
          title: clamped
            ? `Clamped to off by --read-only`
            : `${item.ns} · ${verb.id}: ${effective}${overridden ? " (explicit override)" : " (posture default)"}`,
          "aria-label": `${item.ns} ${verb.label} trust ring`,
          on: {
            change: (ev) => {
              const nextVal = ev.target.value;
              const extras = Array.isArray(item.alsoSync)
                ? item.alsoSync.map((syncNs) => ({ namespace: syncNs, [verb.id]: nextVal }))
                : [];
              updatePolicy(
                { namespace: item.ns, [verb.id]: nextVal },
                `Policy updated: ${item.ns} ${verb.id} → ${nextVal}`,
                extras
              );
            }
          }
        },
          POLICY_RINGS.map((ring) => el("option", {
            value: ring,
            selected: ring === effective ? true : undefined,
            text: ring
          }))
        );

        td.appendChild(sel);
        tr.appendChild(td);
      }

      tbody.appendChild(tr);
    }

    const table = el("table", { class: "policy-table" },
      el("caption", { class: "sr-only", text: "Per-namespace capability policy overrides" }),
      el("thead", null,
        el("tr", null,
          el("th", { scope: "col", text: "Namespace" }),
          POLICY_VERBS.map((v) => el("th", { scope: "col", text: v.label }))
        )
      ),
      tbody
    );

    stack.appendChild(el("div", { class: "policy-table-wrap" }, table));

    // 5. Footer with policy file path & caller ring
    stack.appendChild(el("div", { class: "policy-foot" },
      ps.runtime_only
        ? el("span", { text: "Policy edits last only for this server process." })
        : el("span", null, "Policy file: ", el("code", { text: ps.policy_path || "Private" })),
      el("span", null, "Caller ring: ", el("code", { text: ps.caller_ring || "local" }))
    ));

    container.appendChild(stack);
  }

  // ---------------------------- View 5: About & Holo Card ------------------

  function renderAboutFacts() {
    const m = state.manifest;
    const ver = m?.version || "0.1.0";
    $("about-card-ver").textContent = majorMinor(ver);
    $("about-version").textContent = `v${ver}`;
    $("about-host").textContent = state.thisRollup
      ? `${state.thisRollup.hostname} (${state.thisRollup.os_version}, ${state.thisRollup.arch})`
      : (state.thisCard?.id || "—");
    $("about-adapter").textContent = m?.adapter || state.overview?.adapter || "—";
    const aboutModeLabel = state.readOnlyClamp
      ? "read-only (forced)"
      : (state.locked ? "locked (ro)" : "live (rw)");
    $("about-mode").textContent = m
      ? `${aboutModeLabel} · ${m.elevation || "standard"}`
      : "—";
    $("about-fleet").textContent = `${state.lanPeers.length} peer(s) on _s2._tcp.local.`;
    $("about-caps").textContent = (m?.capabilities || state.thisRollup?.capabilities || []).join(", ") || "—";
  }

  function armHoloCard() {
    const card = $("about-card");
    if (!card) return;
    card.addEventListener("pointermove", (event) => {
      const box = card.getBoundingClientRect();
      const x = ((event.clientX - box.left) / box.width) * 100;
      const y = ((event.clientY - box.top) / box.height) * 100;
      card.style.setProperty("--mx", `${x.toFixed(1)}%`);
      card.style.setProperty("--my", `${y.toFixed(1)}%`);
      card.style.setProperty("--gx", `${((50 - x) / 6).toFixed(1)}px`);
      card.style.setProperty("--gy", `${((50 - y) / 6).toFixed(1)}px`);
      card.style.setProperty("--holo", "1");
    });
    card.addEventListener("pointerleave", () => {
      card.style.setProperty("--holo", "0");
    });
  }

  // ---------------------------- Ask View (0-I/O Intent Resolver) -----------

  let askDebounce = null;

  function openAskView() {
    navigate("ask");
    const input = $("ask-query");
    if (input) {
      input.focus();
      input.select();
    }
  }

  async function runAskSearch(query) {
    const container = $("ask-results");
    if (!container) return;
    clearNode(container);
    const trimmed = String(query || "").trim();
    if (!trimmed) {
      container.appendChild(el("p", {
        class: "muted-note",
        text: "Type a goal above—or pick a starter question—to resolve exact S² CLI, HTTP, and Workbench invocations."
      }));
      return;
    }

    try {
      const resp = await s2Get(`ask ${trimmed}`);
      const matches = Array.isArray(resp?.matches) ? resp.matches : [];
      if (!matches.length) {
        container.appendChild(el("p", {
          class: "muted-note",
          text: `No direct matches.${resp?.tip ? ` ${resp.tip}` : ""}`
        }));
        return;
      }

      matches.forEach((m, idx) => {
        const cleanCmd = stripS2Prefix(m.cli || "");
        const acts = [
          el("button", {
            class: "ghost-button sm",
            type: "button",
            text: "Copy CLI",
            on: { click: () => copyText(m.cli || `s2 ${cleanCmd}`, "Copied CLI command") }
          })
        ];
        if (m.domain) {
          acts.push(el("button", {
            class: "ghost-button sm",
            type: "button",
            text: "Schema",
            on: {
              click: () => {
                navigate("workbench");
                setWorkbenchMode("schema");
                loadDomainSchema(m.domain, true);
              }
            }
          }));
        }
        acts.push(el("button", {
          class: idx === 0 ? "primary-button sm" : "ghost-button sm",
          type: "button",
          text: "Open in Workbench",
          on: { click: () => openWorkbenchAndRun(cleanCmd) }
        }));

        container.appendChild(el("div", { class: "ask-match" },
          el("div", { class: "ask-match-main" },
            el("div", { class: "ask-match-intent" },
              el("span", { text: m.intent || cleanCmd }),
              m.domain ? el("span", { class: "signal-inline action", text: m.domain }) : null,
              m.auth_status
                ? buildCellSignal(
                    m.auth_status === "ok" ? "ready" : m.auth_status,
                    m.auth_status === "ok" ? "ok" : "warn",
                    m.auth_status === "ok" ? "ok" : "warn"
                  )
                : null
            ),
            el("div", { class: "ask-match-cmd", text: m.cli || "" }),
            m.web ? el("div", { class: "ask-match-web", text: m.web }) : null
          ),
          el("div", { class: "ask-match-acts" }, acts)
        ));
      });
    } catch (e) {
      container.appendChild(el("div", {
        class: "error-strip",
        text: e?.error || "Ask lookup failed"
      }));
    }
  }

  function wireAskView() {
    const form = $("ask-form");
    const input = $("ask-query");

    form?.addEventListener("submit", (ev) => {
      ev.preventDefault();
      if (askDebounce) clearTimeout(askDebounce);
      runAskSearch(input?.value || "");
    });

    input?.addEventListener("input", () => {
      if (askDebounce) clearTimeout(askDebounce);
      askDebounce = setTimeout(() => runAskSearch(input.value), 160);
    });

    for (const chip of document.querySelectorAll("#ask-chips [data-ask]")) {
      chip.addEventListener("click", () => {
        const q = chip.dataset.ask || "";
        if (input) {
          input.value = q;
          input.focus();
        }
        runAskSearch(q);
      });
    }
  }

  // ---------------------------- View 2: Live Multi-Stream Showcase ---------

  const LIVE_METRIC_DEFS = [
    { id: "cpu.total", label: "CPU", color: "#fb923c", rgb: "251, 146, 60" },
    { id: "memory.dram", label: "DRAM", color: "#4ade80", rgb: "74, 222, 128" },
    { id: "gpu.vram", label: "GPU / VRAM", color: "#38bdf8", rgb: "56, 189, 248" },
    { id: "memory.commit", label: "Commit", color: "#fbbf24", rgb: "251, 191, 36" }
  ];

  const LIVE_METRIC_CADENCES = [
    { value: "250ms", ms: 250 },
    { value: "500ms", ms: 500 },
    { value: "1s", ms: 1000 }
  ];

  const LIVE_EVENT_CATEGORIES = [
    "audio.device",
    "display.monitor",
    "appearance",
    "service",
    "device",
    "socket"
  ];
  const LIVE_EVENT_REFRESH_DEBOUNCE_MS = 350;
  const LIVE_METRIC_HISTORY_MAX = 60;
  const LIVE_EVENTS_MAX_ROWS = 80;

  const LIVE_SCREEN_WIDTHS = [
    { value: 160, label: "160px" },
    { value: 256, label: "256px" },
    { value: 320, label: "320px" },
    { value: 480, label: "480px" },
    { value: 640, label: "640px" },
    { value: 1280, label: "1280px" }
  ];

  const LIVE_SCREEN_MODES = [
    { value: "rgb", label: "RGB" },
    { value: "gray", label: "Gray" }
  ];

  const LIVE_SCREEN_CADENCES = [
    { value: "1s", label: "1 Hz (1s)" },
    { value: "500ms", label: "2 Hz (500ms)" },
    { value: "200ms", label: "5 Hz (200ms)" },
    { value: "15hz", label: "15 Hz" },
    { value: "30hz", label: "30 Hz" },
    { value: "60hz", label: "60 Hz" }
  ];

  const LIVE_SCREEN_TELEMETRY_MIN_MS = 66;
  const LIVE_SCREEN_FOOT_MIN_MS = 200;

  const LIVE_SCREEN_COMPRESSIONS = [
    { value: "auto", label: "Auto" },
    { value: "lossy", label: "Lossy (JPEG)" },
    { value: "lossless", label: "Lossless (PNG)" },
    { value: "none", label: "Raw" }
  ];

  const LIVE_SCREEN_WIRES = [
    { value: "multipart", label: "Multipart (raw)" },
    { value: "mp4", label: "MP4 (H.264)" },
    { value: "sse", label: "SSE (JSON)" }
  ];

  const LIVE_SCREEN_HW_OPTIONS = [
    { value: "auto", label: "HW: Auto" },
    { value: "on", label: "GPU (hw=on)" },
    { value: "off", label: "CPU (hw=off)" }
  ];

  const LIVE_SCREEN_BITRATES = [
    { value: "", label: "Bitrate: Auto" },
    { value: "1M", label: "1 Mbps" },
    { value: "2M", label: "2 Mbps" },
    { value: "4M", label: "4 Mbps" },
    { value: "8M", label: "8 Mbps" }
  ];

  const LIVE_SCREEN_FILE_VALUE = "__file__";
  const LIVE_FILE_AUDIO_ONLY_RE = /\.(wav|wave|mp3|flac|ogg|opus|m4a|aac|wma|aiff)$/i;

  function createLiveAudioChannel(opts) {
    return {
      key: opts.key,
      theme: opts.theme,
      bins: opts.bins,
      layout: opts.layout,
      layouts: opts.layouts,
      devicePath: opts.devicePath,
      active: false,
      es: null,
      current: [],
      peaks: [],
      left: [],
      right: [],
      leftPeaks: [],
      rightPeaks: [],
      channels: new Map(),
      lastFrame: null,
      lastFrameTs: 0,
      beatUntil: 0,
      beatVisualOn: false,
      framesInWindow: 0,
      bytesInWindow: 0,
      framesTotal: 0,
      fps: 0,
      kbps: 0,
      policyMessage: "",
      statusLabel: "idle",
      panelEl: null,
      stageEl: null,
      overlayEl: null,
      canvas: null,
      dotEl: null,
      statusEl: null,
      sourceSelect: null,
      binsSelect: null,
      layoutSelect: null,
      toggleBtn: null,
      copyBtn: null,
      footEl: null
    };
  }

  const liveState = {
    mounted: false,
    devicesLoaded: false,
    devicesLoading: false,
    devicesRefreshQueued: false,
    monitorsLoaded: false,
    monitorsLoading: false,
    monitorsRefreshQueued: false,
    monitorsPolicyDenied: false,
    consoleVtsLoaded: false,
    consoleVtsLoading: false,
    consoleVts: [],
    consoleVtsError: null,
    playbackDevices: [],
    recordingDevices: [],
    monitors: [],
    monitorsError: false,
    capabilities: [],
    statsTimer: null,
    lastStatsTs: 0,
    audioRaf: null,
    lastAudioRafTs: 0,
    output: createLiveAudioChannel({
      key: "output",
      theme: "copper",
      bins: 24,
      layout: "stereo",
      layouts: ["mono", "stereo", "native"],
      devicePath: "playback.spectrum"
    }),
    input: createLiveAudioChannel({
      key: "input",
      theme: "emerald",
      bins: 16,
      layout: "mono",
      layouts: ["mono", "stereo"],
      devicePath: ""
    }),
    metrics: {
      active: false,
      es: null,
      tickTimer: null,
      cadence: "500ms",
      latest: {},
      history: {
        "cpu.total": [],
        "memory.dram": [],
        "gpu.vram": [],
        "memory.commit": []
      },
      framesInWindow: 0,
      bytesInWindow: 0,
      framesTotal: 0,
      fps: 0,
      kbps: 0,
      policyMessage: "",
      statusLabel: "idle",
      panelEl: null,
      dotEl: null,
      statusEl: null,
      cadenceSelect: null,
      toggleBtn: null,
      copyBtn: null,
      footEl: null,
      cards: new Map()
    },
    events: {
      active: false,
      es: null,
      enabledCategories: {
        "audio.device": true,
        "display.monitor": true,
        appearance: true,
        service: true,
        device: true,
        socket: true
      },
      audioRefreshTimer: null,
      monitorRefreshTimer: null,
      rows: [],
      totalEvents: 0,
      framesInWindow: 0,
      bytesInWindow: 0,
      fps: 0,
      kbps: 0,
      policyMessage: "",
      statusLabel: "idle",
      panelEl: null,
      dotEl: null,
      statusEl: null,
      toggleBtn: null,
      clearBtn: null,
      copyBtn: null,
      listEl: null,
      footEl: null,
      toggles: new Map()
    },
    screen: {
      active: false,
      es: null,
      abortCtrl: null,
      streamGen: 0,
      objectUrl: null,
      pendingObjectUrl: null,
      mediaSource: null,
      mediaSourceUrl: null,
      sourceBuffer: null,
      bitmapDecoding: false,
      queuedBlob: null,
      hasRenderedFrame: false,
      sourceKind: "screen",
      monitorId: "",
      filePath: "",
      fileAudio: true,
      fileLoop: true,
      width: 256,
      dsWidth: 256,
      mp4Width: 640,
      mode: "rgb",
      compression: "auto",
      wire: "multipart",
      hw: "auto",
      bitrate: "",
      cadence: "500ms",
      dsCadence: "500ms",
      mp4Cadence: "30hz",
      motionGate: false,
      withAudio: false,
      mp4Encoder: "",
      mp4TotalBytes: 0,
      mp4ChunksTotal: 0,
      mp4LastDecodedFrames: 0,
      lastFrame: null,
      lastTelemetryTs: 0,
      telemetryTimer: null,
      lastFootTs: 0,
      framesInWindow: 0,
      bytesInWindow: 0,
      framesTotal: 0,
      fps: 0,
      kbps: 0,
      policyMessage: "",
      warnMessage: "",
      statusLabel: "idle",
      panelEl: null,
      panelSubEl: null,
      viewportEl: null,
      canvasEl: null,
      canvasCtx: null,
      imgEl: null,
      videoEl: null,
      placeholderEl: null,
      dotEl: null,
      statusEl: null,
      monitorSelect: null,
      widthSelect: null,
      modeSelect: null,
      compressionSelect: null,
      wireSelect: null,
      hwSelect: null,
      bitrateSelect: null,
      cadenceSelect: null,
      motionInput: null,
      motionLabel: null,
      audioInput: null,
      audioLabel: null,
      fileRowEl: null,
      filePathInput: null,
      fileAudioInput: null,
      fileAudioLabel: null,
      fileLoopInput: null,
      fileLoopLabel: null,
      toggleBtn: null,
      copyBtn: null,
      footEl: null,
      motionValEl: null,
      motionStrongEl: null,
      motionChangedNode: null,
      motionBarEl: null,
      swatchEl: null,
      hexEl: null,
      lumaValEl: null,
      lumaBarEl: null,
      resStatEl: null,
      encoderStatEl: null,
      modeStatEl: null,
      wireStatEl: null,
      bytesStatEl: null,
      monLabelEl: null,
      monStatEl: null
    },
    console: {
      active: false,
      es: null,
      vtId: "",
      cadence: "250ms",
      buffer: null,
      errorInfo: null,
      loadingSnapshot: false,
      diffsTotal: 0,
      framesInWindow: 0,
      bytesInWindow: 0,
      fps: 0,
      kbps: 0,
      statusLabel: "IDLE",
      panelEl: null,
      dotEl: null,
      statusBadgeEl: null,
      vtSelect: null,
      toggleBtn: null,
      snapshotBtn: null,
      copyBtn: null,
      pngLink: null,
      termHostEl: null,
      statusBarEl: null,
      footEl: null
    }
  };

  let livePeerPolicy = null;
  const liveMember = new URLSearchParams(window.location.search).get("member");
  function livePath(path) {
    if (liveMember === null) return path;
    // A malformed or missing peer must never start a local capture.
    const peer = /^[a-z0-9][a-z0-9-]{0,62}$/.test(liveMember) ? liveMember : "_unavailable";
    return path.replace("/api/v1/", `/api/v1/member/${peer}/`);
  }

  function liveGet(cmd) {
    return apiJson(livePath(`/api/v1/s2?c=${encodeURIComponent(cmd)}`));
  }

  function buildLiveFullUrl(relPath) {
    if (relPath.startsWith("/api/v1/member/")) return window.location.origin + relPath;
    const koiBase = state.koi?.connected
      ? safeHttpUrl(state.koi.s2_https_url).replace(/\/+$/, "")
      : "";
    return `${koiBase || window.location.origin}${relPath}`;
  }

  function isPolicyDenialError(msg, kind = "") {
    const combined = `${kind} ${msg}`.toLowerCase();
    return (
      combined.includes("policy") ||
      combined.includes("denied") ||
      combined.includes("forbidden") ||
      combined.includes("local-only") ||
      combined.includes("local_only") ||
      combined.includes("trust") ||
      combined.includes("ring") ||
      combined.includes("403")
    );
  }

  function formatClockHms(date) {
    const h = String(date.getHours()).padStart(2, "0");
    const m = String(date.getMinutes()).padStart(2, "0");
    const s = String(date.getSeconds()).padStart(2, "0");
    return `${h}:${m}:${s}`;
  }

  function buildLivePanelIcon(kind) {
    const svg = svgEl("svg", {
      class: "live-panel-icon",
      viewBox: "0 0 16 16",
      fill: "none",
      "aria-hidden": "true"
    });
    if (kind === "output") {
      svg.appendChild(svgEl("path", {
        d: "M2.4 6.2H5L8.2 3.3V12.7L5 9.8H2.4V6.2Z",
        stroke: "currentColor",
        "stroke-width": "1.35",
        "stroke-linejoin": "round"
      }));
      svg.appendChild(svgEl("path", {
        d: "M10.6 5.6C11.4 6.3 11.8 7.1 11.8 8C11.8 8.9 11.4 9.7 10.6 10.4M12.5 4C13.7 5 14.3 6.4 14.3 8C14.3 9.6 13.7 11 12.5 12",
        stroke: "currentColor",
        "stroke-width": "1.3",
        "stroke-linecap": "round"
      }));
    } else if (kind === "input") {
      svg.appendChild(svgEl("rect", {
        x: "5.7",
        y: "2.1",
        width: "4.6",
        height: "7.2",
        rx: "2.3",
        stroke: "currentColor",
        "stroke-width": "1.35"
      }));
      svg.appendChild(svgEl("path", {
        d: "M3.6 7.5C3.6 10 5.5 11.8 8 11.8C10.5 11.8 12.4 10 12.4 7.5M8 11.8V14M5.8 14H10.2",
        stroke: "currentColor",
        "stroke-width": "1.3",
        "stroke-linecap": "round"
      }));
    } else if (kind === "metrics") {
      svg.appendChild(svgEl("path", {
        d: "M2 11.5L5.2 8.2L7.7 10.1L11.2 4.6L14 7.2",
        stroke: "currentColor",
        "stroke-width": "1.4",
        "stroke-linecap": "round",
        "stroke-linejoin": "round"
      }));
      svg.appendChild(svgEl("path", {
        d: "M2 13.5H14",
        stroke: "currentColor",
        "stroke-width": "1.2",
        "stroke-linecap": "round",
        "stroke-opacity": "0.5"
      }));
    } else if (kind === "events") {
      svg.appendChild(svgEl("circle", { cx: "3.2", cy: "4.2", r: "1.1", fill: "currentColor" }));
      svg.appendChild(svgEl("circle", { cx: "3.2", cy: "8", r: "1.1", fill: "currentColor" }));
      svg.appendChild(svgEl("circle", { cx: "3.2", cy: "11.8", r: "1.1", fill: "currentColor" }));
      svg.appendChild(svgEl("path", {
        d: "M6.2 4.2H13.8M6.2 8H12.2M6.2 11.8H13.8",
        stroke: "currentColor",
        "stroke-width": "1.35",
        "stroke-linecap": "round"
      }));
    } else if (kind === "screen") {
      svg.appendChild(svgEl("rect", {
        x: "2",
        y: "2.6",
        width: "12",
        height: "8.2",
        rx: "1.5",
        stroke: "currentColor",
        "stroke-width": "1.35"
      }));
      svg.appendChild(svgEl("path", {
        d: "M5.4 13.4H10.6M8 10.8V13.4",
        stroke: "currentColor",
        "stroke-width": "1.35",
        "stroke-linecap": "round"
      }));
    } else if (kind === "console") {
      svg.appendChild(svgEl("rect", {
        x: "1.8",
        y: "2.6",
        width: "12.4",
        height: "10.8",
        rx: "1.6",
        stroke: "currentColor",
        "stroke-width": "1.35"
      }));
      svg.appendChild(svgEl("path", {
        d: "M4.5 6.3L6.8 8.2L4.5 10.1M8.2 10.1H11.5",
        stroke: "currentColor",
        "stroke-width": "1.35",
        "stroke-linecap": "round",
        "stroke-linejoin": "round"
      }));
    }
    return svg;
  }

  function isLiveScreenAvailable() {
    if (!liveState.monitorsLoaded || liveState.monitors.length) return true;
    // A host may grant capture of the primary display without enumeration.
    return liveState.monitorsPolicyDenied && !isDisplayStreamBlockedByPolicy();
  }

  function isLiveConsoleAvailable() {
    const err = liveState.console.errorInfo || liveState.consoleVtsError;
    if (err && (err.category === "unsupported" || err.category === "permission" || err.category === "policy")) {
      return false;
    }
    return true;
  }

  function getLiveAllChannels() {
    return [
      liveState.output,
      liveState.input,
      liveState.metrics,
      liveState.events,
      liveState.screen,
      liveState.console
    ];
  }

  function getLiveStartableChannels() {
    const list = [liveState.output, liveState.metrics, liveState.events];
    if (liveState.input.devicePath && liveState.recordingDevices.length > 0) {
      list.push(liveState.input);
    }
    if (liveState.screen.sourceKind === "file") {
      if (String(liveState.screen.filePath || "").trim()) {
        list.push(liveState.screen);
      }
    } else if (isLiveScreenAvailable()) {
      list.push(liveState.screen);
    }
    if (isLiveConsoleAvailable()) {
      list.push(liveState.console);
    }
    return list;
  }

  function getLiveActiveCount() {
    let n = 0;
    for (const ch of getLiveAllChannels()) {
      if (ch.active) n += 1;
    }
    return n;
  }

  function hasAnyLiveStreamActive() {
    return getLiveActiveCount() > 0;
  }

  function updateLiveAggregateBar() {
    const activeCount = getLiveActiveCount();
    let totalFps = 0;
    let totalKbps = 0;
    for (const ch of getLiveAllChannels()) {
      if (ch.active) {
        totalFps += ch.fps;
        totalKbps += ch.kbps;
      }
    }

    const statsEl = $("live-agg-stats");
    if (statsEl) {
      const totalChannels = getLiveAllChannels().length;
      statsEl.textContent = `${activeCount} / ${totalChannels} active · ${totalFps.toFixed(1)} fps · ${totalKbps.toFixed(1)} KB/s`;
      statsEl.classList.toggle("is-active", activeCount > 0);
    }

    const startAllBtn = $("live-start-all");
    if (startAllBtn) {
      const startable = getLiveStartableChannels();
      startAllBtn.disabled = startable.length > 0 && startable.every((ch) => ch.active);
    }

    const stopAllBtn = $("live-stop-all");
    if (stopAllBtn) {
      stopAllBtn.disabled = activeCount === 0;
    }
  }

  function syncLiveStatsTimer() {
    const anyActive = hasAnyLiveStreamActive();
    if (anyActive && !liveState.statsTimer) {
      liveState.lastStatsTs = performance.now();
      liveState.statsTimer = setInterval(() => {
        const now = performance.now();
        const dtSec = Math.max(0.2, (now - liveState.lastStatsTs) / 1000);
        liveState.lastStatsTs = now;

        const scr = liveState.screen;
        if (scr.active && scr.wire === "mp4" && scr.videoEl) {
          if (typeof scr.videoEl.getVideoPlaybackQuality === "function") {
            const decoded = Number(scr.videoEl.getVideoPlaybackQuality()?.totalVideoFrames || 0);
            if (Number.isFinite(decoded) && decoded >= scr.mp4LastDecodedFrames) {
              scr.framesInWindow += (decoded - scr.mp4LastDecodedFrames);
              scr.mp4LastDecodedFrames = decoded;
              scr.framesTotal = decoded;
            }
          }
          renderLiveScreenMp4Telemetry();
        }

        for (const ch of getLiveAllChannels()) {
          if (ch.active) {
            ch.fps = ch.framesInWindow / dtSec;
            ch.kbps = (ch.bytesInWindow / 1024) / dtSec;
          } else {
            ch.fps = 0;
            ch.kbps = 0;
          }
          ch.framesInWindow = 0;
          ch.bytesInWindow = 0;
        }

        if (liveState.output.active) updateLiveAudioFoot(liveState.output);
        if (liveState.input.active) updateLiveAudioFoot(liveState.input);
        if (liveState.metrics.active) updateLiveMetricsFoot();
        if (liveState.events.active) updateLiveEventsFoot();
        if (liveState.screen.active) updateLiveScreenFoot();
        if (liveState.console.active) updateLiveConsoleFoot();
        updateLiveAggregateBar();
      }, 1000);
    } else if (!anyActive && liveState.statsTimer) {
      clearInterval(liveState.statsTimer);
      liveState.statsTimer = null;
      for (const ch of getLiveAllChannels()) {
        ch.framesInWindow = 0;
        ch.bytesInWindow = 0;
        ch.fps = 0;
        ch.kbps = 0;
      }
    }
    updateLiveAggregateBar();
  }

  function liveAudioTick(ts) {
    if (!liveState.output.active && !liveState.input.active) {
      liveState.audioRaf = null;
      liveState.lastAudioRafTs = 0;
      return;
    }
    const dt = liveState.lastAudioRafTs
      ? Math.min(0.1, Math.max(0.001, (ts - liveState.lastAudioRafTs) / 1000))
      : 0.016;
    liveState.lastAudioRafTs = ts;

    if (liveState.output.active) {
      renderSpectrumCanvas(liveState.output, dt, "copper");
    }
    if (liveState.input.active) {
      renderSpectrumCanvas(liveState.input, dt, "emerald");
    }

    liveState.audioRaf = requestAnimationFrame(liveAudioTick);
  }

  function syncLiveAudioRaf() {
    const needRaf = liveState.output.active || liveState.input.active;
    if (needRaf && !liveState.audioRaf) {
      liveState.lastAudioRafTs = 0;
      liveState.audioRaf = requestAnimationFrame(liveAudioTick);
    } else if (!needRaf && liveState.audioRaf) {
      cancelAnimationFrame(liveState.audioRaf);
      liveState.audioRaf = null;
      liveState.lastAudioRafTs = 0;
    }
  }

  // ---- Panel 1 & 2: Audio Output (Copper) & Audio Input / Mic (Emerald) ----

  function buildLiveAudioRelUrl(ch) {
    const cmd = buildSpectrumWatchCmd(ch.devicePath, ch.bins, ch.layout);
    return livePath(`/api/v1/s2?c=${encodeURIComponent(cmd)}`);
  }

  function resetLiveAudioBuffers(ch) {
    ch.current = [];
    ch.peaks = [];
    ch.left = [];
    ch.right = [];
    ch.leftPeaks = [];
    ch.rightPeaks = [];
    ch.channels.clear();
    ch.lastFrame = null;
    ch.lastFrameTs = 0;
    ch.beatUntil = 0;
    ch.beatVisualOn = false;
  }

  function updateLiveAudioOverlay(ch) {
    const ov = ch.overlayEl;
    if (!ov) return;
    clearNode(ov);

    if (ch.key === "input" && liveState.devicesLoaded && liveState.recordingDevices.length === 0) {
      ov.className = "live-stage-overlay";
      ov.hidden = false;
      ov.appendChild(el("span", { text: "No recording device available on this host" }));
      return;
    }

    if (ch.policyMessage) {
      ov.className = "live-stage-overlay is-policy";
      ov.hidden = false;
      ov.appendChild(el("span", { text: ch.policyMessage }));
      ov.appendChild(el("button", {
        class: "link-button",
        type: "button",
        text: "Open Settings → Policy",
        on: {
          click: () => {
            navigate("settings");
            switchSettingsSection("policy");
          }
        }
      }));
      return;
    }

    ov.hidden = true;
  }

  function syncLiveAudioUi(ch, statusLabel) {
    const active = ch.active;
    const label = statusLabel || (active ? "live" : "idle");
    ch.statusLabel = label;

    const liveDotCls = ch.theme === "emerald" ? "live-emerald" : "live";
    if (ch.panelEl) {
      ch.panelEl.classList.toggle("is-live", active);
    }
    if (ch.stageEl) {
      ch.stageEl.classList.toggle("is-live", active);
      if (!active) ch.stageEl.classList.remove("is-beat");
    }
    if (ch.dotEl) {
      const tone = active
        ? liveDotCls
        : label === "local-only"
          ? "warn"
          : label === "error"
            ? "crit"
            : "muted";
      ch.dotEl.className = `status-dot ${tone}`;
    }
    if (ch.statusEl) {
      ch.statusEl.textContent = label;
    }
    if (ch.toggleBtn) {
      const unavailable = ch.key === "input" && !ch.devicePath;
      ch.toggleBtn.disabled = unavailable;
      ch.toggleBtn.className = active ? "ghost-button sm" : "primary-button sm";
      ch.toggleBtn.textContent = active ? "Stop" : "Start";
      ch.toggleBtn.setAttribute("aria-pressed", String(active));
    }
    if (ch.copyBtn) {
      ch.copyBtn.disabled = !ch.devicePath;
    }
    updateLiveAudioOverlay(ch);
  }

  function updateLiveAudioFoot(ch) {
    const host = ch.footEl;
    if (!host) return;
    clearNode(host);

    if (ch.policyMessage) {
      host.appendChild(el("span", {
        class: "live-foot-policy",
        text: ch.policyMessage
      }));
      host.appendChild(el("span", { class: "live-foot-rate", text: "0.0 fps · 0.0 KB/s" }));
      return;
    }

    if (!ch.active) {
      if (ch.key === "input" && liveState.devicesLoaded && liveState.recordingDevices.length === 0) {
        host.appendChild(el("span", { text: "No recording device available on this host" }));
        host.appendChild(el("span", { class: "live-foot-rate", text: "idle" }));
        return;
      }
      host.appendChild(el("span", {
        text: `Idle · 0% CPU · ${ch.bins} bins · ${ch.layout}`
      }));
      host.appendChild(el("span", { class: "live-foot-rate", text: "0.0 fps · 0.0 KB/s" }));
      return;
    }

    const frame = ch.lastFrame;
    if (!frame) {
      host.appendChild(el("span", {
        text: `Connecting · ${ch.bins} bins · ${ch.layout}`
      }));
      host.appendChild(el("span", {
        class: "live-foot-rate",
        text: `${ch.fps.toFixed(1)} fps · ${ch.kbps.toFixed(1)} KB/s`
      }));
      return;
    }

    const rms = Number(frame.rms || 0);
    const peak = Number(frame.peak || 0);
    const centroid = Math.round(Number(frame.centroid_hz || 0));
    host.appendChild(el("span", {
      text: `RMS ${rms.toFixed(2)} · PEAK ${peak.toFixed(2)} · CENTROID ${centroid} Hz`
    }));
    host.appendChild(el("span", {
      class: "live-foot-rate",
      text: `${ch.fps.toFixed(1)} fps · ${ch.kbps.toFixed(1)} KB/s`
    }));
  }

  function stopLiveAudio(ch, statusLabel = "idle", policyMsg = "") {
    if (ch.es) {
      ch.es.close();
      ch.es = null;
    }
    const wasActive = ch.active;
    ch.active = false;
    ch.policyMessage = policyMsg;
    ch.framesInWindow = 0;
    ch.bytesInWindow = 0;
    ch.fps = 0;
    ch.kbps = 0;
    resetLiveAudioBuffers(ch);

    syncLiveAudioUi(ch, statusLabel);
    updateLiveAudioFoot(ch);
    renderSpectrumCanvas(ch, 0, ch.theme);
    syncLiveAudioRaf();
    syncLiveStatsTimer();

    if (wasActive) {
      updateLampAndRibbon();
    }
  }

  function startLiveAudio(ch) {
    if (!ch.devicePath) return;
    if (ch.es) {
      ch.es.close();
      ch.es = null;
    }

    resetLiveAudioBuffers(ch);
    ch.active = true;
    ch.policyMessage = "";
    ch.framesInWindow = 0;
    ch.bytesInWindow = 0;
    ch.framesTotal = 0;
    ch.fps = 0;
    ch.kbps = 0;

    const url = buildLiveAudioRelUrl(ch);
    const es = new EventSource(url);
    ch.es = es;

    const onFrameEvent = (ev) => {
      if (!ch.active || ch.es !== es) return;
      ch.framesInWindow += 1;
      ch.framesTotal += 1;
      ch.bytesInWindow += ev.data ? ev.data.length : 0;

      let parsed = null;
      try {
        parsed = JSON.parse(ev.data);
      } catch (_) {
        return;
      }
      const frame = parsed?.row || parsed?.rows?.[0] || parsed;
      if (!frame || typeof frame !== "object") return;
      if (!Array.isArray(frame.bands) && !(frame.channels && typeof frame.channels === "object")) {
        return;
      }
      ch.lastFrame = frame;
      ch.lastFrameTs = performance.now();
      if (frame.beat === true) {
        ch.beatUntil = ch.lastFrameTs + 180;
      }
      updateLiveAudioFoot(ch);
    };

    for (const evName of ["snapshot", "changed", "added", "message"]) {
      es.addEventListener(evName, onFrameEvent);
    }

    es.addEventListener("s2_error", (ev) => {
      if (ch.es !== es) return;
      let msg = "Audio stream denied or unavailable";
      let kind = "";
      try {
        const parsed = JSON.parse(ev.data);
        msg = parsed?.error || parsed?.message || msg;
        kind = parsed?.kind || parsed?.code || "";
      } catch (_) {
        // Keep fallback error text.
      }
      if (isPolicyDenialError(msg, kind)) {
        stopLiveAudio(ch, "local-only", "Local-only stream — widen in Settings → Policy");
      } else {
        stopLiveAudio(ch, "error", "");
        showToast(msg, true);
      }
    });

    es.addEventListener("done", () => {
      if (ch.es === es) stopLiveAudio(ch, "idle");
    });

    es.onerror = () => {
      if (!ch.active || ch.es !== es) return;
      const isRemoteCaller = Boolean(
        state.policyState?.caller_ring && state.policyState.caller_ring !== "local"
      );
      if (ch.framesTotal === 0 && (isRemoteCaller || ch.key === "input")) {
        stopLiveAudio(ch, "local-only", "Local-only stream — widen in Settings → Policy");
      } else {
        stopLiveAudio(ch, "error", "");
        showToast(`${ch.key === "input" ? "Microphone" : "Playback"} spectrum stream disconnected`, true);
      }
    };

    syncLiveAudioUi(ch, "live");
    updateLiveAudioFoot(ch);
    syncLiveAudioRaf();
    syncLiveStatsTimer();
    updateLampAndRibbon();
  }

  function buildLiveAudioPanel(ch, titleText) {
    const dotEl = el("span", { class: "status-dot muted", "aria-hidden": "true" });
    const statusEl = el("span", { text: "idle" });

    const sourceSelect = el("select", {
      class: "ctrl-select live-select",
      "aria-label": `${titleText} source`,
      on: {
        change: (ev) => {
          ch.devicePath = ev.target.value;
          ch.policyMessage = "";
          if (ch.active) startLiveAudio(ch);
          else {
            syncLiveAudioUi(ch, "idle");
            updateLiveAudioFoot(ch);
          }
        }
      }
    });

    const binsSelect = el("select", {
      class: "ctrl-select live-select-sm",
      "aria-label": `${titleText} bins`,
      on: {
        change: (ev) => {
          ch.bins = Number(ev.target.value) || ch.bins;
          if (ch.active) {
            startLiveAudio(ch);
          } else {
            resetLiveAudioBuffers(ch);
            updateLiveAudioFoot(ch);
            renderSpectrumCanvas(ch, 0, ch.theme);
          }
        }
      }
    },
      SPECTRUM_BINS_OPTIONS.map((n) => el("option", {
        value: String(n),
        selected: n === ch.bins ? true : undefined,
        text: `${n} bins`
      }))
    );

    const layoutSelect = el("select", {
      class: "ctrl-select live-select-sm",
      "aria-label": `${titleText} layout`,
      on: {
        change: (ev) => {
          ch.layout = ev.target.value || ch.layout;
          if (ch.active) {
            startLiveAudio(ch);
          } else {
            resetLiveAudioBuffers(ch);
            updateLiveAudioFoot(ch);
            renderSpectrumCanvas(ch, 0, ch.theme);
          }
        }
      }
    },
      ch.layouts.map((mode) => el("option", {
        value: mode,
        selected: mode === ch.layout ? true : undefined,
        text: mode
      }))
    );

    const toggleBtn = el("button", {
      class: "primary-button sm",
      type: "button",
      "aria-pressed": "false",
      text: "Start",
      on: {
        click: () => {
          if (ch.active) stopLiveAudio(ch, "idle");
          else startLiveAudio(ch);
        }
      }
    });

    const copyBtn = el("button", {
      class: "ghost-button sm",
      type: "button",
      text: "Copy SSE",
      on: {
        click: () => {
          if (!ch.devicePath) return;
          copyText(buildLiveFullUrl(buildLiveAudioRelUrl(ch)), `Copied ${titleText} SSE URL`);
        }
      }
    });

    const canvas = el("canvas", {
      class: "live-spectrum-canvas",
      role: "img",
      "aria-label": `${titleText} live spectrum`
    });
    const overlayEl = el("div", { class: "live-stage-overlay", hidden: true });
    const stageEl = el("div", { class: `live-stage theme-${ch.theme}` }, canvas, overlayEl);
    const footEl = el("div", { class: "live-panel-foot" });

    const panelEl = el("section", {
      class: `live-panel theme-${ch.theme}`,
      "aria-label": titleText
    },
      el("div", { class: "live-panel-head" },
        el("div", { class: "live-panel-title" },
          buildLivePanelIcon(ch.key),
          el("span", { text: titleText }),
          el("span", { class: "live-panel-status" }, dotEl, statusEl)
        ),
        el("div", { class: "live-panel-controls" },
          sourceSelect,
          binsSelect,
          layoutSelect,
          toggleBtn,
          copyBtn
        )
      ),
      stageEl,
      footEl
    );

    ch.panelEl = panelEl;
    ch.stageEl = stageEl;
    ch.overlayEl = overlayEl;
    ch.canvas = canvas;
    ch.dotEl = dotEl;
    ch.statusEl = statusEl;
    ch.sourceSelect = sourceSelect;
    ch.binsSelect = binsSelect;
    ch.layoutSelect = layoutSelect;
    ch.toggleBtn = toggleBtn;
    ch.copyBtn = copyBtn;
    ch.footEl = footEl;

    return panelEl;
  }

  function populateLiveAudioSelects() {
    // Output (playback) select
    const outSel = liveState.output.sourceSelect;
    if (outSel) {
      const opts = [{ value: "playback.spectrum", label: "Default playback" }];
      for (const d of liveState.playbackDevices) {
        const suffix = d.is_default ? " (default)" : "";
        opts.push({
          value: instancePath("playback", d.id) + ".spectrum",
          label: `${d.name || d.id}${suffix}`
        });
      }
      if (!opts.some((o) => o.value === liveState.output.devicePath)) {
        liveState.output.devicePath = "playback.spectrum";
      }
      clearNode(outSel);
      for (const o of opts) {
        outSel.appendChild(el("option", {
          value: o.value,
          selected: o.value === liveState.output.devicePath ? true : undefined,
          text: o.label
        }));
      }
      outSel.value = liveState.output.devicePath;
      syncLiveAudioUi(liveState.output, liveState.output.statusLabel);
      updateLiveAudioFoot(liveState.output);
    }

    // Input (recording / mic) select
    const inSel = liveState.input.sourceSelect;
    if (inSel) {
      clearNode(inSel);
      const recs = liveState.recordingDevices;
      if (recs.length === 0) {
        liveState.input.devicePath = "";
        inSel.appendChild(el("option", {
          value: "",
          text: liveState.devicesLoaded ? "No recording device" : "Loading devices…"
        }));
        inSel.disabled = true;
      } else {
        inSel.disabled = false;
        const opts = recs.map((d) => ({
          value: instancePath("recording", d.id) + ".spectrum",
          label: `${d.name || d.id}${d.is_default ? " (default)" : ""}`,
          isDefault: Boolean(d.is_default)
        }));
        if (!opts.some((o) => o.value === liveState.input.devicePath)) {
          const defOpt = opts.find((o) => o.isDefault) || opts[0];
          liveState.input.devicePath = defOpt.value;
        }
        for (const o of opts) {
          inSel.appendChild(el("option", {
            value: o.value,
            selected: o.value === liveState.input.devicePath ? true : undefined,
            text: o.label
          }));
        }
        inSel.value = liveState.input.devicePath;
      }
      syncLiveAudioUi(liveState.input, liveState.input.statusLabel);
      updateLiveAudioFoot(liveState.input);
    }
  }

  async function loadLiveAudioDevices(force = false) {
    if (liveState.devicesLoading) {
      if (force) liveState.devicesRefreshQueued = true;
      return;
    }
    if (liveState.devicesLoaded && !force) {
      populateLiveAudioSelects();
      updateLiveAggregateBar();
      return;
    }
    liveState.devicesLoading = true;
    if (!liveState.devicesLoaded) {
      populateLiveAudioSelects();
    }

    try {
      const results = await Promise.allSettled([
        liveGet("system.audio.playback.inventory"),
        liveGet("system.audio.recording.inventory"),
        liveGet("capability.inventory")
      ]);

      if (results[0].status === "fulfilled" && Array.isArray(results[0].value?.rows)) {
        liveState.playbackDevices = results[0].value.rows;
      } else if (!liveState.devicesLoaded) {
        liveState.playbackDevices = [];
      }

      if (results[1].status === "fulfilled" && Array.isArray(results[1].value?.rows)) {
        liveState.recordingDevices = results[1].value.rows;
      } else if (!liveState.devicesLoaded) {
        liveState.recordingDevices = [];
      }

      if (results[2].status === "fulfilled" && Array.isArray(results[2].value?.rows)) {
        liveState.capabilities = results[2].value.rows;
      } else if (!liveState.devicesLoaded) {
        liveState.capabilities = [];
      }

      liveState.devicesLoaded = true;
    } finally {
      liveState.devicesLoading = false;
      populateLiveAudioSelects();
      updateLiveAggregateBar();
      if (liveState.devicesRefreshQueued) {
        liveState.devicesRefreshQueued = false;
        loadLiveAudioDevices(true);
      }
    }
  }

  async function loadLiveDisplayMonitors(force = false) {
    if (liveState.monitorsLoading) {
      if (force) liveState.monitorsRefreshQueued = true;
      return;
    }
    if (liveState.monitorsLoaded && !force) {
      populateLiveScreenMonitors();
      updateLiveAggregateBar();
      return;
    }
    liveState.monitorsLoading = true;
    if (!liveState.monitorsLoaded) {
      populateLiveScreenMonitors();
    }

    try {
      if (liveMember !== null) livePeerPolicy = await apiJson(livePath("/api/v1/policy"));
      const res = await liveGet("display.inventory");
      liveState.monitorsError = !Array.isArray(res?.rows);
      if (Array.isArray(res?.rows)) {
        liveState.monitors = res.rows;
        liveState.monitorsPolicyDenied = false;
      } else if (!liveState.monitorsLoaded) {
        liveState.monitors = [];
        liveState.monitorsPolicyDenied = false;
      }
      liveState.monitorsLoaded = true;
    } catch (err) {
      liveState.monitors = [];
      liveState.monitorsPolicyDenied = isPolicyDenialError(err?.error || err?.message || "", err?.kind || "");
      liveState.monitorsError = !liveState.monitorsPolicyDenied;
      liveState.monitorsLoaded = true;
    } finally {
      liveState.monitorsLoading = false;
      populateLiveScreenMonitors();
      updateLiveAggregateBar();
      if (liveState.monitorsRefreshQueued) {
        liveState.monitorsRefreshQueued = false;
        loadLiveDisplayMonitors(true);
      }
    }
  }

  // ---- Panel 3: Host Metrics Sparklines (watch metric.inventory) ----

  function buildLiveMetricsRelUrl() {
    const cmd = `watch metric.inventory every ${liveState.metrics.cadence}`;
    return livePath(`/api/v1/s2?c=${encodeURIComponent(cmd)}`);
  }

  function cadenceToMs(cadence) {
    return LIVE_METRIC_CADENCES.find((c) => c.value === cadence)?.ms || 500;
  }

  function formatMetricSubText(id, row) {
    if (!row) return "—";
    const unit = String(row.unit || "");
    const cur = Number(row.current_value || 0);
    const cap = Number(row.capacity_value || 0);

    if (unit === "MiB" && cap > 0) {
      if (cap >= 1024) {
        return `${(cur / 1024).toFixed(1)} / ${(cap / 1024).toFixed(1)} GiB`;
      }
      return `${Math.round(cur)} / ${Math.round(cap)} MiB`;
    }
    if (unit === "GiB" && cap > 0) {
      return `${cur.toFixed(1)} / ${cap.toFixed(1)} GiB`;
    }
    if (id === "cpu.total") {
      const cores = String(row.detail || "").match(/\d+C\/\d+T/);
      const pressure = String(row.pressure || "ok");
      return cores ? `${cores[0]} · ${pressure}` : pressure;
    }
    return String(row.pressure || "—");
  }

  function drawMetricSparkline(canvas, samples, color, rgb) {
    if (!canvas || !canvas.isConnected) return;
    const rect = canvas.getBoundingClientRect();
    if (rect.width < 12 || rect.height < 12) return;

    const dpr = Math.min(window.devicePixelRatio || 1, 3);
    const targetW = Math.round(rect.width * dpr);
    const targetH = Math.round(rect.height * dpr);
    if (canvas.width !== targetW || canvas.height !== targetH) {
      canvas.width = targetW;
      canvas.height = targetH;
    }

    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const w = rect.width;
    const h = rect.height;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const padX = 2;
    const padY = 5;
    const innerW = w - padX * 2;
    const innerH = h - padY * 2;

    // Quiet 50% and baseline hairlines
    ctx.save();
    ctx.strokeStyle = "rgba(255, 255, 255, 0.055)";
    ctx.lineWidth = 1;
    const midY = Math.round(padY + innerH * 0.5) + 0.5;
    const baseY = Math.round(padY + innerH) + 0.5;
    ctx.beginPath();
    ctx.moveTo(padX, midY);
    ctx.lineTo(w - padX, midY);
    ctx.moveTo(padX, baseY);
    ctx.lineTo(w - padX, baseY);
    ctx.stroke();
    ctx.restore();

    if (!samples || samples.length === 0) return;

    const maxPts = LIVE_METRIC_HISTORY_MAX;
    const stepX = innerW / Math.max(1, maxPts - 1);
    const startIdx = maxPts - samples.length;

    const pts = samples.map((ratio, i) => {
      const clamped = Math.max(0, Math.min(1, Number(ratio) || 0));
      const x = padX + (startIdx + i) * stepX;
      const y = padY + innerH * (1 - clamped);
      return { x, y };
    });

    // Area fill
    const fillGrad = ctx.createLinearGradient(0, padY, 0, padY + innerH);
    fillGrad.addColorStop(0, `rgba(${rgb}, 0.28)`);
    fillGrad.addColorStop(1, `rgba(${rgb}, 0.0)`);

    ctx.beginPath();
    ctx.moveTo(pts[0].x, padY + innerH);
    for (const p of pts) {
      ctx.lineTo(p.x, p.y);
    }
    ctx.lineTo(pts[pts.length - 1].x, padY + innerH);
    ctx.closePath();
    ctx.fillStyle = fillGrad;
    ctx.fill();

    // Crisp sparkline stroke
    if (pts.length > 1) {
      ctx.beginPath();
      ctx.moveTo(pts[0].x, pts[0].y);
      for (let i = 1; i < pts.length; i += 1) {
        ctx.lineTo(pts[i].x, pts[i].y);
      }
      ctx.strokeStyle = color;
      ctx.lineWidth = 1.5;
      ctx.lineJoin = "round";
      ctx.lineCap = "round";
      ctx.stroke();
    }

    // Latest sample dot
    const last = pts[pts.length - 1];
    ctx.save();
    ctx.fillStyle = `rgba(${rgb}, 0.32)`;
    ctx.beginPath();
    ctx.arc(last.x, last.y, 4.5, 0, Math.PI * 2);
    ctx.fill();
    ctx.fillStyle = color;
    ctx.beginPath();
    ctx.arc(last.x, last.y, 2.2, 0, Math.PI * 2);
    ctx.fill();
    ctx.restore();
  }

  function renderAllLiveMetricSparklines() {
    const m = liveState.metrics;
    for (const def of LIVE_METRIC_DEFS) {
      const card = m.cards.get(def.id);
      if (!card) continue;
      const row = m.latest[def.id];
      card.valEl.textContent = row ? fmtPct(row.utilization_ratio) : "—";
      card.subEl.textContent = formatMetricSubText(def.id, row);
      drawMetricSparkline(card.canvas, m.history[def.id], def.color, def.rgb);
    }
  }

  function pushLiveMetricSample(id, ratio) {
    const arr = liveState.metrics.history[id];
    if (!arr) return;
    arr.push(Math.max(0, Math.min(1, Number(ratio) || 0)));
    if (arr.length > LIVE_METRIC_HISTORY_MAX) {
      arr.shift();
    }
  }

  function sampleAllLatestMetricsTick() {
    const m = liveState.metrics;
    let pushed = false;
    for (const def of LIVE_METRIC_DEFS) {
      const row = m.latest[def.id];
      if (row) {
        pushLiveMetricSample(def.id, row.utilization_ratio);
        pushed = true;
      }
    }
    if (pushed) {
      renderAllLiveMetricSparklines();
    }
  }

  function syncLiveMetricsUi(statusLabel) {
    const m = liveState.metrics;
    const active = m.active;
    const label = statusLabel || (active ? "live" : "idle");
    m.statusLabel = label;

    if (m.panelEl) m.panelEl.classList.toggle("is-live", active);
    if (m.dotEl) {
      const tone = active
        ? "live-sky"
        : label === "local-only"
          ? "warn"
          : label === "error"
            ? "crit"
            : "muted";
      m.dotEl.className = `status-dot ${tone}`;
    }
    if (m.statusEl) m.statusEl.textContent = label;
    if (m.toggleBtn) {
      m.toggleBtn.className = active ? "ghost-button sm" : "primary-button sm";
      m.toggleBtn.textContent = active ? "Stop" : "Start";
      m.toggleBtn.setAttribute("aria-pressed", String(active));
    }
  }

  function updateLiveMetricsFoot() {
    const m = liveState.metrics;
    const host = m.footEl;
    if (!host) return;
    clearNode(host);

    if (m.policyMessage) {
      host.appendChild(el("span", { class: "live-foot-policy", text: m.policyMessage }));
      host.appendChild(el("span", { class: "live-foot-rate", text: "0.0 ev/s · 0.0 KB/s" }));
      return;
    }

    const storage = m.latest["storage.peak"];
    const storagePart = storage
      ? `storage.peak ${fmtPct(storage.utilization_ratio)} (${Number(storage.current_value || 0).toFixed(1)} / ${Number(storage.capacity_value || 0).toFixed(1)} ${storage.unit || "GiB"})`
      : "";

    if (!m.active) {
      host.appendChild(el("span", {
        text: storagePart || `Idle · 0% CPU · every ${m.cadence}`
      }));
      host.appendChild(el("span", { class: "live-foot-rate", text: "0.0 ev/s · 0.0 KB/s" }));
      return;
    }

    host.appendChild(el("span", {
      text: storagePart || `Streaming watch metric.inventory · every ${m.cadence}`
    }));
    host.appendChild(el("span", {
      class: "live-foot-rate",
      text: `${m.fps.toFixed(1)} ev/s · ${m.kbps.toFixed(1)} KB/s`
    }));
  }

  function stopLiveMetrics(statusLabel = "idle", policyMsg = "") {
    const m = liveState.metrics;
    if (m.es) {
      m.es.close();
      m.es = null;
    }
    if (m.tickTimer) {
      clearInterval(m.tickTimer);
      m.tickTimer = null;
    }
    const wasActive = m.active;
    m.active = false;
    m.policyMessage = policyMsg;
    m.framesInWindow = 0;
    m.bytesInWindow = 0;
    m.fps = 0;
    m.kbps = 0;

    syncLiveMetricsUi(statusLabel);
    updateLiveMetricsFoot();
    syncLiveStatsTimer();

    if (wasActive) {
      updateLampAndRibbon();
    }
  }

  function startLiveMetrics() {
    const m = liveState.metrics;
    if (m.es) {
      m.es.close();
      m.es = null;
    }
    if (m.tickTimer) {
      clearInterval(m.tickTimer);
      m.tickTimer = null;
    }

    m.active = true;
    m.policyMessage = "";
    m.framesInWindow = 0;
    m.bytesInWindow = 0;
    m.framesTotal = 0;
    m.fps = 0;
    m.kbps = 0;

    const url = buildLiveMetricsRelUrl();
    const es = new EventSource(url);
    m.es = es;

    const handleMetricEvent = (ev) => {
      if (!m.active || m.es !== es) return;
      m.framesInWindow += 1;
      m.framesTotal += 1;
      m.bytesInWindow += ev.data ? ev.data.length : 0;

      let parsed = null;
      try {
        parsed = JSON.parse(ev.data);
      } catch (_) {
        return;
      }
      const rows = Array.isArray(parsed?.rows)
        ? parsed.rows
        : (parsed?.row ? [parsed.row] : (parsed?.id ? [parsed] : []));

      let updated = false;
      for (const row of rows) {
        const id = String(row?.id || parsed?.key || "");
        if (!id) continue;
        const firstSeen = !m.latest[id];
        m.latest[id] = row;
        if (firstSeen && m.history[id]) {
          pushLiveMetricSample(id, row.utilization_ratio);
        }
        updated = true;
      }

      if (updated) {
        renderAllLiveMetricSparklines();
        updateLiveMetricsFoot();
      }
    };

    for (const evName of ["snapshot", "changed", "added"]) {
      es.addEventListener(evName, handleMetricEvent);
    }

    es.addEventListener("heartbeat", (ev) => {
      if (!m.active || m.es !== es) return;
      m.bytesInWindow += ev.data ? ev.data.length : 0;
    });

    es.addEventListener("s2_error", (ev) => {
      if (m.es !== es) return;
      let msg = "Metrics stream denied or unavailable";
      let kind = "";
      try {
        const parsed = JSON.parse(ev.data);
        msg = parsed?.error || parsed?.message || msg;
        kind = parsed?.kind || parsed?.code || "";
      } catch (_) {
        // Fallback error message.
      }
      if (isPolicyDenialError(msg, kind)) {
        stopLiveMetrics("local-only", "Local-only stream — widen in Settings → Policy");
      } else {
        stopLiveMetrics("error");
        showToast(msg, true);
      }
    });

    es.addEventListener("done", () => {
      if (m.es === es) stopLiveMetrics("idle");
    });

    es.onerror = () => {
      if (!m.active || m.es !== es) return;
      stopLiveMetrics("error");
      showToast("Host metrics stream disconnected", true);
    };

    // Sample latest values at the chosen cadence so steady metrics still advance smoothly
    m.tickTimer = setInterval(() => {
      if (!m.active) return;
      sampleAllLatestMetricsTick();
    }, cadenceToMs(m.cadence));

    syncLiveMetricsUi("live");
    updateLiveMetricsFoot();
    syncLiveStatsTimer();
    updateLampAndRibbon();
  }

  function buildLiveMetricsPanel() {
    const m = liveState.metrics;
    const dotEl = el("span", { class: "status-dot muted", "aria-hidden": "true" });
    const statusEl = el("span", { text: "idle" });

    const cadenceSelect = el("select", {
      class: "ctrl-select live-select-sm",
      "aria-label": "Metrics sampling cadence",
      on: {
        change: (ev) => {
          m.cadence = ev.target.value || "500ms";
          if (m.active) startLiveMetrics();
          else updateLiveMetricsFoot();
        }
      }
    },
      LIVE_METRIC_CADENCES.map((c) => el("option", {
        value: c.value,
        selected: c.value === m.cadence ? true : undefined,
        text: c.value
      }))
    );

    const toggleBtn = el("button", {
      class: "primary-button sm",
      type: "button",
      "aria-pressed": "false",
      text: "Start",
      on: {
        click: () => {
          if (m.active) stopLiveMetrics("idle");
          else startLiveMetrics();
        }
      }
    });

    const copyBtn = el("button", {
      class: "ghost-button sm",
      type: "button",
      text: "Copy SSE",
      on: {
        click: () => copyText(buildLiveFullUrl(buildLiveMetricsRelUrl()), "Copied Host Metrics SSE URL")
      }
    });

    m.cards.clear();
    const sparkGrid = el("div", { class: "live-spark-grid" },
      LIVE_METRIC_DEFS.map((def) => {
        const valEl = el("span", { class: "live-spark-val", text: "—" });
        const subEl = el("div", { class: "live-spark-sub", text: "—" });
        const canvas = el("canvas", {
          class: "live-spark-canvas",
          role: "img",
          "aria-label": `${def.label} sparkline`
        });
        m.cards.set(def.id, { valEl, subEl, canvas });

        return el("div", { class: "live-spark-card" },
          el("div", { class: "live-spark-head" },
            el("span", { class: "live-spark-label" },
              el("span", {
                class: "live-spark-swatch",
                style: { background: def.color },
                "aria-hidden": "true"
              }),
              def.label
            ),
            valEl
          ),
          subEl,
          canvas
        );
      })
    );

    const footEl = el("div", { class: "live-panel-foot" });

    const panelEl = el("section", {
      class: "live-panel theme-sky",
      "aria-label": "Host Metrics Sparklines"
    },
      el("div", { class: "live-panel-head" },
        el("div", { class: "live-panel-title" },
          buildLivePanelIcon("metrics"),
          el("span", { text: "Host Metrics" }),
          el("span", { class: "live-panel-status" }, dotEl, statusEl)
        ),
        el("div", { class: "live-panel-controls" },
          cadenceSelect,
          toggleBtn,
          copyBtn
        )
      ),
      sparkGrid,
      footEl
    );

    m.panelEl = panelEl;
    m.dotEl = dotEl;
    m.statusEl = statusEl;
    m.cadenceSelect = cadenceSelect;
    m.toggleBtn = toggleBtn;
    m.copyBtn = copyBtn;
    m.footEl = footEl;

    syncLiveMetricsUi("idle");
    updateLiveMetricsFoot();
    return panelEl;
  }

  // ---- Panel 4: Live OS Events (unified watch system.events) ----

  function getEnabledLiveEventCategories() {
    return LIVE_EVENT_CATEGORIES.filter((cat) => Boolean(liveState.events.enabledCategories[cat]));
  }

  function buildLiveEventsRelUrl() {
    const selected = getEnabledLiveEventCategories();
    const cmd = (selected.length === 0 || selected.length === LIVE_EVENT_CATEGORIES.length)
      ? "watch system.events every 1s"
      : `watch system.events where category in (${selected.join(",")}) every 1s`;
    return livePath(`/api/v1/s2?c=${encodeURIComponent(cmd)}`);
  }

  function classifyLiveEventTone(eventName) {
    const ev = String(eventName || "").trim().toLowerCase();
    if (
      ev === "connect" ||
      ev === "connected" ||
      ev === "added" ||
      ev === "started" ||
      ev === "attached" ||
      ev === "online" ||
      ev === "up" ||
      ev === "created"
    ) {
      return "emerald";
    }
    if (
      ev === "disconnect" ||
      ev === "disconnected" ||
      ev === "removed" ||
      ev === "stopped" ||
      ev === "detached" ||
      ev === "offline" ||
      ev === "down" ||
      ev === "deleted" ||
      ev === "error" ||
      ev === "s2_error" ||
      ev === "failed"
    ) {
      return "rose";
    }
    if (
      ev === "default_changed" ||
      ev === "changed" ||
      ev === "updated" ||
      ev === "modified" ||
      ev === "rotated" ||
      ev === "reconfigured" ||
      ev.endsWith("_changed")
    ) {
      return "amber";
    }
    return "slate";
  }

  function clearLiveEventRefreshTimers() {
    const evState = liveState.events;
    if (evState.audioRefreshTimer) {
      clearTimeout(evState.audioRefreshTimer);
      evState.audioRefreshTimer = null;
    }
    if (evState.monitorRefreshTimer) {
      clearTimeout(evState.monitorRefreshTimer);
      evState.monitorRefreshTimer = null;
    }
  }

  function scheduleLiveAudioDevicesRefresh() {
    const evState = liveState.events;
    if (evState.audioRefreshTimer) {
      clearTimeout(evState.audioRefreshTimer);
    }
    evState.audioRefreshTimer = setTimeout(() => {
      evState.audioRefreshTimer = null;
      if (state.view === "live" && liveState.mounted) {
        loadLiveAudioDevices(true);
      }
    }, LIVE_EVENT_REFRESH_DEBOUNCE_MS);
  }

  function scheduleLiveDisplayMonitorsRefresh() {
    const evState = liveState.events;
    if (evState.monitorRefreshTimer) {
      clearTimeout(evState.monitorRefreshTimer);
    }
    evState.monitorRefreshTimer = setTimeout(() => {
      evState.monitorRefreshTimer = null;
      if (state.view === "live" && liveState.mounted) {
        loadLiveDisplayMonitors(true);
      }
    }, LIVE_EVENT_REFRESH_DEBOUNCE_MS);
  }

  function renderLiveEventsPlaceholder() {
    const evState = liveState.events;
    const list = evState.listEl;
    if (!list || evState.rows.length > 0) return;
    clearNode(list);

    if (evState.active) {
      const selected = getEnabledLiveEventCategories();
      const scopeText = selected.length === LIVE_EVENT_CATEGORIES.length
        ? "all categories"
        : (selected.length ? selected.join(", ") : "none");
      list.appendChild(el("div", { class: "live-events-empty" },
        el("span", { class: "live-pulse-dot", "aria-hidden": "true" }),
        el("span", {
          text: `Listening on system.events (${scopeText}) — waiting for live OS transitions…`
        })
      ));
    } else {
      list.appendChild(el("div", {
        class: "live-events-empty",
        text: "Idle — select event categories and click Start to stream watch system.events."
      }));
    }
  }

  function buildLiveEventRowNode(entry) {
    const tone = entry.tone || classifyLiveEventTone(entry.event);
    const tooltipParts = [];
    if (entry.target) tooltipParts.push(entry.target);
    if (entry.detail) tooltipParts.push(entry.detail);
    if (entry.source) tooltipParts.push(`source: ${entry.source}`);
    const fullTooltip = tooltipParts.join(" · ");

    return el("div", {
      class: "live-event-row",
      title: entry.source ? `source: ${entry.source}` : fullTooltip
    },
      el("span", { class: "live-event-ts", text: entry.ts }),
      el("span", {
        class: `live-event-badge tone-${tone}`,
        title: entry.event
      },
        el("span", { class: "live-event-dot", "aria-hidden": "true" }),
        el("span", { class: "live-event-badge-text", text: entry.event })
      ),
      el("span", {
        class: "live-event-category",
        title: entry.category,
        text: entry.category
      }),
      el("span", {
        class: "live-event-detail",
        title: fullTooltip
      },
        el("span", { class: "live-event-key", text: entry.target || "—" }),
        entry.detail
          ? el("span", { class: "live-event-fields", text: entry.detail })
          : null
      )
    );
  }

  function appendLiveEventRow(entry) {
    const evState = liveState.events;
    const list = evState.listEl;
    if (!list) return;

    if (evState.rows.length === 0) {
      clearNode(list);
    }

    evState.rows.unshift(entry);
    evState.totalEvents += 1;
    if (evState.rows.length > LIVE_EVENTS_MAX_ROWS) {
      evState.rows.length = LIVE_EVENTS_MAX_ROWS;
    }

    list.prepend(buildLiveEventRowNode(entry));
    while (list.children.length > LIVE_EVENTS_MAX_ROWS) {
      list.removeChild(list.lastChild);
    }
    updateLiveEventsFoot();
  }

  function syncLiveEventsUi(statusLabel) {
    const evState = liveState.events;
    const active = evState.active;
    const label = statusLabel || (active ? "live" : "idle");
    evState.statusLabel = label;

    if (evState.panelEl) evState.panelEl.classList.toggle("is-live", active);
    if (evState.dotEl) {
      const tone = active
        ? "live-amber"
        : label === "local-only"
          ? "warn"
          : label === "error"
            ? "crit"
            : "muted";
      evState.dotEl.className = `status-dot ${tone}`;
    }
    if (evState.statusEl) evState.statusEl.textContent = label;
    if (evState.toggleBtn) {
      evState.toggleBtn.className = active ? "ghost-button sm" : "primary-button sm";
      evState.toggleBtn.textContent = active ? "Stop" : "Start";
      evState.toggleBtn.setAttribute("aria-pressed", String(active));
    }
    for (const [category, pair] of evState.toggles.entries()) {
      const checked = Boolean(evState.enabledCategories[category]);
      pair.inputEl.checked = checked;
      pair.labelEl.classList.toggle("is-checked", checked);
    }
    renderLiveEventsPlaceholder();
  }

  function updateLiveEventsFoot() {
    const evState = liveState.events;
    const host = evState.footEl;
    if (!host) return;
    clearNode(host);

    if (evState.policyMessage) {
      host.appendChild(el("span", { class: "live-foot-policy", text: evState.policyMessage }));
      host.appendChild(el("span", { class: "live-foot-rate", text: "0.0 ev/s · 0.0 KB/s" }));
      return;
    }

    const enabled = getEnabledLiveEventCategories();
    const allSelected = enabled.length === LIVE_EVENT_CATEGORIES.length;
    const scopeLabel = allSelected
      ? `all ${LIVE_EVENT_CATEGORIES.length} categories`
      : (enabled.length ? `${enabled.length}/${LIVE_EVENT_CATEGORIES.length} categories` : "no categories");

    if (!evState.active) {
      host.appendChild(el("span", {
        text: `Idle · 0% CPU · system.events (${scopeLabel})`
      }));
      host.appendChild(el("span", { class: "live-foot-rate", text: "0.0 ev/s · 0.0 KB/s" }));
      return;
    }

    const n = evState.totalEvents;
    host.appendChild(el("span", {
      text: `${n} ${n === 1 ? "event" : "events"} · system.events (${scopeLabel})`
    }));
    host.appendChild(el("span", {
      class: "live-foot-rate",
      text: `${evState.fps.toFixed(1)} ev/s · ${evState.kbps.toFixed(1)} KB/s`
    }));
  }

  function stopLiveEvents(statusLabel = "idle", policyMsg = "") {
    const evState = liveState.events;
    if (evState.es) {
      evState.es.close();
      evState.es = null;
    }
    clearLiveEventRefreshTimers();
    const wasActive = evState.active;
    evState.active = false;
    evState.policyMessage = policyMsg;
    evState.framesInWindow = 0;
    evState.bytesInWindow = 0;
    evState.fps = 0;
    evState.kbps = 0;

    syncLiveEventsUi(statusLabel);
    updateLiveEventsFoot();
    syncLiveStatsTimer();

    if (wasActive) {
      updateLampAndRibbon();
    }
  }

  function startLiveEvents() {
    const evState = liveState.events;
    let categories = getEnabledLiveEventCategories();
    if (categories.length === 0) {
      for (const cat of LIVE_EVENT_CATEGORIES) {
        evState.enabledCategories[cat] = true;
      }
      categories = getEnabledLiveEventCategories();
    }

    if (evState.es) {
      evState.es.close();
      evState.es = null;
    }
    clearLiveEventRefreshTimers();

    evState.active = true;
    evState.policyMessage = "";
    evState.framesInWindow = 0;
    evState.bytesInWindow = 0;
    evState.fps = 0;
    evState.kbps = 0;

    const url = buildLiveEventsRelUrl();
    const es = new EventSource(url);
    evState.es = es;

    const handleStreamEvent = (sseKind) => (ev) => {
      if (!evState.active || evState.es !== es) return;
      evState.framesInWindow += 1;
      evState.bytesInWindow += ev.data ? ev.data.length : 0;

      let parsed = null;
      try {
        parsed = JSON.parse(ev.data);
      } catch (_) {
        return;
      }

      const rawRows = Array.isArray(parsed?.rows)
        ? parsed.rows
        : (parsed?.row
          ? [parsed.row]
          : (parsed && typeof parsed === "object" && (parsed.event || parsed.category) ? [parsed] : []));

      if (rawRows.length === 0) return;

      let sawAudioEvent = false;
      let sawDisplayEvent = false;

      for (const row of rawRows) {
        if (!row || typeof row !== "object") continue;
        const category = String(row.category || "system").trim() || "system";
        const eventName = String(row.event || sseKind || "changed").trim() || "changed";
        const target = String(row.target || row.id || "—").trim() || "—";
        const detail = String(row.detail || "").trim();
        const source = String(row.source || "").trim();
        const tsMs = Number(row.ts_ms);
        const tsDate = Number.isFinite(tsMs) && tsMs > 0 ? new Date(tsMs) : new Date();

        appendLiveEventRow({
          id: String(row.id || ""),
          ts: formatClockHms(tsDate),
          event: eventName,
          tone: classifyLiveEventTone(eventName),
          category,
          target,
          detail,
          source
        });

        if (eventName.toLowerCase() !== "ready") {
          if (category === "audio.device") {
            sawAudioEvent = true;
          } else if (category === "display.monitor") {
            sawDisplayEvent = true;
          }
        }
      }

      if (sawAudioEvent) {
        scheduleLiveAudioDevicesRefresh();
      }
      if (sawDisplayEvent) {
        scheduleLiveDisplayMonitorsRefresh();
      }
    };

    for (const evName of ["snapshot", "changed", "added", "message"]) {
      es.addEventListener(evName, handleStreamEvent(evName));
    }

    es.addEventListener("heartbeat", (ev) => {
      if (!evState.active || evState.es !== es) return;
      evState.bytesInWindow += ev.data ? ev.data.length : 0;
    });

    es.addEventListener("s2_error", (ev) => {
      if (evState.es !== es) return;
      evState.framesInWindow += 1;
      evState.bytesInWindow += ev.data ? ev.data.length : 0;
      let msg = "System events stream error";
      let kind = "";
      try {
        const parsed = JSON.parse(ev.data);
        msg = parsed?.error || parsed?.message || msg;
        kind = parsed?.kind || parsed?.code || "";
      } catch (_) {
        // Fallback error text.
      }
      appendLiveEventRow({
        ts: formatClockHms(new Date()),
        event: "error",
        tone: "rose",
        category: "system",
        target: "system.events",
        detail: msg,
        source: "s2/sse"
      });
      if (isPolicyDenialError(msg, kind)) {
        stopLiveEvents("local-only", "Local-only stream — widen in Settings → Policy");
      } else {
        stopLiveEvents("error");
      }
    });

    es.addEventListener("done", () => {
      if (evState.es === es) stopLiveEvents("idle");
    });

    es.onerror = () => {
      if (!evState.active || evState.es !== es) return;
      appendLiveEventRow({
        ts: formatClockHms(new Date()),
        event: "error",
        tone: "rose",
        category: "system",
        target: "system.events",
        detail: "stream disconnected",
        source: "s2/sse"
      });
      stopLiveEvents("error");
    };

    syncLiveEventsUi("live");
    updateLiveEventsFoot();
    syncLiveStatsTimer();
    updateLampAndRibbon();
  }

  function clearLiveEvents() {
    const evState = liveState.events;
    evState.rows = [];
    evState.totalEvents = 0;
    if (evState.listEl) clearNode(evState.listEl);
    renderLiveEventsPlaceholder();
    updateLiveEventsFoot();
  }

  function buildLiveEventsPanel() {
    const evState = liveState.events;
    const dotEl = el("span", { class: "status-dot muted", "aria-hidden": "true" });
    const statusEl = el("span", { text: "idle" });

    evState.toggles.clear();
    const togglesWrap = el("div", {
      class: "live-domain-toggles live-event-categories",
      role: "group",
      "aria-label": "System event categories"
    },
      LIVE_EVENT_CATEGORIES.map((category) => {
        const checked = Boolean(evState.enabledCategories[category]);
        const inputEl = el("input", {
          type: "checkbox",
          checked: checked ? true : undefined,
          on: {
            change: (ev) => {
              const on = Boolean(ev.target.checked);
              evState.enabledCategories[category] = on;
              labelEl.classList.toggle("is-checked", on);
              if (evState.active) {
                if (getEnabledLiveEventCategories().length === 0) {
                  stopLiveEvents("idle");
                } else {
                  startLiveEvents();
                }
              } else {
                renderLiveEventsPlaceholder();
                updateLiveEventsFoot();
              }
            }
          }
        });
        const labelEl = el("label", {
          class: `live-domain-toggle${checked ? " is-checked" : ""}`
        }, inputEl, category);
        evState.toggles.set(category, { labelEl, inputEl });
        return labelEl;
      })
    );

    const toggleBtn = el("button", {
      class: "primary-button sm",
      type: "button",
      "aria-pressed": "false",
      text: "Start",
      on: {
        click: () => {
          if (evState.active) stopLiveEvents("idle");
          else startLiveEvents();
        }
      }
    });

    const clearBtn = el("button", {
      class: "ghost-button sm",
      type: "button",
      text: "Clear",
      on: { click: () => clearLiveEvents() }
    });

    const copyBtn = el("button", {
      class: "ghost-button sm",
      type: "button",
      text: "Copy SSE",
      on: {
        click: () => {
          copyText(buildLiveFullUrl(buildLiveEventsRelUrl()), "Copied Live OS Events SSE URL");
        }
      }
    });

    const listEl = el("div", {
      class: "live-events-list",
      role: "log",
      "aria-live": "polite"
    });
    const stageEl = el("div", { class: "live-events-stage" }, listEl);
    const footEl = el("div", { class: "live-panel-foot" });

    const panelEl = el("section", {
      class: "live-panel theme-events",
      "aria-label": "Live OS Events"
    },
      el("div", { class: "live-panel-head" },
        el("div", { class: "live-panel-title" },
          buildLivePanelIcon("events"),
          el("span", { text: "Live OS Events" }),
          el("span", { class: "live-panel-status" }, dotEl, statusEl)
        ),
        el("div", { class: "live-panel-controls" },
          toggleBtn,
          clearBtn,
          copyBtn
        ),
        togglesWrap
      ),
      stageEl,
      footEl
    );

    evState.panelEl = panelEl;
    evState.dotEl = dotEl;
    evState.statusEl = statusEl;
    evState.toggleBtn = toggleBtn;
    evState.clearBtn = clearBtn;
    evState.copyBtn = copyBtn;
    evState.listEl = listEl;
    evState.footEl = footEl;

    syncLiveEventsUi("idle");
    updateLiveEventsFoot();
    return panelEl;
  }

  // ---- Panel 5: Screen Preview — Nintendo DS Peek + Motion / Ambilight ----

  function sanitizeHexColor(raw) {
    const s = String(raw || "").trim().toLowerCase();
    if (/^#[0-9a-f]{6}$/.test(s)) return s;
    if (/^#[0-9a-f]{3}$/.test(s)) {
      return `#${s[1]}${s[1]}${s[2]}${s[2]}${s[3]}${s[3]}`;
    }
    return "";
  }

  function hexToRgbTriplet(hex) {
    const clean = sanitizeHexColor(hex);
    if (!clean) return "";
    const r = parseInt(clean.slice(1, 3), 16);
    const g = parseInt(clean.slice(3, 5), 16);
    const b = parseInt(clean.slice(5, 7), 16);
    return `${r}, ${g}, ${b}`;
  }

  function sanitizePreviewMime(mime) {
    const base = String(mime || "image/png").split(";")[0].trim().toLowerCase();
    if (base === "image/png" || base === "image/jpeg" || base === "image/webp") {
      return base;
    }
    return "image/png";
  }

  function sanitizePreviewDataUrl(mime, b64) {
    if (typeof b64 !== "string" || !b64) return "";
    const trimmed = b64.replace(/\s+/g, "");
    if (!trimmed || !/^[A-Za-z0-9+/=]+$/.test(trimmed)) return "";
    const safeMime = sanitizePreviewMime(mime);
    const dataUrl = `data:${safeMime};base64,${trimmed}`;
    if (!dataUrl.startsWith("data:image/") || !dataUrl.includes(";base64,")) return "";
    return dataUrl;
  }

  function formatMimeShort(mime) {
    const base = String(mime || "").split(";")[0].trim().toLowerCase();
    if (base === "image/jpeg") return "jpeg";
    if (base === "image/webp") return "webp";
    if (base === "image/png") return "png";
    return "";
  }

  function parseMultipartBoundary(contentType) {
    const raw = String(contentType || "");
    const m = raw.match(/boundary\s*=\s*(?:"([^"]+)"|([^;\s]+))/i);
    const found = (m && (m[1] || m[2]) || "").trim();
    if (!found) return "s2-frame";
    return found.startsWith("--") ? found.slice(2) : found;
  }

  function findSubarray(haystack, needle, fromIndex = 0) {
    const nLen = needle.length;
    const limit = haystack.length - nLen;
    if (nLen === 0 || limit < fromIndex) return -1;
    const first = needle[0];
    outer: for (let i = fromIndex; i <= limit; i++) {
      if (haystack[i] !== first) continue;
      for (let j = 1; j < nLen; j++) {
        if (haystack[i + j] !== needle[j]) continue outer;
      }
      return i;
    }
    return -1;
  }

  function parseMultipartHeaders(headerText) {
    const headers = Object.create(null);
    const lines = String(headerText || "").split(/\r?\n/);
    for (const line of lines) {
      const colon = line.indexOf(":");
      if (colon <= 0) continue;
      const key = line.slice(0, colon).trim().toLowerCase();
      const val = line.slice(colon + 1).trim();
      if (key) headers[key] = val;
    }
    return headers;
  }

  function clearLiveScreenCanvas(s) {
    if (s.canvasEl && s.canvasCtx) {
      if (s.canvasEl.width > 0 && s.canvasEl.height > 0) {
        s.canvasCtx.clearRect(0, 0, s.canvasEl.width, s.canvasEl.height);
      }
      s.canvasEl.hidden = true;
    }
  }

  function decodeLiveScreenBlob(blob, streamGen) {
    const s = liveState.screen;
    s.bitmapDecoding = true;
    window.createImageBitmap(blob)
      .then((bmp) => {
        try {
          if (
            streamGen !== s.streamGen ||
            !s.active ||
            document.visibilityState === "hidden" ||
            !s.canvasEl ||
            !s.canvasCtx
          ) {
            return;
          }
          const canvas = s.canvasEl;
          const ctx = s.canvasCtx;
          if (canvas.width !== bmp.width || canvas.height !== bmp.height) {
            canvas.width = bmp.width;
            canvas.height = bmp.height;
          }
          ctx.drawImage(bmp, 0, 0);
          if (!s.hasRenderedFrame) {
            s.hasRenderedFrame = true;
          }
          if (canvas.hidden) {
            canvas.hidden = false;
          }
          if (s.placeholderEl && !s.placeholderEl.hidden) {
            clearNode(s.placeholderEl);
            s.placeholderEl.hidden = true;
          }
        } finally {
          bmp.close();
        }
      })
      .catch(() => {
        // Ignore decode errors on truncated/aborted frames; next frame recovers cleanly.
      })
      .finally(() => {
        s.bitmapDecoding = false;
        if (s.queuedBlob && s.active && document.visibilityState !== "hidden") {
          const nextBlob = s.queuedBlob;
          s.queuedBlob = null;
          decodeLiveScreenBlob(nextBlob, s.streamGen);
        } else {
          s.queuedBlob = null;
        }
      });
  }

  function enqueueLiveScreenBlob(blob, streamGen) {
    const s = liveState.screen;
    if (!blob || streamGen !== s.streamGen || !s.active) return;
    if (document.visibilityState === "hidden") {
      s.queuedBlob = null;
      return;
    }
    if (s.bitmapDecoding) {
      s.queuedBlob = blob;
      return;
    }
    decodeLiveScreenBlob(blob, streamGen);
  }

  function revokeLiveScreenObjectUrls(s) {
    if (s.pendingObjectUrl) {
      URL.revokeObjectURL(s.pendingObjectUrl);
      s.pendingObjectUrl = null;
    }
    if (s.objectUrl) {
      URL.revokeObjectURL(s.objectUrl);
      s.objectUrl = null;
    }
  }

  function applyLiveScreenBlob(s, blob) {
    if (!s.imgEl) return;
    const nextUrl = URL.createObjectURL(blob);
    const stalePendingUrl = s.pendingObjectUrl;
    s.pendingObjectUrl = nextUrl;

    s.imgEl.onload = () => {
      if (s.pendingObjectUrl !== nextUrl) {
        return;
      }
      const prevDisplayedUrl = s.objectUrl;
      s.objectUrl = nextUrl;
      s.pendingObjectUrl = null;
      if (prevDisplayedUrl && prevDisplayedUrl !== nextUrl) {
        URL.revokeObjectURL(prevDisplayedUrl);
      }
    };
    s.imgEl.onerror = () => {
      if (s.pendingObjectUrl === nextUrl) {
        s.pendingObjectUrl = null;
        URL.revokeObjectURL(nextUrl);
      }
    };

    s.imgEl.setAttribute("src", nextUrl);
    s.hasRenderedFrame = true;
    if (s.imgEl.hidden) s.imgEl.hidden = false;

    if (stalePendingUrl && stalePendingUrl !== nextUrl && stalePendingUrl !== s.objectUrl) {
      URL.revokeObjectURL(stalePendingUrl);
    }
  }

  function fmtBytesCompact(bytes) {
    const n = Number(bytes || 0);
    if (!Number.isFinite(n) || n <= 0) return "0 B";
    if (n < 1024) return `${Math.round(n)} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${(n / (1024 * 1024)).toFixed(2)} MB`;
  }

  function getDisplayStreamPolicyRing() {
    const ps = liveMember === null ? state.policyState : livePeerPolicy;
    if (!ps?.policy) return "local";
    return displayedCeiling(ps, "system.display.capture", "stream");
  }

  function displayPolicyMessage() {
    const caller = state.policyState?.caller_ring;
    if (caller === "lan") return "Unverified connection. Use a verified Koi member connection for Mesh access.";
    return "Screen streaming is restricted by this host’s policy.";
  }

  function unavailableMonitorLabel() {
    if (liveState.monitorsPolicyDenied) return "Monitor access restricted";
    if (liveState.monitorsLoading) return "Checking displays…";
    if (liveState.monitorsError) return "Display query failed";
    return "No graphical display";
  }

  function isDisplayStreamBlockedByPolicy() {
    const ringOrder = { off: 0, local: 1, mesh: 2, lan: 3 };
    const ceiling = getDisplayStreamPolicyRing();
    const caller = liveMember === null ? String(state.policyState?.caller_ring || "local").toLowerCase() : "mesh";
    const ceilVal = ringOrder[ceiling] ?? 1;
    const callVal = ringOrder[caller] ?? 1;
    if (ceilVal === 0) return true;
    return callVal > ceilVal;
  }

  function isLiveScreenSourceFile() {
    return liveState.screen.sourceKind === "file";
  }

  function isLiveScreenStartable() {
    return isLiveScreenSourceFile() || isLiveScreenAvailable();
  }

  function isAudioOnlyFilePath(rawPath) {
    return LIVE_FILE_AUDIO_ONLY_RE.test(String(rawPath || "").trim());
  }

  function quoteS2FileToken(rawPath) {
    const trimmed = String(rawPath || "").trim();
    if (!trimmed.includes("'")) {
      return `'${trimmed}'`;
    }
    const escaped = trimmed.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
    return `"${escaped}"`;
  }

  function formatFileBasename(rawPath) {
    const trimmed = String(rawPath || "").trim().replace(/^file:\/\//i, "");
    if (!trimmed) return "";
    const parts = trimmed.split(/[\\/]/).filter(Boolean);
    return parts.length > 0 ? parts[parts.length - 1] : trimmed;
  }

  function renderEncoderStatValue(host, encoderName, displayLabel) {
    if (!host) return;
    clearNode(host);
    if (isHardwareEncoderName(encoderName)) {
      host.appendChild(buildHwBadgeEl());
      host.appendChild(el("span", { class: "live-ds-stat-text", text: `· ${displayLabel}` }));
      host.title = `HW · ${displayLabel}`;
    } else {
      host.appendChild(el("span", { class: "live-ds-stat-text", text: displayLabel }));
      host.title = displayLabel;
    }
  }

  function buildLiveScreenRelUrl() {
    const s = liveState.screen;
    if (s.sourceKind === "file") {
      const pathStr = String(s.filePath || "").trim();
      const cmdParts = [
        "watch",
        quoteS2FileToken(pathStr || "./clip.mkv"),
        `width=${s.width}`,
        `audio=${s.fileAudio ? "on" : "off"}`,
        `loop=${s.fileLoop ? "true" : "false"}`
      ];
      if (s.wire === "multipart") {
        if (s.mode && s.mode !== "rgb") {
          cmdParts.push(`mode=${s.mode}`);
        }
        cmdParts.push("as mjpeg");
      } else {
        cmdParts.push(`hw=${s.hw || "auto"}`);
        if (s.bitrate) {
          cmdParts.push(`bitrate=${s.bitrate}`);
        }
        cmdParts.push("as mp4");
      }
      return livePath(`/api/v1/s2?c=${encodeURIComponent(cmdParts.join(" "))}`);
    }

    const target = s.monitorId
      ? quoteShellArg(instancePath("display", s.monitorId) + ".capture")
      : "display.capture";

    if (s.wire === "mp4") {
      const cmdParts = [
        "watch",
        target,
        `width=${s.width}`,
        `every ${s.cadence}`,
        `hw=${s.hw || "auto"}`
      ];
      if (s.bitrate) {
        cmdParts.push(`bitrate=${s.bitrate}`);
      }
      if (s.withAudio) {
        cmdParts.push("+ playback.samples");
      }
      cmdParts.push("as mp4");
      return livePath(`/api/v1/s2?c=${encodeURIComponent(cmdParts.join(" "))}`);
    }

    const cmdParts = [
      "watch",
      target,
      `width=${s.width}`,
      `mode=${s.mode}`,
      `compression=${s.compression || "auto"}`,
      `every ${s.cadence}`
    ];
    if (s.motionGate) {
      cmdParts.push("where motion gt 0.01");
    }
    if (s.wire === "multipart") {
      cmdParts.push("as mjpeg");
    }
    return livePath(`/api/v1/s2?c=${encodeURIComponent(cmdParts.join(" "))}`);
  }

  function selectedLiveScreenMonitorLabel() {
    const s = liveState.screen;
    if (s.sourceKind === "file") {
      return formatFileBasename(s.filePath) || "Local file";
    }
    if (!isLiveScreenAvailable()) return "none";
    return s.monitorId || "Primary";
  }

  function updateLiveScreenPlaceholder() {
    const s = liveState.screen;
    const ph = s.placeholderEl;
    if (!ph) return;

    const isFile = s.sourceKind === "file";
    const startable = isLiveScreenStartable();

    if (!s.policyMessage && !s.warnMessage && startable && s.active && s.hasRenderedFrame) {
      if (!ph.hidden) {
        clearNode(ph);
        ph.hidden = true;
      }
      return;
    }

    clearNode(ph);

    if (s.policyMessage) {
      ph.className = "live-ds-placeholder is-policy";
      ph.hidden = false;
      ph.appendChild(el("span", { text: s.policyMessage }));
      ph.appendChild(el("button", {
        class: "link-button",
        type: "button",
        text: "Open Settings → Policy",
        on: {
          click: () => {
            navigate("settings");
            switchSettingsSection("policy");
          }
        }
      }));
      return;
    }

    if (s.warnMessage) {
      ph.className = "live-ds-placeholder is-warn";
      ph.hidden = false;
      ph.appendChild(el("span", { text: s.warnMessage }));
      return;
    }

    if (!startable) {
      ph.className = "live-ds-placeholder";
      ph.hidden = false;
      ph.appendChild(el("span", { text: unavailableMonitorLabel() }));
      return;
    }

    if (!s.active) {
      ph.className = "live-ds-placeholder";
      ph.hidden = false;
      ph.appendChild(el("span", {
        text: isFile
          ? "Stopped — local-only (system.file.read). Enter a local .mp4, .mkv, or .wav path and click Start."
          : s.wire === "mp4"
            ? "Click Start for a live H.264 MP4 stream."
            : "Click Start for a live screen preview."
      }));
      return;
    }

    if (!s.hasRenderedFrame) {
      ph.className = "live-ds-placeholder";
      ph.hidden = false;
      const fileTag = isFile ? (formatFileBasename(s.filePath) || "local file") : "";
      const hasAudio = isFile ? Boolean(s.fileAudio) : Boolean(s.withAudio);
      ph.appendChild(el("span", {
        text: isFile
          ? (s.wire === "multipart"
              ? `Streaming ${fileTag} via multipart/x-mixed-replace…`
              : `Connecting to ${fileTag} via video/mp4 (${hasAudio ? "H.264 + AAC" : "H.264"})…`)
          : s.wire === "mp4"
            ? (hasAudio
                ? "Connecting to video/mp4 (H.264 + AAC) stream…"
                : "Connecting to video/mp4 (H.264) stream…")
            : s.motionGate
              ? "Live · waiting for screen motion > 1%…"
              : s.wire === "multipart"
                ? "Connecting to multipart/x-mixed-replace stream…"
                : "Connecting to display.capture SSE stream…"
      }));
      return;
    }

    ph.hidden = true;
  }

  function renderLiveScreenMp4Telemetry() {
    const s = liveState.screen;
    if (!s.resStatEl) return;

    const isFile = s.sourceKind === "file";
    const audioOnlyFile = isFile && isAudioOnlyFilePath(s.filePath);
    const hasAudio = isFile ? Boolean(s.fileAudio) : Boolean(s.withAudio);

    const vw = Number(s.videoEl?.videoWidth || 0);
    const vh = Number(s.videoEl?.videoHeight || 0);
    const resLabel = audioOnlyFile
      ? (s.active ? "Audio only" : "Audio · idle")
      : vw > 0 && vh > 0
        ? `${vw}×${vh}`
        : `${s.width}px · ${s.active ? "connecting" : "idle"}`;
    s.resStatEl.textContent = resLabel;
    s.resStatEl.title = resLabel;

    if (s.encoderStatEl) {
      const fallbackEnc = audioOnlyFile ? "AAC" : (hasAudio ? "H.264 + AAC" : "H.264");
      const enc = s.mp4Encoder || fallbackEnc;
      const encLabel = s.active ? enc : `${enc} · idle`;
      renderEncoderStatValue(s.encoderStatEl, enc, encLabel);
    }
    if (s.modeStatEl) {
      const codecMode = audioOnlyFile ? "AAC audio" : (hasAudio ? "H.264 + AAC" : "H.264 video");
      const hwTag = s.hw && s.hw !== "auto" ? ` · hw=${s.hw}` : "";
      const brTag = s.bitrate ? ` · ${s.bitrate}` : "";
      s.modeStatEl.textContent = `${codecMode}${hwTag}${brTag}`;
    }
    if (s.wireStatEl) {
      s.wireStatEl.textContent = audioOnlyFile
        ? "video/mp4 (audio)"
        : hasAudio
          ? "video/mp4 + audio"
          : "video/mp4";
    }
    if (s.bytesStatEl) {
      s.bytesStatEl.textContent = s.mp4TotalBytes > 0
        ? `${fmtBytesCompact(s.mp4TotalBytes)} · MP4`
        : "—";
    }
    if (s.monStatEl) {
      s.monStatEl.textContent = selectedLiveScreenMonitorLabel();
    }
  }

  function renderLiveScreenTelemetry(frame, opts) {
    const s = liveState.screen;
    if (!s.motionValEl) return;

    if (!frame) {
      if (s.telemetryTimer) {
        clearTimeout(s.telemetryTimer);
        s.telemetryTimer = null;
      }
      s.lastTelemetryTs = 0;
      s.motionStrongEl = null;
      s.motionChangedNode = null;
      clearNode(s.motionValEl);
      s.motionValEl.textContent = "—";
      if (s.motionBarEl) {
        s.motionBarEl.style.width = "0%";
        s.motionBarEl.classList.remove("is-active");
      }
      if (s.swatchEl) {
        s.swatchEl.style.backgroundColor = "#17161b";
        s.swatchEl.style.boxShadow = "none";
      }
      if (s.hexEl) s.hexEl.textContent = "—";
      if (s.lumaValEl) s.lumaValEl.textContent = "Luma —";
      if (s.lumaBarEl) s.lumaBarEl.style.width = "0%";
      if (s.resStatEl) s.resStatEl.textContent = `${s.width}px · idle`;
      if (s.encoderStatEl) {
        const isFile = s.sourceKind === "file";
        const hasAudio = isFile ? Boolean(s.fileAudio) : Boolean(s.withAudio);
        const idleEnc = s.wire === "mp4"
          ? (hasAudio ? "H.264 + AAC · idle" : "H.264 · idle")
          : `${s.compression} · idle`;
        renderEncoderStatValue(s.encoderStatEl, "", idleEnc);
      }
      if (s.modeStatEl) {
        const isFile = s.sourceKind === "file";
        const hasAudio = isFile ? Boolean(s.fileAudio) : Boolean(s.withAudio);
        const hwTag = s.hw && s.hw !== "auto" ? ` · hw=${s.hw}` : "";
        const brTag = s.bitrate ? ` · ${s.bitrate}` : "";
        s.modeStatEl.textContent = s.wire === "mp4"
          ? `${hasAudio ? "H.264 + AAC" : "H.264 video"}${hwTag}${brTag}`
          : `${s.mode} · ${s.compression}`;
      }
      if (s.wireStatEl) {
        const isFile = s.sourceKind === "file";
        const hasAudio = isFile ? Boolean(s.fileAudio) : Boolean(s.withAudio);
        s.wireStatEl.textContent = s.wire === "multipart"
          ? "multipart/raw"
          : s.wire === "mp4"
            ? (hasAudio ? "video/mp4 + audio" : "video/mp4")
            : "sse/json";
      }
      if (s.bytesStatEl) s.bytesStatEl.textContent = "—";
      if (s.monStatEl) s.monStatEl.textContent = selectedLiveScreenMonitorLabel();
      if (s.panelEl) s.panelEl.style.removeProperty("--ds-ambient-rgb");
      if (s.viewportEl) s.viewportEl.style.removeProperty("--ds-ambient-rgb");
      return;
    }

    const now = performance.now();
    if (opts?.throttle && s.lastTelemetryTs > 0) {
      const elapsed = now - s.lastTelemetryTs;
      if (elapsed < LIVE_SCREEN_TELEMETRY_MIN_MS) {
        if (!s.telemetryTimer) {
          const gen = s.streamGen;
          s.telemetryTimer = setTimeout(() => {
            s.telemetryTimer = null;
            if (s.active && s.streamGen === gen && s.lastFrame) {
              renderLiveScreenTelemetry(s.lastFrame);
            }
          }, Math.max(1, Math.ceil(LIVE_SCREEN_TELEMETRY_MIN_MS - elapsed)));
        }
        return;
      }
    }
    if (s.telemetryTimer) {
      clearTimeout(s.telemetryTimer);
      s.telemetryTimer = null;
    }
    s.lastTelemetryTs = now;

    const motionRatio = Math.max(0, Math.min(1, Number(frame.motion) || 0));
    const motionPct = motionRatio * 100;
    const changedPct = Math.max(0, Math.min(100, Number(frame.changed_pct) || 0));
    const lumaRatio = Math.max(0, Math.min(1, Number(frame.luma) || 0));
    const lumaPct = lumaRatio * 100;
    const safeColor = sanitizeHexColor(frame.dominant_color);
    const rgbTriplet = hexToRgbTriplet(safeColor);

    if (!s.motionStrongEl || !s.motionChangedNode || s.motionStrongEl.parentNode !== s.motionValEl) {
      clearNode(s.motionValEl);
      s.motionStrongEl = el("strong");
      s.motionChangedNode = document.createTextNode("");
      s.motionValEl.appendChild(s.motionStrongEl);
      s.motionValEl.appendChild(s.motionChangedNode);
    }
    s.motionStrongEl.textContent = `${motionPct.toFixed(1)}%`;
    s.motionChangedNode.nodeValue = ` · ${changedPct.toFixed(1)}% pixels changed`;

    if (s.motionBarEl) {
      s.motionBarEl.style.width = `${Math.min(100, motionPct).toFixed(1)}%`;
      s.motionBarEl.classList.toggle("is-active", motionRatio > 0.01);
    }

    if (s.swatchEl) {
      s.swatchEl.style.backgroundColor = safeColor || "#17161b";
      s.swatchEl.style.boxShadow = rgbTriplet
        ? `0 0 14px rgba(${rgbTriplet}, 0.35)`
        : "none";
    }
    if (s.hexEl) s.hexEl.textContent = safeColor || "—";
    if (s.lumaValEl) s.lumaValEl.textContent = `Luma ${lumaPct.toFixed(1)}%`;
    if (s.lumaBarEl) s.lumaBarEl.style.width = `${lumaPct.toFixed(1)}%`;

    if (s.panelEl) {
      if (rgbTriplet) s.panelEl.style.setProperty("--ds-ambient-rgb", rgbTriplet);
      else s.panelEl.style.removeProperty("--ds-ambient-rgb");
    }
    if (s.viewportEl) {
      if (rgbTriplet) s.viewportEl.style.setProperty("--ds-ambient-rgb", rgbTriplet);
      else s.viewportEl.style.removeProperty("--ds-ambient-rgb");
    }

    if (s.resStatEl) {
      const w = Number(frame.width || 0);
      const h = Number(frame.height || 0);
      const nw = Number(frame.native_width || 0);
      const nh = Number(frame.native_height || 0);
      const resLabel = w && h
        ? (nw && nh ? `${w}×${h} (native ${nw}×${nh})` : `${w}×${h}`)
        : `${s.width}px`;
      s.resStatEl.textContent = resLabel;
      s.resStatEl.title = resLabel;
    }
    if (s.encoderStatEl) {
      const encLabel = String(frame.encoder || "").trim() || `${s.compression}`;
      renderEncoderStatValue(s.encoderStatEl, encLabel, encLabel);
    }
    if (s.modeStatEl) {
      s.modeStatEl.textContent = `${String(frame.mode || s.mode)} · ${s.compression}`;
    }
    if (s.wireStatEl) {
      s.wireStatEl.textContent = s.wire === "multipart" ? "multipart/raw" : "sse/json";
    }
    if (s.bytesStatEl) {
      const mimeTag = formatMimeShort(frame.mime);
      const sizeStr = fmtBytesCompact(frame.bytes);
      s.bytesStatEl.textContent = mimeTag ? `${sizeStr} · ${mimeTag}` : sizeStr;
    }
    if (s.monStatEl) s.monStatEl.textContent = String(frame.monitor_id || selectedLiveScreenMonitorLabel());
  }

  function syncLiveScreenUi(statusLabel) {
    const s = liveState.screen;
    const active = s.active;
    const label = statusLabel || (active ? "live" : "idle");
    s.statusLabel = label;

    if (s.panelEl) s.panelEl.classList.toggle("is-live", active);
    if (s.viewportEl) s.viewportEl.classList.toggle("is-live", active);
    if (s.dotEl) {
      const tone = active
        ? "live"
        : (label === "restricted" || label === "unavailable")
          ? "warn"
          : label === "error"
            ? "crit"
            : "muted";
      s.dotEl.className = `status-dot ${tone}`;
    }
    if (s.statusEl) s.statusEl.textContent = label;
    const isFile = s.sourceKind === "file";
    const startable = isLiveScreenStartable();
    const isMp4 = s.wire === "mp4";
    if (s.panelSubEl) {
      s.panelSubEl.textContent = isFile ? "file.media" : "display.capture";
    }
    if (s.monLabelEl) {
      s.monLabelEl.textContent = isFile ? "Source" : "Monitor";
    }
    if (s.toggleBtn) {
      s.toggleBtn.disabled = !startable;
      s.toggleBtn.className = active ? "ghost-button sm" : "primary-button sm";
      s.toggleBtn.textContent = active ? "Stop" : "Start";
      s.toggleBtn.setAttribute("aria-pressed", String(active));
      s.toggleBtn.title = startable ? "" : unavailableMonitorLabel();
    }
    if (s.copyBtn) {
      s.copyBtn.disabled = !startable;
      if (s.wire === "multipart") {
        s.copyBtn.textContent = "Copy MJPEG URL";
        s.copyBtn.title = "Copy raw multipart/x-mixed-replace URL for <img src>, OBS, or Home Assistant";
      } else if (isMp4) {
        s.copyBtn.textContent = "Copy MP4 URL";
        s.copyBtn.title = "Copy live fragmented MP4 (H.264) stream URL for <video>, VLC, ffplay, or OBS";
      } else {
        s.copyBtn.textContent = "Copy SSE";
        s.copyBtn.title = "Copy Server-Sent Events stream URL";
      }
    }
    if (s.wireSelect) {
      for (const opt of s.wireSelect.options) {
        if (opt.value === "sse") {
          opt.disabled = isFile;
        }
      }
    }
    if (s.modeSelect) {
      s.modeSelect.hidden = isMp4;
      s.modeSelect.disabled = isMp4;
    }
    if (s.compressionSelect) {
      s.compressionSelect.hidden = isMp4 || isFile;
      s.compressionSelect.disabled = isMp4 || isFile;
    }
    if (s.hwSelect) {
      s.hwSelect.hidden = !isMp4;
      s.hwSelect.disabled = !isMp4;
      s.hwSelect.value = s.hw || "auto";
    }
    if (s.bitrateSelect) {
      s.bitrateSelect.hidden = !isMp4;
      s.bitrateSelect.disabled = !isMp4;
      s.bitrateSelect.value = s.bitrate || "";
    }
    if (s.cadenceSelect) {
      s.cadenceSelect.hidden = isFile;
      s.cadenceSelect.disabled = isFile;
    }
    if (s.motionLabel) {
      s.motionLabel.hidden = isMp4 || isFile;
      s.motionLabel.classList.toggle("is-checked", Boolean(s.motionGate));
    }
    if (s.motionInput) {
      s.motionInput.disabled = isMp4 || isFile;
      s.motionInput.checked = Boolean(s.motionGate);
    }
    if (s.audioLabel) {
      s.audioLabel.hidden = !isMp4 || isFile;
      s.audioLabel.classList.toggle("is-checked", Boolean(s.withAudio));
    }
    if (s.audioInput) {
      s.audioInput.disabled = !isMp4 || isFile;
      s.audioInput.checked = Boolean(s.withAudio);
    }
    if (s.fileRowEl) {
      s.fileRowEl.hidden = !isFile;
    }
    if (s.fileAudioLabel) {
      s.fileAudioLabel.classList.toggle("is-checked", Boolean(s.fileAudio));
    }
    if (s.fileAudioInput) {
      s.fileAudioInput.checked = Boolean(s.fileAudio);
    }
    if (s.fileLoopLabel) {
      s.fileLoopLabel.classList.toggle("is-checked", Boolean(s.fileLoop));
    }
    if (s.fileLoopInput) {
      s.fileLoopInput.checked = Boolean(s.fileLoop);
    }
    updateLiveScreenPlaceholder();
  }

  function updateLiveScreenFoot() {
    const s = liveState.screen;
    const host = s.footEl;
    if (!host) return;
    s.lastFootTs = performance.now();
    clearNode(host);

    const isFile = s.sourceKind === "file";
    const ring = isFile ? "local" : getDisplayStreamPolicyRing();
    const policySpan = el("span", {
      class: "live-foot-policy-ring",
      dataset: { ring },
      text: isFile ? "policy: local (file.read)" : `policy: ${ring}`
    });

    if (s.policyMessage || s.warnMessage) {
      host.appendChild(el("span", { class: "live-foot-policy", text: s.policyMessage || s.warnMessage }));
      host.appendChild(el("span", { class: "live-foot-rate", text: "0.0 fps · 0.0 KB/s · 0 frames" }));
      return;
    }

    if (!isLiveScreenStartable()) {
      host.appendChild(el("span", null, unavailableMonitorLabel() + " · ", policySpan));
      host.appendChild(el("span", { class: "live-foot-rate", text: "idle" }));
      return;
    }

    const cadenceText = /hz$/i.test(s.cadence)
      ? s.cadence.replace(/hz$/i, " Hz")
      : `every ${s.cadence}`;
    const hasAudio = isFile ? Boolean(s.fileAudio) : Boolean(s.withAudio);
    const hwPart = s.hw && s.hw !== "auto" ? ` · hw=${s.hw}` : "";
    const brPart = s.bitrate ? ` · ${s.bitrate}` : "";

    if (!s.active) {
      const idleDesc = isFile
        ? `Idle · 0% CPU · ${formatFileBasename(s.filePath) || "local file"} · ${s.width}px${s.wire === "mp4" ? `${hwPart}${brPart} · mp4` : " · mjpeg"}${s.fileLoop ? " · loop" : ""} · `
        : s.wire === "mp4"
          ? `Idle · 0% CPU · ${s.width}px · H.264${hasAudio ? " + AAC" : ""}${hwPart}${brPart} · mp4 · ${cadenceText} · `
          : `Idle · 0% CPU · ${s.width}px ${s.mode} · ${s.compression} · ${s.wire} · ${cadenceText} · `;
      host.appendChild(el("span", { class: "live-foot-meta" }, idleDesc, policySpan));
      host.appendChild(el("span", { class: "live-foot-rate", text: "0.0 fps · 0.0 KB/s · 0 frames" }));
      return;
    }

    const leftMeta = el("span", { class: "live-foot-meta" });
    if (s.wire === "mp4") {
      const vw = Number(s.videoEl?.videoWidth || 0);
      const vh = Number(s.videoEl?.videoHeight || 0);
      const resStr = vw > 0 && vh > 0
        ? `${vw}×${vh}`
        : (isFile && isAudioOnlyFilePath(s.filePath) ? "audio" : `${s.width}px`);
      const encStr = s.mp4Encoder || (hasAudio ? "H.264 + AAC" : "H.264");
      leftMeta.appendChild(document.createTextNode(`Streaming ${resStr} · `));
      if (isHardwareEncoderName(encStr)) {
        leftMeta.appendChild(buildHwBadgeEl());
        leftMeta.appendChild(document.createTextNode(` · ${encStr}`));
      } else {
        leftMeta.appendChild(document.createTextNode(encStr));
      }
      const tailParts = [];
      if (hasAudio && !isFile) tailParts.push("+ audio");
      if (isFile && s.fileLoop) tailParts.push("loop");
      if (s.bitrate) tailParts.push(s.bitrate);
      tailParts.push("mp4");
      if (!isFile) tailParts.push(cadenceText);
      leftMeta.appendChild(document.createTextNode(` · ${tailParts.join(" · ")} · `));
      leftMeta.appendChild(policySpan);
    } else {
      const leftPrefix = isFile
        ? `Streaming ${formatFileBasename(s.filePath) || "local file"} · ${s.width}px · mjpeg${s.fileLoop ? " · loop" : ""} · `
        : s.motionGate
          ? `Motion > 1% gate · ${s.compression} · ${s.wire} · ${cadenceText} · `
          : `Streaming ${s.width}px ${s.mode} · ${s.compression} · ${s.wire} · ${cadenceText} · `;
      leftMeta.appendChild(document.createTextNode(leftPrefix));
      leftMeta.appendChild(policySpan);
    }
    host.appendChild(leftMeta);
    host.appendChild(el("span", {
      class: "live-foot-rate",
      text: `${s.fps.toFixed(1)} fps · ${s.kbps.toFixed(1)} KB/s · ${s.framesTotal} ${s.framesTotal === 1 ? "frame" : "frames"}`
    }));
  }

  function populateLiveScreenMonitors() {
    const s = liveState.screen;
    const sel = s.monitorSelect;
    if (!sel) return;
    clearNode(sel);

    sel.disabled = false;
    const opts = [];
    if (isLiveScreenAvailable()) {
      opts.push({ value: "", label: "Primary" });
      for (const m of liveState.monitors) {
        const dims = m.width && m.height ? ` (${m.width}×${m.height})` : "";
        opts.push({
          value: String(m.id),
          label: `${m.id}${dims}`
        });
      }
    } else {
      opts.push({ value: "", label: unavailableMonitorLabel() });
    }
    opts.push({
      value: LIVE_SCREEN_FILE_VALUE,
      label: "Local file (.mp4 / .mkv / .wav)"
    });

    if (s.sourceKind !== "file" && !opts.some((o) => o.value === s.monitorId)) {
      s.monitorId = "";
    }
    const currentVal = s.sourceKind === "file" ? LIVE_SCREEN_FILE_VALUE : s.monitorId;
    for (const o of opts) {
      sel.appendChild(el("option", {
        value: o.value,
        selected: o.value === currentVal ? true : undefined,
        text: o.label
      }));
    }
    sel.value = currentVal;

    syncLiveScreenUi(s.statusLabel);
    renderLiveScreenTelemetry(s.lastFrame);
    updateLiveScreenFoot();
  }

  function teardownLiveScreenVideo(s) {
    if (s.sourceBuffer) {
      s.sourceBuffer.onupdateend = null;
      s.sourceBuffer.onerror = null;
      s.sourceBuffer = null;
    }
    if (s.mediaSource) {
      try {
        if (s.mediaSource.readyState === "open") {
          s.mediaSource.endOfStream();
        }
      } catch (_) {
        // Ignore endOfStream errors during teardown
      }
      s.mediaSource = null;
    }
    if (s.videoEl) {
      s.videoEl.onloadedmetadata = null;
      s.videoEl.onloadeddata = null;
      s.videoEl.onplaying = null;
      s.videoEl.onresize = null;
      s.videoEl.onerror = null;
      try {
        s.videoEl.pause();
      } catch (_) {
        // Ignore pause errors
      }
      s.videoEl.removeAttribute("src");
      try {
        s.videoEl.load();
      } catch (_) {
        // Detach media pipeline cleanly
      }
      s.videoEl.muted = true;
      s.videoEl.hidden = true;
    }
    if (s.mediaSourceUrl) {
      URL.revokeObjectURL(s.mediaSourceUrl);
      s.mediaSourceUrl = null;
    }
  }

  function stopLiveScreen(statusLabel = "idle", policyMsg = "", warnMsg = "") {
    const s = liveState.screen;
    s.streamGen += 1;
    s.queuedBlob = null;
    if (s.abortCtrl) {
      s.abortCtrl.abort();
      s.abortCtrl = null;
    }
    if (s.es) {
      s.es.close();
      s.es = null;
    }
    if (s.telemetryTimer) {
      clearTimeout(s.telemetryTimer);
      s.telemetryTimer = null;
    }
    const wasActive = s.active;
    s.active = false;
    s.policyMessage = policyMsg;
    s.warnMessage = warnMsg;
    s.lastFrame = null;
    s.hasRenderedFrame = false;
    s.lastTelemetryTs = 0;
    s.lastFootTs = 0;
    s.framesInWindow = 0;
    s.bytesInWindow = 0;
    s.fps = 0;
    s.kbps = 0;
    s.mp4Encoder = "";
    s.mp4TotalBytes = 0;
    s.mp4ChunksTotal = 0;
    s.mp4LastDecodedFrames = 0;

    clearLiveScreenCanvas(s);
    if (s.imgEl) {
      s.imgEl.onload = null;
      s.imgEl.onerror = null;
      s.imgEl.removeAttribute("src");
      s.imgEl.hidden = true;
    }
    teardownLiveScreenVideo(s);
    revokeLiveScreenObjectUrls(s);
    renderLiveScreenTelemetry(null);
    syncLiveScreenUi(statusLabel);
    updateLiveScreenFoot();
    syncLiveStatsTimer();

    if (wasActive) {
      updateLampAndRibbon();
    }
  }

  async function startLiveScreenMp4(url, gen, ctrl) {
    const s = liveState.screen;
    const video = s.videoEl;
    if (!video) {
      stopLiveScreen("error", "", "Video element unavailable");
      return;
    }

    let reader = null;
    let mp4AutoStarted = false;
    let drainResolve = null;

    const wakeDrain = () => {
      if (drainResolve) {
        const fn = drainResolve;
        drainResolve = null;
        fn();
      }
    };

    const isFile = s.sourceKind === "file";
    const isAudioOnly = isFile && isAudioOnlyFilePath(s.filePath);
    const hasAudioTrack = isFile ? Boolean(s.fileAudio) : Boolean(s.withAudio);
    const policyDeniedMsg = isFile
      ? "Local-only stream — system.file.read is strictly local"
      : displayPolicyMessage();

    const wireVideoEvents = () => {
      const onVideoReady = () => {
        if (s.streamGen !== gen || !s.active) return;
        if ((video.videoWidth > 0 && video.videoHeight > 0) || (isAudioOnly && video.readyState >= 1)) {
          s.hasRenderedFrame = true;
          updateLiveScreenPlaceholder();
        }
        renderLiveScreenMp4Telemetry();
        if ((performance.now() - s.lastFootTs) >= LIVE_SCREEN_FOOT_MIN_MS || s.lastFootTs === 0) {
          updateLiveScreenFoot();
        }
      };

      video.onloadedmetadata = onVideoReady;
      video.onloadeddata = () => {
        onVideoReady();
        if (!mp4AutoStarted && video.paused) {
          mp4AutoStarted = true;
          video.play().catch(() => {});
        }
      };
      video.onplaying = () => {
        mp4AutoStarted = true;
        onVideoReady();
      };
      video.onresize = onVideoReady;
      video.onerror = () => {
        if (s.streamGen !== gen || !s.active) return;
        const code = video.error?.code;
        if (!code) return;
        stopLiveScreen("unavailable", "", "Browser could not decode the H.264 MP4 stream");
      };
    };

    try {
      const res = await fetch(url, {
        signal: ctrl.signal,
        cache: "no-store",
        headers: {
          Accept: "video/mp4, */*"
        }
      });

      if (s.streamGen !== gen || !s.active) return;

      if (!res.ok) {
        let msg = `MP4 stream failed (HTTP ${res.status})`;
        let kind = "";
        try {
          const parsed = await res.json();
          msg = parsed?.error || parsed?.message || msg;
          kind = parsed?.kind || parsed?.code || "";
        } catch (_) {
          // Non-JSON error body
        }
        if (s.streamGen !== gen || !s.active) return;
        if (res.status === 403 || isPolicyDenialError(msg, kind)) {
          stopLiveScreen("restricted", policyDeniedMsg);
        } else if (
          res.status === 501 ||
          res.status === 400 ||
          res.status === 404 ||
          String(kind).toLowerCase().includes("unavailable") ||
          String(kind).toLowerCase().includes("unsupported")
        ) {
          stopLiveScreen("unavailable", "", msg);
        } else {
          stopLiveScreen("error", "", msg);
          showToast(msg, true);
        }
        return;
      }

      const encoderHeader = String(res.headers.get("X-S2-Encoder") || "").trim();
      s.mp4Encoder = encoderHeader || (isAudioOnly ? "windows/mf-aac" : (hasAudioTrack ? "windows/mf-h264+windows/mf-aac" : "windows/mf-h264"));
      renderLiveScreenMp4Telemetry();
      updateLiveScreenFoot();

      const mimeCandidates = isAudioOnly
        ? [
            'video/mp4; codecs="mp4a.40.2"',
            'audio/mp4; codecs="mp4a.40.2"'
          ]
        : hasAudioTrack
          ? [
              'video/mp4; codecs="avc1.4d401f, mp4a.40.2"',
              'video/mp4; codecs="avc1.42e01e, mp4a.40.2"'
            ]
          : [
              'video/mp4; codecs="avc1.4d401f"',
              'video/mp4; codecs="avc1.42e01e"'
            ];
      const hasMse = typeof window.MediaSource === "function"
        && typeof window.MediaSource.isTypeSupported === "function";
      const supportedMime = hasMse
        ? (mimeCandidates.find((m) => window.MediaSource.isTypeSupported(m)) || "")
        : "";

      // Graceful fallback to direct <video src> if MediaSource / ReadableStream is unavailable
      if (!supportedMime || !res.body || typeof res.body.getReader !== "function") {
        if (res.body && typeof res.body.cancel === "function") {
          res.body.cancel().catch(() => {});
        }
        if (s.streamGen !== gen || !s.active) return;
        wireVideoEvents();
        video.muted = true;
        video.hidden = false;
        video.src = url;
        video.play().catch(() => {});
        return;
      }

      const ms = new window.MediaSource();
      const msUrl = URL.createObjectURL(ms);
      s.mediaSource = ms;
      s.mediaSourceUrl = msUrl;

      wireVideoEvents();

      const sourceOpenPromise = new Promise((resolve, reject) => {
        const onAbort = () => reject(new DOMException("Aborted", "AbortError"));
        if (ctrl.signal.aborted) {
          onAbort();
          return;
        }
        ctrl.signal.addEventListener("abort", onAbort, { once: true });
        ms.addEventListener("sourceopen", () => {
          ctrl.signal.removeEventListener("abort", onAbort);
          resolve();
        }, { once: true });
      });

      video.muted = true;
      video.hidden = false;
      video.src = msUrl;

      await sourceOpenPromise;
      if (s.streamGen !== gen || !s.active || s.mediaSource !== ms) return;

      const sb = ms.addSourceBuffer(supportedMime);
      try {
        sb.mode = "segments";
      } catch (_) {
        // Default mode is acceptable if segments mode is read-only
      }
      s.sourceBuffer = sb;

      const queue = [];
      let queueBytes = 0;
      let streamEnded = false;
      let fatalMse = false;

      const takeCoalescedChunk = () => {
        if (queue.length === 0) return null;
        if (queue.length === 1) {
          const only = queue.shift();
          queueBytes -= only.byteLength;
          return only;
        }
        let total = 0;
        let count = 0;
        while (count < queue.length && (total === 0 || total + queue[count].byteLength <= 512 * 1024)) {
          total += queue[count].byteLength;
          count += 1;
        }
        const merged = new Uint8Array(total);
        let offset = 0;
        for (let i = 0; i < count; i += 1) {
          const part = queue.shift();
          merged.set(part, offset);
          offset += part.byteLength;
          queueBytes -= part.byteLength;
        }
        return merged;
      };

      const pumpQueue = () => {
        if (fatalMse || s.streamGen !== gen || !s.active || s.sourceBuffer !== sb || s.mediaSource !== ms) {
          wakeDrain();
          return;
        }
        if (sb.updating) return;

        // Trim old buffer behind currentTime - 2s whenever buffered window > 5s
        try {
          if (sb.buffered && sb.buffered.length > 0) {
            const start = sb.buffered.start(0);
            const end = sb.buffered.end(sb.buffered.length - 1);
            const ct = Number(video.currentTime || 0);
            if ((end - start) > 5 && (ct - start) > 2.5) {
              const removeEnd = Math.max(start + 0.1, ct - 2);
              if (removeEnd > start) {
                sb.remove(start, removeEnd);
                return;
              }
            }
          }
        } catch (_) {
          // Proceed to append if trim fails transiently
        }

        if (queue.length > 0) {
          const nextChunk = takeCoalescedChunk();
          if (queueBytes < 2 * 1024 * 1024) {
            wakeDrain();
          }
          if (!nextChunk || nextChunk.byteLength === 0) {
            pumpQueue();
            return;
          }
          try {
            sb.appendBuffer(nextChunk);
            return;
          } catch (err) {
            if (err?.name === "QuotaExceededError" && sb.buffered && sb.buffered.length > 0) {
              queue.unshift(nextChunk);
              queueBytes += nextChunk.byteLength;
              const start = sb.buffered.start(0);
              const ct = Number(video.currentTime || 0);
              const removeEnd = Math.max(start + 0.5, ct - 1);
              try {
                sb.remove(start, removeEnd);
                return;
              } catch (_) {
                // Fall through to fatal error handling
              }
            }
            fatalMse = true;
            wakeDrain();
            if (s.streamGen === gen && s.active) {
              stopLiveScreen("unavailable", "", `MP4 MediaSource error: ${err?.message || "append failed"}`);
            }
            return;
          }
        }

        if (streamEnded) {
          try {
            if (ms.readyState === "open") {
              ms.endOfStream();
            }
          } catch (_) {
            // Ignore endOfStream errors
          }
        }
      };

      sb.onupdateend = () => {
        if (s.streamGen !== gen || !s.active || s.sourceBuffer !== sb) {
          wakeDrain();
          return;
        }
        try {
          if (sb.buffered && sb.buffered.length > 0) {
            const liveEnd = sb.buffered.end(sb.buffered.length - 1);
            if (!mp4AutoStarted && video.readyState >= 2) {
              mp4AutoStarted = true;
              if (liveEnd > 0.3 && video.currentTime < liveEnd - 0.3) {
                video.currentTime = Math.max(0, liveEnd - 0.1);
              }
              video.play().catch(() => {});
            } else if (!video.paused && (liveEnd - video.currentTime) > 1.5) {
              video.currentTime = Math.max(0, liveEnd - 0.15);
            }
          }
        } catch (_) {
          // Ignore seek/buffered edge errors
        }
        pumpQueue();
      };

      sb.onerror = () => {
        if (fatalMse || s.streamGen !== gen || !s.active) return;
        fatalMse = true;
        wakeDrain();
        stopLiveScreen("unavailable", "", "MP4 MediaSource buffer error");
      };

      const waitForDrain = () => new Promise((resolve) => {
        if (queueBytes < 2 * 1024 * 1024 || fatalMse || ctrl.signal.aborted || s.streamGen !== gen || !s.active) {
          resolve();
          return;
        }
        drainResolve = resolve;
        ctrl.signal.addEventListener("abort", wakeDrain, { once: true });
      });

      reader = res.body.getReader();

      while (!fatalMse && s.streamGen === gen && s.active) {
        if (queueBytes >= 6 * 1024 * 1024) {
          await waitForDrain();
          if (fatalMse || s.streamGen !== gen || !s.active) break;
        }

        const { value, done } = await reader.read();
        if (fatalMse || s.streamGen !== gen || !s.active) break;

        if (value && value.byteLength > 0) {
          s.bytesInWindow += value.byteLength;
          s.mp4TotalBytes += value.byteLength;
          s.mp4ChunksTotal += 1;
          queue.push(value);
          queueBytes += value.byteLength;
          pumpQueue();

          if ((performance.now() - s.lastTelemetryTs) >= 250) {
            s.lastTelemetryTs = performance.now();
            renderLiveScreenMp4Telemetry();
          }
        }

        if (done) {
          streamEnded = true;
          pumpQueue();
          break;
        }
      }

      if (!fatalMse && s.streamGen === gen && s.active) {
        stopLiveScreen("idle");
      }
    } catch (err) {
      if (err?.name === "AbortError" || s.streamGen !== gen || !s.active) {
        return;
      }
      if (s.mp4TotalBytes === 0 && !isFile && isDisplayStreamBlockedByPolicy()) {
        stopLiveScreen("restricted", policyDeniedMsg);
      } else {
        stopLiveScreen("error", "", "MP4 stream disconnected");
        showToast("MP4 stream disconnected", true);
      }
    } finally {
      wakeDrain();
      if (reader) {
        reader.cancel().catch(() => {});
      }
      if (s.abortCtrl === ctrl) {
        s.abortCtrl = null;
      }
    }
  }

  async function startLiveScreenMultipart(url, gen, ctrl) {
    const s = liveState.screen;
    let reader = null;
    try {
      const res = await fetch(url, {
        signal: ctrl.signal,
        cache: "no-store",
        headers: {
          Accept: "multipart/x-mixed-replace, */*"
        }
      });

      if (s.streamGen !== gen || !s.active) return;

      if (!res.ok) {
        let msg = `Screen preview stream failed (HTTP ${res.status})`;
        let kind = "";
        try {
          const parsed = await res.json();
          msg = parsed?.error || parsed?.message || msg;
          kind = parsed?.kind || parsed?.code || "";
        } catch (_) {
          // Non-JSON error body
        }
        if (s.streamGen !== gen || !s.active) return;
        if (res.status === 403 || isPolicyDenialError(msg, kind)) {
          stopLiveScreen(
            "restricted",
            s.sourceKind === "file"
              ? "Local-only stream — system.file.read is strictly local"
              : displayPolicyMessage()
          );
        } else {
          stopLiveScreen("error", "", msg);
          showToast(msg, true);
        }
        return;
      }

      if (!res.body || typeof res.body.getReader !== "function") {
        stopLiveScreen("error", "");
        showToast("Browser ReadableStream unavailable for multipart preview", true);
        return;
      }

      const boundary = parseMultipartBoundary(res.headers.get("content-type"));
      const textEncoder = new TextEncoder();
      const headerDecoder = new TextDecoder("utf-8");
      const boundaryNeedle = textEncoder.encode(`--${boundary}`);
      const headerEndNeedle = new Uint8Array([0x0d, 0x0a, 0x0d, 0x0a]);

      let buf = new Uint8Array(0);
      let head = 0;
      let tail = 0;

      const appendChunk = (chunk) => {
        const avail = tail - head;
        const needed = avail + chunk.byteLength;
        if (tail + chunk.byteLength > buf.length) {
          if (needed <= buf.length) {
            buf.copyWithin(0, head, tail);
            head = 0;
            tail = avail;
          } else {
            let nextCap = buf.length > 0 ? buf.length : 16384;
            while (nextCap < needed) nextCap *= 2;
            const next = new Uint8Array(nextCap);
            if (avail > 0) next.set(buf.subarray(head, tail), 0);
            buf = next;
            head = 0;
            tail = avail;
          }
        }
        buf.set(chunk, tail);
        tail += chunk.byteLength;
      };

      const consumeBytes = (n) => {
        head += n;
        if (head >= tail) {
          head = 0;
          tail = 0;
          if (buf.length > 512 * 1024) {
            buf = new Uint8Array(0);
          }
        }
      };

      const numHeader = (headers, key, fallback = 0) => {
        const raw = headers[key];
        if (raw === undefined || raw === "") return fallback;
        const n = Number(raw);
        return Number.isFinite(n) ? n : fallback;
      };

      const dispatchBinaryFrame = (headers, frameBytes, fallbackSeq) => {
        if (s.streamGen !== gen || !s.active) return;
        if (!frameBytes || frameBytes.byteLength === 0) return;

        const safeMime = sanitizePreviewMime(headers["content-type"]);
        const hadFrame = Boolean(s.lastFrame);

        const frame = {
          seq: numHeader(headers, "x-s2-seq", fallbackSeq),
          monitor_id: headers["x-s2-monitor"] || selectedLiveScreenMonitorLabel(),
          width: numHeader(headers, "x-s2-width", s.width),
          height: numHeader(headers, "x-s2-height", 0),
          native_width: numHeader(headers, "x-s2-native-width", 0),
          native_height: numHeader(headers, "x-s2-native-height", 0),
          mode: headers["x-s2-mode"] || s.mode,
          encoder: headers["x-s2-encoder"] || "",
          mime: safeMime,
          bytes: frameBytes.byteLength,
          motion: numHeader(headers, "x-s2-motion", 0),
          changed_pct: numHeader(headers, "x-s2-changed-pct", 0),
          luma: numHeader(headers, "x-s2-luma", 0),
          dominant_color: headers["x-s2-dominant-color"] || ""
        };

        s.lastFrame = frame;
        if (document.visibilityState !== "hidden") {
          const blob = new Blob([frameBytes], { type: safeMime });
          if (typeof window.createImageBitmap === "function" && s.canvasEl && s.canvasCtx) {
            enqueueLiveScreenBlob(blob, gen);
          } else {
            applyLiveScreenBlob(s, blob);
            updateLiveScreenPlaceholder();
          }
          renderLiveScreenTelemetry(frame, { throttle: true });
          if (!hadFrame || (performance.now() - s.lastFootTs) >= LIVE_SCREEN_FOOT_MIN_MS) {
            updateLiveScreenFoot();
          }
        } else {
          s.queuedBlob = null;
        }
      };

      reader = res.body.getReader();
      let streamClosed = false;

      while (!streamClosed && s.streamGen === gen && s.active) {
        const { value, done } = await reader.read();
        if (s.streamGen !== gen || !s.active) break;

        if (value && value.byteLength > 0) {
          s.bytesInWindow += value.byteLength;
          appendChunk(value);

          let latestFrame = null;

          while (s.streamGen === gen && s.active) {
            const view = buf.subarray(head, tail);
            const bIdx = findSubarray(view, boundaryNeedle, 0);
            if (bIdx === -1) {
              if (view.length > boundaryNeedle.length) {
                consumeBytes(view.length - boundaryNeedle.length);
              }
              break;
            }
            if (bIdx > 0) {
              consumeBytes(bIdx);
              continue;
            }

            let afterB = boundaryNeedle.length;
            if (view.length < afterB + 2) break;

            // Closing boundary: --<boundary>--
            if (view[afterB] === 0x2d && view[afterB + 1] === 0x2d) {
              streamClosed = true;
              break;
            }

            if (view[afterB] === 0x0d && view[afterB + 1] === 0x0a) {
              afterB += 2;
            } else if (view[afterB] === 0x0a) {
              afterB += 1;
            } else {
              consumeBytes(1);
              continue;
            }

            let hdrEnd = -1;
            let sepLen = 4;
            if (view.length >= afterB + 2 && view[afterB] === 0x0d && view[afterB + 1] === 0x0a) {
              hdrEnd = afterB;
              sepLen = 2;
            } else {
              hdrEnd = findSubarray(view, headerEndNeedle, afterB);
            }

            if (hdrEnd === -1) {
              if (view.length - afterB > 65536) {
                consumeBytes(afterB);
                continue;
              }
              break;
            }

            const headerText = headerDecoder.decode(view.subarray(afterB, hdrEnd));
            const headers = parseMultipartHeaders(headerText);
            const bodyStart = hdrEnd + sepLen;
            const clRaw = headers["content-length"];
            const contentLength = clRaw !== undefined ? Number.parseInt(clRaw, 10) : NaN;

            if (Number.isFinite(contentLength) && contentLength >= 0) {
              if (view.length < bodyStart + contentLength) break;
              if (contentLength > 0) {
                s.framesInWindow += 1;
                s.framesTotal += 1;
                latestFrame = {
                  headers,
                  bufRef: buf,
                  start: head + bodyStart,
                  end: head + bodyStart + contentLength,
                  seq: s.framesTotal
                };
              }
              let advance = bodyStart + contentLength;
              if (advance + 2 <= view.length && view[advance] === 0x0d && view[advance + 1] === 0x0a) {
                advance += 2;
              }
              consumeBytes(advance);
            } else {
              const nextB = findSubarray(view, boundaryNeedle, bodyStart);
              if (nextB === -1) break;
              let bodyEnd = nextB;
              if (bodyEnd >= bodyStart + 2 && view[bodyEnd - 2] === 0x0d && view[bodyEnd - 1] === 0x0a) {
                bodyEnd -= 2;
              }
              if (bodyEnd > bodyStart) {
                s.framesInWindow += 1;
                s.framesTotal += 1;
                latestFrame = {
                  headers,
                  bufRef: buf,
                  start: head + bodyStart,
                  end: head + bodyEnd,
                  seq: s.framesTotal
                };
              }
              consumeBytes(nextB);
            }
          }

          if (latestFrame && s.streamGen === gen && s.active) {
            const frameView = latestFrame.bufRef.subarray(latestFrame.start, latestFrame.end);
            dispatchBinaryFrame(latestFrame.headers, frameView, latestFrame.seq);
          }
        }

        if (done) {
          streamClosed = true;
        }
      }

      if (s.streamGen === gen && s.active) {
        stopLiveScreen("idle");
      }
    } catch (err) {
      if (err?.name === "AbortError" || s.streamGen !== gen || !s.active) {
        return;
      }
      if (s.framesTotal === 0 && isDisplayStreamBlockedByPolicy()) {
        stopLiveScreen("restricted", displayPolicyMessage());
      } else {
        stopLiveScreen("error", "");
        showToast("Screen preview stream disconnected", true);
      }
    } finally {
      if (reader) {
        reader.cancel().catch(() => {});
      }
      if (s.abortCtrl === ctrl) {
        s.abortCtrl = null;
      }
    }
  }

  function startLiveScreen() {
    const s = liveState.screen;
    if (s.sourceKind === "file") {
      if (!String(s.filePath || "").trim()) {
        stopLiveScreen("idle", "", "Enter a local .mp4, .mkv, or .wav file path to stream.");
        if (s.filePathInput) s.filePathInput.focus();
        return;
      }
      if (s.wire === "sse") {
        s.wire = "mp4";
        if (s.wireSelect) s.wireSelect.value = "mp4";
      }
    } else if (!isLiveScreenAvailable()) {
      return;
    }
    s.streamGen += 1;
    const gen = s.streamGen;

    if (s.abortCtrl) {
      s.abortCtrl.abort();
      s.abortCtrl = null;
    }
    if (s.es) {
      s.es.close();
      s.es = null;
    }
    if (s.telemetryTimer) {
      clearTimeout(s.telemetryTimer);
      s.telemetryTimer = null;
    }

    s.active = true;
    s.policyMessage = "";
    s.warnMessage = "";
    s.lastFrame = null;
    s.hasRenderedFrame = false;
    s.queuedBlob = null;
    s.lastTelemetryTs = 0;
    s.lastFootTs = 0;
    s.framesInWindow = 0;
    s.bytesInWindow = 0;
    s.framesTotal = 0;
    s.fps = 0;
    s.kbps = 0;
    s.mp4Encoder = "";
    s.mp4TotalBytes = 0;
    s.mp4ChunksTotal = 0;
    s.mp4LastDecodedFrames = 0;

    clearLiveScreenCanvas(s);
    if (s.imgEl) {
      s.imgEl.onload = null;
      s.imgEl.onerror = null;
      s.imgEl.removeAttribute("src");
      s.imgEl.hidden = true;
    }
    teardownLiveScreenVideo(s);
    revokeLiveScreenObjectUrls(s);

    const url = buildLiveScreenRelUrl();

    if (s.wire === "multipart") {
      const ctrl = new AbortController();
      s.abortCtrl = ctrl;
      syncLiveScreenUi("live");
      renderLiveScreenTelemetry(null);
      updateLiveScreenFoot();
      syncLiveStatsTimer();
      updateLampAndRibbon();
      startLiveScreenMultipart(url, gen, ctrl);
      return;
    }

    if (s.wire === "mp4") {
      const ctrl = new AbortController();
      s.abortCtrl = ctrl;
      syncLiveScreenUi("live");
      renderLiveScreenTelemetry(null);
      renderLiveScreenMp4Telemetry();
      updateLiveScreenFoot();
      syncLiveStatsTimer();
      updateLampAndRibbon();
      startLiveScreenMp4(url, gen, ctrl);
      return;
    }

    const es = new EventSource(url);
    s.es = es;

    const onFrameEvent = (ev) => {
      if (!s.active || s.es !== es || s.streamGen !== gen) return;
      s.framesInWindow += 1;
      s.framesTotal += 1;
      s.bytesInWindow += ev.data ? ev.data.length : 0;

      let parsed = null;
      try {
        parsed = JSON.parse(ev.data);
      } catch (_) {
        return;
      }
      const frame = parsed?.row || parsed?.rows?.[0] || parsed;
      if (!frame || typeof frame !== "object") return;

      const hadFrame = Boolean(s.lastFrame);
      s.lastFrame = frame;
      const rawB64 = frame.data_b64 || frame.png_base64 || "";
      const dataUrl = sanitizePreviewDataUrl(frame.mime, rawB64);
      if (dataUrl && s.imgEl) {
        s.imgEl.onload = null;
        s.imgEl.onerror = null;
        s.imgEl.setAttribute("src", dataUrl);
        s.hasRenderedFrame = true;
        if (s.imgEl.hidden) s.imgEl.hidden = false;
      }
      updateLiveScreenPlaceholder();
      renderLiveScreenTelemetry(frame, { throttle: true });
      if (!hadFrame || (performance.now() - s.lastFootTs) >= LIVE_SCREEN_FOOT_MIN_MS) {
        updateLiveScreenFoot();
      }
    };

    for (const evName of ["snapshot", "changed", "added", "message"]) {
      es.addEventListener(evName, onFrameEvent);
    }

    es.addEventListener("heartbeat", (ev) => {
      if (!s.active || s.es !== es || s.streamGen !== gen) return;
      s.bytesInWindow += ev.data ? ev.data.length : 0;
    });

    es.addEventListener("s2_error", (ev) => {
      if (s.es !== es || s.streamGen !== gen) return;
      let msg = "Screen preview stream denied or unavailable";
      let kind = "";
      try {
        const parsed = JSON.parse(ev.data);
        msg = parsed?.error || parsed?.message || msg;
        kind = parsed?.kind || parsed?.code || "";
      } catch (_) {
        // Keep fallback message.
      }
      if (isPolicyDenialError(msg, kind)) {
        stopLiveScreen("restricted", displayPolicyMessage());
      } else {
        stopLiveScreen("error", "");
        showToast(msg, true);
      }
    });

    es.addEventListener("done", () => {
      if (s.es === es && s.streamGen === gen) stopLiveScreen("idle");
    });

    es.onerror = () => {
      if (!s.active || s.es !== es || s.streamGen !== gen) return;
      if (s.framesTotal === 0 && isDisplayStreamBlockedByPolicy()) {
        stopLiveScreen("restricted", displayPolicyMessage());
      } else {
        stopLiveScreen("error", "");
        showToast("Screen preview stream disconnected", true);
      }
    };

    syncLiveScreenUi("live");
    renderLiveScreenTelemetry(null);
    updateLiveScreenFoot();
    syncLiveStatsTimer();
    updateLampAndRibbon();
  }

  function buildLiveScreenPanel() {
    const s = liveState.screen;
    const dotEl = el("span", { class: "status-dot muted", "aria-hidden": "true" });
    const statusEl = el("span", { text: "idle" });

    const monitorSelect = el("select", {
      class: "ctrl-select live-select",
      "aria-label": "Display monitor or local media file source",
      on: {
        change: (ev) => {
          const val = ev.target.value || "";
          s.policyMessage = "";
          s.warnMessage = "";
          if (val === LIVE_SCREEN_FILE_VALUE) {
            s.sourceKind = "file";
            if (s.wire === "sse") {
              s.dsWidth = s.width;
              s.dsCadence = s.cadence;
              s.wire = "mp4";
              s.width = s.mp4Width || 640;
              s.cadence = s.mp4Cadence || "30hz";
              widthSelect.value = String(s.width);
              cadenceSelect.value = s.cadence;
              wireSelect.value = "mp4";
            }
            if (s.active) {
              if (String(s.filePath || "").trim()) {
                startLiveScreen();
              } else {
                stopLiveScreen("idle");
                if (s.filePathInput) s.filePathInput.focus();
              }
            } else {
              renderLiveScreenTelemetry(null);
              syncLiveScreenUi("idle");
              updateLiveScreenFoot();
              updateLiveAggregateBar();
              if (s.filePathInput && !String(s.filePath || "").trim()) {
                s.filePathInput.focus();
              }
            }
          } else {
            s.sourceKind = "screen";
            s.monitorId = val;
            if (s.active) startLiveScreen();
            else {
              renderLiveScreenTelemetry(null);
              syncLiveScreenUi("idle");
              updateLiveScreenFoot();
              updateLiveAggregateBar();
            }
          }
        }
      }
    });

    const widthSelect = el("select", {
      class: "ctrl-select live-select-sm",
      "aria-label": "Preview width",
      on: {
        change: (ev) => {
          s.width = Number(ev.target.value) || 256;
          if (s.wire === "mp4") s.mp4Width = s.width;
          else s.dsWidth = s.width;
          if (s.active) startLiveScreen();
          else {
            renderLiveScreenTelemetry(null);
            updateLiveScreenFoot();
          }
        }
      }
    },
      LIVE_SCREEN_WIDTHS.map((opt) => el("option", {
        value: String(opt.value),
        selected: opt.value === s.width ? true : undefined,
        text: opt.label
      }))
    );

    const modeSelect = el("select", {
      class: "ctrl-select live-select-sm",
      "aria-label": "Preview color mode",
      on: {
        change: (ev) => {
          s.mode = ev.target.value || "rgb";
          if (s.active) startLiveScreen();
          else {
            renderLiveScreenTelemetry(null);
            updateLiveScreenFoot();
          }
        }
      }
    },
      LIVE_SCREEN_MODES.map((opt) => el("option", {
        value: opt.value,
        selected: opt.value === s.mode ? true : undefined,
        text: opt.label
      }))
    );

    const compressionSelect = el("select", {
      class: "ctrl-select live-select-sm",
      "aria-label": "Preview compression",
      title: "Compression ladder (auto defaults to lossless PNG)",
      on: {
        change: (ev) => {
          s.compression = ev.target.value || "auto";
          if (s.active) startLiveScreen();
          else {
            renderLiveScreenTelemetry(null);
            updateLiveScreenFoot();
          }
        }
      }
    },
      LIVE_SCREEN_COMPRESSIONS.map((opt) => el("option", {
        value: opt.value,
        selected: opt.value === s.compression ? true : undefined,
        text: opt.label
      }))
    );

    const wireSelect = el("select", {
      class: "ctrl-select live-select-sm",
      "aria-label": "Preview wire transport",
      title: "Multipart MJPEG, live fMP4 (H.264), or SSE JSON",
      on: {
        change: (ev) => {
          const prevWire = s.wire;
          const nextWire = ev.target.value || "multipart";
          if (prevWire !== "mp4" && nextWire === "mp4") {
            s.dsWidth = s.width;
            s.dsCadence = s.cadence;
            s.width = s.mp4Width || 640;
            s.cadence = s.mp4Cadence || "30hz";
            widthSelect.value = String(s.width);
            cadenceSelect.value = s.cadence;
          } else if (prevWire === "mp4" && nextWire !== "mp4") {
            s.mp4Width = s.width;
            s.mp4Cadence = s.cadence;
            s.width = s.dsWidth || 256;
            s.cadence = s.dsCadence || "500ms";
            widthSelect.value = String(s.width);
            cadenceSelect.value = s.cadence;
          }
          s.wire = nextWire;
          s.warnMessage = "";
          if (s.active) startLiveScreen();
          else {
            renderLiveScreenTelemetry(null);
            syncLiveScreenUi(s.statusLabel);
            updateLiveScreenFoot();
          }
        }
      }
    },
      LIVE_SCREEN_WIRES.map((opt) => el("option", {
        value: opt.value,
        selected: opt.value === s.wire ? true : undefined,
        text: opt.label
      }))
    );

    const hwSelect = el("select", {
      class: "ctrl-select live-select-sm",
      "aria-label": "Hardware video encoder acceleration",
      title: "H.264 encoder acceleration: auto (prefer GPU), on (require GPU), or off (CPU)",
      hidden: s.wire !== "mp4" ? true : undefined,
      on: {
        change: (ev) => {
          s.hw = ev.target.value || "auto";
          if (s.active && s.wire === "mp4") {
            startLiveScreen();
          } else {
            renderLiveScreenTelemetry(null);
            updateLiveScreenFoot();
          }
        }
      }
    },
      LIVE_SCREEN_HW_OPTIONS.map((opt) => el("option", {
        value: opt.value,
        selected: opt.value === s.hw ? true : undefined,
        text: opt.label
      }))
    );

    const bitrateSelect = el("select", {
      class: "ctrl-select live-select-sm",
      "aria-label": "Video target bitrate",
      title: "Optional H.264 target bitrate override (Auto, 1M, 2M, 4M, 8M)",
      hidden: s.wire !== "mp4" ? true : undefined,
      on: {
        change: (ev) => {
          s.bitrate = ev.target.value || "";
          if (s.active && s.wire === "mp4") {
            startLiveScreen();
          } else {
            renderLiveScreenTelemetry(null);
            updateLiveScreenFoot();
          }
        }
      }
    },
      LIVE_SCREEN_BITRATES.map((opt) => el("option", {
        value: opt.value,
        selected: opt.value === s.bitrate ? true : undefined,
        text: opt.label
      }))
    );

    const cadenceSelect = el("select", {
      class: "ctrl-select live-select-sm",
      "aria-label": "Preview cadence",
      on: {
        change: (ev) => {
          s.cadence = ev.target.value || "500ms";
          if (s.wire === "mp4") s.mp4Cadence = s.cadence;
          else s.dsCadence = s.cadence;
          if (s.active) startLiveScreen();
          else updateLiveScreenFoot();
        }
      }
    },
      LIVE_SCREEN_CADENCES.map((opt) => el("option", {
        value: opt.value,
        selected: opt.value === s.cadence ? true : undefined,
        text: opt.label
      }))
    );

    const motionInput = el("input", {
      type: "checkbox",
      checked: s.motionGate ? true : undefined,
      on: {
        change: (ev) => {
          s.motionGate = Boolean(ev.target.checked);
          motionLabel.classList.toggle("is-checked", s.motionGate);
          if (s.active) startLiveScreen();
          else updateLiveScreenFoot();
        }
      }
    });
    const motionLabel = el("label", {
      class: `live-domain-toggle${s.motionGate ? " is-checked" : ""}`,
      title: "Append q=where motion gt 0.01 so static screens send zero frames"
    }, motionInput, "Motion > 1%");

    const audioInput = el("input", {
      type: "checkbox",
      checked: s.withAudio ? true : undefined,
      on: {
        change: (ev) => {
          s.withAudio = Boolean(ev.target.checked);
          audioLabel.classList.toggle("is-checked", s.withAudio);
          if (s.active && s.wire === "mp4") {
            startLiveScreen();
          } else {
            renderLiveScreenTelemetry(null);
            syncLiveScreenUi(s.statusLabel);
            updateLiveScreenFoot();
          }
        }
      }
    });
    const audioLabel = el("label", {
      class: `live-domain-toggle${s.withAudio ? " is-checked" : ""}`,
      title: "Mux live system playback audio (AAC) into the fMP4 stream (&audio=playback); unmute in video controls to listen",
      hidden: s.wire !== "mp4" ? true : undefined
    }, audioInput, "+ Audio");

    const toggleBtn = el("button", {
      class: "primary-button sm",
      type: "button",
      "aria-pressed": "false",
      text: "Start",
      on: {
        click: () => {
          if (s.active) stopLiveScreen("idle");
          else startLiveScreen();
        }
      }
    });

    const copyBtn = el("button", {
      class: "ghost-button sm",
      type: "button",
      text: s.wire === "multipart" ? "Copy MJPEG URL" : s.wire === "mp4" ? "Copy MP4 URL" : "Copy SSE",
      on: {
        click: () => {
          if (!isLiveScreenStartable()) return;
          if (s.sourceKind === "file" && !String(s.filePath || "").trim()) {
            stopLiveScreen("idle", "", "Enter a local .mp4, .mkv, or .wav file path to stream.");
            if (s.filePathInput) s.filePathInput.focus();
            return;
          }
          const toast = s.sourceKind === "file"
            ? (s.wire === "multipart" ? "Copied Local File MJPEG URL" : "Copied Local File MP4 URL")
            : s.wire === "multipart"
              ? "Copied Screen Preview MJPEG URL"
              : s.wire === "mp4"
                ? "Copied Screen Preview MP4 URL"
                : "Copied Screen Preview SSE URL";
          copyText(buildLiveFullUrl(buildLiveScreenRelUrl()), toast);
        }
      }
    });

    const filePathInput = el("input", {
      type: "text",
      class: "live-file-input",
      placeholder: "e.g. C:\\videos\\clip.mkv or /tmp/clip.mp4",
      "aria-label": "Local media file path",
      autocomplete: "off",
      spellcheck: "false",
      value: s.filePath,
      on: {
        input: (ev) => {
          s.filePath = ev.target.value;
          if (s.warnMessage && String(s.filePath || "").trim()) {
            s.warnMessage = "";
            updateLiveScreenPlaceholder();
          }
          if (!s.active) {
            if (s.monStatEl) s.monStatEl.textContent = selectedLiveScreenMonitorLabel();
            updateLiveScreenFoot();
          }
          updateLiveAggregateBar();
        },
        keydown: (ev) => {
          if (ev.key === "Enter") {
            ev.preventDefault();
            startLiveScreen();
          }
        }
      }
    });

    const fileAudioInput = el("input", {
      type: "checkbox",
      checked: s.fileAudio ? true : undefined,
      on: {
        change: (ev) => {
          s.fileAudio = Boolean(ev.target.checked);
          fileAudioLabel.classList.toggle("is-checked", s.fileAudio);
          if (s.active && s.sourceKind === "file") {
            startLiveScreen();
          } else {
            renderLiveScreenTelemetry(null);
            updateLiveScreenFoot();
          }
        }
      }
    });
    const fileAudioLabel = el("label", {
      class: `live-domain-toggle${s.fileAudio ? " is-checked" : ""}`,
      title: "Include the local file's embedded audio track (audio=on|off)"
    }, fileAudioInput, "Embedded Audio");

    const fileLoopInput = el("input", {
      type: "checkbox",
      checked: s.fileLoop ? true : undefined,
      on: {
        change: (ev) => {
          s.fileLoop = Boolean(ev.target.checked);
          fileLoopLabel.classList.toggle("is-checked", s.fileLoop);
          if (s.active && s.sourceKind === "file") {
            startLiveScreen();
          } else {
            updateLiveScreenFoot();
          }
        }
      }
    });
    const fileLoopLabel = el("label", {
      class: `live-domain-toggle${s.fileLoop ? " is-checked" : ""}`,
      title: "Continuously loop local media playback (loop=true|false)"
    }, fileLoopInput, "Loop");

    const fileRowEl = el("div", {
      class: "live-file-row",
      hidden: s.sourceKind !== "file" ? true : undefined
    },
      el("span", { class: "live-file-kicker", text: "File" }),
      filePathInput,
      fileAudioLabel,
      fileLoopLabel
    );

    const canvasEl = el("canvas", {
      class: "live-ds-canvas",
      role: "img",
      "aria-label": "Live screen preview",
      hidden: true
    });
    const canvasCtx = canvasEl.getContext("2d", { alpha: false }) || canvasEl.getContext("2d");
    const imgEl = el("img", {
      class: "live-ds-img",
      alt: "Live screen preview",
      decoding: "async",
      hidden: true
    });
    const videoEl = el("video", {
      class: "live-ds-video",
      autoplay: true,
      muted: true,
      playsinline: true,
      controls: true,
      hidden: true
    });
    videoEl.muted = true;
    const placeholderEl = el("div", { class: "live-ds-placeholder" });
    const viewportEl = el("div", { class: "live-ds-viewport" }, canvasEl, imgEl, videoEl, placeholderEl);

    // Right column: Screen Physics & Ambilight Telemetry
    const motionValEl = el("span", { class: "live-ds-val", text: "—" });
    const motionBarEl = el("div", { class: "live-ds-bar-fill motion" });
    const motionBlock = el("div", { class: "live-ds-metric" },
      el("div", { class: "live-ds-metric-head" },
        el("span", { class: "live-ds-label", text: "Motion" }),
        motionValEl
      ),
      el("div", { class: "live-ds-bar-track" }, motionBarEl)
    );

    const swatchEl = el("div", { class: "live-ds-swatch", "aria-hidden": "true" });
    const hexEl = el("span", { class: "live-ds-hex", text: "—" });
    const lumaValEl = el("span", { class: "live-ds-val", text: "Luma —" });
    const lumaBarEl = el("div", { class: "live-ds-bar-fill luma" });
    const ambilightBlock = el("div", { class: "live-ds-ambilight" },
      swatchEl,
      el("div", { class: "live-ds-ambi-meta" },
        el("div", { class: "live-ds-metric-head" },
          el("span", { class: "live-ds-ambi-title" },
            el("span", { class: "live-ds-label", text: "Ambilight" }),
            hexEl
          ),
          lumaValEl
        ),
        el("div", { class: "live-ds-bar-track" }, lumaBarEl)
      )
    );

    const resStatEl = el("span", { class: "live-ds-stat-val", text: `${s.width}px · idle` });
    const encoderStatEl = el("span", { class: "live-ds-stat-val is-encoder", text: `${s.compression} · idle` });
    const bytesStatEl = el("span", { class: "live-ds-stat-val", text: "—" });
    const monStatEl = el("span", { class: "live-ds-stat-val", text: "Primary" });
    const modeStatEl = el("span", { class: "live-ds-stat-val", text: `${s.mode} · ${s.compression}` });
    const wireStatEl = el("span", { class: "live-ds-stat-val", text: s.wire === "multipart" ? "multipart/raw" : "sse/json" });

    const monLabelEl = el("span", { class: "live-ds-label", text: "Monitor" });
    const statsBlock = el("div", { class: "live-ds-stats" },
      el("div", { class: "live-ds-stat" },
        el("span", { class: "live-ds-label", text: "Resolution" }),
        resStatEl
      ),
      el("div", { class: "live-ds-stat" },
        el("span", { class: "live-ds-label", text: "Encoder" }),
        encoderStatEl
      ),
      el("div", { class: "live-ds-stat" },
        el("span", { class: "live-ds-label", text: "Payload" }),
        bytesStatEl
      ),
      el("div", { class: "live-ds-stat" },
        monLabelEl,
        monStatEl
      ),
      el("div", { class: "live-ds-stat" },
        el("span", { class: "live-ds-label", text: "Color mode" }),
        modeStatEl
      ),
      el("div", { class: "live-ds-stat" },
        el("span", { class: "live-ds-label", text: "Wire" }),
        wireStatEl
      )
    );

    const telemetryEl = el("div", { class: "live-ds-telemetry" },
      motionBlock,
      ambilightBlock,
      statsBlock
    );

    const stageEl = el("div", { class: "live-screen-stage" }, viewportEl, telemetryEl);
    const footEl = el("div", { class: "live-panel-foot" });
    const panelSubEl = el("span", { class: "live-panel-sub", text: "display.capture" });

    const panelEl = el("section", {
      class: "live-panel live-panel-wide theme-screen",
      "aria-label": "Screen Preview"
    },
      el("div", { class: "live-panel-head" },
        el("div", { class: "live-panel-title" },
          buildLivePanelIcon("screen"),
          el("span", { text: "Screen Preview" }),
          panelSubEl,
          el("span", { class: "live-panel-status" }, dotEl, statusEl)
        ),
        el("div", { class: "live-panel-controls" },
          monitorSelect,
          widthSelect,
          modeSelect,
          compressionSelect,
          wireSelect,
          hwSelect,
          bitrateSelect,
          cadenceSelect,
          motionLabel,
          audioLabel,
          toggleBtn,
          copyBtn
        )
      ),
      fileRowEl,
      stageEl,
      footEl
    );

    s.panelEl = panelEl;
    s.panelSubEl = panelSubEl;
    s.viewportEl = viewportEl;
    s.canvasEl = canvasEl;
    s.canvasCtx = canvasCtx;
    s.imgEl = imgEl;
    s.videoEl = videoEl;
    s.placeholderEl = placeholderEl;
    s.dotEl = dotEl;
    s.statusEl = statusEl;
    s.monitorSelect = monitorSelect;
    s.widthSelect = widthSelect;
    s.modeSelect = modeSelect;
    s.compressionSelect = compressionSelect;
    s.wireSelect = wireSelect;
    s.hwSelect = hwSelect;
    s.bitrateSelect = bitrateSelect;
    s.cadenceSelect = cadenceSelect;
    s.motionInput = motionInput;
    s.motionLabel = motionLabel;
    s.audioInput = audioInput;
    s.audioLabel = audioLabel;
    s.fileRowEl = fileRowEl;
    s.filePathInput = filePathInput;
    s.fileAudioInput = fileAudioInput;
    s.fileAudioLabel = fileAudioLabel;
    s.fileLoopInput = fileLoopInput;
    s.fileLoopLabel = fileLoopLabel;
    s.toggleBtn = toggleBtn;
    s.copyBtn = copyBtn;
    s.footEl = footEl;
    s.motionValEl = motionValEl;
    s.motionBarEl = motionBarEl;
    s.swatchEl = swatchEl;
    s.hexEl = hexEl;
    s.lumaValEl = lumaValEl;
    s.lumaBarEl = lumaBarEl;
    s.resStatEl = resStatEl;
    s.encoderStatEl = encoderStatEl;
    s.modeStatEl = modeStatEl;
    s.wireStatEl = wireStatEl;
    s.bytesStatEl = bytesStatEl;
    s.monLabelEl = monLabelEl;
    s.monStatEl = monStatEl;

    syncLiveScreenUi("idle");
    renderLiveScreenTelemetry(null);
    updateLiveScreenFoot();
    return panelEl;
  }

  // ---- Panel 6: Text-Mode Console (`system.console`) ----

  function populateLiveConsoleVtSelect() {
    const c = liveState.console;
    if (!c.vtSelect) return;
    buildConsoleVtOptions(c.vtSelect, liveState.consoleVts, c.vtId);
  }

  async function loadLiveConsoleVts(force = false) {
    if (liveState.consoleVtsLoading) return;
    if (liveState.consoleVtsLoaded && !force) return;
    liveState.consoleVtsLoading = true;
    try {
      const host = liveMember === null && state.thisCard ? state.thisCard : await liveGet("card");
      if (noKernelConsole(host)) throw new Error("Kernel virtual consoles are unsupported on this host.");
      const resp = await liveGet("console.inventory");
      liveState.consoleVts = Array.isArray(resp?.rows) ? resp.rows : [];
      liveState.consoleVtsError = null;
    } catch (err) {
      liveState.consoleVts = [];
      const info = classifyConsoleError(err);
      liveState.consoleVtsError = info;
      if (!liveState.console.buffer && !liveState.console.active) {
        liveState.console.errorInfo = info;
        liveState.console.statusLabel = info.statusLabel;
      }
    } finally {
      liveState.consoleVtsLoading = false;
      liveState.consoleVtsLoaded = true;
      populateLiveConsoleVtSelect();
      if (liveState.mounted) {
        syncLiveConsoleUi(liveState.console.active ? "LIVE" : liveState.console.statusLabel);
        renderLiveConsoleStage();
        updateLiveConsoleFoot();
        updateLiveAggregateBar();
      }
    }
  }

  function syncLiveConsoleUi(statusLabel) {
    const c = liveState.console;
    const active = c.active;
    const label = statusLabel || (active ? "LIVE" : (c.errorInfo ? c.errorInfo.statusLabel : "IDLE"));
    c.statusLabel = label;

    if (c.panelEl) c.panelEl.classList.toggle("is-live", active);
    if (c.dotEl) {
      c.dotEl.className = `status-dot ${consoleDotTone(label, active)}`;
    }
    if (c.statusBadgeEl) {
      const tone = consoleBadgeTone(label, active);
      c.statusBadgeEl.className = tone ? `badge ${tone}` : "badge";
      c.statusBadgeEl.textContent = label;
    }
    if (c.toggleBtn) {
      c.toggleBtn.className = active ? "ghost-button sm" : "primary-button sm";
      c.toggleBtn.textContent = active ? "Stop" : "Start";
      c.toggleBtn.disabled = !active && !isLiveConsoleAvailable();
      c.toggleBtn.setAttribute("aria-pressed", String(active));
    }
    if (c.snapshotBtn) {
      c.snapshotBtn.disabled = c.loadingSnapshot || !isLiveConsoleAvailable();
      c.snapshotBtn.textContent = c.loadingSnapshot ? "Reading…" : "Snapshot";
    }
    if (c.copyBtn) {
      c.copyBtn.disabled = !c.buffer;
    }
    if (c.pngLink) {
      c.pngLink.hidden = !isLiveConsoleAvailable();
      c.pngLink.href = livePath(buildConsolePngUrl(c.vtId));
      c.pngLink.download = `${c.vtId || "console"}.png`;
    }
  }

  function renderLiveConsoleStage(patchRows = null) {
    const c = liveState.console;
    if (!c.termHostEl) return;

    if (c.errorInfo) {
      clearNode(c.termHostEl);
      c.termHostEl._consoleTermMeta = null;
      c.termHostEl.appendChild(buildConsoleCalloutNode(c.errorInfo, { allowPolicyLink: true }));
    } else if (c.buffer) {
      renderAnsiConsoleTerminal(c.termHostEl, c.buffer, {
        showCursor: true,
        patchRows
      });
    } else {
      clearNode(c.termHostEl);
      c.termHostEl._consoleTermMeta = null;
      c.termHostEl.appendChild(el("div", { class: "console-callout is-muted" },
        el("div", { class: "console-callout-title", text: "Idle (0% load)" }),
        el("p", {
          class: "console-callout-body",
          text: "Click Start to stream incremental SSE diffs from watch console.screen, or click Snapshot for a one-shot capture."
        })
      ));
    }

    if (c.statusBarEl) {
      renderConsoleStatusBar(c.statusBarEl, c.buffer, {
        diffsTotal: c.diffsTotal,
        fpsText: c.active ? `${c.fps.toFixed(1)} diffs/s` : "",
        idleText: c.errorInfo ? c.errorInfo.title : "Idle · 0% load · watch console.screen"
      });
    }
  }

  function updateLiveConsoleFoot() {
    const c = liveState.console;
    const host = c.footEl;
    if (!host) return;
    clearNode(host);

    if (c.errorInfo && !c.active) {
      const toneClass = c.errorInfo.category === "policy" || c.errorInfo.category === "permission"
        ? "live-foot-policy"
        : "";
      host.appendChild(el("span", { class: toneClass, text: c.errorInfo.title }));
      host.appendChild(el("span", { class: "live-foot-rate", text: "0.0 diffs/s · 0.0 KB/s" }));
      return;
    }

    const vtLabel = c.buffer?.id || c.vtId || "active VT";
    if (!c.active) {
      host.appendChild(el("span", {
        text: `Idle · 0% CPU · system.console (${vtLabel})`
      }));
      host.appendChild(el("span", { class: "live-foot-rate", text: "0.0 diffs/s · 0.0 KB/s" }));
      return;
    }

    const n = c.diffsTotal;
    host.appendChild(el("span", {
      text: `${n} ${n === 1 ? "diff" : "diffs"} · ${vtLabel} · SSE console_diff`
    }));
    host.appendChild(el("span", {
      class: "live-foot-rate",
      text: `${c.fps.toFixed(1)} diffs/s · ${c.kbps.toFixed(1)} KB/s`
    }));
  }

  function stopLiveConsole(statusLabel = "IDLE", errorInfo = null) {
    const c = liveState.console;
    if (c.es) {
      c.es.close();
      c.es = null;
    }
    const wasActive = c.active;
    c.active = false;
    c.framesInWindow = 0;
    c.bytesInWindow = 0;
    c.fps = 0;
    c.kbps = 0;
    if (errorInfo) {
      c.errorInfo = errorInfo;
    }

    const nextStatus = errorInfo
      ? errorInfo.statusLabel
      : (c.errorInfo ? c.errorInfo.statusLabel : statusLabel);
    syncLiveConsoleUi(nextStatus);
    renderLiveConsoleStage();
    updateLiveConsoleFoot();
    syncLiveStatsTimer();

    if (wasActive) {
      updateLampAndRibbon();
    }
  }

  async function takeLiveConsoleSnapshot() {
    const c = liveState.console;
    if (c.loadingSnapshot) return;
    c.loadingSnapshot = true;
    c.errorInfo = null;
    syncLiveConsoleUi(c.active ? "LIVE" : "IDLE");

    try {
      const report = await apiJson(livePath(buildConsoleReadUrl(c.vtId)));
      if (report?.value?.type === "console_screen") {
        c.buffer = normalizeConsoleBuffer(report.value);
        c.errorInfo = null;
        if (!c.active) c.statusLabel = "IDLE";
      } else {
        c.errorInfo = classifyConsoleError({ error: "Unexpected response from console snapshot" });
      }
    } catch (err) {
      c.errorInfo = classifyConsoleError(err);
    } finally {
      c.loadingSnapshot = false;
      syncLiveConsoleUi(c.active ? "LIVE" : (c.errorInfo ? c.errorInfo.statusLabel : "IDLE"));
      renderLiveConsoleStage();
      updateLiveConsoleFoot();
      updateLiveAggregateBar();
    }
  }

  function startLiveConsole() {
    const c = liveState.console;
    if (c.es) {
      c.es.close();
      c.es = null;
    }

    c.active = true;
    c.errorInfo = null;
    c.diffsTotal = 0;
    c.framesInWindow = 0;
    c.bytesInWindow = 0;
    c.fps = 0;
    c.kbps = 0;

    const url = livePath(buildConsoleWatchUrl(c.vtId, c.cadence));
    const es = new EventSource(url);
    c.es = es;
    let receivedDiff = false;

    es.addEventListener("console_diff", (ev) => {
      if (!c.active || c.es !== es) return;
      c.framesInWindow += 1;
      c.bytesInWindow += ev.data ? ev.data.length : 0;
      c.diffsTotal += 1;
      let parsed = null;
      try {
        parsed = JSON.parse(ev.data);
      } catch (_) {
        return;
      }
      receivedDiff = true;
      const applied = applyConsoleDiff(c.buffer, parsed);
      c.buffer = applied.state;
      c.errorInfo = null;
      renderLiveConsoleStage(applied.full ? null : applied.dirtyRows);
      if (c.copyBtn) c.copyBtn.disabled = false;
      updateLiveConsoleFoot();
    });

    es.addEventListener("heartbeat", (ev) => {
      if (!c.active || c.es !== es) return;
      c.bytesInWindow += ev.data ? ev.data.length : 0;
    });

    es.addEventListener("s2_error", (ev) => {
      if (c.es !== es) return;
      let parsed = {};
      try { parsed = JSON.parse(ev.data); } catch (_) { /* ignore */ }
      const info = classifyConsoleError(parsed);
      stopLiveConsole(info.statusLabel, info);
    });

    es.addEventListener("done", () => {
      if (c.es === es) stopLiveConsole("IDLE");
    });

    es.onerror = () => {
      if (!c.active || c.es !== es) return;
      if (!receivedDiff) {
        const probeVt = c.vtId;
        stopLiveConsole("ERROR");
        apiJson(livePath(buildConsoleReadUrl(probeVt))).catch((err) => {
          const info = classifyConsoleError(err);
          c.errorInfo = info;
          syncLiveConsoleUi(info.statusLabel);
          renderLiveConsoleStage();
          updateLiveConsoleFoot();
          updateLiveAggregateBar();
        });
      } else {
        stopLiveConsole("IDLE");
      }
    };

    syncLiveConsoleUi("LIVE");
    renderLiveConsoleStage();
    updateLiveConsoleFoot();
    syncLiveStatsTimer();
    updateLampAndRibbon();
  }

  function buildLiveConsolePanel() {
    const c = liveState.console;
    const dotEl = el("span", { class: "status-dot muted", "aria-hidden": "true" });
    const statusBadgeEl = el("span", { class: "badge", text: "IDLE" });

    const vtSelect = el("select", {
      class: "live-select",
      "aria-label": "Virtual console terminal",
      on: {
        change: (ev) => {
          c.vtId = ev.target.value;
          if (c.pngLink) {
            c.pngLink.hidden = !isLiveConsoleAvailable();
      c.pngLink.href = livePath(buildConsolePngUrl(c.vtId));
            c.pngLink.download = `${c.vtId || "console"}.png`;
          }
          if (c.active) {
            c.buffer = null;
            startLiveConsole();
          } else {
            updateLiveConsoleFoot();
          }
        }
      }
    });
    buildConsoleVtOptions(vtSelect, liveState.consoleVts, c.vtId);

    const toggleBtn = el("button", {
      class: "primary-button sm",
      type: "button",
      "aria-pressed": "false",
      text: "Start",
      on: {
        click: () => {
          if (c.active) stopLiveConsole("IDLE");
          else startLiveConsole();
        }
      }
    });

    const snapshotBtn = el("button", {
      class: "ghost-button sm",
      type: "button",
      text: "Snapshot",
      on: { click: () => takeLiveConsoleSnapshot() }
    });

    const copyBtn = el("button", {
      class: "ghost-button sm",
      type: "button",
      text: "Copy",
      disabled: true,
      on: {
        click: () => {
          if (!c.buffer) return;
          copyText(getConsolePlainText(c.buffer), `Copied ${c.buffer.id || "console"} text`);
        }
      }
    });

    const pngLink = el("a", {
      class: "ghost-button sm",
      href: livePath(buildConsolePngUrl(c.vtId)),
      target: "_blank",
      rel: "noopener noreferrer",
      download: `${c.vtId || "console"}.png`,
      text: "PNG"
    });

    const termHostEl = el("div", null);
    const statusBarEl = el("div", { class: "console-statusbar" });
    const frameEl = el("div", { class: "console-terminal-frame" }, termHostEl, statusBarEl);
    const footEl = el("div", { class: "live-panel-foot" });

    const panelEl = el("section", {
      class: "live-panel live-panel-wide theme-console",
      "aria-label": "Text-Mode Console"
    },
      el("div", { class: "live-panel-head" },
        el("div", { class: "live-panel-title" },
          buildLivePanelIcon("console"),
          el("span", { text: "Console" }),
          el("span", { class: "live-panel-sub", text: "system.console" }),
          el("span", { class: "live-panel-status" }, dotEl, statusBadgeEl)
        ),
        el("div", { class: "live-panel-controls" },
          vtSelect,
          toggleBtn,
          snapshotBtn,
          copyBtn,
          pngLink
        )
      ),
      frameEl,
      footEl
    );

    c.panelEl = panelEl;
    c.dotEl = dotEl;
    c.statusBadgeEl = statusBadgeEl;
    c.vtSelect = vtSelect;
    c.toggleBtn = toggleBtn;
    c.snapshotBtn = snapshotBtn;
    c.copyBtn = copyBtn;
    c.pngLink = pngLink;
    c.termHostEl = termHostEl;
    c.statusBarEl = statusBarEl;
    c.footEl = footEl;

    syncLiveConsoleUi(c.errorInfo ? c.errorInfo.statusLabel : "IDLE");
    renderLiveConsoleStage();
    updateLiveConsoleFoot();
    return panelEl;
  }

  function ensureLiveViewMounted() {
    if (liveState.mounted) return;
    const grid = $("live-grid");
    if (!grid) return;

    if (liveMember !== null) {
      $("live-heading").textContent = `Live · ${liveMember || "Unavailable peer"}`;
    }
    clearNode(grid);
    grid.appendChild(buildLiveAudioPanel(liveState.output, "Audio Output"));
    grid.appendChild(buildLiveAudioPanel(liveState.input, "Audio Input / Mic"));
    grid.appendChild(buildLiveMetricsPanel());
    grid.appendChild(buildLiveEventsPanel());
    grid.appendChild(buildLiveScreenPanel());
    grid.appendChild(buildLiveConsolePanel());

    liveState.mounted = true;
    populateLiveAudioSelects();
    populateLiveScreenMonitors();
    populateLiveConsoleVtSelect();
    updateLiveAggregateBar();
  }

  function paintIdleLiveCanvases() {
    if (!liveState.mounted) return;
    if (!liveState.output.active) renderSpectrumCanvas(liveState.output, 0, "copper");
    if (!liveState.input.active) renderSpectrumCanvas(liveState.input, 0, "emerald");
    renderAllLiveMetricSparklines();
  }

  function onEnterLiveView() {
    ensureLiveViewMounted();
    loadLiveAudioDevices(false);
    loadLiveDisplayMonitors(false);
    loadLiveConsoleVts(false);
    // One-shot paint after layout settles (zero recurring rAF while idle)
    requestAnimationFrame(() => {
      if (state.view === "live") {
        paintIdleLiveCanvases();
      }
    });
  }

  function startAllLiveStreams() {
    ensureLiveViewMounted();
    if (!liveState.output.active) startLiveAudio(liveState.output);
    if (!liveState.input.active && liveState.input.devicePath && liveState.recordingDevices.length > 0) {
      startLiveAudio(liveState.input);
    }
    if (!liveState.metrics.active) startLiveMetrics();
    if (!liveState.events.active) startLiveEvents();
    if (!liveState.screen.active && isLiveScreenAvailable()) startLiveScreen();
    if (!liveState.console.active && isLiveConsoleAvailable()) startLiveConsole();
  }

  function stopAllLiveStreams() {
    if (!liveState.mounted && !hasAnyLiveStreamActive()) return;
    stopLiveAudio(liveState.output, "idle");
    stopLiveAudio(liveState.input, "idle");
    stopLiveMetrics("idle");
    stopLiveEvents("idle");
    stopLiveScreen("idle");
    stopLiveConsole("IDLE");
    syncLiveAudioRaf();
    syncLiveStatsTimer();
    updateLiveAggregateBar();
    updateLampAndRibbon();
  }

  // ---------------------------- Global Events & Init -----------------------

  function wireEvents() {
    // Top nav tabs
    for (const btn of document.querySelectorAll(".tabs .tab")) {
      btn.addEventListener("click", () => navigate(btn.dataset.view));
    }
    window.addEventListener("hashchange", () => navigate(readHashView(), false));

    // Cards controls
    $("mode-chip")?.addEventListener("click", () => {
      toggleSafetyLock();
    });

    $("cards-find")?.addEventListener("input", (ev) => {
      state.machineFilter = ev.target.value;
      renderCardsRail();
    });
    $("cards-refresh")?.addEventListener("click", () => {
      stopSpectrum();
      stopCardsConsoleStream();
      stopUpdateJobPoll();
      stopAllLiveStreams();
      liveState.devicesLoaded = false;
      liveState.monitorsLoaded = false;
      liveState.monitorsPolicyDenied = false;
      liveState.monitorsError = false;
      liveState.consoleVtsLoaded = false;
      liveState.consoleVtsError = null;
      cardsConsoleState.vtsLoaded = false;
      cardsConsoleState.loaded = false;
      cardsConsoleState.buffer = null;
      cardsConsoleState.errorInfo = null;
      assessments.clear();
      state.thisLenses.clear();
      state.thisControls = null;
      state.thisOperations = null;
      state.thisPackages = null;
      state.wolCacheLoaded = false;
      state.wolUninstrumentedStatus.clear();
      state.peerCache.clear();
      bootstrap();
    });

    // Live Showcase top controls
    $("live-start-all")?.addEventListener("click", () => startAllLiveStreams());
    $("live-stop-all")?.addEventListener("click", () => stopAllLiveStreams());

    window.addEventListener("pagehide", () => {
      stopSpectrum();
      stopCardsConsoleStream();
      stopUpdateJobPoll();
      stopSse();
      stopAllLiveStreams();
    });
    window.addEventListener("beforeunload", () => {
      stopSpectrum();
      stopCardsConsoleStream();
      stopUpdateJobPoll();
      stopSse();
      stopAllLiveStreams();
    });
    window.addEventListener("resize", () => {
      if (!spectrumState.active && spectrumState.canvas?.isConnected) {
        drawSpectrumCanvas(0);
      }
      if (state.view === "live" && liveState.mounted) {
        paintIdleLiveCanvases();
      }
    });

    // Workbench controls
    $("wb-domain-find")?.addEventListener("input", (ev) => {
      state.domainFilter = ev.target.value;
      renderWorkbenchRail();
    });
    $("wb-form")?.addEventListener("submit", (ev) => {
      ev.preventDefault();
      runWorkbenchExec($("wb-input").value);
    });
    $("wb-copy-cli")?.addEventListener("click", () => {
      const raw = stripS2Prefix($("wb-input").value);
      if (!raw) return;
      copyText(`s2 ${raw}`, "Copied CLI command");
    });
    $("wb-watch-toggle")?.addEventListener("click", toggleWatchPanel);
    $("watch-start-btn")?.addEventListener("click", startSseFromControls);
    $("wb-watch-stop")?.addEventListener("click", () => stopSse("Stream stopped by user."));
    $("watch-clear-btn")?.addEventListener("click", () => clearNode($("watch-stream")));

    for (const chip of document.querySelectorAll("#wb-presets [data-cmd]")) {
      chip.addEventListener("click", () => runWorkbenchExec(chip.dataset.cmd));
    }
    for (const tab of document.querySelectorAll("[data-wb-mode]")) {
      tab.addEventListener("click", () => setWorkbenchMode(tab.dataset.wbMode));
    }

    // Settings rail
    for (const btn of document.querySelectorAll("[data-settings-section]")) {
      btn.addEventListener("click", () => switchSettingsSection(btn.dataset.settingsSection));
    }

    // Keyboard shortcuts: Ctrl+K / Cmd+K jumps to Ask tab, `/` focuses active search
    document.addEventListener("keydown", (ev) => {
      if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "k") {
        ev.preventDefault();
        openAskView();
        return;
      }

      const tag = (document.activeElement?.tagName || "").toLowerCase();
      const typing = tag === "input" || tag === "textarea" || tag === "select"
        || document.activeElement?.isContentEditable;

      if (ev.key === "/" && !typing) {
        if (state.view === "cards" && $("cards-find")) {
          ev.preventDefault();
          $("cards-find").focus();
        } else if (state.view === "workbench" && $("wb-domain-find")) {
          ev.preventDefault();
          $("wb-domain-find").focus();
        } else if (state.view === "ask" && $("ask-query")) {
          ev.preventDefault();
          $("ask-query").focus();
        }
      }
    });
  }

  function init() {
    if (window.S2Settings) {
      settingsCtrl = window.S2Settings.create({
        document,
        onStreamChange: () => syncWatchDefaultsFromSettings()
      });
      settingsCtrl.wire();
      syncWatchDefaultsFromSettings();
    }

    wireEvents();
    wireAskView();
    armHoloCard();
    window.addEventListener("pagehide", leaveTransitions);
    window.addEventListener("pagehide", stopFleetWallAutoRefresh);
    navigate(readHashView(), false);
    bootstrap();
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
