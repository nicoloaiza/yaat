//! Smoke test del núcleo de yaat en el SO actual — sin UI.
//! Verifica la cadena completa de BLOQUES en Linux/macOS:
//!   PTY (zsh real) → integración shell (hooks OSC 133) → parser vte →
//!   bloques con prompt/comando/salida/exit code.
//! Opcionalmente prueba la IA one-shot si hay config de proveedor.
//!
//! Uso: cargo run --bin smoke

use std::time::{Duration, Instant};

use yaat::blocks::Terminal;
use yaat::pty;

fn main() {
    println!("[smoke] SO: {}", std::env::consts::OS);

    // ---- 1) PTY: zsh real con la integración de yaat ----
    let pty = match pty::spawn_zsh(100, 30, None) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[smoke] FALLO al abrir PTY/zsh: {e}");
            std::process::exit(1);
        }
    };
    println!("[smoke] PTY + zsh abiertos ✓");

    let mut term = Terminal::new(100, 30);
    let mut parser = vte::Parser::new();
    let start = Instant::now();
    let mut sent_cmd = false;
    let mut cmd_block = 0usize;
    let mut ok = false;

    // ---- 2) esperar el prompt (OSC 133 A = primer bloque) ----
    while start.elapsed() < Duration::from_secs(25) {
        if let Ok(bytes) = pty.rx.try_recv() {
            term.feed(&mut parser, &bytes);
        }
        // B = zsh marcó dónde empieza el input (sin ella no hay editor propio)
        let has_b = term.blocks.last().is_some_and(|b| b.input_start.is_some());
        if !sent_cmd && term.open_prompt() && !has_b && start.elapsed() > Duration::from_secs(10) {
            eprintln!("[smoke] FALLA: llegó el prompt (OSC 133 A) pero no la marca B");
            std::process::exit(1);
        }
        if !sent_cmd && term.open_prompt() && has_b {
            println!("[smoke] inicio del input marcado (OSC 133 B) ✓");
            sent_cmd = true;
            // índice del bloque que correrá el comando: el push del prompt
            // nuevo (tras el exit) no puede escondernos el resultado
            cmd_block = term.blocks.len() - 1;
            println!("[smoke] prompt recibido (OSC 133 A) ✓");
            pty.write(b"echo HOLA_YAAT_LINUX\r");
        }
        // bloque cerrado con exit 0 tras nuestro comando
        if sent_cmd {
            if let Some(b) = term.blocks.get(cmd_block) {
                if b.exit == Some(0) {
                    ok = true;
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    if !ok {
        let exits: Vec<Option<i32>> = term.blocks.iter().map(|b| b.exit).collect();
        eprintln!(
            "[smoke] FALLO: sin bloque exit 0 — bloques: {}, exits: {:?}, open_prompt: {}",
            term.blocks.len(),
            exits,
            term.open_prompt()
        );
        let last_out = term
            .blocks
            .last()
            .map(yaat::app::block_text_of_output)
            .unwrap_or_default();
        eprintln!("[smoke] último output: {:.120?}", last_out);
        std::process::exit(1);
    }
    println!("[smoke] comando ejecutado → bloque cerrado con exit 0 ✓");

    // ---- 3) la salida del bloque contiene el texto esperado ----
    let out = yaat::app::block_text_of_output(&term.blocks[cmd_block]);
    if out.contains("HOLA_YAAT_LINUX") {
        println!("[smoke] salida del bloque contiene el texto ✓");
    } else {
        eprintln!("[smoke] FALLO: salida inesperada: {out:?}");
        std::process::exit(1);
    }
    println!("[smoke] BLOQUES OK EN {}", std::env::consts::OS);

    // ---- 4) IA one-shot (solo si hay proveedor configurado) ----
    yaat::config::init();
    let cfg = yaat::config::get();
    let configured = std::env::var("YAAT_SMOKE_AI").is_ok()
        && (cfg.provider == yaat::config::ProviderKind::Ollama || !cfg.secrets().is_empty());
    if configured {
        match yaat::provider::nl_to_command("muestra el directorio actual", "/tmp") {
            Ok((cmd, _exp)) => {
                println!("[smoke] IA one-shot OK: {cmd}");
            }
            Err(e) => {
                eprintln!("[smoke] IA one-shot FALLÓ: {e}");
                std::process::exit(2);
            }
        }
    } else {
        println!("[smoke] IA one-shot: omitida (sin proveedor configurado)");
    }
}
