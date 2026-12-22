//! Sección MCP de la configuración: catálogo instalable con un clic,
//! servidores instalados (activar, confiar, probar, quitar) y uno propio.
//! Se guarda al instante en `~/.config/yaat/mcp.json`.

use eframe::egui::{self, RichText};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};

use super::{DOT, EXIT_ERR, EXIT_OK};
use crate::mcp::{self, Server, Transport};

pub(super) struct McpUi {
    servers: Vec<Server>,
    /// Resultado de "probar" por servidor (ok, texto).
    status: HashMap<String, (bool, String)>,
    probing: std::collections::HashSet<String>,
    tx: Sender<(String, Result<usize, String>)>,
    rx: Receiver<(String, Result<usize, String>)>,
    /// Token escrito para cada preset o servidor.
    token_input: HashMap<String, String>,
    custom_name: String,
    custom_target: String,
    note: Option<(bool, String)>,
}

impl Default for McpUi {
    fn default() -> Self {
        let (tx, rx) = channel();
        McpUi {
            servers: mcp::load(),
            status: HashMap::new(),
            probing: Default::default(),
            tx,
            rx,
            token_input: HashMap::new(),
            custom_name: String::new(),
            custom_target: String::new(),
            note: None,
        }
    }
}

fn small(ui: &mut egui::Ui, s: &str) {
    ui.label(RichText::new(s).size(11.0).weak());
}

/// "npx -y paquete" → (comando, args); respeta comillas simples o dobles.
pub(super) fn split_command(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has = false;
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                has = true;
            }
            (None, c) if c.is_whitespace() => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

impl McpUi {
    fn persist(&mut self) {
        self.note = Some(match mcp::save(&self.servers) {
            Ok(()) => (true, "guardado".into()),
            Err(e) => (false, format!("no se pudo guardar: {e}")),
        });
    }

    fn probe(&mut self, s: &Server) {
        self.probing.insert(s.name.clone());
        self.status.remove(&s.name);
        let tx = self.tx.clone();
        let s = s.clone();
        std::thread::spawn(move || {
            let r = mcp::probe(&s);
            let _ = tx.send((s.name.clone(), r));
        });
    }

    fn install(&mut self, id: &str) {
        let Some(s) = mcp::preset_server(id) else {
            return;
        };
        if let Some(t) = self.token_input.remove(id).filter(|t| !t.trim().is_empty()) {
            if let Err(e) = mcp::set_token(&s.name, &t) {
                self.note = Some((false, format!("no se pudo guardar el token: {e}")));
                return;
            }
        }
        self.servers.retain(|x| x.name != s.name);
        self.servers.push(s.clone());
        self.servers.sort_by(|a, b| a.name.cmp(&b.name));
        self.persist();
        self.probe(&s);
    }

