pub mod apiviewer;
pub mod bundle;
pub mod class_file;
pub mod compiler;
pub mod config;
pub mod db;
pub mod dep_graph;
pub mod diagnostics;
pub mod i18n;
pub mod jsdoc;
pub mod library;
pub mod manifest;
pub mod meta;
pub mod minify;
pub mod resources;
pub mod util;

#[cfg(test)]
mod tests {
    use super::config::discover_project_libraries;
    use super::db::Database;
    use super::library::{Library, LibrarySymbolTable, SymbolType};
    use std::fs;
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn library_scan_edge_cases() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_rs_test_{nanos}"));
        fs::create_dir_all(dir.join("source/class/demo/sub")).unwrap();
        fs::create_dir_all(dir.join("source/class/demo/.hidden")).unwrap();

        fs::write(
            dir.join("Manifest.json"),
            r#"{
                // JSON5 comment allowed in Qooxdoo manifests
                "info": { "name": "demo", "version": "1.2.3", },
                "provides": {
                    "namespace": "demo",
                    "class": "source/class",
                    "environmentChecks": {
                        "demo.exact": "demo.EnvExact",
                        "demo.prefix.*": "demo.EnvPrefix",
                    },
                },
            }"#,
        )
        .unwrap();

        fs::write(dir.join("source/class/demo/App.js"), "").unwrap();
        fs::write(dir.join("source/class/demo/sub/Helper.ts"), "").unwrap();
        fs::write(dir.join("source/class/demo/sub/__init__.js"), "").unwrap();
        fs::write(dir.join("source/class/demo/.hidden/Skip.js"), "").unwrap();
        fs::write(dir.join("source/class/demo/.DotFile.js"), "").unwrap();
        fs::write(dir.join("source/class/demo/notes.txt"), "").unwrap();
        fs::write(dir.join("source/class/demo/NOEXT"), "").unwrap();

        let mut lib = Library::load_manifest(&dir).expect("load manifest");
        let classes = lib.scan_for_classes().expect("scan classes");
        assert_eq!(classes, vec!["demo.App", "demo.sub.Helper"]);

        assert_eq!(
            lib.get_symbol_type("demo.App").unwrap().symbol_type,
            SymbolType::Class
        );
        assert_eq!(
            lib.get_symbol_type("demo.sub.Helper").unwrap().symbol_type,
            SymbolType::Class
        );
        assert!(lib.get_symbol_type("demo.sub.__init__").is_none());
        assert!(lib.get_symbol_type("demo..hidden.Skip").is_none());
        assert!(lib.get_symbol_type("demo.DotFile").is_none());
        assert_eq!(
            lib.get_symbol_type("notes.txt").unwrap().symbol_type,
            SymbolType::Resource
        );
        assert_eq!(
            lib.get_symbol_type("demo.sub").unwrap().symbol_type,
            SymbolType::Package
        );
        assert_eq!(
            lib.get_symbol_type("demo").unwrap().symbol_type,
            SymbolType::Package
        );

        let exact = lib.get_symbol_type("demo.exact").unwrap();
        assert_eq!(exact.symbol_type, SymbolType::Environment);
        assert_eq!(exact.class_name.as_deref(), Some("demo.EnvExact"));

        let prefixed = lib.get_symbol_type("demo.prefix.foo").unwrap();
        assert_eq!(prefixed.symbol_type, SymbolType::Environment);
        assert_eq!(prefixed.class_name.as_deref(), Some("demo.EnvPrefix"));

        let member = lib.get_symbol_type("demo.App.prototype.main").unwrap();
        assert_eq!(member.symbol_type, SymbolType::Member);
        assert_eq!(member.class_name.as_deref(), Some("demo.App"));

        assert!(lib.get_symbol_type("demo.sub.missing").is_none());
        assert_eq!(
            lib.get_class_source_path("demo.sub.Helper"),
            Some(lib.root_dir.join("source/class/demo/sub/Helper.ts"))
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_db_parity() {
        let Ok(project_str) = std::env::var("QX_RS_PARITY_PROJECT") else {
            return;
        };
        let project_dir = Path::new(&project_str);
        let db_path = project_dir.join("compiled/source/db.json");
        if !db_path.is_file() {
            return;
        }

        let lib_dirs = discover_project_libraries(project_dir).expect("discover libraries");
        let table = LibrarySymbolTable::from_library_dirs(&lib_dirs).expect("scan libraries");
        let db = Database::load(&db_path).expect("load db.json");

        assert_eq!(
            table.libraries().len(),
            db.libraries.len(),
            "library count mismatch"
        );
        for (ns, version) in &db.libraries {
            let lib = table
                .find_library(ns)
                .unwrap_or_else(|| panic!("missing library {ns}"));
            assert_eq!(&lib.version, version, "version mismatch for {ns}");
        }

        for (class_name, info) in &db.class_info {
            let lookup = table
                .get_symbol_type(class_name)
                .unwrap_or_else(|| panic!("unresolved class {class_name}"));
            assert_eq!(
                lookup.symbol_type,
                SymbolType::Class,
                "expected Class for {class_name}"
            );
            assert_eq!(
                lookup.class_name.as_deref(),
                Some(class_name.as_str()),
                "unexpected class_name for {class_name}"
            );
            if let Some(expected_lib) = info.library_name.as_deref() {
                assert_eq!(
                    lookup.library_namespace, expected_lib,
                    "library mismatch for {class_name}"
                );
            }
        }

        let member = table
            .get_symbol_type("qx.core.Object.prototype")
            .expect("member lookup");
        assert_eq!(member.symbol_type, SymbolType::Member);
        assert_eq!(member.class_name.as_deref(), Some("qx.core.Object"));

        let pkg = table.get_symbol_type("desk.MPR").expect("package lookup");
        assert_eq!(pkg.symbol_type, SymbolType::Package);

        let env = table
            .get_symbol_type("engine.name")
            .expect("environment lookup");
        assert_eq!(env.symbol_type, SymbolType::Environment);
        assert_eq!(env.class_name.as_deref(), Some("qx.bom.client.Engine"));
    }
}
