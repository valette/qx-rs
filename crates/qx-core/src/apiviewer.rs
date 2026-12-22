use crate::compiler::CompilerError;
use crate::library::LibrarySymbolTable;
use crate::meta::{build_meta_database, extract_file_description};
use indexmap::IndexMap;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::Instant;
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub struct ApiViewerSummary {
    pub classes_indexed: usize,
    pub package_html_count: usize,
    pub elapsed_ms: f64,
}

const INDEX_TYPES: &[&str] = &[
    "doctree",
    "class",
    "package",
    "method_pub",
    "method_prot",
    "event",
    "property_pub",
    "method_priv",
    "method_intl",
    "constant",
    "childControl",
];

fn expand_prefix_patterns(patterns: &[String], all_classes: &[String]) -> HashSet<String> {
    let mut out = HashSet::new();
    for pat in patterns {
        if let Some(pos) = pat.find('*') {
            let prefix = &pat[..pos];
            for cls in all_classes {
                if cls.starts_with(prefix) {
                    out.insert(cls.clone());
                }
            }
        } else {
            out.insert(pat.clone());
        }
    }
    out
}

/// Filters classes matching `qxl.apiviewer.CreateClassDb.getRequiredClasses`:
/// start with all classes, remove `exclude` except those explicitly matched by `include`.
pub fn filter_apiviewer_classes(
    all_classes: &[String],
    include: &[String],
    exclude: &[String],
) -> Vec<String> {
    let inc = expand_prefix_patterns(include, all_classes);
    let exc = expand_prefix_patterns(exclude, all_classes);
    let mut out: Vec<String> = all_classes
        .iter()
        .filter(|cls| !exc.contains(*cls) || inc.contains(*cls))
        .cloned()
        .collect();
    out.sort();
    out
}

fn add_to_index(
    index: &mut IndexMap<String, Vec<[usize; 2]>>,
    name: &str,
    type_idx: usize,
    name_idx: usize,
) {
    let entry = index.entry(name.to_string()).or_default();
    if type_idx == 2 && !entry.is_empty() {
        return;
    }
    entry.push([type_idx, name_idx]);
}

pub fn build_apiviewer_index(
    all_meta: &IndexMap<String, Value>,
    selected_classes: &[String],
) -> Value {
    let mut full_names: Vec<String> = Vec::new();
    let mut name_to_idx: IndexMap<String, usize> = IndexMap::new();
    let mut index: IndexMap<String, Vec<[usize; 2]>> = IndexMap::new();
    let mut classes_out: Vec<String> = Vec::new();

    for cls_name in selected_classes {
        let Some(meta) = all_meta.get(cls_name) else {
            continue;
        };
        classes_out.push(cls_name.clone());

        let name_idx = if let Some(&idx) = name_to_idx.get(cls_name) {
            idx
        } else {
            let idx = full_names.len();
            full_names.push(cls_name.clone());
            name_to_idx.insert(cls_name.clone(), idx);
            idx
        };

        let cls_type = meta.get("type").and_then(|v| v.as_str()).unwrap_or("class");
        if matches!(cls_type, "class" | "mixin" | "theme" | "interface") {
            add_to_index(&mut index, cls_name, 1, name_idx);
        }

        let pkg = cls_name
            .rfind('.')
            .map(|p| &cls_name[..p])
            .unwrap_or("");
        add_to_index(&mut index, pkg, 2, name_idx);

        let index_method = |idx: &mut IndexMap<String, Vec<[usize; 2]>>, name: &str, val: &Value| {
            let access = val
                .get("access")
                .and_then(|v| v.as_str())
                .unwrap_or("public");
            let t = match access {
                "protected" => 4,
                "private" => 7,
                _ => 3,
            };
            add_to_index(idx, &format!("#{name}"), t, name_idx);
        };

        if let Some(statics) = meta.get("statics").and_then(|v| v.as_object()) {
            for (k, v) in statics {
                if v.get("type").and_then(|t| t.as_str()) == Some("variable") {
                    add_to_index(&mut index, &format!("#{k}"), 9, name_idx);
                } else {
                    index_method(&mut index, k, v);
                }
            }
        }
        if let Some(members) = meta.get("members").and_then(|v| v.as_object()) {
            for (k, v) in members {
                if v.get("type").and_then(|t| t.as_str()) == Some("function") {
                    index_method(&mut index, k, v);
                }
            }
        }
        if let Some(props) = meta.get("properties").and_then(|v| v.as_object()) {
            for k in props.keys() {
                add_to_index(&mut index, &format!("#{k}"), 6, name_idx);
            }
        }
        if let Some(events) = meta.get("events").and_then(|v| v.as_object()) {
            for k in events.keys() {
                add_to_index(&mut index, &format!("#{k}"), 5, name_idx);
            }
        }
        if let Some(child_controls) = meta
            .get("jsdoc")
            .and_then(|j| j.get("@childControl"))
            .and_then(|v| v.as_array())
        {
            for cc in child_controls {
                let cname = cc
                    .get("controlName")
                    .and_then(|v| v.as_str())
                    .or_else(|| {
                        cc.get("body")
                            .and_then(|v| v.as_str())
                            .and_then(|b| b.split_whitespace().next())
                    });
                if let Some(cn) = cname
                    && !cn.is_empty()
                {
                    add_to_index(&mut index, &format!("#{cn}"), 10, name_idx);
                }
            }
        }
    }

    classes_out.sort();
    json!({
        "apiindex": {
            "fullNames": full_names,
            "index": index,
            "types": INDEX_TYPES,
        },
        "classes": classes_out,
    })
}

