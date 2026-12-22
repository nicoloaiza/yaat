# Arquitectura de Yaat

Guía técnica para entender el código y contribuir. Yaat es un terminal para
macOS/Linux escrito en Rust con UI en egui/eframe: bloques por comando, IA
inline, chat y un agente que ejecuta misiones de varios pasos.

## Vista general

```
 UI (egui)  src/app/*  ──►  motor (lib)  src/*.rs
   │                          │
   │  eventos / canales       ├─ pty.rs · term.rs · blocks.rs   (terminal)
   │                          ├─ ai.rs · chat.rs · provider/    (IA)
   └──────────────────────────┴─ agent.rs · agent/*             (harness)
```

- `src/lib.rs` es la librería con todo el motor; `src/main.rs` solo arranca la UI.
- `src/bin/smoke.rs` es un smoke test del núcleo sin UI.
- La UI nunca debe bloquearse: el trabajo lento (modelo, git, lectura de
  archivos) corre en hilos y vuelve por un canal `std::sync::mpsc` que la UI
  consulta con `try_recv()` en cada fotograma.

## Mapa de módulos

| Área | Módulos | Qué hacen |
|---|---|---|
| Terminal | `pty.rs`, `term.rs`, `blocks.rs`, `fullscreen.rs` | PTY con zsh e integración de shell; emulador VT; segmentación del stream en bloques; emulación de apps de pantalla completa (vim, htop, tmux). |
| IA inline y chat | `ai.rs`, `chat.rs`, `app/ai_ui.rs`, `app/chat.rs` | Clasificación de riesgo de comandos, conversión de lenguaje natural a comando, chat con adjuntos. |
| Proveedores | `provider/` | Trait `LlmProvider` y los clientes (ver abajo). |
| Agente | `agent.rs`, `agent/` | Bucle de herramientas, aprobaciones, subagentes, comandos locales/remotos. |
| Seguridad | `secrets.rs`, `fsutil.rs`, `ai.rs` | Redacción de secretos, rutas sensibles, lectura con tope, `is_read_only`. |
| Biblioteca | `drive.rs`, `app/drive_ui*` | Workflows, notebooks, prompts, entornos. |
| Configuración | `config.rs`, `app/settings.rs`, `keymap.rs` | `Config` tipado, ajustes, atajos. |
| Integraciones | `mcp.rs`, `ssh.rs`, `share.rs`, `voice.rs` | MCP, bloques en SSH, compartir pestaña, dictado. |
| UI | `app/*` | Pestañas, render de bloques, paleta, editor de input, archivos, revisión de cambios. |

## Proveedores de modelo (`src/provider/`)

- `mod.rs`: tipos comunes (`ToolCall`, `ChatTurn`, `AgentMsg`), el trait
  `LlmProvider`, `from_config()` (elige el cliente según `ProviderKind`),
  `post_json()` con reintentos y backoff, y las funciones de alto nivel
  (`chat`, `nl_to_command`, `summarize_chat`, `proactive_suggestion`).
- `claude.rs`: API de Anthropic con prompt caching.
- `openai.rs`: cliente OpenAI-compatible (`OpenAiCompat`), usado por OrcaRouter,
  OpenAI, OpenRouter y el proveedor personalizado.
- `ollama.rs`: modelos locales.
- `usage.rs`: tokens, precios y costo acumulado de la sesión.

### Añadir un servicio compatible con OpenAI

Normalmente no hace falta código: en Ajustes elige **Compatible OpenAI (URL
propia)** y escribe la URL base (p. ej. `https://api.groq.com/openai/v1`), la
key (opcional para servidores locales) y el modelo. Las variables equivalentes
son `YAAT_CUSTOM_URL`, `CUSTOM_API_KEY` y `YAAT_MODEL_CUSTOM`.

### Añadir un proveedor con API propia

1. Crear `src/provider/<nombre>.rs` implementando `LlmProvider`
   (`label`, `model`, `chat`) y registrarlo con `mod` en `provider/mod.rs`.
2. Añadir la variante a `ProviderKind` en `config.rs` y completar los `match`
   (`id`, `label`, `parse`, `active_model`, `active_agent_model`) y
   `ProviderKind::ALL`.
3. Añadir sus campos de configuración (modelo, modelo del agente, key) junto
   con las variables de entorno, `KEY_NAMES` y la lista de `SCRUB_ENV` en
   `agent/shell.rs` (para que el agente nunca herede la key).
4. Construirlo en `from_config()` y añadir su sección en `app/settings.rs`.
5. Añadir pruebas (el compilador señala los `match` que falten).

## El agente (`src/agent.rs`, `src/agent/`)

El agente corre en su propio hilo y se comunica con la UI por eventos
(`AgentEvent`) y controles (`AgentControl`: aprobar, denegar, abortar).

Bucle: el modelo recibe la misión y las herramientas (`run_command`,
`read_file`, `list_dir`, `edit_file`, `write_file`, programas interactivos,
subagentes, herramientas MCP…) y responde con llamadas; la única forma de
terminar es `finish(status, evidence)`, que pasa por una validación mecánica
(`validate_finish`): evidencia con sustancia y coherente con la última acción.

### Pasos

Cada bloque de `MAX_STEPS` (50) pasos, si la misión no terminó, el agente
pregunta al usuario si continúa otro bloque en lugar de cortarse solo.

### Aprobaciones

- `run_command`: si `ai::is_read_only(cmd)` es falso, pide aprobación.
- `edit_file` / `write_file`: piden aprobación; la tarjeta ofrece **Ver cambios**
  (`open_diff_viewer`, abre el diff en el panel de reporte en vez de volcarlo
  en el terminal); "aprobar todas" deja de preguntar el resto de la misión
  (`edits_trusted`). El bloque resultante lleva solo el resumen, sin contenido.
