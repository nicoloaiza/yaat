use super::shell::*;
use super::tools::*;
use super::*;
use crate::provider::ToolCall;
use serde_json::json;
use std::path::{Path, PathBuf};

fn finish_call(status: &str, evidence: &str) -> ToolCall {
    ToolCall {
        id: "f".into(),
        name: "finish".into(),
        input: json!({ "status": status, "evidence": evidence }),
    }
}

fn state_ok() -> RunState {
    RunState {
        last_cmd: Some("ls".into()),
        last_exit: Some(0),
    }
}

#[test]
fn plan_desde_la_llamada_y_a_markdown() {
    let input = serde_json::json!({
        "title": "Migrar a nextest",
        "summary": "El repo usa cargo test.",
        "steps": ["instalar cargo-nextest", "  ", "correr cargo nextest run"]
    });
    let p = Plan::from_call("cambia los tests", &input).unwrap();
    assert_eq!(p.steps.len(), 2);
    let md = p.to_markdown(&[StepState::Done, StepState::Pending]);
    assert!(md.starts_with("# Migrar a nextest"));
    assert!(md.contains("- [x] instalar cargo-nextest\n- [ ] correr cargo nextest run"));
    let m = p.as_mission();
    assert!(m.starts_with("cambia los tests") && m.contains("2. correr cargo nextest run"));
    assert!(Plan::from_call("x", &serde_json::json!({"steps": []})).is_none());
    // modo plan: sin finish ni interactivos; ejecutar: con update_plan
    let names = |m: &Mode| -> Vec<String> {
        agent_tools(m)
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap().to_string())
            .collect()
    };
    let plan = names(&Mode::Plan);
    assert!(plan.contains(&"propose_plan".into()) && !plan.contains(&"finish".into()));
    assert!(!plan.contains(&"start_interactive".into()));
    assert!(names(&Mode::Execute(p.clone())).contains(&"update_plan".into()));
    assert!(!names(&Mode::Mission).contains(&"update_plan".into()));
    // subagentes de solo lectura y lectura por lotes en los tres modos
    for m in [Mode::Mission, Mode::Plan, Mode::Execute(p.clone())] {
        let n = names(&m);
        assert!(n.contains(&"delegate_analysis".into()));
        assert!(n.contains(&"read_files".into()));
    }
    // agentes externos solo en misión/ejecución (en /plan nada que modifique)
    assert!(names(&Mode::Mission).contains(&"delegate_coding_agent".into()));
    assert!(names(&Mode::Execute(p.clone())).contains(&"delegate_coding_agent".into()));
    assert!(!names(&Mode::Plan).contains(&"delegate_coding_agent".into()));
}

#[test]
fn agente_maneja_un_repl() {
    if which_zsh().is_none() {
        return;
    }
    let (tx, rx) = channel::<AgentEvent>();
    let (ctl_tx, ctl) = channel::<AgentControl>();
    let ev = Events {
        tx,
        notify: Arc::new(|| {}),
    };
    let mut inter = Interactives::default();
    let mut cwd = "/tmp".to_string();
    let call = |name: &str, input: serde_json::Value| ToolCall {
        id: "1".into(),
        name: name.into(),
        input,
    };
    // abrir `sh` pide aprobación: el usuario aprueba todo el programa
    ctl_tx.send(AgentControl::ApproveSession).unwrap();
    let out = handle_call(
        &call("start_interactive", serde_json::json!({"command": "sh"})),
        &mut cwd,
        Duration::from_secs(5),
        &ev,
        &ctl,
        &mut inter,
    )
    .ok()
    .unwrap();
    assert!(out.content.starts_with("id 1"), "{}", out.content);
    // ya aprobado: las teclas con Enter no vuelven a preguntar
    let out = handle_call(
        &call(
            "send_keys",
            serde_json::json!({"id": 1, "keys": "echo $((40+2))\n"}),
        ),
        &mut cwd,
        Duration::from_secs(5),
        &ev,
        &ctl,
        &mut inter,
    )
    .ok()
    .unwrap();
    assert!(out.content.contains("42"), "{}", out.content);
    let events: Vec<AgentEvent> = rx.try_iter().collect();
    let asks = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::NeedApproval { session: true, .. }))
        .count();
    assert_eq!(asks, 1, "solo se pregunta al abrir");
    assert!(events
        .iter()
        .any(|e| matches!(e, AgentEvent::Screen { id: 1, .. })));
    let out = handle_call(
        &call("close_interactive", serde_json::json!({"id": 1})),
        &mut cwd,
        Duration::from_secs(5),
        &ev,
        &ctl,
        &mut inter,
    )
    .ok()
    .unwrap();
    assert!(out.content.starts_with("cerrado"));
    assert_eq!(inter.open(), 0);
}

