"use strict";

const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const { createHash } = require("node:crypto");
const os = require("node:os");
const path = require("node:path");
const { target, ensureBinary } = require("../bin/install");
const pkg = require("../package.json");
const pins = require("../checksums.json");

test("every supported platform has a versioned pin", () => {
  assert.equal(pkg.name, "@sylin-org/s2");
  assert.equal(pkg.version, pins.version);
  for (const platform of pkg.os) {
    assert.match(pins.archives[target(platform, "x64")], /^[a-f0-9]{64}$/);
  }
  assert.throws(() => target("linux", "arm64"), /Unsupported/);
  assert.throws(() => target("darwin", "x64"), /Unsupported/);
});

test("install only verified bytes and reuse the installed binary", async t => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "s2-test-"));
  t.after(() => fs.rm(dir, { recursive: true, force: true }));
  const data = "example binary";
  const manifest = { ...pins, archives: { [target()]: createHash("sha256").update(data).digest("hex") } };
  await assert.rejects(ensureBinary(dir, null, { ...pins, archives: {} }), /invalid/);
  await assert.rejects(ensureBinary(dir, () => new Response("corrupt"), manifest), /mismatch/);
  assert.deepEqual(await fs.readdir(dir), []);
  const file = await ensureBinary(dir, url => {
    assert.equal(url, `https://github.com/sylin-org/s2/releases/download/v${pkg.version}/${target()}`);
    return new Response(data);
  }, manifest);
  assert.equal(await fs.readFile(file, "utf8"), data);
  assert.equal(await ensureBinary(dir, null, manifest), file);
});

test("read-only npm install falls back only on filesystem permission errors", async () => {
  const { installWithFallback, cacheDirectory } = require("../bin/install");
  for (const code of ["EROFS", "EACCES"]) {
    const calls = [];
    const dir = await installWithFallback(dest => {
      calls.push(dest);
      if (calls.length === 1) throw Object.assign(new Error(code), {code});
      return dest;
    });
    assert.equal(dir, cacheDirectory());
    assert.equal(calls.length, 2);
    assert.ok(dir.endsWith(require("node:path").join("sylin","s2",pkg.version)));
  }
  await assert.rejects(() => installWithFallback(() => { throw new Error("checksum"); }), /checksum/);
});

test("ia32 selects static Linux", () => assert.equal(target("linux","ia32"),"s2-linux-i686-musl"));
