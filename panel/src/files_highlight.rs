//! 文件预览的纯文本处理：语言识别、语法着色、Markdown 阅读视图、折行、
//! 查找、十六进制排版、图片头解析与非 UTF-8 解码回退。
//!
//! 全部是纯函数（除 `encoding_rs`），便于单测；不依赖 Slint 类型，颜色在控制器里映射。

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Plain,
    Keyword,
    Str,
    Comment,
    Number,
    Func,
    Type,
    Op,
    Heading,
    Bold,
    Emph,
    Code,
    Quote,
    Link,
    Tag,
    Attr,
    Dim,
}

#[derive(Clone, Debug)]
pub struct VisualRow {
    pub line_no: usize,
    /// 是否由自动折行产生的续行（不显示行号）
    pub cont: bool,
    pub cells: Vec<(char, Style)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RenderRun {
    pub row: i32,
    pub col: i32,
    pub width: i32,
    pub text: String,
    pub style: Style,
    pub bold: bool,
    /// 0 无高亮，1 查找命中，2 当前命中
    pub highlight: u8,
}

pub fn char_width(c: char) -> usize {
    let u = c as u32;
    // 常见 CJK / 全角范围按 2 格；等宽字体下 Noto Sans Mono CJK 正是双宽。
    if c == '\t' {
        return 1;
    }
    let wide = matches!(u,
        0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF |
        0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 |
        0x1F300..=0x1FAFF | 0x20000..=0x3FFFD);
    if wide { 2 } else { 1 }
}

// ────────────────────────── 语言识别 ──────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Plain,
    Json,
    Js,
    Rust,
    Go,
    C,
    Python,
    Shell,
    Toml,
    Yaml,
    Ini,
    Html,
    Css,
    Markdown,
    Sql,
    Lua,
    Java,
    Log,
}

pub fn detect_lang(name: &str) -> Lang {
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    match ext {
        "json" | "jsonc" => Lang::Json,
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" => Lang::Js,
        "rs" => Lang::Rust,
        "go" => Lang::Go,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" => Lang::C,
        "py" | "pyw" => Lang::Python,
        "sh" | "bash" | "zsh" | "fish" => Lang::Shell,
        "toml" => Lang::Toml,
        "yml" | "yaml" => Lang::Yaml,
        "ini" | "conf" | "cfg" | "properties" | "service" | "desktop" => Lang::Ini,
        "html" | "htm" | "xhtml" | "xml" | "svg" => Lang::Html,
        "css" | "scss" | "less" => Lang::Css,
        "md" | "markdown" | "mkd" => Lang::Markdown,
        "sql" => Lang::Sql,
        "lua" => Lang::Lua,
        "java" | "kt" | "kts" => Lang::Java,
        "log" => Lang::Log,
        _ => match lower.as_str() {
            "makefile" | "gnumakefile" | "dockerfile" | "containerfile" => Lang::Shell,
            "cargo.lock" => Lang::Toml,
            _ if lower.starts_with(".bash") || lower.starts_with(".zsh") => Lang::Shell,
            _ if lower.starts_with(".env") => Lang::Ini,
            _ => Lang::Plain,
        },
    }
}

pub fn lang_label(lang: Lang) -> &'static str {
    match lang {
        Lang::Plain => "纯文本",
        Lang::Json => "JSON",
        Lang::Js => "JavaScript / TypeScript",
        Lang::Rust => "Rust",
        Lang::Go => "Go",
        Lang::C => "C / C++",
        Lang::Python => "Python",
        Lang::Shell => "Shell",
        Lang::Toml => "TOML",
        Lang::Yaml => "YAML",
        Lang::Ini => "INI / 配置",
        Lang::Html => "HTML / XML",
        Lang::Css => "CSS",
        Lang::Markdown => "Markdown",
        Lang::Sql => "SQL",
        Lang::Lua => "Lua",
        Lang::Java => "Java / Kotlin",
        Lang::Log => "日志",
    }
}

impl Lang {
    pub fn is_markdown(self) -> bool {
        self == Lang::Markdown
    }

