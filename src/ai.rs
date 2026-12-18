//! IA: clasificación de riesgo y limpieza de respuestas del modelo.
//! La generación vive en `provider` (multi-proveedor); aquí queda la
//! política (read-only) y la extracción de comandos.

use std::time::Duration;

/// Elige modelo: YAAT_MODEL > preferencia (qwen/cod/llama…) > el primero instalado.
pub fn pick_model() -> Result<String, String> {
    if let Ok(m) = std::env::var("YAAT_MODEL") {
        if !m.is_empty() {
            return Ok(m);
        }
    }

    let resp = ureq::get(format!("{}/api/tags", crate::config::ollama_base()).as_str())
        .timeout(Duration::from_secs(5))
        .call()
        .map_err(|_| "No se pudo conectar con Ollama. ¿Está corriendo? (`ollama serve`)".to_string())?;

    let v: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("respuesta inválida de Ollama: {e}"))?;

    let names: Vec<String> = v["models"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m["name"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    for pref in ["qwen", "cod", "llama", "mistral", "gemma", "deepseek"] {
        if let Some(n) = names.iter().find(|n| n.to_lowercase().contains(pref)) {
            return Ok(n.clone());
        }
    }
    names
        .first()
        .cloned()
        .ok_or_else(|| "No hay modelos instalados en Ollama (prueba `ollama pull qwen2.5-coder`)".into())
}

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

/// ¿El comando es de solo lectura (no destruye, no modifica, no ejecuta
/// código arbitrario y no toca secretos)? Se usa para auto-ejecutar
/// sugerencias sin confirmación. Conservador: ante la duda, false.
///
/// La política es "fail closed": todo lo que no sabemos analizar con
/// certeza (sustituciones, subshells, calificadores de glob de zsh,
/// expansiones con flags, escapes, saltos de línea…) pide aprobación.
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
    // Construcciones que ejecutan código o que no analizamos:
    //  $( ` <( >( =(  -> sustitución de comando/proceso
    //  ( )            -> subshells y calificadores de glob de zsh *(e:'…':)
    //  { }            -> grupos, ${(e)…} (eval de zsh), brace expansion
    //  \              -> escapes que esconden caracteres
    //  !              -> expansión de historial
    if c.contains("$(")
        || c.contains("${")
        || c.chars().any(|ch| matches!(ch, '`' | '(' | ')' | '{' | '}' | '\\' | '!'))
    {
        return false;
    }
    // Lectura de stdin desde archivo: inofensiva, pero `<` sin analizar
    // abre la puerta a here-docs/here-strings; mejor confirmar.
    if c.contains('<') {
        return false;
    }
    if c.split_whitespace().any(|t| t == "tee") {
        return false;
    }
    // Redirecciones: solo bloqueamos las que escriben en un archivo REAL.
    if writes_to_real_file(c) {
        return false;
    }
    // Secretos: nada que lea o vuelque credenciales se ejecuta solo (su
    // salida iría al proveedor del modelo).
    if crate::secrets::mentions_sensitive_path(c) {
        return false;
    }
    // Cada parte del pipeline / cadena (|, ;, &&, ||, &) debe ser read-only.
    c.split(|ch| ch == '|' || ch == ';' || ch == '&')
        .all(segment_read_only)
}

/// ¿Alguna redirección del comando escribe en un archivo real?
/// `2>/dev/null` y `2>&1` no cuentan (descartan/duplican stderr).
fn writes_to_real_file(cmd: &str) -> bool {
    let toks: Vec<&str> = cmd.split_whitespace().collect();
    for (i, tok) in toks.iter().enumerate() {
        let Some(pos) = tok.find('>') else { continue };
        let rest = &tok[pos + 1..]; // tras el primer '>'
        let rest = rest.trim_start_matches(['>', '|']); // ">>" append, ">|" clobber
        let target: String = if rest.is_empty() {
            // el destino va en el token siguiente: "2> archivo"
            toks.get(i + 1).copied().unwrap_or("").to_string()
        } else {
            rest.to_string()
        };
        // >&n = duplicar descriptor: inofensivo
        let t = target.trim_start_matches('&');
        if t == "1" || t == "2" || t == "/dev/null" {
            continue;
        }
        if !t.is_empty() {
            return true; // escribe/trunca/apende en un archivo real
        }
    }
    false
}