pub fn build_apiviewer_data(
    project_dir: &Path,
    output_dir: &Path,
    symbols: &LibrarySymbolTable,
    include: &[String],
    exclude: &[String],
) -> Result<ApiViewerSummary, CompilerError> {
    let start = Instant::now();
    let (all_meta, _) = build_meta_database(project_dir, symbols)?;
    let all_names: Vec<String> = all_meta.keys().cloned().collect();
    let selected = filter_apiviewer_classes(&all_names, include, exclude);

    let apidata_dir = output_dir.join("resource/apidata");
    fs::create_dir_all(&apidata_dir)?;

    for cls in &selected {
        let Some(meta) = all_meta.get(cls) else {
            continue;
        };
        let dest = apidata_dir.join(format!("{}.json", cls.replace('.', "/")));
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(meta).unwrap_or_else(|_| "{}".to_string());
        fs::write(dest, text)?;
    }

    let mut package_html_count = 0usize;
    for lib in symbols.libraries() {
        let src_root = lib.root_dir.join(&lib.source_path);
        if !src_root.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&src_root)
            .follow_links(true)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if !entry.file_type().is_file() {
                continue;
            }
            if entry.file_name().to_str() != Some("__init__.js") {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(&src_root) else {
                continue;
            };
            let Some(rel_dir) = rel.parent() else {
                continue;
            };
            let dest_dir = apidata_dir.join(rel_dir);
            if !dest_dir.is_dir() {
                continue;
            }
            if let Ok(content) = fs::read_to_string(entry.path())
                && let Some(desc) = extract_file_description(&content)
            {
                fs::write(dest_dir.join("package.html"), desc)?;
                package_html_count += 1;
            }
        }
    }

    // Ensure every package directory has a package.html so qxl.apiviewer.dao.Package.load()
    // never hits a 404 (which rejects with undefined and crashes reading e.message).
    for entry in WalkDir::new(&apidata_dir)
        .min_depth(1)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if !entry.file_type().is_dir() {
            continue;
        }
        let pkg_html = entry.path().join("package.html");
        if !pkg_html.exists() {
            fs::write(pkg_html, "")?;
            package_html_count += 1;
        }
    }

    let index_json = build_apiviewer_index(&all_meta, &selected);
    fs::write(
        apidata_dir.join("apiviewer.json"),
        serde_json::to_string_pretty(&index_json).unwrap_or_else(|_| "{}".to_string()),
    )?;

    Ok(ApiViewerSummary {
        classes_indexed: selected.len(),
        package_html_count,
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_and_indexes_apiviewer_data() {
        let all = vec![
            "desk.Application".to_string(),
            "qxl.apiviewer.Application".to_string(),
            "qxl.apiviewer.Keep".to_string(),
            "qx.core.Object".to_string(),
        ];
        let filtered = filter_apiviewer_classes(
            &all,
            &["qxl.apiviewer.Keep".to_string()],
            &["qxl.apiviewer.*".to_string()],
        );
        assert_eq!(
            filtered,
            vec!["desk.Application", "qx.core.Object", "qxl.apiviewer.Keep"]
        );

        let mut meta = IndexMap::new();
        meta.insert(
            "desk.Application".to_string(),
            json!({
                "type": "class",
                "statics": {
                    "VER": { "type": "variable" },
                    "boot": { "type": "function", "access": "public" }
                },
                "members": {
                    "main": { "type": "function", "access": "public" },
                    "_init": { "type": "function", "access": "protected" },
                    "__secret": { "type": "function", "access": "private" }
                },
                "properties": { "title": {} },
                "events": { "ready": {} },
                "jsdoc": { "@childControl": [{ "controlName": "pane" }] }
            }),
        );
        let idx = build_apiviewer_index(&meta, &["desk.Application".to_string()]);
        assert_eq!(idx["apiindex"]["index"]["desk.Application"], json!([[1, 0]]));
        assert_eq!(idx["apiindex"]["index"]["desk"], json!([[2, 0]]));
        assert_eq!(idx["apiindex"]["index"]["#VER"], json!([[9, 0]]));
        assert_eq!(idx["apiindex"]["index"]["#main"], json!([[3, 0]]));
        assert_eq!(idx["apiindex"]["index"]["#_init"], json!([[4, 0]]));
        assert_eq!(idx["apiindex"]["index"]["#__secret"], json!([[7, 0]]));
        assert_eq!(idx["apiindex"]["index"]["#title"], json!([[6, 0]]));
        assert_eq!(idx["apiindex"]["index"]["#ready"], json!([[5, 0]]));
        assert_eq!(idx["apiindex"]["index"]["#pane"], json!([[10, 0]]));
    }

    #[test]
    fn writes_package_html_for_init_and_empty_packages() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_apiviewer_test_{nanos}"));
        let lib_root = dir.join("lib");
        let pkg_with_init = lib_root.join("source/class/demo/forms");
        let pkg_without_init = lib_root.join("source/class/demo/empty");
        fs::create_dir_all(&pkg_with_init).unwrap();
        fs::create_dir_all(&pkg_without_init).unwrap();
        fs::create_dir_all(lib_root.join("source/resource")).unwrap();
        fs::create_dir_all(lib_root.join("source/translation")).unwrap();

        fs::write(
            lib_root.join("Manifest.json"),
            r#"{
              "info": { "name": "demo", "version": "1.0.0" },
              "provides": {
                "namespace": "demo",
                "encoding": "utf-8",
                "class": "source/class",
                "resource": "source/resource",
                "translation": "source/translation"
              }
            }"#,
        )
        .unwrap();

        fs::write(
            pkg_with_init.join("__init__.js"),
            "/*\n * Demo forms package.\n */\n",
        )
        .unwrap();
        fs::write(
            pkg_with_init.join("Form.js"),
            "qx.Class.define(\"demo.forms.Form\", { extend: qx.core.Object });\n",
        )
        .unwrap();
        fs::write(
            pkg_without_init.join("Helper.js"),
            "qx.Class.define(\"demo.empty.Helper\", { extend: qx.core.Object });\n",
        )
        .unwrap();

        let symbols = LibrarySymbolTable::from_library_dirs(&[lib_root]).unwrap();

        let out_dir = dir.join("out");
        let _summary = build_apiviewer_data(&dir, &out_dir, &symbols, &[], &[]).unwrap();

        let with_html =
            fs::read_to_string(out_dir.join("resource/apidata/demo/forms/package.html")).unwrap();
        assert!(with_html.contains("Demo forms package."));

        let empty_html =
            fs::read_to_string(out_dir.join("resource/apidata/demo/empty/package.html")).unwrap();
        assert_eq!(empty_html, "");

        let parent_html =
            fs::read_to_string(out_dir.join("resource/apidata/demo/package.html")).unwrap();
        assert_eq!(parent_html, "");

        let _ = fs::remove_dir_all(&dir);
    }
}