    fn keywords(self) -> &'static [&'static str] {
        match self {
            Lang::Js => &[
                "const",
                "let",
                "var",
                "function",
                "return",
                "if",
                "else",
                "for",
                "while",
                "class",
                "extends",
                "new",
                "this",
                "import",
                "from",
                "export",
                "default",
                "async",
                "await",
                "try",
                "catch",
                "finally",
                "throw",
                "typeof",
                "instanceof",
                "switch",
                "case",
                "break",
                "continue",
                "true",
                "false",
                "null",
                "undefined",
                "interface",
                "type",
                "enum",
                "public",
                "private",
                "protected",
                "readonly",
                "static",
                "void",
                "in",
                "of",
                "as",
            ],
            Lang::Rust => &[
                "fn",
                "let",
                "mut",
                "pub",
                "use",
                "mod",
                "struct",
                "enum",
                "impl",
                "trait",
                "for",
                "while",
                "loop",
                "if",
                "else",
                "match",
                "return",
                "break",
                "continue",
                "const",
                "static",
                "unsafe",
                "async",
                "await",
                "move",
                "ref",
                "where",
                "as",
                "in",
                "self",
                "Self",
                "super",
                "crate",
                "true",
                "false",
                "Some",
                "None",
                "Ok",
                "Err",
                "type",
                "dyn",
                "box",
                "extern",
                "vis",
                "macro_rules",
                "select",
            ],
            Lang::Go => &[
                "package",
                "import",
                "func",
                "var",
                "const",
                "type",
                "struct",
                "interface",
                "return",
                "if",
                "else",
                "for",
                "range",
                "switch",
                "case",
                "default",
                "break",
                "continue",
                "go",
                "defer",
                "chan",
                "map",
                "make",
                "new",
                "nil",
                "true",
                "false",
                "select",
                "goto",
            ],
            Lang::C => &[
                "int",
                "char",
                "long",
                "short",
                "float",
                "double",
                "void",
                "unsigned",
                "signed",
                "struct",
                "union",
                "enum",
                "typedef",
                "const",
                "static",
                "extern",
                "return",
                "if",
                "else",
                "for",
                "while",
                "do",
                "switch",
                "case",
                "default",
                "break",
                "continue",
                "sizeof",
                "class",
                "public",
                "private",
                "protected",
                "namespace",
                "using",
                "template",
                "typename",
                "auto",
                "nullptr",
                "true",
                "false",
                "new",
                "delete",
                "this",
                "virtual",
                "override",
                "constexpr",
            ],
            Lang::Python => &[
                "def", "class", "import", "from", "as", "return", "if", "elif", "else", "for", "while", "in", "not",
                "and", "or", "is", "None", "True", "False", "try", "except", "finally", "with", "lambda", "yield",
                "pass", "break", "continue", "global", "nonlocal", "raise", "assert", "del", "async", "await",
            ],
            Lang::Shell => &[
                "if", "then", "else", "elif", "fi", "for", "while", "do", "done", "case", "esac", "in", "function",
                "return", "exit", "export", "local", "readonly", "set", "unset", "echo", "cd", "source", "alias",
                "test", "true", "false",
            ],
            Lang::Toml => &["true", "false"],
            Lang::Yaml => &["true", "false", "null", "yes", "no", "on", "off"],
            Lang::Ini => &["true", "false", "yes", "no", "on", "off"],
            Lang::Sql => &[
                "SELECT", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE", "CREATE", "TABLE",
                "INDEX", "DROP", "ALTER", "JOIN", "LEFT", "RIGHT", "INNER", "ON", "AND", "OR", "NOT", "NULL", "ORDER",
                "BY", "GROUP", "LIMIT", "AS", "DISTINCT", "HAVING", "UNION", "PRIMARY", "KEY", "DEFAULT", "select",
                "from", "where", "insert", "into", "values", "update", "set", "delete", "create", "table", "order",
                "by", "limit",
            ],
            Lang::Lua => &[
                "function", "local", "end", "if", "then", "else", "elseif", "for", "while", "do", "return", "break",
                "true", "false", "nil", "and", "or", "not", "in", "repeat", "until",
            ],
            Lang::Java => &[
                "public",
                "private",
                "protected",
                "class",
                "interface",
                "enum",
                "extends",
                "implements",
                "static",
                "final",
                "void",
                "int",
                "long",
                "double",
                "float",
                "boolean",
                "char",
                "byte",
                "short",
                "return",
                "if",
                "else",
                "for",
                "while",
                "do",
                "switch",
                "case",
                "default",
                "break",
                "continue",
                "new",
                "this",
                "super",
                "import",
                "package",
                "try",
                "catch",
                "finally",
                "throw",
                "throws",
                "true",
                "false",
                "null",
                "fun",
                "val",
                "var",
                "when",
                "object",
                "data",
                "override",
                "suspend",
                "is",
                "as",
                "in",
            ],
            Lang::Html | Lang::Css | Lang::Json | Lang::Log | Lang::Plain | Lang::Markdown => &[],
        }
    }

    fn line_comments(self) -> &'static [&'static str] {
        match self {
            Lang::Json | Lang::Html | Lang::Css | Lang::Log | Lang::Plain | Lang::Markdown => &[],
            Lang::Python | Lang::Shell | Lang::Toml | Lang::Yaml => &["#"],
            Lang::Ini => &["#", ";"],
            Lang::Sql | Lang::Lua => &["--"],
            _ => &["//"],
        }
    }

    fn has_block_comment(self) -> bool {
        matches!(
            self,
            Lang::Js | Lang::Rust | Lang::Go | Lang::C | Lang::Css | Lang::Java | Lang::Sql
        )
    }
}

// ────────────────────────── 语法着色 ──────────────────────────

fn push_span(out: &mut Vec<(char, Style)>, text: &str, style: Style) {
    out.extend(text.chars().map(|c| (c, style)));
}

