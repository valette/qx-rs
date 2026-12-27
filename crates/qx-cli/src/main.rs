mod serve;

use clap::{Args, Parser, Subcommand};
use indexmap::IndexMap;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use qx_core::bundle::{bundle_commonjs, BundleRequest};
use qx_core::class_file::{
    apply_indirect_load_dependencies, compile_classes_parallel, CompileOptions,
};
use qx_core::compiler::{
    compile_project, deploy_project, BuildOptions, CompileSummary, DeployOptions,
};
use qx_core::config::{
    discover_project_libraries, discover_project_libraries_for_config, CompileJson,
};
use qx_core::db::{Database, DbClassInfo};
use qx_core::library::{Library, LibrarySymbolTable, SymbolType};
use qx_core::meta::build_meta_database;
use qx_core::minify::{minify_js, MinifyOptions};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(
    name = "qx-rs",
    version,
    about = "Fast Rust compiler for Qooxdoo 7 & 8 projects (compile, deploy, serve, meta)"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Discover project libraries, scan all classes, and optionally verify against db.json
    Scan {
        /// Path to the Qooxdoo project directory (containing Manifest.json)
        #[arg(default_value = ".")]
        project_dir: PathBuf,
        /// Optional path to a Qooxdoo db.json file to verify 100% class/library parity
        #[arg(long)]
        verify_db: Option<PathBuf>,
    },
    /// Transpile/analyse classes in parallel using oxc and optionally verify against db.json
    Analyze {
        /// Path to the Qooxdoo project directory
        #[arg(default_value = ".")]
        project_dir: PathBuf,
        /// Optional path to a Qooxdoo db.json file to compare classInfo parity
        #[arg(long)]
        verify_db: Option<PathBuf>,
        /// Optional output directory to emit transpiled .js and .js.map files
        #[arg(long)]
        emit_dir: Option<PathBuf>,
    },
    /// Minify a JS file using oxc_minifier
    Minify {
        /// Input JS file path
        input: PathBuf,
        /// Output JS file path
        output: PathBuf,
        /// Disable identifier mangling
        #[arg(long)]
        no_mangle: bool,
    },
    /// Bundle CommonJS/ESM modules referenced in db.json using rolldown
    Bundle {
        /// Path to the Qooxdoo project directory
        project_dir: PathBuf,
        /// Path to db.json
        #[arg(long)]
        db: PathBuf,
        /// Output JS file path
        #[arg(long)]
        out: PathBuf,
        /// Only include modules from classes matching this prefix (e.g. "desk.")
        #[arg(long)]
        prefix: Option<String>,
    },
    /// Standalone compile (zero Node.js) for source or build targets
    Compile {
        #[command(flatten)]
        args: CompileArgs,
        /// Watch source files and recompile incrementally on change
        #[arg(short = 'w', long)]
        watch: bool,
    },
    /// Compile, watch for changes, and serve the application over HTTP (zero Node.js)
    Serve {
        #[command(flatten)]
        args: CompileArgs,
        /// Port for the HTTP server to listen on (default: compile.json serve.listenPort or 8080)
        #[arg(short = 'p', long)]
        listen_port: Option<u16>,
        /// Host/interface to bind the HTTP server to
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// Show the startpage listing all applications (defaults to auto when no default app exists)
        #[arg(short = 'S', long, num_args = 0..=1, default_missing_value = "true")]
        show_startpage: Option<bool>,
    },
    /// Standalone build and deploy (zero Node.js)
    Deploy {
        /// Path to the Qooxdoo project directory
        #[arg(default_value = ".")]
        project_dir: PathBuf,
        /// Deployment output directory
        #[arg(short = 'o', long)]
        out: PathBuf,
        /// Config file path (default: <project_dir>/compile.json)
        #[arg(short = 'c', long)]
        config_file: Option<PathBuf>,
        /// Prefix applied to the intermediate build output path
        #[arg(long)]
        output_path_prefix: Option<PathBuf>,
        /// Compile for the given locale(s) (repeatable)
        #[arg(short = 'l', long = "locale")]
        locales: Vec<String>,
        /// Override environment setting (repeatable, key=value)
        #[arg(long = "set-env")]
        set_env: Vec<String>,
        /// Application name(s) to deploy (comma-separated)
        #[arg(long)]
        app_name: Option<String>,
        /// Override application class
        #[arg(long)]
        app_class: Option<String>,
        /// Override application theme class
        #[arg(long)]
        app_theme: Option<String>,
        /// Deploy only applications belonging to this group
        #[arg(long)]
        app_group: Option<String>,
        /// Clean build and deploy directories first
        #[arg(short = 'D', long)]
        clean: bool,
        /// Automatically erase build directory when environment or compiler version changes
        #[arg(short = 'e', long, default_value_t = true, action = clap::ArgAction::Set)]
        erase: bool,
        /// Keep source maps in deployed output
        #[arg(short = 'm', long)]
        source_maps: bool,
        /// Embed sourcesContent in source maps
        #[arg(long)]
        save_source_in_map: bool,
        /// Emit source map paths relative to project directory
        #[arg(long)]
        source_map_relative_paths: bool,
        /// Downlevel JS syntax to target (e.g. es2015, es2018, chrome80, or browserslist query)
        #[arg(long)]
        js_target: Option<String>,
        /// Inline local external scripts (urisBefore) into index.js
        #[arg(long)]
        inline_external_scripts: bool,
        /// Whether to mangle private identifiers (__foo)
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        mangle_privates: bool,
        /// Write <app>/compile-info.json summary
        #[arg(long)]
        write_compile_info: bool,
        /// Write all translation entries instead of only referenced msgids
        #[arg(long)]
        write_all_translations: bool,
        /// Prefer local font files over CDNs
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        local_fonts: bool,
        /// Treat compiler warnings and missing modules as fatal errors
        #[arg(short = 'E', long)]
        warn_as_error: bool,
        /// Enable verbose progress logging
        #[arg(short = 'v', long)]
        verbose: bool,
        /// Suppress normal progress output
        #[arg(short = 'q', long)]
        quiet: bool,
    },
    /// Generate compiled/meta/*.json and db.json API metadata natively in Rust
    Meta {
        /// Path to the Qooxdoo project directory
        #[arg(default_value = ".")]
        project_dir: PathBuf,
        /// Config file path (default: <project_dir>/compile.json)
        #[arg(short = 'c', long)]
        config_file: Option<PathBuf>,
    },
}

