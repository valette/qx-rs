use indexmap::IndexMap;
use napi_derive::napi;
use qx_core::bundle::{bundle_commonjs as core_bundle_commonjs, BundleRequest};
use qx_core::class_file::{
    compile_class, compile_classes_parallel, default_environment_constants, CompileOptions,
    PrivateMangling,
};
use qx_core::config::discover_project_libraries;
use qx_core::db::{DbClassInfo, ManglePrefixes};
use qx_core::library::LibrarySymbolTable;
use qx_core::minify::{minify_js as core_minify_js, MinifyOptions};
use rayon::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[napi]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[napi(object)]
pub struct LibrarySummary {
    pub namespace: String,
    pub version: String,
    pub root_dir: String,
    pub class_count: u32,
}

#[napi(object)]
pub struct ScanSummary {
    pub libraries: Vec<LibrarySummary>,
    pub total_classes: u32,
    pub elapsed_ms: f64,
}

#[napi(object)]
pub struct JsMinifyResult {
    pub code: String,
    pub map: Option<String>,
    pub elapsed_ms: f64,
}

#[napi(object)]
pub struct AnalyzeSummary {
    pub class_count: u32,
    pub error_count: u32,
    pub scan_ms: f64,
    pub compile_ms: f64,
    pub elapsed_ms: f64,
}

#[napi(object)]
pub struct CompileClassItem {
    pub class_name: String,
    pub library_name: String,
    pub source_path: String,
    pub output_path: String,
}

#[napi(object)]
pub struct CompileBatchRequest {
    pub library_roots: Vec<String>,
    pub output_dir: String,
    pub classes: Vec<CompileClassItem>,
    pub environment_json: String,
    pub application_types: Vec<String>,
    pub mangle_privates: String,
    pub ignores: Vec<String>,
    pub mangle_prefixes_json: String,
    pub add_created_at: Option<bool>,
}

#[napi(object)]
pub struct CompileBatchResult {
    pub results_json: String,
    pub mangle_prefixes_json: String,
    pub compiled_count: u32,
    pub error_count: u32,
    pub errors: Vec<String>,
    pub elapsed_ms: f64,
}

fn summarize_table(table: &LibrarySymbolTable, elapsed_ms: f64) -> ScanSummary {
    let mut libraries = Vec::with_capacity(table.libraries().len());
    let mut total_classes = 0u32;

    for lib in table.libraries() {
        let count = lib.classes.len() as u32;
        total_classes += count;
        libraries.push(LibrarySummary {
            namespace: lib.namespace.clone(),
            version: lib.version.clone(),
            root_dir: lib.root_dir.to_string_lossy().to_string(),
            class_count: count,
        });
    }

    ScanSummary {
        libraries,
        total_classes,
        elapsed_ms,
    }
}

#[napi]
pub fn scan_libraries(library_roots: Vec<String>) -> napi::Result<ScanSummary> {
    let start = Instant::now();
    let dirs: Vec<PathBuf> = library_roots.into_iter().map(PathBuf::from).collect();
    let table = LibrarySymbolTable::from_library_dirs(&dirs)
        .map_err(|err| napi::Error::from_reason(err.to_string()))?;
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    Ok(summarize_table(&table, elapsed_ms))
}

#[napi]
pub fn scan_project(project_dir: String) -> napi::Result<ScanSummary> {
    let start = Instant::now();
    let dirs = discover_project_libraries(Path::new(&project_dir))
        .map_err(|err| napi::Error::from_reason(err.to_string()))?;
    let table = LibrarySymbolTable::from_library_dirs(&dirs)
        .map_err(|err| napi::Error::from_reason(err.to_string()))?;
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    Ok(summarize_table(&table, elapsed_ms))
}

