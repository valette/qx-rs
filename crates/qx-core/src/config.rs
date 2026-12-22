use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse config at {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: json5::Error,
    },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct QxLock {
    #[serde(default)]
    pub libraries: Vec<QxLockLibrary>,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct QxLockLibrary {
    #[serde(default)]
    pub library_name: Option<String>,
    #[serde(default)]
    pub library_version: Option<String>,
    pub path: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default)]
    pub repo_name: Option<String>,
    #[serde(default)]
    pub repo_tag: Option<String>,
}

impl QxLock {
    pub fn load_from_file(path: &Path) -> Result<Self, ConfigError> {
        let content = fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        json5::from_str(&content).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingLibrary {
    pub name: Option<String>,
    pub path: String,
    pub uri: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DiscoveredLibraries {
    pub dirs: Vec<PathBuf>,
    pub missing: Vec<MissingLibrary>,
}

/// Discovers all library directories for a Qooxdoo project and reports any
/// `compile.json` or `qx-lock.json` entries whose `Manifest.json` is missing on disk.
/// 1. Every entry from `config_libraries` (`compile.json` `"libraries"`) resolved relative to `project_dir`
/// 2. `project_dir` itself (if `Manifest.json` exists)
/// 3. Every `path` entry from `qx-lock.json` (resolved relative to `project_dir`)
/// 4. `project_dir/node_modules/@qooxdoo/framework` (if `Manifest.json` exists)
///
/// Deduplicates by canonical path while preserving discovery order.
pub fn discover_project_libraries_for_config(
    project_dir: &Path,
    config_libraries: &[String],
) -> Result<DiscoveredLibraries, ConfigError> {
    let mut dirs = Vec::new();
    let mut missing = Vec::new();
    let mut seen = HashSet::new();

    let push_if_manifest =
        |candidate: PathBuf, dirs: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>| -> bool {
            if candidate.join("Manifest.json").is_file() {
                let key = fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
                if seen.insert(key.clone()) {
                    dirs.push(key);
                }
                true
            } else {
                false
            }
        };

    for lib_path in config_libraries {
        if !push_if_manifest(project_dir.join(lib_path), &mut dirs, &mut seen) {
            missing.push(MissingLibrary {
                name: None,
                path: lib_path.clone(),
                uri: None,
            });
        }
    }

    push_if_manifest(project_dir.to_path_buf(), &mut dirs, &mut seen);

    let lock_path = project_dir.join("qx-lock.json");
    if lock_path.is_file() {
        let lock = QxLock::load_from_file(&lock_path)?;
        for lib in lock.libraries {
            if !push_if_manifest(project_dir.join(&lib.path), &mut dirs, &mut seen) {
                missing.push(MissingLibrary {
                    name: lib.library_name,
                    path: lib.path,
                    uri: lib.uri,
                });
            }
        }
    }

    let framework_dir = project_dir.join("node_modules/@qooxdoo/framework");
    push_if_manifest(framework_dir, &mut dirs, &mut seen);

    Ok(DiscoveredLibraries { dirs, missing })
}

/// Discovers all library directories for a Qooxdoo project and reports any
/// `compile.json` or `qx-lock.json` entries whose `Manifest.json` is missing on disk.
/// Reads `project_dir/compile.json` `"libraries"` when present.
pub fn discover_project_libraries_detailed(
    project_dir: &Path,
) -> Result<DiscoveredLibraries, ConfigError> {
    let compile_path = project_dir.join("compile.json");
    if compile_path.is_file() {
        let cfg = CompileJson::load_from_file(&compile_path)?;
        discover_project_libraries_for_config(project_dir, &cfg.libraries)
    } else {
        discover_project_libraries_for_config(project_dir, &[])
    }
}

/// Discovers all library directories for a Qooxdoo project:
/// 1. `project_dir` itself (if `Manifest.json` exists)
/// 2. Every `path` entry from `qx-lock.json` (resolved relative to `project_dir`)
/// 3. `project_dir/node_modules/@qooxdoo/framework` (if `Manifest.json` exists)
///
/// Deduplicates by canonical path while preserving discovery order.
pub fn discover_project_libraries(project_dir: &Path) -> Result<Vec<PathBuf>, ConfigError> {
    discover_project_libraries_detailed(project_dir).map(|d| d.dirs)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CompileJson {
    #[serde(default)]
    pub targets: Vec<TargetConfig>,
    #[serde(rename = "defaultTarget", default)]
    pub default_target: Option<String>,
    #[serde(default)]
    pub locales: Vec<String>,
    #[serde(default)]
    pub ignores: Vec<String>,
    #[serde(default)]
    pub environment: IndexMap<String, Value>,
    #[serde(default)]
    pub libraries: Vec<String>,
    #[serde(default)]
    pub applications: Vec<ApplicationConfig>,
    #[serde(default)]
    pub serve: Option<ServeConfig>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ServeConfig {
    #[serde(rename = "listenPort", default)]
    pub listen_port: Option<u16>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TargetConfig {
    #[serde(rename = "type")]
    pub target_type: String,
    #[serde(rename = "outputPath")]
    pub output_path: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ApplicationConfig {
    pub class: String,
    #[serde(default)]
    pub theme: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub group: Option<Vec<String>>,
    #[serde(rename = "type", default)]
    pub app_type: Option<String>,
    #[serde(rename = "bootPath", default)]
    pub boot_path: Option<String>,
    #[serde(default)]
    pub default: Option<bool>,
    #[serde(rename = "writeIndexHtmlToRoot", default)]
    pub write_index_html_to_root: Option<bool>,
    #[serde(default)]
    pub deploy: Option<bool>,
    #[serde(rename = "outputPath", default)]
    pub output_path: Option<String>,
    #[serde(default)]
    pub environment: IndexMap<String, Value>,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub ignores: Vec<String>,
    #[serde(rename = "localModules", default)]
    pub local_modules: IndexMap<String, String>,
}

impl CompileJson {
    pub fn load_from_dir(project_dir: &Path) -> Result<Self, ConfigError> {
        Self::load_from_file(&project_dir.join("compile.json"))
    }

    pub fn load_from_file(path: &Path) -> Result<Self, ConfigError> {
        let content = fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        json5::from_str(&content).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn reports_missing_qx_lock_libraries() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_rs_cfg_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("Manifest.json"),
            r#"{"info":{"name":"demo","version":"1.0.0"},"provides":{"namespace":"demo","class":"source/class"}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("qx-lock.json"),
            r#"{
                "version": "2",
                "libraries": [
                    {
                        "library_name": "versionlabel",
                        "path": "qx_packages/qooxdoo_qxl_versionlabel_v2_0_2",
                        "uri": "qooxdoo/qxl.versionlabel"
                    }
                ]
            }"#,
        )
        .unwrap();

        let discovered = discover_project_libraries_detailed(&dir).expect("discover");
        assert_eq!(discovered.dirs.len(), 1);
        assert_eq!(
            discovered.missing,
            vec![MissingLibrary {
                name: Some("versionlabel".to_string()),
                path: "qx_packages/qooxdoo_qxl_versionlabel_v2_0_2".to_string(),
                uri: Some("qooxdoo/qxl.versionlabel".to_string()),
            }]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovers_compile_json_libraries() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_rs_cfg_libs_{nanos}"));
        let extra = dir.join("node_modules/extra-lib");
        fs::create_dir_all(&extra).unwrap();
        fs::write(
            dir.join("Manifest.json"),
            r#"{"info":{"name":"app","version":"1.0.0"},"provides":{"namespace":"app","class":"source/class"}}"#,
        )
        .unwrap();
        fs::write(
            extra.join("Manifest.json"),
            r#"{"info":{"name":"extra","version":"1.0.0"},"provides":{"namespace":"extra","class":"source/class"}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("compile.json"),
            r#"{
                "libraries": ["node_modules/extra-lib", ".", "node_modules/missing-lib"],
                "applications": []
            }"#,
        )
        .unwrap();

        let discovered = discover_project_libraries_detailed(&dir).expect("discover");
        let extra_canon = fs::canonicalize(&extra).unwrap();
        let dir_canon = fs::canonicalize(&dir).unwrap();
        assert_eq!(discovered.dirs, vec![extra_canon, dir_canon]);
        assert_eq!(
            discovered.missing,
            vec![MissingLibrary {
                name: None,
                path: "node_modules/missing-lib".to_string(),
                uri: None,
            }]
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
