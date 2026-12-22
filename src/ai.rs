//! IA: clasificación de riesgo y limpieza de respuestas del modelo.
//! La generación vive en `provider` (multi-proveedor); aquí queda la
//! política (read-only) y la extracción de comandos.

/// Limpia la salida del LLM y extrae SOLO el comando:
/// 1) si hay un bloque ```…```, se queda con su contenido;
/// 2) si no, corta en la primera línea que parezca prosa;
/// 3) une líneas partidas (hard-wrap) en una sola línea final.
pub fn clean(raw: &str) -> String {
    let raw = raw.trim();

    // 1) bloque de código fenced
    if let Some(start) = raw.find("```") {
        let after = &raw[start + 3..];
        // saltar la palabra del lenguaje en la primera línea del fence
        let body = match after.find('\n') {
            Some(nl) => &after[nl + 1..],
            None => after,
        };
        let body = match body.find("```") {
            Some(end) => &body[..end],
            None => body,
        };
        return normalize_lines(body);
    }

    // 2) sin fences: líneas hasta la primera que parezca explicación
    let is_prose = |l: &str| {
        let starts_upper = l
            .chars()
            .next()
            .map(|c| c.is_uppercase() || c == '¿' || c == '"' || c == '\'')
            .unwrap_or(false);
        let shellish = l.contains('$')
            || l.contains('|')
            || l.contains(';')
            || l.contains("--")
            || l.contains('/')
            || l.contains('=')
            || l.contains('&');
        starts_upper && !shellish
    };
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let mut cmd_lines: Vec<&str> = Vec::new();
    for l in lines {
        if is_prose(l) {
            if cmd_lines.is_empty() {
                // la respuesta es pura prosa: no hay comando
                return String::new();
            }
            break; // llegó la explicación: el comando ya terminó
        }
        cmd_lines.push(l);
    }
    normalize_lines(&cmd_lines.join("\n"))
}

fn normalize_lines(body: &str) -> String {
    let out: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        // prompts '$', comentarios sueltos y fences
        .filter(|l| !l.starts_with('$') && !l.starts_with('#') && !l.starts_with("```"))
        .collect();
    out.join(" ").trim().to_string()
}

// ---------------------------------------------------------------- política