fn style_ident(word: &str, lang: Lang, next_non_space: Option<char>, prev_non_space: Option<char>) -> Style {
    if lang == Lang::Json {
        return Style::Plain;
    }
    if lang.keywords().contains(&word) {
        return Style::Keyword;
    }
    if lang == Lang::Python && (word == "self" || word == "cls") {
        return Style::Type;
    }
    if next_non_space == Some('(') {
        return Style::Func;
    }
    if prev_non_space == Some('.') {
        return Style::Plain;
    }
    if word.chars().next().map(|c| c.is_uppercase()).unwrap_or(false) && word.chars().any(|c| c.is_lowercase()) {
        return Style::Type;
    }
    Style::Plain
}

fn highlight_generic(text: &str, lang: Lang) -> Vec<Vec<(char, Style)>> {
    let mut result = Vec::new();
    let mut in_block = false;
    let chars: Vec<char> = text.chars().filter(|c| *c != '\r').collect();
    let mut i = 0usize;
    let comments = lang.line_comments();
    let has_block = lang.has_block_comment();
    let mut line = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            result.push(std::mem::take(&mut line));
            i += 1;
            continue;
        }
        if in_block {
            if c == '*' && chars.get(i + 1) == Some(&'/') {
                push_span(&mut line, "*/", Style::Comment);
                in_block = false;
                i += 2;
            } else {
                line.push((c, Style::Comment));
                i += 1;
            }
            continue;
        }
        // 行注释
        if !comments.is_empty() {
            let rest: String = chars[i..chars.len().min(i + 2)].iter().collect();
            if comments.iter().any(|p| rest.starts_with(p)) {
                while i < chars.len() && chars[i] != '\n' {
                    line.push((chars[i], Style::Comment));
                    i += 1;
                }
                continue;
            }
        }
        // 块注释
        if has_block && c == '/' && chars.get(i + 1) == Some(&'*') {
            push_span(&mut line, "/*", Style::Comment);
            in_block = true;
            i += 2;
            continue;
        }
        // 字符串
        if c == '"' || c == '\'' || (c == '`' && matches!(lang, Lang::Js | Lang::Shell)) {
            let quote = c;
            let start = i;
            i += 1;
            while i < chars.len() && chars[i] != '\n' {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            let is_key = lang == Lang::Json && {
                let mut j = i;
                while j < chars.len() && chars[j].is_whitespace() && chars[j] != '\n' {
                    j += 1;
                }
                chars.get(j) == Some(&':')
            };
            push_span(&mut line, &s, if is_key { Style::Attr } else { Style::Str });
            continue;
        }
        // 数字
        if c.is_ascii_digit() && (i == 0 || !chars[i - 1].is_alphanumeric() && chars[i - 1] != '_') {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_' || chars[i] == 'x')
            {
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            push_span(&mut line, &s, Style::Number);
            continue;
        }
        // 标识符
        if c.is_alphabetic() || c == '_' || c == '$' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_alphanumeric()
                    || chars[i] == '_'
                    || chars[i] == '$'
                    || chars[i] == '-' && matches!(lang, Lang::Html))
            {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let mut next = None;
            let mut j = i;
            while j < chars.len() && (chars[j] == ' ' || chars[j] == '\t') {
                j += 1;
            }
            if j < chars.len() {
                next = Some(chars[j]);
            }
            let mut prev = None;
            let mut k = start;
            while k > 0 && (chars[k - 1] == ' ' || chars[k - 1] == '\t') {
                k -= 1;
            }
            if k > 0 {
                prev = Some(chars[k - 1]);
            }
            let style = style_ident(&word, lang, next, prev);
            push_span(&mut line, &word, style);
            continue;
        }
        // 运算符/标点
        let style = if "{}[]()<>+-*/%=!&|^~?:;,.".contains(c) { Style::Op } else { Style::Plain };
        line.push((c, style));
        i += 1;
    }
    result.push(line);
    result
}

fn highlight_html(text: &str) -> Vec<Vec<(char, Style)>> {
    let mut result = Vec::new();
    let mut line = Vec::new();
    let mut in_tag = false;
    let mut in_comment = false;
    let chars: Vec<char> = text.chars().filter(|c| *c != '\r').collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            result.push(std::mem::take(&mut line));
            i += 1;
            continue;
        }
        if in_comment {
            if c == '-' && chars.get(i + 1) == Some(&'-') && chars.get(i + 2) == Some(&'>') {
                push_span(&mut line, "-->", Style::Comment);
                in_comment = false;
                i += 3;
            } else {
                line.push((c, Style::Comment));
                i += 1;
            }
            continue;
        }
        if c == '<' && chars.get(i + 1) == Some(&'!') && chars.get(i + 2) == Some(&'-') {
            push_span(&mut line, "<!--", Style::Comment);
            in_comment = true;
            i += 4;
            continue;
        }
        if c == '<' {
            in_tag = true;
            line.push((c, Style::Tag));
            i += 1;
            continue;
        }
        if c == '>' {
            in_tag = false;
            line.push((c, Style::Tag));
            i += 1;
            continue;
        }
        if in_tag {
            if c == '"' || c == '\'' {
                let quote = c;
                let start = i;
                i += 1;
                while i < chars.len() && chars[i] != quote && chars[i] != '\n' {
                    i += 1;
                }
                if i < chars.len() && chars[i] == quote {
                    i += 1;
                }
                let s: String = chars[start..i].iter().collect();
                push_span(&mut line, &s, Style::Str);
                continue;
            }
            if c.is_alphabetic() || c == '_' || c == '-' || c == ':' {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || matches!(chars[i], '_' | '-' | ':' | '.')) {
                    i += 1;
                }
                let w: String = chars[start..i].iter().collect();
                let style = if i < chars.len() && chars[i] == '=' { Style::Attr } else { Style::Tag };
                push_span(&mut line, &w, style);
                continue;
            }
            line.push((c, Style::Op));
            i += 1;
            continue;
        }
        line.push((c, Style::Plain));
        i += 1;
    }
    result.push(line);
    result
}

