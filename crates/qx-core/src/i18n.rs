use crate::library::LibrarySymbolTable;
use indexmap::IndexMap;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// Parses a GNU gettext `.po` file into `(msgid -> msgstr)` entries.
pub fn parse_po_file(path: &Path) -> IndexMap<String, String> {
    let mut map = IndexMap::new();
    let Ok(content) = fs::read_to_string(path) else {
        return map;
    };

    let mut msgid = String::new();
    let mut msgstr = String::new();
    let mut current: Option<&str> = None;

    let flush = |msgid: &mut String, msgstr: &mut String, map: &mut IndexMap<String, String>| {
        if !msgstr.is_empty() {
            map.insert(std::mem::take(msgid), std::mem::take(msgstr));
        } else {
            msgid.clear();
            msgstr.clear();
        }
    };

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            flush(&mut msgid, &mut msgstr, &mut map);
            current = None;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgid ") {
            if current == Some("msgstr") {
                flush(&mut msgid, &mut msgstr, &mut map);
            }
            current = Some("msgid");
            msgid.push_str(&unescape_po_str(rest));
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            current = Some("msgstr");
            msgstr.push_str(&unescape_po_str(rest));
        } else if let Some(rest) = line.strip_prefix("msgstr[0] ") {
            current = Some("msgstr");
            msgstr.push_str(&unescape_po_str(rest));
        } else if line.starts_with('"') && line.ends_with('"') {
            let val = unescape_po_str(line);
            match current {
                Some("msgid") => msgid.push_str(&val),
                Some("msgstr") => msgstr.push_str(&val),
                _ => {}
            }
        }
    }
    flush(&mut msgid, &mut msgstr, &mut map);
    map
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
