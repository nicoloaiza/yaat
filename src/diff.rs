//! Diffs: cálculo línea a línea, formato unificado, parser de `git diff` y
//! parche de un solo hunk (para aplicarlo o revertirlo con `git apply`).

/// Una línea de un hunk: ' ' contexto, '+' añadida, '-' quitada.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub kind: char,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hunk {
    /// "@@ -1,3 +1,4 @@ fn main" tal cual.
    pub header: String,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, PartialEq, Eq, Copy)]
pub enum Area {
    /// En el índice (git add).
    Staged,
    /// En el árbol de trabajo, sin añadir.
    Unstaged,
    /// Archivo nuevo que git no sigue.
    Untracked,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileDiff {
    pub path: String,
    /// Líneas de cabecera (diff --git, index, ---, +++…) para rehacer parches.
    pub header: Vec<String>,
    pub hunks: Vec<Hunk>,
    pub binary: bool,
    pub area: Area,
}

impl FileDiff {
    pub fn counts(&self) -> (usize, usize) {
        let mut add = 0;
        let mut del = 0;
        for h in &self.hunks {
            for l in &h.lines {
                match l.kind {
                    '+' => add += 1,
                    '-' => del += 1,
                    _ => {}
                }
            }
        }
        (add, del)
    }

    /// Parche con la cabecera y solo el hunk `i`.
    pub fn hunk_patch(&self, i: usize) -> Option<String> {
        let h = self.hunks.get(i)?;
        let mut p = String::new();
        for l in &self.header {
            p.push_str(l);
            p.push('\n');
        }
        p.push_str(&hunk_text(h));
        Some(p)
    }

    /// El archivo completo como texto de diff.
    pub fn text(&self) -> String {
        let mut p = String::new();
        for l in &self.header {
            p.push_str(l);
            p.push('\n');
        }
        for h in &self.hunks {
            p.push_str(&hunk_text(h));
        }
        p
    }
}

pub fn hunk_text(h: &Hunk) -> String {
    let mut p = format!("{}\n", h.header);
    for l in &h.lines {
        if l.kind == '\\' {
            p.push_str(&format!("\\{}\n", l.text));
        } else {
            p.push(l.kind);
            p.push_str(&l.text);
            p.push('\n');
        }
    }
    p
}

/// Parser de la salida de `git diff` (varios archivos).
pub fn parse_git(text: &str, area: Area) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut in_hunk = false;
    for line in text.lines() {
        if line.starts_with("diff --git ") {
            // "diff --git a/x b/x": el de b/ es el nombre actual
            let path = line
                .rsplit_once(" b/")
                .map(|(_, p)| p.to_string())
                .unwrap_or_else(|| line.trim_start_matches("diff --git ").to_string());
            files.push(FileDiff {
                path,
                header: vec![line.to_string()],
                hunks: Vec::new(),
                binary: false,
                area,
            });
            in_hunk = false;
            continue;
        }
        let Some(f) = files.last_mut() else { continue };
        if line.starts_with("@@") {
            f.hunks.push(Hunk {
                header: line.to_string(),
                lines: Vec::new(),
            });
            in_hunk = true;
            continue;
        }
        if in_hunk {
            if let Some(h) = f.hunks.last_mut() {
                let mut chars = line.chars();
                match chars.next() {
                    Some(k @ (' ' | '+' | '-')) => h.lines.push(Line {
                        kind: k,
                        text: chars.as_str().to_string(),
                    }),
                    Some('\\') => h.lines.push(Line {
                        kind: '\\',
                        text: chars.as_str().to_string(),
                    }),
                    None => h.lines.push(Line {
                        kind: ' ',
                        text: String::new(),
                    }),
                    _ => {}
                }
            }
            continue;
        }
        if line.starts_with("Binary files") || line.starts_with("GIT binary patch") {
            f.binary = true;
        }
        if let Some(p) = line.strip_prefix("+++ b/") {
            f.path = p.to_string();
        }
        f.header.push(line.to_string());
    }
    files
}

