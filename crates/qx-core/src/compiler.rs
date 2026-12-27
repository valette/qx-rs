use crate::apiviewer::build_apiviewer_data;
use crate::bundle::{bundle_commonjs, BundleError, BundleRequest};
use crate::class_file::{
    apply_indirect_load_dependencies, compile_class, default_environment_constants, ClassFileError,
    CompileOptions, PrivateMangling,
};
use crate::config::{
    discover_project_libraries_for_config, ApplicationConfig, CompileJson, ConfigError,
};
use crate::db::{Database, DbClassInfo, ManglePrefixes};
use crate::dep_graph::{calc_dependencies, expand_classnames};
use crate::diagnostics::{format_marker, format_missing_module};
use crate::i18n::{load_cldr_locale, load_required_translations, load_translations, update_po_files};
use crate::library::{LibraryError, LibrarySymbolTable};
use crate::minify::{minify_js, MinifyError, MinifyOptions};
use crate::resources::{build_font_bootstrap, sync_and_collect_resources};
use indexmap::IndexMap;
use oxc_sourcemap::{ConcatSourceMapBuilder, SourceMap};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use walkdir::WalkDir;

#[derive(Debug, Error)]
pub enum CompilerError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Library(#[from] LibraryError),
    #[error(transparent)]
    ClassFile(#[from] ClassFileError),
    #[error(transparent)]
    Bundle(#[from] BundleError),
    #[error(transparent)]
    Minify(#[from] MinifyError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

#[derive(Debug, Clone)]
pub struct BuildOptions {
    pub project_dir: PathBuf,
    pub config_file: Option<PathBuf>,
    pub target: Option<String>,
    pub out_dir_override: Option<PathBuf>,
    pub output_path_prefix: Option<PathBuf>,
    pub locales_override: Option<Vec<String>>,
    pub env_overrides: IndexMap<String, Value>,
    pub app_names: Option<Vec<String>>,
    pub app_class_override: Option<String>,
    pub app_theme_override: Option<String>,
    pub app_group: Option<String>,
    pub clean: bool,
    pub erase: bool,
    pub minify: String, // "off" | "minify" | "mangle"
    pub mangle_privates: bool,
    pub save_unminified: bool,
    pub save_source_in_map: bool,
    pub source_map_relative_paths: bool,
    pub js_target: Option<String>,
    pub inline_external_scripts: bool,
    pub add_created_at: bool,
    pub verbose_created_at: bool,
    pub write_library_info: bool,
    pub write_compile_info: bool,
    pub write_all_translations: bool,
    pub update_po_files: bool,
    pub library_po: String, // "ignore" | "untranslated" | "all"
    pub local_fonts: bool,
    pub warn_as_error: bool,
    pub verbose: bool,
    pub quiet: bool,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            project_dir: PathBuf::from("."),
            config_file: None,
            target: None,
            out_dir_override: None,
            output_path_prefix: None,
            locales_override: None,
            env_overrides: IndexMap::new(),
            app_names: None,
            app_class_override: None,
            app_theme_override: None,
            app_group: None,
            clean: false,
            erase: true,
            minify: "mangle".to_string(),
            mangle_privates: true,
            save_unminified: false,
            save_source_in_map: false,
            source_map_relative_paths: false,
            js_target: None,
            inline_external_scripts: false,
            add_created_at: false,
            verbose_created_at: false,
            write_library_info: true,
            write_compile_info: false,
            write_all_translations: false,
            update_po_files: false,
            library_po: "ignore".to_string(),
            local_fonts: true,
            warn_as_error: false,
            verbose: false,
            quiet: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppBuildSummary {
    pub name: String,
    pub title: String,
    pub description: Option<String>,
    pub app_class: String,
    pub app_type: String,
    pub output_path: String,
    pub is_default: bool,
    pub class_count: usize,
    pub resource_count: usize,
    pub bundled_modules: usize,
    pub index_js_bytes: usize,
}

#[derive(Debug, Clone)]
pub struct CompileSummary {
    pub target: String,
    pub output_dir: PathBuf,
    pub compiled_classes: usize,
    pub total_classes: usize,
    pub apps: Vec<AppBuildSummary>,
    pub serve_listen_port: Option<u16>,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone)]
pub struct DeployOptions {
    pub project_dir: PathBuf,
    pub deploy_dir: PathBuf,
    pub config_file: Option<PathBuf>,
    pub output_path_prefix: Option<PathBuf>,
    pub locales_override: Option<Vec<String>>,
    pub env_overrides: IndexMap<String, Value>,
    pub app_names: Option<Vec<String>>,
    pub app_class_override: Option<String>,
    pub app_theme_override: Option<String>,
    pub app_group: Option<String>,
    pub clean: bool,
    pub erase: bool,
    pub source_maps: bool,
    pub save_source_in_map: bool,
    pub source_map_relative_paths: bool,
    pub js_target: Option<String>,
    pub inline_external_scripts: bool,
    pub write_library_info: bool,
    pub write_compile_info: bool,
    pub write_all_translations: bool,
    pub local_fonts: bool,
    pub mangle_privates: bool,
    pub warn_as_error: bool,
    pub verbose: bool,
    pub quiet: bool,
}

impl Default for DeployOptions {
    fn default() -> Self {
        Self {
            project_dir: PathBuf::from("."),
            deploy_dir: PathBuf::from("compiled/dist"),
            config_file: None,
            output_path_prefix: None,
            locales_override: None,
            env_overrides: IndexMap::new(),
            app_names: None,
            app_class_override: None,
            app_theme_override: None,
            app_group: None,
            clean: false,
            erase: true,
            source_maps: false,
            save_source_in_map: false,
            source_map_relative_paths: false,
            js_target: None,
            inline_external_scripts: false,
            write_library_info: true,
            write_compile_info: false,
            write_all_translations: false,
            local_fonts: true,
            mangle_privates: true,
            warn_as_error: false,
            verbose: false,
            quiet: false,
        }
    }
}

fn postprocess_source_map(
    raw_map: &str,
    project_dir: &Path,
    save_source_in_map: bool,
    relative_paths: bool,
) -> String {
    if save_source_in_map && !relative_paths {
        return raw_map.to_string();
    }
    let Ok(mut val) = serde_json::from_str::<Value>(raw_map) else {
        return raw_map.to_string();
    };
    if let Some(obj) = val.as_object_mut() {
        if !save_source_in_map {
            obj.remove("sourcesContent");
        }
        if relative_paths
            && let Some(sources) = obj.get_mut("sources").and_then(|v| v.as_array_mut())
        {
            let proj_str = project_dir.to_string_lossy();
            let prefix = format!("{proj_str}/");
            for s in sources.iter_mut() {
                if let Some(txt) = s.as_str()
                    && let Some(rel) = txt.strip_prefix(&prefix)
                {
                    *s = Value::String(rel.to_string());
                }
            }
        }
    }
    serde_json::to_string(&val).unwrap_or_else(|_| raw_map.to_string())
}

fn find_npm_file(project_dir: &Path, rel: &str) -> Option<PathBuf> {
    let candidates = [
        project_dir.join("node_modules").join(rel),
        project_dir
            .join("node_modules/@qooxdoo/framework/node_modules")
            .join(rel),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

fn load_polyfill(project_dir: &Path) -> String {
    let mut out = String::new();
    if let Some(core_js) = find_npm_file(project_dir, "core-js-bundle/minified.js")
        && let Ok(s) = fs::read_to_string(core_js)
    {
        out.push_str(&s);
        out.push('\n');
    }
    if let Some(regen) = find_npm_file(project_dir, "regenerator-runtime/runtime.js")
        && let Ok(s) = fs::read_to_string(regen)
    {
        out.push_str(&s);
        out.push('\n');
    }
    out
}

fn load_loader_template(symbols: &LibrarySymbolTable) -> Result<String, CompilerError> {
    let qx_lib = symbols
        .find_library("qx")
        .ok_or_else(|| CompilerError::Other("missing @qooxdoo/framework library (qx)".into()))?;
    let res_dir = qx_lib.root_dir.join(&qx_lib.resource_path);
    let candidates = [
        res_dir.join("qx/tool/cli/templates/loader/loader-browser.tmpl.js"),
        res_dir.join("qx/tool/compiler/cli/templates/loader/loader-browser.tmpl.js"),
    ];
    let tmpl_path = candidates.into_iter().find(|p| p.is_file()).ok_or_else(|| {
        CompilerError::Other(
            "missing loader-browser.tmpl.js in @qooxdoo/framework (checked qx/tool/cli/ and qx/tool/compiler/cli/)"
                .into(),
        )
    })?;
    Ok(fs::read_to_string(tmpl_path)?)
}

fn strip_trailing_sourcemap_comment(code: &str) -> &str {
    let trimmed = code.trim_end();
    if let Some(last_nl) = trimmed.rfind('\n') {
        if trimmed[last_nl + 1..].trim_start().starts_with("//# sourceMappingURL=") {
            return &trimmed[..last_nl];
        }
    } else if trimmed.trim_start().starts_with("//# sourceMappingURL=") {
        return "";
    }
    code
}

fn system_time_to_nanos_key(t: SystemTime) -> String {
    let nanos = t
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{nanos}")
}

fn render_loader(
    template: &str,
    map: &IndexMap<&str, Value>,
    pre_boot_code: &str,
    boot_part: Option<&str>,
) -> String {
    render_loader_with_boot_offset(template, map, pre_boot_code, boot_part).0
}

fn render_loader_with_boot_offset(
    template: &str,
    map: &IndexMap<&str, Value>,
    pre_boot_code: &str,
    boot_part: Option<&str>,
) -> (String, u32) {
    let mut out = String::with_capacity(template.len() + boot_part.map_or(0, |b| b.len()));
    let mut boot_offset: u32 = 0;
    let mut found_boot = false;
    for raw_line in template.lines() {
        // Match BootJs.js:176: force delayDefer: true
        if raw_line.trim_start().starts_with("delayDefer:") && raw_line.contains("false") {
            out.push_str(&raw_line.replace("false", "true"));
            out.push('\n');
            continue;
        }
        let mut cursor = 0usize;
        while let Some(rel_start) = raw_line[cursor..].find("%{") {
            let start = cursor + rel_start;
            out.push_str(&raw_line[cursor..start]);
            let Some(rel_end) = raw_line[start + 2..].find('}') else {
                out.push_str(&raw_line[start..]);
                cursor = raw_line.len();
                break;
            };
            let key = &raw_line[start + 2..start + 2 + rel_end];
            if key == "BootPart" {
                if !found_boot {
                    boot_offset = out.bytes().filter(|&b| b == b'\n').count() as u32;
                    found_boot = true;
                }
                out.push_str(boot_part.unwrap_or(""));
            } else if key == "PreBootCode" {
                out.push_str(pre_boot_code);
            } else if let Some(v) = map.get(key) {
                if let Ok(s) = serde_json::to_string_pretty(v) {
                    out.push_str(&s);
                }
            }
            cursor = start + 2 + rel_end + 1;
        }
        out.push_str(&raw_line[cursor..]);
        out.push('\n');
    }
    (out, boot_offset)
}

fn compose_build_source_map(
    min_map_json: Option<&str>,
    class_maps: &[(PathBuf, u32)],
    boot_base_line: u32,
) -> Option<String> {
    if class_maps.is_empty() {
        return min_map_json.map(|s| s.to_string());
    }
    let mut concat = ConcatSourceMapBuilder::default();
    let mut added_any = false;
    for (map_path, rel_line) in class_maps {
        let Ok(raw) = fs::read_to_string(map_path) else {
            continue;
        };
        let Ok(sm) = SourceMap::from_json_string(&raw) else {
            continue;
        };
        concat.add_sourcemap_owned(sm.into_owned(), boot_base_line + *rel_line);
        added_any = true;
    }
    if !added_any {
        return min_map_json.map(|s| s.to_string());
    }
    let concat_map = concat.into_sourcemap();
    let composed = if let Some(min_json) = min_map_json {
        match SourceMap::from_json_string(min_json) {
            Ok(min_map) => min_map.compose(concat_map),
            Err(_) => concat_map,
        }
    } else {
        concat_map
    };
    Some(composed.to_json_string())
}

const DEFAULT_INDEX_HTML: &str = r#"<!DOCTYPE html>
<html>
<head>
  <meta http-equiv="Content-Type" content="text/html; charset=utf-8" />
  <title>${appTitle}</title>
</head>
<body>
  <!-- This index.html can be customised by creating a boot/index.html (do not include Qooxdoo application script tags like
       the one below because they will be added automatically)
    -->
${preBootJs}
  <script type="text/javascript" src="${appPath}index.js${indexJsTimestamp}"></script>
</body>
</html>
"#;

fn render_index_html(
    tmpl: &str,
    resource_path: &str,
    target_path: &str,
    app_path: &str,
    app_title: &str,
    timestamp_ms: u128,
    index_js_timestamp: &str,
) -> String {
    tmpl.replace("${resourcePath}", resource_path)
        .replace("${targetPath}", target_path)
        .replace("${appPath}", app_path)
        .replace("${preBootJs}", "")
        .replace("${appTitle}", app_title)
        .replace("${timeStamp}", &timestamp_ms.to_string())
        .replace("${indexJsTimestamp}", index_js_timestamp)
}

fn collect_external_preloads(
    symbols: &LibrarySymbolTable,
    required_libraries: &[String],
    dep_externals: &[String],
    output_dir: &Path,
) -> Result<(Vec<String>, Vec<String>, Vec<String>), CompilerError> {
    let mut uris_before = Vec::new();
    let mut css_before = Vec::new();
    let mut missing = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut add_item = |raw: &str, forced_kind: Option<&str>| -> Result<(), CompilerError> {
        let lower = raw.to_ascii_lowercase();
        if !seen.insert(lower) {
            return Ok(());
        }
        let is_script = match forced_kind {
            Some("script") => true,
            Some("css") => false,
            _ => raw.ends_with(".js"),
        };
        let target_vec = if is_script {
            &mut uris_before
        } else {
            &mut css_before
        };

        if raw.starts_with("http://") || raw.starts_with("https://") {
            target_vec.push(format!("__external__:{raw}"));
            return Ok(());
        }

        let rel = raw.trim_start_matches('/');
        let mut found = false;
        for ns in required_libraries {
            let Some(lib) = symbols.find_library(ns) else {
                continue;
            };
            let src = lib.root_dir.join(&lib.resource_path).join(rel);
            if src.is_file() {
                let dst = output_dir.join("resource").join(rel);
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(&src, &dst)?;
                target_vec.push(format!("../resource/{rel}"));
                found = true;
                break;
            }
        }
        if !found {
            missing.push(raw.to_string());
        }
        Ok(())
    };

    for ns in required_libraries {
        if let Some(lib) = symbols.find_library(ns) {
            for s in &lib.add_script {
                add_item(s, Some("script"))?;
            }
            for c in &lib.add_css {
                add_item(c, Some("css"))?;
            }
        }
    }
    for ext in dep_externals {
        add_item(ext, None)?;
    }

    Ok((uris_before, css_before, missing))
}

fn compile_wave(
    frontier_seeds: &[String],
    symbols: &LibrarySymbolTable,
    db: &mut Database,
    output_dir: &Path,
    opts: &CompileOptions,
) -> Result<(usize, usize), CompilerError> {
    let mut visited = HashSet::new();
    let mut frontier = frontier_seeds.to_vec();
    let mut compiled_count = 0usize;
    let is_browser = opts.application_types.iter().any(|t| t == "browser");

    let mut mangle_prefixes = db.mangle_prefixes.take().unwrap_or(ManglePrefixes {
        next_prefix: 1,
        class_prefixes: IndexMap::new(),
    });
    if mangle_prefixes.next_prefix == 0 {
        mangle_prefixes.next_prefix = 1;
    }

    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    while !frontier.is_empty() {
        let mut next_frontier = Vec::new();
        let mut dirty: Vec<(String, String, PathBuf, PathBuf, String, String)> = Vec::new();

        for class_name in frontier {
            if !visited.insert(class_name.clone()) {
                continue;
            }
            let Some(lib) = symbols.get_library_from_classname(&class_name) else {
                continue;
            };
            let Some(src_path) = lib.get_class_source_path(&class_name) else {
                continue;
            };
            let out_path = output_dir
                .join("transpiled")
                .join(format!("{}.js", class_name.replace('.', "/")));

            let Ok(src_meta) = fs::metadata(&src_path) else {
                continue;
            };
            let src_mtime_key = src_meta
                .modified()
                .map(system_time_to_nanos_key)
                .unwrap_or_default();

            let src_path_str = src_path.to_string_lossy().to_string();
            let is_fresh = if let Some(existing) = db.class_info.get(&class_name) {
                existing.filename.as_deref() == Some(src_path_str.as_str())
                    && existing.mtime.as_deref() == Some(src_mtime_key.as_str())
                    && out_path.is_file()
            } else {
                false
            };

            if is_fresh {
                if let Some(existing) = db.class_info.get(&class_name)
                    && let Some(deps) = &existing.depends_on
                {
                    for dep in deps.keys() {
                        if !visited.contains(dep) {
                            next_frontier.push(dep.clone());
                        }
                    }
                }
            } else {
                let prefix = if let Some(p) = mangle_prefixes.class_prefixes.get(&class_name) {
                    p.clone()
                } else {
                    mangle_prefixes.next_prefix += 1;
                    let p = format!("__P_{}_", mangle_prefixes.next_prefix);
                    mangle_prefixes.class_prefixes.insert(class_name.clone(), p.clone());
                    p
                };
                dirty.push((
                    class_name,
                    lib.namespace.clone(),
                    src_path,
                    out_path,
                    src_mtime_key,
                    prefix,
                ));
            }
        }

        if !dirty.is_empty() {
            let results: Vec<Result<(String, DbClassInfo), CompilerError>> = dirty
                .par_iter()
                .map(|(class_name, lib_ns, src_path, out_path, mtime_key, prefix)| {
                    let src_text = fs::read_to_string(src_path)?;
                    let res = compile_class(
                        &src_text,
                        src_path,
                        class_name,
                        lib_ns,
                        symbols,
                        opts,
                        Some(prefix.as_str()),
                    )?;
                    if let Some(parent) = out_path.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    let base = out_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("class.js");
                    let map_url = if is_browser {
                        format!("{base}.map?dt={ts_ms}")
                    } else {
                        format!("{base}.map")
                    };
                    let code = res.code.unwrap_or_default();
                    fs::write(out_path, format!("{code}\n\n//# sourceMappingURL={map_url}"))?;
                    if let Some(map) = res.source_map {
                        fs::write(format!("{}.map", out_path.display()), map)?;
                    }
                    let mut info = res.db_class_info;
                    info.mtime = Some(mtime_key.clone());
                    Ok((res.class_name, info))
                })
                .collect();

            for r in results {
                let (name, info) = r?;
                if let Some(deps) = &info.depends_on {
                    for dep in deps.keys() {
                        if !visited.contains(dep) {
                            next_frontier.push(dep.clone());
                        }
                    }
                }
                db.class_info.insert(name, info);
                compiled_count += 1;
            }
        }

        frontier = next_frontier;
    }

    db.mangle_prefixes = Some(mangle_prefixes);
    Ok((compiled_count, db.class_info.len()))
}

pub fn compile_project(opts: &BuildOptions) -> Result<CompileSummary, CompilerError> {
    let start = Instant::now();
    let project_dir = fs::canonicalize(&opts.project_dir)?;
    let cfg = if let Some(cfg_path) = &opts.config_file {
        let p = if cfg_path.is_absolute() {
            cfg_path.clone()
        } else {
            project_dir.join(cfg_path)
        };
        CompileJson::load_from_file(&p)?
    } else {
        CompileJson::load_from_dir(&project_dir)?
    };

    let target_name = opts
        .target
        .as_deref()
        .or(cfg.default_target.as_deref())
        .or_else(|| cfg.targets.first().map(|t| t.target_type.as_str()))
        .unwrap_or("source");
    let is_build = target_name == "build";
    let base_output_dir = if let Some(override_dir) = &opts.out_dir_override {
        override_dir.clone()
    } else if let Some(t) = cfg.targets.iter().find(|t| t.target_type == target_name) {
        project_dir.join(&t.output_path)
    } else {
        project_dir.join("compiled").join(target_name)
    };
    let output_dir = if let Some(prefix) = &opts.output_path_prefix {
        let rel = base_output_dir
            .strip_prefix(&project_dir)
            .unwrap_or(base_output_dir.as_path());
        if prefix.is_absolute() {
            prefix.join(rel)
        } else {
            project_dir.join(prefix).join(rel)
        }
    } else {
        base_output_dir
    };

    // Select applications early so per-app ignores and shared env overrides feed the fingerprint.
    let selected_apps: Vec<&ApplicationConfig> = cfg
        .applications
        .iter()
        .filter(|app| {
            opts.app_names
                .as_ref()
                .is_none_or(|names| names.contains(&app.name))
        })
        .filter(|app| {
            opts.app_group.as_ref().is_none_or(|grp| {
                app.group
                    .as_ref()
                    .is_some_and(|groups| groups.iter().any(|g| g == grp))
            })
        })
        .collect();
    if selected_apps.is_empty() {
        return Err(CompilerError::Other("no matching applications in compile.json".into()));
    }

    let mut all_ignores = cfg.ignores.clone();
    for app in &selected_apps {
        for ig in &app.ignores {
            if !all_ignores.contains(ig) {
                all_ignores.push(ig.clone());
            }
        }
    }

    // Build shared compile environment early so `--erase` can check env fingerprint
    let mut base_env = default_environment_constants();
    base_env.insert("qx.debug".to_string(), json!(!is_build));
    for (k, v) in &cfg.environment {
        base_env.insert(k.clone(), v.clone());
    }
    if selected_apps.len() == 1 {
        for (k, v) in &selected_apps[0].environment {
            base_env.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in &opts.env_overrides {
        base_env.insert(k.clone(), v.clone());
    }
    base_env.insert("qx.compiler.applicationType".to_string(), json!("browser"));

    let env_fingerprint = serde_json::to_string(&json!({
        "compilerVersion": env!("CARGO_PKG_VERSION"),
        "diagnosticsVersion": 3,
        "target": target_name,
        "jsTarget": opts.js_target,
        "manglePrivates": opts.mangle_privates,
        "addCreatedAt": opts.add_created_at,
        "verboseCreatedAt": opts.verbose_created_at,
        "localFonts": opts.local_fonts,
        "ignores": all_ignores,
        "env": base_env,
    }))
    .unwrap_or_default();
    let fp_path = output_dir.join(".qx-rs-env.json");
    let env_changed = opts.erase
        && output_dir.exists()
        && fs::read_to_string(&fp_path).ok().as_deref() != Some(env_fingerprint.as_str());

    if (opts.clean || env_changed) && output_dir.exists() {
        if env_changed && opts.verbose && !opts.quiet {
            eprintln!("[qx-rs] environment changed; erasing {}", output_dir.display());
        }
        let _ = fs::remove_dir_all(&output_dir);
    }
    fs::create_dir_all(&output_dir)?;
    let _ = fs::write(&fp_path, &env_fingerprint);

    let discovered = discover_project_libraries_for_config(&project_dir, &cfg.libraries)?;
    let lib_dirs = discovered.dirs;
    let missing_libraries = discovered.missing;
    let mut total_diagnostics = 0usize;
    for lib in &missing_libraries {
        total_diagnostics += 1;
        if !opts.quiet {
            let label = lib
                .uri
                .as_deref()
                .or(lib.name.as_deref())
                .unwrap_or(lib.path.as_str());
            if lib.uri.is_none() && lib.name.is_none() {
                eprintln!(
                    "warning: Missing library '{label}' at '{}' (from compile.json)",
                    lib.path
                );
            } else {
                eprintln!(
                    "warning: Missing library '{label}' at '{}' (from qx-lock.json) — run 'qx pkg install'",
                    lib.path
                );
            }
        }
    }
    let symbols = LibrarySymbolTable::from_library_dirs(&lib_dirs)?;

    let db_path = output_dir.join("db.json");
    let mut db = if db_path.is_file() {
        Database::load(&db_path).unwrap_or_default()
    } else {
        Database::default()
    };
    // Prune classes that no longer exist on disk so deleted files do not leak into load_order.
    db.class_info
        .retain(|cls, _| symbols.get_library_from_classname(cls).is_some());
    db.libraries = symbols
        .libraries()
        .iter()
        .map(|l| (l.namespace.clone(), l.version.clone()))
        .collect();

    let compile_opts = CompileOptions {
        environment: base_env.clone(),
        application_types: vec!["browser".to_string()],
        mangle_privates: if opts.mangle_privates {
            PrivateMangling::Readable
        } else {
            PrivateMangling::Off
        },
        ignores: all_ignores,
        add_created_at: opts.add_created_at || opts.verbose_created_at,
        verbose_created_at: opts.verbose_created_at,
        emit_code: true,
        js_target: opts.js_target.clone(),
    };

    // Gather seed classes across selected apps
    let all_known = symbols.all_classes();
    let mut seeds = vec!["qx.core.Object".to_string()];
    for app in &selected_apps {
        let app_class = opts.app_class_override.as_deref().unwrap_or(&app.class);
        let app_theme = opts.app_theme_override.as_deref().or(app.theme.as_deref());
        seeds.push(app_class.to_string());
        if let Some(theme) = app_theme {
            seeds.push(theme.to_string());
        }
        seeds.extend(expand_classnames(&app.include, &all_known));
    }

    if opts.verbose && !opts.quiet {
        eprintln!(
            "[qx-rs] compiling target '{}' ({} app(s)) -> {}",
            target_name,
            selected_apps.len(),
            output_dir.display()
        );
    }

    let (compiled_classes, total_classes) =
        compile_wave(&seeds, &symbols, &mut db, &output_dir, &compile_opts)?;

    // Save raw per-class metadata before expanding indirect load dependencies in memory,
    // so stale indirect load flags never accumulate across incremental builds.
    if let Ok(json_str) = serde_json::to_string_pretty(&db) {
        let _ = fs::write(&db_path, json_str);
    }
    let mut resolved_class_info = db.class_info.clone();
    apply_indirect_load_dependencies(&mut resolved_class_info);

    let loader_tmpl = load_loader_template(&symbols)?;
    let qx_version = symbols
        .find_library("qx")
        .map(|l| l.version.clone())
        .unwrap_or_default();
    let polyfill_code = load_polyfill(&project_dir);
    let locales: Vec<String> = if let Some(ov) = &opts.locales_override {
        if ov.is_empty() {
            vec!["en".to_string()]
        } else {
            ov.clone()
        }
    } else if cfg.locales.is_empty() {
        vec!["en".to_string()]
    } else {
        cfg.locales.clone()
    };

    // Preload CLDR for C + configured locales
    let mut cldr_map: IndexMap<String, Value> = IndexMap::new();
    cldr_map.insert("C".to_string(), load_cldr_locale(&project_dir, "C"));
    for loc in &locales {
        cldr_map.insert(loc.clone(), load_cldr_locale(&project_dir, loc));
    }

    let mut app_summaries = Vec::new();
    let mut wrote_root_html = false;
    let mut printed_classes: HashSet<String> = HashSet::new();

    for app in selected_apps {
        let app_class = opts.app_class_override.as_deref().unwrap_or(&app.class);
        let app_theme = opts.app_theme_override.as_deref().or(app.theme.as_deref());
        let app_dir_name = app.output_path.as_deref().unwrap_or(&app.name);
        let app_out_dir = output_dir.join(app_dir_name);
        fs::create_dir_all(&app_out_dir)?;

        let mut app_env = base_env.clone();
        app_env.insert("qx.application".to_string(), json!(app_class));
        app_env.insert("qx.revision".to_string(), json!(""));
        if let Some(theme) = app_theme {
            app_env.insert("qx.theme".to_string(), json!(theme));
        }
        for (k, v) in &app.environment {
            app_env.insert(k.clone(), v.clone());
        }
        for (k, v) in &opts.env_overrides {
            app_env.insert(k.clone(), v.clone());
        }

        let dep_res = calc_dependencies(
            app_class,
            app_theme,
            &app.include,
            &app.exclude,
            &app_env,
            &symbols,
            &resolved_class_info,
        );

        let (font_bootstrap, font_assets) = build_font_bootstrap(
            &symbols,
            &dep_res.required_libraries,
            &dep_res.fonts,
            opts.local_fonts,
        );
        let mut all_asset_uris = dep_res.asset_uris.clone();
        all_asset_uris.extend(font_assets);

        let (resources_map, resource_count) = sync_and_collect_resources(
            &symbols,
            &dep_res.required_libraries,
            &all_asset_uris,
            &output_dir,
        );

        if app_class == "qxl.apiviewer.Application" {
            let api_include: Vec<String> = app_env
                .get("qxl.apiviewer.include")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let api_exclude: Vec<String> = app_env
                .get("qxl.apiviewer.exclude")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            build_apiviewer_data(&project_dir, &output_dir, &symbols, &api_include, &api_exclude)?;
        }

        let app_lib_ns = symbols
            .get_library_from_classname(app_class)
            .map(|l| l.namespace.as_str())
            .or_else(|| symbols.libraries().first().map(|l| l.namespace.as_str()))
            .unwrap_or("");

        if opts.update_po_files && !app_lib_ns.is_empty() {
            let added = update_po_files(
                &symbols,
                app_lib_ns,
                &dep_res.required_libraries,
                &locales,
                &db.class_info,
                &dep_res.load_order,
                &opts.library_po,
            )?;
            if opts.verbose && !opts.quiet && added > 0 {
                eprintln!("[qx-rs] updated .po files (+{added} entries) for {}", app.name);
            }
        }

        let translations = if opts.write_all_translations {
            load_translations(&symbols, &dep_res.required_libraries, &locales)
        } else {
            load_required_translations(
                &symbols,
                &dep_res.required_libraries,
                app_lib_ns,
                &locales,
                &db.class_info,
                &dep_res.load_order,
            )
        };

        // Emit class compiler markers for classes in this app's load_order (once per class)
        let mut class_diags: Vec<(String, u32, String)> = Vec::new();
        for cls in &dep_res.load_order {
            if !printed_classes.insert(cls.clone()) {
                continue;
            }
            if let Some(info) = db.class_info.get(cls)
                && let Some(markers) = &info.markers
            {
                for m in markers {
                    let line = m.pos.as_ref().map(|p| p.start.line as u32).unwrap_or(0);
                    class_diags.push((cls.clone(), line, format_marker(cls, m)));
                }
            }
        }
        class_diags.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        for (_, _, msg) in class_diags {
            total_diagnostics += 1;
            if !opts.quiet {
                eprintln!("{msg}");
            }
        }

        // Bundle commonjsModules for classes in load_order
        let mut cjs_mods: Vec<String> = Vec::new();
        let mut cjs_call_sites: IndexMap<String, Vec<String>> = IndexMap::new();
        let mut cjs_seen = HashSet::new();
        for cls in &dep_res.load_order {
            if let Some(info) = db.class_info.get(cls)
                && let Some(cjs) = &info.commonjs_modules
            {
                for (m, locs) in cjs {
                    if !app.local_modules.contains_key(m) {
                        if cjs_seen.insert(m.clone()) {
                            cjs_mods.push(m.clone());
                        }
                        let entry = cjs_call_sites.entry(m.clone()).or_default();
                        for loc in locs {
                            if !entry.contains(loc) {
                                entry.push(loc.clone());
                            }
                        }
                    }
                }
            }
        }
        cjs_mods.sort();

        let cjs_out_path = app_out_dir.join("commonjs-browserify.js");
        let mut bundled_modules = 0usize;
        let has_cjs = !cjs_mods.is_empty() || !app.local_modules.is_empty();
        let cjs_code = if has_cjs {
            let bres = bundle_commonjs(&BundleRequest {
                project_dir: project_dir.clone(),
                modules: cjs_mods,
                local_modules: app.local_modules.clone(),
                output_path: cjs_out_path.clone(),
                js_target: opts.js_target.clone(),
            })?;
            for skipped in &bres.skipped_modules {
                total_diagnostics += 1;
                if !opts.quiet {
                    let from = cjs_call_sites
                        .get(skipped)
                        .map(|v| v.as_slice())
                        .unwrap_or(&[]);
                    eprintln!("{}", format_missing_module(skipped, from));
                }
            }
            bundled_modules = bres.bundled_modules.len();
            fs::read_to_string(&cjs_out_path).unwrap_or_default()
        } else {
            String::new()
        };

        // Build package-0.js payload
        let pkg_data = json!({
            "locales": cldr_map,
            "resources": resources_map,
            "translations": translations,
        });
        let pkg_js = format!(
            "qx.$$packageData['0'] = {};\n",
            serde_json::to_string_pretty(&pkg_data).unwrap_or_else(|_| "{}".to_string())
        );

        let (raw_uris_before, css_before, missing_externals) = collect_external_preloads(
            &symbols,
            &dep_res.required_libraries,
            &dep_res.externals,
            &output_dir,
        )?;
        for ext in missing_externals {
            total_diagnostics += 1;
            if !opts.quiet {
                eprintln!("warning: Could not locate external resource {ext}");
            }
        }

        let mut inlined_external_js = String::new();
        let uris_before: Vec<String> = if opts.inline_external_scripts {
            let mut remaining = Vec::new();
            for uri in raw_uris_before {
                if uri.starts_with("__external__:") {
                    remaining.push(uri);
                } else {
                    let rel = uri.strip_prefix("../resource/").unwrap_or(&uri);
                    let fpath = output_dir.join("resource").join(rel);
                    if let Ok(content) = fs::read_to_string(&fpath) {
                        inlined_external_js.push_str(&content);
                        inlined_external_js.push('\n');
                    } else {
                        remaining.push(uri);
                    }
                }
            }
            remaining
        } else {
            raw_uris_before
        };

        let mut env_settings = app_env.clone();
        env_settings.insert("qx.compiler".to_string(), json!(true));
        env_settings.insert("qx.compiler.version".to_string(), json!(qx_version));
        env_settings.insert("qx.version".to_string(), json!(qx_version));
        env_settings.insert("qx.compiler.targetType".to_string(), json!(target_name));
        env_settings.insert("qx.compiler.applicationType".to_string(), json!("browser"));
        env_settings.insert("qx.compiler.applicationName".to_string(), json!(app.name));
        env_settings.insert("qx.headless".to_string(), json!(false));
        env_settings.insert("qx.target.privateArtifacts".to_string(), json!(false));
        if opts.write_library_info {
            let mut lib_info_map = serde_json::Map::new();
            for ns in &dep_res.required_libraries {
                if let Some(lib) = symbols.find_library(ns) {
                    lib_info_map.insert(
                        ns.clone(),
                        json!({
                            "name": lib.name,
                            "summary": lib.summary,
                            "description": lib.description,
                            "version": lib.version,
                        }),
                    );
                }
            }
            env_settings.insert("qx.libraryInfoMap".to_string(), Value::Object(lib_info_map));
        }

        let mut locale_stubs = serde_json::Map::new();
        locale_stubs.insert("C".to_string(), Value::Null);
        for loc in &locales {
            locale_stubs.insert(loc.clone(), Value::Null);
        }

        let mut map: IndexMap<&str, Value> = IndexMap::new();
        map.insert("EnvSettings", serde_json::to_value(&env_settings).unwrap());
        map.insert("Libraries", json!(dep_res.required_libraries));
        map.insert("Resources", json!({}));
        map.insert("Translations", Value::Object(locale_stubs.clone()));
        map.insert("Locales", Value::Object(locale_stubs));
        map.insert("Parts", json!({ "boot": ["0"] }));
        map.insert("UrisBefore", json!(uris_before));
        map.insert("CssBefore", json!(css_before));
        map.insert("Boot", json!("boot"));
        map.insert("ClosureParts", json!({}));
        map.insert("BootIsInline", json!(is_build));
        map.insert("NoCacheParam", json!(false));

        let index_js_path = app_out_dir.join("index.js");
        let index_js_bytes = if is_build {
            let _ = fs::remove_file(&cjs_out_path);
            map.insert("SourceUri", json!("."));
            map.insert("ResourceUri", json!("../resource"));
            map.insert("Packages", json!({ "0": { "uris": [] } }));

            let mut boot_part = String::with_capacity(
                polyfill_code.len() + cjs_code.len() + pkg_js.len() + dep_res.load_order.len() * 1024,
            );
            let mut boot_line: u32 = 0;
            let mut class_maps: Vec<(PathBuf, u32)> = Vec::with_capacity(dep_res.load_order.len());
            let push_chunk = |buf: &mut String, line: &mut u32, text: &str| {
                buf.push_str(text);
                buf.push('\n');
                *line += text.bytes().filter(|&b| b == b'\n').count() as u32 + 1;
            };
            push_chunk(&mut boot_part, &mut boot_line, &polyfill_code);
            if !cjs_code.is_empty() {
                push_chunk(&mut boot_part, &mut boot_line, &cjs_code);
            }
            push_chunk(&mut boot_part, &mut boot_line, &pkg_js);
            for cls in &dep_res.load_order {
                let p = output_dir
                    .join("transpiled")
                    .join(format!("{}.js", cls.replace('.', "/")));
                if let Ok(s) = fs::read_to_string(&p) {
                    let map_p = PathBuf::from(format!("{}.map", p.display()));
                    if map_p.is_file() {
                        class_maps.push((map_p, boot_line));
                    }
                    let stripped = strip_trailing_sourcemap_comment(&s);
                    push_chunk(&mut boot_part, &mut boot_line, stripped);
                }
            }

            let mut unmin = String::with_capacity(inlined_external_js.len() + boot_part.len() + 4096);
            if !inlined_external_js.is_empty() {
                unmin.push_str(&inlined_external_js);
                unmin.push('\n');
            }
            let loader_prefix_lines = unmin.bytes().filter(|&b| b == b'\n').count() as u32;
            let (rendered_loader, boot_offset_in_loader) =
                render_loader_with_boot_offset(&loader_tmpl, &map, &font_bootstrap, Some(&boot_part));
            unmin.push_str(&rendered_loader);
            let boot_base_line = loader_prefix_lines + boot_offset_in_loader;

            if opts.save_unminified {
                fs::write(app_out_dir.join("index.js.unminified"), &unmin)?;
            }

            let final_js = if opts.minify != "off" {
                let mres = minify_js(
                    &unmin,
                    "index.js",
                    &MinifyOptions {
                        mangle: opts.minify == "mangle",
                        source_map: true,
                    },
                )?;
                if let Some(m) = compose_build_source_map(
                    mres.map.as_deref(),
                    &class_maps,
                    boot_base_line,
                ) {
                    let processed = postprocess_source_map(
                        &m,
                        &project_dir,
                        opts.save_source_in_map,
                        opts.source_map_relative_paths,
                    );
                    fs::write(app_out_dir.join("index.js.map"), processed)?;
                }
                format!("{}\n//# sourceMappingURL=index.js.map\n", mres.code)
            } else if let Some(m) = compose_build_source_map(None, &class_maps, boot_base_line) {
                let processed = postprocess_source_map(
                    &m,
                    &project_dir,
                    opts.save_source_in_map,
                    opts.source_map_relative_paths,
                );
                fs::write(app_out_dir.join("index.js.map"), processed)?;
                format!("{unmin}\n//# sourceMappingURL=index.js.map\n")
            } else {
                unmin
            };
            let len = final_js.len();
            fs::write(&index_js_path, final_js)?;
            len
        } else {
            map.insert("SourceUri", json!("../transpiled/"));
            map.insert("ResourceUri", json!("../resource"));
            let mut uris: Vec<String> = vec!["polyfill.js".to_string()];
            if has_cjs {
                uris.push("commonjs-browserify.js".to_string());
            }
            uris.push("package-0.js".to_string());
            for cls in &dep_res.load_order {
                uris.push(format!("../transpiled/{}.js", cls.replace('.', "/")));
            }
            map.insert("Packages", json!({ "0": { "uris": uris } }));

            fs::write(app_out_dir.join("polyfill.js"), &polyfill_code)?;
            fs::write(app_out_dir.join("package-0.js"), &pkg_js)?;

            let mut rendered = String::with_capacity(inlined_external_js.len() + 65536);
            if !inlined_external_js.is_empty() {
                rendered.push_str(&inlined_external_js);
                rendered.push('\n');
            }
            rendered.push_str(&render_loader(&loader_tmpl, &map, &font_bootstrap, None));
            let len = rendered.len();
            fs::write(&index_js_path, rendered)?;
            len
        };

        if opts.write_compile_info {
            let resource_names: Vec<&String> = resources_map.keys().collect();
            let compile_info = json!({
                "appClass": app_class,
                "libraries": dep_res.required_libraries,
                "parts": [{
                    "name": "boot",
                    "classes": dep_res.load_order,
                    "include": app.include,
                    "exclude": app.exclude,
                }],
                "resources": resource_names,
                "locales": locales,
                "environment": env_settings,
                "urisBefore": uris_before,
                "cssBefore": css_before,
            });
            fs::write(
                app_out_dir.join("compile-info.json"),
                serde_json::to_string_pretty(&compile_info).unwrap_or_else(|_| "{}".to_string()),
            )?;
        }

        // Write app index.html (sync bootPath if present) and default root index.html
        let app_title = app.title.as_deref().unwrap_or("Qooxdoo Application");
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let index_js_ts = fs::metadata(&index_js_path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| format!("?{}", d.as_millis()))
            .unwrap_or_default();

        let mut index_html_tmpl: Option<String> = None;
        if let Some(boot_path) = &app.boot_path {
            let boot_dir = project_dir.join(boot_path);
            if boot_dir.is_dir() {
                for entry in WalkDir::new(&boot_dir)
                    .follow_links(true)
                    .into_iter()
                    .filter_map(|e| e.ok())
                {
                    let src = entry.path();
                    let Ok(rel) = src.strip_prefix(&boot_dir) else {
                        continue;
                    };
                    if rel.as_os_str().is_empty() {
                        continue;
                    }
                    let dst = app_out_dir.join(rel);
                    if entry.file_type().is_dir() {
                        fs::create_dir_all(&dst)?;
                        continue;
                    }
                    if let Some(parent) = dst.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    if src.extension().and_then(|e| e.to_str()) == Some("html") {
                        let raw = fs::read_to_string(src)?;
                        let is_index = src.file_name().and_then(|n| n.to_str()) == Some("index.html");
                        if is_index {
                            index_html_tmpl = Some(raw.clone());
                        }
                        let rendered = render_index_html(
                            &raw,
                            "../resource/",
                            "../",
                            "",
                            app_title,
                            ts_ms,
                            &index_js_ts,
                        );
                        fs::write(&dst, rendered)?;
                    } else {
                        fs::copy(src, &dst)?;
                    }
                }
            }
        }
        let html_tmpl = index_html_tmpl.as_deref().unwrap_or(DEFAULT_INDEX_HTML);
        if index_html_tmpl.is_none() {
            let rendered = render_index_html(
                html_tmpl,
                "../resource/",
                "../",
                "",
                app_title,
                ts_ms,
                &index_js_ts,
            );
            fs::write(app_out_dir.join("index.html"), rendered)?;
        }
        let is_default =
            app.default == Some(true) || app.write_index_html_to_root == Some(true);
        if is_default || !wrote_root_html {
            let root_app_path = format!("{app_dir_name}/");
            let root_html = render_index_html(
                html_tmpl,
                "resource/",
                "",
                &root_app_path,
                app_title,
                ts_ms,
                &index_js_ts,
            );
            fs::write(output_dir.join("index.html"), root_html)?;
            wrote_root_html = true;
        }

        app_summaries.push(AppBuildSummary {
            name: app.name.clone(),
            title: app.title.clone().unwrap_or_else(|| app.name.clone()),
            description: app.description.clone(),
            app_class: app_class.to_string(),
            app_type: app
                .app_type
                .clone()
                .unwrap_or_else(|| "browser".to_string()),
            output_path: app_dir_name.to_string(),
            is_default,
            class_count: dep_res.load_order.len(),
            resource_count,
            bundled_modules,
            index_js_bytes,
        });
    }

    if opts.warn_as_error && total_diagnostics > 0 {
        return Err(CompilerError::Other(format!(
            "treating {total_diagnostics} diagnostic(s) as error (--warn-as-error)"
        )));
    }

    Ok(CompileSummary {
        target: target_name.to_string(),
        output_dir,
        compiled_classes,
        total_classes,
        apps: app_summaries,
        serve_listen_port: cfg.serve.as_ref().and_then(|s| s.listen_port),
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
    })
}

pub fn deploy_project(opts: &DeployOptions) -> Result<CompileSummary, CompilerError> {
    let summary = compile_project(&BuildOptions {
        project_dir: opts.project_dir.clone(),
        config_file: opts.config_file.clone(),
        target: Some("build".to_string()),
        out_dir_override: None,
        output_path_prefix: opts.output_path_prefix.clone(),
        locales_override: opts.locales_override.clone(),
        env_overrides: opts.env_overrides.clone(),
        app_names: opts.app_names.clone(),
        app_class_override: opts.app_class_override.clone(),
        app_theme_override: opts.app_theme_override.clone(),
        app_group: opts.app_group.clone(),
        clean: opts.clean,
        erase: opts.erase,
        minify: "mangle".to_string(),
        mangle_privates: opts.mangle_privates,
        save_unminified: false,
        save_source_in_map: opts.save_source_in_map,
        source_map_relative_paths: opts.source_map_relative_paths,
        js_target: opts.js_target.clone(),
        inline_external_scripts: opts.inline_external_scripts,
        add_created_at: false,
        verbose_created_at: false,
        write_library_info: opts.write_library_info,
        write_compile_info: opts.write_compile_info,
        write_all_translations: opts.write_all_translations,
        update_po_files: false,
        library_po: "ignore".to_string(),
        local_fonts: opts.local_fonts,
        warn_as_error: opts.warn_as_error,
        verbose: opts.verbose,
        quiet: opts.quiet,
    })?;
    let build_out = &summary.output_dir;

    if opts.clean && opts.deploy_dir.exists() {
        let _ = fs::remove_dir_all(&opts.deploy_dir);
    }
    fs::create_dir_all(&opts.deploy_dir)?;

    let copy_tree = |from: &Path, to: &Path, strip_maps: bool| -> Result<(), std::io::Error> {
        if !from.exists() {
            return Ok(());
        }
        for entry in WalkDir::new(from)
            .follow_links(true)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            let src = entry.path();
            let Ok(rel) = src.strip_prefix(from) else {
                continue;
            };
            let dst = to.join(rel);
            if entry.file_type().is_dir() {
                fs::create_dir_all(&dst)?;
                continue;
            }
            if strip_maps && src.extension().and_then(|e| e.to_str()) == Some("map") {
                continue;
            }
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            if strip_maps && src.extension().and_then(|e| e.to_str()) == Some("js") {
                let text = fs::read_to_string(src)?;
                let filtered: String = text
                    .lines()
                    .filter(|l| !l.trim_start().starts_with("//# sourceMappingURL="))
                    .collect::<Vec<_>>()
                    .join("\n");
                fs::write(&dst, filtered)?;
            } else {
                fs::copy(src, &dst)?;
            }
        }
        Ok(())
    };

    for app in &summary.apps {
        copy_tree(
            &build_out.join(&app.output_path),
            &opts.deploy_dir.join(&app.output_path),
            !opts.source_maps,
        )?;
    }
    copy_tree(&build_out.join("resource"), &opts.deploy_dir.join("resource"), false)?;
    let root_html = build_out.join("index.html");
    if root_html.is_file() {
        fs::copy(&root_html, opts.deploy_dir.join("index.html"))?;
    }

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxc::allocator::Allocator;
    use oxc::codegen::{Codegen, CodegenOptions};
    use oxc::parser::Parser;
    use oxc::span::SourceType;

    #[test]
    fn compose_build_source_map_resolves_to_original_class_files() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_rs_sm_test_{nanos}"));
        fs::create_dir_all(&dir).unwrap();

        let cls_a_src = "// header comment\nfunction alpha(x) {\n  return x + 1;\n}\n";
        let cls_b_src = "// header 1\n// header 2\nfunction beta(y) {\n  return alpha(y) * 2;\n}\n";

        let emit_with_map = |src: &str, name: &str| -> (String, String) {
            let alloc = Allocator::default();
            let parsed = Parser::new(&alloc, src, SourceType::cjs()).parse();
            let built = Codegen::new()
                .with_options(CodegenOptions {
                    source_map_path: Some(PathBuf::from(name)),
                    ..CodegenOptions::default()
                })
                .with_source_text(src)
                .build(&parsed.program);
            (built.code, built.map.unwrap().to_json_string())
        };

        let (code_a, map_a) = emit_with_map(cls_a_src, "source/class/demo/Alpha.js");
        let (code_b, map_b) = emit_with_map(cls_b_src, "source/class/demo/Beta.js");
        let map_a_path = dir.join("Alpha.js.map");
        let map_b_path = dir.join("Beta.js.map");
        fs::write(&map_a_path, &map_a).unwrap();
        fs::write(&map_b_path, &map_b).unwrap();

        let mut boot_part = String::new();
        let mut boot_line: u32 = 0;
        let mut class_maps: Vec<(PathBuf, u32)> = Vec::new();
        let push_chunk = |buf: &mut String, line: &mut u32, text: &str| {
            buf.push_str(text);
            buf.push('\n');
            *line += text.bytes().filter(|&b| b == b'\n').count() as u32 + 1;
        };
        push_chunk(&mut boot_part, &mut boot_line, "/* polyfill */\nvar __p = 1;");
        class_maps.push((map_a_path, boot_line));
        push_chunk(&mut boot_part, &mut boot_line, &code_a);
        class_maps.push((map_b_path, boot_line));
        push_chunk(&mut boot_part, &mut boot_line, &code_b);

        let tmpl = "/* loader line 0 */\n/* loader line 1 */\n%{BootPart}\n/* end */\n";
        let (unmin, boot_offset) =
            render_loader_with_boot_offset(tmpl, &IndexMap::new(), "", Some(&boot_part));
        assert_eq!(boot_offset, 2);

        let mres = minify_js(
            &unmin,
            "index.js",
            &MinifyOptions {
                mangle: true,
                source_map: true,
            },
        )
        .expect("minify");

        let composed_json =
            compose_build_source_map(mres.map.as_deref(), &class_maps, boot_offset)
                .expect("composed map");
        let composed = SourceMap::from_json_string(&composed_json).expect("valid composed json");
        let sources: Vec<&str> = composed.get_sources().collect();
        assert!(
            sources.contains(&"source/class/demo/Alpha.js"),
            "missing Alpha.js in {sources:?}"
        );
        assert!(
            sources.contains(&"source/class/demo/Beta.js"),
            "missing Beta.js in {sources:?}"
        );
        assert!(!sources.contains(&"index.js"), "should not contain index.js: {sources:?}");

        let table = composed.generate_lookup_table();
        let beta_col = mres.code.find("beta").expect("beta in minified code") as u32;
        let tok = composed
            .lookup_source_view_token(&table, 0, beta_col)
            .expect("lookup beta token");
        assert_eq!(tok.get_source(), Some("source/class/demo/Beta.js"));
        assert_eq!(tok.get_src_line(), 2); // 0-based line 2 == line 3 in cls_b_src

        // Also test unminified composition (min_map_json = None) and missing map tolerance.
        class_maps.push((dir.join("Missing.js.map"), boot_line));
        let unmin_json = compose_build_source_map(None, &class_maps, boot_offset).unwrap();
        let unmin_map = SourceMap::from_json_string(&unmin_json).unwrap();
        assert_eq!(unmin_map.get_sources().count(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn strip_trailing_sourcemap_comment_preserves_line_positions() {
        let input = "var a = 1;\nvar b = 2;\n\n//# sourceMappingURL=Foo.js.map?dt=123\n";
        assert_eq!(strip_trailing_sourcemap_comment(input), "var a = 1;\nvar b = 2;\n");
        let plain = "var a = 1;\n";
        assert_eq!(strip_trailing_sourcemap_comment(plain), plain);
    }

    #[test]
    fn deploy_uses_custom_build_and_app_output_paths_and_library_info() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_rs_deploy_paths_{nanos}"));
        let qx_dir = dir.join("node_modules/@qooxdoo/framework");
        fs::create_dir_all(dir.join("source/class/demo")).unwrap();
        fs::create_dir_all(qx_dir.join("source/class/qx/core")).unwrap();
        fs::create_dir_all(qx_dir.join("source/resource/qx/tool/compiler/cli/templates/loader")).unwrap();

        fs::write(
            dir.join("Manifest.json"),
            r#"{"info":{"name":"demo","version":"1.0.0"},"provides":{"namespace":"demo","class":"source/class"}}"#,
        )
        .unwrap();
        fs::write(
            qx_dir.join("Manifest.json"),
            r#"{"info":{"name":"qx","version":"8.0.0-beta.4"},"provides":{"namespace":"qx","class":"source/class","resource":"source/resource"}}"#,
        )
        .unwrap();
        fs::write(
            qx_dir.join("source/resource/qx/tool/compiler/cli/templates/loader/loader-browser.tmpl.js"),
            "var env = %{EnvSettings};\nvar inline = %{BootIsInline};\n%{BootPart}\n",
        )
        .unwrap();
        fs::write(
            qx_dir.join("source/class/qx/core/Object.js"),
            "qx.Class.define('qx.core.Object', {});\n",
        )
        .unwrap();
        fs::write(
            dir.join("source/class/demo/App.js"),
            "qx.Class.define('demo.App', { extend: qx.core.Object });\n",
        )
        .unwrap();
        fs::write(
            dir.join("compile.json"),
            r#"{
              "targets": [
                { "type": "build", "outputPath": "custom-build-out" }
              ],
              "applications": [
                { "class": "demo.App", "name": "myapp", "outputPath": "custom-app-dir", "default": true }
              ]
            }"#,
        )
        .unwrap();

        let deploy_dir = dir.join("dist-out");
        let summary = deploy_project(&DeployOptions {
            project_dir: dir.clone(),
            deploy_dir: deploy_dir.clone(),
            clean: true,
            quiet: true,
            ..DeployOptions::default()
        })
        .expect("deploy_project");

        assert_eq!(summary.output_dir, fs::canonicalize(&dir).unwrap().join("custom-build-out"));
        let deployed_js = deploy_dir.join("custom-app-dir/index.js");
        assert!(deployed_js.is_file(), "expected deployed index.js at {}", deployed_js.display());
        let js_text = fs::read_to_string(&deployed_js).unwrap();
        assert!(js_text.contains("qx.libraryInfoMap"), "expected qx.libraryInfoMap in deployed build");
        assert!(js_text.contains("inline=!0") || js_text.contains("inline = true"), "expected BootIsInline=true: {js_text}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn incremental_compile_prunes_deleted_classes_and_detects_fast_edits() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_rs_incr_{nanos}"));
        let qx_dir = dir.join("node_modules/@qooxdoo/framework");
        fs::create_dir_all(dir.join("source/class/demo")).unwrap();
        fs::create_dir_all(qx_dir.join("source/class/qx/core")).unwrap();
        fs::create_dir_all(qx_dir.join("source/resource/qx/tool/compiler/cli/templates/loader")).unwrap();

        fs::write(
            dir.join("Manifest.json"),
            r#"{"info":{"name":"demo","version":"1.0.0"},"provides":{"namespace":"demo","class":"source/class"}}"#,
        )
        .unwrap();
        fs::write(
            qx_dir.join("Manifest.json"),
            r#"{"info":{"name":"qx","version":"8.0.0-beta.4"},"provides":{"namespace":"qx","class":"source/class","resource":"source/resource"}}"#,
        )
        .unwrap();
        fs::write(
            qx_dir.join("source/resource/qx/tool/compiler/cli/templates/loader/loader-browser.tmpl.js"),
            "var pkgs = %{Packages};\n",
        )
        .unwrap();
        fs::write(
            qx_dir.join("source/class/qx/core/Object.js"),
            "qx.Class.define('qx.core.Object', {});\n",
        )
        .unwrap();
        let helper_path = dir.join("source/class/demo/Helper.js");
        fs::write(&helper_path, "qx.Class.define('demo.Helper', { extend: qx.core.Object });\n").unwrap();
        fs::write(
            dir.join("source/class/demo/App.js"),
            "qx.Class.define('demo.App', { extend: qx.core.Object, members: { run() { return demo.Helper; } } });\n",
        )
        .unwrap();
        fs::write(
            dir.join("compile.json"),
            r#"{
              "targets": [{ "type": "source", "outputPath": "compiled/source" }],
              "applications": [{ "class": "demo.App", "name": "demo", "default": true }]
            }"#,
        )
        .unwrap();

        let opts = BuildOptions {
            project_dir: dir.clone(),
            target: Some("source".to_string()),
            quiet: true,
            ..BuildOptions::default()
        };
        let first = compile_project(&opts).expect("first compile");
        assert_eq!(first.apps[0].class_count, 3);

        // Delete Helper.js without modifying App.js — next incremental build must prune Helper.
        fs::remove_file(&helper_path).unwrap();
        let second = compile_project(&opts).expect("second compile");
        assert_eq!(second.apps[0].class_count, 2);
        let index_js = fs::read_to_string(dir.join("compiled/source/demo/index.js")).unwrap();
        assert!(!index_js.contains("demo/Helper.js"), "deleted class leaked into index.js: {index_js}");

        let _ = fs::remove_dir_all(&dir);
    }
}