fn highlight_log(text: &str) -> Vec<Vec<(char, Style)>> {
    let mut result = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let mut line = Vec::new();
        let mut rest = raw;
        // 常见时间前缀（字符数取前 19 位）
        let prefix_len: usize = raw.char_indices().nth(19).map(|(i, _)| i).unwrap_or(raw.len());
        let head = &raw[..prefix_len];
        if head.len() >= 19
            && head.chars().filter(|c| c.is_ascii_digit() || *c == '-' || *c == ':' || *c == ' ').count() >= 17
        {
            push_span(&mut line, head, Style::Dim);
            rest = &raw[prefix_len..];
        }
        for tok in rest.split_inclusive([' ', '\t']) {
            let style = match tok.trim() {
                "ERROR" | "FATAL" | "CRITICAL" | "ERR" | "FAIL" | "panic" => Style::Keyword,
                "WARN" | "WARNING" => Style::Attr,
                "INFO" | "DEBUG" | "TRACE" => Style::Type,
                _ => Style::Plain,
            };
            push_span(&mut line, tok, style);
        }
        result.push(line);
    }
    result
}

fn highlight_markdown_source(text: &str) -> Vec<Vec<(char, Style)>> {
    let mut out = Vec::new();
    let mut fence: Option<String> = None;
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let marker: String = trimmed.chars().take(3).collect();
            if fence.as_deref() == Some(marker.as_str()) {
                fence = None;
            } else if fence.is_none() {
                fence = Some(marker);
            }
            out.push(raw.chars().map(|c| (c, Style::Comment)).collect());
            continue;
        }
        if let Some(m) = &fence {
            let lang = language_from_fence(trimmed_or_info(raw));
            let lines = highlight_generic(raw, lang);
            out.extend(lines);
            let _ = m;
            continue;
        }
        if trimmed.starts_with('#') {
            out.push(raw.chars().map(|c| (c, Style::Heading)).collect());
        } else if trimmed.starts_with('>') {
            out.push(raw.chars().map(|c| (c, Style::Quote)).collect());
        } else {
            // 行内强调/代码简化着色
            let mut line = Vec::new();
            let mut in_code = false;
            let mut bold = false;
            let cs: Vec<char> = raw.chars().collect();
            let mut i = 0usize;
            while i < cs.len() {
                if cs[i] == '`' {
                    in_code = !in_code;
                    line.push((' ', Style::Code));
                    i += 1;
                    continue;
                }
                if cs[i] == '*' && cs.get(i + 1) == Some(&'*') {
                    bold = !bold;
                    i += 2;
                    continue;
                }
                let style = if in_code {
                    Style::Code
                } else if bold {
                    Style::Bold
                } else {
                    Style::Plain
                };
                line.push((cs[i], style));
                i += 1;
            }
            out.push(line);
        }
    }
    out
}

fn trimmed_or_info(raw: &str) -> &str {
    raw.trim()
}

fn language_from_fence(info: &str) -> Lang {
    let tag = info.trim().trim_start_matches("```").trim_start_matches("~~~").trim();
    match tag.to_ascii_lowercase().as_str() {
        "rust" | "rs" => Lang::Rust,
        "python" | "py" => Lang::Python,
        "json" | "jsonc" => Lang::Json,
        "js" | "javascript" | "ts" | "typescript" => Lang::Js,
        "sh" | "bash" | "shell" | "zsh" => Lang::Shell,
        "toml" => Lang::Toml,
        "yaml" | "yml" => Lang::Yaml,
        "html" | "xml" => Lang::Html,
        "css" => Lang::Css,
        "sql" => Lang::Sql,
        "go" => Lang::Go,
        "c" | "cpp" | "c++" => Lang::C,
        "java" | "kotlin" | "kt" => Lang::Java,
        "lua" => Lang::Lua,
        _ => Lang::Plain,
    }
}

pub fn highlight_source(text: &str, lang: Lang) -> Vec<Vec<(char, Style)>> {
    match lang {
        Lang::Html => highlight_html(text),
        Lang::Log => highlight_log(text),
        Lang::Markdown => highlight_markdown_source(text),
        _ => highlight_generic(text, lang),
    }
}