#[napi]
pub fn minify_js(
    code: String,
    filename: String,
    mangle: Option<bool>,
) -> napi::Result<JsMinifyResult> {
    let start = Instant::now();
    let opts = MinifyOptions {
        mangle: mangle.unwrap_or(true),
        source_map: true,
    };
    let res = core_minify_js(&code, &filename, &opts)
        .map_err(|err| napi::Error::from_reason(err.to_string()))?;
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    Ok(JsMinifyResult {
        code: res.code,
        map: res.map,
        elapsed_ms,
    })
}

#[napi]
pub fn analyze_project(
    project_dir: String,
    emit_code: Option<bool>,
) -> napi::Result<AnalyzeSummary> {
    let total_start = Instant::now();
    let dirs = discover_project_libraries(Path::new(&project_dir))
        .map_err(|err| napi::Error::from_reason(err.to_string()))?;
    let table = LibrarySymbolTable::from_library_dirs(&dirs)
        .map_err(|err| napi::Error::from_reason(err.to_string()))?;
    let scan_ms = total_start.elapsed().as_secs_f64() * 1000.0;

    let mut classes = Vec::new();
    for lib in table.libraries() {
        for class_name in &lib.classes {
            if let Some(path) = lib.get_class_source_path(class_name) {
                classes.push((class_name.clone(), lib.namespace.clone(), path));
            }
        }
    }

    let compile_start = Instant::now();
    let opts = CompileOptions {
        emit_code: emit_code.unwrap_or(false),
        ..CompileOptions::default()
    };
    let results = compile_classes_parallel(&classes, &table, &opts);
    let compile_ms = compile_start.elapsed().as_secs_f64() * 1000.0;
    let error_count = results.iter().filter(|r| r.is_err()).count() as u32;

    Ok(AnalyzeSummary {
        class_count: results.len() as u32,
        error_count,
        scan_ms,
        compile_ms,
        elapsed_ms: total_start.elapsed().as_secs_f64() * 1000.0,
    })
}

#[napi(object)]
pub struct JsBundleRequest {
    pub project_dir: String,
    pub modules: Vec<String>,
    pub local_modules_json: Option<String>,
    pub output_path: String,
}

#[napi(object)]
pub struct JsBundleResult {
    pub output_path: String,
    pub bundled_count: u32,
    pub skipped_modules: Vec<String>,
    pub bytes_written: u32,
    pub elapsed_ms: f64,
}

#[napi]
pub fn bundle_commonjs(req: JsBundleRequest) -> napi::Result<JsBundleResult> {
    let local_modules: IndexMap<String, String> = match req.local_modules_json {
        Some(ref s) if !s.trim().is_empty() => serde_json::from_str(s)
            .map_err(|err| napi::Error::from_reason(format!("bad localModulesJson: {err}")))?,
        _ => IndexMap::new(),
    };
    let res = core_bundle_commonjs(&BundleRequest {
        project_dir: PathBuf::from(&req.project_dir),
        modules: req.modules,
        local_modules,
        output_path: PathBuf::from(&req.output_path),
    })
    .map_err(|err| napi::Error::from_reason(err.to_string()))?;
    Ok(JsBundleResult {
        output_path: res.output_path.to_string_lossy().to_string(),
        bundled_count: res.bundled_modules.len() as u32,
        skipped_modules: res.skipped_modules,
        bytes_written: res.bytes_written as u32,
        elapsed_ms: res.elapsed_ms,
    })
}