/// Operaciones de un diff de líneas.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Same(usize, usize),
    Del(usize),
    Add(usize),
}

/// Diff de líneas: recorta el prefijo y el sufijo comunes y hace LCS en el
/// medio (si el medio es enorme, lo da como reemplazo completo).
fn ops(a: &[&str], b: &[&str]) -> Vec<Op> {
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf]
    {
        suf += 1;
    }
    let (am, bm) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let mut out: Vec<Op> = (0..pre).map(|i| Op::Same(i, i)).collect();
    let (n, m) = (am.len(), bm.len());
    if n * m > 4_000_000 {
        out.extend((0..n).map(|i| Op::Del(pre + i)));
        out.extend((0..m).map(|j| Op::Add(pre + j)));
    } else {
        // dp[i][j] = LCS de am[i..] y bm[j..]
        let mut dp = vec![0u32; (n + 1) * (m + 1)];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i * (m + 1) + j] = if am[i] == bm[j] {
                    dp[(i + 1) * (m + 1) + j + 1] + 1
                } else {
                    dp[(i + 1) * (m + 1) + j].max(dp[i * (m + 1) + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if i < n && j < m && am[i] == bm[j] {
                out.push(Op::Same(pre + i, pre + j));
                i += 1;
                j += 1;
            } else if i < n && (j == m || dp[(i + 1) * (m + 1) + j] >= dp[i * (m + 1) + j + 1]) {
                // primero lo que se quita, como git
                out.push(Op::Del(pre + i));
                i += 1;
            } else {
                out.push(Op::Add(pre + j));
                j += 1;
            }
        }
    }
    let (an, bn) = (a.len(), b.len());
    out.extend((0..suf).map(|k| Op::Same(an - suf + k, bn - suf + k)));
    out
}

