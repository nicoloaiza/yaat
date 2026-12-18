//! Librería de yaat: todo el motor (PTY, emulador, bloques, IA, harness).
//! El binario de la app (`src/main.rs`) y el smoke test (`src/bin/smoke.rs`)
//! usan estos módulos.

pub mod ai;
pub mod agent;
pub mod app;
pub mod blocks;
pub mod config;
pub mod platform;
pub mod pty;
pub mod provider;
pub mod secrets;
pub mod term;