/// ¿El comando podría borrar archivos? Es deliberadamente amplio: ante la
/// duda (`echo rm`, `cargo clean`) devuelve true y el agente pide permiso.
/// Mira cada palabra del comando, también dentro de `sh -c "…"`, `$(…)`,
/// `xargs`, `find -exec` o código inline (`os.remove`, `shutil.rmtree`).
pub fn is_destructive(cmd: &str) -> bool {
    const DELETERS: &[&str] = &[
        "rm", "rmdir", "unlink", "shred", "srm", "trash", "remove", "rmtree", "delete", "clean",
        "prune", "truncate", "rimraf",
    ];
    let words: Vec<String> = cmd
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .map(|w| w.trim_start_matches('-').to_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    let has = |n: &str| words.iter().any(|w| w == n);
    DELETERS.iter().any(|d| has(d)) || (has("reset") && has("hard"))
}

/// ¿El comando es de solo lectura (no destruye, no modifica, no ejecuta
/// código arbitrario y no toca secretos)? Se usa para auto-ejecutar
/// sugerencias sin confirmación. Conservador: ante la duda, false.
///
/// La política es "fail closed" y en dos pasos:
/// 1. Lexer/parser de shell mínimo: entiende comillas simples y dobles,
///    separadores (`|`, `||`, `&&`, `;`, `&`) y redirecciones; cualquier
///    sintaxis que no analice con certeza (sustituciones, subshells,
///    llaves, escapes, globs de zsh, here-docs…) devuelve false.
/// 2. Tabla declarativa `PROGRAMS`: cada programa lista cómo se valida su
///    argv (subcomandos, flags prohibidos, máximo de posicionales). Nada de
///    heurísticas por subcadenas: los argumentos ya llegan descompuestos.
pub fn is_read_only(cmd: &str) -> bool {
    let c = cmd.trim();
    if c.is_empty() {
        return false;
    }
    // Caracteres de control (incluye \n y \r): en el PTY un salto de línea
    // ejecuta lo que viene después como OTRO comando.
    if c.chars().any(|ch| ch.is_control()) {
        return false;
    }
    let Some(tokens) = lex(c) else {
        return false;
    };
    let Some(segments) = parse_segments(tokens) else {
        return false;
    };
    if segments.is_empty() {
        return false;
    }
    // Cada parte del pipeline / cadena debe ser read-only.
    segments.iter().all(|argv| segment_read_only(argv))
}

/// Una palabra ya descomillada.
#[derive(Clone, Debug, PartialEq)]
struct Word {
    text: String,
    /// Tenía un glob sin comillas (`*`, `?`, `[`): el shell puede expandirlo
    /// a varios argv, así que no se puede tratar como una opción literal.
    glob: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RedirKind {
    /// `>`, `>|`, `&>`
    Write,
    /// `>>`, `&>>`
    Append,
    /// `>&` (duplicar descriptor)
    Dup,
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Word(Word),
    Redir { kind: RedirKind },
    Sep,
}

/// Descompone el comando en tokens. Devuelve None si aparece sintaxis que
/// podría ejecutar código, expandir variables o esconder caracteres.
fn lex(cmd: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0;
    let mut out: Vec<Token> = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            // Los saltos de línea/control ya se rechazaron antes de llamar.
            i += 1;
            continue;
        }
        // Separadores de pipeline / cadena: todos parten segmentos que se
        // validan por separado.
        if c == '|' {
            i += 1;
            if i < chars.len() && matches!(chars[i], '|' | '&') {
                i += 1;
            }
            out.push(Token::Sep);
            continue;
        }
        if c == ';' {
            // `;;`, `;&`, `;;&` son de `case`: no los analizamos.
            if i + 1 < chars.len() && matches!(chars[i + 1], ';' | '&') {
                return None;
            }
            i += 1;
            out.push(Token::Sep);
            continue;
        }
        if c == '&' {
            if i + 1 < chars.len() && chars[i + 1] == '>' {
                i += 2;
                let kind = if i < chars.len() && chars[i] == '>' {
                    i += 1;
                    RedirKind::Append
                } else {
                    RedirKind::Write
                };
                out.push(Token::Redir { kind });
                continue;
            }
            if i + 1 < chars.len() && chars[i + 1] == '&' {
                i += 2;
            } else {
                i += 1;
            }
            out.push(Token::Sep);
            continue;
        }
        if c == '>' {
            i += 1;
            let kind = match chars.get(i) {
                Some('>') => {
                    i += 1;
                    RedirKind::Append
                }
                Some('|') => {
                    i += 1;
                    RedirKind::Write
                }
                Some('&') => {
                    i += 1;
                    RedirKind::Dup
                }
                _ => RedirKind::Write,
            };
            out.push(Token::Redir { kind });
            continue;
        }
        // Entrada desde archivo, here-docs y here-strings: no se analizan.
        if c == '<' {
            return None;
        }
        // Descriptor numérico pegado a una redirección: `2>/dev/null`, `2>&1`.
        if c.is_ascii_digit() {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j < chars.len() && chars[j] == '>' {
                i = j + 1;
                let kind = match chars.get(i) {
                    Some('>') => {
                        i += 1;
                        RedirKind::Append
                    }
                    Some('|') => {
                        i += 1;
                        RedirKind::Write
                    }
                    Some('&') => {
                        i += 1;
                        RedirKind::Dup
                    }
                    _ => RedirKind::Write,
                };
                out.push(Token::Redir { kind });
                continue;
            }
        }
        // Metacaracteres que no analizamos fuera de comillas: subshells,
        // grupos, expansión de llaves, history expansion, escapes,
        // sustitución de comandos/variables y backticks.
        if matches!(c, '(' | ')' | '{' | '}' | '!' | '`' | '\\' | '$') {
            return None;
        }
        // Comentario: `#` al inicio de una palabra ignora el resto.
        if c == '#' {
            break;
        }
        // Palabra: se descomilla y se acumula hasta un metacaracter.
        let mut text = String::new();
        let mut glob = false;
        while i < chars.len() {
            let ch = chars[i];
            if ch.is_whitespace() || matches!(ch, '|' | '&' | ';' | '>' | '<') {
                break;
            }
            match ch {
                '\'' => {
                    i += 1;
                    let start = i;
                    while i < chars.len() && chars[i] != '\'' {
                        i += 1;
                    }
                    if i >= chars.len() {
                        return None; // comilla sin cerrar
                    }
                    text.extend(&chars[start..i]);
                    i += 1;
                }
                '"' => {
                    i += 1;
                    let mut closed = false;
                    while i < chars.len() {
                        let d = chars[i];
                        if d == '"' {
                            i += 1;
                            closed = true;
                            break;
                        }
                        // Dentro de comillas dobles siguen activas las
                        // sustituciones, escapes y `!`.
                        if matches!(d, '$' | '`' | '\\' | '!') {
                            return None;
                        }
                        text.push(d);
                        i += 1;
                    }
                    if !closed {
                        return None;
                    }
                }
                '(' | ')' | '{' | '}' | '!' | '`' | '\\' | '$' => return None,
                '*' | '?' | '[' => {
                    glob = true;
                    text.push(ch);
                    i += 1;
                }
                _ => {
                    text.push(ch);
                    i += 1;
                }
            }
        }
        out.push(Token::Word(Word { text, glob }));
    }
    Some(out)
}

