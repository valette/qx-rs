use indexmap::IndexMap;
use rolldown::{
    AddonOutputOption, Bundler, BundlerOptions, BundlerTransformOptions, InputItem, IsExternal,
    OutputFormat, Platform, ResolveOptions,
};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use thiserror::Error;

fn shared_tokio_runtime() -> Result<&'static tokio::runtime::Runtime, BundleError> {
    static RT: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
    let res = RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .build()
            .map_err(|e| format!("tokio runtime: {e}"))
    });
    match res {
        Ok(rt) => Ok(rt),
        Err(msg) => Err(BundleError::Rolldown(msg.clone())),
    }
}

#[derive(Debug, Error)]
pub enum BundleError {
    #[error("failed to create temp entry or output: {0}")]
    Io(#[from] std::io::Error),
    #[error("rolldown bundler failed: {0}")]
    Rolldown(String),
}

#[derive(Debug, Clone)]
pub struct BundleRequest {
    pub project_dir: PathBuf,
    pub modules: Vec<String>,
    pub local_modules: IndexMap<String, String>,
    pub output_path: PathBuf,
    pub js_target: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BundleResult {
    pub output_path: PathBuf,
    pub bundled_modules: Vec<String>,
    pub skipped_modules: Vec<String>,
    pub bytes_written: usize,
    pub elapsed_ms: f64,
}

const NODE_BUILTINS: &[(&str, &str)] = &[
    ("crypto", "crypto-browserify/index.js"),
    ("path", "path-browserify/index.js"),
    ("util", "util/util.js"),
    ("events", "events/events.js"),
    ("buffer", "buffer/index.js"),
    ("process", "process/browser.js"),
    ("stream", "stream-browserify/index.js"),
    ("assert", "assert/assert.js"),
    ("querystring", "querystring-es3/index.js"),
    ("url", "url/url.js"),
    ("string_decoder", "string_decoder/lib/string_decoder.js"),
    ("timers", "timers-browserify/main.js"),
    ("punycode", "punycode/punycode.js"),
    ("os", "os-browserify/browser.js"),
    ("http", "stream-http/index.js"),
    ("https", "https-browserify/index.js"),
    ("zlib", "browserify-zlib/lib/index.js"),
    ("vm", "vm-browserify/index.js"),
    ("tty", "tty-browserify/index.js"),
    ("constants", "constants-browserify/constants.json"),
    ("domain", "domain-browser/source/index.js"),
];

const UNSUPPORTED_NODE_BUILTINS: &[&str] = &[
    "fs",
    "fs/promises",
    "child_process",
    "cluster",
    "dgram",
    "dns",
    "http2",
    "inspector",
    "module",
    "net",
    "perf_hooks",
    "readline",
    "repl",
    "tls",
    "v8",
    "worker_threads",
    "async_hooks",
    "node:fs",
    "node:fs/promises",
    "node:child_process",
    "node:cluster",
    "node:dgram",
    "node:dns",
    "node:http2",
    "node:inspector",
    "node:module",
    "node:net",
    "node:perf_hooks",
    "node:readline",
    "node:repl",
    "node:tls",
    "node:v8",
    "node:worker_threads",
    "node:async_hooks",
];

/// Convert a filesystem path to a Rolldown-friendly string, stripping Windows
/// verbatim `\\?\` prefixes emitted by `std::fs::canonicalize()` and using `/`
/// separators so `require("...")` resolves identically on all platforms.
fn normalize_bundle_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
    stripped.replace('\\', "/")
}

fn find_polyfill(project_dir: &Path, rel: &str) -> Option<PathBuf> {
    let candidates = [
        project_dir.join("node_modules").join(rel),
        project_dir
            .join("node_modules/@qooxdoo/framework/node_modules")
            .join(rel),
    ];
    for c in candidates {
        if c.is_file() {
            let abs = fs::canonicalize(&c).unwrap_or(c);
            return Some(PathBuf::from(normalize_bundle_path(&abs)));
        }
    }
    None
}

fn collect_builtin_aliases(project_dir: &Path) -> IndexMap<String, PathBuf> {
    let mut map = IndexMap::new();
    for &(name, rel) in NODE_BUILTINS {
        let jspm_rel = format!("@jspm/core/nodelibs/browser/{name}.js");
        if let Some(p) =
            find_polyfill(project_dir, rel).or_else(|| find_polyfill(project_dir, &jspm_rel))
        {
            map.insert(name.to_string(), p);
        }
    }
    map
}

fn exports_matches_subpath(exports: &serde_json::Value, subpath: &str) -> bool {
    let wanted = format!("./{subpath}");
    let Some(map) = exports.as_object() else {
        return false;
    };
    if map.contains_key(&wanted) {
        return true;
    }
    for key in map.keys() {
        if let Some((prefix, suffix)) = key.split_once('*')
            && wanted.starts_with(prefix)
            && wanted.ends_with(suffix)
            && wanted.len() >= prefix.len() + suffix.len()
        {
            return true;
        }
    }
    false
}

fn resolve_module_spec(
    project_dir: &Path,
    spec: &str,
    aliases: &IndexMap<String, PathBuf>,
) -> Option<String> {
    if let Some(p) = aliases
        .get(spec)
        .or_else(|| spec.strip_prefix("node:").and_then(|s| aliases.get(s)))
    {
        return Some(normalize_bundle_path(p));
    }
    if UNSUPPORTED_NODE_BUILTINS.contains(&spec) || spec.starts_with("node:") {
        return None;
    }

    // Handle relative paths (e.g. `./foo.js`)
    if spec.starts_with('.') {
        let cand = project_dir.join(spec);
        if cand.is_file() {
            let abs = fs::canonicalize(&cand).unwrap_or(cand);
            return Some(normalize_bundle_path(&abs));
        }
        return None;
    }

    // Handle parent traversal out of node_modules (e.g. `three/../../source/ext/CTMLoader.js`)
    if spec.contains("..") {
        let cand = project_dir.join("node_modules").join(spec);
        if cand.is_file() {
            let abs = fs::canonicalize(&cand).unwrap_or(cand);
            return Some(normalize_bundle_path(&abs));
        }
        return None;
    }

    // Walk ancestor node_modules directories (supports npm workspaces / hoisted deps)
    for ancestor in project_dir.ancestors() {
        let nm = ancestor.join("node_modules");
        if !nm.is_dir() {
            continue;
        }
        let direct = nm.join(spec);
        if direct.is_file() {
            return Some(spec.to_string());
        }
        for ext in [".js", ".cjs", ".mjs", ".json"] {
            if nm.join(format!("{spec}{ext}")).is_file() {
                return Some(spec.to_string());
            }
        }
        if direct.is_dir()
            && (direct.join("package.json").is_file() || direct.join("index.js").is_file())
        {
            return Some(spec.to_string());
        }

        // Scoped or subpath inside node_modules
        if let Some((pkg_dir, subpath)) = split_package_and_subpath(spec) {
            let pkg_root = nm.join(pkg_dir);
            if pkg_root.is_dir() {
                if subpath.is_empty() {
                    return Some(spec.to_string());
                }
                let sub = pkg_root.join(subpath);
                if sub.is_file() || sub.is_dir() {
                    return Some(spec.to_string());
                }
                for ext in [".js", ".cjs", ".mjs", ".json"] {
                    if pkg_root.join(format!("{subpath}{ext}")).is_file() {
                        return Some(spec.to_string());
                    }
                }
                // Package `exports` field may map exact or wildcard subpaths (e.g. `./*`).
                if pkg_root.join("package.json").is_file()
                    && let Ok(pkg_txt) = fs::read_to_string(pkg_root.join("package.json"))
                    && let Ok(pkg_json) = serde_json::from_str::<serde_json::Value>(&pkg_txt)
                    && let Some(exports) = pkg_json.get("exports")
                    && exports_matches_subpath(exports, subpath)
                {
                    return Some(spec.to_string());
                }
            }
        }
    }

    None
}

fn split_package_and_subpath(spec: &str) -> Option<(&str, &str)> {
    if spec.starts_with('@') {
        let mut iter = spec.match_indices('/');
        let _first = iter.next()?;
        if let Some((second_slash, _)) = iter.next() {
            Some((&spec[..second_slash], &spec[second_slash + 1..]))
        } else {
            Some((spec, ""))
        }
    } else if let Some(slash) = spec.find('/') {
        Some((&spec[..slash], &spec[slash + 1..]))
    } else {
        Some((spec, ""))
    }
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn bundle_commonjs(req: &BundleRequest) -> Result<BundleResult, BundleError> {
    let start = Instant::now();
    let project_dir_raw =
        fs::canonicalize(&req.project_dir).unwrap_or_else(|_| req.project_dir.clone());
    let project_dir = PathBuf::from(normalize_bundle_path(&project_dir_raw));
    let aliases = collect_builtin_aliases(&project_dir);

    let mut bundled_modules = Vec::new();
    let mut skipped_modules = Vec::new();
    let mut seen = HashSet::new();
    let mut registry_lines = Vec::new();

    for spec in &req.modules {
        if !seen.insert(spec.clone()) {
            continue;
        }
        if req.local_modules.contains_key(spec) {
            continue;
        }
        match resolve_module_spec(&project_dir, spec, &aliases) {
            Some(target) => {
                let key_json = serde_json::to_string(spec).unwrap_or_else(|_| "\"\"".to_string());
                let target_json =
                    serde_json::to_string(&target).unwrap_or_else(|_| "\"\"".to_string());
                registry_lines.push(format!(
                    "  __qxModules[{key_json}] = function () {{ return require({target_json}); }};"
                ));
                bundled_modules.push(spec.clone());
            }
            None => skipped_modules.push(spec.clone()),
        }
    }

    for (expose_name, rel_path) in &req.local_modules {
        let abs = project_dir.join(rel_path);
        if abs.is_file() {
            let abs = fs::canonicalize(&abs).unwrap_or(abs);
            let key_json =
                serde_json::to_string(expose_name).unwrap_or_else(|_| "\"\"".to_string());
            let target_json = serde_json::to_string(&normalize_bundle_path(&abs))
                .unwrap_or_else(|_| "\"\"".to_string());
            registry_lines.push(format!(
                "  __qxModules[{key_json}] = function () {{ return require({target_json}); }};"
            ));
            bundled_modules.push(expose_name.clone());
        } else {
            skipped_modules.push(expose_name.clone());
        }
    }

    let mut globals_lines = vec![
        "  var g = typeof globalThis !== \"undefined\" ? globalThis : window;".to_string(),
        "  if (typeof g.global === \"undefined\") g.global = g;".to_string(),
    ];
    if let Some(proc_path) = aliases.get("process") {
        let p = serde_json::to_string(&normalize_bundle_path(proc_path)).unwrap();
        // Keep the browser process polyfill scoped to the bundle IIFE (matching Browserify)
        // so browser Qooxdoo classes like NodeConsole/Runtime/Promise do not mistake the
        // browser for Node.js.
        globals_lines.push(format!(
            "  if (typeof process === \"undefined\") process = require({p});"
        ));
        globals_lines.push(
            "  try { if (process && typeof process.emitWarning !== \"function\") process.emitWarning = function (msg) { if (typeof console !== \"undefined\" && console.warn) console.warn(msg); }; } catch (_) {}"
                .to_string(),
        );
    }
    if let Some(buf_path) = aliases.get("buffer") {
        let p = serde_json::to_string(&normalize_bundle_path(buf_path)).unwrap();
        globals_lines.push(format!(
            "  if (typeof g.Buffer === \"undefined\") g.Buffer = require({p}).Buffer;"
        ));
    }

    let entry_src = format!(
        "(function () {{\n{globals}\n  var __prevRequire = typeof g.require === \"function\" ? g.require : null;\n  var __qxModules = Object.create(null);\n{regs}\n  g.require = function require(id) {{\n    var fn = __qxModules[id];\n    if (fn) return fn();\n    if (__prevRequire) return __prevRequire(id);\n    var err = new Error(\"Cannot find module '\" + id + \"'\");\n    err.code = \"MODULE_NOT_FOUND\";\n    throw err;\n  }};\n}})();\n",
        globals = globals_lines.join("\n"),
        regs = registry_lines.join("\n"),
    );

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // Write entry inside project_dir/.qx-rs-entry-<nanos>.js? Better: put in temp dir
    // and set resolve.modules so `node_modules` resolves from project_dir.
    let entry_path = std::env::temp_dir().join(format!("qx_rs_bundle_entry_{nanos}.js"));
    fs::write(&entry_path, &entry_src)?;
    let _entry_guard = TempFileGuard(entry_path.clone());

    if let Some(parent) = req.output_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut resolve_aliases: Vec<(String, Vec<Option<String>>)> = aliases
        .iter()
        .map(|(k, v)| (k.clone(), vec![Some(normalize_bundle_path(v))]))
        .collect();
    for &(name, _) in NODE_BUILTINS {
        if let Some(v) = aliases.get(name) {
            resolve_aliases.push((format!("node:{name}"), vec![Some(normalize_bundle_path(v))]));
        }
    }

    let mut options = BundlerOptions::default();
    options.cwd = Some(project_dir.clone());
    options.input = Some(vec![InputItem {
        name: Some("commonjs-browserify".to_string()),
        import: normalize_bundle_path(&entry_path),
    }]);
    options.file = Some(normalize_bundle_path(&req.output_path));
    options.format = Some(OutputFormat::Iife);
    options.platform = Some(Platform::Browser);
    if let Some(ref target) = req.js_target {
        let trimmed = target.trim();
        if !trimmed.is_empty() {
            options.transform = Some(BundlerTransformOptions {
                target: Some(itertools::Either::Left(trimmed.to_string())),
                ..BundlerTransformOptions::default()
            });
        }
    }
    options.define = Some(
        std::iter::once((
            "import.meta.url".to_string(),
            "(typeof document !== \"undefined\" && document.baseURI || typeof location !== \"undefined\" && location.href || \"http://localhost/\")"
                .to_string(),
        ))
        .collect(),
    );
    let mut external_builtins: Vec<String> = UNSUPPORTED_NODE_BUILTINS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    for &(name, _) in NODE_BUILTINS {
        if !aliases.contains_key(name) {
            external_builtins.push(format!("node:{name}"));
        }
    }
    options.external = Some(IsExternal::from(external_builtins));
    if aliases.contains_key("process") {
        options.intro = Some(AddonOutputOption::String(Some(
            "var process = typeof globalThis !== \"undefined\" ? globalThis.process : undefined;"
                .to_string(),
        )));
    }
    options.resolve = Some(ResolveOptions {
        alias: Some(resolve_aliases),
        modules: Some(vec![
            project_dir.join("node_modules").to_string_lossy().to_string(),
            project_dir
                .join("node_modules/@qooxdoo/framework/node_modules")
                .to_string_lossy()
                .to_string(),
            "node_modules".to_string(),
        ]),
        ..ResolveOptions::default()
    });

    let rt = shared_tokio_runtime()?;

    rt.block_on(async {
        let mut bundler = Bundler::new(options)
            .map_err(|e| BundleError::Rolldown(format!("{e:?}")))?;
        bundler
            .write()
            .await
            .map_err(|e| BundleError::Rolldown(format!("{e:?}")))?;
        Ok::<(), BundleError>(())
    })?;

    let bytes_written = fs::metadata(&req.output_path)?.len() as usize;
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;

    Ok(BundleResult {
        output_path: req.output_path.clone(),
        bundled_modules,
        skipped_modules,
        bytes_written,
        elapsed_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emitted_require_chains_prev_require_and_sets_module_not_found() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_rs_bundle_chain_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        let out = dir.join("commonjs-browserify.js");

        let res = bundle_commonjs(&BundleRequest {
            project_dir: dir.clone(),
            modules: vec![],
            local_modules: IndexMap::new(),
            output_path: out.clone(),
            js_target: None,
        })
        .expect("bundle_commonjs");

        assert!(res.bytes_written > 0);
        let code = fs::read_to_string(&out).expect("read output");
        assert!(
            code.contains("__prevRequire"),
            "expected __prevRequire chaining in bundle output"
        );
        assert!(
            code.contains("MODULE_NOT_FOUND"),
            "expected MODULE_NOT_FOUND error code in bundle output"
        );
        assert!(
            !code.contains("g.process = require("),
            "process polyfill must not leak onto globalThis"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scopes_process_polyfill_to_iife_when_present() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_rs_bundle_proc_{nanos}"));
        let proc_dir = dir.join("node_modules/process");
        fs::create_dir_all(&proc_dir).unwrap();
        fs::write(
            proc_dir.join("browser.js"),
            "module.exports = { env: {}, browser: true };\n",
        )
        .unwrap();
        let out = dir.join("commonjs-browserify.js");

        bundle_commonjs(&BundleRequest {
            project_dir: dir.clone(),
            modules: vec![],
            local_modules: IndexMap::new(),
            output_path: out.clone(),
            js_target: None,
        })
        .expect("bundle_commonjs");

        let code = fs::read_to_string(&out).expect("read output");
        assert!(
            code.contains("var process = typeof globalThis !== \"undefined\" ? globalThis.process :"),
            "expected IIFE-scoped process declaration in bundle output, got:\n{code}"
        );
        assert!(
            !code.contains("g.process = require("),
            "process polyfill must not leak onto globalThis"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalizes_windows_verbatim_paths() {
        let p = Path::new(r"\\?\D:\a\eduAnat2\node_modules\process\browser.js");
        assert_eq!(
            normalize_bundle_path(p),
            "D:/a/eduAnat2/node_modules/process/browser.js"
        );
        let unix = Path::new("/home/user/project/index.js");
        assert_eq!(normalize_bundle_path(unix), "/home/user/project/index.js");
    }

    #[test]
    fn resolves_node_prefixed_builtins_and_wildcard_exports() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_rs_bundle_node_prefix_{nanos}"));
        let path_dir = dir.join("node_modules/path-browserify");
        let pkg_dir = dir.join("node_modules/my-pkg");
        fs::create_dir_all(&path_dir).unwrap();
        fs::create_dir_all(&pkg_dir).unwrap();
        fs::write(path_dir.join("index.js"), "module.exports = { sep: '/' };\n").unwrap();
        fs::write(
            pkg_dir.join("package.json"),
            r#"{"name":"my-pkg","exports":{"./*":"./*"}}"#,
        )
        .unwrap();

        let aliases = collect_builtin_aliases(&dir);
        assert!(
            resolve_module_spec(&dir, "node:path", &aliases).is_some(),
            "node:path should resolve when path polyfill is available"
        );
        assert!(
            resolve_module_spec(&dir, "node:fs", &aliases).is_none(),
            "node:fs must remain unsupported"
        );
        assert_eq!(
            resolve_module_spec(&dir, "my-pkg/sub/file.js", &aliases).as_deref(),
            Some("my-pkg/sub/file.js")
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
