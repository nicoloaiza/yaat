//! Protección de secretos: rutas sensibles (credenciales, llaves, la
//! config de yaat con las API keys) y redacción de tokens antes de mandar
//! cualquier texto al proveedor del modelo.
//!
//! Todo lo que el agente lee (archivos, salidas de comandos) viaja al LLM,
//! que puede ser remoto. Aquí está la última barrera.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

/// Crea un archivo temporal **nuevo** (falla si el nombre ya existe: no
/// sigue symlinks, no hay ventana para que otro proceso se adelante) con
/// nombre impredecible y permisos 600, para escribir secretos de paso
/// (entornos, audio de voz…) sin dejarlos en una ruta fija que cualquiera
/// pueda anticipar ni leer. Reintenta unas pocas veces por si el nombre
/// choca con algo que ya existe.
pub fn secure_temp_file(prefix: &str) -> io::Result<(File, PathBuf)> {
    let dir = std::env::temp_dir();
    let mut last_err = io::Error::new(io::ErrorKind::AlreadyExists, "sin intentos");
    for _ in 0..8 {
        let path = dir.join(format!(
            "{prefix}-{}-{:016x}",
            std::process::id(),
            random_suffix()
        ));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true); // O_EXCL + O_CREAT
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(f) => return Ok((f, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last_err = e,
            Err(e) => return Err(e),
        }
    }
    Err(last_err)
}

fn random_suffix() -> u128 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut h = RandomState::new().build_hasher();
    if let Ok(d) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        h.write_u128(d.as_nanos());
    }
    h.write_usize(std::process::id() as usize);
    (u128::from(h.finish()) << 64) | u128::from(RandomState::new().build_hasher().finish())
}

/// Como `secure_temp_file`, pero crea una carpeta nueva (0700) con nombre
/// impredecible, para datos de paso que necesitan varios archivos (p. ej.
/// el audio y la salida de whisper.cpp).
pub fn secure_temp_dir(prefix: &str) -> io::Result<PathBuf> {
    let base = std::env::temp_dir();
    let mut last_err = io::Error::new(io::ErrorKind::AlreadyExists, "sin intentos");
    for _ in 0..8 {
        let path = base.join(format!(
            "{prefix}-{}-{:016x}",
            std::process::id(),
            random_suffix()
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(path),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    last_err = e;
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        #[cfg(not(unix))]
        {
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(path),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    last_err = e;
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
    }
    Err(last_err)
}

/// Borra el archivo al salir de scope (éxito, error o panic), para que un
/// secreto temporal que Claude ya terminó de usar no se quede en disco por
/// un `return` temprano.
pub struct TempFileGuard(pub PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Como `TempFileGuard`, pero borra una carpeta entera (`remove_dir_all`).
pub struct TempDirGuard(pub PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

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
    ".config/gh/hosts.yml",
    ".config/op",
    "Library/Keychains",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    ".p12",
    ".pem",
    ".key",
];

/// ¿El fragmento es un nombre de archivo tipo .env (".env", ".env.local",
/// pero también "prod.env", "secrets.env", "foo.env.bak"…)?
fn is_dotenv(tok: &str) -> bool {
    let name = tok.rsplit('/').next().unwrap_or(tok);
    name == ".env" || name.starts_with(".env.") || name.ends_with(".env") || name.contains(".env.")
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
    "lin_api_",
];

/// Todos los secretos que deben redactarse de cualquier texto que vaya al
/// LLM (chat, adjuntos, compartir pestaña, agente): las API keys de yaat,
/// los tokens de los servidores MCP habilitados y los valores secretos de
/// los entornos guardados. Única fuente: usar esto en todos los caminos
/// en vez de reunir `cfg.secrets()` a medias en cada sitio.
pub fn all_secrets(cfg: &crate::config::Config, envs: &[crate::drive::EnvSet]) -> Vec<String> {
    let mut out = cfg.secrets();
    let servers: Vec<crate::mcp::Server> = crate::mcp::load()
        .into_iter()
        .filter(|s| s.enabled)
        .collect();
    out.extend(crate::mcp::all_tokens(&servers));
    for e in envs {
        out.extend(e.secret_values());
    }
    out
}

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
        assert!(mentions_sensitive_path("cat prod.env"));
        assert!(mentions_sensitive_path("cat secrets.env"));
        assert!(mentions_sensitive_path("cat foo.env.bak"));
        assert!(mentions_sensitive_path("cat ~/.config/gh/hosts.yml"));
        assert!(!mentions_sensitive_path("cat src/main.rs"));
        assert!(!mentions_sensitive_path("ls environment/"));
    }

    #[test]
    fn archivos_y_carpetas_temporales_seguros() {
        let (mut f, p1) = secure_temp_file("yaat-test").unwrap();
        std::io::Write::write_all(&mut f, b"secreto").unwrap();
        let (_f2, p2) = secure_temp_file("yaat-test").unwrap();
        assert_ne!(p1, p2, "cada llamada debe generar un nombre distinto");
        assert!(p1.exists() && p2.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p1).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "el archivo temporal debe ser 600");
        }
        {
            // dentro de este scope, el guard lo borra al salir
            let _g = TempFileGuard(p1.clone());
        }
        assert!(!p1.exists(), "el guard debería haber borrado el archivo");
        let _ = std::fs::remove_file(&p2);

        let d1 = secure_temp_dir("yaat-test-dir").unwrap();
        let d2 = secure_temp_dir("yaat-test-dir").unwrap();
        assert_ne!(d1, d2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&d1).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "la carpeta temporal debe ser 700");
        }
        std::fs::write(d1.join("x"), b"y").unwrap();
        {
            let _g = TempDirGuard(d1.clone());
        }
        assert!(!d1.exists(), "el guard debería haber borrado la carpeta");
        let _ = std::fs::remove_dir_all(&d2);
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
