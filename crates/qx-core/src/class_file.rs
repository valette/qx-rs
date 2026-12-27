use crate::db::{DbClassInfo, DependencyInfo, EnvironmentInfo, EnvironmentRequired, LineCol, Marker, MarkerPos};
use crate::diagnostics::is_known_global;
use crate::jsdoc::{parse_jsdoc_directives, JsDocDirectives};
use crate::library::{LibrarySymbolTable, SymbolType};
use indexmap::IndexMap;
use oxc::allocator::{Allocator, ArenaBox, ArenaVec, GetAllocator, TakeIn};
use oxc::ast::ast::*;
use oxc::ast::builder::{AstBuilder, GetAstBuilder};
use oxc::ast_visit::{walk_mut, VisitMut};
use oxc::codegen::{Codegen, CodegenOptions};
use oxc::parser::Parser;
use oxc::semantic::SemanticBuilder;
use oxc::span::{GetSpan, SourceType, Span, SPAN};
use oxc::str::{Ident, JSStr, Str};
use oxc::transformer::{
    EnvOptions, HelperLoaderMode, HelperLoaderOptions, JsxOptions, JsxRuntime, TransformOptions,
    Transformer,
};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ClassFileError {
    #[error("failed to read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse {path}: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("invalid js_target '{target}': {message}")]
    InvalidTarget { target: String, message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateMangling {
    Off,
    Readable,
    Unreadable,
}

#[derive(Debug, Clone)]
pub struct CompileOptions {
    pub environment: IndexMap<String, Value>,
    pub application_types: Vec<String>,
    pub mangle_privates: PrivateMangling,
    pub ignores: Vec<String>,
    pub add_created_at: bool,
    pub verbose_created_at: bool,
    pub emit_code: bool,
    pub js_target: Option<String>,
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self {
            environment: default_environment_constants(),
            application_types: vec!["browser".to_string()],
            mangle_privates: PrivateMangling::Readable,
            ignores: Vec::new(),
            add_created_at: false,
            verbose_created_at: false,
            emit_code: true,
            js_target: None,
        }
    }
}

/// Parse an explicit engine/ES target (e.g. `"es2015"`, `"chrome80"`, `"es2018,safari12"`)
/// or a browserslist query (e.g. `"> 0.25%, not dead"`) into `oxc::transformer::EnvOptions`.
pub fn parse_env_options(target: &str) -> Result<EnvOptions, String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Ok(EnvOptions::default());
    }
    EnvOptions::from_target(trimmed)
        .or_else(|_| EnvOptions::from_browserslist_query(trimmed))
}

/// Default compile-time environment constants matching `ClassFile.ENVIRONMENT_CONSTANTS`.
pub fn default_environment_constants() -> IndexMap<String, Value> {
    let mut m = IndexMap::new();
    let entries: &[(&str, Value)] = &[
        ("true", json!(true)),
        ("qx.allowUrlSettings", json!(false)),
        ("qx.allowUrlVariants", json!(false)),
        ("qx.debug.property.level", json!(0)),
        ("qx.debug", json!(true)),
        ("qx.debug.ui.queue", json!(true)),
        ("qx.debug.touchpad.detection", json!(false)),
        ("qx.aspects", json!(false)),
        ("qx.dynlocale", json!(true)),
        ("qx.dyntheme", json!(true)),
        ("qx.blankpage", json!("qx/static/blank.html")),
        ("qx.debug.databinding", json!(false)),
        ("qx.debug.dispose", json!(false)),
        ("qx.optimization.basecalls", json!(false)),
        ("qx.optimization.comments", json!(false)),
        ("qx.optimization.privates", json!(false)),
        ("qx.optimization.strings", json!(false)),
        ("qx.optimization.variables", json!(false)),
        ("qx.optimization.variants", json!(false)),
        ("module.databinding", json!(true)),
        ("module.logger", json!(true)),
        ("module.property", json!(true)),
        ("module.events", json!(true)),
        ("qx.nativeScrollBars", json!(false)),
        ("qx.automaticMemoryManagement", json!(true)),
        ("qx.promise", json!(true)),
        ("qx.promise.warnings", json!(true)),
        ("qx.promise.longStackTraces", json!(true)),
        ("qx.compiler.applicationType", json!("browser")),
    ];
    for (k, v) in entries {
        m.insert((*k).to_string(), v.clone());
    }
    m
}

#[derive(Debug, Clone)]
pub struct TranspileResult {
    pub class_name: String,
    pub db_class_info: DbClassInfo,
    pub code: Option<String>,
    pub source_map: Option<String>,
}

const QX_GLOBALS: &[&str] = &[
    "qx.$$domReady",
    "qx.$$environment",
    "qx.$$libraries",
    "qx.$$loader",
    "qx.$$locales",
    "qx.$$namespaceRoot",
    "qx.$$resources",
    "qx.$$packageData",
    "qx.$$start",
    "qx.$$translations",
];

const COMMON_GLOBALS: &[&str] = &[
    "Array", "ArrayBuffer", "Boolean", "Date", "DataView", "EvalError", "Error",
    "Float32Array", "Float64Array", "Function", "GeneratorFunction", "Generator",
    "Infinity", "Int8Array", "Int16Array", "Int32Array", "JSON", "Map", "Math",
    "NaN", "Number", "Object", "Proxy", "Promise", "RangeError", "ReferenceError",
    "Reflect", "RegExp", "Set", "String", "Symbol", "SyntaxError", "TypedArray",
    "TypeError", "Uint8Array", "Uint8ClampedArray", "Uint16Array", "Uint32Array",
    "URIError", "URL", "WeakMap", "WeakSet", "arguments", "atob", "btoa", "console",
    "clearInterval", "clearTimeout", "decodeURI", "decodeURIComponent", "document",
    "encodeURI", "encodeURIComponent", "escape", "error", "eval", "isNaN", "isFinite",
    "navigator", "parseInt", "parseFloat", "setInterval", "setTimeout", "undefined",
    "unescape", "window",
];

const BROWSER_GLOBALS: &[&str] = &[
    "ActiveXObject", "Blob", "CustomEvent", "DOMParser", "DOMException", "Event",
    "FileReader", "FormData", "Image", "MutationObserver", "XPathResult",
    "XMLHttpRequest", "XMLSerializer", "XPathEvaluator", "alert", "document",
    "history", "location", "navigator", "performance", "getComputedStyle",
    "localStorage",
];

const SYSTEM_CHECKS: &[&str] = &[
    "Boolean", "String", "Number", "Integer", "PositiveNumber", "PositiveInteger",
    "Error", "RegExp", "Object", "Array", "Map", "Function", "Date", "Node",
    "Element", "Document", "Window", "Event", "Class", "Mixin", "Interface",
    "Theme", "Color", "Decorator", "Font",
];

const RESERVED_WORDS: &[&str] = &[
    "abstract", "arguments", "await", "boolean", "break", "byte", "case", "catch",
    "char", "class", "const", "continue", "debugger", "default", "delete", "do",
    "double", "else", "enum", "eval", "export", "extends", "false", "final",
    "finally", "float", "for", "function", "goto", "if", "implements", "import",
    "in", "instanceof", "int", "interface", "let", "long", "native", "new", "null",
    "package", "private", "protected", "public", "return", "short", "static",
    "super", "switch", "synchronized", "this", "throw", "throws", "transient",
    "true", "try", "typeof", "var", "void", "volatile", "while", "with", "yield",
];

const DO_NOT_ENCODE_PRIVATES: &[&str] = &[
    "__proto__",
    "__iterator__",
    "__dirname",
    "__filename",
    "__esModule",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
];

fn is_system_check(name: &str) -> bool {
    SYSTEM_CHECKS.contains(&name)
}

fn is_reserved_word(name: &str) -> bool {
    RESERVED_WORDS.contains(&name)
}

fn is_valid_private_name(name: &str) -> bool {
    if !name.starts_with("__")
        || (name.len() > 4 && name.ends_with("__"))
        || DO_NOT_ENCODE_PRIVATES.contains(&name)
        || name.contains("__P_")
    {
        return false;
    }
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
}

struct LineIndex {
    line_starts: Vec<u32>,
}

impl LineIndex {
    fn new(source: &str) -> Self {
        let mut line_starts = vec![0u32];
        for (idx, b) in source.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push((idx + 1) as u32);
            }
        }
        Self { line_starts }
    }

    fn line_col(&self, offset: u32) -> LineCol {
        let line_idx = match self.line_starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let col = offset.saturating_sub(self.line_starts[line_idx]);
        LineCol {
            line: (line_idx + 1) as u32,
            column: Some(col),
        }
    }

    fn marker_pos(&self, span: Span) -> MarkerPos {
        MarkerPos {
            start: self.line_col(span.start),
            end: if span.end > span.start {
                Some(self.line_col(span.end))
            } else {
                None
            },
        }
    }
}

fn collapse_member_expression(expr: &Expression<'_>) -> String {
    let mut done = false;
    fn inner(expr: &Expression<'_>, done: &mut bool) -> String {
        match expr {
            Expression::ThisExpression(_) => "this".to_string(),
            Expression::Super(_) => "super".to_string(),
            Expression::Identifier(id) => id.name.as_str().to_string(),
            Expression::ArrayExpression(_) => "[]".to_string(),
            Expression::ChainExpression(chain) => match &chain.expression {
                ChainElement::StaticMemberExpression(m) => {
                    collapse_static_member(&m.object, m.property.name.as_str(), done)
                }
                ChainElement::ComputedMemberExpression(m) => {
                    let s = inner(&m.object, done);
                    *done = true;
                    s
                }
                other => format!("({})", chain_kind_name(other)),
            },
            Expression::StaticMemberExpression(m) => {
                collapse_static_member(&m.object, m.property.name.as_str(), done)
            }
            Expression::ComputedMemberExpression(m) => {
                let s = inner(&m.object, done);
                *done = true;
                s
            }
            Expression::ParenthesizedExpression(p) => inner(&p.expression, done),
            other => format!("({})", expr_kind_name(other)),
        }
    }

    fn collapse_static_member(obj: &Expression<'_>, prop: &str, done: &mut bool) -> String {
        if let Expression::Identifier(id) = obj {
            return format!("{}.{}", id.name, prop);
        }
        let s = if matches!(obj, Expression::ArrayExpression(_)) {
            "[]".to_string()
        } else {
            inner(obj, done)
        };
        if *done {
            s
        } else {
            format!("{s}.{prop}")
        }
    }

    inner(expr, &mut done)
}

fn expr_kind_name(expr: &Expression<'_>) -> &'static str {
    match expr {
        Expression::CallExpression(_) => "CallExpression",
        Expression::NewExpression(_) => "NewExpression",
        Expression::StringLiteral(_) => "StringLiteral",
        Expression::NumericLiteral(_) => "NumericLiteral",
        Expression::BooleanLiteral(_) => "BooleanLiteral",
        Expression::NullLiteral(_) => "NullLiteral",
        Expression::ObjectExpression(_) => "ObjectExpression",
        Expression::FunctionExpression(_) => "FunctionExpression",
        Expression::ArrowFunctionExpression(_) => "ArrowFunctionExpression",
        Expression::ConditionalExpression(_) => "ConditionalExpression",
        Expression::LogicalExpression(_) => "LogicalExpression",
        Expression::BinaryExpression(_) => "BinaryExpression",
        Expression::UnaryExpression(_) => "UnaryExpression",
        Expression::AssignmentExpression(_) => "AssignmentExpression",
        Expression::SequenceExpression(_) => "SequenceExpression",
        Expression::TemplateLiteral(_) => "TemplateLiteral",
        _ => "Expression",
    }
}

fn chain_kind_name(el: &ChainElement<'_>) -> &'static str {
    match el {
        ChainElement::CallExpression(_) => "CallExpression",
        _ => "MemberExpression",
    }
}

fn js_str<'a>(s: &'a JSStr<'a>) -> &'a str {
    s.as_str().unwrap_or("")
}

fn prop_key_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.as_str().to_string()),
        PropertyKey::StringLiteral(s) => Some(js_str(&s.value).to_string()),
        PropertyKey::NumericLiteral(n) => Some(n.value.to_string()),
        _ => None,
    }
}

fn expand_member_expression<'a>(
    span: Span,
    dotted: &str,
    builder: &AstBuilder<'a>,
) -> Expression<'a> {
    let mut parts = dotted.split('.');
    let first = parts.next().unwrap_or("");
    let mut expr = if first == "this" {
        Expression::new_this_expression(span, builder)
    } else {
        Expression::new_identifier(span, Ident::from_str_in(first, builder), builder)
    };
    for part in parts {
        expr = Expression::new_static_member_expression(
            span,
            expr,
            IdentifierName::new(span, Ident::from_str_in(part, builder), builder),
            false,
            builder,
        );
    }
    expr
}