#[derive(Args)]
struct CompileArgs {
    /// Path to the Qooxdoo project directory
    #[arg(default_value = ".")]
    project_dir: PathBuf,
    /// Config file path (default: <project_dir>/compile.json)
    #[arg(short = 'c', long)]
    config_file: Option<PathBuf>,
    /// Target type: source or build (defaults to compile.json's defaultTarget)
    #[arg(short = 't', long)]
    target: Option<String>,
    /// Prefix applied to the target's output path
    #[arg(long)]
    output_path_prefix: Option<PathBuf>,
    /// Compile for the given locale(s) (repeatable)
    #[arg(short = 'l', long = "locale")]
    locales: Vec<String>,
    /// Override environment setting (repeatable, key=value)
    #[arg(long = "set-env")]
    set_env: Vec<String>,
    /// Application name(s) to compile (comma-separated)
    #[arg(long)]
    app_name: Option<String>,
    /// Override application class
    #[arg(long)]
    app_class: Option<String>,
    /// Override application theme class
    #[arg(long)]
    app_theme: Option<String>,
    /// Compile only applications belonging to this group
    #[arg(long)]
    app_group: Option<String>,
    /// Log changed file paths that trigger watch rebuilds
    #[arg(long)]
    watch_debug: bool,
    /// Delete target output directory before compiling
    #[arg(short = 'D', long)]
    clean: bool,
    /// Automatically erase output directory when environment or compiler version changes
    #[arg(short = 'e', long, default_value_t = true, action = clap::ArgAction::Set)]
    erase: bool,
    /// Minification mode for build target: off, minify, or mangle
    #[arg(short = 'm', long, default_value = "mangle", value_parser = ["off", "minify", "mangle"])]
    minify: String,
    /// Whether to mangle private identifiers (__foo)
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    mangle_privates: bool,
    /// Save unminified index.js.unminified (build target only)
    #[arg(short = 'u', long)]
    save_unminified: bool,
    /// Embed sourcesContent in source maps
    #[arg(long)]
    save_source_in_map: bool,
    /// Emit source map paths relative to project directory
    #[arg(long)]
    source_map_relative_paths: bool,
    /// Downlevel JS syntax to target (e.g. es2015, es2018, chrome80, or browserslist query)
    #[arg(long)]
    js_target: Option<String>,
    /// Inline local external scripts (urisBefore) into index.js
    #[arg(long)]
    inline_external_scripts: bool,
    /// Inject qx.$$createdAt metadata on objects
    #[arg(long)]
    add_created_at: bool,
    /// Include stack traces in qx.$$createdAt metadata
    #[arg(long)]
    verbose_created_at: bool,
    /// Write qx.libraryInfoMap into environment settings
    #[arg(short = 'I', long, default_value_t = true, action = clap::ArgAction::Set)]
    write_library_info: bool,
    /// Write <app>/compile-info.json summary
    #[arg(long)]
    write_compile_info: bool,
    /// Write all translation entries instead of only referenced msgids
    #[arg(long)]
    write_all_translations: bool,
    /// Update source .po files with newly discovered translation strings
    #[arg(long)]
    update_po_files: bool,
    /// Policy for library translation strings when updating .po files
    #[arg(long, default_value = "ignore", value_parser = ["ignore", "untranslated", "all"])]
    library_po: String,
    /// Prefer local font files over CDNs
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    local_fonts: bool,
    /// Treat compiler warnings and missing modules as fatal errors
    #[arg(short = 'E', long)]
    warn_as_error: bool,
    /// Enable verbose progress logging
    #[arg(short = 'v', long)]
    verbose: bool,
    /// Suppress normal progress output
    #[arg(short = 'q', long)]
    quiet: bool,
}

