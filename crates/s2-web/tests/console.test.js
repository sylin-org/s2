const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

// Exercise the embedded Console's functions without starting its DOM or network clients.
const app = readFileSync(join(__dirname, "../ui/app.js"), "utf8");
const ui = {};
vm.runInNewContext(app.replace('  "use strict";', `
  "use strict";
  Object.assign(globalThis, { receiptDisposition, requireReceipt, updateCounts, displayedCeiling, actionCommand, quoteShellArg, instancePath, commandMethod,
    selectionStatus, renderSelectionReceipt, confirmedPolicyPreview, pinnedSelector, matchesUpdatePreview, commandPair });
  return;
`), ui);

test("an update receipt needs positive evidence", () => {
  for (const outcome of ["failed", "incomplete", "elevation_required", "already_running",
                         "planned_dry_run", "future", undefined]) {
    assert.equal(ui.receiptDisposition({ outcome, message: "Success" }, false).accepted, false);
  }
  assert.equal(ui.receiptDisposition({ outcome: "started", dry_run: true }, false).accepted, false);
  assert.equal(ui.receiptDisposition({ outcome: "planned_dry_run", dry_run: true, disposition: "preview" }, true).accepted, true);
  assert.equal(ui.receiptDisposition({ outcome: "applied", dry_run: false, disposition: "complete" }, false).accepted, true);
});

test("count actual admissions and retain skipped destinations", () => {
  const summary = ui.updateCounts({
    results: ["started", "elevation_required", "already_running"].map(outcome => ({ response: { outcome, dry_run: false, disposition: outcome === "started" ? "accepted" : "failed" } })),
    failures: [{ kind: "timeout" }],
    skipped_hosts: ["a"]
  }, false);
  assert.deepEqual({ ...summary }, { ok: 1, failed: 3, skipped: 1 });
  assert.equal(ui.updateCounts({}, false).ok, 0);
});

test("show the server ceiling on a composite read even when the default is wider", () => {
  const response = {
    policy: { defaults: { read: "mesh" } },
    effective_ceilings: { "system.audio": { read: "local" } }
  };
  assert.equal(ui.displayedCeiling(response, "system.audio", "read"), "local");
  assert.equal(ui.displayedCeiling({}, "system.audio", "read"), "off");
});

test("unknown outcomes and unconfirmed receipts cannot produce success messages", () => {
  assert.throws(() => ui.requireReceipt({ outcome: "applied", dry_run: false }, false));
  assert.throws(() => ui.requireReceipt({ outcome: "future", disposition: "unknown", dry_run: false }, false));
  assert.throws(() => ui.requireReceipt({ outcome: "started", disposition: "accepted", dry_run: true }, false));
  assert.equal(ui.requireReceipt({ outcome: "applied_pending_reboot", disposition: "pending_reboot", dry_run: false }, false), "applied_pending_reboot");
});

test("operation buttons use the same subject and verb for preview and commit", () => {
  for (const [ns, subject, verb] of [
    ["system.power.reboot", "power", "reboot"],
    ["system.power.policy.awake", "power.policy", "awake"],
    ["system.power.policy.restore", "power.policy", "restore"],
    ["system.update.install", "update", "install"],
    ["system.package.updates.install", "package.updates", "install"],
    ["system.package.suggestion.install", "package.suggestion", "install"],
    ["system.clock.sync", "clock", "sync"],
    ["system.clipboard.clear", "clipboard", "clear"],
    ["package.suggestion.install", "package.suggestion", "install"],
    ["system.substrate.restart", "substrate", "restart"]
  ]) {
    assert.equal(ui.actionCommand(ns, true), `${subject} plan ${verb}`);
    assert.equal(ui.actionCommand(ns, false), `${subject} do ${verb}`);
  }
  assert.equal(ui.instancePath("service", "nginx"), "service/nginx");
  assert.equal(ui.instancePath("service", "nginx.service"), "service[nginx.service]");
  assert.equal(ui.quoteShellArg("and"), '"and"');
});

const html = readFileSync(join(__dirname, "../ui/index.html"), "utf8");
const presets = [...html.matchAll(/data-(?:windows-)?cmd="([^"]+)"/g)].map(match => match[1]);

