use std::path::{Path, PathBuf};

/// Maps UTF-8 byte offsets in source text to 1-based line and 0-based byte column.
pub struct LineIndex {
    line_starts: Vec<u32>,
}

impl LineIndex {
    pub fn new(source: &str) -> Self {
        let mut line_starts = vec![0u32];
        for (idx, b) in source.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push((idx + 1) as u32);
            }
        }
        Self { line_starts }
    }

    /// Returns `(line_1_based, col_0_based)`.
    pub fn line_col(&self, offset: u32) -> (u32, u32) {
        let line_idx = match self.line_starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let col = offset.saturating_sub(self.line_starts[line_idx]);
        ((line_idx + 1) as u32, col)
    }
}

/// Strips optional leading whitespace and a single `*` from a JSDoc comment line.
pub fn strip_leading_star(line: &str) -> &str {
    let trimmed = line.trim_start_matches([' ', '\t']);
    trimmed.strip_prefix('*').unwrap_or(line)
}

/// Strips one layer of matching outer `(...)` parentheses around trimmed text.
pub fn strip_outer_parens(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(inner) = trimmed.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        inner.trim()
    } else {
        trimmed
    }
}

/// Matches a glob pattern containing zero or more `*` wildcards against `candidate`.
pub fn glob_match(pattern: &str, candidate: &str) -> bool {
    if !pattern.contains('*') {
        return candidate == pattern;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut rest = candidate;
    if let Some(&first) = parts.first()
        && !first.is_empty()
    {
        let Some(after) = rest.strip_prefix(first) else {
            return false;
        };
        rest = after;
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

/// Searches `project_dir` and ancestor `node_modules` (supporting npm workspaces/hoisting)
/// for a file at `rel`, checking both direct `node_modules/<rel>` and
/// `node_modules/@qooxdoo/framework/node_modules/<rel>`.
pub fn find_node_module_file(project_dir: &Path, rel: &str) -> Option<PathBuf> {
    for ancestor in project_dir.ancestors() {
        let direct = ancestor.join("node_modules").join(rel);
        if direct.is_file() {
            return Some(direct);
        }
        let nested = ancestor
            .join("node_modules/@qooxdoo/framework/node_modules")
            .join(rel);
        if nested.is_file() {
            return Some(nested);
        }
    }
    None
}

/// Searches `project_dir` and ancestor `node_modules` for a directory at `rel`.
pub fn find_node_module_dir(project_dir: &Path, rel: &str) -> Option<PathBuf> {
    for ancestor in project_dir.ancestors() {
        let direct = ancestor.join("node_modules").join(rel);
        if direct.is_dir() {
            return Some(direct);
        }
        let nested = ancestor
            .join("node_modules/@qooxdoo/framework/node_modules")
            .join(rel);
        if nested.is_dir() {
            return Some(nested);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn finds_hoisted_node_module_file_in_ancestor_workspace() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("qx_rs_ws_{nanos}"));
        let pkg_dir = root.join("packages/my-app");
        let hoisted = root.join("node_modules/core-js-bundle");
        fs::create_dir_all(&pkg_dir).unwrap();
        fs::create_dir_all(&hoisted).unwrap();
        let target = hoisted.join("minified.js");
        fs::write(&target, "// polyfill").unwrap();

        assert_eq!(
            find_node_module_file(&pkg_dir, "core-js-bundle/minified.js"),
            Some(target)
        );
        let _ = fs::remove_dir_all(&root);
    }
}
