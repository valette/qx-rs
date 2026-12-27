use crate::compiler::CompilerError;
use crate::library::LibrarySymbolTable;
use indexmap::IndexMap;
use oxc::allocator::Allocator;
use oxc::ast::ast::*;
use oxc::ast::Comment;
use oxc::parser::Parser;
use oxc::span::{SourceType, Span};
use rayon::prelude::*;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct MetaDatabaseSummary {
    pub total_classes: usize,
    pub updated_classes: usize,
    pub elapsed_ms: f64,
}

struct LineIndex {
    line_starts: Vec<usize>,
}

impl LineIndex {
    fn new(src: &str) -> Self {
        let mut line_starts = vec![0];
        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        Self { line_starts }
    }

    /// Returns 1-based line, 0-based column, and byte index.
    fn pos(&self, offset: u32) -> Value {
        let idx = offset as usize;
        let line_idx = match self.line_starts.binary_search(&idx) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let col = idx.saturating_sub(self.line_starts[line_idx]);
        json!({
            "line": line_idx + 1,
            "column": col,
            "index": idx
        })
    }

    fn location(&self, span: Span) -> Value {
        json!({
            "start": self.pos(span.start),
            "end": self.pos(span.end)
        })
    }
}

fn system_time_ms(t: SystemTime) -> u128 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn ms_to_iso(ms: u128) -> String {
    let total_secs = (ms / 1000) as i64;
    let millis = ms % 1000;
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant civil-from-days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn relative_path_posix(from_dir: &Path, to_file: &Path) -> String {
    let from_comps: Vec<_> = from_dir.components().collect();
    let to_comps: Vec<_> = to_file.components().collect();
    let mut common = 0usize;
    while common < from_comps.len()
        && common < to_comps.len()
        && from_comps[common] == to_comps[common]
    {
        common += 1;
    }
    let mut parts: Vec<String> = Vec::new();
    for _ in common..from_comps.len() {
        parts.push("..".to_string());
    }
    for c in &to_comps[common..] {
        parts.push(c.as_os_str().to_string_lossy().to_string());
    }
    parts.join("/")
}

fn strip_leading_star(line: &str) -> &str {
    let trimmed = line.trim_start_matches([' ', '\t']);
    trimmed.strip_prefix('*').unwrap_or(line)
}

fn strip_outer_parens(s: &str) -> &str {
    let t = s.trim();
    if let Some(inner) = t.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        inner.trim()
    } else {
        t
    }
}

fn extract_leading_brace_type(s: &str) -> (Option<String>, &str) {
    let t = s.trim_start();
    if let Some(rest) = t.strip_prefix('{') {
        let mut depth = 1usize;
        for (i, ch) in rest.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        let ty = rest[..i].trim().to_string();
                        return (Some(ty), &rest[i + 1..]);
                    }
                }
                _ => {}
            }
        }
    }
    (None, s)
}