test("all Workbench examples are unique GET commands using bare clauses", () => {
  assert.equal(new Set(presets).size, presets.length);
  for (const cmd of ["card", "suggestions where installable=true plan install", "updates plan install",
                     "updates where manager=wua plan install", "power.policy plan awake", "package plan refresh and upgrade"]) {
    assert.ok(presets.includes(cmd), cmd);
  }
  for (const cmd of presets) {
    assert.equal(ui.commandMethod(cmd), "GET", cmd);
    assert.doesNotMatch(cmd, /--|\brun\s/);
  }
  assert.doesNotMatch(app + html, /--(?:details|dry-run|apply)\b|["'\x60]run\s/i);
});

test("route reads and plans separately from live actions, including command batches", () => {
  for (const cmd of ["describe", "snapshot", "fleet/demo plan set clock.zone UTC",
    'service.inventory where name="do this"', "power.policy plan restore", "package plan refresh and upgrade"]) {
    assert.equal(ui.commandMethod(cmd), "GET", cmd);
  }
  for (const cmd of ["s2 set host.name demo", "fleet/demo set clock.zone UTC", "updates do install",
    "service/nginx do restart", "package plan refresh then power do cancel", "card also set host.name demo"]) {
    assert.equal(ui.commandMethod(cmd), "POST", cmd);
  }
});

// Exercise the real DOM builders with text-only nodes and no browser/network dependencies.
function node() {
  return { textContent: "", children: [], setAttribute() {}, addEventListener() {},
    appendChild(child) { this.children.push(child); return child; } };
}
ui.document = { createElement: node, createElementNS: node, createTextNode: textContent => ({ textContent }) };
function contents(el) {
  return [el.textContent, ...(el.children || []).map(contents)].join(" ");
}

test("confirmation drawers display both commands with their correct modes", () => {
  const text = contents(ui.commandPair("fleet/all update do install scope=security"));
  assert.match(text, /Preview\s+fleet\/all update plan install scope=security/);
  assert.match(text, /Live\s+fleet\/all update do install scope=security/);
});

const candidate = { manager: "apt", name: "tool", version: "1:2.0-1", available_version: "1:2.1-1",
  arch: "amd64", origin: "system", update_available: true };
function preview() {
  const action = "system.package.updates.install";
  return { action, mode: "plan", source: "system.package.updates", verb: "install",
    disposition: "preview", outcome: "preview", matched_count: 1, attempted_count: 0,
    succeeded_count: 0, failed_count: 0, skipped_count: 0, unattempted_count: 0,
    items: [{ key: "tool", outcome: "preview", attempted: false }],
    transaction_receipt: { namespace: action, dry_run: true, verb: "install", outcome: "planned_dry_run",
      current: { targets: [{ ...candidate, installed_version: candidate.version, candidate_version: candidate.available_version }],
        dependencies: ["child@3"], blocked: [], proof: ["native proof"], reboot_required: null } } };
}

test("selection cards explain no matches, preview, drift, partial and verified readback", () => {
  const r = preview();
  const text = contents(ui.renderSelectionReceipt(r));
  for (const label of ["Preview", "1 matched", "0 attempted", "0 succeeded", "0 failed", "0 unattempted",
                       "Dependencies: child@3", "Reboot required: unknown", "1:2.1-1"]) assert.ok(text.includes(label), label);
  assert.match(contents(ui.renderSelectionReceipt({ ...r, outcome: "no_change", items: [],
    matched_count: 0, transaction_receipt: null })), /No matching items/);
  r.mode = "do";
  r.disposition = "partial";
  r.items[0] = { key: "tool", outcome: "failed", message: "Candidate changed" };
  assert.match(contents(ui.renderSelectionReceipt(r)), /Partial/);
  r.items[0].outcome = "drift_detected";
  assert.match(contents(ui.renderSelectionReceipt(r)), /Selection drift.*Candidate changed/);
  r.disposition = "complete";
  r.succeeded_count = r.attempted_count = 1;
  r.transaction_receipt.dry_run = false;
  r.transaction_receipt.outcome = "verified";
  assert.notEqual(ui.selectionStatus(r)[0], "Verified");
  r.items[0] = { key: "tool", attempted: true, outcome: "succeeded" };
  assert.equal(ui.selectionStatus(r)[0], "Verified");
});

test("pinned install requires the exact previewed candidate and disclosed proof", () => {
  const r = preview();
  assert.equal(ui.matchesUpdatePreview(r, candidate), true);
  assert.match(ui.pinnedSelector(candidate), /version="1:2.0-1" and available_version="1:2.1-1" and arch="amd64"/);
  assert.equal(ui.pinnedSelector({ ...candidate, manager: "winget" }), null);
  assert.equal(ui.pinnedSelector({ ...candidate, name: "x then power do reboot" }), null);
  assert.doesNotMatch(ui.pinnedSelector({ ...candidate, manager: "wua", arch: "" }), /arch=/);
  assert.equal(ui.matchesUpdatePreview(r, { ...candidate, available_version: "3" }), false);
  r.transaction_receipt.current.blocked.push("held");
  assert.equal(ui.matchesUpdatePreview(r, candidate), false);
  assert.equal(ui.selectionStatus(r)[0], "Blocked");
  r.transaction_receipt.current.blocked = [];
  r.transaction_receipt.current.proof = [];
  assert.equal(ui.matchesUpdatePreview(r, candidate), false);
});

test("power policy only arms the matching operation on a clear plan", () => {
  const r = { namespace: "system.power.policy.awake", disposition: "preview", dry_run: true,
    current: { operation: "awake", blockers: [], changes: [{}] } };
  assert.equal(ui.confirmedPolicyPreview(r, "awake"), true);
  assert.equal(ui.confirmedPolicyPreview(r, "restore"), false);
  r.current.blockers.push("elevation required");
  assert.equal(ui.confirmedPolicyPreview(r, "awake"), false);
});