impl CompileArgs {
    fn to_build_options(&self) -> Result<BuildOptions, String> {
        let env_overrides = parse_set_env(&self.set_env)?;
        Ok(BuildOptions {
            project_dir: self.project_dir.clone(),
            config_file: self.config_file.clone(),
            target: self.target.clone(),
            out_dir_override: None,
            output_path_prefix: self.output_path_prefix.clone(),
            locales_override: if self.locales.is_empty() {
                None
            } else {
                Some(self.locales.clone())
            },
            env_overrides,
            app_names: parse_app_names(self.app_name.as_deref()),
            app_class_override: self.app_class.clone(),
            app_theme_override: self.app_theme.clone(),
            app_group: self.app_group.clone(),
            clean: self.clean,
            erase: self.erase,
            minify: self.minify.clone(),
            mangle_privates: self.mangle_privates,
            save_unminified: self.save_unminified,
            save_source_in_map: self.save_source_in_map,
            source_map_relative_paths: self.source_map_relative_paths,
            js_target: self.js_target.clone(),
            inline_external_scripts: self.inline_external_scripts,
            add_created_at: self.add_created_at,
            verbose_created_at: self.verbose_created_at,
            write_library_info: self.write_library_info,
            write_compile_info: self.write_compile_info,
            write_all_translations: self.write_all_translations,
            update_po_files: self.update_po_files,
            library_po: self.library_po.clone(),
            local_fonts: self.local_fonts,
            warn_as_error: self.warn_as_error,
            verbose: self.verbose,
            quiet: self.quiet,
        })
    }
}

fn parse_env_value(raw: &str) -> Value {
    match raw {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "null" => Value::Null,
        _ => {
            if let Ok(i) = raw.parse::<i64>() {
                Value::Number(i.into())
            } else if let Ok(f) = raw.parse::<f64>()
                && let Some(n) = serde_json::Number::from_f64(f)
            {
                Value::Number(n)
            } else {
                Value::String(raw.to_string())
            }
        }
    }
}

fn parse_set_env(items: &[String]) -> Result<IndexMap<String, Value>, String> {
    let mut map = IndexMap::new();
    for kv in items {
        let Some((k, v)) = kv.split_once('=') else {
            return Err(format!(
                "invalid --set-env '{kv}': expected key=value"
            ));
        };
        let key = k.trim();
        if key.is_empty() {
            return Err(format!(
                "invalid --set-env '{kv}': key cannot be empty"
            ));
        }
        map.insert(key.to_string(), parse_env_value(v));
    }
    Ok(map)
}