#[test]
fn nivel2_rechaza_evidencia_vacia() {
    let r = validate_finish(&finish_call("done", "hecho"), &state_ok(), ".");
    assert!(r.is_err());
}

#[test]
fn nivel2_acepta_evidencia_real() {
    let r = validate_finish(
        &finish_call("done", "exit 0 de ls: hay 12 archivos"),
        &state_ok(),
        ".",
    );
    assert!(r.is_ok());
}

#[test]
fn nivel3_rechaza_done_con_ultimo_comando_fallido() {
    let state = RunState {
        last_cmd: Some("grep nada archivo".into()),
        last_exit: Some(1),
    };
    let r = validate_finish(
        &finish_call("done", "todo quedó verificado correctamente"),
        &state,
        ".",
    );
    assert!(r.is_err());
}

#[test]
fn nivel3_rechaza_archivo_inexistente() {
    let r = validate_finish(
        &finish_call("done", "creé resultado_final.xyz con el contenido"),
        &state_ok(),
        ".",
    );
    assert!(r.is_err());
}

#[test]
fn captura_guarda_cabeza_y_cola() {
    let mut c = Capture::new(4, 4);
    c.push(b"0123456789abcdef");
    let s = c.finish();
    assert!(s.starts_with("0123"));
    assert!(s.ends_with("cdef"));
    assert!(s.contains("8 bytes omitidos"));
}

#[test]
fn strip_ansi_quita_colores_y_osc() {
    assert_eq!(
        strip_ansi("\x1b[1;31mrojo\x1b[0m\x1b]0;titulo\x07 ok\r"),
        "rojo ok"
    );
}

#[test]
fn rutas_relativas_al_cwd_del_agente() {
    assert_eq!(
        resolve("/tmp/proy", "src/a.rs"),
        PathBuf::from("/tmp/proy/src/a.rs")
    );
    assert_eq!(
        resolve("/tmp/proy", "/etc/hosts"),
        PathBuf::from("/etc/hosts")
    );
}

#[test]
fn read_file_bloquea_credenciales() {
    assert!(read_file(Path::new("/home/x/.ssh/id_ed25519")).starts_with("BLOQUEADO"));
}

#[cfg(unix)]
#[test]
fn run_shell_persiste_cwd_y_exit() {
    if !Path::new(&crate::pty::zsh_path()).exists() && which_zsh().is_none() {
        return; // sin zsh en esta máquina
    }
    let (_tx, rx) = channel();
    let r = run_shell(
        "cd /tmp && echo hola; exit 3",
        "/",
        Duration::from_secs(20),
        &rx,
    )
    .ok()
    .unwrap();
    assert_eq!(r.exit, 3);
    assert!(r.output.contains("hola"));
    let tmp = std::fs::canonicalize("/tmp").unwrap();
    assert_eq!(std::fs::canonicalize(&r.cwd).unwrap(), tmp);
}

#[cfg(unix)]
#[test]
fn run_shell_timeout_mata() {
    if which_zsh().is_none() {
        return;
    }
    let (_tx, rx) = channel();
    let r = run_shell("sleep 30", "/", Duration::from_millis(300), &rx)
        .ok()
        .unwrap();
    assert!(r.timed_out);
    assert_eq!(r.exit, 124);
}

