//! Resaltado de sintaxis liviano (sin dependencias): palabras clave,
//! cadenas, comentarios, números y tipos, para los lenguajes más comunes.
//! No es un parser: un tokenizador por línea con estado para comentarios
//! de bloque y cadenas multilínea, suficiente para leer y editar código.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Keyword,
    String,
    Comment,
    Number,
    /// Tipos y constantes (palabras que empiezan con mayúscula).
    Type,
    /// Títulos de Markdown, claves de YAML/TOML.
    Heading,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Rust,
    C,
    Js,
    Python,
    Shell,
    Go,
    Swift,
    Json,
    Toml,
    Yaml,
    Markdown,
    Plain,
}

impl Lang {
    /// Por la extensión (o el nombre) del archivo.
    pub fn from_path(path: &str) -> Lang {
        let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
        if matches!(
            name.as_str(),
            "makefile" | "dockerfile" | ".zshrc" | ".bashrc" | ".zshenv" | ".profile"
        ) {
            return Lang::Shell;
        }
        match name.rsplit_once('.').map(|(_, e)| e).unwrap_or("") {
            "rs" => Lang::Rust,
            "c" | "h" | "cpp" | "cc" | "hpp" | "java" | "kt" | "cs" | "m" => Lang::C,
            "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" => Lang::Js,
            "py" => Lang::Python,
            "sh" | "bash" | "zsh" | "fish" => Lang::Shell,
            "go" => Lang::Go,
            "swift" => Lang::Swift,
            "json" | "jsonc" => Lang::Json,
            "toml" | "ini" | "cfg" | "conf" => Lang::Toml,
            "yml" | "yaml" => Lang::Yaml,
            "md" | "markdown" => Lang::Markdown,
            _ => Lang::Plain,
        }
    }

    fn keywords(self) -> &'static [&'static str] {
        match self {
            Lang::Rust => &[
                "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else",
                "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match",
                "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct",
                "super", "trait", "true", "type", "unsafe", "use", "where", "while",
            ],
            Lang::C => &[
                "auto",
                "break",
                "case",
                "char",
                "class",
                "const",
                "continue",
                "default",
                "do",
                "double",
                "else",
                "enum",
                "extern",
                "false",
                "final",
                "float",
                "for",
                "if",
                "import",
                "int",
                "interface",
                "long",
                "namespace",
                "new",
                "null",
                "nullptr",
                "package",
                "private",
                "protected",
                "public",
                "return",
                "short",
                "signed",
                "sizeof",
                "static",
                "struct",
                "switch",
                "this",
                "throw",
                "true",
                "try",
                "typedef",
                "unsigned",
                "void",
                "while",
                "#include",
                "#define",
                "#ifdef",
                "#ifndef",
                "#endif",
            ],
            Lang::Js => &[
                "async",
                "await",
                "break",
                "case",
                "catch",
                "class",
                "const",
                "continue",
                "default",
                "delete",
                "do",
                "else",
                "export",
                "extends",
                "false",
                "finally",
                "for",
                "from",
                "function",
                "if",
                "import",
                "in",
                "instanceof",
                "interface",
                "let",
                "new",
                "null",
                "of",
                "return",
                "static",
                "super",
                "switch",
                "this",
                "throw",
                "true",
                "try",
                "type",
                "typeof",
                "undefined",
                "var",
                "void",
                "while",
                "yield",
            ],
            Lang::Python => &[
                "and", "as", "assert", "async", "await", "break", "class", "continue", "def",
                "del", "elif", "else", "except", "False", "finally", "for", "from", "global", "if",
                "import", "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise",
                "return", "self", "True", "try", "while", "with", "yield",
            ],
            Lang::Shell => &[
                "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function",
                "if", "in", "local", "return", "then", "until", "while", "source", "alias",
                "unset",
            ],
            Lang::Go => &[
                "break",
                "case",
                "chan",
                "const",
                "continue",
                "default",
                "defer",
                "else",
                "false",
                "for",
                "func",
                "go",
                "if",
                "import",
                "interface",
                "map",
                "nil",
                "package",
                "range",
                "return",
                "select",
                "struct",
                "switch",
                "true",
                "type",
                "var",
            ],
            Lang::Swift => &[
                "as",
                "async",
                "await",
                "break",
                "case",
                "class",
                "continue",
                "default",
                "defer",
                "do",
                "else",
                "enum",
                "extension",
                "false",
                "for",
                "func",
                "guard",
                "if",
                "import",
                "in",
                "init",
                "let",
                "nil",
                "private",
                "protocol",
                "public",
                "return",
                "self",
                "static",
                "struct",
                "switch",
                "throw",
                "throws",
                "true",
                "try",
                "var",
                "where",
                "while",
            ],
            Lang::Json | Lang::Yaml | Lang::Toml => &["true", "false", "null", "yes", "no"],
            Lang::Markdown | Lang::Plain => &[],
        }
    }

    fn line_comment(self) -> &'static [&'static str] {
        match self {
            Lang::Rust | Lang::C | Lang::Js | Lang::Go | Lang::Swift => &["//"],
            Lang::Python | Lang::Shell | Lang::Yaml | Lang::Toml => &["#"],
            _ => &[],
        }
    }

    fn block_comment(self) -> Option<(&'static str, &'static str)> {
        match self {
            Lang::Rust | Lang::C | Lang::Js | Lang::Go | Lang::Swift => Some(("/*", "*/")),
            _ => None,
        }
    }
}

