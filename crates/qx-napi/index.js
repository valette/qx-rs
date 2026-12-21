const path = require("path");
const fs = require("fs");

const candidates = [
  path.join(__dirname, "qx_napi.node"),
  path.join(__dirname, "../../target/release/libqx_napi.so"),
  path.join(__dirname, "../../target/debug/libqx_napi.so"),
];

const found = candidates.find((candidate) => fs.existsSync(candidate));
if (!found) {
  throw new Error(
    `qx-napi native addon not found. Checked:\n${candidates.join("\n")}`
  );
}

module.exports = require(found);
