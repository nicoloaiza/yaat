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
aplica **al instante** (sin reiniciar) y persiste en `~/.config/yaat/env`.

| Proveedor | API key | Modelos |
|---|---|---|
| **Ollama** (local, default) | — | cualquier modelo instalado (`qwen…`, `llama…`) |
| **Anthropic** (Claude) | `ANTHROPIC_API_KEY` | `claude-sonnet-5-5`, … |
| **OpenAI** | `OPENAI_API_KEY` | `gpt-…` |
| **OpenRouter** | `OPENROUTER_API_KEY` | cientos: `deepseek/…`, `google/…`, `meta-llama/…` |

Sin archivo o sin key, yaat usa Ollama en `http://127.0.0.1:11434`
(editable con `YAAT_OLLAMA_URL`). El coste estimado de la barra de estado
usa `YAAT_PRICE_IN` / `YAAT_PRICE_OUT` (USD por millón de tokens).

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

### El harness

`⌘⇧K` con una misión escrita: el agente llama herramientas (`run_command`
en tu shell real, `read_file`, `list_dir`), ve cada resultado y decide el
paso siguiente. Los comandos de solo lectura corren solos; los que crean,
borran, sobrescriben o instalan piden tu aprobación con botones.

La misión solo se cierra vía `finish(status, evidence)` — y la app **audita
la evidencia**: rechaza un "done" cuyo último comando falló o cuyos archivos
citados no existen en disco.

### Diagnóstico

Los fallos de IA quedan en `~/.config/yaat/log`.

## Estado del proyecto

MVP funcional: bloques (OSC 133), pestañas, IA one-shot, harness con
verificación de evidencia, proveedores Ollama/Claude, copiado completo.

Pendiente del roadmap: editor de input propio (multilínea), paleta de
comandos, scroll por bloques (colapsar), modo raw para apps full-screen
(vim), splits, temas.