/// Tramos (inicio, fin en bytes, tipo) que cubren todo el texto.
pub fn spans(lang: Lang, text: &str) -> Vec<(usize, usize, Kind)> {
    let mut out: Vec<(usize, usize, Kind)> = Vec::new();
    let mut push = |s: usize, e: usize, k: Kind| {
        if e <= s {
            return;
        }
        match out.last_mut() {
            Some(l) if l.2 == k && l.1 == s => l.1 = e,
            _ => out.push((s, e, k)),
        }
    };
    if lang == Lang::Plain {
        push(0, text.len(), Kind::Text);
        return out;
    }
    let b = text.as_bytes();
    let kws = lang.keywords();
    let lc = lang.line_comment();
    let bc = lang.block_comment();
    let mut i = 0;
    let mut line_start = true;
    let mut in_code_fence = false;
    while i < b.len() {
        let rest = &text[i..];
        // Markdown: títulos y bloques de código
        if lang == Lang::Markdown {
            let end = rest.find('\n').map(|n| i + n + 1).unwrap_or(b.len());
            let line = &text[i..end];
            let k = if line.trim_start().starts_with("```") {
                in_code_fence = !in_code_fence;
                Kind::Comment
            } else if in_code_fence {
                Kind::String
            } else if line.starts_with('#') {
                Kind::Heading
            } else if line.trim_start().starts_with("- ") || line.trim_start().starts_with("* ") {
                Kind::Keyword
            } else {
                Kind::Text
            };
            push(i, end, k);
            i = end;
            continue;
        }
        if b[i] == b'\n' {
            push(i, i + 1, Kind::Text);
            i += 1;
            line_start = true;
            continue;
        }
        // comentarios
        if let Some((open, close)) = bc {
            if let Some(after) = rest.strip_prefix(open) {
                let end = after
                    .find(close)
                    .map(|n| i + open.len() + n + close.len())
                    .unwrap_or(b.len());
                push(i, end, Kind::Comment);
                i = end;
                continue;
            }
        }
        if lc.iter().any(|c| rest.starts_with(c))
            && !(lang == Lang::Shell && rest.starts_with("#!") && i > 0)
        {
            // en shell, `$#` o `${#x}` no son comentarios
            let prev = if i > 0 { b[i - 1] } else { b' ' };
            if lang != Lang::Shell || prev == b' ' || prev == b'\t' || line_start {
                let end = rest.find('\n').map(|n| i + n).unwrap_or(b.len());
                push(i, end, Kind::Comment);
                i = end;
                continue;
            }
        }
        // cadenas
        let c = b[i];
        if c == b'"'
            || c == b'\''
            || (c == b'`' && matches!(lang, Lang::Js | Lang::Go | Lang::Shell))
        {
            // en Rust, 'a es un lifetime, no una cadena
            let lifetime = lang == Lang::Rust
                && c == b'\''
                && !rest[1..].chars().nth(1).is_some_and(|n| n == '\'')
                && !rest.starts_with("'\\");
            if !lifetime {
                let triple =
                    lang == Lang::Python && (rest.starts_with("\"\"\"") || rest.starts_with("'''"));
                let end = if triple {
                    let q = &rest[..3];
                    rest[3..].find(q).map(|n| i + 3 + n + 3).unwrap_or(b.len())
                } else {
                    let mut j = i + 1;
                    let mut end = b.len();
                    while j < b.len() {
                        if b[j] == b'\\' {
                            j += 2;
                            continue;
                        }
                        if b[j] == c {
                            end = j + 1;
                            break;
                        }
                        if b[j] == b'\n' && c != b'`' {
                            end = j;
                            break;
                        }
                        j += 1;
                    }
                    end.min(b.len())
                };
                push(i, end, Kind::String);
                i = end;
                line_start = false;
                continue;
            }
        }
        // números
        if c.is_ascii_digit() && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
        {
            let mut j = i;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'.' || b[j] == b'_') {
                j += 1;
            }
            push(i, j, Kind::Number);
            i = j;
            line_start = false;
            continue;
        }
        // palabras
        if c.is_ascii_alphabetic() || c == b'_' || (c == b'#' && lang == Lang::C) {
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
            let w = &text[i..j];
            let k = if kws.contains(&w) {
                Kind::Keyword
            } else if matches!(lang, Lang::Yaml | Lang::Toml)
                && line_start
                && rest[w.len()..].trim_start().starts_with([':', '='])
            {
                Kind::Heading
            } else if w.chars().next().is_some_and(|f| f.is_ascii_uppercase())
                && !matches!(lang, Lang::Json | Lang::Yaml | Lang::Toml)
            {
                Kind::Type
            } else {
                Kind::Text
            };
            push(i, j, k);
            i = j;
            line_start = false;
            continue;
        }
        // un carácter cualquiera (UTF-8 completo)
        let len = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        if !(c == b' ' || c == b'\t') {
            line_start = false;
        }
        if matches!(lang, Lang::Toml) && c == b'[' && line_start {
            let end = rest.find('\n').map(|n| i + n).unwrap_or(b.len());
            push(i, end, Kind::Heading);
            i = end;
            continue;
        }
        push(i, i + len, Kind::Text);
        i += len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(lang: Lang, text: &str) -> Vec<(String, Kind)> {
        spans(lang, text)
            .into_iter()
            .filter(|s| s.2 != Kind::Text)
            .map(|(s, e, k)| (text[s..e].to_string(), k))
            .collect()
    }

    #[test]
    fn rust_y_otros() {
        let k = kinds(Lang::Rust, "fn main() { let x: Vec<u8> = vec![1]; // hola\n/* bloque */ \"cadena \\\" sigue\" 'a' &'a str }");
        assert!(k.contains(&("fn".into(), Kind::Keyword)));
        assert!(k.contains(&("Vec".into(), Kind::Type)));
        assert!(k.contains(&("1".into(), Kind::Number)));
        assert!(k.contains(&("// hola".into(), Kind::Comment)));
        assert!(k.contains(&("/* bloque */".into(), Kind::Comment)));
        assert!(k.contains(&("\"cadena \\\" sigue\"".into(), Kind::String)));
        assert!(k.contains(&("'a'".into(), Kind::String)));
        assert!(
            !k.iter().any(|(t, _)| t.starts_with("'a str")),
            "lifetime no es cadena: {k:?}"
        );
        let p = kinds(
            Lang::Python,
            "def f():\n    \"\"\"doc\nmás\"\"\"\n    return None  # fin",
        );
        assert!(p.contains(&("\"\"\"doc\nmás\"\"\"".into(), Kind::String)));
        assert!(p.contains(&("None".into(), Kind::Keyword)));
        let s = kinds(
            Lang::Shell,
            "echo ${#x} # comentario\nif [ $# -gt 0 ]; then",
        );
        assert_eq!(
            s.iter().filter(|(_, k)| *k == Kind::Comment).count(),
            1,
            "{s:?}"
        );
        let m = kinds(Lang::Markdown, "# Título\ntexto\n```sh\nls\n```\n- item");
        assert!(m.contains(&("# Título\n".into(), Kind::Heading)));
        assert!(m.contains(&("ls\n".into(), Kind::String)));
        // los tramos cubren todo, sin huecos ni solapes, también con UTF-8
        let t = "let ñandú = \"añil\"; // é\n";
        let sp = spans(Lang::Rust, t);
        assert_eq!(sp.first().unwrap().0, 0);
        assert_eq!(sp.last().unwrap().1, t.len());
        assert!(sp.windows(2).all(|w| w[0].1 == w[1].0));
        assert_eq!(Lang::from_path("src/main.rs"), Lang::Rust);
        assert_eq!(Lang::from_path("Makefile"), Lang::Shell);
        assert_eq!(Lang::from_path("notas.txt"), Lang::Plain);
    }
}