fn segment_read_only(seg: &str) -> bool {
    let words: Vec<&str> = seg.split_whitespace().collect();
    // Asignaciones de entorno (FOO=bar cmd …): PAGER=, GIT_*=, LD_PRELOAD=…
    // pueden cambiar qué se ejecuta. Fail closed.
    if words.first().is_some_and(|w| w.contains('=') && !w.starts_with('-')) {
        return false;
    }
    let Some(&first) = words.first() else {
        return true; // segmento vacío ("a && b" deja huecos al partir por '&')
    };
    let args = &words[1..];
    let has = |names: &[&str]| {
        args.iter().any(|a| {
            names.iter().any(|n| {
                if n.starts_with("--") {
                    // --output o --output=… (largas, con o sin valor)
                    a == n || a.starts_with(&format!("{n}="))
                } else if n.len() == 2 {
                    // corta: -o, o agrupada con otras (-xo) o pegada (-ofile)
                    a.starts_with('-')
                        && !a.starts_with("--")
                        && a[1..].contains(&n[1..])
                } else {
                    a.starts_with(n)
                }
            })
        })
    };
    let sub = args.first().copied().unwrap_or("");

    match first {
        // Inspección pura. Fuera: printenv/env (vuelcan API keys), paginadores
        // y cualquier cosa que abra pantallas.
        "ls" | "cat" | "pwd" | "echo" | "date" | "whoami" | "id" | "groups"
        | "hostname" | "uname" | "uptime" | "wc" | "uniq" | "cut" | "column"
        | "jq" | "exa" | "eza" | "file" | "stat" | "du" | "df" | "ps" | "grep"
        | "egrep" | "fgrep" | "seq" | "true" | "lsof" | "sw_vers" | "arch"
        | "basename" | "dirname" | "realpath" | "which" => true,
        "head" => true,
        // -f/-F/--follow no terminan nunca
        "tail" => !has(&["-f", "-F", "--follow", "--retry"]),
        // -o/--output escriben archivo
        "sort" => !has(&["-o", "--output"]),
        "tree" => !has(&["-o"]),
        // --pre ejecuta un programa por archivo
        "rg" => !has(&["--pre", "--pre-glob"]),
        // -x/-X ejecutan un comando por resultado
        "fd" => !has(&["-x", "-X", "--exec", "--exec-batch"]),
        "bat" => !has(&["--pager"]),
        "command" => matches!(sub, "-v" | "-V"),
        "type" => true,
        "find" => !args.iter().any(|a| {
            a.starts_with("-exec")
                || a.starts_with("-ok")
                || a.starts_with("-fprint")
                || *a == "-fls"
                || *a == "-delete"
        }),
        "git" => {
            // ninguna opción global (git -c alias.x=!cmd …, -C, --exec-path…)
            if sub.starts_with('-') {
                return false;
            }
            let rest = &args[1.min(args.len())..];
            let rest_has_output = rest
                .iter()
                .any(|a| *a == "--output" || a.starts_with("--output=") || a.starts_with("--ext-diff"));
            match sub {
                "status" | "log" | "diff" | "show" | "blame" | "shortlog" | "describe"
                | "ls-files" | "rev-parse" => !rest_has_output,
                // solo listar: `git branch foo` CREA una rama
                "branch" => rest.iter().all(|a| {
                    matches!(
                        *a,
                        "-a" | "-r" | "-v" | "-vv" | "--all" | "--remotes" | "--list"
                            | "--show-current" | "--verbose"
                    )
                }),
                "remote" => rest.is_empty() || rest == ["-v"],
                "stash" => rest == ["list"],
                _ => false, // add/commit/push/reset/checkout/clean… => confirmar
            }
        }
        "docker" => {
            let follow = has(&["-f", "--follow"]);
            matches!(sub, "ps" | "images" | "inspect" | "version")
                || (sub == "logs" && !follow)
        }
        "kubectl" => {
            let follow = has(&["-f", "--follow", "-w", "--watch"]);
            matches!(sub, "get" | "describe" | "logs" | "top" | "version") && !follow
        }
        "brew" => matches!(sub, "list" | "ls" | "info" | "search" | "outdated"),
        "npm" | "pnpm" | "yarn" => {
            matches!(sub, "list" | "ls" | "outdated" | "info" | "view" | "why")
        }
        _ => false,
    }
}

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
        ] {
            assert!(!is_read_only(c), "debería pedir aprobación: {c:?}");
        }
    }
}