#[napi]
pub fn compile_classes_batch(req: CompileBatchRequest) -> napi::Result<CompileBatchResult> {
    let start = Instant::now();

    let lib_dirs: Vec<PathBuf> = req.library_roots.iter().map(PathBuf::from).collect();
    let table = LibrarySymbolTable::from_library_dirs(&lib_dirs)
        .map_err(|err| napi::Error::from_reason(err.to_string()))?;

    let mut environment = default_environment_constants();
    if !req.environment_json.is_empty() {
        let parsed: IndexMap<String, serde_json::Value> =
            serde_json::from_str(&req.environment_json)
                .map_err(|err| napi::Error::from_reason(format!("bad environmentJson: {err}")))?;
        for (k, v) in parsed {
            environment.insert(k, v);
        }
    }

    let mut mangle_prefixes: ManglePrefixes = if req.mangle_prefixes_json.trim().is_empty() {
        ManglePrefixes {
            next_prefix: 1,
            class_prefixes: IndexMap::new(),
        }
    } else {
        serde_json::from_str(&req.mangle_prefixes_json)
            .map_err(|err| napi::Error::from_reason(format!("bad manglePrefixesJson: {err}")))?
    };

    if mangle_prefixes.next_prefix == 0 {
        mangle_prefixes.next_prefix = 1;
    }

    // Pre-assign deterministic prefixes so rayon workers stay lock-free.
    let assigned_prefixes: Vec<String> = req
        .classes
        .iter()
        .map(|item| {
            if let Some(existing) = mangle_prefixes.class_prefixes.get(&item.class_name) {
                existing.clone()
            } else {
                mangle_prefixes.next_prefix += 1;
                let prefix = format!("__P_{}_", mangle_prefixes.next_prefix);
                mangle_prefixes
                    .class_prefixes
                    .insert(item.class_name.clone(), prefix.clone());
                prefix
            }
        })
        .collect();

    let mangle_privates = match req.mangle_privates.as_str() {
        "off" => PrivateMangling::Off,
        "unreadable" => PrivateMangling::Unreadable,
        _ => PrivateMangling::Readable,
    };

    let is_browser = req.application_types.iter().any(|t| t == "browser");
    let opts = CompileOptions {
        environment,
        application_types: req.application_types,
        mangle_privates,
        ignores: req.ignores,
        add_created_at: req.add_created_at.unwrap_or(false),
        emit_code: true,
    };

    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    let items: Vec<_> = req
        .classes
        .par_iter()
        .zip(assigned_prefixes.par_iter())
        .map(|(item, prefix)| -> Result<(String, DbClassInfo), String> {
            let source_path = Path::new(&item.source_path);
            let source_text = fs::read_to_string(source_path)
                .map_err(|err| format!("{}: read failed: {err}", item.class_name))?;
            let res = compile_class(
                &source_text,
                source_path,
                &item.class_name,
                &item.library_name,
                &table,
                &opts,
                Some(prefix.as_str()),
            )
            .map_err(|err| format!("{}: {err}", item.class_name))?;

            let out_path = Path::new(&item.output_path);
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|err| format!("{}: mkdir failed: {err}", item.class_name))?;
            }
            let base_name = out_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("class.js");
            let mapping_url = if is_browser {
                format!("{base_name}.map?dt={timestamp_ms}")
            } else {
                format!("{base_name}.map")
            };
            let code = res.code.unwrap_or_default();
            fs::write(out_path, format!("{code}\n\n//# sourceMappingURL={mapping_url}"))
                .map_err(|err| format!("{}: write js failed: {err}", item.class_name))?;
            if let Some(map) = res.source_map {
                let map_path = format!("{}.map", item.output_path);
                fs::write(&map_path, map)
                    .map_err(|err| format!("{}: write map failed: {err}", item.class_name))?;
            }
            Ok((res.class_name, res.db_class_info))
        })
        .collect();

    let mut results_map: IndexMap<String, DbClassInfo> = IndexMap::new();
    let mut errors = Vec::new();
    for item in items {
        match item {
            Ok((name, info)) => {
                results_map.insert(name, info);
            }
            Err(err) => errors.push(err),
        }
    }

    let results_json = serde_json::to_string(&results_map)
        .map_err(|err| napi::Error::from_reason(format!("serialize results: {err}")))?;
    let mangle_prefixes_json = serde_json::to_string(&mangle_prefixes)
        .map_err(|err| napi::Error::from_reason(format!("serialize manglePrefixes: {err}")))?;

    Ok(CompileBatchResult {
        compiled_count: results_map.len() as u32,
        error_count: errors.len() as u32,
        errors,
        results_json,
        mangle_prefixes_json,
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
    })
}