fn json_to_expression<'a>(span: Span, value: &Value, builder: &AstBuilder<'a>) -> Expression<'a> {
    match value {
        Value::Null => Expression::new_null_literal(span, builder),
        Value::Bool(b) => Expression::new_boolean_literal(span, *b, builder),
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.0);
            Expression::new_numeric_literal(span, f, None, NumberBase::Decimal, builder)
        }
        Value::String(s) => Expression::new_string_literal(span, Str::from_str_in(s, builder), None, builder),
        Value::Array(arr) => {
            let mut elems = ArenaVec::new_in(builder);
            for item in arr {
                elems.push(ArrayExpressionElement::from(json_to_expression(span, item, builder)));
            }
            Expression::new_array_expression(span, elems, builder)
        }
        Value::Object(map) => {
            let mut props = ArenaVec::new_in(builder);
            for (k, v) in map {
                let key = PropertyKey::StringLiteral(ArenaBox::new_in(
                    StringLiteral::new(span, Str::from_str_in(k, builder), None, builder),
                    builder,
                ));
                let prop = ObjectProperty::new(
                    span,
                    PropertyKind::Init,
                    key,
                    json_to_expression(span, v, builder),
                    false,
                    false,
                    false,
                    builder,
                );
                props.push(ObjectPropertyKind::ObjectProperty(ArenaBox::new_in(prop, builder)));
            }
            Expression::new_object_expression(span, props, builder)
        }
    }
}

#[derive(Clone, Debug)]
enum LiteralVal {
    Bool(bool),
    Num(f64),
    Str(String),
    Null,
}

impl LiteralVal {
    fn from_expr(expr: &Expression<'_>) -> Option<Self> {
        match expr {
            Expression::BooleanLiteral(b) => Some(LiteralVal::Bool(b.value)),
            Expression::NumericLiteral(n) => Some(LiteralVal::Num(n.value)),
            Expression::StringLiteral(s) => Some(LiteralVal::Str(js_str(&s.value).to_string())),
            Expression::NullLiteral(_) => Some(LiteralVal::Null),
            _ => None,
        }
    }

    fn is_truthy(&self) -> bool {
        match self {
            LiteralVal::Bool(b) => *b,
            LiteralVal::Num(n) => *n != 0.0 && !n.is_nan(),
            LiteralVal::Str(s) => !s.is_empty(),
            LiteralVal::Null => false,
        }
    }

    fn to_expr<'a>(&self, span: Span, builder: &AstBuilder<'a>) -> Expression<'a> {
        match self {
            LiteralVal::Bool(b) => Expression::new_boolean_literal(span, *b, builder),
            LiteralVal::Num(n) => {
                Expression::new_numeric_literal(span, *n, None, NumberBase::Decimal, builder)
            }
            LiteralVal::Str(s) => {
                Expression::new_string_literal(span, Str::from_str_in(s, builder), None, builder)
            }
            LiteralVal::Null => Expression::new_null_literal(span, builder),
        }
    }
}

fn json_value_key(v: &Value) -> String {
    match v {
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

// =============================================================================
// Pass 1: Environment constant folding & dead-branch elimination
// =============================================================================

struct EnvFolder<'a> {
    builder: AstBuilder<'a>,
    env: &'a IndexMap<String, Value>,
    allow_runtime_mutations: bool,
    needs_qx_core_env: bool,
    eliminated_spans: Vec<Span>,
}

impl<'a> GetAstBuilder<'a> for EnvFolder<'a> {
    type Builder = AstBuilder<'a>;
    fn builder(&self) -> &AstBuilder<'a> {
        &self.builder
    }
}

impl<'a> GetAllocator<'a> for EnvFolder<'a> {
    fn allocator(&self) -> &'a Allocator {
        self.builder.allocator()
    }
}

impl<'a> VisitMut<'a> for EnvFolder<'a> {
    fn visit_expression(&mut self, expr: &mut Expression<'a>) {
        // First fold children (bottom-up for literals, top-down for select)
        walk_mut::walk_expression(self, expr);

        let span = expr.span();

        // qx.core.Environment.get / select
        if !self.allow_runtime_mutations
            && let Expression::CallExpression(call) = expr
        {
            let name = collapse_member_expression(&call.callee);
            if name == "qx.core.Environment.get" || name == "qx.core.Environment.select" {
                if let Some(first_arg) = call.arguments.first().and_then(|a| a.as_expression())
                    && let Some(LiteralVal::Str(env_key)) = LiteralVal::from_expr(first_arg)
                {
                    if let Some(env_val) = self.env.get(&env_key) {
                        if name == "qx.core.Environment.get" {
                            *expr = json_to_expression(span, env_val, &self.builder);
                            return;
                        } else if let Some(Argument::ObjectExpression(obj)) =
                            call.arguments.get_mut(1)
                        {
                            let wanted = json_value_key(env_val);
                            let mut found_idx: Option<usize> = None;
                            let mut default_idx: Option<usize> = None;
                            for (idx, prop_kind) in obj.properties.iter().enumerate() {
                                if let ObjectPropertyKind::ObjectProperty(prop) = prop_kind {
                                    // Match ClassFile.js: `prop.key.value === envValue.toString()`
                                    // (also match Identifier `default` just in case)
                                    let key_str = match &prop.key {
                                        PropertyKey::StringLiteral(s) => s.value.as_str(),
                                        PropertyKey::StaticIdentifier(id) => {
                                            Some(id.name.as_str())
                                        }
                                        _ => None,
                                    };
                                    if key_str == Some(wanted.as_str()) {
                                        found_idx = Some(idx);
                                        break;
                                    } else if key_str == Some("default") {
                                        default_idx = Some(idx);
                                    }
                                }
                            }
                            if let Some(idx) = found_idx.or(default_idx) {
                                let prop_kind = obj.properties.remove(idx);
                                if let ObjectPropertyKind::ObjectProperty(prop) = prop_kind {
                                    let replacement = prop.unbox().value;
                                    *expr = replacement;
                                    return;
                                }
                            }
                        }
                    }
                    self.needs_qx_core_env = true;
                }
            }
        }

        // Unary `!literal`
        if let Expression::UnaryExpression(unary) = expr
            && unary.operator == UnaryOperator::LogicalNot
            && let Some(val) = LiteralVal::from_expr(&unary.argument)
        {
            *expr = Expression::new_boolean_literal(span, !val.is_truthy(), &self.builder);
            return;
        }

        // Conditional `literal ? a : b`
        if let Expression::ConditionalExpression(cond) = expr
            && let Some(test_val) = LiteralVal::from_expr(&cond.test)
        {
            if test_val.is_truthy() {
                self.eliminated_spans.push(cond.alternate.span());
                *expr = cond.consequent.take_in(&self.builder);
            } else {
                self.eliminated_spans.push(cond.consequent.span());
                *expr = cond.alternate.take_in(&self.builder);
            }
            return;
        }

        // Logical `&&`, `||`, `??` following JavaScript operand-returning & short-circuit semantics
        if let Expression::LogicalExpression(log) = expr
            && let Some(left) = LiteralVal::from_expr(&log.left)
        {
            match log.operator {
                LogicalOperator::And => {
                    *expr = if left.is_truthy() {
                        log.right.take_in(&self.builder)
                    } else {
                        self.eliminated_spans.push(log.right.span());
                        log.left.take_in(&self.builder)
                    };
                    return;
                }
                LogicalOperator::Or => {
                    *expr = if left.is_truthy() {
                        self.eliminated_spans.push(log.right.span());
                        log.left.take_in(&self.builder)
                    } else {
                        log.right.take_in(&self.builder)
                    };
                    return;
                }
                LogicalOperator::Coalesce => {
                    *expr = if matches!(left, LiteralVal::Null) {
                        log.right.take_in(&self.builder)
                    } else {
                        self.eliminated_spans.push(log.right.span());
                        log.left.take_in(&self.builder)
                    };
                    return;
                }
            }
        }

        // Binary ops on literals
        if let Expression::BinaryExpression(bin) = expr
            && let (Some(left), Some(right)) = (
                LiteralVal::from_expr(&bin.left),
                LiteralVal::from_expr(&bin.right),
            )
        {
            let folded = match bin.operator {
                BinaryOperator::Addition => match (&left, &right) {
                    (LiteralVal::Num(a), LiteralVal::Num(b)) if (a + b).is_finite() => {
                        Some(LiteralVal::Num(a + b))
                    }
                    (LiteralVal::Str(a), LiteralVal::Str(b)) => {
                        Some(LiteralVal::Str(format!("{a}{b}")))
                    }
                    (LiteralVal::Str(a), LiteralVal::Num(b)) => {
                        Some(LiteralVal::Str(format!("{a}{b}")))
                    }
                    (LiteralVal::Num(a), LiteralVal::Str(b)) => {
                        Some(LiteralVal::Str(format!("{a}{b}")))
                    }
                    _ => None,
                },
                BinaryOperator::Subtraction => match (&left, &right) {
                    (LiteralVal::Num(a), LiteralVal::Num(b)) if (a - b).is_finite() => {
                        Some(LiteralVal::Num(a - b))
                    }
                    _ => None,
                },
                BinaryOperator::Multiplication => match (&left, &right) {
                    (LiteralVal::Num(a), LiteralVal::Num(b)) if (a * b).is_finite() => {
                        Some(LiteralVal::Num(a * b))
                    }
                    _ => None,
                },
                BinaryOperator::Division => match (&left, &right) {
                    (LiteralVal::Num(a), LiteralVal::Num(b))
                        if *b != 0.0 && (a / b).is_finite() =>
                    {
                        Some(LiteralVal::Num(a / b))
                    }
                    _ => None,
                },
                BinaryOperator::StrictEquality => {
                    Some(LiteralVal::Bool(literals_equal(&left, &right)))
                }
                BinaryOperator::StrictInequality => {
                    Some(LiteralVal::Bool(!literals_equal(&left, &right)))
                }
                BinaryOperator::Equality if same_literal_type(&left, &right) => {
                    Some(LiteralVal::Bool(literals_equal(&left, &right)))
                }
                BinaryOperator::Inequality if same_literal_type(&left, &right) => {
                    Some(LiteralVal::Bool(!literals_equal(&left, &right)))
                }
                _ => None,
            };
            if let Some(val) = folded {
                *expr = val.to_expr(span, &self.builder);
            }
        }
    }

    fn visit_statement(&mut self, stmt: &mut Statement<'a>) {
        walk_mut::walk_statement(self, stmt);

        if let Statement::IfStatement(if_stmt) = stmt
            && let Some(test_val) = LiteralVal::from_expr(&if_stmt.test)
        {
            let span = if_stmt.span;
            if test_val.is_truthy() {
                if let Some(alt) = &if_stmt.alternate {
                    self.eliminated_spans.push(alt.span());
                }
                let consequent = if_stmt.consequent.take_in(&self.builder);
                *stmt = consequent;
            } else if let Some(alt) = if_stmt.alternate.take() {
                self.eliminated_spans.push(if_stmt.consequent.span());
                *stmt = alt;
            } else {
                self.eliminated_spans.push(if_stmt.consequent.span());
                *stmt = Statement::new_empty_statement(span, &self.builder);
            }
        }
    }
}

fn same_literal_type(a: &LiteralVal, b: &LiteralVal) -> bool {
    matches!(
        (a, b),
        (LiteralVal::Bool(_), LiteralVal::Bool(_))
            | (LiteralVal::Num(_), LiteralVal::Num(_))
            | (LiteralVal::Str(_), LiteralVal::Str(_))
            | (LiteralVal::Null, LiteralVal::Null)
    )
}

fn literals_equal(a: &LiteralVal, b: &LiteralVal) -> bool {
    match (a, b) {
        (LiteralVal::Bool(x), LiteralVal::Bool(y)) => x == y,
        (LiteralVal::Num(x), LiteralVal::Num(y)) => x == y,
        (LiteralVal::Str(x), LiteralVal::Str(y)) => x == y,
        (LiteralVal::Null, LiteralVal::Null) => true,
        _ => false,
    }
}

// =============================================================================
// Pass 2: Qooxdoo class metadata, AST rewriting & dependency extraction
// =============================================================================

#[derive(Debug, Clone)]
struct CommentEntry {
    start: u32,
    end: u32,
    directives: JsDocDirectives,
    consumed: bool,
}

#[derive(Debug, Clone)]
struct Scope {
    vars: HashMap<String, Option<String>>, // value is Some("this") or Some(alias)
    ignores: Vec<IgnoreRule>,
    is_class_member: bool,
}

#[derive(Debug, Clone)]
enum IgnoreRule {
    Exact(String),
    Prefix(String),
}

impl IgnoreRule {
    fn from_raw(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        if let Some(p) = s.strip_suffix(".*") {
            Some(IgnoreRule::Prefix(p.to_string()))
        } else if let Some(p) = s.strip_suffix('*') {
            Some(IgnoreRule::Prefix(p.to_string()))
        } else {
            Some(IgnoreRule::Exact(s.to_string()))
        }
    }

    fn matches(&self, name: &str) -> bool {
        match self {
            IgnoreRule::Exact(s) => s == name,
            IgnoreRule::Prefix(p) => name.starts_with(p),
        }
    }
}

