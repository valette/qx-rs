use crate::library::LibrarySymbolTable;
use crate::manifest::Manifest;
use indexmap::IndexMap;
use rayon::prelude::*;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub struct AssetEntry {
    pub rel_path: String,
    pub library_ns: String,
    pub src_path: PathBuf,
    pub ext: String,
    pub width: Option<usize>,
    pub height: Option<usize>,
}

fn asset_matches_pattern(pattern: &str, rel_path: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('*') {
        rel_path.starts_with(prefix)
    } else {
        rel_path == pattern
    }
}

fn is_image_ext(ext: &str) -> bool {
    matches!(ext, "png" | "gif" | "jpg" | "jpeg" | "svg")
}

/// Scans required libraries' `source/resource/`, matches against `asset_uris`,
/// reads image dimensions in parallel via `imagesize`, syncs files to `output_dir/resource/`,
/// and returns the Qooxdoo `resources` map for `package-0.js`.
pub fn sync_and_collect_resources(
    symbols: &LibrarySymbolTable,
    required_libraries: &[String],
    asset_uris: &[String],
    output_dir: &Path,
) -> (IndexMap<String, Value>, usize) {
    let mut candidates: Vec<(String, String, PathBuf)> = Vec::new();
    let res_root_out = output_dir.join("resource");

    for lib_ns in required_libraries {
        let Some(lib) = symbols.find_library(lib_ns) else {
            continue;
        };
        let res_root = lib.root_dir.join(&lib.resource_path);
        if !res_root.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&res_root)
            .follow_links(true)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let Ok(rel) = path.strip_prefix(&res_root) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if rel_str.split('/').any(|seg| seg.starts_with('.')) {
                continue;
            }
            if asset_uris.iter().any(|pat| asset_matches_pattern(pat, &rel_str)) {
                candidates.push((rel_str, lib_ns.clone(), path.to_path_buf()));
            }
        }
    }

    // Deduplicate by rel_path (first library wins, matching Qooxdoo order)
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|(rel, _, _)| seen.insert(rel.clone()));
    candidates.sort_by(|a, b| a.0.cmp(&b.0));

    let processed: Vec<AssetEntry> = candidates
        .par_iter()
        .map(|(rel_path, lib_ns, src_path)| {
            let ext = src_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_lowercase();

            let (width, height) = if is_image_ext(&ext) {
                match imagesize::size(src_path) {
                    Ok(sz) => (Some(sz.width), Some(sz.height)),
                    Err(_) => (None, None),
                }
            } else {
                (None, None)
            };

            let dest_path = res_root_out.join(rel_path);
            let needs_copy = match (fs::metadata(src_path), fs::metadata(&dest_path)) {
                (Ok(sm), Ok(dm)) => {
                    sm.len() != dm.len()
                        || sm
                            .modified()
                            .ok()
                            .zip(dm.modified().ok())
                            .is_some_and(|(st, dt)| st > dt)
                }
                _ => true,
            };
            if needs_copy {
                if let Some(parent) = dest_path.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::copy(src_path, &dest_path);
            }

            AssetEntry {
                rel_path: rel_path.clone(),
                library_ns: lib_ns.clone(),
                src_path: src_path.clone(),
                ext,
                width,
                height,
            }
        })
        .collect();

    let count = processed.len();
    let mut map = IndexMap::new();
    for asset in processed {
        let w = asset.width.map(|v| json!(v)).unwrap_or(Value::Null);
        let h = asset.height.map(|v| json!(v)).unwrap_or(Value::Null);
        map.insert(
            asset.rel_path,
            json!([w, h, asset.ext, asset.library_ns]),
        );
    }

    (map, count)
}

/// Builds `qx.$$fontBootstrap` PreBootCode for manifest fonts referenced by the app,
/// and returns local font/CSS resource paths that must be included in `qx.$$resources`
/// and synced to `output_dir/resource/`.
pub fn build_font_bootstrap(
    symbols: &LibrarySymbolTable,
    required_libraries: &[String],
    requested_fonts: &[String],
) -> (String, Vec<String>) {
    let mut out = String::from("qx.$$fontBootstrap={};\n\n");
    let mut local_assets = Vec::new();
    if requested_fonts.is_empty() {
        return (out, local_assets);
    }

    let mut all_fonts: IndexMap<String, Value> = IndexMap::new();
    for lib_ns in required_libraries {
        let Some(lib) = symbols.find_library(lib_ns) else {
            continue;
        };
        if let Ok(manifest) = Manifest::load_from_dir(&lib.root_dir)
            && let Some(fonts) = manifest.provides.fonts
        {
            for (k, v) in fonts {
                all_fonts.insert(k, v);
            }
        }
    }

    let mut seen_assets = std::collections::HashSet::new();
    for font_name in requested_fonts {
        let Some(font_val) = all_fonts.get(font_name) else {
            continue;
        };
        if let Some(css_arr) = font_val.get("css").and_then(|v| v.as_array()) {
            for css_item in css_arr {
                if let Some(s) = css_item.as_str()
                    && !s.starts_with("http://")
                    && !s.starts_with("https://")
                    && seen_assets.insert(s.to_string())
                {
                    local_assets.push(s.to_string());
                }
            }
        }
        let family = font_val.get("family").cloned().unwrap_or_else(|| json!([font_name]));
        let font_faces = match font_val.get("fontFaces").and_then(|v| v.as_array()) {
            Some(arr) => {
                let faces: Vec<Value> = arr
                    .iter()
                    .map(|face| {
                        let paths: Vec<Value> = face
                            .get("paths")
                            .and_then(|p| p.as_array())
                            .map(|ps| {
                                ps.iter()
                                    .filter(|p| {
                                        p.as_str().is_some_and(|s| s.ends_with(".woff"))
                                    })
                                    .inspect(|p| {
                                        if let Some(s) = p.as_str()
                                            && !s.starts_with("http://")
                                            && !s.starts_with("https://")
                                            && seen_assets.insert(s.to_string())
                                        {
                                            local_assets.push(s.to_string());
                                        }
                                    })
                                    .cloned()
                                    .collect()
                            })
                            .unwrap_or_default();
                        json!({ "paths": paths })
                    })
                    .collect();
                Value::Array(faces)
            }
            None => Value::Null,
        };
        let entry = json!({
            "family": family,
            "fontFaces": font_faces
        });
        out.push_str(&format!(
            "qx.$$fontBootstrap['{font_name}']={};\n",
            serde_json::to_string_pretty(&entry).unwrap_or_else(|_| "{}".to_string())
        ));
    }

    (out, local_assets)
}
