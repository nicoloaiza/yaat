//! Modelo de bloques: segmenta el stream del PTY en unidades
//! "prompt + comando + salida" usando los marcadores OSC 133
//! que emite la integración de shell (ver `pty.rs`).

use std::time::Instant;
use vte::{Perform, Params};

use crate::term::Screen;

#[derive(Debug)]
pub struct Block {
    /// Lo que el shell pintó desde que empezó el prompt (PS1 con colores,
    /// y el eco del comando mientras escribes).
    pub prompt: Screen,
    /// Salida del comando (tras OSC 133 C).
    pub output: Screen,
    pub exit: Option<i32>,
    pub started: Instant,
    pub duration: Option<f64>,
    pub cwd: String,
}

impl Block {
    fn new(cols: usize, cwd: &str) -> Self {
        Self {
            prompt: Screen::new(cols),
            output: Screen::new(cols),
            exit: None,
            started: Instant::now(),
            duration: None,
            cwd: cwd.to_string(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// Antes del primer prompt: salida va al bloque "preamble".
    Idle,
    /// Shell en prompt (bytes -> block.prompt).
    Prompt,
    /// Comando ejecutándose (bytes -> block.output).
    Output,
}

const MAX_BLOCKS: usize = 300;

pub struct Terminal {
    pub blocks: Vec<Block>,
    pub phase: Phase,
    pub cols: usize,
    pub cwd: String,
}

impl Terminal {
    pub fn new(cols: usize) -> Self {
        let preamble = Block::new(cols, "~");
        Self {
            blocks: vec![preamble],
            phase: Phase::Idle,
            cols,
            cwd: "~".into(),
        }
    }

    /// Feed de bytes crudos del PTY. El parser vive fuera de `Terminal`
    /// para evitar el doble borrow (`parser.advance(self, ..)`).
    pub fn feed(&mut self, parser: &mut vte::Parser, bytes: &[u8]) {
        for &b in bytes {
            parser.advance(self, b);
        }
    }

    pub fn set_cols(&mut self, cols: usize) {
        self.cols = cols;
        if let Some(last) = self.blocks.last_mut() {
            last.prompt.cols = cols;
            last.output.cols = cols;
        }
    }

    /// ¿Hay un bloque abierto en prompt? (para dibujar el cursor ahí)
    pub fn open_prompt(&self) -> bool {
        self.phase == Phase::Prompt
    }

    fn screen_mut(&mut self) -> Option<&mut Screen> {
        let b = self.blocks.last_mut()?;
        let screen = match self.phase {
            Phase::Prompt => &mut b.prompt,
            _ => &mut b.output,
        };
        Some(screen)
    }

    fn on_osc133(&mut self, code: u8, exit_raw: Option<&[u8]>) {
        match code {
            b'A' => {
                // Nuevo prompt -> nuevo bloque.
                self.blocks.push(Block::new(self.cols, &self.cwd));
                if self.blocks.len() > MAX_BLOCKS {
                    let excess = self.blocks.len() - MAX_BLOCKS;
                    self.blocks.drain(0..excess);
                }
                self.phase = Phase::Prompt;
            }
            b'C' => {
                self.phase = Phase::Output;
            }
            b'D' => {
                let exit = exit_raw
                    .and_then(|p| std::str::from_utf8(p).ok())
                    .and_then(|s| s.trim().parse::<i32>().ok())
                    .unwrap_or(0);
                if let Some(b) = self.blocks.last_mut() {
                    b.exit = Some(exit);
                    b.duration = Some(b.started.elapsed().as_secs_f64());
                }
                self.phase = Phase::Idle;
            }
            _ => {}
        }
    }
}

impl Perform for Terminal {
    fn print(&mut self, c: char) {
        if let Some(s) = self.screen_mut() {
            s.print(c);
        }
    }

    fn execute(&mut self, byte: u8) {
        if let Some(s) = self.screen_mut() {
            s.execute(byte);
        }
    }

    fn csi_dispatch(&mut self, params: &Params, _inter: &[u8], _ignore: bool, action: char) {
        let ps: Vec<Vec<u16>> = params.iter().map(|p| p.to_vec()).collect();
        if let Some(s) = self.screen_mut() {
            s.csi(&ps, action);
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell: bool) {
        match params.first().copied().unwrap_or(&[]) {
            b"133" => {
                let code = params
                    .get(1)
                    .and_then(|p| p.first())
                    .copied()
                    .unwrap_or(b'A');
                self.on_osc133(code, params.get(2).copied());
            }
            b"7" => {
                // OSC 7: cwd ("file://host/path" o "file:///path")
                if let Some(p) = params.get(1) {
                    let s = String::from_utf8_lossy(p);
                    self.cwd = s
                        .trim_start_matches("file://")
                        .trim_start_matches(|c: char| c != '/')
                        .to_string();
                }
            }
            _ => {}
        }
    }

    fn hook(&mut self, _params: &Params, _inter: &[u8], _ignore: bool, _action: char) {}
    fn put(&mut self, _byte: u8) {}
    fn unhook(&mut self) {}
    fn esc_dispatch(&mut self, _inter: &[u8], _ignore: bool, _byte: u8) {}
}