fn parse_jsdoc_comment_json(comment_body: &str) -> Option<Value> {
    if !(comment_body.starts_with('*')
        && (comment_body.starts_with("* ")
            || comment_body.starts_with("*\n")
            || comment_body.starts_with("*\r")
            || comment_body.starts_with("*\t")
            || comment_body.trim() == "*"))
    {
        return None;
    }

    let raw_lines: Vec<Value> = comment_body
        .lines()
        .map(|l| Value::String(l.to_string()))
        .collect();

    let mut sections: Vec<(String, String)> = Vec::new();
    let mut current_name = "@description".to_string();
    let mut current_body = String::new();

    for raw_line in comment_body.lines() {
        let line = strip_leading_star(raw_line).trim_end();
        let trimmed = line.trim_start();

        if let Some(rest) = trimmed.strip_prefix('@') {
            let name_len = rest
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            if name_len > 0 {
                if !current_body.trim().is_empty() || current_name != "@description" {
                    sections.push((current_name, current_body.trim().to_string()));
                }
                current_name = trimmed[..name_len + 1].to_string();
                current_body = rest[name_len..].trim_start().to_string();
                continue;
            }
        }

        if !current_body.is_empty() {
            current_body.push('\n');
        }
        current_body.push_str(line.trim_start());
    }

    if !current_body.trim().is_empty() || current_name != "@description" {
        sections.push((current_name, current_body.trim().to_string()));
    }

    let mut map = Map::new();
    map.insert("raw".to_string(), Value::Array(raw_lines));

    let mut has_description = false;
    for (name, body) in sections {
        let entry = match name.as_str() {
            "@description" => {
                has_description = true;
                let wrapped = if body.is_empty() {
                    String::new()
                } else if body.trim_start().starts_with('<') {
                    body
                } else {
                    format!("<p>{body}</p>")
                };
                json!({ "name": name, "body": wrapped })
            }
            "@param" => {
                let mut tokens = body.splitn(2, char::is_whitespace);
                let param_name = tokens.next().unwrap_or("").trim().to_string();
                let after_name = tokens.next().unwrap_or("").trim_start();
                let (mut ty, desc) = extract_leading_brace_type(after_name);
                let mut optional = false;
                if let Some(ref mut t) = ty
                    && let Some(stripped) = t.strip_suffix('?')
                {
                    optional = true;
                    *t = stripped.trim().to_string();
                }
                let mut obj = Map::new();
                obj.insert("name".to_string(), json!("@param"));
                obj.insert("body".to_string(), json!(body));
                obj.insert("paramName".to_string(), json!(param_name));
                obj.insert("description".to_string(), json!(desc.trim()));
                if let Some(t) = ty {
                    obj.insert("type".to_string(), json!(t));
                }
                if optional {
                    obj.insert("optional".to_string(), json!(true));
                }
                Value::Object(obj)
            }
            "@return" | "@returns" => {
                let (ty, desc) = extract_leading_brace_type(&body);
                let mut obj = Map::new();
                obj.insert("name".to_string(), json!("@return"));
                obj.insert("body".to_string(), json!(body));
                if let Some(t) = ty {
                    obj.insert("type".to_string(), json!(t));
                }
                if !desc.trim().is_empty() {
                    obj.insert("description".to_string(), json!(desc.trim()));
                }
                Value::Object(obj)
            }
            "@childControl" => {
                let mut tokens = body.splitn(2, char::is_whitespace);
                let control_name = tokens.next().unwrap_or("").trim().to_string();
                let after_name = tokens.next().unwrap_or("").trim_start();
                let (ty, desc) = extract_leading_brace_type(after_name);
                let mut obj = Map::new();
                obj.insert("name".to_string(), json!("@childControl"));
                obj.insert("body".to_string(), json!(body));
                obj.insert("controlName".to_string(), json!(control_name));
                if let Some(t) = ty {
                    obj.insert("type".to_string(), json!(t));
                }
                if !desc.trim().is_empty() {
                    obj.insert("description".to_string(), json!(desc.trim()));
                }
                Value::Object(obj)
            }
            "@asset" | "@ignore" | "@require" | "@use" | "@optional" | "@external"
            | "@usefont" => {
                let clean = strip_outer_parens(&body);
                json!({ "name": name, "body": clean })
            }
            _ => json!({ "name": name, "body": body }),
        };

        let key = if name == "@returns" {
            "@return".to_string()
        } else {
            name
        };
        let arr = map.entry(key).or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(v) = arr {
            v.push(entry);
        }
    }

    if !has_description {
        map.insert(
            "@description".to_string(),
            json!([{ "name": "@description", "body": "" }]),
        );
    }

    Some(Value::Object(map))
}

/// Public helper for extracting the `@description` HTML body from a JS file's leading JSDoc
/// (used by `apiviewer.rs` for `__init__.js` -> `package.html`).
pub fn extract_file_description(source: &str) -> Option<String> {
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, SourceType::cjs().with_jsx(true)).parse();
    let mut fallback: Option<String> = None;
    for comment in &ret.program.comments {
        if !comment.is_block() {
            continue;
        }
        let raw = comment.content_span().source_text(source);
        if let Some(val) = parse_jsdoc_comment_json(raw)
            && let Some(desc) = val
                .get("@description")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|e| e.get("body"))
                .and_then(|b| b.as_str())
            && !desc.is_empty()
        {
            return Some(desc.to_string());
        }
        if fallback.is_none() {
            let normalized = format!("*\n{raw}");
            if let Some(val) = parse_jsdoc_comment_json(&normalized)
                && let Some(desc) = val
                    .get("@description")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .and_then(|e| e.get("body"))
                    .and_then(|b| b.as_str())
                && !desc.is_empty()
            {
                fallback = Some(desc.to_string());
            }
        }
    }
    fallback
}

fn find_leading_jsdoc(comments: &[Comment], source: &str, node_start: u32) -> Option<Value> {
    let start_idx = node_start as usize;
    let mut best: Option<&Comment> = None;
    for c in comments {
        if c.span.end > node_start {
            break;
        }
        if c.is_block() {
            best = Some(c);
        }
    }
    let c = best?;
    let between = &source[c.span.end as usize..start_idx];
    if !between.chars().all(|ch| ch.is_whitespace()) {
        return None;
    }
    let body = c.content_span().source_text(source);
    parse_jsdoc_comment_json(body)
}