/// Markdown 阅读视图：去掉标记、按块给样式；代码块按语言着色。
pub fn render_markdown(text: &str) -> Vec<Vec<(char, Style)>> {
    let mut out: Vec<Vec<(char, Style)>> = Vec::new();
    let mut fence: Option<(String, Lang)> = None;
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            if fence.is_some() {
                fence = None;
            } else {
                let marker = trimmed[..3].to_string();
                let lang = language_from_fence(trimmed);
                fence = Some((marker, lang));
            }
            out.push(Vec::new());
            continue;
        }
        if let Some((_, lang)) = &fence {
            let lines = highlight_generic(raw, *lang);
            out.extend(lines);
            continue;
        }
        if trimmed.is_empty() {
            out.push(Vec::new());
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('#') {
            let title = rest.trim_start_matches('#').trim();
            let mut line = Vec::new();
            push_span(&mut line, title, Style::Heading);
            out.push(line);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('>') {
            let mut line = vec![('│', Style::Quote), (' ', Style::Quote)];
            for (c, _) in inline_md(rest.trim_start()) {
                let style = if c == ' ' { Style::Quote } else { Style::Plain };
                line.push((c, style));
            }
            out.push(line);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            let mut line = vec![('•', Style::Keyword), (' ', Style::Plain)];
            line.extend(inline_md(rest));
            out.push(line);
            continue;
        }
        if trimmed == "---" || trimmed == "***" {
            out.push(vec![('─', Style::Dim); 40]);
            continue;
        }
        out.push(inline_md(trimmed));
    }
    out
}

fn inline_md(s: &str) -> Vec<(char, Style)> {
    let mut out = Vec::new();
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    let mut bold = false;
    let mut emph = false;
    while i < cs.len() {
        let c = cs[i];
        if c == '`' {
            let mut j = i + 1;
            while j < cs.len() && cs[j] != '`' {
                j += 1;
            }
            if j < cs.len() {
                for ch in &cs[i + 1..j] {
                    out.push((*ch, Style::Code));
                }
                i = j + 1;
                continue;
            }
        }
        if c == '*' && cs.get(i + 1) == Some(&'*') {
            bold = !bold;
            i += 2;
            continue;
        }
        if (c == '*' || c == '_') && !bold {
            if emph {
                emph = false;
            } else if i + 1 < cs.len() && !cs[i + 1].is_whitespace() {
                emph = true;
            }
            i += 1;
            continue;
        }
        if c == '[' {
            // [text](url) → text (url)
            let mut j = i + 1;
            while j < cs.len() && cs[j] != ']' {
                j += 1;
            }
            if j + 1 < cs.len() && cs[j + 1] == '(' {
                let mut k = j + 2;
                while k < cs.len() && cs[k] != ')' {
                    k += 1;
                }
                if k < cs.len() {
                    for ch in &cs[i + 1..j] {
                        out.push((*ch, Style::Link));
                    }
                    out.push((' ', Style::Plain));
                    out.push(('(', Style::Dim));
                    for ch in &cs[j + 2..k] {
                        out.push((*ch, Style::Dim));
                    }
                    out.push((')', Style::Dim));
                    i = k + 1;
                    continue;
                }
            }
        }
        let style = if bold {
            Style::Bold
        } else if emph {
            Style::Emph
        } else if c.is_ascii() && (c == '#' || c == '|' || c == '-' || c == ':') {
            Style::Dim
        } else {
            Style::Plain
        };
        out.push((c, style));
        i += 1;
    }
    out
}

// ────────────────────────── 折行与渲染窗口 ──────────────────────────

pub fn wrap_lines(lines: &[Vec<(char, Style)>], cols: usize) -> Vec<VisualRow> {
    let cols = cols.max(8);
    let mut rows = Vec::with_capacity(lines.len());
    for (idx, line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let mut cur: Vec<(char, Style)> = Vec::new();
        let mut width = 0usize;
        let mut first = true;
        for (c, style) in line.iter().copied() {
            if c == '\t' {
                let spaces = 4 - (width % 4);
                for _ in 0..spaces {
                    if width + 1 > cols {
                        rows.push(VisualRow { line_no, cont: !first, cells: std::mem::take(&mut cur) });
                        first = false;
                        width = 0;
                    }
                    cur.push((' ', style));
                    width += 1;
                }
                continue;
            }
            let w = char_width(c);
            if width + w > cols && !cur.is_empty() {
                rows.push(VisualRow { line_no, cont: !first, cells: std::mem::take(&mut cur) });
                first = false;
                width = 0;
            }
            cur.push((c, style));
            width += w;
            // 跳过孤立控制字符（保留普通空格）
            if c.is_control() && c != '\t' {
                cur.pop();
                width -= w;
            }
        }
        rows.push(VisualRow { line_no, cont: !first, cells: cur });
    }
    rows
}

/// 全量查找：返回 `(visual_row, start_cell, cell_len)`（大小写不敏感，逐字符）。
pub fn find_matches(rows: &[VisualRow], query: &str) -> Vec<(usize, usize, usize)> {
    let q: Vec<char> = query.chars().flat_map(|c| c.to_lowercase()).collect();
    if q.is_empty() {
        return Vec::new();
    }
    let qlen = q.len();
    let mut out = Vec::new();
    for (ri, row) in rows.iter().enumerate() {
        if row.cells.len() < qlen {
            continue;
        }
        let lower: Vec<Vec<char>> = row.cells.iter().map(|(c, _)| c.to_lowercase().collect()).collect();
        let mut i = 0usize;
        while i + qlen <= lower.len() {
            let mut ok = true;
            for j in 0..qlen {
                if lower[i + j].len() != 1 || lower[i + j][0] != q[j] {
                    ok = false;
                    break;
                }
            }
            if ok {
                out.push((ri, i, qlen));
                i += qlen;
            } else {
                i += 1;
            }
        }
    }
    out
}

