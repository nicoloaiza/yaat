//! Librería de yaat: todo el motor (PTY, emulador, bloques, IA, harness).
//! El binario de la app (`src/main.rs`) y el smoke test (`src/bin/smoke.rs`)
//! usan estos módulos.

pub mod agent;
pub mod ai;
pub mod app;
pub mod blocks;
pub mod chat;
pub mod complete;
pub mod config;
pub mod diff;
pub mod drive;
pub mod fsutil;
pub mod fullscreen;
pub mod highlight;
pub mod history;
pub mod interactive;
pub mod keymap;
pub mod layout;
pub mod mcp;
pub mod platform;
pub mod provider;
pub mod pty;
pub mod reports;
pub mod rules;
pub mod secrets;
pub mod share;
pub mod ssh;
pub mod term;
pub mod text;
pub mod theme;
pub mod voice;
