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

/// ¿El comando es de solo lectura (no destruye ni modifica nada)?
/// Se usa para auto-ejecutar sugerencias seguras sin confirmación.
/// Conservador: ante la duda, false (se pedirá confirmación).
pub fn is_read_only(cmd: &str) -> bool {
    let c = cmd.trim();
    if c.is_empty() {
        return false;
    }
    // tee o sustitución de comandos => no auto.
    if c.contains("$(") || c.contains('`') || c.split_whitespace().any(|t| t == "tee") {
        return false;
    }
    // Redirecciones: solo bloqueamos las que escriben en un archivo REAL.
    // `2>/dev/null`, `2>&1` o `>/dev/null` son inofensivas (descartar o
    // duplicar stderr es lo que los LLM suelen añadir a un find inocente).
    if writes_to_real_file(c) {
        return false;
    }
    // Cada parte del pipeline / cadena (|, ;, &&, ||) debe ser read-only.
    c.split(|ch| ch == '|' || ch == ';' || ch == '&')
        .all(|seg| segment_read_only(seg))
}

/// ¿Alguna redirección del comando escribe en un archivo real?
/// `2>/dev/null` y `2>&1` no cuentan (descartan/duplican stderr).
fn writes_to_real_file(cmd: &str) -> bool {
    let toks: Vec<&str> = cmd.split_whitespace().collect();
    for (i, tok) in toks.iter().enumerate() {
        let Some(pos) = tok.find('>') else { continue };
        let rest = &tok[pos + 1..]; // tras el primer '>'
        let rest = rest.trim_start_matches('>'); // ">>" = append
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
    // Saltar asignaciones de entorno (FOO=bar cmd …)
    let mut i = 0;
    while i < words.len() && words[i].contains('=') && !words[i].starts_with('-') {
        i += 1;
    }
    let Some(&first) = words.get(i) else {
        return true; // segmento vacío
    };
    let args = &words[i + 1..];
    let has_flag = |p: &str| args.iter().any(|a| a.starts_with(p));

    match first {
        // Inspección pura: nada de paginadores interactivos (less/man/top)
        // ni nada que abra pantallas — de esos mejor confirmar.
        "ls" | "cat" | "pwd" | "echo" | "date" | "whoami" | "id" | "groups"
        | "hostname" | "uname" | "uptime" | "printenv" | "wc" | "sort" | "uniq"
        | "cut" | "head" | "tail" | "column" | "jq" | "bat" | "exa" | "rg" | "fd"
        | "file" | "stat" | "tree" | "du" | "df" | "ps" | "grep" | "egrep"
        | "fgrep" | "seq" | "true" | "lsof" | "sw_vers" | "arch" => true,
        "command" => matches!(args.first().copied().unwrap_or(""), "-v" | "-V"),
        "type" => true,
        "find" => !(has_flag("-delete") || has_flag("-exec") || has_flag("-ok") || has_flag("-fprint")),
        "git" => match args.first().copied().unwrap_or("") {
            "status" | "log" | "diff" | "show" | "blame" | "shortlog" | "describe"
            | "ls-files" | "help" | "var" => true,
            "branch" => !args.iter().any(|a| a.starts_with('-')),
            "remote" => args.is_empty() || args[0] == "-v" || args[0] == "show",
            "stash" => args.first() == Some(&"list"),
            _ => false, // add/commit/push/reset/checkout/clean… => confirmar
        },
        "docker" => matches!(
            args.first().copied().unwrap_or(""),
            "ps" | "images" | "logs" | "inspect" | "version" | "top" | "stats" | "ls"
        ),
        "kubectl" => matches!(
            args.first().copied().unwrap_or(""),
            "get" | "describe" | "logs" | "top" | "version"
        ),
        "brew" => matches!(
            args.first().copied().unwrap_or(""),
            "list" | "ls" | "info" | "search" | "outdated"
        ),
        "npm" | "pnpm" | "yarn" => matches!(
            args.first().copied().unwrap_or(""),
            "list" | "ls" | "outdated" | "info" | "view" | "why"
        ),
        _ => false,
    }
}

