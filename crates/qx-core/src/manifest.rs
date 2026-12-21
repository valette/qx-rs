use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("failed to read manifest at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse manifest at {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: json5::Error,
    },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Manifest {
    pub info: ManifestInfo,
    pub provides: ManifestProvides,
    #[serde(default)]
    pub requires: Option<IndexMap<String, String>>,
    #[serde(rename = "externalResources", default)]
    pub external_resources: Option<ExternalResources>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ManifestInfo {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ManifestProvides {
    pub namespace: String,
    #[serde(rename = "class")]
    pub class: String,
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub translation: Option<String>,
    #[serde(default)]
    pub transpiled: Option<String>,
    #[serde(rename = "environmentChecks", default)]
    pub environment_checks: Option<IndexMap<String, String>>,
    #[serde(default)]
    pub fonts: Option<IndexMap<String, serde_json::Value>>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ExternalResources {
    #[serde(default)]
    pub script: Option<Vec<String>>,
    #[serde(default)]
    pub css: Option<Vec<String>>,
}

impl Manifest {
    pub fn load_from_dir(dir: &Path) -> Result<Self, ManifestError> {
        let path = dir.join("Manifest.json");
        Self::load_from_file(&path)
    }

    pub fn load_from_file(path: &Path) -> Result<Self, ManifestError> {
        let content = fs::read_to_string(path).map_err(|source| ManifestError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        json5::from_str(&content).map_err(|source| ManifestError::Parse {
            path: path.to_path_buf(),
            source,
        })
    }
}