#[derive(Debug, Clone)]
struct ClassMeta {
    class_name: Option<String>,
    defining_type: String, // "Class", "Mixin", "Theme", "Interface", "Bootstrap"
    super_class: Option<String>,
    interfaces: Vec<String>,
    mixins: Vec<String>,
    function_name: Option<String>,
    top_level_section: Option<String>,
    aliases: Option<IndexMap<String, String>>,
    theme_meta: Option<IndexMap<String, String>>,
    in_defer: bool,
}

struct ClassAnalyser<'a, 'b> {
    builder: AstBuilder<'a>,
    line_index: LineIndex,
    class_name: String,
    symbols: &'b LibrarySymbolTable,
    opts: &'b CompileOptions,
    mangle_prefix: Option<&'b str>,

    comments: Vec<CommentEntry>,
    comments_by_attached: HashMap<u32, Vec<usize>>,

    meta_stack: Vec<ClassMeta>,
    outer_meta: Option<ClassMeta>,
    num_classes_defined: usize,
    has_defer: Option<bool>,

    scopes: Vec<Scope>,
    global_symbols: HashSet<String>,
    unresolved_globals: HashSet<String>,

    required_classes: IndexMap<String, DependencyInfo>,
    env_provided: IndexMap<String, bool>,
    env_required: IndexMap<String, EnvironmentRequired>,
    required_assets: Vec<String>,
    required_fonts: IndexMap<String, Span>,
    externals: Vec<String>,
    translations: Vec<Value>,
    commonjs_modules: IndexMap<String, Vec<String>>,
    markers: Vec<Marker>,
    have_markers: HashSet<String>,
    fatal_compile_error: bool,

    privates: IndexMap<String, String>,
    blocked_privates: HashSet<String>,

    es6_class_depth: usize,
    in_member_expr_object_chain: usize,
    uses_jsx: bool,
    needs_qx_core_env: bool,
    is_browser: bool,
}

impl<'a, 'b> GetAstBuilder<'a> for ClassAnalyser<'a, 'b> {
    type Builder = AstBuilder<'a>;
    fn builder(&self) -> &AstBuilder<'a> {
        &self.builder
    }
}

impl<'a, 'b> GetAllocator<'a> for ClassAnalyser<'a, 'b> {
    fn allocator(&self) -> &'a Allocator {
        self.builder.allocator()
    }
}

