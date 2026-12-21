use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("failed to read database at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse database at {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Database {
    #[serde(default)]
    pub libraries: IndexMap<String, String>,
    #[serde(rename = "environmentHash", default)]
    pub environment_hash: Option<String>,
    #[serde(rename = "compilerVersion", default)]
    pub compiler_version: Option<String>,
    #[serde(rename = "classInfo", default)]
    pub class_info: IndexMap<String, DbClassInfo>,
    #[serde(rename = "manglePrefixes", default)]
    pub mangle_prefixes: Option<ManglePrefixes>,
    #[serde(rename = "modulesInfo", default)]
    pub modules_info: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct DbClassInfo {
    #[serde(default)]
    pub mtime: Option<String>,
    #[serde(rename = "libraryName", default)]
    pub library_name: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(rename = "dependsOn", default)]
    pub depends_on: Option<IndexMap<String, DependencyInfo>>,
    #[serde(default)]
    pub extends: Option<String>,
    #[serde(default)]
    pub include: Option<Vec<String>>,
    #[serde(default)]
    pub implement: Option<Vec<String>>,
    #[serde(default)]
    pub environment: Option<EnvironmentInfo>,
    #[serde(rename = "hasDefer", default)]
    pub has_defer: Option<bool>,
    #[serde(default)]
    pub assets: Option<Vec<String>>,
    #[serde(default)]
    pub fonts: Option<Vec<String>>,
    #[serde(default)]
    pub aliases: Option<IndexMap<String, String>>,
    #[serde(rename = "themeMeta", default)]
    pub theme_meta: Option<IndexMap<String, String>>,
    #[serde(default)]
    pub externals: Option<Vec<String>>,
    #[serde(default)]
    pub translations: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    pub markers: Option<Vec<Marker>>,
    #[serde(default)]
    pub unresolved: Option<Vec<serde_json::Value>>,
    #[serde(rename = "fatalCompileError", default)]
    pub fatal_compile_error: Option<bool>,
    #[serde(rename = "commonjsModules", default)]
    pub commonjs_modules: Option<IndexMap<String, Vec<String>>>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct DependencyInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignore: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub construct: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defer: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct EnvironmentInfo {
    #[serde(default)]
    pub provided: Vec<String>,
    #[serde(default)]
    pub required: IndexMap<String, EnvironmentRequired>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct EnvironmentRequired {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defer: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub construct: Option<bool>,
    #[serde(rename = "className", default, skip_serializing_if = "Option::is_none")]
    pub class_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Marker {
    #[serde(rename = "msgId")]
    pub msg_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pos: Option<MarkerPos>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MarkerPos {
    pub start: LineCol,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<LineCol>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LineCol {
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ManglePrefixes {
    #[serde(rename = "nextPrefix")]
    pub next_prefix: u32,
    #[serde(rename = "classPrefixes", default)]
    pub class_prefixes: IndexMap<String, String>,
}

impl Database {
    pub fn load(path: &Path) -> Result<Self, DbError> {
        let content = fs::read_to_string(path).map_err(|source| DbError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        serde_json::from_str(&content).map_err(|source| DbError::Parse {
            path: path.to_path_buf(),
            source,
        })
    }
}