    fn add_custom(&mut self) {
        let name: String = self
            .custom_name
            .trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let target = self.custom_target.trim().to_string();
        if name.is_empty() || target.is_empty() {
            self.note = Some((false, "falta el nombre o el comando/URL".into()));
            return;
        }
        let transport = if target.starts_with("http://") || target.starts_with("https://") {
            Transport::Http {
                url: target,
                headers: Vec::new(),
            }
        } else {
            let mut parts = split_command(&target);
            if parts.is_empty() {
                return;
            }
            let command = parts.remove(0);
            Transport::Stdio {
                command,
                args: parts,
                env: Vec::new(),
            }
        };
        let s = Server {
            name: name.clone(),
            transport,
            enabled: true,
            trusted: false,
        };
        if let Some(t) = self
            .token_input
            .remove("__custom")
            .filter(|t| !t.trim().is_empty())
        {
            let _ = mcp::set_token(&name, &t);
        }
        self.servers.retain(|x| x.name != name);
        self.servers.push(s.clone());
        self.servers.sort_by(|a, b| a.name.cmp(&b.name));
        self.custom_name.clear();
        self.custom_target.clear();
        self.persist();
        self.probe(&s);
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        while let Ok((name, r)) = self.rx.try_recv() {
            self.probing.remove(&name);
            self.status.insert(
                name,
                match r {
                    Ok(n) => (true, format!("conecta · {n} herramientas")),
                    Err(e) => (false, e),
                },
            );
        }
        if !self.probing.is_empty() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(200));
        }
        small(
            ui,
            "Servidores MCP que el agente conecta al empezar cada misión (y /plan, solo con sus herramientas de lectura). Las llamadas que cambian algo piden aprobación salvo que confíes en el servidor. Esta sección se guarda al instante.",
        );

        // instalados
        let mut remove: Option<usize> = None;
        let mut changed = false;
        let mut probe: Option<Server> = None;
        let mut save_token: Option<String> = None;
        if self.servers.is_empty() {
            small(ui, "Todavía no hay servidores: instala uno del catálogo.");
        }
        for (i, s) in self.servers.iter_mut().enumerate() {
            egui::Frame::none()
                .fill(super::pill_bg())
                .rounding(4.0)
                .inner_margin(egui::Margin::symmetric(8.0, 5.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&s.name).strong());
                        let what = match &s.transport {
                            Transport::Http { url, .. } => url.clone(),
                            Transport::Stdio { command, args, .. } => {
                                format!("{command} {}", args.join(" "))
                            }
                        };
                        ui.label(RichText::new(what).size(11.0).monospace().weak());
                    });
                    ui.horizontal(|ui| {
                        changed |= ui.checkbox(&mut s.enabled, "activo").changed();
                        changed |= ui
                            .checkbox(&mut s.trusted, "confiar")
                            .on_hover_text("sus herramientas no piden aprobación")
                            .changed();
                        if self.probing.contains(&s.name) {
                            ui.spinner();
                        } else if ui.small_button("probar").clicked() {
                            probe = Some(s.clone());
                        }
                        if ui.small_button("quitar").clicked() {
                            remove = Some(i);
                        }
                        if let Some((ok, msg)) = self.status.get(&s.name) {
                            ui.label(RichText::new(msg).size(11.0).color(if *ok {
                                EXIT_OK
                            } else {
                                EXIT_ERR
                            }));
                        }
                    });
                    if matches!(s.transport, Transport::Http { .. }) {
                        ui.horizontal(|ui| {
                            let has = mcp::token(&s.name).is_some();
                            let t = self.token_input.entry(s.name.clone()).or_default();
                            ui.add(
                                egui::TextEdit::singleline(t)
                                    .password(true)
                                    .hint_text(if has {
                                        "token guardado · pega otro para cambiarlo"
                                    } else {
                                        "token (si el servidor lo pide)"
                                    })
                                    .desired_width(260.0),
                            );
                            if !t.trim().is_empty() && ui.small_button("guardar token").clicked() {
                                save_token = Some(s.name.clone());
                            }
                        });
                    }
                });
            ui.add_space(3.0);
        }
        if let Some(name) = save_token {
            let t = self.token_input.remove(&name).unwrap_or_default();
            self.note = Some(match mcp::set_token(&name, &t) {
                Ok(()) => (true, "token guardado".into()),
                Err(e) => (false, e),
            });
            if let Some(s) = self.servers.iter().find(|s| s.name == name).cloned() {
                self.probe(&s);
            }
        }
        if changed {
            self.persist();
        }
        if let Some(i) = remove {
            let s = self.servers.remove(i);
            let _ = mcp::set_token(&s.name, "");
            self.status.remove(&s.name);
            self.persist();
        }
        if let Some(s) = probe {
            self.probe(&s);
        }

        // catálogo
        ui.add_space(4.0);
        ui.label(RichText::new("Catálogo").strong().size(12.0));
        let mut install: Option<&'static str> = None;
        for p in mcp::CATALOG {
            if self.servers.iter().any(|s| s.name == p.id) {
                continue;
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new(p.label).size(12.0).color(DOT));
                ui.label(RichText::new(p.about).size(11.0).weak());
            });
            ui.horizontal(|ui| {
                if !p.token_hint.is_empty() {
                    let t = self.token_input.entry(p.id.to_string()).or_default();
                    ui.add(
                        egui::TextEdit::singleline(t)
                            .password(true)
                            .hint_text(p.token_hint)
                            .desired_width(260.0),
                    );
                    ui.hyperlink_to(RichText::new("crear token").size(11.0), p.token_url);
                }
                if !p.needs.is_empty() {
                    small(ui, &format!("necesita {}", p.needs));
                }
                if ui.small_button("instalar").clicked() {
                    install = Some(p.id);
                }
            });
            ui.add_space(2.0);
        }
        if let Some(id) = install {
            self.install(id);
        }

        // uno propio
        ui.add_space(4.0);
        ui.label(RichText::new("Otro servidor").strong().size(12.0));
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.custom_name)
                    .hint_text("nombre")
                    .desired_width(110.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.custom_target)
                    .hint_text("npx -y paquete   o   https://…/mcp")
                    .desired_width(ui.available_width() - 70.0),
            );
            if ui.small_button("añadir").clicked() {
                self.add_custom();
            }
        });
        if self.custom_target.starts_with("http") {
            let t = self.token_input.entry("__custom".into()).or_default();
            ui.add(
                egui::TextEdit::singleline(t)
                    .password(true)
                    .hint_text("token (opcional)")
                    .desired_width(260.0),
            );
        }
        if let Some(path) = crate::config::yaat_dir().map(|d| d.join("mcp.json")) {
            small(
                ui,
                &format!(
                    "Archivo: {} (formato mcpServers, como Claude Desktop o Cursor)",
                    crate::layout::tilde(&path.display().to_string())
                ),
            );
        }
        if let Some((ok, msg)) = &self.note {
            ui.label(
                RichText::new(msg)
                    .size(11.0)
                    .color(if *ok { EXIT_OK } else { EXIT_ERR }),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parte_comandos() {
        assert_eq!(
            split_command("npx -y @x/y /tmp"),
            ["npx", "-y", "@x/y", "/tmp"]
        );
        assert_eq!(
            split_command(r#"uvx srv --dir "mi carpeta" ''"#),
            ["uvx", "srv", "--dir", "mi carpeta", ""]
        );
        assert!(split_command("   ").is_empty());
    }
}
