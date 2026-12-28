"use strict";

const { createHash, randomUUID } = require("node:crypto");
const fs = require("node:fs/promises");
const path = require("node:path");
const pkg = require("../package.json");
const pins = require("../checksums.json");
const assets = new Map([
  ["win32", "s2-windows-x86_64.exe"],
  ["linux", "s2-linux-x86_64-musl"],
  ["freebsd", "s2-freebsd-x86_64"],
]);

function target(platform = process.platform, arch = process.arch) {
  if (platform === "linux" && arch === "ia32") return "s2-linux-i686-musl";
  if (arch !== "x64" || !assets.has(platform)) {
    throw new Error(`Unsupported S² platform: ${platform}-${arch}`);
  }
  return assets.get(platform);
}

const VENDOR_DIR = path.join(__dirname, "..", "vendor");
function cacheDirectory(env = process.env, platform = process.platform) {
  const base = platform === "win32" ? env.LOCALAPPDATA : env.XDG_CACHE_HOME;
  return path.join(base && path.isAbsolute(base) ? base : path.join(require("node:os").homedir(), ".cache"),
    "sylin", "s2", pkg.version);
}

async function installWithFallback(write, vendor = VENDOR_DIR, cache = cacheDirectory) {
  try {
    return await write(vendor);
  } catch (error) {
    if (!["EACCES", "EROFS", "EPERM"].includes(error.code)) throw error;
    return write(cache());
  }
}

async function ensureBinary(dir = VENDOR_DIR, request = fetch, manifest = pins) {
  return installWithFallback(dest => install(dest, request, manifest), dir);
}

async function install(dir, request, manifest) {
  const asset = target();
  const expected = manifest.archives[asset];
  if (manifest.version !== pkg.version || manifest.algorithm !== "sha256" ||
      !/^[a-f0-9]{64}$/.test(expected)) {
    throw new Error(`Missing or invalid SHA-256 pin for ${asset}`);
  }
  const dest = path.join(dir, asset);
  try {
    const info = await fs.lstat(dest);
    if (!info.isFile() || info.size > 128 * 1024 * 1024 ||
        createHash("sha256").update(await fs.readFile(dest)).digest("hex") !== expected)
      throw new Error("Cached binary checksum mismatch");
    return dest;
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
  }

  await fs.mkdir(dir, { recursive: true });
  await fs.access(dir, fs.constants.W_OK);
  const url = `https://github.com/sylin-org/s2/releases/download/v${pkg.version}/${asset}`;
  const response = await request(url, { signal: AbortSignal.timeout(120000) });
  if (!response.ok || !response.body) throw new Error(`Download failed: HTTP ${response.status}`);
  const tmp = dest + "." + randomUUID();
  const hash = createHash("sha256");
  let size = 0;
  try {
    const file = await fs.open(tmp, "wx", 0o600);
    try {
      for await (const chunk of response.body) {
        size += chunk.length;
        if (size > 128 * 1024 * 1024) throw new Error("Oversized S² binary");
        hash.update(chunk);
        await file.writeFile(chunk);
      }
    } finally {
      await file.close();
    }
    if (!size || hash.digest("hex") !== expected) throw new Error(`SHA-256 mismatch for ${asset}`);
    await fs.chmod(tmp, 0o755);
    await fs.rename(tmp, dest);
  } finally {
    await fs.rm(tmp, { force: true });
  }
  return dest;
}

module.exports = { target, ensureBinary, cacheDirectory, installWithFallback };
if (require.main === module && process.env.S2_SKIP_DOWNLOAD !== "1") {
  ensureBinary().catch(error => {
    console.error("s2:", error.message);
    process.exitCode = 1;
  });
}
