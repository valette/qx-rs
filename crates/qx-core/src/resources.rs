use crate::library::LibrarySymbolTable;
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
    if !pattern.contains('*') {
        return rel_path == pattern;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut rest = rel_path;
    if let Some(&first) = parts.first() {
        if !first.is_empty() {
            let Some(after) = rest.strip_prefix(first) else {
                return false;
            };
            rest = after;
        }
    }
    if parts.len() > 1 {
        let last = parts[parts.len() - 1];
        if !last.is_empty() {
            let Some(before) = rest.strip_suffix(last) else {
                return false;
            };
            rest = before;
        }
        for mid in &parts[1..parts.len() - 1] {
            if mid.is_empty() {
                continue;
            }
            let Some(pos) = rest.find(mid) else {
                return false;
            };
            rest = &rest[pos + mid.len()..];
        }
    }
    true
}

fn is_web_font_path(path: &str) -> bool {
    let lower = path.split('?').next().unwrap_or(path).to_ascii_lowercase();
    lower.ends_with(".woff2")
        || lower.ends_with(".woff")
        || lower.ends_with(".ttf")
        || lower.ends_with(".otf")
        || lower.ends_with(".eot")
        || lower.ends_with(".svg")
}

fn is_remote_url(path: &str) -> bool {
    path.starts_with("http://") || path.starts_with("https://")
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
    local_fonts: bool,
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
        for (k, v) in &lib.fonts {
            all_fonts.insert(k.clone(), v.clone());
        }
    }

    let mut seen_assets = std::collections::HashSet::new();
    for font_name in requested_fonts {
        let Some(font_val) = all_fonts.get(font_name) else {
            continue;
        };
        if let Some(css_arr) = font_val.get("css").and_then(|v| v.as_array()) {
            let mut css_items: Vec<&str> = css_arr.iter().filter_map(|v| v.as_str()).collect();
            let has_local = css_items.iter().any(|s| !is_remote_url(s));
            let has_remote = css_items.iter().any(|s| is_remote_url(s));
            if local_fonts && has_local {
                css_items.retain(|s| !is_remote_url(s));
            } else if !local_fonts && has_remote {
                css_items.retain(|s| is_remote_url(s));
            }
            for s in css_items {
                if !is_remote_url(s) && seen_assets.insert(s.to_string()) {
                    local_assets.push(s.to_string());
                }
            }
        }
        let family = font_val
            .get("family")
            .cloned()
            .unwrap_or_else(|| json!([font_name]));
        let font_faces = match font_val.get("fontFaces").and_then(|v| v.as_array()) {
            Some(arr) => {
                let faces: Vec<Value> = arr
                    .iter()
                    .map(|face| {
                        let mut face_obj = face.as_object().cloned().unwrap_or_default();
                        let raw_paths: Vec<String> = face_obj
                            .get("paths")
                            .and_then(|p| p.as_array())
                            .map(|ps| {
                                ps.iter()
                                    .filter_map(|p| p.as_str())
                                    .filter(|s| is_web_font_path(s))
                                    .map(String::from)
                                    .collect()
                            })
                            .unwrap_or_default();

                        let has_local = raw_paths.iter().any(|s| !is_remote_url(s));
                        let has_remote = raw_paths.iter().any(|s| is_remote_url(s));
                        let filtered_paths: Vec<String> = if local_fonts && has_local {
                            raw_paths.into_iter().filter(|s| !is_remote_url(s)).collect()
                        } else if !local_fonts && has_remote {
                            raw_paths.into_iter().filter(|s| is_remote_url(s)).collect()
                        } else {
                            raw_paths
                        };

                        for s in &filtered_paths {
                            if !is_remote_url(s) && seen_assets.insert(s.clone()) {
                                local_assets.push(s.clone());
                            }
                        }
                        face_obj.insert("paths".to_string(), json!(filtered_paths));
                        Value::Object(face_obj)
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
        let key_json = serde_json::to_string(font_name).unwrap_or_else(|_| "\"\"".to_string());
        out.push_str(&format!(
            "qx.$$fontBootstrap[{key_json}]={};\n",
            serde_json::to_string_pretty(&entry).unwrap_or_else(|_| "{}".to_string())
        ));
    }

    (out, local_assets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn matches_mid_string_and_multi_wildcard_asset_patterns() {
        assert!(asset_matches_pattern("qx/icon/Tango/*/apps/*", "qx/icon/Tango/16/apps/mail.png"));
        assert!(asset_matches_pattern("qx/icon/Tango/*/apps/*.png", "qx/icon/Tango/32/apps/mail.png"));
        assert!(!asset_matches_pattern("qx/icon/Tango/*/apps/*.png", "qx/icon/Tango/32/apps/mail.svg"));
        assert!(asset_matches_pattern("*.css", "desk/css/xterm.css"));
        assert!(asset_matches_pattern("exact/path.png", "exact/path.png"));
        assert!(!asset_matches_pattern("exact/path.png", "exact/path.png.bak"));
    }

    #[test]
    fn builds_font_bootstrap_with_woff2_metadata_and_local_fonts_preference() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_rs_fonts_{nanos}"));
        fs::create_dir_all(dir.join("source/class/demo")).unwrap();
        fs::write(
            dir.join("Manifest.json"),
            r#"{
              "info": { "name": "demo", "version": "1.0.0" },
              "provides": {
                "namespace": "demo",
                "class": "source/class",
                "fonts": {
                  "Inter's": {
                    "family": ["Inter"],
                    "fontFaces": [{
                      "fontWeight": 700,
                      "fontStyle": "normal",
                      "paths": [
                        "demo/fonts/inter.woff2",
                        "demo/fonts/inter.ttf",
                        "https://cdn.example.com/inter.woff2"
                      ]
                    }]
                  }
                }
              }
            }"#,
        )
        .unwrap();

        let symbols = LibrarySymbolTable::from_library_dirs(&[dir.clone()]).unwrap();
        let libs = vec!["demo".to_string()];
        let req = vec!["Inter's".to_string()];

        let (local_code, local_assets) = build_font_bootstrap(&symbols, &libs, &req, true);
        assert!(local_code.contains(r#"qx.$$fontBootstrap["Inter's"]="#), "got: {local_code}");
        assert!(local_code.contains("\"fontWeight\": 700"), "got: {local_code}");
        assert!(local_code.contains("demo/fonts/inter.woff2"), "got: {local_code}");
        assert!(local_code.contains("demo/fonts/inter.ttf"), "got: {local_code}");
        assert!(!local_code.contains("https://cdn.example.com"), "got: {local_code}");
        assert_eq!(
            local_assets,
            vec!["demo/fonts/inter.woff2".to_string(), "demo/fonts/inter.ttf".to_string()]
        );

        let (cdn_code, cdn_assets) = build_font_bootstrap(&symbols, &libs, &req, false);
        assert!(cdn_code.contains("https://cdn.example.com/inter.woff2"), "got: {cdn_code}");
        assert!(!cdn_code.contains("demo/fonts/inter.woff2"), "got: {cdn_code}");
        assert!(cdn_assets.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