impl<'a, 'b> ClassAnalyser<'a, 'b> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        allocator: &'a Allocator,
        source_text: &'a str,
        program_comments: &[Comment],
        eliminated_spans: &[Span],
        class_name: &str,
        symbols: &'b LibrarySymbolTable,
        opts: &'b CompileOptions,
        mangle_prefix: Option<&'b str>,
        needs_qx_core_env: bool,
        unresolved_globals: HashSet<String>,
    ) -> Self {
        let mut comments = Vec::new();
        let mut comments_by_attached: HashMap<u32, Vec<usize>> = HashMap::new();
        for c in program_comments {
            if c.kind == CommentKind::Line || c.position != CommentPosition::Leading {
                continue;
            }
            if eliminated_spans
                .iter()
                .any(|dead| c.span.start >= dead.start && c.span.end <= dead.end)
            {
                continue;
            }
            let slice = source_text
                .get(c.span.start as usize..c.span.end as usize)
                .unwrap_or("");
            let body = slice
                .strip_prefix("/*")
                .and_then(|s| s.strip_suffix("*/"))
                .unwrap_or("");
            let directives = parse_jsdoc_directives(body);
            if directives.is_empty() {
                continue;
            }
            let idx = comments.len();
            comments_by_attached
                .entry(c.attached_to)
                .or_default()
                .push(idx);
            comments.push(CommentEntry {
                start: c.span.start,
                end: c.span.end,
                directives,
                consumed: false,
            });
        }

        let mut global_symbols = HashSet::new();
        for s in QX_GLOBALS.iter().chain(COMMON_GLOBALS).chain(BROWSER_GLOBALS) {
            global_symbols.insert((*s).to_string());
        }

        let mut root_ignores = Vec::new();
        for ig in &opts.ignores {
            for part in ig.split(',') {
                if let Some(rule) = IgnoreRule::from_raw(part) {
                    root_ignores.push(rule);
                }
            }
        }

        let is_browser = opts.application_types.iter().any(|t| t == "browser");

        Self {
            builder: AstBuilder::new(allocator),
            line_index: LineIndex::new(source_text),
            class_name: class_name.to_string(),
            symbols,
            opts,
            mangle_prefix,
            comments,
            comments_by_attached,
            meta_stack: Vec::new(),
            outer_meta: None,
            num_classes_defined: 0,
            has_defer: None,
            scopes: vec![Scope {
                vars: HashMap::new(),
                ignores: root_ignores,
                is_class_member: false,
            }],
            global_symbols,
            unresolved_globals,
            required_classes: IndexMap::new(),
            env_provided: IndexMap::new(),
            env_required: IndexMap::new(),
            required_assets: Vec::new(),
            required_fonts: IndexMap::new(),
            externals: Vec::new(),
            translations: Vec::new(),
            commonjs_modules: IndexMap::new(),
            markers: Vec::new(),
            have_markers: HashSet::new(),
            fatal_compile_error: false,
            privates: IndexMap::new(),
            blocked_privates: HashSet::new(),
            es6_class_depth: 0,
            in_member_expr_object_chain: 0,
            uses_jsx: false,
            needs_qx_core_env,
            is_browser,
        }
    }

    fn current_meta(&self) -> Option<&ClassMeta> {
        self.meta_stack.last()
    }

    fn current_meta_mut(&mut self) -> Option<&mut ClassMeta> {
        self.meta_stack.last_mut()
    }

    fn in_defer(&self) -> bool {
        self.current_meta().is_some_and(|m| m.in_defer)
    }

    fn is_load_scope(&self) -> bool {
        self.scopes.len() <= 1
    }

    fn push_scope(&mut self, is_class_member: bool) {
        self.scopes.push(Scope {
            vars: HashMap::new(),
            ignores: Vec::new(),
            is_class_member,
        });
    }

    fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    fn add_declaration(&mut self, name: &str, value_alias: Option<String>) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.vars.entry(name.to_string()).or_insert(value_alias);
        }
    }

    fn has_declaration(&self, name: &str) -> bool {
        let root = name.split('.').next().unwrap_or(name);
        self.scopes.iter().rev().any(|s| s.vars.contains_key(root))
    }

    fn resolve_this_alias(&self, name: &str) -> Option<String> {
        let mut current = name;
        for scope in self.scopes.iter().rev() {
            loop {
                match scope.vars.get(current) {
                    Some(Some(val)) if val == "this" => return Some(name.to_string()),
                    Some(Some(val)) => current = val.as_str(),
                    _ => break,
                }
            }
            if scope.is_class_member {
                break;
            }
        }
        None
    }

    fn add_ignore(&mut self, raw: &str) {
        if let Some(scope) = self.scopes.last_mut() {
            for part in raw.split(',') {
                if let Some(rule) = IgnoreRule::from_raw(part) {
                    scope.ignores.push(rule);
                }
            }
        }
    }

    fn symbol_or_prefix_known(&self, name: &str) -> bool {
        if name == self.class_name
            || (name.starts_with(&self.class_name)
                && name.as_bytes().get(self.class_name.len()) == Some(&b'.'))
        {
            return true;
        }
        let mut cur = name;
        loop {
            if self.global_symbols.contains(cur) || self.is_ignored(cur) {
                return true;
            }
            match cur.rfind('.') {
                Some(pos) => cur = &cur[..pos],
                None => break,
            }
        }
        self.symbols.get_symbol_type(name).is_some_and(|info| {
            matches!(
                info.symbol_type,
                SymbolType::Class | SymbolType::Package | SymbolType::Member
            )
        })
    }

    fn is_ignored(&self, name: &str) -> bool {
        self.scopes
            .iter()
            .rev()
            .any(|s| s.ignores.iter().any(|r| r.matches(name)))
    }

    fn consume_jsdoc_for_span(&mut self, span: Span) {
        let mut matched_indices = Vec::new();
        if let Some(indices) = self.comments_by_attached.get(&span.start) {
            for &idx in indices {
                if !self.comments[idx].consumed {
                    matched_indices.push(idx);
                }
            }
        }
        if matched_indices.is_empty() {
            return;
        }
        for idx in matched_indices {
            self.comments[idx].consumed = true;
            let dirs = self.comments[idx].directives.clone();
            let cspan = Span::new(self.comments[idx].start, self.comments[idx].end);
            self.apply_jsdoc_directives(&dirs, cspan);
        }
    }

    fn apply_all_unconsumed_header_jsdoc(&mut self) {
        // Any JSDoc before the first statement/define still gets captured
        let indices: Vec<usize> = self
            .comments
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.consumed)
            .map(|(i, _)| i)
            .collect();
        for idx in indices {
            // Only apply top-level directives that weren't attached to a specific node
            // (matches Qooxdoo's ExpressionStatement / VariableDeclaration JSDoc scanning).
            let cspan = Span::new(self.comments[idx].start, self.comments[idx].end);
            let dirs = self.comments[idx].directives.clone();
            self.comments[idx].consumed = true;
            self.apply_jsdoc_directives(&dirs, cspan);
        }
    }

    fn apply_jsdoc_directives(&mut self, dirs: &JsDocDirectives, _span: Span) {
        for u in &dirs.uses {
            self.require_class(u, None, Some(false), None, None);
        }
        for r in &dirs.requires {
            self.require_class(r, Some("require"), Some(false), None, None);
        }
        for o in &dirs.optionals {
            self.add_ignore(o);
        }
        for ig in &dirs.ignores {
            self.add_ignore(ig);
        }
        for ext in &dirs.externals {
            if !self.externals.contains(ext) {
                self.externals.push(ext.clone());
            }
            self.require_asset(ext);
        }
        for asset in &dirs.assets {
            self.require_asset(asset);
        }
        for font in &dirs.fonts {
            self.required_fonts.entry(font.clone()).or_insert(_span);
        }
    }

    fn require_asset(&mut self, raw: &str) {
        let path = if !raw.contains('/') && raw.contains('.') {
            raw.replace('.', "/")
        } else {
            raw.to_string()
        };
        if !self.required_assets.contains(&path) {
            self.required_assets.push(path);
        }
    }

    fn require_class(
        &mut self,
        name: &str,
        where_kind: Option<&str>,
        load_override: Option<bool>,
        usage: Option<&str>,
        defer_override: Option<bool>,
    ) {
        if name.is_empty() || name == self.class_name || self.is_ignored(name) {
            return;
        }
        let Some(info) = self.symbols.get_symbol_type(name) else {
            return;
        };
        if info.symbol_type == SymbolType::Package {
            return;
        }
        let Some(ref target_class) = info.class_name else {
            return;
        };
        if target_class == &self.class_name {
            return;
        }
        if info.symbol_type == SymbolType::Member && self.is_ignored(target_class) {
            return;
        }

        let load = load_override.unwrap_or_else(|| self.is_load_scope());
        let defer = defer_override.unwrap_or_else(|| self.in_defer());
        let construct = self
            .current_meta()
            .and_then(|m| m.function_name.as_deref())
            == Some("$$constructor");

        let entry = self
            .required_classes
            .entry(target_class.clone())
            .or_default();

        if let Some(w) = where_kind {
            if w == "ignore" {
                entry.ignore = Some(true);
            } else if w == "require" {
                entry.require = Some(true);
            }
        }

        if load {
            let was_load = entry.load == Some(true);
            entry.load = Some(true);
            if usage == Some("dynamic") {
                if entry.usage.as_deref() != Some("static") {
                    entry.usage = Some("dynamic".to_string());
                }
            } else if !was_load && usage.is_none() {
                // Keep plain `load: true` (matches db.json)
            }
        }

        if defer {
            if load {
                entry.defer = Some("load".to_string());
            } else if entry.defer.as_deref() != Some("load") {
                entry.defer = Some("runtime".to_string());
            }
        }

        if construct {
            entry.construct = Some(true);
        }
    }

    fn add_env_check(&mut self, env_key: &str) {
        let load = self.is_load_scope();
        let defer = self.in_defer();
        let construct = self
            .current_meta()
            .and_then(|m| m.function_name.as_deref())
            == Some("$$constructor");

        {
            let req = self.env_required.entry(env_key.to_string()).or_default();
            if load {
                req.load = Some(true);
            }
            if defer {
                req.defer = Some(true);
            }
            if construct {
                req.construct = Some(true);
            }
        }

        self.require_class("qx.core.Environment", None, None, None, None);

        if !self.opts.environment.contains_key(env_key) {
            let mut dep_load = self
                .env_required
                .get(env_key)
                .and_then(|r| r.load)
                .unwrap_or(false);
            if let Some(info) = self.symbols.get_symbol_type(env_key)
                && info.symbol_type == SymbolType::Environment
            {
                dep_load = true;
                if let Some(req) = self.env_required.get_mut(env_key) {
                    req.class_name = info.class_name.clone();
                }
            }
            self.require_class(env_key, None, Some(dep_load), None, None);
        }
    }

    fn add_commonjs_module(&mut self, module_name: &str, span: Span) {
        let line = self.line_index.line_col(span.start).line;
        let loc = format!("{}:{line}", self.class_name);
        let list = self
            .commonjs_modules
            .entry(module_name.to_string())
            .or_default();
        if !list.contains(&loc) {
            list.push(loc);
        }
    }

    fn add_marker(&mut self, msg_id: &str, span: Option<Span>, args: Vec<Value>) {
        let full_id = format!("qx.tool.compiler.{msg_id}");
        let mut key = full_id.clone();
        let actual_id = if let Some(pos) = full_id.find('#') {
            full_id[..pos].to_string()
        } else {
            key.push('#');
            if let Some(sp) = span {
                key.push_str(&self.line_index.line_col(sp.start).line.to_string());
            }
            full_id
        };
        if !self.have_markers.insert(key) {
            return;
        }
        self.markers.push(Marker {
            msg_id: actual_id,
            pos: span.map(|sp| self.line_index.marker_pos(sp)),
            args: if args.is_empty() { None } else { Some(args) },
        });
    }

    fn encode_private(&mut self, name: &str, is_identifier: bool, span: Span) -> Option<String> {
        let Some(prefix) = self.mangle_prefix else {
            return None;
        };
        if self.opts.mangle_privates == PrivateMangling::Off || !is_valid_private_name(name) {
            return None;
        }
        if let Some(coded) = self.privates.get(name) {
            return Some(coded.clone());
        }
        if !is_identifier {
            self.blocked_privates.insert(name.to_string());
            return None;
        }
        if self.blocked_privates.contains(name) {
            self.add_marker("class.blockedMangle", Some(span), vec![json!(name)]);
            return None;
        }
        let idx = self.privates.len();
        let coded = match self.opts.mangle_privates {
            PrivateMangling::Readable => format!("{name}{prefix}{idx}"),
            PrivateMangling::Unreadable => format!("{prefix}{idx}"),
            PrivateMangling::Off => unreachable!(),
        };
        self.privates.insert(name.to_string(), coded.clone());
        Some(coded)
    }

    fn collect_binding_declarations(&mut self, pattern: &BindingPattern<'a>) {
        match pattern {
            BindingPattern::BindingIdentifier(id) => {
                self.add_declaration(id.name.as_str(), None);
            }
            BindingPattern::AssignmentPattern(ap) => {
                self.collect_binding_declarations(&ap.left);
            }
            BindingPattern::ArrayPattern(arr) => {
                for el in arr.elements.iter().flatten() {
                    self.collect_binding_declarations(el);
                }
                if let Some(rest) = &arr.rest {
                    self.collect_binding_declarations(&rest.argument);
                }
            }
            BindingPattern::ObjectPattern(obj) => {
                for prop in &obj.properties {
                    self.collect_binding_declarations(&prop.value);
                }
                if let Some(rest) = &obj.rest {
                    self.collect_binding_declarations(&rest.argument);
                }
            }
        }
    }

    fn collect_class_names_in_expr(&mut self, expr: &Expression<'a>, out: &mut Vec<String>) {
        match expr {
            Expression::ArrayExpression(arr) => {
                for el in &arr.elements {
                    if let Some(e) = el.as_expression() {
                        self.collect_class_names_in_expr(e, out);
                    }
                }
            }
            Expression::ObjectExpression(obj) => {
                for prop_kind in &obj.properties {
                    if let ObjectPropertyKind::ObjectProperty(prop) = prop_kind {
                        self.collect_class_names_in_expr(&prop.value, out);
                    }
                }
            }
            Expression::CallExpression(call) => {
                self.collect_class_names_in_expr(&call.callee, out);
                for arg in &call.arguments {
                    if let Some(e) = arg.as_expression() {
                        self.collect_class_names_in_expr(e, out);
                    }
                }
            }
            Expression::ConditionalExpression(c) => {
                self.collect_class_names_in_expr(&c.consequent, out);
                self.collect_class_names_in_expr(&c.alternate, out);
            }
            Expression::StaticMemberExpression(_) | Expression::Identifier(_) => {
                let s = collapse_member_expression(expr);
                if !s.starts_with('(') {
                    self.require_class(&s, None, None, None, None);
                    if let Some(info) = self.symbols.get_symbol_type(&s)
                        && info.symbol_type == SymbolType::Class
                    {
                        out.push(s);
                    }
                }
            }
            _ => {}
        }
    }

    fn collect_property_check_deps(&mut self, expr: &Expression<'a>) {
        match expr {
            Expression::StringLiteral(s) => {
                let val = js_str(&s.value);
                if !is_system_check(val)
                    && let Some(info) = self.symbols.get_symbol_type(val)
                    && info.symbol_type == SymbolType::Class
                {
                    self.require_class(val, None, Some(false), Some("dynamic"), None);
                }
            }
            Expression::ArrayExpression(arr) => {
                for el in &arr.elements {
                    if let Some(e) = el.as_expression() {
                        self.collect_property_check_deps(e);
                    }
                }
            }
            _ => {}
        }
    }

    fn build_db_class_info(&self) -> DbClassInfo {
        let mut depends_on: IndexMap<String, DependencyInfo> = IndexMap::new();
        for (name, dep) in &self.required_classes {
            if dep.ignore != Some(true) {
                depends_on.insert(name.clone(), dep.clone());
            }
        }
        if self.uses_jsx {
            depends_on.entry("qx.html.Jsx".to_string()).or_default();
        }

        let environment = if !self.env_provided.is_empty() || !self.env_required.is_empty() {
            Some(EnvironmentInfo {
                provided: self.env_provided.keys().cloned().collect(),
                required: self.env_required.clone(),
            })
        } else {
            None
        };

        let outer = self.outer_meta.as_ref();
        DbClassInfo {
            mtime: None,
            library_name: None,
            filename: None,
            depends_on: if depends_on.is_empty() {
                None
            } else {
                Some(depends_on)
            },
            extends: outer.and_then(|m| m.super_class.clone()),
            include: outer.map(|m| m.mixins.clone()),
            implement: outer.map(|m| m.interfaces.clone()),
            environment,
            has_defer: self.has_defer,
            assets: if self.required_assets.is_empty() {
                None
            } else {
                Some(self.required_assets.clone())
            },
            fonts: if self.required_fonts.is_empty() {
                None
            } else {
                Some(self.required_fonts.keys().cloned().collect())
            },
            aliases: outer.and_then(|m| m.aliases.clone()),
            theme_meta: outer.and_then(|m| m.theme_meta.clone()),
            externals: if self.externals.is_empty() {
                None
            } else {
                Some(self.externals.clone())
            },
            translations: if self.translations.is_empty() {
                None
            } else {
                Some(self.translations.clone())
            },
            markers: if self.markers.is_empty() {
                None
            } else {
                Some(self.markers.clone())
            },
            unresolved: None,
            fatal_compile_error: if self.fatal_compile_error {
                Some(true)
            } else {
                None
            },
            commonjs_modules: if self.commonjs_modules.is_empty() {
                None
            } else {
                Some(self.commonjs_modules.clone())
            },
        }
    }

    fn visit_qx_define(&mut self, call: &mut CallExpression<'a>, define_call_name: &str) {
        let defining_type = define_call_name
            .split('.')
            .nth(1)
            .unwrap_or("Class")
            .to_string();

        let class_name: Option<String> = match call.arguments.first().and_then(|a| a.as_expression()) {
            Some(Expression::StringLiteral(s)) => Some(js_str(&s.value).to_string()),
            Some(Expression::NullLiteral(_)) => None,
            _ => return,
        };

        let is_obj_expr = matches!(call.arguments.get(1), Some(Argument::ObjectExpression(_)));
        if !is_obj_expr {
            return;
        }

        if self.needs_qx_core_env {
            self.require_class("qx.core.Environment", None, None, None, Some(true));
        }

        self.num_classes_defined += 1;
        self.meta_stack.push(ClassMeta {
            class_name: class_name.clone(),
            defining_type: defining_type.clone(),
            super_class: None,
            interfaces: Vec::new(),
            mixins: Vec::new(),
            function_name: None,
            top_level_section: None,
            aliases: None,
            theme_meta: None,
            in_defer: false,
        });

        self.require_class(define_call_name, None, None, Some("dynamic"), None);

        let Some(Argument::ObjectExpression(obj)) = call.arguments.get_mut(1) else {
            return;
        };

        // Ensure `members` exists if `objects` exists on a Class
        let has_objects = obj.properties.iter().any(|p| {
            matches!(p, ObjectPropertyKind::ObjectProperty(prop) if prop_key_name(&prop.key).as_deref() == Some("objects"))
        });
        if has_objects && defining_type == "Class" {
            let has_members = obj.properties.iter().any(|p| {
                matches!(p, ObjectPropertyKind::ObjectProperty(prop) if prop_key_name(&prop.key).as_deref() == Some("members"))
            });
            if !has_members {
                let key = PropertyKey::StaticIdentifier(ArenaBox::new_in(
                    IdentifierName::new(SPAN, Ident::from_str_in("members", &self.builder), &self.builder),
                    &self.builder,
                ));
                let empty_obj = Expression::new_object_expression(
                    SPAN,
                    ArenaVec::new_in(&self.builder),
                    &self.builder,
                );
                let prop = ObjectProperty::new(
                    SPAN,
                    PropertyKind::Init,
                    key,
                    empty_obj,
                    false,
                    false,
                    false,
                    &self.builder,
                );
                obj.properties
                    .push(ObjectPropertyKind::ObjectProperty(ArenaBox::new_in(prop, &self.builder)));
            }
        }

        // Pre-register declared private members, statics, and property hooks before walking
        // construct/destruct/defer so string references to declared privates are not blocked
        // simply because they appear earlier in source order.
        let mut declared_privates: Vec<(String, Span)> = Vec::new();
        for prop_kind in obj.properties.iter() {
            let ObjectPropertyKind::ObjectProperty(prop) = prop_kind else {
                continue;
            };
            let Some(section) = prop_key_name(&prop.key) else {
                continue;
            };
            match section.as_str() {
                "members" | "statics" => {
                    if let Expression::ObjectExpression(sec_obj) = &prop.value {
                        for entry_kind in &sec_obj.properties {
                            if let ObjectPropertyKind::ObjectProperty(entry) = entry_kind
                                && let Some(entry_name) = prop_key_name(&entry.key)
                                && is_valid_private_name(&entry_name)
                            {
                                declared_privates.push((entry_name, entry.key.span()));
                            }
                        }
                    }
                }
                "properties" => {
                    if let Expression::ObjectExpression(props_obj) = &prop.value {
                        for pkind in &props_obj.properties {
                            if let ObjectPropertyKind::ObjectProperty(pd) = pkind
                                && let Expression::ObjectExpression(cfg) = &pd.value
                            {
                                for fkind in &cfg.properties {
                                    if let ObjectPropertyKind::ObjectProperty(field) = fkind
                                        && matches!(
                                            prop_key_name(&field.key).as_deref(),
                                            Some("apply" | "transform" | "isEqual")
                                        )
                                        && let Expression::StringLiteral(s) = &field.value
                                    {
                                        let hook = js_str(&s.value);
                                        if is_valid_private_name(hook) {
                                            declared_privates.push((hook.to_string(), s.span));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        for (name, span) in declared_privates {
            self.encode_private(&name, true, span);
        }

        // Traverse each top-level property of the class definition
        for prop_kind in obj.properties.iter_mut() {
            let ObjectPropertyKind::ObjectProperty(prop) = prop_kind else {
                continue;
            };
            self.consume_jsdoc_for_span(prop.span);
            let Some(key_name) = prop_key_name(&prop.key) else {
                continue;
            };

            match key_name.as_str() {
                "extend" => {
                    match &prop.value {
                        Expression::StaticMemberExpression(_) | Expression::Identifier(_) => {
                            let s = collapse_member_expression(&prop.value);
                            if !s.starts_with('(') {
                                if let Some(m) = self.current_meta_mut() {
                                    m.super_class = Some(s.clone());
                                }
                                self.require_class(&s, None, None, None, None);
                                let first_seg = s.split('.').next().unwrap_or(&s);
                                if s != "Object"
                                    && s != "Error"
                                    && self.unresolved_globals.contains(first_seg)
                                    && !self.is_ignored(&s)
                                    && !self.is_ignored(first_seg)
                                    && !is_known_global(first_seg)
                                    && self.symbols.get_symbol_type(&s).is_none()
                                {
                                    self.add_marker(
                                        "class.unresolvedClass",
                                        Some(prop.value.span()),
                                        vec![json!(s)],
                                    );
                                }
                            }
                        }
                        Expression::ArrayExpression(_) if defining_type != "Class" => {
                            let mut collected = Vec::new();
                            self.collect_class_names_in_expr(&prop.value, &mut collected);
                        }
                        Expression::NullLiteral(_) => {}
                        _ => {
                            self.fatal_compile_error = true;
                        }
                    }
                }
                "implement" => {
                    let mut collected = Vec::new();
                    self.collect_class_names_in_expr(&prop.value, &mut collected);
                    for cls in &collected {
                        let first_seg = cls.split('.').next().unwrap_or(cls);
                        if self.unresolved_globals.contains(first_seg)
                            && !self.is_ignored(cls)
                            && !self.is_ignored(first_seg)
                            && !is_known_global(first_seg)
                            && self.symbols.get_symbol_type(cls).is_none()
                        {
                            self.add_marker(
                                "class.unresolvedClass",
                                Some(prop.value.span()),
                                vec![json!(cls)],
                            );
                        }
                    }
                    if let Some(m) = self.current_meta_mut() {
                        m.interfaces.extend(collected);
                    }
                }
                "include" | "patch" => {
                    let mut collected = Vec::new();
                    self.collect_class_names_in_expr(&prop.value, &mut collected);
                    for cls in &collected {
                        let first_seg = cls.split('.').next().unwrap_or(cls);
                        if self.unresolved_globals.contains(first_seg)
                            && !self.is_ignored(cls)
                            && !self.is_ignored(first_seg)
                            && !is_known_global(first_seg)
                            && self.symbols.get_symbol_type(cls).is_none()
                        {
                            self.add_marker(
                                "class.unresolvedClass",
                                Some(prop.value.span()),
                                vec![json!(cls)],
                            );
                        }
                    }
                    if let Some(m) = self.current_meta_mut() {
                        m.mixins.extend(collected);
                    }
                }
                "construct" | "destruct" | "defer" => {
                    let is_defer = key_name == "defer";
                    if is_defer {
                        self.has_defer = Some(true);
                    }
                    let special_fn_name = match key_name.as_str() {
                        "construct" => Some("$$constructor".to_string()),
                        "destruct" => Some("$$destructor".to_string()),
                        _ => None,
                    };
                    if let Some(m) = self.current_meta_mut() {
                        m.function_name = special_fn_name;
                        if is_defer {
                            m.in_defer = true;
                        }
                    }
                    self.visit_expression(&mut prop.value);
                    if let Some(m) = self.current_meta_mut() {
                        m.function_name = None;
                        if is_defer {
                            m.in_defer = false;
                        }
                    }
                }
                "members" | "statics" | "objects" | "@" => {
                    if let Some(m) = self.current_meta_mut() {
                        m.top_level_section = Some(key_name.clone());
                    }
                    if key_name == "members"
                        && defining_type == "Class"
                        && has_objects
                        && let Expression::ObjectExpression(members_obj) = &mut prop.value
                    {
                        self.ensure_create_qx_object_impl(members_obj);
                    }
                    if let Expression::ObjectExpression(sec_obj) = &mut prop.value {
                        for entry_kind in sec_obj.properties.iter_mut() {
                            if let ObjectPropertyKind::ObjectProperty(entry) = entry_kind {
                                self.consume_jsdoc_for_span(entry.span);
                                if let Some(entry_name) = prop_key_name(&entry.key) {
                                    // Mangle private member key if needed
                                    if let Some(mangled) =
                                        self.encode_private(&entry_name, true, entry.key.span())
                                    {
                                        self.rename_property_key(&mut entry.key, &mangled);
                                    }
                                    let fn_name = if key_name == "objects" {
                                        "_createQxObjectImpl".to_string()
                                    } else {
                                        entry_name.clone()
                                    };
                                    if let Some(m) = self.current_meta_mut() {
                                        m.function_name = Some(fn_name.clone());
                                    }
                                    // Set function name in readable mode
                                    if self.opts.mangle_privates == PrivateMangling::Readable
                                        && let Expression::FunctionExpression(f) = &mut entry.value
                                        && f.id.is_none()
                                        && !is_reserved_word(&entry_name)
                                    {
                                        let id_name = self
                                            .privates
                                            .get(&entry_name)
                                            .cloned()
                                            .unwrap_or_else(|| entry_name.clone());
                                        f.id = Some(BindingIdentifier::new(
                                            SPAN,
                                            Ident::from_str_in(&id_name, &self.builder),
                                            &self.builder,
                                        ));
                                    }
                                    self.visit_expression(&mut entry.value);
                                    // Inject handleObjects into _createQxObjectImpl
                                    if fn_name == "_createQxObjectImpl"
                                        && defining_type != "Interface"
                                        && !(defining_type == "Mixin"
                                            && class_name.as_deref() == Some("qx.core.MObjectId"))
                                        && let Expression::FunctionExpression(f) = &mut entry.value
                                    {
                                        let owner = class_name.as_deref().unwrap_or("this.constructor");
                                        self.inject_handle_objects(f, owner);
                                    }
                                    if let Some(m) = self.current_meta_mut() {
                                        m.function_name = None;
                                    }
                                } else {
                                    self.visit_object_property(entry);
                                }
                            }
                        }
                    } else {
                        self.visit_expression(&mut prop.value);
                    }
                    if let Some(m) = self.current_meta_mut() {
                        m.top_level_section = None;
                    }
                }
                "properties" => {
                    if let Expression::ObjectExpression(props_obj) = &mut prop.value {
                        for pkind in props_obj.properties.iter_mut() {
                            if let ObjectPropertyKind::ObjectProperty(pd) = pkind {
                                self.consume_jsdoc_for_span(pd.span);
                                if let Expression::ObjectExpression(cfg) = &mut pd.value {
                                    for fkind in cfg.properties.iter_mut() {
                                        if let ObjectPropertyKind::ObjectProperty(field) = fkind {
                                            let fname = prop_key_name(&field.key);
                                            if fname.as_deref() == Some("check") {
                                                self.collect_property_check_deps(&field.value);
                                            }
                                            if matches!(
                                                fname.as_deref(),
                                                Some("apply" | "transform" | "isEqual")
                                            ) && let Expression::StringLiteral(s) = &mut field.value
                                                && let Some(mangled) = self.encode_private(
                                                    js_str(&s.value),
                                                    true,
                                                    s.span,
                                                )
                                            {
                                                s.value = JSStr::from_str_in(&mangled, &self.builder);
                                                s.raw = None;
                                            }
                                            self.visit_expression(&mut field.value);
                                        }
                                    }
                                } else {
                                    self.visit_expression(&mut pd.value);
                                }
                            }
                        }
                    }
                }
                "aliases" => {
                    if let Expression::ObjectExpression(alias_obj) = &prop.value {
                        let mut map = IndexMap::new();
                        for akind in &alias_obj.properties {
                            if let ObjectPropertyKind::ObjectProperty(ap) = akind
                                && let (Some(k), Some(v)) = (
                                    prop_key_name(&ap.key),
                                    match &ap.value {
                                        Expression::StringLiteral(s) => {
                                            Some(js_str(&s.value).to_string())
                                        }
                                        Expression::Identifier(id) => {
                                            Some(id.name.as_str().to_string())
                                        }
                                        _ => None,
                                    },
                                )
                            {
                                map.insert(k, v);
                            }
                        }
                        if let Some(m) = self.current_meta_mut() {
                            m.aliases = Some(map);
                        }
                    }
                }
                "meta" => {
                    if let Expression::ObjectExpression(meta_obj) = &mut prop.value {
                        let mut map = IndexMap::new();
                        for mkind in meta_obj.properties.iter_mut() {
                            if let ObjectPropertyKind::ObjectProperty(mp) = mkind {
                                if let Some(k) = prop_key_name(&mp.key) {
                                    let v = collapse_member_expression(&mp.value);
                                    map.insert(k, v);
                                }
                                self.visit_expression(&mut mp.value);
                            }
                        }
                        if let Some(m) = self.current_meta_mut() {
                            m.theme_meta = Some(map);
                        }
                    }
                }
                _ => {
                    self.visit_expression(&mut prop.value);
                }
            }
        }

        if let Some(popped) = self.meta_stack.pop()
            && popped.class_name.as_deref() == Some(self.class_name.as_str())
        {
            self.outer_meta = Some(popped);
        }
    }

    fn ensure_create_qx_object_impl(&mut self, members_obj: &mut ObjectExpression<'a>) {
        let has_impl = members_obj.properties.iter().any(|p| {
            matches!(p, ObjectPropertyKind::ObjectProperty(prop) if prop_key_name(&prop.key).as_deref() == Some("_createQxObjectImpl"))
        });
        if has_impl {
            return;
        }
        let body_src = "return super._createQxObjectImpl(...arguments);";
        let mut ret = Parser::new(self.allocator(), body_src, SourceType::cjs()).parse();
        zero_program_spans(&mut ret.program);
        let params = ArenaBox::new_in(
            FormalParameters::new(
                SPAN,
                FormalParameterKind::FormalParameter,
                ArenaVec::new_in(&self.builder),
                None,
                &self.builder,
            ),
            &self.builder,
        );
        let body = ArenaBox::new_in(
            FunctionBody::new(SPAN, ArenaVec::new_in(&self.builder), ret.program.body, &self.builder),
            &self.builder,
        );
        let func = Expression::new_function_expression(
            SPAN,
            FunctionType::FunctionExpression,
            None,
            false,
            false,
            false,
            None,
            None,
            params,
            None,
            Some(body),
            &self.builder,
        );
        let key = PropertyKey::StaticIdentifier(ArenaBox::new_in(
            IdentifierName::new(SPAN, Ident::from_str_in("_createQxObjectImpl", &self.builder), &self.builder),
            &self.builder,
        ));
        let prop = ObjectProperty::new(
            SPAN,
            PropertyKind::Init,
            key,
            func,
            true,
            false,
            false,
            &self.builder,
        );
        members_obj
            .properties
            .push(ObjectPropertyKind::ObjectProperty(ArenaBox::new_in(prop, &self.builder)));
    }

    fn inject_handle_objects(&mut self, func: &mut Function<'a>, class_name: &str) {
        let Some(body) = func.body.as_mut() else {
            return;
        };
        let snippet = self.allocator().alloc_str(&format!(
            "{{ let object = qx.core.MObjectId.handleObjects({class_name}, this, ...arguments); if (object !== undefined) {{ return object; }} }}"
        ));
        let mut parsed = Parser::new(self.allocator(), snippet, SourceType::cjs()).parse();
        zero_program_spans(&mut parsed.program);
        if let Some(first_stmt) = parsed.program.body.into_iter().next() {
            body.statements.insert(0, first_stmt);
        }
    }

    fn rename_property_key(&self, key: &mut PropertyKey<'a>, mangled: &str) {
        match key {
            PropertyKey::StaticIdentifier(id) => {
                id.name = Ident::from_str_in(mangled, &self.builder);
            }
            PropertyKey::StringLiteral(s) => {
                s.value = JSStr::from_str_in(mangled, &self.builder);
                s.raw = None;
            }
            _ => {}
        }
    }

    fn rewrite_base_or_self_call(&mut self, call: &mut CallExpression<'a>, name: &str, this_alias: Option<&str>) -> Option<Expression<'a>> {
        let span = call.span;
        let meta = self.current_meta()?;
        let defining_type = meta.defining_type.clone();
        let meta_class_name = meta.class_name.clone();
        let super_class = meta.super_class.clone();
        let fn_name = meta.function_name.clone();

        if name == "this.self" {
            let owner = meta_class_name.as_deref().unwrap_or("this.constructor");
            return Some(expand_member_expression(span, owner, &self.builder));
        }

        if name == "this.base" || (self.es6_class_depth == 0 && (name == "super" || name.starts_with("super."))) {
            let callee_expr = if defining_type == "Mixin" {
                let mut args = ArenaVec::new_in(&self.builder);
                args.push(Argument::from(expand_member_expression(span, "this.constructor", &self.builder)));
                let mixin_ref = meta_class_name.as_deref().unwrap_or("this.constructor");
                args.push(Argument::from(expand_member_expression(span, mixin_ref, &self.builder)));
                args.push(Argument::from(Expression::new_string_literal(
                    span,
                    Str::from_str_in(fn_name.as_deref().unwrap_or(""), &self.builder),
                    None,
                    &self.builder,
                )));
                let lookup = Expression::new_call_expression(
                    span,
                    expand_member_expression(span, "qx.Mixin.baseClassMethod", &self.builder),
                    None,
                    args,
                    false,
                    &self.builder,
                );
                Expression::new_static_member_expression(
                    span,
                    lookup,
                    IdentifierName::new(span, Ident::from_str_in("call", &self.builder), &self.builder),
                    false,
                    &self.builder,
                )
            } else if fn_name.as_deref() == Some("$$constructor") {
                let sc = super_class.as_deref().unwrap_or("Object");
                expand_member_expression(span, &format!("{sc}.constructor.call"), &self.builder)
            } else if let Some(ref cn) = meta_class_name {
                let target = format!(
                    "{cn}.superclass.prototype.{}.call",
                    fn_name.as_deref().unwrap_or("")
                );
                expand_member_expression(span, &target, &self.builder)
            } else {
                let sc = super_class.as_deref().unwrap_or("Object");
                let target = format!(
                    "{sc}.prototype.{}.call",
                    fn_name.as_deref().unwrap_or("")
                );
                expand_member_expression(span, &target, &self.builder)
            };

            let this_arg = match this_alias {
                Some(alias) => Expression::new_identifier(span, Ident::from_str_in(alias, &self.builder), &self.builder),
                None => Expression::new_this_expression(span, &self.builder),
            };
            let mut new_args = call.arguments.take_in(&self.builder);
            if name.starts_with("super") {
                new_args.insert(0, Argument::from(this_arg));
            } else if !new_args.is_empty() {
                new_args[0] = Argument::from(this_arg);
            } else {
                new_args.push(Argument::from(this_arg));
            }
            return Some(Expression::new_call_expression(
                span,
                callee_expr,
                None,
                new_args,
                false,
                &self.builder,
            ));
        }

        if name == "this.base.apply" || name == "this.base.call" {
            let method = if name == "this.base.apply" { "apply" } else { "call" };
            let target = if defining_type == "Mixin" {
                format!(
                    "this.constructor.superclass.prototype.{}.call",
                    fn_name.as_deref().unwrap_or("")
                )
            } else if fn_name.as_deref() == Some("$$constructor") {
                format!("{}.constructor.{method}", super_class.as_deref().unwrap_or("Object"))
            } else {
                format!(
                    "{}.prototype.{}.base.{method}",
                    self.class_name,
                    fn_name.as_deref().unwrap_or("")
                )
            };
            let callee_expr = expand_member_expression(span, &target, &self.builder);
            let mut old_args = call.arguments.take_in(&self.builder);
            let mut new_args = ArenaVec::new_in(&self.builder);
            if let Some(arg0) = old_args.first_mut() {
                new_args.push(arg0.take_in(&self.builder));
            }
            if old_args.len() > 1 {
                let mut arg1 = old_args[1].take_in(&self.builder);
                if let Some(arg1_expr) = arg1.as_expression_mut() {
                    let owned_arg1 = arg1_expr.take_in(&self.builder);
                    let slice_call = Expression::new_call_expression(
                        span,
                        Expression::new_static_member_expression(
                            span,
                            owned_arg1,
                            IdentifierName::new(span, Ident::from_str_in("slice", &self.builder), &self.builder),
                            false,
                            &self.builder,
                        ),
                        None,
                        ArenaVec::new_in(&self.builder),
                        false,
                        &self.builder,
                    );
                    let shift_call = Expression::new_call_expression(
                        span,
                        Expression::new_static_member_expression(
                            span,
                            slice_call,
                            IdentifierName::new(span, Ident::from_str_in("shift", &self.builder), &self.builder),
                            false,
                            &self.builder,
                        ),
                        None,
                        ArenaVec::new_in(&self.builder),
                        false,
                        &self.builder,
                    );
                    new_args.push(Argument::from(shift_call));
                }
            }
            return Some(Expression::new_call_expression(
                span,
                callee_expr,
                None,
                new_args,
                false,
                &self.builder,
            ));
        }

        None
    }

    fn record_translation_call(&mut self, name: &str, call: &CallExpression<'a>) {
        let get_str_arg = |idx: usize| -> Option<String> {
            call.arguments
                .get(idx)
                .and_then(|a| a.as_expression())
                .and_then(|e| match e {
                    Expression::StringLiteral(s) => Some(js_str(&s.value).to_string()),
                    _ => None,
                })
        };
        let line_no = self.line_index.line_col(call.span.start).line;
        match name {
            "this.tr" | "this.marktr" | "qx.locale.Manager.tr" | "qx.locale.Manager.marktr" => {
                if let Some(a0) = get_str_arg(0) {
                    self.translations.push(json!({ "msgid": a0, "lineNo": line_no }));
                } else if !call.arguments.is_empty() {
                    self.add_marker("translate.invalidMessageId", Some(call.span), vec![]);
                }
            }
            "this.trn" | "qx.locale.Manager.trn" => {
                if let (Some(a0), Some(a1)) = (get_str_arg(0), get_str_arg(1)) {
                    self.translations.push(json!({ "msgid": a0, "msgid_plural": a1, "lineNo": line_no }));
                } else if call.arguments.len() >= 2 {
                    self.add_marker("translate.invalidMessageId", Some(call.span), vec![]);
                }
            }
            "this.trc" | "qx.locale.Manager.trc" => {
                if let (Some(a0), Some(a1)) = (get_str_arg(0), get_str_arg(1)) {
                    self.translations.push(json!({ "msgid": a1, "comment": a0, "lineNo": line_no }));
                } else if call.arguments.len() >= 2 {
                    self.add_marker("translate.invalidMessageId", Some(call.span), vec![]);
                }
            }
            "this.trnc" | "qx.locale.Manager.trnc" => {
                if let (Some(a0), Some(a1), Some(a2)) = (get_str_arg(0), get_str_arg(1), get_str_arg(2)) {
                    self.translations.push(json!({ "msgid": a1, "msgid_plural": a2, "comment": a0, "lineNo": line_no }));
                } else if call.arguments.len() >= 3 {
                    self.add_marker("translate.invalidMessageId", Some(call.span), vec![]);
                }
            }
            _ => {}
        }
    }
}

fn is_qx_define(name: &str) -> bool {
    matches!(
        name,
        "qx.Class.define"
            | "qx.Mixin.define"
            | "qx.Theme.define"
            | "qx.Interface.define"
            | "qx.Bootstrap.define"
    )
}

impl<'a, 'b> VisitMut<'a> for ClassAnalyser<'a, 'b> {
    fn visit_statement(&mut self, stmt: &mut Statement<'a>) {
        self.consume_jsdoc_for_span(stmt.span());
        walk_mut::walk_statement(self, stmt);
    }

    fn visit_class_body(&mut self, body: &mut ClassBody<'a>) {
        self.es6_class_depth += 1;
        walk_mut::walk_class_body(self, body);
        self.es6_class_depth -= 1;
    }

    fn visit_class(&mut self, class: &mut Class<'a>) {
        if let Some(id) = &class.id {
            self.add_declaration(id.name.as_str(), None);
        }
        walk_mut::walk_class(self, class);
    }

    fn visit_function(&mut self, func: &mut Function<'a>, flags: oxc::syntax::scope::ScopeFlags) {
        self.consume_jsdoc_for_span(func.span);
        if let Some(id) = &func.id {
            self.add_declaration(id.name.as_str(), None);
        }
        let is_class_member = self
            .current_meta()
            .is_some_and(|m| m.top_level_section.as_deref() == Some("members"));
        self.push_scope(is_class_member);
        for item in &func.params.items {
            self.collect_binding_declarations(&item.pattern);
        }
        if let Some(rest) = &func.params.rest {
            self.collect_binding_declarations(&rest.rest.argument);
        }
        walk_mut::walk_function(self, func, flags);
        self.pop_scope();
    }

    fn visit_arrow_function_expression(&mut self, arrow: &mut ArrowFunctionExpression<'a>) {
        self.consume_jsdoc_for_span(arrow.span);
        self.push_scope(false);
        for item in &arrow.params.items {
            self.collect_binding_declarations(&item.pattern);
        }
        if let Some(rest) = &arrow.params.rest {
            self.collect_binding_declarations(&rest.rest.argument);
        }
        walk_mut::walk_arrow_function_expression(self, arrow);
        self.pop_scope();
    }

    fn visit_catch_clause(&mut self, clause: &mut CatchClause<'a>) {
        self.push_scope(false);
        if let Some(param) = &clause.param {
            self.collect_binding_declarations(&param.pattern);
        }
        walk_mut::walk_catch_clause(self, clause);
        self.pop_scope();
    }

    fn visit_variable_declaration(&mut self, decl: &mut VariableDeclaration<'a>) {
        self.consume_jsdoc_for_span(decl.span);
        // Visit initializers and also record declarations + `this` aliases
        walk_mut::walk_variable_declaration(self, decl);
        for d in &decl.declarations {
            if let BindingPattern::BindingIdentifier(id) = &d.id {
                let alias = d.init.as_ref().and_then(|init| match init {
                    Expression::ThisExpression(_) => Some("this".to_string()),
                    Expression::Identifier(src) => Some(src.name.as_str().to_string()),
                    _ => None,
                });
                self.add_declaration(id.name.as_str(), alias);
            } else {
                self.collect_binding_declarations(&d.id);
            }
        }
    }

    fn visit_string_literal(&mut self, lit: &mut StringLiteral<'a>) {
        if let Some(mangled) = self.encode_private(js_str(&lit.value), false, lit.span) {
            lit.value = JSStr::from_str_in(&mangled, &self.builder);
            lit.raw = None;
        }
    }

    fn visit_identifier_reference(&mut self, id: &mut IdentifierReference<'a>) {
        if let Some(mangled) = self.encode_private(id.name.as_str(), true, id.span) {
            id.name = Ident::from_str_in(&mangled, &self.builder);
        }
    }

    fn visit_binding_identifier(&mut self, id: &mut BindingIdentifier<'a>) {
        if let Some(mangled) = self.encode_private(id.name.as_str(), true, id.span) {
            id.name = Ident::from_str_in(&mangled, &self.builder);
        }
    }

    fn visit_identifier_name(&mut self, id: &mut IdentifierName<'a>) {
        if let Some(mangled) = self.encode_private(id.name.as_str(), true, id.span) {
            id.name = Ident::from_str_in(&mangled, &self.builder);
        }
    }

    fn visit_jsx_element(&mut self, el: &mut JSXElement<'a>) {
        self.uses_jsx = true;
        walk_mut::walk_jsx_element(self, el);
    }

    fn visit_jsx_fragment(&mut self, frag: &mut JSXFragment<'a>) {
        self.uses_jsx = true;
        walk_mut::walk_jsx_fragment(self, frag);
    }

    fn visit_expression(&mut self, expr: &mut Expression<'a>) {
        // Handle CallExpression rewrites and special forms
        if let Expression::CallExpression(call) = expr {
            // Detect unshadowed `require("literal")`
            if self.is_browser
                && let Expression::Identifier(id) = &call.callee
                && id.name == "require"
                && call.arguments.len() == 1
                && !self.has_declaration("require")
                && let Some(arg0) = call.arguments.first().and_then(|a| a.as_expression())
                && let Expression::StringLiteral(s) = arg0
            {
                self.add_commonjs_module(js_str(&s.value), call.span);
                self.add_ignore("require");
            }

            let raw_name = collapse_member_expression(&call.callee);

            if is_qx_define(&raw_name) {
                self.visit_qx_define(call, &raw_name);
                return;
            }

            if raw_name == "qx.core.Environment.add" {
                if let Some(arg0) = call.arguments.first().and_then(|a| a.as_expression())
                    && let Expression::StringLiteral(s) = arg0
                {
                    self.env_provided.insert(js_str(&s.value).to_string(), true);
                }
                self.require_class("qx.core.Environment", None, None, Some("dynamic"), None);
                walk_mut::walk_call_expression(self, call);
                return;
            }

            if raw_name == "qx.core.Environment.get" || raw_name == "qx.core.Environment.select" {
                if let Some(arg0) = call.arguments.first().and_then(|a| a.as_expression())
                    && let Expression::StringLiteral(s) = arg0
                {
                    self.add_env_check(js_str(&s.value));
                }
                self.require_class("qx.core.Environment", None, None, Some("dynamic"), None);
                walk_mut::walk_call_expression(self, call);
                return;
            }

            // Resolve `this` aliases for `that.base(...)`
            let mut effective_name = raw_name.clone();
            let mut this_alias: Option<String> = None;
            if let Expression::StaticMemberExpression(m) = &call.callee
                && let Expression::Identifier(obj_id) = &m.object
                && let Some(alias) = self.resolve_this_alias(obj_id.name.as_str())
            {
                let suffix = &raw_name[obj_id.name.len()..];
                effective_name = format!("this{suffix}");
                this_alias = Some(alias);
            }

            // Translations
            self.record_translation_call(&effective_name, call);

            // Rewrite this.base / super / this.self
            if let Some(mut replaced) =
                self.rewrite_base_or_self_call(call, &effective_name, this_alias.as_deref())
            {
                self.visit_expression(&mut replaced);
                *expr = replaced;
                return;
            }

            // Dynamic usage dependency on call target prefix (`foo.bar.baz()` -> `foo.bar`)
            if !effective_name.starts_with('(')
                && !effective_name.starts_with("this.")
                && let Some(pos) = effective_name.rfind('.')
            {
                let prefix = &effective_name[..pos];
                if !self.has_declaration(prefix) && !self.global_symbols.contains(prefix) {
                    self.require_class(prefix, None, None, Some("dynamic"), None);
                }
            }

            walk_mut::walk_call_expression(self, call);
            return;
        }

        // NewExpression
        if let Expression::NewExpression(new_expr) = expr {
            let new_span = new_expr.span;
            let name = collapse_member_expression(&new_expr.callee);
            if !name.starts_with('(')
                && !name.starts_with("this.")
                && !self.has_declaration(&name)
            {
                self.require_class(&name, None, None, Some("dynamic"), None);
            }
            walk_mut::walk_new_expression(self, new_expr);
            if self.opts.add_created_at {
                let lc = self.line_index.line_col(new_span.start);
                let inner = expr.take_in(&self.builder);
                let file_str = format!("{}.js", self.class_name.replace('.', "/"));
                let mut args = ArenaVec::new_in(&self.builder);
                args.push(Argument::from(inner));
                args.push(Argument::from(Expression::new_string_literal(
                    SPAN,
                    Str::from_str_in(&file_str, &self.builder),
                    None,
                    &self.builder,
                )));
                args.push(Argument::from(Expression::new_numeric_literal(
                    SPAN,
                    f64::from(lc.line),
                    None,
                    NumberBase::Decimal,
                    &self.builder,
                )));
                args.push(Argument::from(Expression::new_numeric_literal(
                    SPAN,
                    f64::from(lc.column.unwrap_or(0)),
                    None,
                    NumberBase::Decimal,
                    &self.builder,
                )));
                args.push(Argument::from(Expression::new_boolean_literal(
                    SPAN,
                    self.opts.verbose_created_at,
                    &self.builder,
                )));
                *expr = Expression::new_call_expression(
                    SPAN,
                    expand_member_expression(SPAN, "qx.$$createdAt", &self.builder),
                    None,
                    args,
                    false,
                    &self.builder,
                );
            }
            return;
        }

        // StaticMemberExpression dependency check
        if matches!(expr, Expression::StaticMemberExpression(_)) {
            let name = collapse_member_expression(expr);
            if !name.starts_with('(') && !name.starts_with("this.") {
                let first = name.split('.').next().unwrap_or("");
                if !first.is_empty()
                    && first != "[]"
                    && !self.global_symbols.contains(first)
                    && !self.has_declaration(first)
                {
                    self.require_class(&name, None, None, None, None);
                    if self.in_member_expr_object_chain == 0
                        && first != "this"
                        && !first.starts_with("super")
                        && self.unresolved_globals.contains(first)
                        && !is_known_global(first)
                        && !self.is_ignored(&name)
                        && !self.is_ignored(first)
                        && !self.symbol_or_prefix_known(&name)
                    {
                        self.add_marker(
                            "symbol.unresolved",
                            Some(expr.span()),
                            vec![json!(name)],
                        );
                    }
                }
            }
            if let Expression::StaticMemberExpression(member) = expr {
                self.in_member_expr_object_chain += 1;
                self.visit_expression(&mut member.object);
                self.in_member_expr_object_chain -= 1;
                self.visit_identifier_name(&mut member.property);
            }
            return;
        }

        walk_mut::walk_expression(self, expr);
    }
}

/// Applies indirect load dependencies from `construct` deps, matching `Analyser.js:432-470`
/// (single pass over all classes; no multi-hop fixed-point expansion).
pub fn apply_indirect_load_dependencies(class_info: &mut IndexMap<String, DbClassInfo>) {
    let additions: Vec<(String, Vec<String>)> = class_info
        .iter()
        .map(|(class_name, info)| {
            let mut to_add = Vec::new();
            if let Some(deps) = &info.depends_on {
                for (dep_name, dep_info) in deps {
                    if dep_info.load == Some(true)
                        && let Some(target_info) = class_info.get(dep_name)
                        && let Some(target_deps) = &target_info.depends_on
                    {
                        for (c_name, c_info) in target_deps {
                            if c_info.construct == Some(true) {
                                to_add.push(c_name.clone());
                            }
                        }
                    }
                }
            }
            (class_name.clone(), to_add)
        })
        .collect();

    for (class_name, to_add) in additions {
        if to_add.is_empty() {
            continue;
        }
        if let Some(info) = class_info.get_mut(&class_name) {
            let deps = info.depends_on.get_or_insert_with(IndexMap::new);
            for dep in to_add {
                deps.entry(dep).or_default().load = Some(true);
            }
        }
    }
}

struct SpanZeroer;

impl<'a> VisitMut<'a> for SpanZeroer {
    fn visit_span(&mut self, span: &mut Span) {
        *span = SPAN;
    }
}

fn zero_program_spans<'a>(program: &mut Program<'a>) {
    SpanZeroer.visit_program(program);
}

fn build_wrapper_program<'a>(
    allocator: &'a Allocator,
    builder: &AstBuilder<'a>,
    body: &mut ArenaVec<'a, Statement<'a>>,
    class_name: &str,
    db_class_info: &DbClassInfo,
) -> Statement<'a> {
    let mut runtime_info = serde_json::Map::new();
    let mut has_load_deps = false;

    if let Some(deps) = &db_class_info.depends_on {
        let mut deps_map = serde_json::Map::new();
        for (k, v) in deps {
            let mut obj = serde_json::to_value(v).unwrap_or_else(|_| json!({}));
            if let Some(m) = obj.as_object_mut()
                && m.remove("load") == Some(Value::Bool(true))
            {
                m.insert("require".to_string(), json!(true));
                has_load_deps = true;
            }
            deps_map.insert(k.clone(), obj);
        }
        runtime_info.insert("dependsOn".to_string(), Value::Object(deps_map));
    }

    if let Some(env) = &db_class_info.environment {
        let env_val = serde_json::to_value(env).unwrap_or_else(|_| json!({}));
        if env.required.values().any(|r| r.load == Some(true)) {
            has_load_deps = true;
        }
        runtime_info.insert("environment".to_string(), env_val);
    }

    let mut stmts = ArenaVec::new_in(builder);

    // var $$dbClassInfo = { ... };
    let db_info_expr = json_to_expression(SPAN, &Value::Object(runtime_info), builder);
    let mut decls = ArenaVec::new_in(builder);
    decls.push(VariableDeclarator::new(
        SPAN,
        BindingPattern::new_binding_identifier(SPAN, Ident::from_str_in("$$dbClassInfo", builder), builder),
        None,
        Some(db_info_expr),
        false,
        builder,
    ));
    stmts.push(Statement::new_variable_declaration(
        SPAN,
        VariableDeclarationKind::Var,
        decls,
        false,
        builder,
    ));

    if has_load_deps {
        let mut args = ArenaVec::new_in(builder);
        args.push(Argument::from(Expression::new_identifier(
            SPAN,
            Ident::from_str_in("$$dbClassInfo", builder),
            builder,
        )));
        stmts.push(Statement::new_expression_statement(
            SPAN,
            Expression::new_call_expression(
                SPAN,
                expand_member_expression(SPAN, "qx.Bootstrap.executePendingDefers", builder),
                None,
                args,
                false,
                builder,
            ),
            builder,
        ));
    }

    for stmt in body.take_in(builder) {
        stmts.push(stmt);
    }

    // <class_name>.$$dbClassInfo = $$dbClassInfo;
    let assign_src = allocator.alloc_str(&format!("{class_name}.$$dbClassInfo = $$dbClassInfo;"));
    let mut parsed_assign = Parser::new(allocator, assign_src, SourceType::cjs()).parse();
    zero_program_spans(&mut parsed_assign.program);
    for s in parsed_assign.program.body {
        stmts.push(s);
    }

    let func_body = ArenaBox::new_in(
        FunctionBody::new(SPAN, ArenaVec::new_in(builder), stmts, builder),
        builder,
    );
    let params = ArenaBox::new_in(
        FormalParameters::new(
            SPAN,
            FormalParameterKind::FormalParameter,
            ArenaVec::new_in(builder),
            None,
            builder,
        ),
        builder,
    );
    let iife_fn = Expression::new_function_expression(
        SPAN,
        FunctionType::FunctionExpression,
        None,
        false,
        false,
        false,
        None,
        None,
        params,
        None,
        Some(func_body),
        builder,
    );
    Statement::new_expression_statement(
        SPAN,
        Expression::new_call_expression(
            SPAN,
            iife_fn,
            None,
            ArenaVec::new_in(builder),
            false,
            builder,
        ),
        builder,
    )
}

pub fn compile_class(
    source_text: &str,
    source_path: &Path,
    class_name: &str,
    library_namespace: &str,
    symbols: &LibrarySymbolTable,
    opts: &CompileOptions,
    mangle_prefix: Option<&str>,
) -> Result<TranspileResult, ClassFileError> {
    let allocator = Allocator::default();
    let source_type = match source_path.extension().and_then(|e| e.to_str()) {
        Some("ts") => SourceType::ts(),
        Some("tsx") => SourceType::tsx(),
        _ => SourceType::cjs().with_jsx(true),
    };

    let ret = Parser::new(&allocator, source_text, source_type).parse();
    if ret
        .diagnostics
        .iter()
        .any(|d| d.severity == oxc::diagnostics::Severity::Error)
    {
        return Err(ClassFileError::Parse {
            path: source_path.to_path_buf(),
            message: ret
                .diagnostics
                .iter()
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
                .join("; "),
        });
    }

    let mut program = ret.program;

    // Pass 1: Environment folding & dead-branch elimination
    let mut folder = EnvFolder {
        builder: AstBuilder::new(&allocator),
        env: &opts.environment,
        allow_runtime_mutations: opts
            .environment
            .get("qx.environment.allowRuntimeMutations")
            == Some(&Value::Bool(true)),
        needs_qx_core_env: false,
        eliminated_spans: Vec::new(),
    };
    folder.visit_program(&mut program);
    let needs_qx_core_env = folder.needs_qx_core_env;
    let eliminated_spans = folder.eliminated_spans;

    // Pass 2: Qooxdoo metadata, rewrites, dependencies
    let comments_snapshot: Vec<Comment> = program
        .comments
        .iter()
        .map(|c| Comment {
            span: c.span,
            attached_to: c.attached_to,
            node_id: c.node_id.clone(),
            placement: c.placement,
            kind: c.kind,
            position: c.position,
            newlines: c.newlines,
            content: c.content,
        })
        .collect();

    let unresolved_globals: HashSet<String> = SemanticBuilder::new()
        .build(&program)
        .semantic
        .scoping()
        .root_unresolved_references()
        .keys()
        .map(|k| k.as_str().to_string())
        .collect();

    let mut analyser = ClassAnalyser::new(
        &allocator,
        source_text,
        &comments_snapshot,
        &eliminated_spans,
        class_name,
        symbols,
        opts,
        mangle_prefix,
        needs_qx_core_env,
        unresolved_globals,
    );
    analyser.visit_program(&mut program);
    analyser.apply_all_unconsumed_header_jsdoc();

    let mut db_class_info = analyser.build_db_class_info();
    db_class_info.library_name = Some(library_namespace.to_string());
    db_class_info.filename = Some(source_path.to_string_lossy().to_string());

    if analyser.num_classes_defined == 0 {
        db_class_info.fatal_compile_error = Some(true);
    }

    let (code, source_map) = if opts.emit_code {
        let env_opts = if let Some(ref target) = opts.js_target {
            Some(parse_env_options(target).map_err(|message| {
                ClassFileError::InvalidTarget {
                    target: target.clone(),
                    message,
                }
            })?)
        } else {
            None
        };

        if analyser.uses_jsx || env_opts.is_some() {
            let scoping = SemanticBuilder::new().build(&program).semantic.into_scoping();
            let jsx = if analyser.uses_jsx {
                JsxOptions {
                    jsx_plugin: true,
                    runtime: JsxRuntime::Classic,
                    pragma: Some("qx.html.Jsx.createElement".to_string()),
                    pragma_frag: Some("qx.html.Jsx.FRAGMENT".to_string()),
                    throw_if_namespace: false,
                    pure: false,
                    ..JsxOptions::default()
                }
            } else {
                JsxOptions::disable()
            };
            let tf_opts = TransformOptions {
                env: env_opts.unwrap_or_default(),
                jsx,
                helper_loader: HelperLoaderOptions {
                    mode: HelperLoaderMode::External,
                    ..HelperLoaderOptions::default()
                },
                ..TransformOptions::default()
            };
            let _ = Transformer::new(&allocator, source_path, &tf_opts)
                .build_with_scoping(scoping, &mut program);
        }

        let builder = AstBuilder::new(&allocator);
        let wrapper = build_wrapper_program(
            &allocator,
            &builder,
            &mut program.body,
            class_name,
            &db_class_info,
        );
        program.body.push(wrapper);

        let cg_opts = CodegenOptions {
            source_map_path: Some(source_path.to_path_buf()),
            ..CodegenOptions::default()
        };
        let built = Codegen::new()
            .with_options(cg_opts)
            .with_source_text(source_text)
            .build(&program);
        (Some(built.code), built.map.map(|m| m.to_json_string()))
    } else {
        (None, None)
    };

    Ok(TranspileResult {
        class_name: class_name.to_string(),
        db_class_info,
        code,
        source_map,
    })
}

pub fn compile_classes_parallel(
    classes: &[(String, String, PathBuf)],
    symbols: &LibrarySymbolTable,
    opts: &CompileOptions,
) -> Vec<Result<TranspileResult, ClassFileError>> {
    classes
        .par_iter()
        .enumerate()
        .map(|(idx, (class_name, lib_ns, path))| {
            let source_text = fs::read_to_string(path).map_err(|source| ClassFileError::Io {
                path: path.clone(),
                source,
            })?;
            let prefix = format!("__P_{}_", idx + 2);
            compile_class(
                &source_text,
                path,
                class_name,
                lib_ns,
                symbols,
                opts,
                Some(&prefix),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Library;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_symbols() -> (PathBuf, LibrarySymbolTable) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_rs_cf_{nanos}"));
        fs::create_dir_all(dir.join("source/class/demo")).unwrap();
        fs::create_dir_all(dir.join("source/class/qx/core")).unwrap();
        fs::create_dir_all(dir.join("source/class/qx/ui/core")).unwrap();
        fs::write(
            dir.join("Manifest.json"),
            r#"{"info":{"name":"demo","version":"1.0.0"},"provides":{"namespace":"demo","class":"source/class"}}"#,
        )
        .unwrap();
        fs::write(dir.join("source/class/demo/App.js"), "").unwrap();
        fs::write(dir.join("source/class/demo/Helper.js"), "").unwrap();
        fs::write(dir.join("source/class/qx/Class.js"), "").unwrap();
        fs::write(dir.join("source/class/qx/core/Object.js"), "").unwrap();
        fs::write(dir.join("source/class/qx/core/Environment.js"), "").unwrap();
        fs::write(dir.join("source/class/qx/ui/core/Widget.js"), "").unwrap();
        let mut lib = Library::load_manifest(&dir).unwrap();
        lib.scan_for_classes().unwrap();
        let table = LibrarySymbolTable::from_library_dirs(&[dir.clone()]).unwrap();
        (dir, table)
    }

    #[test]
    fn transpiles_and_rewrites_qooxdoo_class() {
        let (dir, symbols) = make_temp_symbols();
        let src = r#"
            /**
             * @asset(demo/*)
             * @require(demo.Helper)
             * @ignore(globalFlag)
             */
            qx.Class.define("demo.App", {
                extend: qx.core.Object,
                construct: function () {
                    this.base(arguments);
                    this.__secret = 42;
                },
                members: {
                    __secret: null,
                    main: function () {
                        if (qx.core.Environment.get("qx.debug")) {
                            console.log(globalFlag);
                        } else {
                            new qx.ui.core.Widget();
                        }
                        this.base(arguments);
                        return this.tr("Hello");
                    }
                }
            });
        "#;
        let opts = CompileOptions::default();
        let res = compile_class(
            src,
            &dir.join("source/class/demo/App.js"),
            "demo.App",
            "demo",
            &symbols,
            &opts,
            Some("__P_2_"),
        )
        .expect("compile");

        let info = &res.db_class_info;
        assert_eq!(info.extends.as_deref(), Some("qx.core.Object"));
        assert_eq!(info.assets.as_deref(), Some(&["demo/*".to_string()][..]));
        let deps = info.depends_on.as_ref().unwrap();
        assert!(deps.contains_key("qx.Class"));
        assert!(deps.contains_key("qx.core.Object"));
        assert!(deps.contains_key("demo.Helper"));
        assert_eq!(deps["demo.Helper"].require, Some(true));
        // Dead `else` branch eliminated before dependency scan!
        assert!(!deps.contains_key("qx.ui.core.Widget"), "dead branch dep leaked: {deps:?}");
        assert_eq!(info.translations.as_ref().unwrap().len(), 1);

        let code = res.code.unwrap();
        assert!(code.contains("$$dbClassInfo"), "missing $$dbClassInfo: {code}");
        assert!(code.contains("qx.core.Object.constructor.call(this"), "missing ctor base rewrite: {code}");
        assert!(code.contains("demo.App.superclass.prototype.main.call(this"), "missing member base rewrite: {code}");
        assert!(code.contains("__secret__P_2_0"), "missing private mangle: {code}");
        assert!(code.contains("demo.App.$$dbClassInfo = $$dbClassInfo;"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn flags_unresolved_symbol_under_known_package() {
        let (dir, symbols) = make_temp_symbols();
        let src = r#"
            qx.Class.define("demo.App", {
                extend: qx.core.Object,
                members: {
                    main: function () {
                        new demo.missing.Widget();
                        console.log(demo.App.prototype.foo);
                        console.log(qx.$$loader.decodeUris);
                        console.log(demo.Helper);
                        console.log(demo);
                    }
                }
            });
        "#;
        let opts = CompileOptions::default();
        let res = compile_class(
            src,
            &dir.join("source/class/demo/App.js"),
            "demo.App",
            "demo",
            &symbols,
            &opts,
            None,
        )
        .expect("compile");

        let unresolved: Vec<&str> = res
            .db_class_info
            .markers
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter(|m| m.msg_id == "qx.tool.compiler.symbol.unresolved")
            .filter_map(|m| m.args.as_ref()?.first()?.as_str())
            .collect();

        assert_eq!(unresolved, vec!["demo.missing.Widget"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn downlevels_js_syntax_when_js_target_is_set() {
        let symbols = LibrarySymbolTable::from_library_dirs(&[]).unwrap();
        let src = r#"
            qx.Class.define("demo.Modern", {
                members: {
                    run: function(obj) {
                        var fn = x => x ?? 42;
                        return fn(obj?.value);
                    }
                }
            });
        "#;

        // Without js_target, modern syntax is preserved.
        let default_res = compile_class(
            src,
            Path::new("source/class/demo/Modern.js"),
            "demo.Modern",
            "demo",
            &symbols,
            &CompileOptions::default(),
            None,
        )
        .expect("default compile");
        let default_code = default_res.code.unwrap();
        assert!(default_code.contains("??"), "expected ?? in default output: {default_code}");
        assert!(default_code.contains("?."), "expected ?. in default output: {default_code}");
        assert!(default_code.contains("=>"), "expected => in default output: {default_code}");

        // With js_target = es2015, syntax is lowered with no ESM helper imports.
        let opts = CompileOptions {
            js_target: Some("es2015".to_string()),
            ..CompileOptions::default()
        };
        let lowered_res = compile_class(
            src,
            Path::new("source/class/demo/Modern.js"),
            "demo.Modern",
            "demo",
            &symbols,
            &opts,
            None,
        )
        .expect("es2015 compile");
        let lowered_code = lowered_res.code.unwrap();
        assert!(!lowered_code.contains("??"), "?? not lowered: {lowered_code}");
        assert!(!lowered_code.contains("?."), "?. not lowered: {lowered_code}");
        assert!(
            !lowered_code.contains("import "),
            "ESM helper import leaked into classic script: {lowered_code}"
        );
        assert!(lowered_res.source_map.is_some());

        // Invalid target returns an explicit error.
        let bad_opts = CompileOptions {
            js_target: Some("not-a-valid-target".to_string()),
            ..CompileOptions::default()
        };
        let err = compile_class(
            src,
            Path::new("source/class/demo/Modern.js"),
            "demo.Modern",
            "demo",
            &symbols,
            &bad_opts,
            None,
        );
        assert!(matches!(err, Err(ClassFileError::InvalidTarget { .. })));
    }

    #[test]
    fn env_folding_preserves_js_logical_and_equality_semantics() {
        let (dir, symbols) = make_temp_symbols();
        let src = r#"
            qx.Class.define("demo.App", {
                members: {
                    run: function (cond) {
                        var a = "" || "fallback";
                        var b = 0 || 8080;
                        var c = true && "hello";
                        var d = qx.core.Environment.get("qx.blankpage") || "other.html";
                        var e = 0 == false;
                        var f = 1 / 0;
                        if (qx.core.Environment.get("qx.debug") && cond) {
                            new qx.ui.core.Widget();
                        }
                        return [a, b, c, d, e, f];
                    }
                }
            });
        "#;
        let mut opts = CompileOptions::default();
        opts.environment.insert("qx.debug".to_string(), json!(false));
        let res = compile_class(
            src,
            &dir.join("source/class/demo/App.js"),
            "demo.App",
            "demo",
            &symbols,
            &opts,
            None,
        )
        .expect("compile");
        let code = res.code.unwrap();
        assert!(code.contains("var a = \"fallback\""), "got: {code}");
        assert!(code.contains("var b = 8080"), "got: {code}");
        assert!(code.contains("var c = \"hello\""), "got: {code}");
        assert!(code.contains("var d = \"qx/static/blank.html\""), "got: {code}");
        assert!(code.contains("var e = 0 == false"), "loose cross-type == must not fold to false: {code}");
        assert!(code.contains("var f = 1 / 0"), "div-by-zero must not fold to non-finite literal: {code}");
        let deps = res.db_class_info.depends_on.unwrap_or_default();
        assert!(
            !deps.contains_key("qx.ui.core.Widget"),
            "short-circuited false && cond branch should eliminate dead dep: {deps:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_mangling_preserves_interop_dunders_and_handles_string_before_member() {
        let (dir, symbols) = make_temp_symbols();
        let src = r#"
            qx.Class.define("demo.App", {
                construct: function (el, mod) {
                    this["__secret"] = el.__data__ || mod.__esModule;
                },
                members: {
                    __secret: null
                }
            });
        "#;
        let res = compile_class(
            src,
            &dir.join("source/class/demo/App.js"),
            "demo.App",
            "demo",
            &symbols,
            &CompileOptions::default(),
            Some("__P_2_"),
        )
        .expect("compile");
        let code = res.code.unwrap();
        assert!(code.contains("el.__data__"), "dunder __data__ must not be mangled: {code}");
        assert!(code.contains("mod.__esModule"), "__esModule must not be mangled: {code}");
        assert!(code.contains("\"__secret__P_2_0\""), "pre-declared private string should mangle: {code}");
        assert!(code.contains("__secret__P_2_0: null"), "private member should mangle: {code}");
        assert!(
            res.db_class_info.markers.is_none(),
            "unexpected markers: {:?}",
            res.db_class_info.markers
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fails_on_partial_ast_syntax_error_and_drops_dead_branch_jsdoc() {
        let (dir, symbols) = make_temp_symbols();

        // Syntax error after a valid top-level statement must fail even with partial AST.
        let broken = r#"
            var ok = 1;
            qx.Class.define("demo.App", { members: { bad( { } } });
        "#;
        let err = compile_class(
            broken,
            &dir.join("source/class/demo/App.js"),
            "demo.App",
            "demo",
            &symbols,
            &CompileOptions::default(),
            None,
        );
        assert!(matches!(err, Err(ClassFileError::Parse { .. })), "expected parse error: {err:?}");

        // JSDoc directives inside eliminated dead branches must not leak into deps/assets.
        let dead_jsdoc = r#"
            qx.Class.define("demo.App", {
                members: {
                    run: function () {
                        if (qx.core.Environment.get("qx.debug")) {
                            /**
                             * @require(demo.Helper)
                             * @asset(demo/dead/*)
                             */
                            new qx.ui.core.Widget();
                        }
                    }
                }
            });
        "#;
        let mut opts = CompileOptions::default();
        opts.environment.insert("qx.debug".to_string(), json!(false));
        let res = compile_class(
            dead_jsdoc,
            &dir.join("source/class/demo/App.js"),
            "demo.App",
            "demo",
            &symbols,
            &opts,
            None,
        )
        .expect("compile");
        let deps = res.db_class_info.depends_on.unwrap_or_default();
        assert!(!deps.contains_key("demo.Helper"), "dead JSDoc @require leaked: {deps:?}");
        assert!(res.db_class_info.assets.is_none(), "dead JSDoc @asset leaked: {:?}", res.db_class_info.assets);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wraps_new_expressions_when_add_created_at_is_enabled() {
        let (dir, symbols) = make_temp_symbols();
        let src = r#"
            qx.Class.define("demo.App", {
                members: {
                    make: function () {
                        return new qx.ui.core.Widget();
                    }
                }
            });
        "#;
        let opts = CompileOptions {
            add_created_at: true,
            verbose_created_at: true,
            ..CompileOptions::default()
        };
        let res = compile_class(
            src,
            &dir.join("source/class/demo/App.js"),
            "demo.App",
            "demo",
            &symbols,
            &opts,
            None,
        )
        .expect("compile");
        let code = res.code.unwrap();
        assert!(
            code.contains("qx.$$createdAt(new qx.ui.core.Widget(), \"demo/App.js\", 5,"),
            "expected qx.$$createdAt wrapper: {code}"
        );
        assert!(code.contains(", true)"), "expected verbose flag: {code}");
        let _ = fs::remove_dir_all(&dir);
    }
}