fn member_expr_to_dotted(expr: &Expression<'_>) -> Option<String> {
    match expr {
        Expression::Identifier(id) => Some(id.name.as_str().to_string()),
        Expression::StaticMemberExpression(m) => {
            let obj = member_expr_to_dotted(&m.object)?;
            Some(format!("{obj}.{}", m.property.name.as_str()))
        }
        _ => None,
    }
}

fn prop_key_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.as_str().to_string()),
        PropertyKey::StringLiteral(s) => s.value.as_str().map(|s| s.to_string()),
        _ => None,
    }
}

fn lit_to_json(expr: &Expression<'_>) -> Option<Value> {
    match expr {
        Expression::StringLiteral(s) => s.value.as_str().map(|v| Value::String(v.to_string())),
        Expression::NumericLiteral(n) => {
            if n.value.fract() == 0.0 && n.value.abs() < 1e15 {
                Some(json!(n.value as i64))
            } else {
                serde_json::Number::from_f64(n.value).map(Value::Number)
            }
        }
        Expression::BooleanLiteral(b) => Some(Value::Bool(b.value)),
        Expression::NullLiteral(_) => Some(Value::Null),
        Expression::UnaryExpression(u) if u.operator == UnaryOperator::UnaryNegation => {
            if let Expression::NumericLiteral(n) = &u.argument {
                let v = -n.value;
                if v.fract() == 0.0 && v.abs() < 1e15 {
                    Some(json!(v as i64))
                } else {
                    serde_json::Number::from_f64(v).map(Value::Number)
                }
            } else {
                None
            }
        }
        Expression::ArrayExpression(arr) => {
            let mut out = Vec::new();
            for el in &arr.elements {
                if let Some(e) = el.as_expression() {
                    if let Some(v) = lit_to_json(e) {
                        out.push(v);
                    } else if let Some(d) = member_expr_to_dotted(e) {
                        out.push(Value::String(d));
                    }
                }
            }
            Some(Value::Array(out))
        }
        _ => member_expr_to_dotted(expr).map(Value::String),
    }
}

fn access_for_name(name: &str) -> &'static str {
    if name.starts_with("__") {
        "private"
    } else if name.starts_with('_') {
        "protected"
    } else {
        "public"
    }
}

fn param_pattern_name(pat: &BindingPattern<'_>) -> Option<String> {
    match pat {
        BindingPattern::BindingIdentifier(id) => Some(id.name.as_str().to_string()),
        BindingPattern::AssignmentPattern(ap) => param_pattern_name(&ap.left),
        _ => None,
    }
}

fn extract_function_meta(
    func: &Function<'_>,
    jsdoc: Option<&Value>,
    location: Value,
    access: Option<&str>,
    include_appears_in: bool,
) -> Value {
    let mut param_types: IndexMap<String, (Option<String>, bool)> = IndexMap::new();
    let mut return_type: Option<String> = None;

    if let Some(doc) = jsdoc {
        if let Some(arr) = doc.get("@param").and_then(|v| v.as_array()) {
            for p in arr {
                if let Some(pname) = p.get("paramName").and_then(|v| v.as_str()) {
                    let ty = p.get("type").and_then(|v| v.as_str()).map(|s| s.to_string());
                    let opt = p.get("optional").and_then(|v| v.as_bool()).unwrap_or(false);
                    param_types.insert(pname.to_string(), (ty, opt));
                }
            }
        }
        if let Some(rt) = doc
            .get("@return")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|r| r.get("type"))
            .and_then(|t| t.as_str())
        {
            return_type = Some(rt.to_string());
        }
    }

    let mut params = Vec::new();
    for p in &func.params.items {
        let name = param_pattern_name(&p.pattern).unwrap_or_else(|| "arg".to_string());
        let mut pobj = Map::new();
        pobj.insert("name".to_string(), json!(name));
        if let Some((ty, opt)) = param_types.get(&name) {
            if let Some(t) = ty {
                pobj.insert("type".to_string(), json!(t));
            }
            if *opt {
                pobj.insert("optional".to_string(), json!(true));
            }
        }
        params.push(Value::Object(pobj));
    }

    let mut obj = Map::new();
    obj.insert("jsdoc".to_string(), jsdoc.cloned().unwrap_or(Value::Null));
    if let Some(acc) = access {
        obj.insert("access".to_string(), json!(acc));
    }
    obj.insert("location".to_string(), location);
    obj.insert("type".to_string(), json!("function"));
    obj.insert("params".to_string(), Value::Array(params));
    if let Some(rt) = return_type {
        obj.insert("returnType".to_string(), json!({ "type": rt }));
    }
    if include_appears_in {
        obj.insert("appearsIn".to_string(), json!([]));
    }
    Value::Object(obj)
}

