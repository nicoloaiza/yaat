# yaat

*Yet Another Agentic Terminal* — un terminal con bloques estilo Warp, con IA
integrada (one-shot y agente multi-paso), construido en Rust.

## Requisitos

- **Rust** ≥ 1.80 — <https://rustup.rs>
- **zsh** — la integración de bloques usa hooks de zsh (`add-zsh-hook`)

### Dependencias del sistema (solo Linux)

egui/eframe necesita las librerías de ventana:

```sh
# Debian/Ubuntu
sudo apt install libxkbcommon-dev libx11-dev libwayland-dev libgbm-dev

# Fedora
sudo dnf install libxkbcommon-devel libX11-devel wayland-devel mesa-libgbm-devel
```

macOS no requiere nada extra.

## Ejecutar

```sh
cargo run
```

Cada pestaña abre un zsh real dentro de la carpeta donde hayas lanzado yaat.

## Instalar como app de macOS

```sh
scripts/make-app.sh          # compila release + empaqueta
cp -R build/Yaat.app ~/Applications/
```

El icono (Y ámbar + diamante) se regenera con `swift scripts/make-icon.swift`.

## Configuración (⌘,)

La ventana de configuración (`⌘,` / `Ctrl+,`) maneja proveedores y API keys:
aplica **al instante** (sin reiniciar). Lo no secreto se guarda en
`~/.config/yaat/env` (permisos 600); las **API keys van al Llavero de macOS**
(servicio `yaat`). En Linux las keys quedan en ese archivo 600.

Prioridad: variables de entorno > Llavero/archivo > defaults.

| Proveedor | API key | Modelos |
|---|---|---|
| **Ollama** (local, default) | — | cualquier modelo instalado (`qwen…`, `llama…`) |
| **Anthropic** (Claude) | `ANTHROPIC_API_KEY` | `claude-sonnet-5-5`, … |
| **OpenAI** | `OPENAI_API_KEY` | `gpt-…` |
| **OpenRouter** | `OPENROUTER_API_KEY` | cientos: `deepseek/…`, `google/…`, `meta-llama/…` |

Sin archivo o sin key, yaat usa Ollama en `http://127.0.0.1:11434`
(editable con `YAAT_OLLAMA_URL`).

| Variable | Para qué |
|---|---|
| `YAAT_PROVIDER` | `ollama` · `claude` · `openai` · `openrouter` |
| `YAAT_MODEL_CLAUDE`, `YAAT_MODEL_OPENAI`, `YAAT_MODEL_OPENROUTER`, `YAAT_MODEL_OLLAMA` | modelo por proveedor (`YAAT_MODEL` sigue valiendo para el activo) |
| `YAAT_PRICE_IN` / `YAAT_PRICE_OUT` | USD por millón de tokens para el coste estimado (Claude tiene default; OpenAI/OpenRouter solo si lo configuras) |
| `YAAT_PROMPT=0` | usar tu prompt (p10k, starship…) en vez del `>` de yaat |
| `YAAT_AGENT_TIMEOUT` | segundos máximos por comando del agente (default 120) |

## Uso

| Interacción | Acción |
|---|---|
| Escribir comando + `Enter` | Ejecuta directo |
| Escribir frase natural + `Enter` | IA one-shot: sugiere (y corre solo lo read-only) |
| `⌘K` / `Ctrl+K` | Modo IA (todo lo que escribas va al modelo) |
| `⌘⇧K` / `Ctrl+Shift+K` | **Harness**: agente multi-paso con herramientas |
| `⌘T` / `⌘W` / `Ctrl+T` / `Ctrl+W` | Nueva / cerrar pestaña |
| `⌘V` / `Ctrl+V` | Pegar al shell |
| Seleccionar (drag) | Copia automáticamente al soltar |
| Doble clic | Comando o respuesta completos del bloque |
| Triple clic | Línea |
| `⌘C` / `Ctrl+C` | Con selección copia; sin selección, SIGINT |
| `⌘1`…`⌘9` · `⌘⇧[` / `⌘⇧]` | Ir a la pestaña n (⌘9 = última) · anterior / siguiente |
| `⌘↑` / `⌘↓` | Saltar entre bloques (resaltado); `esc` vuelve al prompt |
| `⌘⇧.` | Plegar / desplegar todas las salidas |
| `⌥←` / `⌥→` / `⌥⌫` | Palabra anterior / siguiente / borrar palabra |
| `⌘←` / `⌘→` / `⌘⌫` | Inicio / fin de línea / borrar la línea |

En el pie de cada bloque: **▾/▸** pliega la salida, **reejecutar**, y si
falló, **◆ arreglar con IA** (propone el comando corregido; tú confirmas).
Mientras un comando corre, el bloque muestra el tiempo transcurrido. Si una
pestaña en segundo plano termina un comando, aparece un punto verde/rojo; si
la ventana no tiene el foco y el comando duró más de 10 s, el icono rebota
en el Dock. Cerrar una pestaña con algo corriendo pide confirmación. La
barra de estado muestra el proveedor y modelo activos (clic = configuración).

### El harness

`⌘⇧K` con una misión escrita: el agente llama herramientas (`run_command`,
`read_file`, `list_dir`), ve cada resultado y decide el paso siguiente.

Los comandos del agente corren en un `zsh -l -c` **aparte** (no en tu
prompt): sin TTY, con timeout, paginadores desactivados y sin tus API keys
en el entorno. Su `cd` persiste entre pasos. Aparecen en la pestaña como
bloques marcados "agente".

Los comandos de solo lectura corren solos; los que crean, borran,
sobrescriben, instalan, ejecutan código indirecto (`$(…)`, `<(…)`,
`fd -x`, `rg --pre`…) o tocan credenciales piden tu aprobación. Las rutas
con credenciales (`~/.ssh`, `.env`, `~/.config/yaat`…) no se leen, y los
tokens que aparezcan en salidas se redactan antes de ir al modelo.

La misión solo se cierra vía `finish(status, evidence)` — y la app **audita
la evidencia**: rechaza un "done" cuyo último comando falló o cuyos archivos
citados no existen en disco.

### Diagnóstico

Los fallos de IA quedan en `~/.config/yaat/log`.

## Estado del proyecto

MVP funcional: bloques (OSC 133), pestañas, IA one-shot, harness con
verificación de evidencia, proveedores Ollama/Claude/OpenAI/OpenRouter,
copiado completo, pantalla alternativa básica (vim, htop, less).

Pendiente del roadmap: editor de input propio (multilínea), paleta de
comandos, scroll por bloques (colapsar), splits, temas, y evaluar
`alacritty_terminal` como motor de emulación completo.

## Desarrollo

```sh
cargo test               # tests unitarios
cargo run --bin smoke    # PTY + zsh + bloques de punta a punta
cargo clippy --all-targets -- -D warnings
```

La CI (GitHub Actions) corre todo eso en macOS y Linux.