/// Agrupa los tokens en segmentos (argv desnudos), validando las
/// redirecciones por el camino. Cualquier redirección que escriba en algo
/// que no sea `/dev/null` o duplique un descriptor se rechaza.
fn parse_segments(tokens: Vec<Token>) -> Option<Vec<Vec<Word>>> {
    let mut segments: Vec<Vec<Word>> = Vec::new();
    let mut argv: Vec<Word> = Vec::new();
    let mut it = tokens.into_iter();
    while let Some(tok) = it.next() {
        match tok {
            Token::Sep => {
                if !argv.is_empty() {
                    segments.push(std::mem::take(&mut argv));
                }
            }
            Token::Word(w) => argv.push(w),
            Token::Redir { kind } => {
                let Some(Token::Word(target)) = it.next() else {
                    return None;
                };
                if target.glob || !redir_is_harmless(kind, &target.text) {
                    return None;
                }
            }
        }
    }
    if !argv.is_empty() {
        segments.push(argv);
    }
    Some(segments)
}

fn redir_is_harmless(kind: RedirKind, target: &str) -> bool {
    match kind {
        RedirKind::Write | RedirKind::Append => target == "/dev/null",
        // `>&1`, `2>&1`, `>&-` y `>&/dev/null` no escriben en un archivo real.
        RedirKind::Dup => {
            target == "/dev/null"
                || target == "-"
                || (!target.is_empty() && target.chars().all(|c| c.is_ascii_digit()))
        }
    }
}