fn parse_app_names(s: Option<&str>) -> Option<Vec<String>> {
    s.map(|raw| {
        raw.split(',')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect()
    })
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Commands::Scan {
            project_dir,
            verify_db,
        } => run_scan(&project_dir, verify_db.as_deref()),
        Commands::Analyze {
            project_dir,
            verify_db,
            emit_dir,
        } => run_analyze(&project_dir, verify_db.as_deref(), emit_dir.as_deref()),
        Commands::Minify {
            input,
            output,
            no_mangle,
        } => run_minify(&input, &output, !no_mangle),
        Commands::Bundle {
            project_dir,
            db,
            out,
            prefix,
        } => run_bundle(&project_dir, &db, &out, prefix.as_deref()),
        Commands::Compile { args, watch } => {
            let opts = match args.to_build_options() {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            if watch {
                run_watch(opts, args.watch_debug)
            } else {
                run_compile(&opts)
            }
        }
        Commands::Serve {
            args,
            listen_port,
            host,
            show_startpage,
        } => {
            let opts = match args.to_build_options() {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            run_serve(opts, args.watch_debug, host, listen_port, show_startpage)
        }
        Commands::Deploy {
            project_dir,
            out,
            config_file,
            output_path_prefix,
            locales,
            set_env,
            app_name,
            app_class,
            app_theme,
            app_group,
            clean,
            erase,
            source_maps,
            save_source_in_map,
            source_map_relative_paths,
            js_target,
            inline_external_scripts,
            mangle_privates,
            write_compile_info,
            write_all_translations,
            local_fonts,
            warn_as_error,
            verbose,
            quiet,
        } => {
            let env_overrides = match parse_set_env(&set_env) {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            run_deploy(&DeployOptions {
                project_dir,
                deploy_dir: out,
                config_file,
                output_path_prefix,
                locales_override: if locales.is_empty() {
                    None
                } else {
                    Some(locales)
                },
                env_overrides,
                app_names: parse_app_names(app_name.as_deref()),
                app_class_override: app_class,
                app_theme_override: app_theme,
                app_group,
                clean,
                erase,
                source_maps,
                save_source_in_map,
                source_map_relative_paths,
                js_target,
                inline_external_scripts,
                write_library_info: true,
                write_compile_info,
                write_all_translations,
                local_fonts,
                mangle_privates,
                warn_as_error,
                verbose,
                quiet,
            })
        }
        Commands::Meta {
            project_dir,
            config_file,
        } => run_meta(&project_dir, config_file.as_deref()),
    }
}

fn run_scan(project_dir: &Path, verify_db: Option<&Path>) -> ExitCode {
    let start = Instant::now();
    let lib_dirs = match discover_project_libraries(project_dir) {
        Ok(dirs) => dirs,
        Err(err) => {
            eprintln!("error discovering libraries: {err}");
            return ExitCode::FAILURE;
        }
    };

    let table = match LibrarySymbolTable::from_library_dirs(&lib_dirs) {
        Ok(table) => table,
        Err(err) => {
            eprintln!("error scanning libraries: {err}");
            return ExitCode::FAILURE;
        }
    };
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;

    let mut total_classes = 0usize;
    println!("Libraries ({}):", table.libraries().len());
    for lib in table.libraries() {
        total_classes += lib.classes.len();
        println!(
            "  - {:24} v{:<8} {:5} classes  ({})",
            lib.namespace,
            lib.version,
            lib.classes.len(),
            lib.root_dir.display()
        );
    }
    println!("Total classes: {total_classes} (scanned in {elapsed_ms:.2} ms)");

    if let Some(db_path) = verify_db {
        let db = match Database::load(db_path) {
            Ok(db) => db,
            Err(err) => {
                eprintln!("error loading db.json: {err}");
                return ExitCode::FAILURE;
            }
        };

        let mut mismatches = 0usize;

        for (ns, expected_ver) in &db.libraries {
            match table.find_library(ns) {
                Some(lib) if &lib.version == expected_ver => {}
                Some(lib) => {
                    eprintln!(
                        "MISMATCH library version for {ns}: expected {expected_ver}, got {}",
                        lib.version
                    );
                    mismatches += 1;
                }
                None => {
                    eprintln!("MISSING library: {ns} (expected v{expected_ver})");
                    mismatches += 1;
                }
            }
        }

        for (class_name, info) in &db.class_info {
            match table.get_symbol_type(class_name) {
                Some(lookup) if lookup.symbol_type == SymbolType::Class => {
                    if let Some(expected_lib) = info.library_name.as_deref()
                        && lookup.library_namespace != expected_lib
                    {
                        eprintln!(
                            "MISMATCH library for {class_name}: expected {expected_lib}, got {}",
                            lookup.library_namespace
                        );
                        mismatches += 1;
                    }
                }
                Some(lookup) => {
                    eprintln!(
                        "MISMATCH symbol type for {class_name}: expected Class, got {:?}",
                        lookup.symbol_type
                    );
                    mismatches += 1;
                }
                None => {
                    eprintln!("MISSING class in symbol table: {class_name}");
                    mismatches += 1;
                }
            }
        }

        if mismatches > 0 {
            eprintln!("Verification FAILED with {mismatches} mismatches");
            return ExitCode::FAILURE;
        }
        println!(
            "Verified {} libraries and {} classes against {}: 0 mismatches",
            db.libraries.len(),
            db.class_info.len(),
            db_path.display()
        );
    }

    ExitCode::SUCCESS
}

fn run_analyze(project_dir: &Path, verify_db: Option<&Path>, emit_dir: Option<&Path>) -> ExitCode {
    let total_start = Instant::now();
    let lib_dirs = match discover_project_libraries(project_dir) {
        Ok(dirs) => dirs,
        Err(err) => {
            eprintln!("error discovering libraries: {err}");
            return ExitCode::FAILURE;
        }
    };
    let table = match LibrarySymbolTable::from_library_dirs(&lib_dirs) {
        Ok(table) => table,
        Err(err) => {
            eprintln!("error scanning libraries: {err}");
            return ExitCode::FAILURE;
        }
    };
    let scan_ms = total_start.elapsed().as_secs_f64() * 1000.0;

    let expected_db = match verify_db {
        Some(p) => match Database::load(p) {
            Ok(db) => Some(db),
            Err(err) => {
                eprintln!("error loading db.json: {err}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };

    let mut classes = Vec::new();
    if let Some(ref db) = expected_db {
        for class_name in db.class_info.keys() {
            if let Some(lib) = table.get_library_from_classname(class_name)
                && let Some(path) = lib.get_class_source_path(class_name)
            {
                classes.push((class_name.clone(), lib.namespace.clone(), path));
            }
        }
    } else {
        for lib in table.libraries() {
            for class_name in &lib.classes {
                if let Some(path) = lib.get_class_source_path(class_name) {
                    classes.push((class_name.clone(), lib.namespace.clone(), path));
                }
            }
        }
    }

    let emit_code = emit_dir.is_some();
    let opts = CompileOptions {
        emit_code,
        ..CompileOptions::default()
    };

    let compile_start = Instant::now();
    let results = compile_classes_parallel(&classes, &table, &opts);
    let compile_ms = compile_start.elapsed().as_secs_f64() * 1000.0;

    let mut collected: IndexMap<String, DbClassInfo> = IndexMap::new();
    let mut parse_errors = 0usize;
    let mut fatal_errors = 0usize;

    for res in results {
        match res {
            Ok(tr) => {
                if tr.db_class_info.fatal_compile_error == Some(true) {
                    fatal_errors += 1;
                }
                if let Some(out_root) = emit_dir
                    && let Some(code) = tr.code
                {
                    let rel = format!("{}.js", tr.class_name.replace('.', "/"));
                    let out_path = out_root.join(rel);
                    if let Some(parent) = out_path.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    let _ = fs::write(&out_path, code);
                    if let Some(map) = tr.source_map {
                        let _ = fs::write(format!("{}.map", out_path.display()), map);
                    }
                }
                collected.insert(tr.class_name, tr.db_class_info);
            }
            Err(err) => {
                parse_errors += 1;
                if parse_errors <= 10 {
                    eprintln!("COMPILE ERROR: {err}");
                }
            }
        }
    }

    apply_indirect_load_dependencies(&mut collected);

    println!(
        "Analyzed {} classes in {:.2} ms (scan: {:.2} ms, oxc: {:.2} ms, parse_errors: {}, fatal_no_class: {})",
        collected.len(),
        total_start.elapsed().as_secs_f64() * 1000.0,
        scan_ms,
        compile_ms,
        parse_errors,
        fatal_errors
    );

    if let Some(db) = expected_db {
        compare_with_db(&collected, &db);
    }

    if parse_errors > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn compare_with_db(actual: &IndexMap<String, DbClassInfo>, expected: &Database) {
    let mut extends_ok = 0usize;
    let mut include_ok = 0usize;
    let mut implement_ok = 0usize;
    let mut defer_ok = 0usize;
    let mut assets_ok = 0usize;
    let mut theme_meta_ok = 0usize;
    let mut aliases_ok = 0usize;
    let mut cjs_ok = 0usize;
    let mut env_prov_ok = 0usize;
    let mut deps_exact_ok = 0usize;
    let mut total = 0usize;

    let mut samples_meta: Vec<String> = Vec::new();
    let mut samples_missing: Vec<String> = Vec::new();
    let mut samples_extra: Vec<String> = Vec::new();
    let mut missing_dep_total = 0usize;
    let mut extra_dep_total = 0usize;

    for (class_name, exp) in &expected.class_info {
        let Some(act) = actual.get(class_name) else {
            continue;
        };
        total += 1;

        if act.extends == exp.extends {
            extends_ok += 1;
        } else if samples_meta.len() < 15 {
            samples_meta.push(format!("{class_name}: extends exp={:?} act={:?}", exp.extends, act.extends));
        }

        let exp_inc: BTreeSet<_> = exp.include.iter().flatten().collect();
        let act_inc: BTreeSet<_> = act.include.iter().flatten().collect();
        if exp_inc == act_inc {
            include_ok += 1;
        } else if samples_meta.len() < 15 {
            samples_meta.push(format!("{class_name}: include exp={exp_inc:?} act={act_inc:?}"));
        }

        let exp_imp: BTreeSet<_> = exp.implement.iter().flatten().collect();
        let act_imp: BTreeSet<_> = act.implement.iter().flatten().collect();
        if exp_imp == act_imp {
            implement_ok += 1;
        } else if samples_meta.len() < 15 {
            samples_meta.push(format!("{class_name}: implement exp={exp_imp:?} act={act_imp:?}"));
        }

        let exp_def = exp.has_defer.unwrap_or(false);
        let act_def = act.has_defer.unwrap_or(false);
        if exp_def == act_def {
            defer_ok += 1;
        } else if samples_meta.len() < 15 {
            samples_meta.push(format!("{class_name}: hasDefer exp={exp_def} act={act_def}"));
        }

        let exp_assets: BTreeSet<_> = exp.assets.iter().flatten().collect();
        let act_assets: BTreeSet<_> = act.assets.iter().flatten().collect();
        if exp_assets == act_assets {
            assets_ok += 1;
        } else if samples_meta.len() < 15 {
            samples_meta.push(format!("{class_name}: assets exp={exp_assets:?} act={act_assets:?}"));
        }

        let exp_tm = exp.theme_meta.as_ref().map(|m| m.keys().collect::<BTreeSet<_>>()).unwrap_or_default();
        let act_tm = act.theme_meta.as_ref().map(|m| m.keys().collect::<BTreeSet<_>>()).unwrap_or_default();
        if exp_tm == act_tm && exp.theme_meta == act.theme_meta {
            theme_meta_ok += 1;
        } else if samples_meta.len() < 15 {
            samples_meta.push(format!("{class_name}: themeMeta exp={:?} act={:?}", exp.theme_meta, act.theme_meta));
        }

        if exp.aliases == act.aliases {
            aliases_ok += 1;
        } else if samples_meta.len() < 15 {
            samples_meta.push(format!("{class_name}: aliases mismatch"));
        }

        let exp_cjs: BTreeSet<_> = exp.commonjs_modules.iter().flat_map(|m| m.keys()).collect();
        let act_cjs: BTreeSet<_> = act.commonjs_modules.iter().flat_map(|m| m.keys()).collect();
        if exp_cjs == act_cjs {
            cjs_ok += 1;
        } else if samples_meta.len() < 15 {
            samples_meta.push(format!("{class_name}: commonjsModules exp={exp_cjs:?} act={act_cjs:?}"));
        }

        let exp_ep: BTreeSet<_> = exp.environment.iter().flat_map(|e| &e.provided).collect();
        let act_ep: BTreeSet<_> = act.environment.iter().flat_map(|e| &e.provided).collect();
        if exp_ep == act_ep {
            env_prov_ok += 1;
        } else if samples_meta.len() < 15 {
            samples_meta.push(format!("{class_name}: env.provided exp={exp_ep:?} act={act_ep:?}"));
        }

        let exp_deps: BTreeSet<_> = exp.depends_on.iter().flat_map(|m| m.keys()).collect();
        let act_deps: BTreeSet<_> = act.depends_on.iter().flat_map(|m| m.keys()).collect();
        if exp_deps == act_deps {
            deps_exact_ok += 1;
        } else {
            let missing: Vec<_> = exp_deps.difference(&act_deps).collect();
            let extra: Vec<_> = act_deps.difference(&exp_deps).collect();
            missing_dep_total += missing.len();
            extra_dep_total += extra.len();
            if !missing.is_empty() && samples_missing.len() < 15 {
                samples_missing.push(format!("{class_name}: missing={missing:?}"));
            }
            if !extra.is_empty() && samples_extra.len() < 15 {
                samples_extra.push(format!("{class_name}: extra={extra:?}"));
            }
        }
    }

    println!("\nParity vs db.json ({total} classes):");
    println!("  extends:             {extends_ok}/{total}");
    println!("  include:             {include_ok}/{total}");
    println!("  implement:           {implement_ok}/{total}");
    println!("  hasDefer:            {defer_ok}/{total}");
    println!("  assets:              {assets_ok}/{total}");
    println!("  themeMeta:           {theme_meta_ok}/{total}");
    println!("  aliases:             {aliases_ok}/{total}");
    println!("  commonjsModules:     {cjs_ok}/{total}");
    println!("  environment.provided:{env_prov_ok}/{total}");
    println!(
        "  dependsOn (keys):    {deps_exact_ok}/{total} (total missing={missing_dep_total}, extra={extra_dep_total})"
    );
    if !samples_meta.is_empty() {
        println!("\nMeta diffs:");
        for s in samples_meta {
            println!("  - {s}");
        }
    }
    if !samples_missing.is_empty() {
        println!("\nMissing dependsOn diffs (up to 15):");
        for s in samples_missing {
            println!("  - {s}");
        }
    }
    if !samples_extra.is_empty() {
        println!("\nExtra dependsOn diffs (up to 15):");
        for s in samples_extra {
            println!("  - {s}");
        }
    }
}

fn run_minify(input: &Path, output: &Path, mangle: bool) -> ExitCode {
    let source = match fs::read_to_string(input) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("error reading {}: {err}", input.display());
            return ExitCode::FAILURE;
        }
    };
    let filename = input
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("input.js");

    let start = Instant::now();
    let res = match minify_js(
        &source,
        filename,
        &MinifyOptions {
            mangle,
            source_map: true,
        },
    ) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("error minifying: {err}");
            return ExitCode::FAILURE;
        }
    };
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;

    if let Err(err) = fs::write(output, &res.code) {
        eprintln!("error writing {}: {err}", output.display());
        return ExitCode::FAILURE;
    }
    if let Some(map) = &res.map {
        let _ = fs::write(format!("{}.map", output.display()), map);
    }

    println!(
        "Minified {} ({} B) -> {} ({} B) in {:.2} ms",
        input.display(),
        source.len(),
        output.display(),
        res.code.len(),
        elapsed_ms
    );
    ExitCode::SUCCESS
}

fn run_bundle(project_dir: &Path, db_path: &Path, out: &Path, prefix: Option<&str>) -> ExitCode {
    let db = match Database::load(db_path) {
        Ok(db) => db,
        Err(err) => {
            eprintln!("error loading db.json: {err}");
            return ExitCode::FAILURE;
        }
    };
    let mut modules = BTreeSet::new();
    for (cls, info) in &db.class_info {
        if let Some(p) = prefix
            && !cls.starts_with(p)
        {
            continue;
        }
        if let Some(cjs) = &info.commonjs_modules {
            for m in cjs.keys() {
                modules.insert(m.clone());
            }
        }
    }
    let modules: Vec<String> = modules.into_iter().collect();
    match bundle_commonjs(&BundleRequest {
        project_dir: project_dir.to_path_buf(),
        modules,
        local_modules: IndexMap::new(),
        output_path: out.to_path_buf(),
        js_target: None,
    }) {
        Ok(res) => {
            println!(
                "Bundled {} modules ({:.2} MB) -> {} in {:.2} ms (skipped: {:?})",
                res.bundled_modules.len(),
                res.bytes_written as f64 / (1024.0 * 1024.0),
                res.output_path.display(),
                res.elapsed_ms,
                res.skipped_modules
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error bundling: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_compile_returning_summary(opts: &BuildOptions) -> Result<CompileSummary, ExitCode> {
    match compile_project(opts) {
        Ok(summary) => {
            if !opts.quiet {
                println!(
                    "Compiled target '{}' -> {} in {:.2} ms (compiled {} / {} classes):",
                    summary.target,
                    summary.output_dir.display(),
                    summary.elapsed_ms,
                    summary.compiled_classes,
                    summary.total_classes
                );
                for app in &summary.apps {
                    println!(
                        "  - {:16} {} classes, {} resources, {} cjs modules, index.js = {:.2} KB",
                        app.name,
                        app.class_count,
                        app.resource_count,
                        app.bundled_modules,
                        app.index_js_bytes as f64 / 1024.0
                    );
                }
            }
            Ok(summary)
        }
        Err(err) => {
            eprintln!("compile error: {err}");
            Err(ExitCode::FAILURE)
        }
    }
}

fn run_compile(opts: &BuildOptions) -> ExitCode {
    match run_compile_returning_summary(opts) {
        Ok(_) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

fn is_ignored_watch_path(path: &Path, project_dir: &Path) -> bool {
    let check_path = path.strip_prefix(project_dir).unwrap_or(path);
    for comp in check_path.components() {
        let s = comp.as_os_str().to_string_lossy();
        if s.starts_with('.') || s == "compiled" || s == "node_modules" {
            return true;
        }
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if name.ends_with('~') || name.ends_with(".swp") || name.ends_with(".tmp") {
            return true;
        }
    }
    false
}

fn run_watch(mut opts: BuildOptions, watch_debug: bool) -> ExitCode {
    let project_dir = match fs::canonicalize(&opts.project_dir) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("invalid project dir: {err}");
            return ExitCode::FAILURE;
        }
    };
    opts.project_dir = project_dir;

    let _ = run_compile(&opts);
    // Subsequent watch rebuilds are always incremental.
    opts.clean = false;

    run_watch_loop(opts, watch_debug, None)
}

fn run_serve(
    mut opts: BuildOptions,
    watch_debug: bool,
    host: String,
    listen_port: Option<u16>,
    show_startpage: Option<bool>,
) -> ExitCode {
    let project_dir = match fs::canonicalize(&opts.project_dir) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("invalid project dir: {err}");
            return ExitCode::FAILURE;
        }
    };
    opts.project_dir = project_dir.clone();

    let summary = match run_compile_returning_summary(&opts) {
        Ok(s) => s,
        Err(code) => return code,
    };

    let port = listen_port.or(summary.serve_listen_port).unwrap_or(8080);
    let initial_state = serve::ServeState::from_summary(&project_dir, &summary, show_startpage);
    let handle = match serve::start_server(&host, port, initial_state) {
        Ok(h) => h,
        Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
            eprintln!("Web server cannot start because port {port} is already in use");
            return ExitCode::FAILURE;
        }
        Err(err) => {
            eprintln!("Error when starting web server: {err}");
            return ExitCode::FAILURE;
        }
    };

    if !opts.quiet {
        let display_host = if host == "127.0.0.1" || host == "0.0.0.0" {
            "localhost"
        } else {
            host.as_str()
        };
        println!(
            "Web server started, please browse to http://{display_host}:{}",
            handle.addr.port()
        );
    }

    // Subsequent watch rebuilds are always incremental.
    opts.clean = false;

    let state_ref = std::sync::Arc::clone(&handle.state);
    let project_dir_cb = project_dir;
    let on_rebuild = Box::new(move |new_summary: &CompileSummary| {
        let next = serve::ServeState::from_summary(&project_dir_cb, new_summary, show_startpage);
        if let Ok(mut guard) = state_ref.write() {
            *guard = next;
        }
    });

    run_watch_loop(opts, watch_debug, Some(on_rebuild))
}

fn is_relevant_watch_event(kind: &notify::EventKind) -> bool {
    match kind {
        notify::EventKind::Create(_) | notify::EventKind::Remove(_) => true,
        notify::EventKind::Modify(notify::event::ModifyKind::Metadata(
            notify::event::MetadataKind::AccessTime,
        )) => false,
        notify::EventKind::Modify(_) => true,
        notify::EventKind::Access(notify::event::AccessKind::Close(
            notify::event::AccessMode::Write,
        )) => true,
        _ => false,
    }
}

fn run_watch_loop(
    opts: BuildOptions,
    watch_debug: bool,
    on_rebuild: Option<Box<dyn Fn(&CompileSummary)>>,
) -> ExitCode {
    let project_dir = opts.project_dir.clone();
    let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
    let mut watcher: RecommendedWatcher = match notify::recommended_watcher(move |res: notify::Result<Event>| {
        match &res {
            Ok(ev) if !is_relevant_watch_event(&ev.kind) => return,
            _ => {}
        }
        let _ = tx.send(res);
    }) {
        Ok(w) => w,
        Err(err) => {
            eprintln!("failed to start watcher: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut watched_count = 0usize;
    let cfg_path = opts
        .config_file
        .as_ref()
        .map(|p| {
            if p.is_absolute() {
                p.clone()
            } else {
                project_dir.join(p)
            }
        })
        .unwrap_or_else(|| project_dir.join("compile.json"));
    if cfg_path.exists() && watcher.watch(&cfg_path, RecursiveMode::NonRecursive).is_ok() {
        watched_count += 1;
    }

    let loaded_cfg = cfg_path
        .is_file()
        .then(|| CompileJson::load_from_file(&cfg_path).ok())
        .flatten();
    let watched_lib_dirs = if let Some(ref cfg) = loaded_cfg {
        discover_project_libraries_for_config(&project_dir, &cfg.libraries)
            .map(|d| d.dirs)
            .or_else(|_| discover_project_libraries(&project_dir))
    } else {
        discover_project_libraries(&project_dir)
    };
    let mut watched_dirs: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    if let Ok(lib_dirs) = watched_lib_dirs {
        for lib_dir in lib_dirs {
            let manifest = lib_dir.join("Manifest.json");
            if manifest.exists()
                && watcher.watch(&manifest, RecursiveMode::NonRecursive).is_ok()
            {
                watched_count += 1;
            }
            let sub_paths: Vec<String> = match Library::load_manifest(&lib_dir) {
                Ok(lib) => vec![
                    lib.source_path,
                    lib.resource_path,
                    lib.translation_path,
                    "source/boot".to_string(),
                ],
                Err(_) => vec![
                    "source/class".to_string(),
                    "source/resource".to_string(),
                    "source/translation".to_string(),
                    "source/boot".to_string(),
                ],
            };
            for sub in sub_paths {
                let p = lib_dir.join(sub);
                if p.is_dir()
                    && watched_dirs.insert(p.clone())
                    && watcher.watch(&p, RecursiveMode::Recursive).is_ok()
                {
                    watched_count += 1;
                }
            }
        }
    }
    if let Some(ref cfg) = loaded_cfg {
        for app in &cfg.applications {
            if let Some(ref bp) = app.boot_path {
                let p = project_dir.join(bp);
                if p.is_dir()
                    && watched_dirs.insert(p.clone())
                    && watcher.watch(&p, RecursiveMode::Recursive).is_ok()
                {
                    watched_count += 1;
                }
            }
        }
    }

    if !opts.quiet {
        println!("Watching {watched_count} path(s) for changes (Ctrl+C to stop)...");
    }

    let debounce = Duration::from_millis(150);
    while let Ok(res) = rx.recv() {
        let mut changed: Vec<PathBuf> = Vec::new();
        if let Ok(ev) = res {
            for p in ev.paths {
                if !is_ignored_watch_path(&p, &project_dir) {
                    changed.push(p);
                }
            }
        }
        if changed.is_empty() {
            continue;
        }
        // Coalesce burst events within the debounce window.
        let deadline = Instant::now() + debounce;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match rx.recv_timeout(remaining) {
                Ok(Ok(ev)) => {
                    for p in ev.paths {
                        if !is_ignored_watch_path(&p, &project_dir) && !changed.contains(&p) {
                            changed.push(p);
                        }
                    }
                }
                Ok(Err(_)) => {}
                Err(_) => break,
            }
        }
        if changed.is_empty() {
            continue;
        }
        if watch_debug {
            for p in &changed {
                println!("[watch] changed: {}", p.display());
            }
        }
        if let Ok(new_summary) = run_compile_returning_summary(&opts)
            && let Some(cb) = &on_rebuild
        {
            cb(&new_summary);
        }
    }

    ExitCode::SUCCESS
}

fn run_deploy(opts: &DeployOptions) -> ExitCode {
    match deploy_project(opts) {
        Ok(summary) => {
            if !opts.quiet {
                println!(
                    "Deployed {} app(s) -> {} in {:.2} ms",
                    summary.apps.len(),
                    opts.deploy_dir.display(),
                    summary.elapsed_ms
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("deploy error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_meta(project_dir: &Path, config_file: Option<&Path>) -> ExitCode {
    let lib_dirs = if let Some(cfg_path) = config_file {
        let p = if cfg_path.is_absolute() {
            cfg_path.to_path_buf()
        } else {
            project_dir.join(cfg_path)
        };
        match CompileJson::load_from_file(&p)
            .and_then(|cfg| discover_project_libraries_for_config(project_dir, &cfg.libraries))
        {
            Ok(d) => d.dirs,
            Err(err) => {
                eprintln!("error discovering libraries: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        match discover_project_libraries(project_dir) {
            Ok(dirs) => dirs,
            Err(err) => {
                eprintln!("error discovering libraries: {err}");
                return ExitCode::FAILURE;
            }
        }
    };
    let symbols = match LibrarySymbolTable::from_library_dirs(&lib_dirs) {
        Ok(t) => t,
        Err(err) => {
            eprintln!("error scanning libraries: {err}");
            return ExitCode::FAILURE;
        }
    };
    match build_meta_database(project_dir, &symbols) {
        Ok((_, summary)) => {
            println!(
                "Generated meta database: {} classes ({} updated) in {:.2} ms",
                summary.total_classes, summary.updated_classes, summary.elapsed_ms
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("meta error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_set_env_values() {
        let m = parse_set_env(&[
            "qx.debug=false".to_string(),
            "qx.debug.property.level=2".to_string(),
            "qx.icontheme=Tango".to_string(),
        ])
        .unwrap();
        assert_eq!(m.get("qx.debug"), Some(&Value::Bool(false)));
        assert_eq!(m.get("qx.debug.property.level"), Some(&Value::Number(2.into())));
        assert_eq!(
            m.get("qx.icontheme"),
            Some(&Value::String("Tango".to_string()))
        );
        assert!(parse_set_env(&["no_equals".to_string()]).is_err());
    }

    #[test]
    fn filters_watch_event_kinds() {
        use notify::event::{AccessKind, AccessMode, CreateKind, DataChange, MetadataKind, ModifyKind, RemoveKind, RenameMode};
        use notify::EventKind;

        assert!(!is_relevant_watch_event(&EventKind::Access(AccessKind::Open(AccessMode::Any))));
        assert!(!is_relevant_watch_event(&EventKind::Access(AccessKind::Close(AccessMode::Read))));
        assert!(!is_relevant_watch_event(&EventKind::Access(AccessKind::Read)));
        assert!(!is_relevant_watch_event(&EventKind::Modify(ModifyKind::Metadata(MetadataKind::AccessTime))));

        assert!(is_relevant_watch_event(&EventKind::Create(CreateKind::File)));
        assert!(is_relevant_watch_event(&EventKind::Remove(RemoveKind::File)));
        assert!(is_relevant_watch_event(&EventKind::Modify(ModifyKind::Data(DataChange::Content))));
        assert!(is_relevant_watch_event(&EventKind::Modify(ModifyKind::Name(RenameMode::Any))));
        assert!(is_relevant_watch_event(&EventKind::Access(AccessKind::Close(AccessMode::Write))));
    }

    #[test]
    fn watch_ignore_allows_projects_under_hidden_parent_directories() {
        let proj = Path::new("/home/user/.worktrees/myapp");
        assert!(!is_ignored_watch_path(
            Path::new("/home/user/.worktrees/myapp/source/class/app/App.js"),
            proj
        ));
        assert!(is_ignored_watch_path(
            Path::new("/home/user/.worktrees/myapp/.git/index"),
            proj
        ));
        assert!(is_ignored_watch_path(
            Path::new("/home/user/.worktrees/myapp/compiled/source/app/index.js"),
            proj
        ));
        assert!(is_ignored_watch_path(
            Path::new("/home/user/.worktrees/myapp/source/class/app/App.js.swp"),
            proj
        ));
    }
}