fn find_qx_define_call<'a>(program: &'a Program<'a>) -> Option<(&'a CallExpression<'a>, &'static str)> {
    for stmt in &program.body {
        if let Some(found) = find_qx_define_in_stmt(stmt) {
            return Some(found);
        }
    }
    None
}

fn find_qx_define_in_stmt<'a>(stmt: &'a Statement<'a>) -> Option<(&'a CallExpression<'a>, &'static str)> {
    match stmt {
        Statement::ExpressionStatement(es) => find_qx_define_in_expr(&es.expression),
        Statement::BlockStatement(b) => {
            for s in &b.body {
                if let Some(f) = find_qx_define_in_stmt(s) {
                    return Some(f);
                }
            }
            None
        }
        _ => None,
    }
}

fn find_qx_define_in_expr<'a>(expr: &'a Expression<'a>) -> Option<(&'a CallExpression<'a>, &'static str)> {
    match expr {
        Expression::CallExpression(call) => {
            if let Some(dotted) = member_expr_to_dotted(&call.callee) {
                let kind = match dotted.as_str() {
                    "qx.Class.define" => Some("class"),
                    "qx.Bootstrap.define" => Some("bootstrap"),
                    "qx.Interface.define" => Some("interface"),
                    "qx.Mixin.define" => Some("mixin"),
                    "qx.Theme.define" => Some("theme"),
                    _ => None,
                };
                if let Some(k) = kind {
                    return Some((call, k));
                }
            }
            if let Expression::FunctionExpression(f) = call.callee.get_inner_expression()
                && let Some(body) = &f.body
            {
                for s in &body.statements {
                    if let Some(found) = find_qx_define_in_stmt(s) {
                        return Some(found);
                    }
                }
            }
            None
        }
        Expression::ParenthesizedExpression(p) => find_qx_define_in_expr(&p.expression),
        Expression::UnaryExpression(u) => find_qx_define_in_expr(&u.argument),
        _ => None,
    }
}