fn segment_read_only(argv: &[Word]) -> bool {
    let Some(first) = argv.first() else {
        return true;
    };
    // Asignación de entorno (FOO=bar cmd…): puede cambiar qué se ejecuta
    // o con qué configuración. Fail closed.
    if first.text.contains('=') && !first.text.starts_with('-') {
        return false;
    }
    // Secretos: nada que lea o mencione credenciales se ejecuta solo (su
    // salida iría al proveedor del modelo).
    if argv
        .iter()
        .any(|w| crate::secrets::mentions_sensitive_path(&w.text))
    {
        return false;
    }
    let args = &argv[1..];
    // Un glob que empieza con '-' podría expandirse a opciones.
    if args.iter().any(|w| w.glob && w.text.starts_with('-')) {
        return false;
    }
    let Some(program) = PROGRAMS
        .iter()
        .find(|p| p.names.contains(&first.text.as_str()))
    else {
        return false;
    };
    if args
        .iter()
        .any(|w| program.deny.iter().any(|f| f.matches(&w.text)))
    {
        return false;
    }
    match program.args {
        Args::Free => true,
        Args::OnlyFlags(allowed) => args.iter().all(|w| allowed.contains(&w.text.as_str())),
        Args::MaxPositional(max) => {
            args.iter()
                .filter(|w| !w.text.starts_with('-') || w.text == "-")
                .count()
                <= max
        }
        Args::Subcommands(subs) => {
            let Some(sub) = args.first() else {
                return false;
            };
            let Some(spec) = subs.iter().find(|s| s.names.contains(&sub.text.as_str())) else {
                return false;
            };
            let rest = &args[1..];
            if rest
                .iter()
                .any(|w| spec.deny.iter().any(|f| f.matches(&w.text)))
            {
                return false;
            }
            if let Some(exact) = spec.exact_args {
                let got: Vec<&str> = rest.iter().map(|w| w.text.as_str()).collect();
                return exact.contains(&got.as_slice());
            }
            if let Some(allowed) = spec.only_flags {
                return rest.iter().all(|w| allowed.contains(&w.text.as_str()));
            }
            true
        }
    }
}

// ---------------------------------------------------------------- tabla

/// Forma de un flag que hace peligroso un comando.
#[derive(Clone, Copy)]
enum Flag {
    /// `--nombre` o `--nombre=valor`.
    Long(&'static str),
    /// `-x`, agrupado (`-xo`) o con valor pegado (`-xvalor`).
    Short(char),
    /// Cualquier opción que empiece por este texto (p. ej. `find -execdir`).
    Prefix(&'static str),
}

impl Flag {
    fn matches(self, arg: &str) -> bool {
        match self {
            Flag::Long(name) => {
                arg == name
                    || arg
                        .strip_prefix(name)
                        .is_some_and(|rest| rest.starts_with('='))
            }
            Flag::Short(ch) => {
                arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains(ch)
            }
            Flag::Prefix(prefix) => arg.starts_with(prefix),
        }
    }
}

/// Cómo se valida el resto del argv de un programa.
#[derive(Clone, Copy)]
enum Args {
    /// Cualquier argumento salvo los flags prohibidos del programa.
    Free,
    /// Todos los argumentos deben ser exactamente uno de estos flags.
    OnlyFlags(&'static [&'static str]),
    /// Como mucho N argumentos posicionales (más flags permitidos).
    MaxPositional(usize),
    /// El primer argumento elige un subcomando de la tabla.
    Subcommands(&'static [Sub]),
}

#[derive(Clone, Copy)]
struct Sub {
    names: &'static [&'static str],
    /// Flags que hacen peligroso este subcomando.
    deny: &'static [Flag],
    /// Si está, todos los argumentos tras el subcomando deben ser uno de estos.
    only_flags: Option<&'static [&'static str]>,
    /// Si está, los argumentos tras el subcomando deben igualar una de estas
    /// listas exactas (p. ej. `git remote` o `git remote -v`).
    exact_args: Option<&'static [&'static [&'static str]]>,
}

#[derive(Clone, Copy)]
struct Program {
    names: &'static [&'static str],
    deny: &'static [Flag],
    args: Args,
}

impl Sub {
    const fn plain(names: &'static [&'static str]) -> Self {
        Self {
            names,
            deny: &[],
            only_flags: None,
            exact_args: None,
        }
    }

    const fn denied(names: &'static [&'static str], deny: &'static [Flag]) -> Self {
        Self {
            names,
            deny,
            only_flags: None,
            exact_args: None,
        }
    }
}

const fn free(names: &'static [&'static str], deny: &'static [Flag]) -> Program {
    Program {
        names,
        deny,
        args: Args::Free,
    }
}