/// 生成可见窗口的绘制段。`top` 为首个可见视觉行，`visible` 为行数。
/// 行号栏宽度由总行数决定，内容从 `gutter + 1` 列开始。
#[allow(clippy::too_many_arguments)]
pub fn render_window(
    rows: &[VisualRow],
    top: usize,
    visible: usize,
    total_lines: usize,
    matches: &[(usize, usize, usize)],
    current: Option<usize>,
) -> Vec<RenderRun> {
    let gutter = total_lines.max(1).to_string().len().max(3);
    let content_col = (gutter + 1) as i32;
    let end = (top + visible).min(rows.len());
    let mut out: Vec<RenderRun> = Vec::new();
    for (ri, row) in rows.iter().enumerate().take(end).skip(top) {
        let vr = (ri - top) as i32;
        if !row.cont {
            let label = format!("{:>width$}", row.line_no, width = gutter);
            out.push(RenderRun {
                row: vr,
                col: 0,
                width: gutter as i32,
                text: label,
                style: Style::Dim,
                bold: false,
                highlight: 0,
            });
        }
        // 本行命中的匹配
        let row_matches: Vec<(usize, usize, usize, u8)> = matches
            .iter()
            .enumerate()
            .filter(|(_, m)| m.0 == ri)
            .map(|(mi, m)| (m.1, m.2, 1usize, if Some(mi) == current { 2 } else { 1 }))
            .map(|(s, l, _, hi)| (s, l, 0usize, hi))
            .collect();
        if row.cells.is_empty() {
            continue;
        }
        let mut col = content_col;
        let mut run_start_col = 0i32;
        let mut run_text = String::new();
        let mut run_style = row.cells[0].1;
        let mut run_hi: u8 = 0;
        let flush = |out: &mut Vec<RenderRun>,
                     run_text: &mut String,
                     run_start_col: i32,
                     run_style: Style,
                     run_hi: u8,
                     vr: i32| {
            if !run_text.is_empty() {
                out.push(RenderRun {
                    row: vr,
                    col: run_start_col,
                    width: run_text.chars().map(char_width).sum::<usize>() as i32,
                    text: std::mem::take(run_text),
                    style: run_style,
                    bold: matches!(run_style, Style::Bold | Style::Heading | Style::Keyword),
                    highlight: run_hi,
                });
            }
        };
        for (cell_idx, (c, style)) in row.cells.iter().enumerate() {
            let mut hi = 0u8;
            for (s, l, _, h) in &row_matches {
                if cell_idx >= *s && cell_idx < s + l {
                    hi = *h;
                    break;
                }
            }
            if run_text.is_empty() {
                run_start_col = col;
                run_style = *style;
                run_hi = hi;
            } else if *style != run_style || hi != run_hi {
                flush(&mut out, &mut run_text, run_start_col, run_style, run_hi, vr);
                run_start_col = col;
                run_style = *style;
                run_hi = hi;
            }
            run_text.push(*c);
            col += char_width(*c) as i32;
        }
        flush(&mut out, &mut run_text, run_start_col, run_style, run_hi, vr);
    }
    out
}

// ────────────────────────── 十六进制 ──────────────────────────

pub struct HexPage {
    pub rows: Vec<(String, String, String)>,
}

pub fn hex_page(data: &[u8], base_offset: u64) -> HexPage {
    let mut rows = Vec::new();
    for (i, chunk) in data.chunks(16).enumerate() {
        let offset = base_offset + (i * 16) as u64;
        let mut hex = String::new();
        let mut ascii = String::new();
        for (j, b) in chunk.iter().enumerate() {
            hex.push_str(&format!("{b:02x}"));
            if j < 15 {
                hex.push(' ');
            }
            let ch = if (0x20..=0x7e).contains(b) { *b as char } else { '.' };
            ascii.push(ch);
        }
        // 补齐 16 字节
        let pad = 16 - chunk.len();
        for _ in 0..pad {
            hex.push_str("   ");
        }
        rows.push((format!("{offset:08x}"), hex, ascii));
    }
    HexPage { rows }
}

// ────────────────────────── 图片头解析 ──────────────────────────