fn extract_class_meta(
    class_name: &str,
    src_path: &Path,
    meta_dir: &Path,
    mtime_ms: u128,
) -> Option<Value> {
    let source = fs::read_to_string(src_path).ok()?;
    let allocator = Allocator::default();
    let source_type = match src_path.extension().and_then(|e| e.to_str()) {
        Some("ts") => SourceType::ts(),
        Some("tsx") => SourceType::tsx(),
        _ => SourceType::cjs().with_jsx(true),
    };
    let ret = Parser::new(&allocator, &source, source_type).parse();
    let comments = &ret.program.comments;
    let lines = LineIndex::new(&source);

    let (call, kind) = find_qx_define_call(&ret.program)?;
    let def_obj = match call.arguments.get(1)?.as_expression()? {
        Expression::ObjectExpression(o) => o,
        _ => return None,
    };

    let class_jsdoc = find_leading_jsdoc(comments, &source, call.span.start);
    let mut meta = Map::new();
    meta.insert("version".to_string(), json!(0.3));
    meta.insert("lastModified".to_string(), json!(mtime_ms as u64));
    meta.insert("lastModifiedIso".to_string(), json!(ms_to_iso(mtime_ms)));
    meta.insert(
        "classFilename".to_string(),
        json!(relative_path_posix(meta_dir, src_path)),
    );
    meta.insert("type".to_string(), json!(kind));
    meta.insert("location".to_string(), lines.location(call.span));
    meta.insert("className".to_string(), json!(class_name));
    if let Some(doc) = class_jsdoc {
        meta.insert("jsdoc".to_string(), doc);
    }

    let mut members_map = Map::new();
    let mut statics_map = Map::new();
    let mut properties_map = Map::new();
    let mut events_map = Map::new();

    for prop_kind in &def_obj.properties {
        let ObjectPropertyKind::ObjectProperty(prop) = prop_kind else {
            continue;
        };
        let Some(section) = prop_key_name(&prop.key) else {
            continue;
        };
        match section.as_str() {
            "extend" => {
                if let Some(sup) = member_expr_to_dotted(&prop.value) {
                    meta.insert("superClass".to_string(), json!(sup));
                } else if let Expression::ArrayExpression(arr) = &prop.value {
                    let list: Vec<Value> = arr
                        .elements
                        .iter()
                        .filter_map(|e| e.as_expression())
                        .filter_map(member_expr_to_dotted)
                        .map(Value::String)
                        .collect();
                    if !list.is_empty() {
                        meta.insert("superClass".to_string(), Value::Array(list));
                    }
                }
            }
            "implement" => {
                let list = extract_class_ref_list(&prop.value);
                if !list.is_empty() {
                    meta.insert("interfaces".to_string(), Value::Array(list));
                }
            }
            "include" => {
                let list = extract_class_ref_list(&prop.value);
                if !list.is_empty() {
                    meta.insert("mixins".to_string(), Value::Array(list));
                }
            }
            "type" => {
                if let Expression::StringLiteral(s) = &prop.value
                    && let Some(t) = s.value.as_str()
                {
                    match t {
                        "abstract" => {
                            meta.insert("isAbstract".to_string(), json!(true));
                        }
                        "static" => {
                            meta.insert("isStatic".to_string(), json!(true));
                        }
                        "singleton" => {
                            meta.insert("isSingleton".to_string(), json!(true));
                        }
                        _ => {}
                    }
                }
            }
            "construct" | "destruct" | "defer" => {
                if let Expression::FunctionExpression(func) = &prop.value {
                    let doc = find_leading_jsdoc(comments, &source, prop.span.start);
                    let fm = extract_function_meta(
                        func,
                        doc.as_ref(),
                        lines.location(prop.span),
                        None,
                        false,
                    );
                    meta.insert(section, fm);
                }
            }
            "members" | "statics" => {
                let target = if section == "members" {
                    &mut members_map
                } else {
                    &mut statics_map
                };
                if let Expression::ObjectExpression(obj) = &prop.value {
                    for entry in &obj.properties {
                        let ObjectPropertyKind::ObjectProperty(mp) = entry else {
                            continue;
                        };
                        let Some(name) = prop_key_name(&mp.key) else {
                            continue;
                        };
                        let doc = find_leading_jsdoc(comments, &source, mp.span.start);
                        let access = access_for_name(&name);
                        let loc = lines.location(mp.span);
                        let val = if let Expression::FunctionExpression(func) = &mp.value {
                            extract_function_meta(
                                func,
                                doc.as_ref(),
                                loc,
                                Some(access),
                                section == "members",
                            )
                        } else {
                            let mut vobj = Map::new();
                            vobj.insert("jsdoc".to_string(), doc.unwrap_or(Value::Null));
                            vobj.insert("access".to_string(), json!(access));
                            vobj.insert("location".to_string(), loc);
                            vobj.insert("type".to_string(), json!("variable"));
                            if section == "members" {
                                vobj.insert("appearsIn".to_string(), json!([]));
                            }
                            Value::Object(vobj)
                        };
                        target.insert(name, val);
                    }
                }
            }
            "properties" => {
                if let Expression::ObjectExpression(obj) = &prop.value {
                    for entry in &obj.properties {
                        let ObjectPropertyKind::ObjectProperty(pp) = entry else {
                            continue;
                        };
                        let Some(name) = prop_key_name(&pp.key) else {
                            continue;
                        };
                        let doc = find_leading_jsdoc(comments, &source, pp.span.start);
                        let mut pobj = Map::new();
                        pobj.insert("jsdoc".to_string(), doc.unwrap_or(Value::Null));
                        pobj.insert("location".to_string(), lines.location(pp.span));
                        let mut json_cfg = Map::new();
                        if let Expression::ObjectExpression(pdef) = &pp.value {
                            for field in &pdef.properties {
                                let ObjectPropertyKind::ObjectProperty(fp) = field else {
                                    continue;
                                };
                                let Some(fk) = prop_key_name(&fp.key) else {
                                    continue;
                                };
                                if let Some(val) = lit_to_json(&fp.value) {
                                    json_cfg.insert(fk, val);
                                }
                            }
                        }
                        pobj.insert("json".to_string(), Value::Object(json_cfg));
                        pobj.insert("appearsIn".to_string(), json!([]));
                        properties_map.insert(name, Value::Object(pobj));
                    }
                }
            }
            "events" => {
                if let Expression::ObjectExpression(obj) = &prop.value {
                    for entry in &obj.properties {
                        let ObjectPropertyKind::ObjectProperty(ep) = entry else {
                            continue;
                        };
                        let Some(name) = prop_key_name(&ep.key) else {
                            continue;
                        };
                        let doc = find_leading_jsdoc(comments, &source, ep.span.start);
                        let ev_type = match &ep.value {
                            Expression::StringLiteral(s) => s
                                .value
                                .as_str()
                                .unwrap_or("qx.event.type.Event")
                                .to_string(),
                            _ => "qx.event.type.Event".to_string(),
                        };
                        events_map.insert(
                            name.clone(),
                            json!({
                                "name": name,
                                "type": ev_type,
                                "jsdoc": doc.unwrap_or(Value::Null),
                                "location": lines.location(ep.span),
                            }),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    meta.insert("members".to_string(), Value::Object(members_map));
    meta.insert("statics".to_string(), Value::Object(statics_map));
    meta.insert("properties".to_string(), Value::Object(properties_map));
    meta.insert("events".to_string(), Value::Object(events_map));
    Some(Value::Object(meta))
}

fn extract_class_ref_list(expr: &Expression<'_>) -> Vec<Value> {
    match expr {
        Expression::ArrayExpression(arr) => arr
            .elements
            .iter()
            .filter_map(|e| e.as_expression())
            .filter_map(member_expr_to_dotted)
            .map(Value::String)
            .collect(),
        _ => member_expr_to_dotted(expr)
            .map(|s| vec![Value::String(s)])
            .unwrap_or_default(),
    }
}

fn apply_inheritance_pass(all_meta: &mut IndexMap<String, Value>) {
    // Build quick lookup tables for superClass(es), mixins, interfaces, member names
    let mut parents: IndexMap<String, (Vec<String>, Vec<String>, Vec<String>)> = IndexMap::new();
    let mut member_sets: IndexMap<String, HashSet<String>> = IndexMap::new();
    let mut descendants: IndexMap<String, Vec<String>> = IndexMap::new();
    let mut implementations: IndexMap<String, Vec<String>> = IndexMap::new();

    for (cls, val) in all_meta.iter() {
        let sups: Vec<String> = match val.get("superClass") {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Array(arr)) => arr
                .iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect(),
            _ => Vec::new(),
        };
        let mixins: Vec<String> = val
            .get("mixins")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let ifaces: Vec<String> = val
            .get("interfaces")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        for s in &sups {
            descendants.entry(s.clone()).or_default().push(cls.clone());
        }
        for i in &ifaces {
            implementations
                .entry(i.clone())
                .or_default()
                .push(cls.clone());
        }
        for m in &mixins {
            implementations
                .entry(m.clone())
                .or_default()
                .push(cls.clone());
        }

        let mset: HashSet<String> = val
            .get("members")
            .and_then(|v| v.as_object())
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default();
        member_sets.insert(cls.clone(), mset);
        parents.insert(cls.clone(), (sups, mixins, ifaces));
    }

    for (cls, val) in all_meta.iter_mut() {
        if let Some(obj) = val.as_object_mut() {
            if let Some(desc) = descendants.get(cls) {
                let mut d = desc.clone();
                d.sort();
                obj.insert("descendants".to_string(), json!(d));
            } else {
                obj.remove("descendants");
            }
            if let Some(imps) = implementations.get(cls) {
                let mut im = imps.clone();
                im.sort();
                obj.insert("implementations".to_string(), json!(im));
            } else {
                obj.remove("implementations");
            }

            if let Some(members) = obj.get_mut("members").and_then(|v| v.as_object_mut()) {
                for (mname, mval) in members.iter_mut() {
                    let Some(mobj) = mval.as_object_mut() else {
                        continue;
                    };
                    let mut overridden_from: Option<String> = None;
                    let mut appears_in: Vec<String> = Vec::new();
                    let mut visited = HashSet::new();

                    let mut queue: Vec<String> = parents
                        .get(cls)
                        .map(|p| p.0.clone())
                        .unwrap_or_default();
                    let mut qi = 0usize;
                    while qi < queue.len() {
                        let sup_name = queue[qi].clone();
                        qi += 1;
                        if !visited.insert(sup_name.clone()) {
                            continue;
                        }
                        if member_sets
                            .get(&sup_name)
                            .is_some_and(|s| s.contains(mname))
                        {
                            if overridden_from.is_none() {
                                overridden_from = Some(sup_name.clone());
                            }
                            if !appears_in.contains(&sup_name) {
                                appears_in.push(sup_name.clone());
                            }
                        }
                        if let Some((next_sups, mixins, ifaces)) = parents.get(&sup_name) {
                            for extra in mixins.iter().chain(ifaces.iter()) {
                                if member_sets.get(extra).is_some_and(|s| s.contains(mname))
                                    && !appears_in.contains(extra)
                                {
                                    appears_in.push(extra.clone());
                                }
                            }
                            queue.extend(next_sups.iter().cloned());
                        }
                    }

                    if let Some((_, mixins, ifaces)) = parents.get(cls) {
                        for extra in mixins.iter().chain(ifaces.iter()) {
                            if member_sets.get(extra).is_some_and(|s| s.contains(mname))
                                && !appears_in.contains(extra)
                            {
                                appears_in.push(extra.clone());
                            }
                        }
                    }

                    if let Some(of) = overridden_from {
                        mobj.insert("overriddenFrom".to_string(), json!(of));
                    } else {
                        mobj.remove("overriddenFrom");
                    }
                    mobj.insert("appearsIn".to_string(), json!(appears_in));
                }
            }
        }
    }
}

pub fn build_meta_database(
    project_dir: &Path,
    symbols: &LibrarySymbolTable,
) -> Result<(IndexMap<String, Value>, MetaDatabaseSummary), CompilerError> {
    let start = Instant::now();
    let meta_dir = project_dir.join("compiled/meta");
    fs::create_dir_all(&meta_dir)?;

    let mut work: Vec<(String, PathBuf, PathBuf, u128)> = Vec::new();
    for lib in symbols.libraries() {
        for cls in &lib.classes {
            let Some(src_path) = lib.get_class_source_path(cls) else {
                continue;
            };
            let mtime_ms = fs::metadata(&src_path)
                .and_then(|m| m.modified())
                .map(system_time_ms)
                .unwrap_or(0);
            let out_path = meta_dir.join(format!("{}.json", cls.replace('.', "/")));
            work.push((cls.clone(), src_path, out_path, mtime_ms));
        }
    }
    work.sort_by(|a, b| a.0.cmp(&b.0));

    let results: Vec<(String, Option<Value>, PathBuf, bool)> = work
        .par_iter()
        .map(|(cls, src_path, out_path, mtime_ms)| {
            // Check incremental freshness (and invalidate stale meta with flattened property keys)
            if let Ok(raw) = fs::read_to_string(out_path)
                && let Ok(val) = serde_json::from_str::<Value>(&raw)
                && val.get("lastModified").and_then(|v| v.as_u64()) == Some(*mtime_ms as u64)
            {
                let has_stale_props = val
                    .get("properties")
                    .and_then(|v| v.as_object())
                    .is_some_and(|props| {
                        props.values().any(|p| {
                            p.get("name").is_some()
                                || p.get("event").is_some()
                                || p.get("refine").is_some()
                        })
                    });
                if !has_stale_props {
                    return (cls.clone(), Some(val), out_path.clone(), false);
                }
            }
            let parsed = extract_class_meta(cls, src_path, &meta_dir, *mtime_ms);
            (cls.clone(), parsed, out_path.clone(), true)
        })
        .collect();

    let mut all_meta: IndexMap<String, Value> = IndexMap::new();
    let mut out_paths: IndexMap<String, PathBuf> = IndexMap::new();
    let mut dirty_set: HashSet<String> = HashSet::new();
    let mut prev_meta: IndexMap<String, Value> = IndexMap::new();
    for (cls, opt_val, out_path, was_updated) in results {
        if let Some(val) = opt_val {
            out_paths.insert(cls.clone(), out_path);
            if was_updated {
                dirty_set.insert(cls.clone());
            } else {
                prev_meta.insert(cls.clone(), val.clone());
            }
            all_meta.insert(cls, val);
        }
    }

    // Also run inheritance pass whenever any class was added, modified, or removed.
    let db_classnames_changed = fs::read_to_string(meta_dir.join("db.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("classnames")?.as_array().map(|a| a.len()))
        != Some(all_meta.len());

    let mut updated_classes = dirty_set.len();
    if updated_classes > 0 || db_classnames_changed {
        apply_inheritance_pass(&mut all_meta);
        let to_write: Vec<(String, PathBuf)> = all_meta
            .iter()
            .filter_map(|(cls, val)| {
                let changed = dirty_set.contains(cls)
                    || prev_meta.get(cls).is_none_or(|old| old != val);
                if changed {
                    out_paths.get(cls).map(|p| (cls.clone(), p.clone()))
                } else {
                    None
                }
            })
            .collect();
        updated_classes = to_write.len();
        to_write.par_iter().for_each(|(cls, out_path)| {
            if let Some(val) = all_meta.get(cls) {
                if let Some(parent) = out_path.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if let Ok(text) = serde_json::to_string_pretty(val) {
                    let _ = fs::write(out_path, text);
                }
            }
        });
    }

    let mut libs_obj = Map::new();
    for lib in symbols.libraries() {
        let src_dir = lib.root_dir.join(&lib.source_path);
        libs_obj.insert(
            lib.namespace.clone(),
            json!({ "sourceDir": src_dir.to_string_lossy() }),
        );
    }
    let classnames: Vec<Value> = all_meta.keys().map(|k| json!(k)).collect();
    let db_json = json!({
        "libraries": libs_obj,
        "classnames": classnames,
    });
    fs::write(
        meta_dir.join("db.json"),
        serde_json::to_string_pretty(&db_json).unwrap_or_else(|_| "{}".to_string()),
    )?;

    let total_classes = all_meta.len();
    Ok((
        all_meta,
        MetaDatabaseSummary {
            total_classes,
            updated_classes,
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_jsdoc_and_extracts_class_meta() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_meta_test_{nanos}"));
        let meta_dir = dir.join("compiled/meta");
        fs::create_dir_all(&meta_dir).unwrap();
        let src_path = dir.join("Sample.js");
        fs::write(
            &src_path,
            r#"
/**
 * A sample widget class.
 *
 * @childControl label {qx.ui.basic.Label} The label widget
 * @asset(demo/*)
 */
qx.Class.define("demo.Sample", {
  extend: qx.core.Object,
  properties: {
    enabled: { check: "Boolean", init: true, event: "changeEnabled" }
  },
  events: {
    ready: "qx.event.type.Event"
  },
  statics: {
    VERSION: "1.0",
    helper(x) { return x; }
  },
  members: {
    /**
     * Does something.
     * @param count {Integer} Number of times
     * @return {String} Result text
     */
    doWork(count) { return String(count); },
    _protMethod() {},
    __privMethod() {}
  }
});
"#,
        )
        .unwrap();

        let meta = extract_class_meta("demo.Sample", &src_path, &meta_dir, 12345).unwrap();
        assert_eq!(meta["className"], "demo.Sample");
        assert_eq!(meta["type"], "class");
        assert_eq!(meta["superClass"], "qx.core.Object");
        assert_eq!(
            meta["jsdoc"]["@childControl"][0]["controlName"],
            "label"
        );
        assert_eq!(meta["properties"]["enabled"]["json"]["check"], "Boolean");
        assert_eq!(
            meta["properties"]["enabled"]["json"]["event"],
            "changeEnabled"
        );
        assert!(meta["properties"]["enabled"].get("name").is_none());
        assert!(meta["properties"]["enabled"].get("event").is_none());
        assert!(meta["properties"]["enabled"].get("refine").is_none());
        assert_eq!(meta["events"]["ready"]["type"], "qx.event.type.Event");
        assert_eq!(meta["statics"]["VERSION"]["type"], "variable");
        assert_eq!(meta["statics"]["helper"]["type"], "function");
        assert_eq!(meta["members"]["doWork"]["access"], "public");
        assert_eq!(meta["members"]["doWork"]["returnType"]["type"], "String");
        assert_eq!(meta["members"]["_protMethod"]["access"], "protected");
        assert_eq!(meta["members"]["__privMethod"]["access"], "private");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_file_description_from_plain_block_comment() {
        let src = "/*\n * The *qx.ui.form* namespace.\n */\n";
        let desc = extract_file_description(src).expect("description should be extracted");
        assert!(desc.contains("qx.ui.form"));
    }

    #[test]
    fn incremental_meta_updates_parent_descendants_and_array_superclass() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_meta_incr_{nanos}"));
        let cls_dir = dir.join("source/class/demo");
        fs::create_dir_all(&cls_dir).unwrap();
        fs::write(
            dir.join("Manifest.json"),
            r#"{"info":{"name":"demo","version":"1.0.0"},"provides":{"namespace":"demo","class":"source/class"}}"#,
        )
        .unwrap();
        fs::write(
            cls_dir.join("IBaseA.js"),
            "qx.Interface.define('demo.IBaseA', { members: { ping() {} } });\n",
        )
        .unwrap();
        fs::write(
            cls_dir.join("IBaseB.js"),
            "qx.Interface.define('demo.IBaseB', {});\n",
        )
        .unwrap();
        fs::write(
            cls_dir.join("Parent.js"),
            "qx.Class.define('demo.Parent', {});\n",
        )
        .unwrap();

        let syms1 = LibrarySymbolTable::from_library_dirs(&[dir.clone()]).unwrap();
        build_meta_database(&dir, &syms1).expect("first meta build");

        // Add Child and multi-extending interface without touching Parent/IBaseA/IBaseB.
        fs::write(
            cls_dir.join("Child.js"),
            "qx.Class.define('demo.Child', { extend: demo.Parent });\n",
        )
        .unwrap();
        fs::write(
            cls_dir.join("ICombo.js"),
            "qx.Interface.define('demo.ICombo', { extend: [demo.IBaseA, demo.IBaseB] });\n",
        )
        .unwrap();

        let syms2 = LibrarySymbolTable::from_library_dirs(&[dir.clone()]).unwrap();
        build_meta_database(&dir, &syms2).expect("second meta build");

        let parent_disk: Value = serde_json::from_str(
            &fs::read_to_string(dir.join("compiled/meta/demo/Parent.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(parent_disk["descendants"], json!(["demo.Child"]));

        let base_a_disk: Value = serde_json::from_str(
            &fs::read_to_string(dir.join("compiled/meta/demo/IBaseA.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(base_a_disk["descendants"], json!(["demo.ICombo"]));

        let _ = fs::remove_dir_all(&dir);
    }
}
