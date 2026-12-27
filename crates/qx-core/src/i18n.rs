use crate::db::DbClassInfo;
use crate::library::LibrarySymbolTable;
use indexmap::IndexMap;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct PoEntry {
    pub msgctxt: Option<String>,
    pub msgid: String,
    pub msgid_plural: Option<String>,
    pub msgstr: String,
    pub msgstr_plural: Vec<String>,
    pub comments: Vec<String>,
    pub references: Vec<String>,
}

fn po_entry_key(msgctxt: Option<&str>, msgid: &str) -> String {
    match msgctxt {
        Some(ctx) => format!("{ctx}\u{0004}{msgid}"),
        None => msgid.to_string(),
    }
}

struct ParsedPo {
    entries: IndexMap<String, PoEntry>,
    obsolete: Vec<String>,
}

fn parse_po_document(path: &Path) -> ParsedPo {
    let mut map = IndexMap::new();
    let mut obsolete = Vec::new();
    let Ok(content) = fs::read_to_string(path) else {
        return ParsedPo {
            entries: map,
            obsolete,
        };
    };

    let mut cur = PoEntry::default();
    let mut field: Option<String> = None;
    let mut has_msgid = false;

    let flush = |cur: &mut PoEntry, has_msgid: &mut bool, map: &mut IndexMap<String, PoEntry>| {
        if *has_msgid {
            let entry = std::mem::take(cur);
            let key = po_entry_key(entry.msgctxt.as_deref(), &entry.msgid);
            map.insert(key, entry);
            *has_msgid = false;
        } else {
            *cur = PoEntry::default();
        }
    };

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            flush(&mut cur, &mut has_msgid, &mut map);
            field = None;
            continue;
        }
        if line.starts_with("#~") {
            flush(&mut cur, &mut has_msgid, &mut map);
            field = None;
            obsolete.push(line.to_string());
            continue;
        }
        if let Some(r) = line.strip_prefix("#:") {
            cur.references.push(r.trim().to_string());
            continue;
        }
        if line.starts_with('#') {
            cur.comments.push(line.to_string());
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgctxt ") {
            if field.as_deref().is_some_and(|f| f.starts_with("msgstr")) {
                flush(&mut cur, &mut has_msgid, &mut map);
            }
            cur.msgctxt = Some(unescape_po_str(rest));
            field = Some("msgctxt".to_string());
        } else if let Some(rest) = line.strip_prefix("msgid_plural ") {
            let val = unescape_po_str(rest);
            cur.msgid_plural = Some(val);
            field = Some("msgid_plural".to_string());
        } else if let Some(rest) = line.strip_prefix("msgid ") {
            if field.as_deref().is_some_and(|f| f.starts_with("msgstr")) {
                flush(&mut cur, &mut has_msgid, &mut map);
            }
            has_msgid = true;
            cur.msgid.push_str(&unescape_po_str(rest));
            field = Some("msgid".to_string());
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            cur.msgstr.push_str(&unescape_po_str(rest));
            field = Some("msgstr".to_string());
        } else if let Some(rest) = line.strip_prefix("msgstr[")
            && let Some((idx_str, val_str)) = rest.split_once("] ")
            && let Ok(idx) = idx_str.parse::<usize>()
        {
            while cur.msgstr_plural.len() <= idx {
                cur.msgstr_plural.push(String::new());
            }
            cur.msgstr_plural[idx].push_str(&unescape_po_str(val_str));
            if idx == 0 && cur.msgstr.is_empty() {
                cur.msgstr = cur.msgstr_plural[0].clone();
            }
            field = Some(format!("msgstr[{idx}]"));
        } else if line.starts_with('"') && line.ends_with('"') {
            let val = unescape_po_str(line);
            match field.as_deref() {
                Some("msgctxt") => {
                    cur.msgctxt.get_or_insert_with(String::new).push_str(&val);
                }
                Some("msgid") => cur.msgid.push_str(&val),
                Some("msgid_plural") => {
                    cur.msgid_plural.get_or_insert_with(String::new).push_str(&val);
                }
                Some("msgstr") => cur.msgstr.push_str(&val),
                Some(f) if f.starts_with("msgstr[") => {
                    if let Some(idx_s) = f.strip_prefix("msgstr[").and_then(|s| s.strip_suffix(']'))
                        && let Ok(idx) = idx_s.parse::<usize>()
                    {
                        while cur.msgstr_plural.len() <= idx {
                            cur.msgstr_plural.push(String::new());
                        }
                        cur.msgstr_plural[idx].push_str(&val);
                        if idx == 0 {
                            cur.msgstr.push_str(&val);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    flush(&mut cur, &mut has_msgid, &mut map);
    ParsedPo {
        entries: map,
        obsolete,
    }
}

/// Parses a GNU gettext `.po` file preserving all entries (including empty/untranslated ones).
pub fn parse_po_entries(path: &Path) -> IndexMap<String, PoEntry> {
    parse_po_document(path).entries
}

/// Parses a GNU gettext `.po` file into `(msgid -> msgstr)` entries (non-empty only).
pub fn parse_po_file(path: &Path) -> IndexMap<String, String> {
    parse_po_entries(path)
        .into_iter()
        .filter_map(|(k, v)| {
            let s = if !v.msgstr.is_empty() {
                v.msgstr
            } else {
                v.msgstr_plural.into_iter().next().unwrap_or_default()
            };
            if !s.is_empty() {
                Some((k, s))
            } else {
                None
            }
        })
        .collect()
}

fn escape_po_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn write_po_entries(
    path: &Path,
    entries: &IndexMap<String, PoEntry>,
    obsolete: &[String],
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut out = String::new();
    for (i, entry) in entries.values().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        for c in &entry.comments {
            out.push_str(c);
            out.push('\n');
        }
        for r in &entry.references {
            out.push_str("#: ");
            out.push_str(r);
            out.push('\n');
        }
        if let Some(ctx) = &entry.msgctxt {
            out.push_str(&format!("msgctxt \"{}\"\n", escape_po_str(ctx)));
        }
        out.push_str(&format!("msgid \"{}\"\n", escape_po_str(&entry.msgid)));
        if let Some(pl) = &entry.msgid_plural {
            out.push_str(&format!("msgid_plural \"{}\"\n", escape_po_str(pl)));
            let p0 = entry.msgstr_plural.first().map(String::as_str).unwrap_or("");
            let p1 = entry.msgstr_plural.get(1).map(String::as_str).unwrap_or("");
            out.push_str(&format!("msgstr[0] \"{}\"\n", escape_po_str(p0)));
            out.push_str(&format!("msgstr[1] \"{}\"\n", escape_po_str(p1)));
            for (idx, val) in entry.msgstr_plural.iter().enumerate().skip(2) {
                out.push_str(&format!("msgstr[{idx}] \"{}\"\n", escape_po_str(val)));
            }
        } else {
            out.push_str(&format!("msgstr \"{}\"\n", escape_po_str(&entry.msgstr)));
        }
    }
    if !obsolete.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        for line in obsolete {
            out.push_str(line);
            out.push('\n');
        }
    }
    fs::write(path, out)
}

fn unescape_po_str(quoted: &str) -> String {
    let trimmed = quoted.trim();
    let inner = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn load_translations(
    symbols: &LibrarySymbolTable,
    required_libraries: &[String],
    locales: &[String],
) -> IndexMap<String, IndexMap<String, String>> {
    let mut all = IndexMap::new();
    for locale in locales {
        let mut merged = IndexMap::new();
        for lib_ns in required_libraries {
            if let Some(lib) = symbols.find_library(lib_ns) {
                let po_path = lib
                    .root_dir
                    .join(&lib.translation_path)
                    .join(format!("{locale}.po"));
                if po_path.is_file() {
                    for (k, v) in parse_po_file(&po_path) {
                        merged.insert(k, v);
                    }
                }
            }
        }
        if !merged.is_empty() {
            all.insert(locale.clone(), merged);
        }
    }
    all
}

/// Loads only translation strings actually referenced by classes in `load_order`
/// (plus the empty `""` PO header), matching `Target.js:_writeRequiredTranslations`.
pub fn load_required_translations(
    symbols: &LibrarySymbolTable,
    required_libraries: &[String],
    app_lib_ns: &str,
    locales: &[String],
    class_info: &IndexMap<String, DbClassInfo>,
    load_order: &[String],
) -> IndexMap<String, IndexMap<String, String>> {
    let mut all = IndexMap::new();
    for locale in locales {
        let mut per_lib: IndexMap<String, IndexMap<String, String>> = IndexMap::new();
        let mut merged = IndexMap::new();
        for lib_ns in required_libraries {
            if let Some(lib) = symbols.find_library(lib_ns) {
                let po_path = lib
                    .root_dir
                    .join(&lib.translation_path)
                    .join(format!("{locale}.po"));
                if po_path.is_file() {
                    let parsed = parse_po_file(&po_path);
                    if let Some(hdr) = parsed.get("") {
                        if lib_ns == app_lib_ns {
                            merged.insert(String::new(), hdr.clone());
                        } else {
                            merged.entry(String::new()).or_insert_with(|| hdr.clone());
                        }
                    }
                    per_lib.insert(lib_ns.clone(), parsed);
                }
            }
        }

        for cls in load_order {
            let Some(info) = class_info.get(cls) else {
                continue;
            };
            let Some(trans_list) = &info.translations else {
                continue;
            };
            for t in trans_list {
                let Some(msgid) = t.get("msgid").and_then(|v| v.as_str()) else {
                    continue;
                };
                if let Some(val) = per_lib.get(app_lib_ns).and_then(|m| m.get(msgid)) {
                    merged.insert(msgid.to_string(), val.clone());
                } else if let Some(lib_ns) = info.library_name.as_deref()
                    && lib_ns != app_lib_ns
                    && let Some(val) = per_lib.get(lib_ns).and_then(|m| m.get(msgid))
                {
                    merged.insert(msgid.to_string(), val.clone());
                }
            }
        }

        if !merged.is_empty() {
            all.insert(locale.clone(), merged);
        }
    }
    all
}

/// Updates `.po` files in `app_lib_ns` (and optionally libraries per `library_po_policy`:
/// `"ignore"` | `"untranslated"` | `"all"`) with missing `msgid`s discovered in `load_order`.
pub fn update_po_files(
    symbols: &LibrarySymbolTable,
    app_lib_ns: &str,
    required_libraries: &[String],
    locales: &[String],
    class_info: &IndexMap<String, DbClassInfo>,
    load_order: &[String],
    library_po_policy: &str,
) -> std::io::Result<usize> {
    let mut updated_count = 0usize;
    let Some(app_lib) = symbols.find_library(app_lib_ns) else {
        return Ok(0);
    };

    for locale in locales {
        let mut lib_maps: IndexMap<String, IndexMap<String, PoEntry>> = IndexMap::new();
        for lib_ns in required_libraries {
            if let Some(lib) = symbols.find_library(lib_ns) {
                let po_path = lib
                    .root_dir
                    .join(&lib.translation_path)
                    .join(format!("{locale}.po"));
                lib_maps.insert(lib_ns.clone(), parse_po_entries(&po_path));
            }
        }

        let app_po_path = app_lib
            .root_dir
            .join(&app_lib.translation_path)
            .join(format!("{locale}.po"));
        let app_doc = parse_po_document(&app_po_path);
        let mut app_entries = app_doc.entries;
        let app_obsolete = app_doc.obsolete;
        lib_maps.shift_remove(app_lib_ns);
        let mut changed = false;

        if !app_entries.contains_key("") {
            app_entries.insert(
                String::new(),
                PoEntry {
                    msgid: String::new(),
                    msgstr: "Project-Id-Version: 1.0\nMIME-Version: 1.0\nContent-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: 8bit\n".to_string(),
                    ..Default::default()
                },
            );
            changed = true;
        }

        let mut seen_refs: HashSet<(String, String)> = HashSet::new();
        for cls in load_order {
            let Some(info) = class_info.get(cls) else {
                continue;
            };
            let lib_ns = info.library_name.as_deref().unwrap_or(app_lib_ns);
            let is_app = lib_ns == app_lib_ns;
            if !is_app && library_po_policy == "ignore" {
                continue;
            }
            let Some(trans_list) = &info.translations else {
                continue;
            };
            for t in trans_list {
                let Some(msgid) = t.get("msgid").and_then(|v| v.as_str()) else {
                    continue;
                };
                if !is_app
                    && library_po_policy == "untranslated"
                    && lib_maps
                        .get(lib_ns)
                        .and_then(|m| m.get(msgid))
                        .is_some_and(|e| !e.msgstr.is_empty())
                {
                    continue;
                }
                let line_no = t.get("lineNo").and_then(|v| v.as_u64()).unwrap_or(0);
                let ref_str = if line_no > 0 {
                    format!("{}.js:{line_no}", cls.replace('.', "/"))
                } else {
                    format!("{}.js", cls.replace('.', "/"))
                };
                if let Some(existing) = app_entries.get_mut(msgid) {
                    if !existing.references.contains(&ref_str)
                        && seen_refs.insert((msgid.to_string(), ref_str.clone()))
                    {
                        existing.references.push(ref_str);
                        changed = true;
                    }
                    continue;
                }
                let mut comments = Vec::new();
                if let Some(c) = t.get("comment").and_then(|v| v.as_str())
                    && !c.is_empty()
                {
                    comments.push(format!("#. {c}"));
                }
                let msgid_plural = t
                    .get("msgid_plural")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let msgstr_plural = if msgid_plural.is_some() {
                    vec![String::new(), String::new()]
                } else {
                    Vec::new()
                };
                app_entries.insert(
                    msgid.to_string(),
                    PoEntry {
                        msgctxt: None,
                        msgid: msgid.to_string(),
                        msgid_plural,
                        msgstr: String::new(),
                        msgstr_plural,
                        comments,
                        references: vec![ref_str],
                    },
                );
                changed = true;
                updated_count += 1;
            }
        }

        if changed {
            write_po_entries(&app_po_path, &app_entries, &app_obsolete)?;
        }
    }

    Ok(updated_count)
}

fn find_cldr_xml(project_dir: &Path, locale: &str) -> Option<PathBuf> {
    let wanted = format!("{}.xml", locale.to_lowercase());
    let dirs = [
        project_dir.join("node_modules/cldr/3rdparty/cldr/common/main"),
        project_dir.join("node_modules/@qooxdoo/framework/node_modules/cldr/3rdparty/cldr/common/main"),
    ];
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        if let Ok(entries) = fs::read_dir(&dir) {
            for e in entries.flatten() {
                if e.file_name().to_string_lossy().to_lowercase() == wanted {
                    return Some(e.path());
                }
            }
        }
    }
    None
}

/// Extracts core Qooxdoo CLDR locale fields directly from CLDR XML via `quick-xml`.
pub fn load_cldr_locale(project_dir: &Path, locale: &str) -> Value {
    let xml_locale = if locale == "C" { "en" } else { locale };
    let Some(xml_path) = find_cldr_xml(project_dir, xml_locale) else {
        return json!({});
    };
    let Ok(xml) = fs::read_to_string(&xml_path) else {
        return json!({});
    };

    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(true);

    let mut out = serde_json::Map::new();
    let mut path_stack: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    let mut in_gregorian = false;
    let mut buf = Vec::new();

    let mut day_width = String::new();
    let mut month_width = String::new();
    let mut dp_width = String::new();
    let mut date_fmt_type = String::new();
    let mut time_fmt_type = String::new();
    let mut current_date_item_id = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                let mut attr_type = None;
                let mut attr_id = None;
                for attr in e.attributes().flatten() {
                    let k = attr.key.as_ref();
                    let v = String::from_utf8_lossy(&attr.value).to_string();
                    if k == b"type" {
                        attr_type = Some(v);
                    } else if k == b"id" {
                        attr_id = Some(v);
                    }
                }
                if name == "calendar" && attr_type.as_deref() == Some("gregorian") {
                    in_gregorian = true;
                }
                if in_gregorian {
                    if name == "dayWidth" {
                        day_width = attr_type.clone().unwrap_or_default();
                    } else if name == "monthWidth" {
                        month_width = attr_type.clone().unwrap_or_default();
                    } else if name == "dayPeriodWidth" {
                        dp_width = attr_type.clone().unwrap_or_default();
                    } else if name == "dateFormatLength" {
                        date_fmt_type = attr_type.clone().unwrap_or_default();
                    } else if name == "timeFormatLength" {
                        time_fmt_type = attr_type.clone().unwrap_or_default();
                    } else if name == "dateFormatItem" {
                        current_date_item_id = attr_id.clone().unwrap_or_default();
                    }
                }
                path_stack.push((name, attr_type, attr_id));
            }
            Ok(Event::Text(ref e)) => {
                let text = e.unescape().map(|s| s.to_string()).unwrap_or_default();
                if text.is_empty() {
                    buf.clear();
                    continue;
                }
                if let Some((tag, attr_type, _)) = path_stack.last() {
                    match tag.as_str() {
                        "quotationStart" => {
                            out.insert("quotationStart".to_string(), json!(text));
                        }
                        "quotationEnd" => {
                            out.insert("quotationEnd".to_string(), json!(text));
                        }
                        "alternateQuotationStart" => {
                            out.insert("alternateQuotationStart".to_string(), json!(text));
                        }
                        "alternateQuotationEnd" => {
                            out.insert("alternateQuotationEnd".to_string(), json!(text));
                        }
                        "decimal" => {
                            out.entry("cldr_number_decimal_separator".to_string())
                                .or_insert_with(|| json!(text));
                        }
                        "group" => {
                            out.entry("cldr_number_group_separator".to_string())
                                .or_insert_with(|| json!(text));
                        }
                        "dayPeriod" if in_gregorian && dp_width == "wide" => {
                            if attr_type.as_deref() == Some("am") {
                                out.entry("cldr_am".to_string()).or_insert_with(|| json!(text));
                            } else if attr_type.as_deref() == Some("pm") {
                                out.entry("cldr_pm".to_string()).or_insert_with(|| json!(text));
                            }
                        }
                        "day" if in_gregorian && !day_width.is_empty() => {
                            if let Some(d) = attr_type {
                                let key = format!("cldr_day_format_{day_width}_{d}");
                                out.entry(key).or_insert_with(|| json!(text));
                            }
                        }
                        "month" if in_gregorian && !month_width.is_empty() => {
                            if let Some(m) = attr_type {
                                let key = format!("cldr_month_format_{month_width}_{m}");
                                out.entry(key).or_insert_with(|| json!(text));
                            }
                        }
                        "pattern" if in_gregorian => {
                            let has_parent = |p: &str| path_stack.iter().any(|(n, _, _)| n == p);
                            if has_parent("dateFormatLength") && !date_fmt_type.is_empty() {
                                out.entry(format!("cldr_date_format_{date_fmt_type}"))
                                    .or_insert_with(|| json!(text));
                            } else if has_parent("timeFormatLength") && !time_fmt_type.is_empty() {
                                out.entry(format!("cldr_time_format_{time_fmt_type}"))
                                    .or_insert_with(|| json!(text));
                            }
                        }
                        "dateFormatItem" if in_gregorian && !current_date_item_id.is_empty() => {
                            out.entry(format!("cldr_date_time_format_{current_date_item_id}"))
                                .or_insert_with(|| json!(text));
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if name == "calendar" && in_gregorian {
                    in_gregorian = false;
                } else if name == "dayWidth" {
                    day_width.clear();
                } else if name == "monthWidth" {
                    month_width.clear();
                } else if name == "dayPeriodWidth" {
                    dp_width.clear();
                } else if name == "dateFormatLength" {
                    date_fmt_type.clear();
                } else if name == "timeFormatLength" {
                    time_fmt_type.clear();
                } else if name == "dateFormatItem" {
                    current_date_item_id.clear();
                }
                path_stack.pop();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Library;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_project(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_i18n_{tag}_{nanos}"));
        fs::create_dir_all(dir.join("source/class/demo")).unwrap();
        fs::create_dir_all(dir.join("source/translation")).unwrap();
        fs::write(
            dir.join("Manifest.json"),
            r#"{"info":{"name":"demo","version":"1.0.0"},"provides":{"namespace":"demo","class":"source/class","translation":"source/translation"}}"#,
        )
        .unwrap();
        fs::create_dir_all(dir.join("lib/source/class/ext")).unwrap();
        fs::create_dir_all(dir.join("lib/source/translation")).unwrap();
        fs::write(
            dir.join("lib/Manifest.json"),
            r#"{"info":{"name":"ext","version":"1.0.0"},"provides":{"namespace":"ext","class":"source/class","translation":"source/translation"}}"#,
        )
        .unwrap();
        dir
    }

    #[test]
    fn required_translations_and_po_update_policies() {
        let dir = make_temp_project("po");
        let app_po = dir.join("source/translation/fr.po");
        fs::write(
            &app_po,
            "msgid \"\"\nmsgstr \"Content-Type: text/plain; charset=utf-8\\n\"\n\nmsgid \"Hello\"\nmsgstr \"Bonjour\"\n\nmsgid \"Unused\"\nmsgstr \"Inutilise\"\n",
        )
        .unwrap();
        let lib_po = dir.join("lib/source/translation/fr.po");
        fs::write(
            &lib_po,
            "msgid \"LibDone\"\nmsgstr \"Fait\"\n\nmsgid \"LibTodo\"\nmsgstr \"\"\n",
        )
        .unwrap();

        let _ = Library::load_manifest(&dir).unwrap();
        let symbols = LibrarySymbolTable::from_library_dirs(&[dir.clone(), dir.join("lib")]).unwrap();

        let mut class_info = IndexMap::new();
        class_info.insert(
            "demo.App".to_string(),
            DbClassInfo {
                library_name: Some("demo".to_string()),
                translations: Some(vec![
                    json!({ "msgid": "Hello", "lineNo": 10 }),
                    json!({ "msgid": "NewKey", "lineNo": 12 }),
                ]),
                ..Default::default()
            },
        );
        class_info.insert(
            "ext.Widget".to_string(),
            DbClassInfo {
                library_name: Some("ext".to_string()),
                translations: Some(vec![
                    json!({ "msgid": "LibDone", "lineNo": 5 }),
                    json!({ "msgid": "LibTodo", "lineNo": 8 }),
                ]),
                ..Default::default()
            },
        );

        let req_libs = vec!["demo".to_string(), "ext".to_string()];
        let load_order = vec!["demo.App".to_string(), "ext.Widget".to_string()];
        let locales = vec!["fr".to_string()];

        let req = load_required_translations(&symbols, &req_libs, "demo", &locales, &class_info, &load_order);
        let fr = req.get("fr").unwrap();
        assert_eq!(fr.get("Hello").map(String::as_str), Some("Bonjour"));
        assert_eq!(fr.get("LibDone").map(String::as_str), Some("Fait"));
        assert!(!fr.contains_key("Unused"));
        assert!(fr.contains_key(""));

        let added = update_po_files(&symbols, "demo", &req_libs, &locales, &class_info, &load_order, "ignore").unwrap();
        assert_eq!(added, 1);
        let parsed = parse_po_entries(&app_po);
        assert_eq!(parsed.get("Hello").unwrap().msgstr, "Bonjour");
        assert!(parsed.contains_key("NewKey"));
        assert!(!parsed.contains_key("LibTodo"));
        assert!(!parsed.contains_key("LibDone"));

        let added2 = update_po_files(&symbols, "demo", &req_libs, &locales, &class_info, &load_order, "untranslated").unwrap();
        assert_eq!(added2, 1);
        let parsed2 = parse_po_entries(&app_po);
        assert!(parsed2.contains_key("LibTodo"));
        assert!(!parsed2.contains_key("LibDone"));

        let added3 = update_po_files(&symbols, "demo", &req_libs, &locales, &class_info, &load_order, "all").unwrap();
        assert_eq!(added3, 1);
        let parsed3 = parse_po_entries(&app_po);
        assert!(parsed3.contains_key("LibDone"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserves_msgctxt_obsolete_entries_and_app_po_header_precedence() {
        let dir = make_temp_project("ctx");
        let app_po = dir.join("source/translation/fr.po");
        fs::write(
            &app_po,
            "msgid \"\"\nmsgstr \"Plural-Forms: nplurals=2; plural=(n > 1);\\n\"\n\nmsgctxt \"menu\"\nmsgid \"Open\"\nmsgstr \"Ouvrir\"\n\nmsgctxt \"state\"\nmsgid \"Open\"\nmsgstr \"Ouvert\"\n\n#~ msgid \"Legacy\"\n#~ msgstr \"Ancien\"\n",
        )
        .unwrap();
        let lib_po = dir.join("lib/source/translation/fr.po");
        fs::write(
            &lib_po,
            "msgid \"\"\nmsgstr \"Plural-Forms: nplurals=2; plural=(n != 1);\\n\"\n",
        )
        .unwrap();

        let entries = parse_po_entries(&app_po);
        assert_eq!(entries.get("menu\u{0004}Open").unwrap().msgstr, "Ouvrir");
        assert_eq!(entries.get("state\u{0004}Open").unwrap().msgstr, "Ouvert");
        assert!(
            entries.values().all(|e| e.comments.iter().all(|c| !c.starts_with("#~"))),
            "obsolete entries must not attach to active entry comments"
        );

        let symbols = LibrarySymbolTable::from_library_dirs(&[dir.clone(), dir.join("lib")]).unwrap();
        let mut class_info = IndexMap::new();
        class_info.insert(
            "demo.App".to_string(),
            DbClassInfo {
                library_name: Some("demo".to_string()),
                translations: Some(vec![json!({ "msgid": "Fresh", "lineNo": 3 })]),
                ..Default::default()
            },
        );
        let req_libs = vec!["demo".to_string(), "ext".to_string()];
        let load_order = vec!["demo.App".to_string()];
        let locales = vec!["fr".to_string()];

        let req = load_required_translations(&symbols, &req_libs, "demo", &locales, &class_info, &load_order);
        assert!(
            req["fr"][""].contains("n > 1"),
            "app PO header must take precedence over dependency library header: {}",
            req["fr"][""]
        );

        update_po_files(&symbols, "demo", &req_libs, &locales, &class_info, &load_order, "ignore").unwrap();
        let written = fs::read_to_string(&app_po).unwrap();
        assert!(written.contains("msgctxt \"menu\""), "lost msgctxt: {written}");
        assert!(written.contains("msgctxt \"state\""), "lost msgctxt: {written}");
        assert!(written.contains("#~ msgid \"Legacy\""), "lost obsolete entry: {written}");

        let _ = fs::remove_dir_all(&dir);
    }
}