const GIT_READONLY_FLAGS: &[Flag] = &[Flag::Long("--output"), Flag::Long("--ext-diff")];
const GIT_BRANCH_FLAGS: &[&str] = &[
    "-a",
    "-r",
    "-v",
    "-vv",
    "--all",
    "--remotes",
    "--list",
    "--show-current",
    "--verbose",
];
const GIT_REMOTE_ARGS: &[&[&str]] = &[&[], &["-v"]];
const GIT_STASH_ARGS: &[&[&str]] = &[&["list"]];
const HOSTNAME_FLAGS: &[&str] = &[
    "-f",
    "-s",
    "-d",
    "-i",
    "-I",
    "--fqdn",
    "--short",
    "--domain",
    "--ip-address",
    "--all-ip-addresses",
];

const GIT_SUBS: &[Sub] = &[
    Sub::denied(
        &[
            "status",
            "log",
            "diff",
            "show",
            "blame",
            "shortlog",
            "describe",
            "ls-files",
            "rev-parse",
        ],
        GIT_READONLY_FLAGS,
    ),
    Sub {
        // solo listar: `git branch foo` CREA una rama
        names: &["branch"],
        deny: &[],
        only_flags: Some(GIT_BRANCH_FLAGS),
        exact_args: None,
    },
    Sub {
        names: &["remote"],
        deny: &[],
        only_flags: None,
        exact_args: Some(GIT_REMOTE_ARGS),
    },
    Sub {
        names: &["stash"],
        deny: &[],
        only_flags: None,
        exact_args: Some(GIT_STASH_ARGS),
    },
];

const DOCKER_SUBS: &[Sub] = &[
    Sub::plain(&["ps", "images", "inspect", "version"]),
    Sub::denied(&["logs"], &[Flag::Short('f'), Flag::Long("--follow")]),
];

const KUBECTL_SUBS: &[Sub] = &[Sub::plain(&["get", "describe", "logs", "top", "version"])];

const BREW_SUBS: &[Sub] = &[Sub::plain(&["list", "ls", "info", "search", "outdated"])];

const NODE_SUBS: &[Sub] = &[Sub::plain(&[
    "list", "ls", "outdated", "info", "view", "why",
])];

const COMMAND_SUBS: &[Sub] = &[Sub::plain(&["-v", "-V"])];

const FILE_FLAGS: &[Flag] = &[Flag::Short('C'), Flag::Long("--compile")];
const DATE_FLAGS: &[Flag] = &[Flag::Short('s'), Flag::Long("--set")];
const TAIL_FLAGS: &[Flag] = &[
    Flag::Short('f'),
    Flag::Short('F'),
    Flag::Long("--follow"),
    Flag::Long("--retry"),
];
const SORT_FLAGS: &[Flag] = &[
    Flag::Short('o'),
    Flag::Long("--output"),
    Flag::Long("--compress-program"),
];
const TREE_FLAGS: &[Flag] = &[Flag::Short('o')];
const RG_FLAGS: &[Flag] = &[
    Flag::Long("--pre"),
    Flag::Long("--pre-glob"),
    Flag::Long("--hostname-bin"),
];
const FD_FLAGS: &[Flag] = &[
    Flag::Short('x'),
    Flag::Short('X'),
    Flag::Long("--exec"),
    Flag::Long("--exec-batch"),
];
const BAT_FLAGS: &[Flag] = &[Flag::Long("--pager"), Flag::Long("--paging")];
const FIND_FLAGS: &[Flag] = &[
    Flag::Prefix("-exec"),
    Flag::Prefix("-ok"),
    Flag::Prefix("-fprint"),
    Flag::Prefix("-fls"),
    Flag::Prefix("-delete"),
];
const KUBECTL_FLAGS: &[Flag] = &[
    Flag::Short('f'),
    Flag::Long("--follow"),
    Flag::Short('w'),
    Flag::Long("--watch"),
];

