use oxc::allocator::Allocator;
use oxc::codegen::{Codegen, CodegenOptions, CommentOptions};
use oxc::minifier::{CompressOptions, MangleOptions, Minifier, MinifierOptions};
use oxc::parser::Parser;
use oxc::span::SourceType;
use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MinifyError {
    #[error("failed to parse {filename}: {message}")]
    Parse { filename: String, message: String },
}

#[derive(Debug, Clone)]
pub struct MinifyOptions {
    pub mangle: bool,
    pub source_map: bool,
}

impl Default for MinifyOptions {
    fn default() -> Self {
        Self {
            mangle: true,
            source_map: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MinifyResult {
    pub code: String,
    pub map: Option<String>,
}

pub fn minify_js(
    source: &str,
    filename: &str,
    opts: &MinifyOptions,
) -> Result<MinifyResult, MinifyError> {
    let allocator = Allocator::default();
    let source_type = SourceType::from_path(filename).unwrap_or_else(|_| SourceType::cjs());
    let ret = Parser::new(&allocator, source, source_type).parse();
    if ret
        .diagnostics
        .iter()
        .any(|d| d.severity == oxc::diagnostics::Severity::Error)
    {
        return Err(MinifyError::Parse {
            filename: filename.to_string(),
            message: ret
                .diagnostics
                .iter()
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
                .join("; "),
        });
    }

    let mut program = ret.program;
    let compress = CompressOptions {
        sequences: false,
        ..CompressOptions::default()
    };
    let minifier_opts = MinifierOptions {
        mangle: opts.mangle.then(MangleOptions::default),
        mangle_properties: None,
        compress: Some(compress),
    };
    let minified = Minifier::new(minifier_opts).minify(&allocator, &mut program);

    let mut codegen_opts = CodegenOptions {
        minify: true,
        comments: CommentOptions::disabled(),
        ..CodegenOptions::default()
    };
    if opts.source_map {
        codegen_opts.source_map_path = Some(PathBuf::from(filename));
    }

    let built = Codegen::new()
        .with_options(codegen_opts)
        .with_source_text(source)
        .with_scoping(minified.scoping)
        .with_private_member_mappings(minified.class_private_mappings)
        .build(&program);

    let map = built.map.map(|m| m.to_json_string());
    Ok(MinifyResult {
        code: built.code,
        map,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minifies_qooxdoo_snippet() {
        let src = r#"
            qx.Class.define("demo.Greeter", {
                members: {
                    greet: function (longVariableName) {
                        var message = "hello " + longVariableName;
                        if (false) {
                            console.log("dead");
                        }
                        return message;
                    }
                }
            });
        "#;
        let res = minify_js(
            src,
            "Greeter.js",
            &MinifyOptions {
                mangle: true,
                source_map: true,
            },
        )
        .expect("minify");
        assert!(res.code.len() < src.len() / 2, "got: {}", res.code);
        assert!(!res.code.contains("dead"), "dead branch not eliminated: {}", res.code);
        assert!(!res.code.contains("longVariableName"), "param not mangled: {}", res.code);
        assert!(res.map.is_some());
    }

    #[test]
    fn rejects_partial_ast_syntax_errors() {
        let err = minify_js("var ok = 1; function broken( {", "broken.js", &MinifyOptions::default());
        assert!(matches!(err, Err(MinifyError::Parse { .. })));
    }
}
