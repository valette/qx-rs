#!/usr/bin/env node
"use strict";

const { spawnSync } = require("child_process");
const path = require("path");

const PLATFORM_PACKAGES = {
  "linux-x64": { pkg: "qx-rs-linux-x64-gnu", bin: "qx-rs" },
  "linux-arm64": { pkg: "qx-rs-linux-arm64-gnu", bin: "qx-rs" },
  "darwin-x64": { pkg: "qx-rs-darwin-x64", bin: "qx-rs" },
  "darwin-arm64": { pkg: "qx-rs-darwin-arm64", bin: "qx-rs" },
  "win32-x64": { pkg: "qx-rs-win32-x64", bin: "qx-rs.exe" },
};

function resolveBinary() {
  if (process.env.QX_RS_BIN) {
    return process.env.QX_RS_BIN;
  }

  const key = `${process.platform}-${process.arch}`;
  const entry = PLATFORM_PACKAGES[key];
  if (!entry) {
    console.error(`qx-rs: unsupported platform "${key}".`);
    console.error(
      `Supported platforms: ${Object.keys(PLATFORM_PACKAGES).join(", ")}.`
    );
    console.error(
      "You can build from source with Cargo or point QX_RS_BIN to a compiled binary."
    );
    process.exit(1);
  }

  try {
    const pkgJsonPath = require.resolve(`${entry.pkg}/package.json`);
    return path.join(path.dirname(pkgJsonPath), "bin", entry.bin);
  } catch {
    console.error(
      `qx-rs: failed to locate optional platform package "${entry.pkg}".`
    );
    console.error(
      "Try reinstalling without --no-optional, or set QX_RS_BIN to a compiled binary."
    );
    process.exit(1);
  }
}

const binPath = resolveBinary();
const result = spawnSync(binPath, process.argv.slice(2), { stdio: "inherit" });

if (result.error) {
  console.error(`qx-rs: failed to execute ${binPath}: ${result.error.message}`);
  process.exit(1);
}
if (result.signal) {
  process.kill(process.pid, result.signal);
}
process.exit(result.status === null ? 1 : result.status);
