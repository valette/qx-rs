# qx-rs

A fast, standalone **Rust compiler** for Qooxdoo 7 & 8 projects (`compile`, `deploy`, `serve`, and `meta`).

`qx-rs` focuses strictly on compilation, bundling, minification, API metadata generation, dev serving, and deployment — eliminating Node.js/Babel/Terser/Browserify overhead during builds. For non-compiler commands (`qx pkg`, `qx test`, `qx lint`, `qx migrate`, `qx create`), continue using the standard `qx` CLI.

---

## Architecture

| Crate | Purpose |
| :--- | :--- |
| `crates/qx-core` | Pure-Rust compiler engine (no Node/N-API deps): library/manifest scanner (`json5`), `oxc` AST env-folding + Qooxdoo rewriter (`rayon` parallel), dependency graph solver, `rolldown` CommonJS/ESM bundler, `imagesize` resource sync, `.po` + CLDR (`quick-xml`) i18n, `MetaDatabase` + native `qxl.apiviewer` generator, boot loader emitter, `oxc_minifier`, and `deploy`. |
| `crates/qx-cli` | Standalone `qx-rs` binary (`clap` + `notify` watcher + built-in HTTP dev server). |

Key Rust dependencies: `oxc` (`=0.158.0`), `rolldown` (`=1.3.2`), `rayon`, `indexmap`, `imagesize`, `quick-xml`, `json5`, `notify` (`7`).

---

## Installation

### Via npm (prebuilt binary)

```bash
npm install -D qx-rs
npx qx-rs --version
```

Prebuilt binaries are published for Linux (`x64`, `arm64`), macOS (`x64`, `arm64`), and Windows (`x64`) via optional platform packages (`qx-rs-*`). You can also override the binary path with `QX_RS_BIN=/path/to/qx-rs`.

### Building from source

```bash
cd qx-rs
cargo build --release --workspace
```

The standalone binary is produced at `target/release/qx-rs`.

Run the test suite:

```bash
cargo test --workspace
```

---

## Quick Start

From inside a Qooxdoo project directory (such as `desk-ui/`), `project_dir` defaults to `.`:

```bash
# Development source build (uses compile.json's defaultTarget)
qx-rs compile

# Watch mode (incremental rebuilds on save with 150 ms debounce)
qx-rs compile --target source --watch

# Production minified build
qx-rs compile --target build --clean

# Production build + deploy with source maps and embedded sources (for DevTools)
qx-rs deploy --source-maps --save-source-in-map --clean --out compiled/dist

# Continuous watch-compile + local HTTP dev server (default port 8080 or compile.json serve.listenPort)
qx-rs serve --listen-port 8080

# Generate compiled/meta/*.json and compiled/meta/db.json only
qx-rs meta
```

---

## Measured Benchmarks (`qx` vs `qx-rs`)

Measured via `bench/bench.py` (clean builds, `--clean` on every target):

| Project | Step | `qx` (s) | `qx-rs` (s) | Speedup |
| :--- | :--- | ---: | ---: | ---: |
| `qxl.widgetbrowser` | `source` | 68.81 | **0.40** | **171.2x** |
| `qxl.widgetbrowser` | `build` | 55.27 | **0.95** | **58.2x** |
| `qxl.widgetbrowser` | `deploy` | 59.93 | **1.14** | **52.6x** |
| `qxl.playground` | `source` | 85.57 | **0.80** | **106.8x** |
| `qxl.playground` | `build` | 108.29 | **1.73** | **62.5x** |
| `qxl.playground` | `deploy` | 106.27 | **2.15** | **49.4x** |
| `qxl.mobileshowcase` | `source` | 53.84 | **0.30** | **178.2x** |
| `qxl.mobileshowcase` | `build` | 57.59 | **0.73** | **79.1x** |
| `qxl.mobileshowcase` | `deploy` | 57.60 | **0.77** | **75.0x** |
| `desk-ui` | `source` | 123.14 | **3.01** | **40.9x** |
| `desk-ui` | `build` | 182.22 | **5.20** | **35.1x** |
| `desk-ui` | `deploy` | 188.89 | **7.21** | **26.2x** |

**Geometric-mean speedups (4 projects)**: `source` **107.4x**, `build` **56.4x**, `deploy` **47.5x**.

---

## Supported CLI Options

### `qx-rs compile [project_dir]`