pub fn image_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() >= 24 && data.starts_with(b"\x89PNG\r\n\x1a\n") {
        let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
        let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
        return Some((w, h));
    }
    if data.len() >= 10 && (data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([data[6], data[7]]) as u32;
        let h = u16::from_le_bytes([data[8], data[9]]) as u32;
        return Some((w, h));
    }
    if data.len() >= 26 && data.starts_with(b"BM") {
        let w = i32::from_le_bytes([data[18], data[19], data[20], data[21]]).unsigned_abs();
        let h = i32::from_le_bytes([data[22], data[23], data[24], data[25]]).unsigned_abs();
        return Some((w, h));
    }
    if data.len() >= 4 && data.starts_with(&[0xFF, 0xD8]) {
        let mut i = 2usize;
        while i + 9 < data.len() {
            if data[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = data[i + 1];
            if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
                i += 2;
                continue;
            }
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            let len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
            if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                let h = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
                let w = u16::from_be_bytes([data[i + 7], data[i + 8]]) as u32;
                return Some((w, h));
            }
            if len < 2 {
                break;
            }
            i += 2 + len;
        }
        return None;
    }
    if data.len() >= 30 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        match &data[12..16] {
            b"VP8X" => {
                let w = 1 + u32::from_le_bytes([data[24], data[25], data[26], 0]);
                let h = 1 + u32::from_le_bytes([data[27], data[28], data[29], 0]);
                return Some((w, h));
            }
            b"VP8 " if data.len() >= 30 => {
                let w = u16::from_le_bytes([data[26], data[27]]) as u32 & 0x3fff;
                let h = u16::from_le_bytes([data[28], data[29]]) as u32 & 0x3fff;
                return Some((w, h));
            }
            b"VP8L" if data.len() >= 25 => {
                let b = [data[21], data[22], data[23], data[24]];
                let bits = u32::from_le_bytes(b);
                let w = (bits & 0x3FFF) + 1;
                let h = ((bits >> 14) & 0x3FFF) + 1;
                return Some((w, h));
            }
            _ => {}
        }
        return None;
    }
    // TIFF
    if data.len() >= 8 && (&data[0..4] == b"II*\0" || &data[0..4] == b"MM\0*") {
        // 简化：解 IFD 里的 256/257
        let le = &data[0..2] == b"II";
        let rd16 = |b: &[u8]| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) };
        let rd32 = |b: &[u8]| {
            if le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) }
        };
        let ifd = rd32(&data[4..8]) as usize;
        if ifd + 2 <= data.len() {
            let n = rd16(&data[ifd..ifd + 2]) as usize;
            let mut w = None;
            let mut h = None;
            for i in 0..n {
                let off = ifd + 2 + i * 12;
                if off + 12 > data.len() {
                    break;
                }
                let tag = rd16(&data[off..off + 2]);
                let ty = rd16(&data[off + 2..off + 4]);
                let val = if ty == 3 { rd16(&data[off + 8..off + 10]) as u32 } else { rd32(&data[off + 8..off + 12]) };
                if tag == 256 {
                    w = Some(val);
                } else if tag == 257 {
                    h = Some(val);
                }
            }
            if let (Some(w), Some(h)) = (w, h) {
                return Some((w, h));
            }
        }
    }
    None
}

/// 嗅探图片格式（供 Slint `Image::load_from_data` 指定格式）。
pub fn sniff_image_format(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if data.starts_with(&[0xFF, 0xD8]) {
        Some("jpeg")
    } else if data.starts_with(b"GIF8") {
        Some("gif")
    } else if data.starts_with(b"BM") {
        Some("bmp")
    } else if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some("webp")
    } else if data.len() >= 4 && (&data[0..4] == b"II*\0" || &data[0..4] == b"MM\0*") {
        Some("tiff")
    } else {
        None
    }
}

// ────────────────────────── 非 UTF-8 只读解码 ──────────────────────────

