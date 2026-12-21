# Porting the Qooxdoo Compiler to Rust: Feasibility Analysis & Implementation Plan

## 1. Executive Verdict

**Short answer:** Porting the **core Qooxdoo compiler** needed to build, bundle, watch, and deploy [`desk-ui`](file:///home/valette/git/desk-dev/desk-ui/compile.json) is **moderately difficult (~3–5 weeks, ~6,000–8,500 LOC of Rust)**—and **very achievable today** because the hardest 80% of JavaScript compiler engineering (JS/TS/JSX parsing, lexical scope resolution, ES target downleveling, source maps, CommonJS/ESM bundling, and minification) is already solved by mature Rust crates ([`oxc`](https://oxc.rs/) and [`rolldown`](https://rolldown.rs/)).

However, porting **100% of the entire `qx` CLI ecosystem** as a drop-in replacement for *every* third-party Qooxdoo project is **much harder (~3–4 months)**, primarily because Qooxdoo packages can ship arbitrary Node.js [`compile.js`](file:///home/valette/git/desk-dev/desk-ui/qx_packages/qooxdoo_qxl_apiviewer_v2_0_1/compile.js) plugins that mutate internal Qooxdoo JS compiler objects at build time.

| Option | Scope | Difficulty | Est. Effort | Est. Clean Build (`desk-ui`) | Eliminates Node.js? |
| :--- | :--- | :---: | :---: | :---: | :---: |
| **Option B → A (Best Incremental Path)** | **Start with Option B (`napi-rs` hybrid), then strangle-migrate remaining stages into Option A (`qx-rs` CLI)** | **Medium → Medium-High** | **1.5–2 wks (B) + 2–3 wks (→A)** | **~4–7 s (B) → ~1.2–2.0 s (A)** | **Once Stage A finishes (~95% code reuse)** |
| **Option A (Direct Standalone)** | **Standalone Rust compiler (`qx-rs`)** covering `compile`, `deploy`, `--watch`/dev server, `apiviewer` metadata, and `qx pkg` | **Medium-High** | **3–5 weeks** (~6.5k–8.5k LOC) | **~1.2–2.0 s** *(vs ~100 s today)* | **Yes** (single static binary) |
| **Option B (Hybrid Only)** | **Hybrid `napi-rs` Rust core** replacing [`ClassFile.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/ClassFile.js) (Babel) + [`Uglify.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/targets/meta/Uglify.js) (Terser) inside `qx` | **Medium** | **1.5–2 weeks** (~2.5k LOC) | **~4–7 s** | No (keeps Node CLI & `compile.js` hooks) |
| **Option C (Full Upstream)** | **1:1 `qx` CLI clone** (`lint`, `test`, `migrate`, `es6ify`, `create`, JS runtime bridge for arbitrary `compile.js` plugins) | **Very High** | **3–4 months** (~20k+ LOC) | **~1.2–2.0 s** | Mostly (except JS test/plugin runners) |

---

## 2. What the Qooxdoo Compiler Actually Does in `desk-ui`

In `@qooxdoo/framework@7.9.4`, the compiler is self-hosted under [`source/class/qx/tool/`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/) (**33,829 LOC** total across 115 JS files, pre-bundled into a 2.74 MB [`lib/compiler/index.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/lib/compiler/index.js)):

- **`qx.tool.compiler` (16,838 LOC)**: The actual compiler engine (`Analyser`, `ClassFile`, `Application`, `Library`, `MetaDatabase`, `Cldr`, `Translation`, `resources/*`, `targets/*`, `TypeScriptWriter`).
- **`qx.tool.cli` (10,235 LOC)**: CLI commands (`compile`, `deploy`, `pkg`, `serve`, `watch`, `lint`, `test`, `create`, `migrate`) and [`CompilerApi`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/cli/api/CompilerApi.js).
- **`qx.tool.utils` & `migration` (6,756 LOC)**: Tolerant JSON5 parser/writer, HTTP helpers, file syncing, legacy migrations.

When building [`desk-ui`](file:///home/valette/git/desk-dev/desk-ui/package.json), the compiler processes:
1. **1,916 available source classes** (48 in [`desk-ui/source/class`](file:///home/valette/git/desk-dev/desk-ui/source/class), 161 in [`qx_packages/`](file:///home/valette/git/desk-dev/desk-ui/qx_packages), 1,707 in `@qooxdoo/framework`), pruning and transpiling **1,544 reachable classes** into [`compiled/*/transpiled/`](file:///home/valette/git/desk-dev/desk-ui/compiled/source/transpiled).
2. **5 sequential Babel passes per file** (`passPerPreset: true` in [`ClassFile.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/ClassFile.js#L350-L398)): dead-code elimination → Qooxdoo AST rewrite & scope tracker → `@babel/preset-env` → `@babel/preset-typescript` → `@babel/preset-react` → project [`babel.config.json`](file:///home/valette/git/desk-dev/desk-ui/babel.config.json).
3. **~55 CommonJS/ESM `require(...)` imports** across 8 `desk.*` classes (`three` + JSM loaders, `ace-builds`, `d3`, `billboard.js`, `desk-web`, `@xterm/xterm`, `socket.io-client`, `chalk`, plus Node `crypto`/`path`/`util`/`events`), bundled via Browserify into a **14.4 MB [`commonjs-browserify.js`](file:///home/valette/git/desk-dev/desk-ui/compiled/source/desk-ui/commonjs-browserify.js)**.
4. **2 applications** defined in [`compile.json`](file:///home/valette/git/desk-dev/desk-ui/compile.json): `desk-ui` and `apiviewer` (`qxl.apiviewer.Application`), plus `en`/`fr` locales and Tango icon theme assets.
5. **Terser minification** in `--target build` / `qx deploy`, producing a **10.3 MB [`index.js`](file:///home/valette/git/desk-dev/desk-ui/compiled/build/desk-ui/index.js)** and 2.6 MB source map (~1m42s clean build).

---

## 3. Subsystem-by-Subsystem Difficulty & Rust Crate Mapping

```mermaid
flowchart LR
    subgraph Inputs["Workspace Inputs"]
        CFG["compile.json / Manifest.json\nqx-lock.json / babel.config.json"]
        SRC["1,916 Class Files (.js)\ndesk + qx_packages + qx"]
        NPM["node_modules/\n(three, ace, d3, desk-web...)"]
        RES["Resources, Icons, .po, CLDR"]
    end

    subgraph RustCore["qx-rs Parallel Pipeline (Rust + Rayon)"]
        SCAN["1. Workspace & Library Scanner\n(serde + json5 + walkdir)"]
        OXC["2. Parallel Class Analyser & Rewriter\n(oxc_parser + oxc_semantic + oxc_transformer)"]
        GRAPH["3. Load/Defer/Construct Dependency Solver\n(indexmap deterministic graph)"]
        BUNDLE["4. CJS/ESM Module Bundler\n(rolldown + node-polyfills)"]
        ASSETS["5. Asset, .po, CLDR & MetaDB Processor\n(imagesize + grass + quick-xml)"]
        EMIT["6. Target Emitter & Minifier\n(loader.tmpl.js + oxc_minifier + sourcemap)"]
    end

    CFG --> SCAN --> OXC
    SRC --> OXC --> GRAPH --> EMIT
    OXC -->|"detected require()s"| BUNDLE --> EMIT
    RES --> ASSETS --> EMIT
    NPM --> BUNDLE
```

| Subsystem | Qooxdoo Source | JS LOC | Rust Difficulty | Recommended Rust Crates & Approach |
| :--- | :--- | :---: | :---: | :--- |
| **1. Config & Manifest Loader** | `makers/*`, `Library.js`, `utils/json/*` | ~2,500 | **Easy** | `serde`, `serde_json`, `json5` (Qooxdoo configs allow comments), `walkdir`, `xxhash-rust` for `db.json` & `resource-db.json` cache invalidation. |
| **2. Class AST Rewriter & Scope Analyser** | [`ClassFile.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/ClassFile.js) | 3,340 | **Medium-Hard** *(Core effort)* | `oxc_parser`, `oxc_ast`, `oxc_semantic`, `oxc_transformer`, `oxc_codegen`, `rayon`. Replaces all 5 Babel passes in a single arena-allocated AST pass across all CPU cores. |
| **3. Dependency & Part Graph Solver** | [`Analyser.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/Analyser.js), [`Application.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/app/Application.js) | 2,187 | **Medium** | `indexmap` + custom recursive topological solver replicating `load`, `require`, `defer`, `construct`, and `parts` ordering. |
| **4. CJS/ESM `require()` Bundler** | [`Browserify.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/targets/meta/Browserify.js) | 244 | **Easy-Medium** *(do NOT write from scratch)* | Embed **`rolldown`** (pure Rust, built on `oxc`) or invoke `esbuild` (matching Qooxdoo 8 beta) to emit `commonjs-browserify.js` exposing global `require(...)` + browser shims for `crypto`, `path`, `util`, `events`. |
| **5. Resource Manager, Images & SCSS** | [`resources/*`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/resources/Manager.js), `WebFont.js` | 2,280 | **Easy** | `imagesize` (reads PNG/JPG/GIF/SVG dimensions from file headers in microseconds), `grass` (pure-Rust Sass compiler if `.scss` is needed), theme alias resolution (`Tango`). |
| **6. Locales (CLDR) & `.po` Translations** | [`Cldr.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/app/Cldr.js), [`Translation.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/app/Translation.js) | 1,199 | **Easy** | ~150-LOC GNU `.po` parser; `quick-xml` to read CLDR XML (or embed pre-extracted CLDR JSON tables directly in the Rust binary). |
| **7. JSDoc & `MetaDatabase` + APIViewer** | [`MetaDatabase.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/MetaDatabase.js), `jsdoc/*`, [`TypeScriptWriter.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/targets/TypeScriptWriter.js) | 2,250 | **Medium** | Custom JSDoc tag parser (`@param`, `@return`, `@asset`, `@require`, `@ignore`, `@childControl`) writing `compiled/meta/*.json` + native 150-LOC `apiindex.json` generator for `qxl.apiviewer`. |
| **8. Boot Loader, Minifier & Deploy** | [`BootJs.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/targets/meta/BootJs.js), [`BuildTarget.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/targets/BuildTarget.js), [`Deploy.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/cli/commands/Deploy.js) | 1,750 | **Medium** | `loader.tmpl.js` template substitution, `oxc_minifier`, `oxc_sourcemap` concatenation, `deploy` asset copier. |
| **9. CLI, Watch Mode, Dev Server & `pkg`** | `cli/Watch.js`, `Serve.js`, `package/*` | ~4,500 | **Easy-Medium** | `clap` (CLI), `notify` (`--watch`), `axum` (`qx serve`), `reqwest` + `zip` + `semver` (`qx pkg install/update`). |

---

## 4. The 5 Hardest Technical "Gotchas" (and How to Handle Them)

> [!IMPORTANT]
> Most of the port is straightforward data-plumbing, **except for five Qooxdoo-specific subtleties** uncovered in the codebase audit below. Designing for these upfront avoids 90% of subtle runtime bugs.

### Gotcha 1: Exact AST Rewriting Semantics in `ClassFile.js`
[`ClassFile.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/ClassFile.js) performs several non-standard JS transforms that Qooxdoo classes rely on at runtime:
1. **Context-sensitive `this.base(arguments)` & `super()` rewriting** ([lines 2018–2143](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/ClassFile.js#L2018-L2143)):
   - Inside `construct`: rewrites to `<SuperClass>.constructor.call(this, ...)`
   - Inside regular `qx.Class` `members`: rewrites to `<ClassName>.superclass.prototype.<methodName>.call(this, ...)`
   - Inside `qx.Mixin` `members`: rewrites to `qx.Mixin.baseClassMethod(this.constructor, <MixinName>, "<methodName>").call(this, ...)`
   - **Alias tracking** ([lines 1898–1921](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/ClassFile.js#L1898-L1921)): Tracks `var that = this; (function() { that.base(args); })()` across closures and substitutes `that` instead of `this`!
   - Also rewrites `this.base.apply` / `this.base.call` (slicing off the leading `arguments` element) and `this.self(arguments)` → `<ClassName>`.
2. **Compile-time Dead-Code Elimination *Before* Dependency Extraction** ([lines 960–1109](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/ClassFile.js#L960-L1109)):
   - `qx.core.Environment.get("qx.debug")` and `qx.core.Environment.select(...)` are folded into literals, boolean/arithmetic expressions (`&&`, `||`, `!`, `===`, `+-*/`) are constant-folded, and dead `if (false) { ... }` branches are stripped **before** scanning for class dependencies. If done in the wrong order, debug-only or Node/Rhino-only classes get pulled into browser builds.
3. **Private Member Mangling Across Both Identifiers AND String Literals** ([lines 2652–2709](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/ClassFile.js#L2652-L2709)):
   - Identifiers starting with `__` (except `__proto__`, `__iterator__`, `__dirname`, `__filename`) are renamed to `__name__P_<classId>_<idx>`.
   - String literals (e.g., property `apply: "__applyValue"` or `addListener` / data-binding paths) are *also* mangled **if and only if** the identifier was already seen first (`__blockedPrivates` tracking).
4. **`objects` / `_createQxObjectImpl` Injection & IIFE Wrapper** ([lines 783–815](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/ClassFile.js#L783-L815), [1615–1679](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/ClassFile.js#L1615-L1679)):
   - Prepends `qx.core.MObjectId.handleObjects(...)` into `_createQxObjectImpl`, and wraps every transpiled file in an IIFE defining `var $$dbClassInfo = ...; qx.Bootstrap.executePendingDefers($$dbClassInfo); ...; <Class>.$$dbClassInfo = $$dbClassInfo;`.

### Gotcha 2: Load vs. Defer vs. Construct Dependency Ordering
Qooxdoo is sensitive to script load order because `qx.Class.define(...)` and `defer: function(statics)` execute immediately at file load time:
- Top-level references outside functions are `load: true` dependencies.
- References inside `construct` become indirect `load: true` dependencies for any class that has a `load` dependency on that constructor ([`Analyser.js:432-458`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/Analyser.js#L432-L458)).
- `qx.core.Environment.get("foo")` creates a `load: true` dependency on the class that calls `qx.core.Environment.add("foo", ...)`.
- **Mitigation**: Validate the Rust dependency graph directly against the existing [`compiled/source/db.json`](file:///home/valette/git/desk-dev/desk-ui/compiled/source/db.json) (48,909 lines of ground-truth oracle data already in your workspace!).

### Gotcha 3: `desk-ui`'s CommonJS/ESM & Node Builtin `require()` Quirks
[`desk-ui`](file:///home/valette/git/desk-dev/desk-ui/source/class/desk/core/AddLibs.js) relies heavily on top-level and inline `require(...)` calls that mix CommonJS, ES Modules (`three/examples/jsm/...`), Node builtins (`require("crypto")`, `require("path")`, `require("util").promisify`, `require("events")`), and two fragile patterns already flagged in [`TODO.md`](file:///home/valette/git/desk-dev/desk-ui/TODO.md#L114-L125):
- [`AddLibs.js:44-58`](file:///home/valette/git/desk-dev/desk-ui/source/class/desk/core/AddLibs.js#L44-L58): `require("three/../../source/ext/CTMLoader.js")` and fallback `require("desk-ui/source/ext/CTMLoader.js")`.
- [`Slicer.js:187`](file:///home/valette/git/desk-dev/desk-ui/source/class/desk/MPR/Slicer.js#L187): dynamic `var fs = require(str)` (Node-only fallback branch).
- **Mitigation**: Use `rolldown` (or `esbuild`) configured with an external/commonjs `require` shim wrapper + browser polyfills (`crypto-browserify`, `path-browserify`, `util`, `events`), and ignore non-string-literal `require(str)` arguments during AST scanning (matching [`ClassFile.js:1849`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/ClassFile.js#L1849)).

### Gotcha 4: `compile.js` Hooks in `qx_packages` (`qxl.apiviewer` & `qxl.dialog`)
[`desk-ui/compile.json`](file:///home/valette/git/desk-dev/desk-ui/compile.json#L38-L65) builds two apps: `desk-ui` and `apiviewer`. Both `qxl.apiviewer` and `qxl.dialog` contain `compile.js` files:
- [`qxl.dialog/compile.js`](file:///home/valette/git/desk-dev/desk-ui/qx_packages/qooxdoo_qxl_dialog_v5_0_0/compile.js) only hooks `qx test` (TestCafe)—**safe to ignore** (in fact, skipping it eliminates the Qooxdoo 8 duplicate `CompilerApi` crash documented in [`QOOXDOO_8_ANALYSIS.md`](file:///home/valette/git/desk-dev/desk-ui/docs/QOOXDOO_8_ANALYSIS.md#L48-L82)!).
- [`qxl.apiviewer/compile.js`](file:///home/valette/git/desk-dev/desk-ui/qx_packages/qooxdoo_qxl_apiviewer_v2_0_1/compile.js#L75-L127) hooks `writingApplication` to run [`CreateClassDb.js`](file:///home/valette/git/desk-dev/desk-ui/qx_packages/qooxdoo_qxl_apiviewer_v2_0_1/source/class/qxl/apiviewer/CreateClassDb.js), which simply copies `compiled/meta/<class>.json` files into `resource/qxl/apiviewer/` and writes a 150-line JSON search index (`apiindex.json`).
- **Mitigation**: Implement `MetaDatabase` + the `apiviewer` JSON index generator **natively in Rust (~300 LOC total)**—zero Node.js plugin execution needed!

### Gotcha 5: `polyfill.js` & CLDR Data Packaging
- [`PolyfillJs.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/targets/meta/PolyfillJs.js) concatenates `core-js-bundle/minified.js` + `regenerator-runtime/runtime.js`. In Rust, these can either be resolved from `node_modules/@qooxdoo/framework/node_modules/` if present, embedded via `include_str!`, or omitted when targeting modern evergreen browsers (`> 0.25%, not dead`).

---

## 5. Evolving Option B → Option A (Zero-Waste Strangler-Fig Architecture)

**Yes — starting with Option B and moving to Option A afterwards is actually the lowest-risk, highest-velocity path**, with **~95% code reuse** (less than ~250 LOC of throwaway FFI glue), **provided one strict boundary rule is followed from day 1**.

### Cargo Workspace Layout for Seamless B → A Transition

```mermaid
flowchart TB
    subgraph Workspace["qx-rs Cargo Workspace"]
        CORE["crates/qx-core (Pure Rust, NO Node/N-API deps)\n• Stage B: LibrarySymbolTable + ClassFile oxc Rewriter + oxc Minifier (+ Rolldown)\n• Stage A adds: DepGraph + ResourceManager + .po/CLDR + BootJs + MetaDB/APIViewer"]
        NAPI["crates/qx-napi (~200 LOC thin napi-rs bridge)\nUsed in Stage B; optional or retired in Stage A"]
        CLI["crates/qx-cli (~400 LOC clap + notify + axum binary)\nActivated in Stage A as standalone qx-rs"]
    end

    JS["desk-ui/compile.js (~40 LOC)\nqx.Class.patch(Analyser / Uglify)"] -.->|"Stage B only"| NAPI
    NAPI --> CORE
    CLI --> CORE
```

1. **`crates/qx-core` (100% pure Rust — kept permanently)**:
   - Holds all data structures (`DbClassInfo`, `DependsOn`, `LibrarySymbolTable`, `CompileConfig`), the multi-threaded `oxc` AST rewriter/analyser (`rayon`), and the `oxc_minifier` pipeline.
   - **Critical Design Rule (No Rust → JS Callbacks)**: During `ClassFile` analysis, [`ClassFile.js`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/ClassFile.js#L2879) calls `analyser.getSymbolType(name)` synchronously during AST traversal. In Option B, **do not call back into Node.js across N-API** for `getSymbolType` (which would block `rayon` worker threads and couple `qx-core` to JS). Instead, pass the list of library root paths (`Manifest.json` directories) once into `qx-core` so Rust builds the `LibrarySymbolTable` natively. That makes both the library scanner and class compiler **100% Option-A native from day one**.
2. **Zero-Fork Hook into Qooxdoo (`desk-ui/compile.js` + `crates/qx-napi`)**:
   - Because [`qx.tool.cli.Cli`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/cli/Cli.js) automatically loads `compile.js` from the project root with all `qx.tool.compiler.*` classes live on `global.qx`, **you don't even have to fork `@qooxdoo/framework` in Option B**.
   - A ~40-line `desk-ui/compile.js` loads `qx-napi` and uses Qooxdoo's own `qx.Class.patch()` on [`qx.tool.compiler.Analyser`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/Analyser.js) (batch-compiling all reachable dirty classes in parallel via Rust `rayon` instead of one-by-one Babel `ClassFile.load`) and [`qx.tool.compiler.targets.meta.Uglify`](file:///home/valette/git/desk-dev/desk-ui/node_modules/@qooxdoo/framework/source/class/qx/tool/compiler/targets/meta/Uglify.js) (calling `oxc_minifier`).
   - **Built-in Differential Oracle**: While running Option B, a `QX_RS_VERIFY=1` flag in `compile.js` can run *both* Rust `qx-core` and JS `ClassFile` side-by-side and assert 100% identical `db.json` dependency & metadata output on every real build of `desk-ui` before retiring the JS path.
3. **`crates/qx-cli` (Standalone Option A Binary)**:
   - Once Option B is battle-tested in daily `desk-ui` builds, you incrementally add the remaining orchestration modules (`calc_dependencies`, `imagesize` resources, `.po`/CLDR, `loader.tmpl.js`, `apiviewer` index) into `crates/qx-core` and expose them via `crates/qx-cli`.
   - At cutover, only the ~200-LOC `qx-napi` wrapper and ~40-LOC `desk-ui/compile.js` shim are retired (or kept as an optional npm addon for upstream Qooxdoo users).

---

## 6. Phased Implementation Plan (Stage B First → Seamless Upgrade to Stage A)

### Stage B: Hybrid `napi-rs` Accelerator (1.5–2 weeks → ~10x–20x speedup)

#### Phase B1: Cargo Workspace, `LibrarySymbolTable` & `qx-napi` Bridge (~3 days)
- Initialize Cargo workspace (`crates/qx-core`, `crates/qx-napi`, `crates/qx-cli`) alongside `desk-ui`.
- Implement `Manifest.json` reader and parallel directory scanner in `qx-core` to construct `LibrarySymbolTable` (`class`, `package`, `member`, `environment`, resources) for `desk`, `@qooxdoo/framework`, and `qx_packages/*`.
- Create `desk-ui/compile.js` `CompilerApi` hook patching `Analyser` and `Uglify` when `qx-napi` is loaded.

#### Phase B2: Single-Pass `oxc` Class Analyser & AST Rewriter in `qx-core` (~1–1.5 weeks)
- Implement `ClassFile` in `qx-core` on top of `oxc_parser`, `oxc_semantic`, `oxc_transformer`, and `oxc_codegen`:
  1. Constant-fold `qx.core.Environment.get/select` and prune dead `if` branches.
  2. Parse `qx.Class/Mixin/Interface/Theme/Bootstrap.define` blocks, JSDoc directives (`@asset`, `@require`, `@use`, `@ignore`, `@external`), and translation calls (`this.tr*`).
  3. Rewrite `this.base`, `super`, `this.self`, `_createQxObjectImpl`, and private `__*` identifiers/strings.
  4. Resolve lexical scopes to populate `DbClassInfo` (`dependsOn`, `environment`, `assets`, `translations`, `commonjsModules`) and write IIFE-wrapped `.js` + `.js.map` files across all CPU cores with `rayon`.
- Replace Terser in `Uglify` with `oxc_minifier` + source-map composition in `qx-core`.
- **Verification**: Run `QX_RS_VERIFY=1 npx qx compile` on `desk-ui` to diff `qx-core`'s `DbClassInfo` against Babel's `compiled/source/db.json` across all 1,544 classes, and verify `desk-ui` in the browser.

#### Phase B3 (Optional Bridge Step): Native `commonjs-browserify.js` Bundler (~2–3 days)
- Add `rolldown` (or `esbuild`) CommonJS/ESM bundling + Node polyfills (`crypto`, `path`, `util`, `events`) into `qx-core` and patch `qx.tool.compiler.targets.meta.Browserify` via `qx-napi`, eliminating the legacy Node Browserify bottleneck immediately.

---

### Stage A: Graduating `qx-core` into Standalone `qx-rs` (2–3 additional weeks → ~50x+ speedup, zero Node.js)

#### Phase A1: Dependency Graph Solver & Target Emitter in `qx-core` (~1 week)
- Port `compile.json` / `qx-lock.json` loaders and `Application::calc_dependencies` (`load`, `defer`, `construct`, `parts`, wildcard `include`/`exclude`) into `qx-core`.
- Port `BootJs` (`loader.tmpl.js`), `Package` (`package-0.js`), `PolyfillJs`, `BuildTarget`, and `Deploy` into `qx-core`, wired up to `crates/qx-cli` (`qx-rs compile` & `qx-rs deploy`).
- **Verification**: Assert byte-equivalent load ordering in `index.js` / `package-0.js` against Stage B output.

#### Phase A2: Resources, `.po` / CLDR Locales & Native `apiviewer` (~1 week)
- Implement `ResourceManager` (`imagesize` for PNG/GIF/JPG/SVG dimensions, Tango theme alias resolution, asset syncing), `.po` parser (`en`, `fr`), and embedded/XML CLDR locale extractor in `qx-core`.
- Implement `MetaDatabase` (`compiled/meta/*.json`) and the 150-LOC native `qxl.apiviewer` `apiindex.json` builder in `qx-core`.
- **Verification**: Both `desk-ui` and `apiviewer` build and run end-to-end via `qx-rs compile` & `qx-rs deploy` without Node.js.

#### Phase A3: `--watch` Mode, Dev Server & `qx-rs pkg` (~3–4 days)
- Add sub-50ms incremental file watcher (`notify`), optional static HTTP dev server (`axum`), and `qx-rs pkg install/update` (`reqwest` + `zip` + `semver`), then retire `desk-ui/compile.js` and `qx-napi`.

---

## 7. Finalized Architectural Decisions

- **Workspace Location**: Sibling directory `/home/valette/git/desk-dev/qx-rs` (`crates/qx-core`, `crates/qx-napi`, `crates/qx-cli`), keeping `desk-ui` clean.
- **CommonJS/ESM `require()` Bundler**: Pure-Rust **`rolldown`** inside `qx-core` (with browser shims for `crypto`, `path`, `util`, `events`), so Stage A graduates into a 100% self-contained native binary.
- **Target Baseline**: **Qooxdoo 7.9.4** (matching `desk-ui` today, verified against `desk-ui/compiled/source/db.json` via `QX_RS_VERIFY=1`).