| Option | Short | Default | Description |
| :--- | :---: | :--- | :--- |
| `--config-file <path>` | `-c` | `compile.json` | Alternate config file path |
| `--target <source\|build>` | `-t` | `compile.json` `defaultTarget` | Target type |
| `--output-path-prefix <dir>` | — | none | Prefix applied to target output directory |
| `--locale <loc>` | `-l` | `compile.json` `locales` | Repeatable locale override |
| `--set-env <key=val>` | — | none | Repeatable environment override (`true`/`false`/number/string) |
| `--app-name <names>` | — | all | Comma-separated application name filter |
| `--app-class <class>` | — | from config | Override application class |
| `--app-theme <class>` | — | from config | Override application theme class |
| `--app-group <group>` | — | all | Compile only applications in this group |
| `--watch` | `-w` | `false` | Watch source files and recompile incrementally |
| `--watch-debug` | — | `false` | Log changed paths triggering watch rebuilds |
| `--clean` | `-D` | `false` | Delete target output directory before compiling |
| `--erase <bool>` | `-e` | `true` | Auto-erase output dir when env or compiler version changes |
| `--minify <mode>` | `-m` | `mangle` | Build target minification: `off`, `minify`, `mangle` |
| `--mangle-privates <bool>` | — | `true` | Mangle private identifiers (`__foo`) |
| `--save-unminified` | `-u` | `false` | Save `index.js.unminified` (build target only) |
| `--save-source-in-map` | — | `false` | Keep `sourcesContent` in source maps |
| `--source-map-relative-paths` | — | `false` | Make source map `sources` paths relative to project dir |
| `--js-target <target>` | — | none | Downlevel JS syntax via `oxc_transformer` + `rolldown` (e.g. `es2018`, `es2020`, `chrome80`, or browserslist query) |
| `--inline-external-scripts` | — | `false` | Inline local `urisBefore` scripts (e.g. `jszip.js`) into `index.js` |
| `--add-created-at` | — | `false` | Inject `qx.$$createdAt` metadata on objects |
| `--verbose-created-at` | — | `false` | Include stack traces in `qx.$$createdAt` |
| `--write-library-info <bool>` | `-I` | `true` | Emit `qx.libraryInfoMap` in `EnvSettings` |
| `--write-compile-info` | — | `false` | Write `<app>/compile-info.json` summary |
| `--write-all-translations` | — | `false` | Emit all `.po` entries instead of only referenced `msgid`s |
| `--update-po-files` | — | `false` | Update app `.po` files with newly discovered `msgid`s |
| `--library-po <policy>` | — | `ignore` | Library translation policy: `ignore`, `untranslated`, `all` |
| `--local-fonts <bool>` | — | `true` | Prefer local font files over CDNs |
| `--warn-as-error` | `-E` | `false` | Fail the build on compiler warnings or missing modules |
| `--verbose` | `-v` | `false` | Enable verbose progress logging |
| `--quiet` | `-q` | `false` | Suppress normal progress output |

### `qx-rs serve [project_dir]`

Runs an initial compile, starts a zero-dependency local HTTP/1.1 dev server (with permissive dev CORS/CSP headers), and continues watching source files for incremental rebuilds. Accepts all `qx-rs compile` flags (except `--watch`, which is always enabled) plus:

| Option | Short | Default | Description |
| :--- | :---: | :--- | :--- |
| `--listen-port <port>` | `-p` | `compile.json` `serve.listenPort` or `8080` | Port to listen on |
| `--host <addr>` | — | `127.0.0.1` | Host/interface to bind |
| `--show-startpage [bool]` | `-S` | auto | Serve the built-in startpage listing compiled apps (auto-enabled when no single default browser app exists) |

Also exposes `/serve.api/apps.json` with compiled target and application metadata. Note: custom JS `compile.js` Express middleware hooks (`beforeStart` / `afterStart`) are not executed.

### `qx-rs deploy [project_dir] --out <dir>`

Supports `--out` (`-o`), `--source-maps` (`-m`), `--clean` (`-D`), `--erase` (`-e`), `--config-file` (`-c`), `--output-path-prefix`, `--locale` (`-l`), `--set-env`, `--app-name`, `--app-class`, `--app-theme`, `--app-group`, `--save-source-in-map`, `--source-map-relative-paths`, `--js-target`, `--inline-external-scripts`, `--mangle-privates`, `--write-compile-info`, `--write-all-translations`, `--local-fonts`, `--verbose` (`-v`), and `--quiet` (`-q`).

