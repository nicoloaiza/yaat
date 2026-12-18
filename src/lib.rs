//! Librería de yaat: todo el motor (PTY, emulador, bloques, IA, harness).
//! El binario de la app (`src/main.rs`) y el smoke test (`src/bin/smoke.rs`)
//! usan estos módulos.

pub mod agent;
pub mod ai;
pub mod app;
pub mod blocks;
pub mod config;
pub mod platform;
pub mod provider;
pub mod pty;
pub mod secrets;
pub mod term;
