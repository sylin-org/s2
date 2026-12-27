#!/usr/bin/env node
"use strict";

const { spawnSync } = require("node:child_process");
const { ensureBinary } = require("./install");

ensureBinary().then(bin => {
  const args = process.argv.slice(2);
  // The first native release predates the CLI version flag.
  const { version } = require("../package.json");
  if (version === "0.4.0" && args.length === 1 && ["-V", "--version"].includes(args[0])) {
    console.log("s2", version);
    return;
  }
  const result = spawnSync(bin, args, { stdio: "inherit" });
  if (result.error) throw result.error;
  process.exitCode = result.status ?? 1;
}).catch(error => {
  console.error("s2:", error.message);
  process.exitCode = 1;
});
