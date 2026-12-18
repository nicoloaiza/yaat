//! Protección de secretos: rutas sensibles (credenciales, llaves, la
//! config de yaat con las API keys) y redacción de tokens antes de mandar
//! cualquier texto al proveedor del modelo.
//!
//! Todo lo que el agente lee (archivos, salidas de comandos) viaja al LLM,
//! que puede ser remoto. Aquí está la última barrera.

use std::path::{Path, PathBuf};

/// Fragmentos de ruta que nunca se leen sin aprobación explícita.
const SENSITIVE_FRAGMENTS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".config/gcloud",
    ".config/yaat",
    ".kube/config",
    ".docker/config.json",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    "Library/Keychains",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    ".p12",
    ".pem",
    ".key",
];

/// ¿El fragmento es un nombre de archivo .env (".env", ".env.local"…)?
fn is_dotenv(tok: &str) -> bool {
    let name = tok.rsplit('/').next().unwrap_or(tok);
    name == ".env" || name.starts_with(".env.")
}

/// ¿Un texto (comando o ruta) menciona una ruta sensible?
pub fn mentions_sensitive_path(text: &str) -> bool {
    text.split(|c: char| c.is_whitespace() || c == '=' || c == '\'' || c == '"')
        .filter(|t| !t.is_empty())
        .any(|t| is_dotenv(t) || SENSITIVE_FRAGMENTS.iter().any(|f| t.contains(f)))
}

/// ¿La ruta (ya resuelta) es sensible? Resuelve symlinks si puede, para
/// que `ln -s ~/.ssh/id_rsa x` no sirva de atajo.
pub fn is_sensitive_path(path: &Path) -> bool {
    let real: PathBuf = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = real.to_string_lossy();
    mentions_sensitive_path(&s) || mentions_sensitive_path(&path.to_string_lossy())
}

/// Prefijos de tokens conocidos (API keys, PATs…).
const TOKEN_PREFIXES: &[&str] = &[
    "sk-ant-",
    "sk-or-",
    "sk-proj-",
    "sk-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "AKIA",
    "AIza",
    "hf_",
];

/// Reemplaza secretos por `[REDACTADO]`: bloques PEM de llaves privadas,
/// tokens con prefijos conocidos y los valores exactos de `known` (las
/// API keys configuradas en yaat).
pub fn redact(text: &str, known: &[String]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_pem = false;
    for line in text.split_inclusive('\n') {
        if line.contains("-----BEGIN") && line.contains("PRIVATE KEY") {
            in_pem = true;
            out.push_str("[REDACTADO: llave privada]\n");
            continue;
        }
        if in_pem {
            if line.contains("-----END") {
                in_pem = false;
            }
            continue;
        }
        out.push_str(&redact_tokens(line));
    }
    for k in known {
        if k.len() >= 8 {
            out = out.replace(k.as_str(), "[REDACTADO]");
        }
    }
    out
}

fn redact_tokens(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        let is_secret = TOKEN_PREFIXES
            .iter()
            .any(|p| word.starts_with(p) && word.len() >= p.len() + 16);
        if is_secret {
            out.push_str("[REDACTADO]");
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for ch in line.chars() {
        if ch.is_alphanumeric() || matches!(ch, '-' | '_') {
            word.push(ch);
        } else {
            flush(&mut word, &mut out);
            out.push(ch);
        }
    }
    flush(&mut word, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rutas_sensibles() {
        assert!(mentions_sensitive_path("cat ~/.ssh/id_ed25519"));
        assert!(mentions_sensitive_path("grep X .env"));
        assert!(mentions_sensitive_path("cat app/.env.local"));
        assert!(mentions_sensitive_path("cat /Users/nico/.config/yaat/env"));
        assert!(!mentions_sensitive_path("cat src/main.rs"));
        assert!(!mentions_sensitive_path("ls environment/"));
    }

    #[test]
    fn redacta_tokens_y_llaves() {
        let t = "key=sk-ant-api03-abcdefghijklmnopqrstuvwxyz ok\n\
                 -----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\nfin";
        let r = redact(t, &[]);
        assert!(!r.contains("sk-ant-api03"), "{r}");
        assert!(!r.contains("AAAA"), "{r}");
        assert!(r.contains("fin"));
        assert!(r.contains("ok"));
    }

    #[test]
    fn redacta_valores_conocidos() {
        let r = redact("mi clave es abc123secretXYZ", &["abc123secretXYZ".into()]);
        assert_eq!(r, "mi clave es [REDACTADO]");
    }

    #[test]
    fn no_toca_texto_normal() {
        let t = "skip-this task ok, sk-short";
        assert_eq!(redact(t, &[]), t);
    }
}
