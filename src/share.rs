//! Compartir una pestaña en vivo, en solo lectura, con quien esté en tu red.
//!
//! Un servidor HTTP mínimo (sin dependencias) sirve una página que se
//! actualiza sola con los bloques de la pestaña: comando, salida y exit.
//! - El enlace lleva un token aleatorio: sin él, todo responde 404.
//! - Solo lectura: nadie puede escribir en tu terminal.
//! - La salida va redactada (tus API keys y tokens no salen).
//! - Se apaga al dejar de compartir o al cerrar yaat.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Conexiones simultáneas: cada petición es rapidísima (lee y responde en
/// un timeout de 5s), así que esto de sobra para varios espectadores reales
/// y evita que alguien agote hilos abriendo conexiones sin parar.
const MAX_CONNS: usize = 16;

pub struct Share {
    pub token: String,
    pub port: u16,
    /// La dirección para el enlace (IP de tu red).
    pub host: String,
    snapshot: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
    /// Pedidos de datos recientes (para saber si alguien mira).
    last_poll: Arc<Mutex<Option<Instant>>>,
    polls: Arc<AtomicUsize>,
}

/// Un token difícil de adivinar (urandom; si no hay, reloj + pid).
fn token() -> String {
    let mut buf = [0u8; 16];
    let ok = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_ok();
    if !ok {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
            ^ ((std::process::id() as u128) << 64);
        buf.copy_from_slice(&t.to_le_bytes());
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// La IP de esta máquina en la red local (sin mandar paquetes).
pub fn lan_ip() -> Option<String> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.168.255.255:9").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then(|| ip.to_string())
}

impl Share {
    /// Empieza a servir. `lan` = escuchar en la red (si no, solo en esta Mac).
    pub fn start(lan: bool) -> Result<Share, String> {
        let bind = if lan { "0.0.0.0:0" } else { "127.0.0.1:0" };
        let listener =
            TcpListener::bind(bind).map_err(|e| format!("no se pudo abrir el puerto: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let host = if lan {
            lan_ip().unwrap_or_else(|| "127.0.0.1".into())
        } else {
            "127.0.0.1".into()
        };
        let share = Share {
            token: token(),
            port,
            host,
            snapshot: Arc::new(Mutex::new("{}".into())),
            stop: Arc::new(AtomicBool::new(false)),
            last_poll: Arc::new(Mutex::new(None)),
            polls: Arc::new(AtomicUsize::new(0)),
        };
        let (tok, snap, stop, last, polls) = (
            share.token.clone(),
            share.snapshot.clone(),
            share.stop.clone(),
            share.last_poll.clone(),
            share.polls.clone(),
        );
        let conns = Arc::new(AtomicUsize::new(0));
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        // tope de conexiones simultáneas: sin esto, cualquiera
                        // en la red podía abrir conexiones sin fin y agotar
                        // hilos del sistema (cada una antes lanzaba un hilo
                        // propio, sin límite).
                        if conns.load(Ordering::Relaxed) >= MAX_CONNS {
                            drop(stream);
                            continue;
                        }
                        conns.fetch_add(1, Ordering::Relaxed);
                        let (tok, snap, last, polls, conns) = (
                            tok.clone(),
                            snap.clone(),
                            last.clone(),
                            polls.clone(),
                            conns.clone(),
                        );
                        std::thread::spawn(move || {
                            serve(stream, &tok, &snap, &last, &polls);
                            conns.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(200)),
                }
            }
        });
        Ok(share)
    }

    pub fn url(&self) -> String {
        format!("http://{}:{}/{}", self.host, self.port, self.token)
    }

    /// Lo que verán (JSON de `snapshot_json`).
    pub fn update(&self, json: String) {
        if let Ok(mut s) = self.snapshot.lock() {
            *s = json;
        }
    }

    /// ¿Alguien miró en los últimos segundos?
    pub fn watched(&self) -> bool {
        self.last_poll
            .lock()
            .ok()
            .and_then(|l| *l)
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
    }

    pub fn requests(&self) -> usize {
        self.polls.load(Ordering::Relaxed)
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn respond(mut s: TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
}

fn serve(
    mut s: TcpStream,
    token: &str,
    snap: &Mutex<String>,
    last: &Mutex<Option<Instant>>,
    polls: &AtomicUsize,
) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = [0u8; 2048];
    let n = s.read(&mut buf).unwrap_or(0);
    let req = String::from_utf8_lossy(&buf[..n]);
    let mut parts = req.lines().next().unwrap_or("").split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if method != "GET" {
        return respond(s, "405 Method Not Allowed", "text/plain", b"solo lectura");
    }
    let page = format!("/{token}");
    let data = format!("/{token}/data");
    if path == page {
        respond(s, "200 OK", "text/html; charset=utf-8", PAGE.as_bytes());
    } else if path == data {
        polls.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut l) = last.lock() {
            *l = Some(Instant::now());
        }
        let body = snap.lock().map(|s| s.clone()).unwrap_or_default();
        respond(
            s,
            "200 OK",
            "application/json; charset=utf-8",
            body.as_bytes(),
        );
    } else {
        respond(s, "404 Not Found", "text/plain", b"no encontrado");
    }
}

/// Un bloque para la página.
pub struct SharedBlock {
    pub cmd: String,
    pub output: String,
    pub exit: Option<i32>,
    pub cwd: String,
}