- Programas interactivos y herramientas MCP tienen su propia aprobación.
- **Modo automático** (`agent_auto`, activo por defecto; `YAAT_AGENT_AUTO=0` lo apaga): no pregunta por
  crear, editar ni explorar; solo pide permiso cuando
  `ai::is_destructive(cmd)` detecta un comando que podría borrar archivos
  (`rm`, `find -delete`, `git clean`, `cargo clean`…). La detección es
  deliberadamente amplia: ante la duda, pregunta.

### Comandos largos

- **Tiempo máximo** (`YAAT_AGENT_TIMEOUT`, 120 s por defecto): al agotarse, el
  comando **no se mata a ciegas**; sigue corriendo y se pregunta al usuario:
  *Esperar 5 min más* / *Segundo plano* / *Matarlo* (por SSH, *Esperar 15 min más*
  en vez de segundo plano). Sin respuesta en 30 min se mata.
- **Avance en vivo**: cada ~2 s la línea «corriendo» muestra el tiempo, los bytes
  producidos y la última línea de salida (`AgentEvent::Progress`).
- **Segundo plano**: `run_background(command)` devuelve un id de inmediato;
  `check_background(id, lines?)` informa estado, tiempo, bytes y últimas líneas;
  `stop_background(id)` mata el grupo de procesos. La salida completa se copia
  a un registro temporal 0600 (tope 64 MiB) que se borra al terminar la misión,
  momento en que también se detiene lo que siga corriendo. Máx. 6 a la vez; no
  disponible por SSH.
- **Sin reintentos ciegos**: tras dos timeouts seguidos el resultado le ordena al
  modelo dejar de repetir, acotar o terminar con `finish(failed)` explicando qué
  probó y qué propone.
- El prompt del sistema pide **medir antes de recorrer** árboles grandes (con
  tope de tiempo), avisar el plan y la estimación, excluir carpetas generadas y
  filtrar por tamaño antes de calcular hashes (tamaño → 64 KB → completo).

## Seguridad

- `ai::is_read_only` usa un analizador de shell mínimo y una tabla declarativa
  de programas con su validación por argv. Si la sintaxis no se puede analizar
  con certeza (sustituciones, subshells, globs de zsh, here-docs…) devuelve
  `false` y el comando pide aprobación.
- `secrets.rs`: las keys configuradas (y los tokens MCP y variables de
  entornos) se redactan de todo lo que va al modelo; hay rutas sensibles que
  no se leen.
- `fsutil.rs`: los archivos se leen con un tope **antes** de cargarlos.
- `text.rs`: recorte seguro de UTF-8 (nunca cortar por bytes en una cadena).

## Configuración

`config.rs` mantiene un `Config` tipado en memoria. `agent_auto` y `restore_session` vienen activos por defecto (se guardan como `YAAT_AGENT_AUTO=0` / `YAAT_RESTORE=0` solo al apagarlos). Las keys se guardan en el
Llavero cuando está disponible. Cada opción tiene su variable `YAAT_*`
(modelos, proveedor, timeout del agente, modo automático…).

Modelos por rol y proveedor: normal (IA de una línea, chat), `agent_model_*` (misiones, `Config::for_agent`) y `plan_model_*` (`/plan`, `Config::for_plan`, que cae al del agente si está vacío). «Ejecutar plan» corre con el modelo del agente.

`Config::provider_issue()` indica qué falta para que un proveedor funcione
(key, modelo, URL); Ajustes lo muestra como ● listo / ○ incompleto.

## Interfaz

- Barra de estado (`app/render.rs`): cwd, exit, tamaño, consumo, proveedor/modelo
  (clic abre Ajustes) e interruptor **auto** (`BlockAction::ToggleAutoMode`).
- Pestañas (`app/tabs.rs`): ocupan todo el ancho, título centrado, color por pestaña.
- Temas (`theme.rs`): cada `Theme` trae `accent`; `cristal` usa superficies translúcidas.
- Esc cierra Ajustes en cualquier modo de entrada (`input.rs`, antes del `match` de modos).
- La sesión se guarda al salir y cada 20 s (`save_last_session`) y se restaura al arrancar.
- ⌘C llega a egui como `Event::Copy`: sin selección envía SIGINT al shell (`0x03`) o cancela
  al agente (`input.rs`).
- Al cambiar el ancho, la salida de los bloques terminados se recompone: `Screen` anota las
  líneas partidas por auto-wrap (`wrapped`) y `Screen::reflow` las une y vuelve a partir;
  `Term::reflow_finished` lo hace de a 24 bloques por cuadro desde `render_blocks`.
- Los pasos del agente se dibujan en una línea (espacios colapsados, `max_rows = 1`).
- El one-shot (`provider::nl_to_command`) ofrece `delegate_to_agent`: la tarea pasa a
  `launch_agent`. En modo automático ejecuta solo lo no destructivo (`ai::is_destructive`).
- `looks_like_command` (`input.rs`): operadores de shell (`| > < $ =`) ⇒ comando; rutas,
  guiones y comillas solo cuentan si la primera palabra es un programa (lista o `PATH`).

## Pruebas

Antes de enviar cambios:

```
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

Las pruebas viven junto al código (`#[cfg(test)]`) y en `agent/tests.rs`.
Para el parser de shell y los parsers de entrada hay pruebas de fuzz con un
generador pseudoaleatorio propio (sin dependencias nuevas).

## Convenciones

- Sin dependencias nuevas sin una buena razón.
- Recortes de texto con `text.rs`, no con `&s[..n]`.
- Los módulos grandes se dividen en un directorio (`provider/`, `agent/`,
  `app/editor/`) con `mod.rs` o el archivo padre como fachada.
