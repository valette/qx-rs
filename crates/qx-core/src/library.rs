use crate::manifest::{Manifest, ManifestError};
use indexmap::IndexMap;
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LibraryError {
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("failed to read directory {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SymbolType {
    Class,
    Resource,
    Package,
    Environment,
    Member,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolLookup {
    pub symbol_type: SymbolType,
    pub name: String,
    pub class_name: Option<String>,
    pub library_namespace: String,
}

#[derive(Debug, Clone)]
pub struct EnvironmentCheck {
    pub match_string: String,
    pub starts_with: bool,
    pub class_name: String,
}

#[derive(Debug, Clone)]
pub struct Library {
    pub namespace: String,
    pub name: String,
    pub version: String,
    pub summary: String,
    pub description: String,
    pub root_dir: PathBuf,
    pub source_path: String,
    pub resource_path: String,
    pub translation_path: String,
    pub transpiled_path: String,
    pub known_symbols: HashMap<String, SymbolType>,
    pub source_file_extensions: HashMap<String, String>,
    pub environment_checks: IndexMap<String, EnvironmentCheck>,
    pub add_script: Vec<String>,
    pub add_css: Vec<String>,
    pub fonts: IndexMap<String, serde_json::Value>,
    pub classes: Vec<String>,
}

/// Splits a filename matching `/(.*)(\.\w+)$/` like Qooxdoo's `Library.js`.
fn split_stem_and_ext(filename: &str) -> Option<(&str, &str)> {
    let dot = filename.rfind('.')?;
    let ext = &filename[dot + 1..];
    if ext.is_empty() || !ext.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    Some((&filename[..dot], &filename[dot..]))
}

impl Library {
    pub fn load_manifest(root_dir: &Path) -> Result<Self, LibraryError> {
        let root_dir = fs::canonicalize(root_dir).unwrap_or_else(|_| root_dir.to_path_buf());
        let manifest = Manifest::load_from_dir(&root_dir)?;

        let source_path = manifest.provides.class;
        let resource_path = manifest
            .provides
            .resource
            .unwrap_or_else(|| "source/resource".to_string());
        let translation_path = manifest
            .provides
            .translation
            .unwrap_or_else(|| "source/translation".to_string());
        let transpiled_path = manifest.provides.transpiled.unwrap_or_else(|| {
            match source_path.rfind('/') {
                Some(pos) => format!("{}/transpiled", &source_path[..pos]),
                None => "transpiled".to_string(),
            }
        });

        let mut environment_checks = IndexMap::new();
        if let Some(checks) = manifest.provides.environment_checks {
            for (key, class_name) in checks {
                if let Some(pos) = key.find('*') {
                    environment_checks.insert(
                        key.clone(),
                        EnvironmentCheck {
                            match_string: key[..pos].to_string(),
                            starts_with: true,
                            class_name,
                        },
                    );
                } else {
                    environment_checks.insert(
                        key.clone(),
                        EnvironmentCheck {
                            match_string: key,
                            starts_with: false,
                            class_name,
                        },
                    );
                }
            }
        }

        let (add_script, add_css) = match manifest.external_resources {
            Some(ext) => (
                ext.script.unwrap_or_default(),
                ext.css.unwrap_or_default(),
            ),
            None => (Vec::new(), Vec::new()),
        };

        Ok(Self {
            namespace: manifest.provides.namespace,
            name: manifest.info.name,
            version: manifest.info.version,
            summary: manifest.info.summary.unwrap_or_default(),
            description: manifest.info.description.unwrap_or_default(),
            root_dir,
            source_path,
            resource_path,
            translation_path,
            transpiled_path,
            known_symbols: HashMap::new(),
            source_file_extensions: HashMap::new(),
            environment_checks,
            add_script,
            add_css,
            fonts: manifest.provides.fonts.unwrap_or_default(),
            classes: Vec::new(),
        })
    }

    pub fn scan_for_classes(&mut self) -> Result<Vec<String>, LibraryError> {
        self.known_symbols.clear();
        self.source_file_extensions.clear();
        self.classes.clear();

        let source_root = self.root_dir.join(&self.source_path);
        if !source_root.is_dir() {
            return Ok(Vec::new());
        }

        self.scan_dir(&source_root, "")?;
        self.classes.sort();
        Ok(self.classes.clone())
    }

    fn scan_dir(&mut self, folder: &Path, package_name: &str) -> Result<(), LibraryError> {
        let entries = fs::read_dir(folder).map_err(|source| LibraryError::Io {
            path: folder.to_path_buf(),
            source,
        })?;

        for entry in entries {
            let entry = entry.map_err(|source| LibraryError::Io {
                path: folder.to_path_buf(),
                source,
            })?;
            let filename_os = entry.file_name();
            let filename = filename_os.to_string_lossy();
            if filename.starts_with('.') {
                continue;
            }

            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            let is_dir = if file_type.is_symlink() {
                fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false)
            } else {
                file_type.is_dir()
            };

            if is_dir {
                let next_pkg = if package_name.is_empty() {
                    filename.to_string()
                } else {
                    format!("{package_name}.{filename}")
                };
                self.scan_dir(&path, &next_pkg)?;
                continue;
            }

            let Some((stem, ext)) = split_stem_and_ext(&filename) else {
                continue;
            };

            let class_name = if package_name.is_empty() {
                stem.to_string()
            } else {
                format!("{package_name}.{stem}")
            };

            if class_name.contains("__init__") {
                continue;
            }

            if ext == ".js" || ext == ".ts" {
                self.known_symbols
                    .insert(class_name.clone(), SymbolType::Class);
                self.source_file_extensions
                    .insert(class_name.clone(), ext.to_string());
                self.classes.push(class_name);
            } else {
                self.known_symbols
                    .insert(filename.to_string(), SymbolType::Resource);
            }

            if !package_name.is_empty() && !self.known_symbols.contains_key(package_name) {
                self.known_symbols
                    .insert(package_name.to_string(), SymbolType::Package);
                let mut prefix = package_name;
                while let Some(pos) = prefix.rfind('.') {
                    prefix = &prefix[..pos];
                    self.known_symbols
                        .insert(prefix.to_string(), SymbolType::Package);
                }
            }
        }

        Ok(())
    }

    pub fn get_symbol_type(&self, name: &str) -> Option<SymbolLookup> {
        if name.is_empty() {
            return None;
        }

        if let Some(&symbol_type) = self.known_symbols.get(name) {
            return Some(SymbolLookup {
                symbol_type,
                name: name.to_string(),
                class_name: if symbol_type == SymbolType::Class {
                    Some(name.to_string())
                } else {
                    None
                },
                library_namespace: self.namespace.clone(),
            });
        }

        if let Some(check) = self.environment_checks.get(name) {
            let matches = if check.starts_with {
                name.starts_with(&check.match_string)
            } else {
                name == check.match_string
            };
            if matches {
                return Some(SymbolLookup {
                    symbol_type: SymbolType::Environment,
                    name: name.to_string(),
                    class_name: Some(check.class_name.clone()),
                    library_namespace: self.namespace.clone(),
                });
            }
        }

        for check in self.environment_checks.values() {
            if check.starts_with && name.starts_with(&check.match_string) {
                return Some(SymbolLookup {
                    symbol_type: SymbolType::Environment,
                    name: name.to_string(),
                    class_name: Some(check.class_name.clone()),
                    library_namespace: self.namespace.clone(),
                });
            }
        }

        let mut prefix = name;
        while let Some(pos) = prefix.rfind('.') {
            prefix = &prefix[..pos];
            if let Some(&symbol_type) = self.known_symbols.get(prefix) {
                if symbol_type == SymbolType::Class {
                    return Some(SymbolLookup {
                        symbol_type: SymbolType::Member,
                        name: name.to_string(),
                        class_name: Some(prefix.to_string()),
                        library_namespace: self.namespace.clone(),
                    });
                }
                return None;
            }
        }

        None
    }

    pub fn is_class(&self, class_name: &str) -> bool {
        self.known_symbols.get(class_name) == Some(&SymbolType::Class)
    }

    pub fn get_class_source_path(&self, class_name: &str) -> Option<PathBuf> {
        let ext = self.source_file_extensions.get(class_name)?;
        let rel = format!("{}{}", class_name.replace('.', std::path::MAIN_SEPARATOR_STR), ext);
        Some(self.root_dir.join(&self.source_path).join(rel))
    }
}

#[derive(Debug, Clone)]
pub struct LibrarySymbolTable {
    libraries: Vec<Library>,
    ns_index: HashMap<String, usize>,
    class_index: HashMap<String, usize>,
    symbol_index: HashMap<String, (SymbolType, usize)>,
    exact_env_checks: HashMap<String, (String, usize)>,
    prefix_env_checks: Vec<(String, String, usize)>,
}

impl LibrarySymbolTable {
    pub fn from_library_dirs(dirs: &[PathBuf]) -> Result<Self, LibraryError> {
        let libraries = dirs
            .par_iter()
            .map(|dir| {
                let mut lib = Library::load_manifest(dir)?;
                lib.scan_for_classes()?;
                Ok(lib)
            })
            .collect::<Result<Vec<_>, LibraryError>>()?;

        let mut ns_index = HashMap::with_capacity(libraries.len());
        let mut class_index = HashMap::new();
        let mut symbol_index = HashMap::new();
        let mut exact_env_checks = HashMap::new();
        let mut prefix_env_checks = Vec::new();

        for (idx, lib) in libraries.iter().enumerate() {
            ns_index.entry(lib.namespace.clone()).or_insert(idx);
            for cls in &lib.classes {
                class_index.entry(cls.clone()).or_insert(idx);
            }
            for (sym, &sym_type) in &lib.known_symbols {
                symbol_index.entry(sym.clone()).or_insert((sym_type, idx));
            }
            for check in lib.environment_checks.values() {
                if check.starts_with {
                    prefix_env_checks.push((
                        check.match_string.clone(),
                        check.class_name.clone(),
                        idx,
                    ));
                } else {
                    exact_env_checks
                        .entry(check.match_string.clone())
                        .or_insert_with(|| (check.class_name.clone(), idx));
                }
            }
        }

        Ok(Self {
            libraries,
            ns_index,
            class_index,
            symbol_index,
            exact_env_checks,
            prefix_env_checks,
        })
    }

    pub fn libraries(&self) -> &[Library] {
        &self.libraries
    }

    pub fn find_library(&self, namespace: &str) -> Option<&Library> {
        self.ns_index.get(namespace).map(|&idx| &self.libraries[idx])
    }

    pub fn get_library_from_classname(&self, class_name: &str) -> Option<&Library> {
        self.class_index
            .get(class_name)
            .map(|&idx| &self.libraries[idx])
    }

    pub fn get_symbol_type(&self, name: &str) -> Option<SymbolLookup> {
        if name.is_empty() {
            return None;
        }

        if let Some(&(symbol_type, idx)) = self.symbol_index.get(name) {
            return Some(SymbolLookup {
                symbol_type,
                name: name.to_string(),
                class_name: if symbol_type == SymbolType::Class {
                    Some(name.to_string())
                } else {
                    None
                },
                library_namespace: self.libraries[idx].namespace.clone(),
            });
        }

        if let Some((class_name, idx)) = self.exact_env_checks.get(name) {
            return Some(SymbolLookup {
                symbol_type: SymbolType::Environment,
                name: name.to_string(),
                class_name: Some(class_name.clone()),
                library_namespace: self.libraries[*idx].namespace.clone(),
            });
        }

        for (prefix, class_name, idx) in &self.prefix_env_checks {
            if name.starts_with(prefix) {
                return Some(SymbolLookup {
                    symbol_type: SymbolType::Environment,
                    name: name.to_string(),
                    class_name: Some(class_name.clone()),
                    library_namespace: self.libraries[*idx].namespace.clone(),
                });
            }
        }

        let mut prefix = name;
        while let Some(pos) = prefix.rfind('.') {
            prefix = &prefix[..pos];
            if let Some(&(symbol_type, idx)) = self.symbol_index.get(prefix) {
                if symbol_type == SymbolType::Class {
                    return Some(SymbolLookup {
                        symbol_type: SymbolType::Member,
                        name: name.to_string(),
                        class_name: Some(prefix.to_string()),
                        library_namespace: self.libraries[idx].namespace.clone(),
                    });
                }
                return None;
            }
        }

        None
    }

    pub fn all_classes(&self) -> Vec<&str> {
        let mut classes = Vec::new();
        for lib in &self.libraries {
            for class_name in &lib.classes {
                classes.push(class_name.as_str());
            }
        }
        classes
    }
}
