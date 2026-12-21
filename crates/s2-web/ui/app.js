// S² Semantic Substrate — Sylin "Night Garden" Web Console.
//
// Zero-dependency vanilla JS. All dynamic strings are mounted via DOM nodes
// and `textContent` (never unsafe innerHTML interpolation).
(() => {
  "use strict";

  const SEED_PROMPT =
    "Use S2 via s2_discover (help/describe/ask) then s2_exec (this, card, doctor, lan cards, or Shell-Native LINQ); use --dry-run before mutations.";

  const VIEWS = ["cards", "workbench", "connect", "ask", "settings", "about"];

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
    if (healthy) {
      return buildMetaIcon("ok", { compact, title: "Healthy · 0 anomalies" });
    }
    const count = Number(anomalies || 0);
    const tip = `${healthLabel} · ${count} ${count === 1 ? "anomaly" : "anomalies"}`;
    const node = el("span", {
      class: "signal-inline warn",
      title: tip,
      "aria-label": tip
    });
    node.appendChild(buildMetaIcon("warn", { compact, title: tip }));
    if (count > 0) {
      node.appendChild(el("span", { text: String(count) }));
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

    // Cards view state
    selectedMachine: "this", // "this" | "all" | "peer:<id>" | "uninstrumented:<name>"
    machineFilter: "",
    uninstrumentedOpen: false,
    activeSublens: "overview", // overview | devices | services | processes | sockets | diff
    peerCache: new Map(), // peerId -> { doctor, rollup, lenses: Map, lastDiff, lastSnapshot }
    thisLenses: new Map(), // domain -> response
    thisSnapshot: null,
    thisDiff: null,
    fleetQueryOutput: null,
    fleetQueryMeta: "",
    fleetQueryError: null,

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

    if (state.sseSource) {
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

    // Mode chip
    const modeChip = $("mode-chip");
    if (state.manifest?.mode) {
      const isRo = state.manifest.mode === "ro";
      modeChip.dataset.mode = isRo ? "ro" : "rw";
      modeChip.textContent = isRo ? "Read-only" : "Read-write";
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
      apiJson("/api/describe"),
      apiJson("/api/this"),
      apiJson("/api/this/card"),
      apiJson("/api/this/doctor"),
      apiJson("/api/lan/cards"),
      apiJson("/api/koi")
    ]);

    if (results[0].status === "fulfilled") state.manifest = results[0].value;
    if (results[1].status === "fulfilled") state.overview = results[1].value;
    if (results[2].status === "fulfilled") state.thisRollup = results[2].value;
    if (results[3].status === "fulfilled") state.thisCard = results[3].value;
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

    const allFailed = results.every((r) => r.status === "rejected");
    state.offline = allFailed;

    updateLampAndRibbon();
    renderCardsRail();
    renderCardsPane();
    renderWorkbenchRail();
    renderConnectView();
    renderDaemonSettings();
    renderAboutFacts();

    // Preload default schema for Workbench
    if (state.overview?.domains?.length && !state.expandedDomain) {
      const def = state.overview.domains.find((d) => d.domain === "services")?.domain
        || state.overview.domains[0].domain;
      loadDomainSchema(def, false);
    }
  }

  // ---------------------------- Navigation ---------------------------------

  function navigate(viewName, updateHash = true) {
    const target = VIEWS.includes(viewName) ? viewName : "cards";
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

    if (target === "ask") {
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

        if (domain === "services" && row.id) {
          const dryCmd = prefixCmd(targetPrefix, `service ${row.id} stop --dry-run`);
          acts.appendChild(el("button", {
            class: "ghost-button sm",
            type: "button",
            text: "Dry-run stop (blast radius)",
            on: { click: () => openWorkbenchAndRun(dryCmd) }
          }));
        }
        if (domain === "devices" && row.id) {
          const devCmd = prefixCmd(targetPrefix, `device ${row.id}`);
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
      const resp = await apiJson(`/api/lan/${encodeURIComponent(peerId)}/exec`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ cmd: "doctor" })
      });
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
    if (lens === "overview" || lens === "diff") return;
    if (machineKey === "this") {
      try {
        const resp = await apiJson(`/api/this/${encodeURIComponent(lens)}`);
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
        const resp = await apiJson(`/api/lan/${encodeURIComponent(peerId)}/exec`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ cmd: lens })
        });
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
      let resp;
      if (machineKey === "this") {
        resp = await apiJson("/api/exec", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ cmd: action })
        });
        if (action === "snapshot") state.thisSnapshot = resp;
        else state.thisDiff = resp;
      } else {
        const peerId = machineKey.slice(5);
        const entry = getPeerEntry(peerId);
        const raw = await apiJson(`/api/lan/${encodeURIComponent(peerId)}/exec`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ cmd: action })
        });
        resp = raw?.kind === "fleet_result" && Array.isArray(raw.results)
          ? raw.results[0]?.response || raw
          : raw;
        if (action === "snapshot") entry.snapshot = resp;
        else entry.diff = resp;
      }
      showToast(action === "snapshot" ? "Baseline snapshot captured" : "Drift diff evaluated");
    } catch (e) {
      showToast(e?.error || `Failed to run ${action}`, true);
    }
    renderCardsPane();
  }

  function buildDoctorTriageNode(doctor, loading, errorMsg, targetPrefix) {
    const wrap = el("div", { class: "triage-strip" });
    const count = Number(doctor?.anomaly_count || 0);
    const checks = Number(doctor?.total_checks_evaluated || 0);

    wrap.appendChild(el("div", { class: "triage-head" },
      el("span", { class: "kicker", text: "Doctor & health triage" }),
      doctor
        ? (count === 0
            ? buildCellSignal(`all clear · ${checks} checks`, "ok", "ok")
            : el("span", { class: "results-meta", text: `${count} ${count === 1 ? "finding" : "findings"} · ${checks} checks` }))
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

    if (count === 0) {
      wrap.appendChild(el("div", { class: "triage-clear" },
        el("span", { text: `All clear — zero anomalies across ${checks} audited entities.` }),
        el("span", { class: "badge ok", text: "Healthy" })
      ));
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
      const details = el("div", { class: "triage-expand", hidden: true },
        el("p", { class: "triage-summary", text: finding.summary || "" }),
        el("div", { class: "triage-expand-foot" },
          el("span", { class: "triage-cmd", text: finding.inspect_cmd || "" }),
          finding.inspect_cmd
            ? el("button", {
                class: "ghost-button sm",
                type: "button",
                text: "Inspect in Workbench",
                on: {
                  click: () => {
                    let cmd = stripS2Prefix(finding.inspect_cmd);
                    if (cmd.startsWith("this ")) {
                      cmd = cmd.slice(5);
                    }
                    openWorkbenchAndRun(prefixCmd(targetPrefix, cmd));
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

  function renderSnapshotNode(resp) {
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
            el("h3", { text: `Baseline snapshot: ${s.hostname || "this"}` }),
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

  function renderCardsPane() {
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
    const targetPrefix = isThis ? "" : `lan/${peerId}`;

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

    const hero = el("article", { class: "machine-hero" },
      el("div", { class: "machine-hero-top" },
        el("div", { class: "machine-title-block" },
          el("div", { class: "machine-host" },
            el("h2", { text: hostname }),
            el("span", { class: "meta-icon-group" }, localIcon, trustIcon, healthSignal)
          ),
          el("div", { class: "machine-meta", text: `${osLabel}${initLabel}${addrLabel}${modeSuffix}` })
        ),
        el("div", { class: "machine-actions" },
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
      capsList.length
        ? el("div", { class: "cap-row" }, capsList.map((c) => el("span", { class: "cap-tag", text: c })))
        : null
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
    const lenses = [
      { id: "overview", label: "Overview" },
      { id: "devices", label: "Devices" },
      { id: "services", label: "Services" },
      { id: "processes", label: "Processes" },
      { id: "sockets", label: "Sockets" },
      { id: "diff", label: "Diff" }
    ];

    const segRow = el("div", { class: "seg-row", role: "tablist", "aria-label": "Machine lenses" });
    for (const l of lenses) {
      const active = state.activeSublens === l.id;
      segRow.appendChild(el("button", {
        class: `seg-btn${active ? " active" : ""}`,
        type: "button",
        role: "tab",
        "aria-selected": String(active),
        text: l.label,
        on: {
          click: () => {
            state.activeSublens = l.id;
            renderCardsPane();
            loadSublensData(state.selectedMachine, l.id);
          }
        }
      }));
    }

    const subBar = el("div", { class: "sublens-bar" },
      segRow,
      el("button", {
        class: "link-button",
        type: "button",
        text: "Query in Workbench",
        on: {
          click: () => {
            const cmd = state.activeSublens === "overview"
              ? (isThis ? "card" : `lan/${peerId} this`)
              : prefixCmd(targetPrefix, state.activeSublens);
            openWorkbenchAndRun(cmd);
          }
        }
      })
    );
    inner.appendChild(subBar);

    const lensBody = el("div", { class: "sublens-body" });
    inner.appendChild(lensBody);

    if (state.activeSublens === "overview") {
      renderOverviewSublens(lensBody, rollup, peerCard, targetPrefix);
    } else if (state.activeSublens === "diff") {
      const snap = isThis ? state.thisSnapshot : peerEntry?.snapshot;
      const diff = isThis ? state.thisDiff : peerEntry?.diff;
      if (!snap && !diff) {
        lensBody.appendChild(el("p", {
          class: "muted-note",
          text: "Capture a Snapshot baseline or run Diff to compare services, sockets, processes, and anomalies."
        }));
      } else {
        if (diff) lensBody.appendChild(renderDiffNode(diff));
        if (snap) lensBody.appendChild(renderSnapshotNode(snap));
      }
    } else {
      const cache = isThis ? state.thisLenses : peerEntry.lenses;
      const cached = cache.get(state.activeSublens);
      if (!cached) {
        lensBody.appendChild(el("p", {
          class: "muted-note",
          text: `Querying ${prefixCmd(targetPrefix, state.activeSublens)}…`
        }));
        loadSublensData(state.selectedMachine, state.activeSublens);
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
        "devices where bus.bottlenecked",
        "services where status=up and exposure=wildcard",
        "memory"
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

  function renderAllLanPane(container) {
    container.appendChild(el("div", { class: "fleet-bar" },
      el("span", { class: "kicker", text: "LAN fleet query (_s2._tcp.local.)" }),
      (() => {
        const input = el("input", {
          class: "composer-input",
          type: "text",
          value: "lan cards where dram_mb lt 8192",
          placeholder: "lan cards where dram_mb lt 8192 — or lan/all doctor",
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
          el("button", { class: "primary-button", type: "submit", text: "Run fleet query" })
        );
        return form;
      })(),
      el("div", { class: "chip-row" },
        [
          "lan cards where dram_mb lt 8192",
          "lan cards where vram_mb gt 0",
          "lan/all doctor",
          "lan/all memory where medium=vram"
        ].map((cmd) => el("button", {
          class: "preset-chip",
          type: "button",
          text: cmd,
          on: { click: () => runFleetQuery(cmd) }
        }))
      )
    ));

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

  async function runFleetQuery(cmd) {
    const cleaned = stripS2Prefix(cmd);
    if (!cleaned) return;
    state.fleetQueryError = null;
    const t0 = performance.now();
    try {
      const data = await apiJson("/api/exec", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ cmd: cleaned })
      });
      state.fleetQueryOutput = data;
      state.fleetQueryMeta = `${cleaned} · ${(performance.now() - t0).toFixed(1)} ms`;
    } catch (e) {
      state.fleetQueryOutput = null;
      state.fleetQueryError = e?.error || "Fleet query failed";
    }
    if (state.selectedMachine === "all") renderCardsPane();
  }

  // ---------------------------- View 2: Workbench --------------------------

  async function loadDomainSchema(domain, expand = true) {
    if (expand) state.expandedDomain = domain;
    if (!state.domainSchemas.has(domain)) {
      try {
        const desc = await apiJson(`/api/describe/${encodeURIComponent(domain)}`);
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
      const payload = text.startsWith("{")
        ? JSON.parse(text)
        : { cmd: stripS2Prefix(text) };

      const data = await apiJson("/api/exec", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload)
      });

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

  function summarizeExecResponse(data, ms) {
    if (!data || typeof data !== "object") return `${ms} ms`;
    switch (data.kind) {
      case "query_result":
        return `${data.domain} · ${data.count}/${data.total_unfiltered} rows · ${ms} ms`;
      case "card":
        return `card · ${data.id} (${data.health}) · ${ms} ms`;
      case "fleet_result":
        return `fleet/${data.target} · ${(data.queried_hosts || []).length} queried, ${(data.skipped_hosts || []).length} skipped, ${(data.failures || []).length} failed · ${ms} ms`;
      case "snapshot":
        return `snapshot · ${data.snapshot?.hostname || "this"} · ${ms} ms`;
      case "diff":
        return `diff · ${data.clean ? "clean" : "drift detected"} · ${ms} ms`;
      case "doctor":
        return `doctor · ${data.anomaly_count || 0} findings · ${ms} ms`;
      case "explain":
        return `explain · ${data.target || "target"} (${(data.steps || []).length} steps) · ${ms} ms`;
      case "mutation":
        return `mutation · ${data.outcome || "planned"} (${data.dry_run ? "dry-run" : "live"}) · ${ms} ms`;
      case "scalar_count":
        return `${data.domain} · count = ${data.count} · ${ms} ms`;
      case "scalar_exists":
        return `${data.domain} · exists = ${data.exists} · ${ms} ms`;
      default:
        return `${data.kind || "ok"} · ${ms} ms`;
    }
  }

  function renderVisualExecResponse(data, targetPrefix = "") {
    if (!data || typeof data !== "object") {
      return el("pre", { class: "json-pre", text: JSON.stringify(data, null, 2) });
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
            renderVisualExecResponse(item.response, item.host ? `lan/${item.host}` : "")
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
                el("span", { class: `badge ${data.dry_run ? "action" : "warn"}`, text: data.dry_run ? "dry-run" : "live" }),
                el("span", { class: "badge", text: data.outcome || "planned" })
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

    const inspectCmds = Array.isArray(report.inspect_cmds) ? report.inspect_cmds : [];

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
                const clean = stripS2Prefix(cmd);
                return el("button", {
                  class: "preset-chip",
                  type: "button",
                  text: cmd,
                  on: { click: () => openWorkbenchAndRun(prefixCmd(targetPrefix, clean)) }
                });
              })
            )
          )
        : null
    );
  }

  function renderSchemaTab(container) {
    const domain = state.expandedDomain || state.overview?.domains?.[0]?.domain || "services";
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

    if (desc.verbs?.length) {
      container.appendChild(el("div", { class: "cap-row", style: { marginBottom: "12px" } },
        desc.verbs.map((v) => el("span", {
          class: "badge warn",
          text: `${v.verb}${v.supports_dry_run ? " (--dry-run)" : ""}`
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
      out.appendChild(el("p", { class: "muted-note", text: "Run a query or select a preset above to inspect results." }));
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
    const takeInput = $("watch-take");
    if (everyInput && !state.sseSource) everyInput.value = prefs.every;
    if (takeInput && !state.sseSource) takeInput.value = String(prefs.maxFramesNum);
  }

  function toggleWatchPanel() {
    state.watchOpen = !state.watchOpen;
    $("wb-watch-bar").hidden = !state.watchOpen;
    $("wb-watch-box").hidden = !state.watchOpen;

    if (state.watchOpen) {
      // Infer domain from current query input if possible
      const raw = stripS2Prefix($("wb-input")?.value || "");
      const m = raw.match(/^(?:this\s+)?(services|lan|processes|sockets|memory|storage|devices|metrics)\b(.*)$/i);
      if (m) {
        $("watch-domain").value = m[1].toLowerCase();
        const rest = m[2].trim();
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

  function startSseFromControls() {
    const domain = $("watch-domain").value;
    const params = new URLSearchParams();
    const filter = $("watch-filter").value.trim();
    const every = $("watch-every").value.trim();
    const take = $("watch-take").value.trim();
    const changesOnly = $("watch-changes-only").checked;

    if (filter) params.set("q", filter);
    if (every) params.set("every", every);
    if (take) params.set("take", take);
    if (changesOnly) params.set("changes_only", "true");

    const qs = params.toString();
    const url = `/api/watch/${encodeURIComponent(domain)}${qs ? `?${qs}` : ""}`;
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
    const es = new EventSource(url);
    state.sseSource = es;
    updateLampAndRibbon();

    const appendFrame = (kind, raw) => {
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

    for (const evName of ["snapshot", "added", "changed", "removed", "heartbeat", "s2_error"]) {
      es.addEventListener(evName, (ev) => {
        appendFrame(evName === "s2_error" ? "error" : evName, ev.data);
      });
    }

    es.addEventListener("done", (ev) => {
      appendFrame("done", ev.data || '{"reason":"complete"}');
      stopSse(`Stream completed (${url})`);
    });

    es.onerror = () => {
      if (state.sseSource) stopSse(`Stream closed (${url})`);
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
        summary: "Register S² once via the Claude Code CLI so every session gets zero-quote system introspection and dry-run service planning.",
        facts: [
          ["Transport", "Local stdio MCP (`s2 mcp`)"],
          ["Context cost", "<250 tokens total schema"],
          ["Safety", "Dry-run blast radius receipts before mutations"]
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
        summary: "Run zero-quote Shell-Native LINQ identically across bash, zsh, fish, pwsh 7, Windows PowerShell, and cmd.exe.",
        facts: [
          ["Binary", "s2 (single static binary, zero daemon)"],
          ["Machine output", "--json or --compact (1-line NDJSON for watch)"],
          ["Cold discovery", "s2 describe · s2 ask \"gpu vram\""]
        ],
        snippetLabel: "Shell examples",
        snippet: [
          "s2 this",
          "s2 doctor",
          "s2 lan cards where dram_mb lt 8192",
          "s2 devices where bus.bottlenecked",
          "s2 service RpcSs stop --dry-run",
          "s2 watch services where status=up --compact"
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
          ["Streaming", `GET ${origin}/api/watch/{domain}`]
        ],
        snippetLabel: "curl examples",
        snippet: [
          `curl -s ${origin}/api/this/card`,
          `curl -s "${origin}/api/lan/cards?where=dram_mb%20lt%208192"`,
          `curl -s -X POST ${origin}/api/exec -H "Content-Type: application/json" -d '{"cmd":"devices where bus.bottlenecked"}'`,
          `curl -N "${origin}/api/watch/services?changes_only=true&every=1s"`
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
    const mode = state.manifest?.mode === "ro" ? "Read-only" : "Read-write";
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

    const modeText = m.mode === "ro" ? "Read-only (ro)" : "Read-write (rw)";
    if (railState) {
      const summary = `${m.mode === "ro" ? "Read-only" : "Read-write"} · ${m.adapter || "adapter"}`;
      railState.textContent = summary;
      railState.title = summary;
    }

    const rows = [
      ["Mode", modeText, m.mode === "ro" ? "Mutations rejected with 403; --dry-run plans remain available." : "Live service mutations permitted when caller is elevated."],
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
    $("about-mode").textContent = m
      ? `${m.mode === "ro" ? "read-only (ro)" : "read-write (rw)"} · ${m.elevation || "standard"}`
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
      const resp = await apiJson(`/api/ask?q=${encodeURIComponent(trimmed)}`);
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
          text: "Run in Workbench",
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

  // ---------------------------- Global Events & Init -----------------------

  function wireEvents() {
    // Top nav tabs
    for (const btn of document.querySelectorAll(".tabs .tab")) {
      btn.addEventListener("click", () => navigate(btn.dataset.view));
    }
    window.addEventListener("hashchange", () => navigate(readHashView(), false));

    // Cards controls
    $("cards-find")?.addEventListener("input", (ev) => {
      state.machineFilter = ev.target.value;
      renderCardsRail();
    });
    $("cards-refresh")?.addEventListener("click", () => {
      state.thisLenses.clear();
      state.peerCache.clear();
      bootstrap();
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
    navigate(readHashView(), false);
    bootstrap();
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
