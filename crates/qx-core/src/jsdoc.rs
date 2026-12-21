/// Directives extracted from Qooxdoo JSDoc comments (`/** ... */`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JsDocDirectives {
    pub uses: Vec<String>,
    pub requires: Vec<String>,
    pub optionals: Vec<String>,
    pub ignores: Vec<String>,
    pub externals: Vec<String>,
    pub assets: Vec<String>,
    pub fonts: Vec<String>,
}

impl JsDocDirectives {
    pub fn is_empty(&self) -> bool {
        self.uses.is_empty()
            && self.requires.is_empty()
            && self.optionals.is_empty()
            && self.ignores.is_empty()
            && self.externals.is_empty()
            && self.assets.is_empty()
            && self.fonts.is_empty()
    }

    pub fn merge(&mut self, other: JsDocDirectives) {
        self.uses.extend(other.uses);
        self.requires.extend(other.requires);
        self.optionals.extend(other.optionals);
        self.ignores.extend(other.ignores);
        self.externals.extend(other.externals);
        self.assets.extend(other.assets);
        self.fonts.extend(other.fonts);
    }
}

/// Parses a block comment body (without enclosing `/*` and `*/`),
/// mirroring `qx.tool.compiler.jsdoc.Parser.parseComment`.
pub fn parse_jsdoc_directives(comment_body: &str) -> JsDocDirectives {
    let mut out = JsDocDirectives::default();

    if !(comment_body.starts_with("* ")
        || comment_body.starts_with("*\n")
        || comment_body.starts_with("*\r")
        || comment_body.starts_with("*\t"))
    {
        return out;
    }
    let trimmed = comment_body.trim();

    let mut current_name: Option<String> = None;
    let mut current_body = String::new();
    let mut commands: Vec<(String, String)> = Vec::new();

    for raw_line in trimmed.lines() {
        // Strip optional leading whitespace + `*`
        let line = strip_leading_star(raw_line).trim_end();
        if line.is_empty() {
            continue;
        }

        // Strip trailing single-line comment (unless preceded by `:`, e.g. `https://`)
        let line = strip_trailing_line_comment(line).trim_end();

        // Check for `@command ...` at start of line
        if let Some((name, body)) = parse_command_line(line) {
            if let Some(prev_name) = current_name.take() {
                commands.push((prev_name, std::mem::take(&mut current_body)));
            }
            current_name = Some(name.to_string());
            current_body.push_str(body);
        } else if current_name.is_some() {
            if !current_body.is_empty() {
                current_body.push('\n');
            }
            current_body.push_str(line);
        }
    }

    if let Some(prev_name) = current_name {
        commands.push((prev_name, current_body));
    }

    for (name, raw_body) in commands {
        let body = strip_outer_parens(raw_body.trim()).trim();
        if body.is_empty() {
            continue;
        }
        match name.as_str() {
            "@use" => out.uses.push(body.to_string()),
            "@require" => out.requires.push(body.to_string()),
            "@optional" => out.optionals.push(body.to_string()),
            "@ignore" => out.ignores.push(body.to_string()),
            "@external" => out.externals.push(body.to_string()),
            "@asset" => out.assets.push(body.to_string()),
            "@usefont" => out.fonts.push(body.to_string()),
            _ => {}
        }
    }

    out
}

fn strip_leading_star(line: &str) -> &str {
    let trimmed = line.trim_start_matches([' ', '\t']);
    trimmed.strip_prefix('*').unwrap_or(line)
}

fn strip_trailing_line_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    for i in 1..bytes.len().saturating_sub(1) {
        if bytes[i] == b'/' && bytes[i + 1] == b'/' && bytes[i - 1] != b':' {
            return &line[..i];
        }
    }
    line
}

fn parse_command_line(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix('@')?;
    let name_len = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    if name_len == 0 {
        return None;
    }
    let name = &trimmed[..name_len + 1];
    let body = &rest[name_len..];
    Some((name, body))
}

fn strip_outer_parens(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(inner) = trimmed.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        inner
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_qooxdoo_directives() {
        let comment = r#"*
         * @asset(desk/*)
         * @ignore (desk_startup_script)
         * @ignore(desk.auto, foo.Bar.*)
         * @require(qxl.dialog.Dialog)
         * @use(qx.log.appender.Console)
         * @optional(some.Opt)
         * @external(https://example.com/lib.js) // keep url
         * @usefont(MaterialIcons)
         "#;
        let d = parse_jsdoc_directives(comment);
        assert_eq!(d.assets, vec!["desk/*"]);
        assert_eq!(d.ignores, vec!["desk_startup_script", "desk.auto, foo.Bar.*"]);
        assert_eq!(d.requires, vec!["qxl.dialog.Dialog"]);
        assert_eq!(d.uses, vec!["qx.log.appender.Console"]);
        assert_eq!(d.optionals, vec!["some.Opt"]);
        assert_eq!(d.externals, vec!["https://example.com/lib.js"]);
        assert_eq!(d.fonts, vec!["MaterialIcons"]);
    }

    #[test]
    fn ignores_non_jsdoc_block_comment() {
        let comment = " * @asset(desk/*)\n";
        assert!(parse_jsdoc_directives(comment).is_empty());

        let license = "*****************************************************\n * @ignore(foo)\n";
        assert!(parse_jsdoc_directives(license).is_empty());
    }
}