> Note: `compile` uses `-u` for `--save-unminified` (no short flag on `--update-po-files`) and `-m` for `--minify`. `deploy` uses `-m` for `--source-maps` (matching `qx deploy`).
>
> Note: When deploying with `--source-maps`, also pass `--save-source-in-map` so `sourcesContent` is embedded in `index.js.map`; otherwise DevTools will try to fetch original class paths over HTTP and return 404s when `source/` is not served.
>
> Note: `--js-target` uses `HelperLoaderMode::External` so ESM helper imports never leak into classic Qooxdoo scripts. Targets like `es2018`–`es2022` typically require no helpers, whereas older targets such as `es2015` may emit `babelHelpers.*` references that are not currently bundled into `polyfill.js`.

---

## Missing / Candidate Future Options

The following `qx` flags and commands are **intentionally not implemented yet** and are candidates for future versions:

### Unimplemented `qx compile` / `qx deploy` Flags
- `--download` (`-d`) — automatic package downloading (use `qx pkg install`).
- `--typescript` (`-T`) — `qooxdoo.d.ts` TypeScript declaration writer.
- `--minify beautify` — formatted JS output (`--minify off` leaves unminified output).
- `--bundling` (`-b`) — disabling/customizing bundle splitting (all code currently emits into boot package `0`).
- `--force` (`-F`) — force-override warnings.
- `--feedback` (`-f`) — terminal gauge progress bar.
- `--machine-readable` (`-M`) — structured JSON diagnostic output.
- `--colorize` — ANSI color toggle.
- Node applications (`"type": "node"`) and target `"application-types"` filtering — all applications in `compile.json` are currently bundled for the browser, so Node-only apps (such as `qxl.apiviewer`'s `createclassdb`) warn on Node built-ins like `fs` / `child_process`; pass `--app-name <browser_app>` if needed.
- Custom JS `compile.js` plugin hooks (see [Custom JS `compile.js` Plugin Hooks](#custom-js-compilejs-plugin-hooks) below).

### Custom JS `compile.js` Plugin Hooks

`qxl.apiviewer` is implemented natively in Rust (`crates/qx-core/src/apiviewer.rs`), while arbitrary third-party Node `compile.js` scripts are not executed.

- **Why general support is difficult:** Qooxdoo `compile.js` plugins define `qx.Class.define(...)` subclasses of `qx.tool.cli.api.CompilerApi` and `qx.tool.cli.api.LibraryApi` and attach listeners (e.g. `writingApplication`, `writtenMetaData`, `making`/`made`) that reach into live Qooxdoo Node.js compiler objects (`Analyser`, `Maker`, `Target`, `ApplicationMeta`, `MetaDatabase`). Emulating that object graph across a Rust↔Node IPC bridge would be complex and brittle.
- **Performance impact:**
  - Keeping `qxl.apiviewer` native in Rust preserves full speed (0 ms Node overhead).
  - Delegating `qxl.apiviewer` back to JS would significantly slow down API builds (~0.5–1.5 s Node + `@qooxdoo/framework` startup plus single-threaded JS `CreateClassDb` metadata processing).
  - **Narrower future candidate:** supporting boundary-only hooks (`CompilerApi.load()` for dynamic config and `afterDeploy()` / `afterProcessFinished()` post-hooks using plain JSON data), which would only incur Node startup overhead when a custom `compile.js` is present (zero cost otherwise).

### Upstream Qooxdoo Compiler Test Suite

The upstream `qooxdoo/qooxdoo` (`@qooxdoo/framework`) repository includes compiler unit tests (`qx.test.compiler.ClassFile` with `unittest/compiler/classIssue*.js` fixtures in the git repo, `qx.test.compiler.jsdoc.Parser`, and `qx.test.tool.utils.Utils`, run via `qx test`) as well as `tape`/`dirsum` integration tests.

- **Future candidate (not yet integrated):** porting the `ClassFile` and JSDoc regression cases into `qx-core` Rust unit tests and/or running differential `qx` vs `qx-rs` tests against upstream fixtures.

### Non-Compiler `qx` Commands (use `qx`)
- `qx pkg` (`update`, `install`, `upgrade`)
- `qx test`, `qx lint`, `qx migrate`, `qx create`

---

## Known Notes

- **`qx_packages/` must be installed first (`qx pkg install`)**: `qx-rs` does not auto-download Qooxdoo packages. If a project lists dependencies in `qx-lock.json` (e.g. `qxl.versionlabel`, `deprecated.qx.io.remote`) that are not yet installed under `qx_packages/`, `qx-rs` emits `warning: Missing library ... — run 'qx pkg install'` and unresolved-symbol warnings (for example, `qxl.versionlabel.VersionLabel` in standalone `qxl.apiviewer` or `qxl.demobrowser`). Run `qx pkg install` once, then compile/serve with `qx-rs`.