fn which_zsh() -> Option<()> {
    std::process::Command::new("sh")
        .args(["-c", "command -v zsh"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|_| ())
}

#[test]
fn nivel3_acepta_archivo_real() {
    let r = validate_finish(
        &finish_call("done", "verifiqué Cargo.toml con el contenido correcto"),
        &state_ok(),
        ".",
    );
    assert!(r.is_ok());
}

#[test]
fn missing_paths_no_marca_nombres_de_producto() {
    // "Node.js" no es un archivo del repo: no debería contarse como ruta
    // faltante aunque "parezca" un archivo (base.ext).
    assert!(missing_paths("instalé Node.js para correr el script", ".").is_empty());
    assert!(missing_paths("usa Vue.js o React.js, como prefieras", ".").is_empty());
    // pero un archivo real en minúsculas sigue detectándose si no existe
    assert_eq!(
        missing_paths("edité nodo.ts con los cambios", "."),
        vec!["nodo.ts"]
    );
}

#[test]
fn missing_paths_reconoce_urls_sin_http() {
    assert!(missing_paths("lo subí a www.example.com/repo", ".").is_empty());
    assert!(missing_paths("clona ssh://git@github.com/x/y.git", ".").is_empty());
    assert!(missing_paths("ver https://x.com/a/b.rs para más", ".").is_empty());
}

#[test]
fn missing_paths_expande_virgulilla() {
    let home = std::env::var("HOME").unwrap_or_default();
    if home.is_empty() {
        return;
    }
    // Cargo.toml de este repo sí existe bajo cwd=".", pero ~/Cargo.toml
    // casi seguro no existe bajo el HOME real: confirmamos que se evalúa
    // con el HOME expandido y no como "./~/Cargo.toml" literal (que
    // tampoco existiría, así que probamos con un archivo que sí creamos).
    let marker = std::path::Path::new(&home).join("yaat-test-marker-unico.txt");
    std::fs::write(&marker, "x").unwrap();
    let evidence = format!(
        "revisé ~/{} con el contenido esperado",
        "yaat-test-marker-unico.txt"
    );
    let r = missing_paths(&evidence, "/tmp");
    let _ = std::fs::remove_file(&marker);
    assert!(r.is_empty(), "{r:?}");
}

#[test]
fn missing_paths_detecta_ruta_inexistente_con_virgulilla() {
    let r = missing_paths("mira ~/no-existe-de-verdad-xyz.rs", "/tmp");
    assert_eq!(r, vec!["~/no-existe-de-verdad-xyz.rs"]);
}

#[test]
fn missing_paths_respeta_comillas_con_espacios() {
    // Sin comillas, "notas con espacios.md" se partiría en 3 tokens y
    // ninguno "parecería" ruta completa; con comillas debe tratarse como
    // un solo token y reportarse si no existe.
    let r = missing_paths("guardé el archivo en \"notas con espacios.md\"", ".");
    assert_eq!(r, vec!["notas con espacios.md"]);
}

#[cfg(test)]
mod remote_tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn rutas_y_comillas() {
        assert_eq!(sh_quote("a'b"), "'a'\\''b'");
        assert_eq!(remote_path("~/p", "src/x.rs"), "~/p/src/x.rs");
        assert_eq!(remote_path("~/p", "/etc/hosts"), "/etc/hosts");
        assert_eq!(remote_path("/srv", "."), "/srv");
        assert_eq!(remote_arg("~"), "\"$HOME\"");
        assert_eq!(remote_arg("~/a b"), "\"$HOME\"/'a b'");
    }

    #[test]
    fn host_hostil_no_rompe_las_comillas_del_script_remoto() {
        // un host (p. ej. de un workflow/import no confiable) con `"`, `$`,
        // `` ` `` o `\` no debe poder cerrar el `echo "…"` del script y
        // colar comandos en la máquina remota.
        let hostil = "x\"; rm -rf ~; echo \"";
        let limpio = sanitize_for_dquotes(hostil);
        assert!(!limpio.contains('"'));
        assert!(!limpio.contains('\\'));
        assert!(!limpio.contains('$'));
        assert!(!limpio.contains('`'));
    }

    /// Solo corre donde hay un host `srvb` alcanzable sin contraseña.
    #[test]
    fn comando_remoto_por_ssh() {
        let ok = Command::new("ssh")
            .args([
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=3",
                "srvb",
                "true",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("sin host srvb: se omite");
            return;
        }
        let (_tx, rx) = channel::<AgentControl>();
        let t = Duration::from_secs(20);
        let r = run_ssh(
            "srvb",
            "mkdir -p yaat-t && cd yaat-t && echo hola; false",
            "~",
            t,
            &rx,
        )
        .unwrap();
        assert_eq!(r.output.trim(), "hola");
        assert_eq!(r.exit, 1);
        assert!(
            !r.cwd.contains(':') && r.cwd.ends_with("/yaat-t"),
            "{}",
            r.cwd
        );
        remote_write("srvb", "~/yaat-t/n.txt", "uno\ndos\n").unwrap();
        assert_eq!(
            remote_read_raw("srvb", "~/yaat-t/n.txt").unwrap(),
            "uno\ndos\n"
        );
        assert_eq!(remote_read_raw("srvb", "~/yaat-t/no-existe").unwrap(), "");
        assert!(remote_read("srvb", "~/yaat-t/n.txt", t, &rx)
            .unwrap()
            .contains("dos"));
        let nope = run_ssh("srvb", "true", "/no/existe", t, &rx).unwrap();
        assert_eq!(nope.exit, 1);
        assert!(
            nope.output.contains("no existe la carpeta /no/existe"),
            "{}",
            nope.output
        );
        let bad = run_ssh(
            "host-que-no-existe.invalid",
            "true",
            "~",
            Duration::from_secs(15),
            &rx,
        )
        .unwrap();
        assert_eq!(bad.exit, 255);
        assert!(bad.output.contains("no se pudo conectar"), "{}", bad.output);
    }
}

#[test]
fn read_files_lee_varios_en_una_llamada_y_acota_el_lote() {
    let dir = std::env::temp_dir().join(format!("yaat-read-files-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..17 {
        std::fs::write(dir.join(format!("f{i}.txt")), format!("contenido {i}\n")).unwrap();
    }
    let cwd = dir.to_string_lossy().to_string();
    let out = tools::read_files_local(
        &cwd,
        &[
            "f0.txt".into(),
            "f1.txt".into(),
            "f0.txt".into(),
            "no-existe.txt".into(),
        ],
    );
    assert!(out.contains("## f0.txt") && out.contains("contenido 0"));
    assert!(out.contains("## f1.txt") && out.contains("contenido 1"));
    assert_eq!(out.matches("## f0.txt").count(), 1, "no repite duplicados");
    assert!(out.contains("## no-existe.txt") && out.contains("error leyendo"));

    let many: Vec<String> = (0..17).map(|i| format!("f{i}.txt")).collect();
    let out = tools::read_files_local(&cwd, &many);
    assert!(out.contains("## f15.txt"));
    assert!(
        !out.contains("## f16.txt"),
        "máximo 16 archivos por llamada"
    );
    assert!(out.contains("máximo 16"));

    assert!(tools::read_files_local(&cwd, &[]).contains("necesita paths"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn comando_para_agentes_externos() {
    let mut cfg = crate::config::Config::default();
    let (label, cmd) = tools::external_command("claude_code", "arregla el bug", &cfg).unwrap();
    assert_eq!(label, "Claude Code");
    assert_eq!(cmd, "claude -p 'arregla el bug'");
    let (label, cmd) = tools::external_command("codex", "it's ok", &cfg).unwrap();
    assert_eq!(label, "Codex");
    assert!(cmd.starts_with("codex exec "));
    assert!(cmd.contains("ok"));
    assert!(tools::external_command("otro", "x", &cfg).is_err());
    assert!(tools::external_command("codex", "   ", &cfg).is_err());
    assert!(tools::external_command("codex", &"x".repeat(24_001), &cfg).is_err());
    cfg.claude_code_cmd = "mi-claude --model sonnet".into();
    let (_, cmd) = tools::external_command("claude", "hola", &cfg).unwrap();
    assert_eq!(cmd, "mi-claude --model sonnet 'hola'");
    cfg.codex_cmd = "  ".into();
    assert!(tools::external_command("codex", "hola", &cfg).is_err());
}

/// Vigilante de prueba: cuenta avances y responde siempre lo mismo al timeout.
#[cfg(unix)]
struct Scripted {
    answer: Vec<Patience>,
    progress: usize,
    asked: usize,
}

#[cfg(unix)]
impl Watcher for Scripted {
    fn progress(&mut self, _s: &Snapshot) -> Result<(), Halt> {
        self.progress += 1;
        Ok(())
    }
    fn timeout(&mut self, _s: &Snapshot) -> Result<Patience, Halt> {
        self.asked += 1;
        Ok(if self.answer.is_empty() {
            Patience::Kill
        } else {
            self.answer.remove(0)
        })
    }
}

#[cfg(unix)]
#[test]
fn timeout_esperar_deja_terminar() {
    if which_zsh().is_none() {
        return;
    }
    let (_tx, rx) = channel();
    let mut w = Scripted {
        answer: vec![Patience::Wait(Duration::from_secs(10))],
        progress: 0,
        asked: 0,
    };
    let (r, d) = run_shell_watched(
        "sleep 1; echo listo",
        "/",
        Duration::from_millis(200),
        &rx,
        &mut w,
    )
    .ok()
    .unwrap();
    assert_eq!(w.asked, 1);
    assert!(!r.timed_out);
    assert!(d.is_none());
    assert_eq!(r.exit, 0);
    assert!(r.output.contains("listo"));
}

#[cfg(unix)]
#[test]
fn timeout_matar_y_segundo_plano() {
    if which_zsh().is_none() {
        return;
    }
    let (_tx, rx) = channel();
    let mut w = Scripted {
        answer: vec![Patience::Kill],
        progress: 0,
        asked: 0,
    };
    let (r, d) = run_shell_watched("sleep 30", "/", Duration::from_millis(200), &rx, &mut w)
        .ok()
        .unwrap();
    assert!(r.timed_out && d.is_none());
    assert_eq!(r.exit, 124);

    // segundo plano: vuelve ya, el proceso sigue y su salida llega al registro
    let mut w = Scripted {
        answer: vec![Patience::Background],
        progress: 0,
        asked: 0,
    };
    let t = std::time::Instant::now();
    let (r, d) = run_shell_watched(
        "echo inicio; sleep 1; echo fin",
        "/",
        Duration::from_millis(200),
        &rx,
        &mut w,
    )
    .ok()
    .unwrap();
    assert!(t.elapsed() < Duration::from_millis(900));
    assert!(!r.timed_out);
    let d = d.expect("debe quedar en segundo plano");
    assert!(d.exit.lock().unwrap().is_none());
    for _ in 0..60 {
        if d.exit.lock().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(*d.exit.lock().unwrap(), Some(0));
    let log = std::fs::read_to_string(&d.log).unwrap_or_default();
    assert!(log.contains("inicio") && log.contains("fin"));
    let _ = std::fs::remove_file(&d.log);
}

#[cfg(unix)]
#[test]
fn herramientas_en_segundo_plano() {
    if which_zsh().is_none() {
        return;
    }
    let (ev_tx, _rx_ev) = channel::<AgentEvent>();
    let ev = Events {
        tx: ev_tx,
        notify: Arc::new(|| {}),
    };
    let (_tx, rx) = channel::<AgentControl>();
    let mut inter = Interactives {
        auto_mode: true,
        ..Default::default()
    };
    let mut cwd = "/".to_string();
    let mk = |name: &str, input: serde_json::Value| ToolCall {
        id: "x".into(),
        name: name.into(),
        input,
    };
    let t = Duration::from_secs(30);
    let r = handle_call(
        &mk(
            "run_background",
            json!({"command": "echo uno; sleep 5; echo dos"}),
        ),
        &mut cwd,
        t,
        &ev,
        &rx,
        &mut inter,
    )
    .ok()
    .unwrap();
    assert!(
        r.content.contains("segundo plano con id 1"),
        "{}",
        r.content
    );
    std::thread::sleep(Duration::from_millis(500));
    let r = handle_call(
        &mk("check_background", json!({"id": 1})),
        &mut cwd,
        t,
        &ev,
        &rx,
        &mut inter,
    )
    .ok()
    .unwrap();
    assert!(
        r.content.contains("corriendo") && r.content.contains("uno"),
        "{}",
        r.content
    );
    let r = handle_call(
        &mk("stop_background", json!({"id": 1})),
        &mut cwd,
        t,
        &ev,
        &rx,
        &mut inter,
    )
    .ok()
    .unwrap();
    assert!(r.content.contains("detenido"));
    let r = handle_call(
        &mk("check_background", json!({"id": 9})),
        &mut cwd,
        t,
        &ev,
        &rx,
        &mut inter,
    )
    .ok()
    .unwrap();
    assert!(r.content.contains("no existe"));
}
