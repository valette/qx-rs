use crate::db::DbClassInfo;
use crate::library::LibrarySymbolTable;
use indexmap::{IndexMap, IndexSet};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};

#[derive(Debug, Clone)]
pub struct AppDepResult {
    pub load_order: Vec<String>,
    pub required_libraries: Vec<String>,
    pub asset_uris: Vec<String>,
    pub fonts: Vec<String>,
    pub externals: Vec<String>,
}

/// Matches Qooxdoo's wildcard pattern semantics (`qx.ui.*`, `desk.*`, exact class name).
pub fn matches_wildcard(pattern: &str, candidate: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix(".*") {
        candidate == prefix || candidate.starts_with(&format!("{prefix}."))
    } else if let Some(prefix) = pattern.strip_suffix('*') {
        candidate.starts_with(prefix)
    } else {
        candidate == pattern
    }
}

pub fn expand_classnames(patterns: &[String], all_classes: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for pat in patterns {
        if pat.contains('*') {
            for &cls in all_classes {
                if matches_wildcard(pat, cls) && seen.insert(cls.to_string()) {
                    out.push(cls.to_string());
                }
            }
        } else if seen.insert(pat.clone()) {
            out.push(pat.clone());
        }
    }
    out
}

pub fn calc_dependencies(
    app_class: &str,
    theme: Option<&str>,
    include: &[String],
    exclude: &[String],
    environment: &IndexMap<String, Value>,
    symbols: &LibrarySymbolTable,
    class_info: &IndexMap<String, DbClassInfo>,
) -> AppDepResult {
    let all_classes = symbols.all_classes();
    let excluded: HashSet<String> = expand_classnames(exclude, &all_classes)
        .into_iter()
        .collect();
    let expanded_include = expand_classnames(include, &all_classes);

    let mut all_deps: IndexSet<String> = IndexSet::new();
    let mut needed: Vec<String> = Vec::new();
    let mut needed_seen: HashSet<String> = HashSet::new();
    let mut stack: HashSet<String> = HashSet::new();
    let mut needed_index = 0usize;
    let mut add_dep_depth = 0usize;

    fn enqueue_needed(name: &str, needed: &mut Vec<String>, needed_seen: &mut HashSet<String>) {
        if needed_seen.insert(name.to_string()) {
            needed.push(name.to_string());
        }
    }

    fn compile_all_remaining_deps(
        start: &str,
        all_deps: &IndexSet<String>,
        class_info: &IndexMap<String, DbClassInfo>,
    ) -> Vec<String> {
        let mut checked = HashSet::new();
        let mut dep_names = IndexSet::new();
        dep_names.insert(start.to_string());

        fn search(
            cls: &str,
            checked: &mut HashSet<String>,
            dep_names: &mut IndexSet<String>,
            all_deps: &IndexSet<String>,
            class_info: &IndexMap<String, DbClassInfo>,
        ) {
            if !checked.insert(cls.to_string()) {
                return;
            }
            if let Some(info) = class_info.get(cls)
                && let Some(deps) = &info.depends_on
            {
                for (dep_name, dd) in deps {
                    if dd.load == Some(true)
                        || dd.require == Some(true)
                        || dd.defer.is_some()
                        || dd.construct == Some(true)
                    {
                        if !all_deps.contains(dep_name) {
                            dep_names.insert(dep_name.clone());
                        }
                        search(dep_name, checked, dep_names, all_deps, class_info);
                    }
                }
            }
        }

        search(start, &mut checked, &mut dep_names, all_deps, class_info);
        dep_names.into_iter().collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn add_dep(
        classname: &str,
        excluded: &HashSet<String>,
        class_info: &IndexMap<String, DbClassInfo>,
        all_deps: &mut IndexSet<String>,
        stack: &mut HashSet<String>,
        needed: &mut Vec<String>,
        needed_seen: &mut HashSet<String>,
        needed_index: &mut usize,
        add_dep_depth: &mut usize,
    ) {
        if excluded.contains(classname) || all_deps.contains(classname) || stack.contains(classname)
        {
            return;
        }
        let Some(info) = class_info.get(classname) else {
            return;
        };

        *add_dep_depth += 1;

        let mut env_load_deps = HashSet::new();
        if let Some(env) = &info.environment {
            for req in env.required.values() {
                if req.defer == Some(true)
                    && let Some(cn) = &req.class_name
                {
                    env_load_deps.insert(cn.as_str());
                }
            }
        }

        let mut defer_deps = Vec::new();
        if let Some(deps) = &info.depends_on {
            stack.insert(classname.to_string());
            for (dep_name, dd) in deps {
                if dd.load == Some(true)
                    || dd.require == Some(true)
                    || env_load_deps.contains(dep_name.as_str())
                {
                    add_dep(
                        dep_name,
                        excluded,
                        class_info,
                        all_deps,
                        stack,
                        needed,
                        needed_seen,
                        needed_index,
                        add_dep_depth,
                    );
                } else if dd.defer.is_some() {
                    defer_deps.push(dep_name.clone());
                } else if !all_deps.contains(dep_name) {
                    enqueue_needed(dep_name, needed, needed_seen);
                }
            }
            stack.remove(classname);
        }

        all_deps.insert(classname.to_string());

        for dep_name in defer_deps {
            let remaining = compile_all_remaining_deps(&dep_name, all_deps, class_info);
            for r in remaining {
                add_dep(
                    &r,
                    excluded,
                    class_info,
                    all_deps,
                    stack,
                    needed,
                    needed_seen,
                    needed_index,
                    add_dep_depth,
                );
            }
        }

        if *add_dep_depth == 1 {
            while *needed_index < needed.len() {
                let next = needed[*needed_index].clone();
                *needed_index += 1;
                add_dep(
                    &next,
                    excluded,
                    class_info,
                    all_deps,
                    stack,
                    needed,
                    needed_seen,
                    needed_index,
                    add_dep_depth,
                );
            }
        }

        *add_dep_depth -= 1;
    }

    let mut seeds = vec!["qx.core.Object".to_string(), app_class.to_string()];
    seeds.extend(expanded_include);
    if let Some(t) = theme
        && !t.is_empty()
    {
        seeds.push(t.to_string());
    }

    for seed in seeds {
        add_dep(
            &seed,
            &excluded,
            class_info,
            &mut all_deps,
            &mut stack,
            &mut needed,
            &mut needed_seen,
            &mut needed_index,
            &mut add_dep_depth,
        );
    }

    while needed_index < needed.len() {
        let next = needed[needed_index].clone();
        needed_index += 1;
        add_dep(
            &next,
            &excluded,
            class_info,
            &mut all_deps,
            &mut stack,
            &mut needed,
            &mut needed_seen,
            &mut needed_index,
            &mut add_dep_depth,
        );
    }

    let load_order: Vec<String> = all_deps.into_iter().collect();

    // Required libraries
    let mut required_libs_set: IndexSet<String> = IndexSet::new();
    for cls in &load_order {
        if let Some(info) = class_info.get(cls) {
            if let Some(assets) = &info.assets {
                for a in assets {
                    if let Some(pos) = a.find('/') {
                        let ns = &a[..pos];
                        if symbols.find_library(ns).is_some() {
                            required_libs_set.insert(ns.to_string());
                        }
                    }
                }
            }
            if let Some(lib_ns) = &info.library_name
                && symbols.find_library(lib_ns).is_some()
            {
                required_libs_set.insert(lib_ns.clone());
            }
        }
    }
    let required_libraries: Vec<String> = required_libs_set.into_iter().collect();

    // Theme aliases
    let mut aliases: IndexMap<String, String> = IndexMap::new();
    fn collect_aliases(
        cls: &str,
        class_info: &IndexMap<String, DbClassInfo>,
        aliases: &mut IndexMap<String, String>,
        seen: &mut HashSet<String>,
    ) {
        if !seen.insert(cls.to_string()) {
            return;
        }
        if let Some(info) = class_info.get(cls) {
            if let Some(a) = &info.aliases {
                for (k, v) in a {
                    aliases.insert(k.clone(), v.clone());
                }
            }
            if let Some(ext) = &info.extends {
                collect_aliases(ext, class_info, aliases, seen);
            }
        }
    }
    if let Some(t) = theme
        && let Some(theme_info) = class_info.get(t)
        && let Some(theme_meta) = &theme_info.theme_meta
    {
        let mut seen = HashSet::new();
        for target in theme_meta.values() {
            collect_aliases(target, class_info, &mut aliases, &mut seen);
        }
    }

    // Collect asset URIs, fonts, externals
    let mut raw_assets: Vec<String> = Vec::new();
    let mut fonts_set: BTreeSet<String> = BTreeSet::new();
    let mut externals_set: IndexSet<String> = IndexSet::new();

    for cls in &load_order {
        let Some(info) = class_info.get(cls) else {
            continue;
        };
        if let Some(assets) = &info.assets {
            for a in assets {
                let resolved = if let Some(pos) = a.find('/') {
                    let prefix = &a[..pos];
                    if let Some(mapped) = aliases.get(prefix) {
                        format!("{mapped}{}", &a[pos..])
                    } else {
                        a.clone()
                    }
                } else {
                    a.clone()
                };
                raw_assets.push(resolved);
            }
        }
        if let Some(fonts) = &info.fonts {
            for f in fonts {
                fonts_set.insert(f.clone());
            }
        }
        if let Some(exts) = &info.externals {
            for e in exts {
                externals_set.insert(e.clone());
            }
        }
    }

    // Expand `${env_key}` placeholders in asset URIs
    let mut expanded_assets = Vec::new();
    for mut asset in raw_assets {
        let mut pending = vec![std::mem::take(&mut asset)];
        while let Some(cur) = pending.pop() {
            if let (Some(start), Some(rel_end)) = (cur.find("${"), cur.find('}'))
                && rel_end > start + 2
            {
                let key = &cur[start + 2..rel_end];
                let left = &cur[..start];
                let right = &cur[rel_end + 1..];
                if let Some(val) = environment.get(key) {
                    match val {
                        Value::Array(arr) => {
                            for item in arr {
                                if let Some(s) = item.as_str() {
                                    pending.push(format!("{left}{s}{right}"));
                                }
                            }
                        }
                        Value::String(s) => pending.push(format!("{left}{s}{right}")),
                        other => pending.push(format!("{left}{other}{right}")),
                    }
                }
            } else {
                expanded_assets.push(cur);
            }
        }
    }

    // Deduplicate & remove overlapping wildcards
    expanded_assets.sort();
    let mut asset_uris: Vec<String> = Vec::new();
    for a in expanded_assets {
        if let Some(last) = asset_uris.last() {
            if last == &a {
                continue;
            }
            if let Some(prefix) = last.strip_suffix('*')
                && a.starts_with(prefix)
            {
                continue;
            }
        }
        asset_uris.push(a);
    }

    AppDepResult {
        load_order,
        required_libraries,
        asset_uris,
        fonts: fonts_set.into_iter().collect(),
        externals: externals_set.into_iter().collect(),
    }
}