/// El JSON que lee la página (últimos 80 bloques, salidas recortadas).
pub fn snapshot_json(title: &str, blocks: &[SharedBlock], secrets: &[String]) -> String {
    let start = blocks.len().saturating_sub(80);
    let items: Vec<serde_json::Value> = blocks[start..]
        .iter()
        .map(|b| {
            let out = crate::secrets::redact(b.output.trim_end(), secrets);
            let out = if out.len() > 24_000 {
                format!("…\n{}", crate::text::tail(&out, 24_000))
            } else {
                out
            };
            serde_json::json!({
                "cmd": crate::secrets::redact(&b.cmd, secrets),
                "out": out,
                "exit": b.exit,
                // el cwd también va redactado: un secreto puede colarse en
                // una ruta (p. ej. una carpeta nombrada con un token), y
                // antes solo se redactaban `cmd`/`out`.
                "cwd": crate::secrets::redact(&b.cwd, secrets),
            })
        })
        .collect();
    serde_json::json!({ "title": title, "blocks": items }).to_string()
}

const PAGE: &str = r#"<!doctype html><html lang="es"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1"><title>yaat · sesión compartida</title>
<style>
body{margin:0;background:#16181d;color:#d8dce4;font:14px/1.45 ui-monospace,SFMono-Regular,Menlo,monospace}
header{position:sticky;top:0;background:#1d2027;padding:10px 16px;font-family:system-ui,sans-serif;display:flex;gap:10px;align-items:center;border-bottom:1px solid #2a2e37}
header b{color:#f0b450}.live{font-size:12px;color:#8a909c}.dot{width:8px;height:8px;border-radius:50%;background:#4caf7d;display:inline-block}
main{padding:12px 16px 60px;max-width:1100px}
.b{margin:0 0 14px}.cmd{background:#22262e;border-radius:6px;padding:6px 10px;white-space:pre-wrap}
.cmd:before{content:"> ";color:#4caf7d}.out{white-space:pre-wrap;padding:4px 10px;color:#c6cad3}
.meta{font-size:12px;padding:0 10px;color:#7d8390}.ok{color:#4caf7d}.err{color:#e06c6c}
</style></head><body>
<header><b>yaat</b><span id="t"></span><span class="live"><span class="dot"></span> en vivo · solo lectura</span></header>
<main id="m">cargando…</main>
<script>
const esc=s=>s.replace(/[&<>]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;'}[c]));
let last="";
async function tick(){
  try{
    const r=await fetch(location.pathname+"/data",{cache:"no-store"});
    if(!r.ok){document.getElementById("m").textContent="la sesión ya no se comparte";return}
    const txt=await r.text(); if(txt===last){setTimeout(tick,1000);return} last=txt;
    const d=JSON.parse(txt); document.getElementById("t").textContent=d.title||"";
    const atEnd=innerHeight+scrollY>=document.body.scrollHeight-40;
    document.getElementById("m").innerHTML=(d.blocks||[]).map(b=>{
      const st=b.exit===null?'<span>corriendo…</span>':(b.exit===0?'<span class="ok">exit 0</span>':'<span class="err">exit '+b.exit+'</span>');
      return '<div class="b"><div class="cmd">'+esc(b.cmd||"")+'</div>'+(b.out?'<div class="out">'+esc(b.out)+'</div>':'')+'<div class="meta">'+st+' · '+esc(b.cwd||"")+'</div></div>'}).join("");
    if(atEnd)scrollTo(0,document.body.scrollHeight);
  }catch(e){document.getElementById("m").textContent="sin conexión con la sesión…"}
  setTimeout(tick,1000);
}
tick();
</script></body></html>"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn get(port: u16, path: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn sirve_con_token_y_redacta() {
        let sh = Share::start(false).unwrap();
        assert_eq!(sh.token.len(), 32);
        let secrets = vec!["sk-SECRETO".to_string()];
        sh.update(snapshot_json(
            "repo",
            &[SharedBlock {
                cmd: "env".into(),
                output: "KEY=sk-SECRETO\n".into(),
                exit: Some(0),
                cwd: "~/x".into(),
            }],
            &secrets,
        ));
        let page = get(sh.port, &format!("/{}", sh.token));
        assert!(page.starts_with("HTTP/1.1 200") && page.contains("solo lectura"));
        let data = get(sh.port, &format!("/{}/data", sh.token));
        assert!(
            data.contains("\"cmd\":\"env\"") && !data.contains("sk-SECRETO"),
            "{data}"
        );
        assert!(sh.watched() && sh.requests() == 1);
        assert!(get(sh.port, "/").starts_with("HTTP/1.1 404"));
        assert!(get(sh.port, "/otro-token/data").starts_with("HTTP/1.1 404"));
        let port = sh.port;
        drop(sh);
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            TcpStream::connect(("127.0.0.1", port)).is_err(),
            "se apaga al dejar de compartir"
        );
    }

    #[test]
    fn snapshot_json_redacta_tambien_el_cwd() {
        let secrets = vec!["sk-SECRETO".to_string()];
        let json = snapshot_json(
            "repo",
            &[SharedBlock {
                cmd: "pwd".into(),
                output: "".into(),
                exit: Some(0),
                cwd: "/tmp/sk-SECRETO/proyecto".into(),
            }],
            &secrets,
        );
        assert!(!json.contains("sk-SECRETO"), "{json}");
    }
}
