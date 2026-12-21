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

/// Discovers all library directories for a Qooxdoo project:
/// 1. `project_dir` itself (if `Manifest.json` exists)
/// 2. Every `path` entry from `qx-lock.json` (resolved relative to `project_dir`)
/// 3. `project_dir/node_modules/@qooxdoo/framework` (if `Manifest.json` exists)
///
/// Deduplicates by canonical path while preserving discovery order.
pub fn discover_project_libraries(project_dir: &Path) -> Result<Vec<PathBuf>, ConfigError> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();

    let push_if_manifest = |candidate: PathBuf, dirs: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>| {
        if candidate.join("Manifest.json").is_file() {
            let key = fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
            if seen.insert(key.clone()) {
                dirs.push(key);
            }
        }
    };

    push_if_manifest(project_dir.to_path_buf(), &mut dirs, &mut seen);

    let lock_path = project_dir.join("qx-lock.json");
    if lock_path.is_file() {
        let lock = QxLock::load_from_file(&lock_path)?;
        for lib in lock.libraries {
            push_if_manifest(project_dir.join(&lib.path), &mut dirs, &mut seen);
        }
    }

    let framework_dir = project_dir.join("node_modules/@qooxdoo/framework");
    push_if_manifest(framework_dir, &mut dirs, &mut seen);

    Ok(dirs)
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
    pub applications: Vec<ApplicationConfig>,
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
    pub group: Option<Vec<String>>,
    #[serde(rename = "type", default)]
    pub app_type: Option<String>,
    #[serde(rename = "bootPath", default)]
    pub boot_path: Option<String>,
    #[serde(default)]
    pub default: Option<bool>,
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