/// 对服务端拒绝的（非 UTF-8 非二进制）字节尝试解码：UTF-16 BOM → GB18030。
/// 返回 `(文本, 编码名)`。找不到合适编码返回 None。
pub fn decode_fallback(bytes: &[u8]) -> Option<(String, String)> {
    if bytes.is_empty() {
        return None;
    }
    if bytes.starts_with(&[0xFF, 0xFE]) && bytes.len() >= 2 {
        let s = String::from_utf16_lossy(
            &bytes[2..bytes.len() / 2 * 2]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect::<Vec<_>>(),
        );
        return Some((s, "UTF-16LE".into()));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len() >= 2 {
        let s = String::from_utf16_lossy(
            &bytes[2..bytes.len() / 2 * 2]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect::<Vec<_>>(),
        );
        return Some((s, "UTF-16BE".into()));
    }
    // 无 BOM 的 UTF-16：大量偶数位/奇数位 NUL
    if bytes.len() >= 4 && bytes.len().is_multiple_of(2) {
        let even_nul = bytes.iter().step_by(2).filter(|b| **b == 0).count();
        let odd_nul = bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count();
        let pairs = bytes.len() / 2;
        if odd_nul * 10 > pairs * 6 && even_nul * 10 < pairs {
            let s = String::from_utf16_lossy(
                &bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>(),
            );
            return Some((s, "UTF-16LE".into()));
        }
        if even_nul * 10 > pairs * 6 && odd_nul * 10 < pairs {
            let s = String::from_utf16_lossy(
                &bytes.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect::<Vec<_>>(),
            );
            return Some((s, "UTF-16BE".into()));
        }
    }
    if bytes.contains(&0) {
        return None;
    }
    // GB18030：解码错误尽量少才接受
    let (cow, _, had_errors) = encoding_rs::GB18030.decode(bytes);
    if !had_errors || cow.chars().filter(|c| *c == '\u{FFFD}').count() * 20 < cow.chars().count().max(1) {
        return Some((cow.into_owned(), "GB18030".into()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_handles_cjk_wide_chars() {
        let lines = vec!["中文中文a".chars().map(|c| (c, Style::Plain)).collect()];
        let rows = wrap_lines(&lines, 8);
        // 四个汉字 = 8 格，a(1) 塞不下 → 折行
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].cells.iter().map(|(c, _)| *c).collect::<String>(), "中文中文");
        assert_eq!(rows[1].cells.iter().map(|(c, _)| *c).collect::<String>(), "a");
        assert!(!rows[0].cont);
        assert!(rows[1].cont);
    }

    #[test]
    fn find_matches_is_case_insensitive_and_reports_cells() {
        let lines = vec!["Hello hello HELLO".chars().map(|c| (c, Style::Plain)).collect()];
        let rows = wrap_lines(&lines, 40);
        let m = find_matches(&rows, "hello");
        assert_eq!(m.len(), 3);
        assert_eq!(m[0], (0, 0, 5));
        assert_eq!(m[1], (0, 6, 5));
    }

    #[test]
    fn render_window_includes_gutter_and_highlights() {
        let lines: Vec<Vec<(char, Style)>> = vec![
            "fn main() {".chars().map(|c| (c, Style::Plain)).collect(),
            "}".chars().map(|c| (c, Style::Plain)).collect(),
        ];
        let rows = wrap_lines(&lines, 40);
        let m = find_matches(&rows, "main");
        let runs = render_window(&rows, 0, 10, 2, &m, Some(0));
        assert!(runs.iter().any(|r| r.style == Style::Dim && r.text.trim() == "1"));
        assert!(runs.iter().any(|r| r.highlight == 2 && r.text.contains("main")));
    }

    #[test]
    fn language_detection_and_keywords() {
        assert_eq!(detect_lang("main.rs"), Lang::Rust);
        let lines = highlight_source("fn main() { let x = 42; }", Lang::Rust);
        assert!(lines[0].iter().any(|(c, s)| *c == 'f' && *s == Style::Keyword));
        assert!(lines[0].iter().any(|(c, s)| *c == '4' && *s == Style::Number));
    }

    #[test]
    fn json_keys_are_attributes() {
        let lines = highlight_source("{\"key\": \"value\", \"n\": 3}", Lang::Json);
        let text: Vec<(char, Style)> = lines[0].clone();
        assert!(text.windows(3).any(|w| w[0].0 == 'k' && w[0].1 == Style::Attr));
        assert!(text.windows(5).any(|w| w[0].0 == 'v' && w[0].1 == Style::Str));
    }

    #[test]
    fn markdown_render_strips_markers() {
        let lines = render_markdown("# 标题\n\n**粗体** `code`\n- 列表\n```rust\nfn x() {}\n```\n");
        let texts: Vec<String> = lines.iter().map(|l| l.iter().map(|(c, _)| *c).collect()).collect();
        assert!(texts.iter().any(|t| t == "标题"));
        assert!(texts.iter().any(|t| t.contains("粗体") && !t.contains("**")));
        assert!(texts.iter().any(|t| t.contains("code")));
        assert!(texts.iter().any(|t| t.contains("• 列表")));
    }

    #[test]
    fn hex_page_formats_bytes() {
        let page = hex_page(b"AB\x00\xff", 0x10);
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].0, "00000010");
        assert!(page.rows[0].1.starts_with("41 42 00 ff"));
        assert_eq!(page.rows[0].2, "AB..");
    }

    #[test]
    fn image_dimensions_png_bmp() {
        let mut bmp = vec![0u8; 54];
        bmp[0..2].copy_from_slice(b"BM");
        bmp[18..22].copy_from_slice(&320i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&240i32.to_le_bytes());
        assert_eq!(image_dimensions(&bmp), Some((320, 240)));
        assert_eq!(sniff_image_format(&bmp), Some("bmp"));
        let mut png = vec![0u8; 24];
        png[0..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[16..20].copy_from_slice(&800u32.to_be_bytes());
        png[20..24].copy_from_slice(&600u32.to_be_bytes());
        assert_eq!(image_dimensions(&png), Some((800, 600)));
    }

    #[test]
    fn decode_fallback_utf16_and_gbk() {
        let mut u16le = vec![0xFF, 0xFE];
        for u in "你好".encode_utf16() {
            u16le.extend_from_slice(&u.to_le_bytes());
        }
        let (s, enc) = decode_fallback(&u16le).unwrap();
        assert_eq!(s, "你好");
        assert_eq!(enc, "UTF-16LE");
        // "中文" 的 GBK 编码
        let gbk = [0xD6u8, 0xD0, 0xCE, 0xC4];
        let (s, enc) = decode_fallback(&gbk).unwrap();
        assert_eq!(s, "中文");
        assert_eq!(enc, "GB18030");
    }
}