/// Diff unificado de `old` → `new` (con `context` líneas de contexto).
/// "" si son iguales.
pub fn unified(old: &str, new: &str, path: &str, context: usize) -> String {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let ops = ops(&a, &b);
    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, o)| !matches!(o, Op::Same(..)))
        .map(|(i, _)| i)
        .collect();
    if changed.is_empty() {
        return String::new();
    }
    // agrupar cambios cercanos en hunks
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for &c in &changed {
        let start = c.saturating_sub(context);
        let end = (c + context + 1).min(ops.len());
        match groups.last_mut() {
            Some(g) if start <= g.1 => g.1 = end,
            _ => groups.push((start, end)),
        }
    }
    let old_name = if old.is_empty() {
        "/dev/null".to_string()
    } else {
        format!("a/{path}")
    };
    let mut out = format!("--- {old_name}\n+++ b/{path}\n");
    for (s, e) in groups {
        let (mut oa, mut ob) = (None, None);
        let (mut ol, mut nl) = (0, 0);
        let mut body = String::new();
        for op in &ops[s..e] {
            match *op {
                Op::Same(i, j) => {
                    oa.get_or_insert(i);
                    ob.get_or_insert(j);
                    ol += 1;
                    nl += 1;
                    body.push_str(&format!(" {}\n", a[i]));
                }
                Op::Del(i) => {
                    oa.get_or_insert(i);
                    ol += 1;
                    body.push_str(&format!("-{}\n", a[i]));
                }
                Op::Add(j) => {
                    ob.get_or_insert(j);
                    nl += 1;
                    body.push_str(&format!("+{}\n", b[j]));
                }
            }
        }
        // posiciones 1-based; un lado vacío se cuenta desde la línea previa
        let first_old = oa.map(|x| x + 1).unwrap_or(0);
        let first_new = ob.map(|x| x + 1).unwrap_or(0);
        let os = if ol == 0 {
            first_old.saturating_sub(1)
        } else {
            first_old
        };
        let ns = if nl == 0 {
            first_new.saturating_sub(1)
        } else {
            first_new
        };
        out.push_str(&format!("@@ -{os},{ol} +{ns},{nl} @@\n"));
        out.push_str(&body);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_unificado() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n";
        let new = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\n";
        let d = unified(old, new, "x.txt", 1);
        assert_eq!(
            d,
            "--- a/x.txt\n+++ b/x.txt\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n@@ -10,1 +10,2 @@\n j\n+k\n"
        );
        assert_eq!(unified("igual\n", "igual\n", "x", 3), "");
        let nuevo = unified("", "hola\nmundo\n", "n.txt", 3);
        assert!(
            nuevo.starts_with("--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1,2 @@\n+hola\n+mundo\n"),
            "{nuevo}"
        );
        // el diff se puede volver a leer
        let files = parse_git(&format!("diff --git a/x.txt b/x.txt\n{d}"), Area::Unstaged);
        assert_eq!(files[0].hunks.len(), 2);
        assert_eq!(files[0].counts(), (2, 1));
    }

    /// Documenta el punto ciego de `unified`: compara por líneas
    /// (`str::lines()`), que ignora `\r` y el salto de línea final. Si el
    /// contenido solo cambia en eso, da "" aunque `old != new`. Quien llama
    /// a `unified` para decidir si escribir un archivo NO puede usar
    /// `diff.is_empty()` para eso: tiene que comparar `old == new` aparte
    /// (así lo hace `handle_edit` en agent.rs).
    #[test]
    fn ciego_a_crlf_y_al_salto_final() {
        assert_eq!(unified("a\nb\n", "a\r\nb\r\n", "x", 3), "");
        assert_ne!("a\nb\n", "a\r\nb\r\n");
        assert_eq!(unified("a\nb\n", "a\nb", "x", 3), "");
        assert_ne!("a\nb\n", "a\nb");
    }

    #[test]
    fn lee_git_diff_y_arma_parche_de_un_hunk() {
        let text = "diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n fn a() {\n-    1\n+    2\n@@ -10 +10,2 @@\n x\n+y\n\\ No newline at end of file\ndiff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n";
        let f = parse_git(text, Area::Staged);
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].path, "src/a.rs");
        assert_eq!(f[0].header.len(), 4);
        assert_eq!(f[0].hunks[1].lines.last().unwrap().kind, '\\');
        assert!(f[1].binary && f[1].hunks.is_empty());
        let p = f[0].hunk_patch(1).unwrap();
        assert!(p.starts_with("diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -10 +10,2 @@\n x\n+y\n\\ No newline at end of file\n"));
        assert!(!p.contains("-    1"));
        assert_eq!(f[0].text().matches("@@").count(), 4);
    }

    /// El parche de un hunk se aplica de verdad con git.
    #[test]
    fn git_aplica_el_parche_de_un_hunk() {
        let git = |dir: &std::path::Path, args: &[&str]| {
            std::process::Command::new("git")
                .current_dir(dir)
                .args(args)
                .output()
        };
        let d = std::env::temp_dir().join(format!("yaat-diff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        if git(&d, &["init", "-q"]).is_err() {
            return;
        }
        let base: String = (1..=30).map(|i| format!("l{i}\n")).collect();
        std::fs::write(d.join("f.txt"), &base).unwrap();
        git(&d, &["add", "."]).unwrap();
        git(
            &d,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "base",
            ],
        )
        .unwrap();
        let changed = base.replace("l2\n", "L2\n").replace("l28\n", "L28\n");
        std::fs::write(d.join("f.txt"), &changed).unwrap();
        let out = git(&d, &["diff", "--no-color"]).unwrap();
        let f = parse_git(&String::from_utf8_lossy(&out.stdout), Area::Unstaged);
        assert_eq!(f[0].hunks.len(), 2);
        // revertir solo el segundo hunk
        let patch = f[0].hunk_patch(1).unwrap();
        let p = d.join("h.patch");
        std::fs::write(&p, patch).unwrap();
        let r = git(&d, &["apply", "-R", "h.patch"]).unwrap();
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        let now = std::fs::read_to_string(d.join("f.txt")).unwrap();
        assert!(now.contains("L2\n") && now.contains("l28\n") && !now.contains("L28"));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