/// Programas que pueden auto-ejecutarse. Fuera de esta tabla, aprobación.
const PROGRAMS: &[Program] = &[
    // Inspección pura. Fuera: printenv/env (vuelcan API keys), paginadores
    // y cualquier cosa que abra pantallas.
    free(
        &[
            "ls", "cat", "pwd", "echo", "whoami", "id", "groups", "uname", "uptime", "wc", "cut",
            "column", "jq", "exa", "eza", "stat", "du", "df", "ps", "grep", "egrep", "fgrep",
            "seq", "true", "lsof", "sw_vers", "arch", "basename", "dirname", "realpath", "which",
            "head", "type",
        ],
        &[],
    ),
    free(&["date"], DATE_FLAGS),
    Program {
        // `hostname nombre` CAMBIA el hostname; solo se aceptan flags de consulta.
        names: &["hostname"],
        deny: &[],
        args: Args::OnlyFlags(HOSTNAME_FLAGS),
    },
    free(&["file"], FILE_FLAGS),
    // Con 2 argumentos posicionales el segundo escribe un archivo real.
    Program {
        names: &["uniq"],
        deny: &[],
        args: Args::MaxPositional(1),
    },
    // -f/-F/--follow no terminan nunca.
    free(&["tail"], TAIL_FLAGS),
    free(&["sort"], SORT_FLAGS),
    free(&["tree"], TREE_FLAGS),
    free(&["rg"], RG_FLAGS),
    free(&["fd"], FD_FLAGS),
    free(&["bat"], BAT_FLAGS),
    free(&["find"], FIND_FLAGS),
    Program {
        names: &["command"],
        deny: &[],
        args: Args::Subcommands(COMMAND_SUBS),
    },
    Program {
        names: &["git"],
        deny: &[],
        args: Args::Subcommands(GIT_SUBS),
    },
    Program {
        names: &["docker"],
        deny: &[],
        args: Args::Subcommands(DOCKER_SUBS),
    },
    Program {
        names: &["kubectl"],
        deny: KUBECTL_FLAGS,
        args: Args::Subcommands(KUBECTL_SUBS),
    },
    Program {
        names: &["brew"],
        deny: &[],
        args: Args::Subcommands(BREW_SUBS),
    },
    Program {
        names: &["npm", "pnpm", "yarn"],
        deny: &[],
        args: Args::Subcommands(NODE_SUBS),
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seguros_se_autoejecutan() {
        for c in [
            "ls -la",
            "git status",
            "git log --oneline -5",
            "find . -name '*.rs' 2>/dev/null",
            "du -sh * | sort -h",
            "git branch -a",
            "rg TODO src",
            "tail -n 50 app.log",
            "cat Cargo.toml",
            "uniq -c entrada.txt",
        ] {
            assert!(is_read_only(c), "debería ser read-only: {c}");
        }
    }

    #[test]
    fn bypasses_conocidos_piden_aprobacion() {
        for c in [
            "ls\nrm -rf /tmp/victima",
            "ls\rrm -rf x",
            "cat <(touch /tmp/pwn)",
            "ls *(e:'touch /tmp/pwn':)",
            "echo ${(e)x}",
            "echo $(rm -rf x)",
            "echo `id`",
            "git branch borrar-esto",
            "git -c alias.x=!touch x",
            "fd . -x rm",
            "fd . --exec rm",
            "rg --pre ./script.sh x",
            "sort -o salida.txt entrada.txt",
            "sort --output=salida.txt entrada.txt",
            "tree -o out.txt",
            "git diff --output=/tmp/x",
            "tail -f app.log",
            "docker logs -f web",
            "kubectl get pods -w",
            "printenv",
            "env",
            "cat ~/.config/yaat/env",
            "cat ~/.ssh/id_ed25519",
            "grep KEY .env",
            "PAGER=sh git log",
            "ls > lista.txt",
            "ls >| lista.txt",
            "find . -execdir rm {} +",
            "echo hola | tee x",
            "uniq entrada.txt salida.txt",
            "sort --compress-program=./script entrada.txt",
        ] {
            assert!(!is_read_only(c), "debería pedir aprobación: {c:?}");
        }
    }

    #[test]
    fn argv_descomillado_y_redirecciones() {
        // Comillas: los metacaracteres dentro de comillas son literales.
        assert!(is_read_only("grep 'a|b' archivo.txt"));
        assert!(is_read_only("git log --format='%h %s'"));
        // Redirecciones inocuas: descartar o duplicar descriptores.
        assert!(is_read_only("ls 2>/dev/null"));
        assert!(is_read_only("ls >/dev/null 2>&1"));
        assert!(is_read_only("ls 2>&1 | head -n 5"));
        // Escribir en un archivo real o entrada desde archivo: aprobar.
        assert!(!is_read_only("ls 2> errores.txt"));
        assert!(!is_read_only("ls >> /tmp/log"));
        assert!(!is_read_only("echo hola >out.txt"));
        assert!(!is_read_only("cat < Cargo.toml"));
        // Expansion de variables, escapes y subshells: fail closed.
        assert!(!is_read_only("ls $HOME"));
        assert!(!is_read_only("ls \"$HOME\""));
        assert!(!is_read_only("ls \\-la"));
        assert!(!is_read_only("echo !"));
        assert!(!is_read_only("ls & ; rm -rf x"));
    }

    #[test]
    fn tabla_de_programas() {
        // Subcomandos concretos, no listas de permite todo.
        assert!(is_read_only("git show --stat HEAD"));
        assert!(is_read_only("git remote -v"));
        assert!(!is_read_only("git remote add origin x"));
        assert!(is_read_only("git stash list"));
        assert!(!is_read_only("git stash drop"));
        assert!(!is_read_only("git log --output=log.txt"));
        assert!(!is_read_only("git diff --ext-diff"));
        assert!(is_read_only("git diff --no-ext-diff"));
        // `hostname` con argumento cambia el hostname.
        assert!(is_read_only("hostname"));
        assert!(is_read_only("hostname -f"));
        assert!(!is_read_only("hostname nuevo-nombre"));
        // `file -C` compila un archivo mágico; `bat --paging=always` abre pager.
        assert!(is_read_only("file Cargo.toml"));
        assert!(!is_read_only("file -C"));
        assert!(!is_read_only("bat --paging=always Cargo.toml"));
        // `docker ps -f` es filtro, pero `docker logs -f` sigue el log.
        assert!(is_read_only("docker ps -f name=web"));
        assert!(!is_read_only("docker logs --follow web"));
        assert!(!is_read_only("kubectl get pods --watch"));
        assert!(is_read_only("kubectl get pods -o wide"));
        assert!(is_read_only("npm ls --depth=0"));
        assert!(!is_read_only("git status; rm -rf x"));
        assert!(!is_read_only("git status | sh"));
        // Un glob que empieza por guion podría expandirse a opciones.
        assert!(!is_read_only("ls -*"));
    }
}

#[cfg(test)]
mod destructive_tests {
    use super::is_destructive;

    #[test]
    fn destructivos_piden_permiso_y_el_resto_no() {
        for c in [
            "rm -rf build",
            "sudo rm x",
            "find . -name '*.o' -delete",
            "find . -exec rm {} +",
            "sh -c \"rm a\"",
            "git clean -fd",
            "git reset --hard",
            "python -c 'import os; os.remove(\"a\")'",
            "cargo clean",
            "ls | xargs rm",
        ] {
            assert!(is_destructive(c), "{c}");
        }
        for c in [
            "mkdir -p a/b",
            "touch x.txt",
            "cp a b",
            "mv a b",
            "echo hi > f",
            "cargo build",
            "git add . && git commit -m x",
            "ls -la",
        ] {
            assert!(!is_destructive(c), "{c}");
        }
    }
}
