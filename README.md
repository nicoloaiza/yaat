# <img src="assets/icon.png" alt="logo de yaat" height="40" align="center"> yaat

*Yet Another Agentic Terminal* — un terminal con bloques e IA integrada
(one-shot y agente multi-paso), construido en Rust.

## Requisitos

- **Rust** ≥ 1.80 — <https://rustup.rs>
- **zsh** — la integración de bloques usa hooks de zsh (`add-zsh-hook`)

### Dependencias del sistema (solo Linux)

egui/eframe necesita las librerías de ventana, y el dictado las de ALSA:

```sh
# Debian/Ubuntu
sudo apt install libxkbcommon-dev libx11-dev libwayland-dev libgbm-dev libasound2-dev pkg-config

# Fedora
sudo dnf install libxkbcommon-devel libX11-devel wayland-devel mesa-libgbm-devel alsa-lib-devel
```

macOS no requiere nada extra.

## Ejecutar

```sh
cargo run
```

Cada pestaña abre un zsh real dentro de la carpeta donde hayas lanzado yaat.

## Instalar como app de macOS

```sh
scripts/make-app.sh          # compila release, firma y instala en ~/Applications/Yaat.app
```

El script firma con tu identidad de Developer ID / Apple Development si está en el
Llavero (con `scripts/yaat.entitlements` para el micrófono) y, si no, con firma ad-hoc.
`scripts/notarize.sh` sirve para notarizar la app. El icono (Y ámbar + diamante) se
regenera con `swift scripts/make-icon.swift`.

## Configuración (⌘,)

La ventana de configuración (`⌘,` / `Ctrl+,`) maneja proveedores y API keys:
se ve **al instante** mientras editas: **Guardar** lo conserva y **Cancelar** (o `esc`, también con un campo de texto enfocado) lo deshace. El selector de proveedor marca con ● los que están listos para usar y con ○ los que les falta algo (key, modelo o URL), y avisa cuál falta en el proveedor activo. Lo no secreto se guarda en
`~/.config/yaat/env` (permisos 600); las **API keys van al Llavero de macOS**
(servicio `yaat`). En Linux las keys quedan en ese archivo 600.

Prioridad: variables de entorno > Llavero/archivo > defaults.

| Proveedor | API key | Modelos |
|---|---|---|
| **OrcaRouter** (default) | `ORCAROUTER_API_KEY` | gratis: `deepseek/deepseek-v4.1-flash-1214-free` (DeepSeek V4.1 Flash 1214), `z-ai/glm-5.3-flash-free`, …; y de pago de muchos proveedores |
| **Ollama** (local) | — | cualquier modelo instalado (`qwen…`, `llama…`) |
| **Anthropic** (Claude) | `ANTHROPIC_API_KEY` | `claude-haiku-5-5` (por defecto), `claude-sonnet-5-5` para el agente, … |
| **OpenAI** | `OPENAI_API_KEY` | `gpt-…` |
| **OpenRouter** | `OPENROUTER_API_KEY` | cientos: `deepseek/…`, `google/…`, `meta-llama/…`; los que acaban en `:free` son gratis |
| **Compatible OpenAI (URL propia)** | `CUSTOM_API_KEY` (opcional) | cualquier servidor con API de OpenAI: LM Studio, vLLM, llama.cpp, LiteLLM, Together, Groq… Pones la URL base (`https://host/v1`) y el modelo |

De fábrica yaat usa **OrcaRouter** con **DeepSeek V4.1 Flash 1214**
(`deepseek/deepseek-v4.1-flash-1214-free`), que cuesta **$0** en su nivel
gratuito. Solo necesitas una API key gratuita de
<https://www.orcarouter.ai> (`sk-orca-…`) en **Configuración →
OrcaRouter**, en el Llavero o en `ORCAROUTER_API_KEY`. El nivel gratuito
limita a 10 peticiones/minuto y 50/día (los límites actuales se publican
en `https://api.orcarouter.ai/api/free-package/public`); para misiones
largas del agente quizá prefieras otro proveedor. Los modelos con id
acabado en `-free` (OrcaRouter) o `:free` (OpenRouter) se contabilizan
como coste $0 en la barra de estado.

> **OpenCode:** su modelo «DeepSeek V4.1 Flash 1214 Free»
> (`deepseek-v4.1-flash-free`) solo funciona desde dentro de OpenCode: su
> gateway rechaza a otros clientes aunque tengan API key. Por eso yaat usa
> el endpoint gratuito equivalente de OrcaRouter, que es OpenAI-compatible
> y funciona desde cualquier cliente. yaat reenvía `reasoning_content` en
> las conversaciones con herramientas, como exige DeepSeek en modo
> pensamiento.

Si tu config guardada ya tiene un `YAAT_PROVIDER` explícito, se respeta;
para volver al de fábrica pon `YAAT_PROVIDER=orcarouter` o quita esa
línea. Sin key de OrcaRouter, yaat te la pide al usar la IA; si prefieres
no usar ningún servicio en la nube, cambia a **Ollama** en
Configuración (`YAAT_OLLAMA_URL`, por defecto `http://127.0.0.1:11434`).

Con Claude, yaat usa **Haiku 5.5** para la IA inline y el chat, que es
rápido y unas 20 veces más barato, y **Sonnet 5.5** para las misiones del
agente y `/plan`, que necesitan más razonamiento. Los dos se cambian en
Configuración → Anthropic. Una config guardada con el Sonnet de antes pasa
sola a esta combinación; si eliges otro modelo, no se toca.

| Variable | Para qué |
|---|---|
| `YAAT_PROVIDER` | `orcarouter` · `ollama` · `claude` · `openai` · `openrouter` · `custom` |
| `YAAT_MODEL_CLAUDE`, `YAAT_MODEL_OPENAI`, `YAAT_MODEL_OPENROUTER`, `YAAT_MODEL_ORCAROUTER`, `YAAT_MODEL_OLLAMA`, `YAAT_MODEL_CUSTOM` | modelo por proveedor (`YAAT_MODEL` sigue valiendo para el activo); por defecto en OrcaRouter, `deepseek/deepseek-v4.1-flash-1214-free` |
| `YAAT_AGENT_MODEL_CLAUDE`, `YAAT_AGENT_MODEL_OPENAI`, `YAAT_AGENT_MODEL_OPENROUTER`, `YAAT_AGENT_MODEL_ORCAROUTER`, `YAAT_AGENT_MODEL_OLLAMA`, `YAAT_AGENT_MODEL_CUSTOM` | modelo de las misiones del agente y `/plan` (vacío = el mismo modelo); con Claude, Sonnet por defecto |
| `YAAT_PLAN_MODEL_CLAUDE`, `YAAT_PLAN_MODEL_OPENAI`, `YAAT_PLAN_MODEL_OPENROUTER`, `YAAT_PLAN_MODEL_ORCAROUTER`, `YAAT_PLAN_MODEL_OLLAMA`, `YAAT_PLAN_MODEL_CUSTOM` | modelo de **planificación** (`/plan`) por proveedor; vacío = el del agente. Sirve para planear con un modelo de razonamiento y ejecutar con uno de código (p. ej. con Ollama: planear con un modelo razonador y ejecutar con `qwen3-coder:30b`) |
| `YAAT_OLLAMA_URL` | URL base de Ollama (por defecto `http://127.0.0.1:11434`) |
| `YAAT_CUSTOM_URL` | URL base del proveedor «Compatible OpenAI»: se le añade `/chat/completions` si no lo trae |
| `YAAT_AGENT_AUTO=0` | apagar el **modo automático** del agente (viene activo; ver «El harness») |
| `YAAT_PRICE_IN` / `YAAT_PRICE_OUT` | USD por millón de tokens para el coste estimado. yaat ya conoce los precios de Haiku 5.5 (con su tramo de más de 100.000 tokens), Sonnet 5.5, Opus 5.5 y Haiku 4.5, y trata como $0 los modelos `-free`/`:free`; para otros modelos y para OpenAI/OpenRouter de pago, configúralo (si no, la barra dice «sin precio») |
| `YAAT_PROMPT=0` | usar tu prompt (p10k, starship…) en vez del `>` de yaat |
| `YAAT_AGENT_TIMEOUT` | segundos antes de preguntarte qué hacer con un comando del agente que no termina (default 120): esperar 5 min más, pasarlo a segundo plano o matarlo |
| `YAAT_SUBAGENT_CONCURRENCY` | subagentes de solo lectura que analizan archivos a la vez (1–8, default 2; con Ollama local 1–2) |
| `YAAT_PROACTIVE=1` | sugerencias proactivas de IA tras cada comando (gasta una petición; también en Configuración → Terminal y agente) |
| `YAAT_CLAUDE_CODE_CMD` / `YAAT_CODEX_CMD` | prefijo de comando para orquestar Claude Code (`claude -p`) o Codex (`codex exec`); se le añade el prompt |
| `YAAT_THEME` | `yaat` · `claro` · `dracula` · `nord` · `solarized` · `cristal` (superficies translúcidas; con `YAAT_OPACITY` < 1 deja ver lo de atrás) |
| `YAAT_FONT` / `YAAT_FONT_SIZE` | fuente monoespaciada (`hack`, `sfmono`, `menlo`, `monaco`, `dejavu` o la ruta a un .ttf/.otf) y su tamaño |
| `YAAT_OPACITY` | opacidad de la ventana, 0.5–1 (la transparencia se activa al reiniciar) |
| `YAAT_COMPACT=1` · `YAAT_INPUT_BOTTOM=1` | bloques más juntos · prompt fijo abajo |
| `YAAT_COPY_ON_SELECT=0` · `YAAT_AUTOCLOSE=0` | no copiar al seleccionar · no cerrar comillas y paréntesis |
| `YAAT_KEYS` | atajos cambiados (ver «Atajos configurables») |
| `YAAT_TEAM_DIR` | carpeta compartida con el equipo (biblioteca) |
| `YAAT_GLOBAL_HOTKEY` | atajo global del sistema que trae u oculta yaat, p. ej. `ctrl+alt+space` |
| `YAAT_RESTORE=0` · `YAAT_LAYOUT` | no volver a la última sesión (viene activo) · distribución que se abre al arrancar |
| `YAAT_VOICE_ENGINE` · `YAAT_VOICE_MODEL` · `YAAT_WHISPER_MODEL` · `YAAT_VOICE_LANG` · `YAAT_VOICE_SPEAK=1` | voz: `openai` o `whisper-cpp`, modelo de OpenAI, modelo ggml, idioma (`auto`) y leer en voz alta |

Todo lo de apariencia y edición también está en la configuración (sección
**Apariencia** y **Edición**) y en la paleta de comandos, y aplica al instante.

## Uso

| Interacción | Acción |
|---|---|
| Escribir comando + `Enter` | Ejecuta directo |
| Escribir frase natural + `Enter` | IA one-shot: sugiere un comando (corre solo lo read-only; en **modo automático**, también todo lo no destructivo). Si la tarea es pesada o de varios pasos (duplicados, archivos grandes, tablas), la **delega al agente**. Una frase de 3+ palabras que no empieza con un programa cuenta como lenguaje natural aunque lleve rutas, guiones o comillas |
| `⌘K` / `Ctrl+K` | Modo IA (todo lo que escribas va al modelo) |
| `⌘⇧K` / `Ctrl+Shift+K` | **Harness**: agente multi-paso con herramientas |
| `⌘T` / `⌘W` / `Ctrl+T` / `Ctrl+W` | Nueva pestaña / cerrar panel o pestaña |
| `⌘N` / `Ctrl+N` | **Nueva ventana** en la carpeta del panel activo |
| Clic derecho en una pestaña | **Color** de la pestaña |
| `⌘P` / `Ctrl+Shift+P` | **Paleta de comandos**: todas las acciones, temas y opciones, buscables por nombre |
| `⌘,` / `Ctrl+,` | **Configuración**: proveedores, API keys, atajos, apariencia, voz, MCP, hiperparámetros del agente |
| `⌘F` / `Ctrl+Shift+F` | **Buscar en la salida** de todos los bloques (`Enter`/`⇧Enter` siguiente/anterior, `esc` cierra). Con el editor de código enfocado, busca **dentro del archivo** |
| `⌘D` / `⌘⇧D` (Linux `Ctrl+Shift+D` / `Ctrl+Shift+E`) | **Dividir** a la derecha / hacia abajo (hasta 4 paneles por pestaña) |
| `⌘]` / `⌘[` | Panel siguiente / anterior (o clic en el panel) |
| `⌘B` (Linux `Ctrl+Shift+B`) · `⌘⇧↑` / `⌘⇧↓` | **Marcar** el bloque · saltar entre marcadores |
| Iconos de cada bloque | Copiar comando · copiar salida · marcar · al chat · compartir (Markdown) · reejecutar; al copiar se ven un momento como ✓ |
| `⌘J` · `⌘⇧L` · `⌘⇧O` · `⌘⇧A` · `⌘⇧G` · `⌘⇧M` | Chat · biblioteca · archivos y editor · agentes en segundo plano · revisión de cambios · dictar (Linux: `Ctrl+Shift+` la misma tecla) |
| `⌘V` / `Ctrl+V` | Pegar al shell |
| Seleccionar (drag) | Copia automáticamente al soltar (desactivable) |
| Doble clic | Comando o respuesta completos del bloque |
| Triple clic | Línea |
| `⌘C` / `Ctrl+C` | Con selección copia; sin selección, SIGINT (en macOS también interrumpe; con el agente trabajando, lo cancela) |
| `⌘1`…`⌘9` · `⌘⇧[` / `⌘⇧]` | Ir a la pestaña n (⌘9 = última) · anterior / siguiente |
| `⌘↑` / `⌘↓` | Saltar entre bloques (resaltado); `esc` vuelve al prompt |
| `⌘⇧.` | Plegar / desplegar todas las salidas |
| `⌥←` / `⌥→` / `⌥⌫` | Palabra anterior / siguiente / borrar palabra |
| `⌘←` / `⌘→` / `⌘⌫` | Inicio / fin de línea / borrar la línea |

### Atajos configurables

Todos los atajos de la tabla anterior (menos `⌘1`…`⌘9`) se cambian en
**Configuración → Atajos**: «cambiar» y pulsas la combinación nueva; si otra
acción la usaba, se le quita y se avisa. Se guardan en `YAAT_KEYS`, solo lo
que difiere de fábrica:

```sh
YAAT_KEYS="find=cmd+g; palette=cmd+shift+p,cmd+p; bookmark=none"
```

`cmd` es ⌘ en macOS y Ctrl en Linux; se combinan `shift` y `alt`, y teclas
como `up`, `down`, `[`, `]`, `,`, `.`. La paleta y la barra de estado
muestran los atajos que tengas.

### Distribuciones guardadas

Paleta → **Guardar la distribución actual…** guarda las pestañas, sus paneles
(dirección y carpeta de cada uno) y cuál estaba activa con un nombre; luego
**Abrir distribución: nombre** las vuelve a abrir. Viven en
`~/.config/yaat/layouts.json`, que puedes editar a mano: un `"cmd"` en un
panel se ejecuta al abrirlo.

```json
{ "trabajo": { "active": 0, "tabs": [ { "dir": "right", "focus": 0, "panes": [
  { "cwd": "~/Local/Personal/yaat" },
  { "cwd": "~/Local/Personal/yaat", "cmd": "cargo watch -x test" } ] } ] } }
```

En **Configuración → Pestañas al abrir** eliges volver a las pestañas de la
última vez (activo por defecto; `YAAT_RESTORE=0` lo apaga) o abrir una distribución al arrancar
(`YAAT_LAYOUT=trabajo`). La sesión se guarda al cerrar y también cada 20 s, así que sobrevive a un cierre forzado. Los paneles y pestañas nuevos arrancan en la carpeta
del panel desde el que los abres.

### Editor de input

En el prompt escribes en un editor propio de yaat (no en ZLE): clic para
ubicar el cursor, selección con el mouse, `⌥←/→` por palabras, `⌘←/→`
inicio/fin, deshacer, y varias líneas con `⇧⏎`. `⏎` manda el comando al
shell de una vez.

| Tecla | Acción |
|---|---|
| `↑` / `↓` (en la primera/última línea) | Historial (`~/.zsh_history` + lo ejecutado aquí), filtrado por lo escrito |
| `→` (o `⌃E`) al final | Acepta la sugerencia en gris (el comando más reciente que empieza igual) |
| `Tab` | Menú de completado propio: comandos (ejecutables, alias, funciones), subcomandos de git y rutas. `Tab`/`↓` siguiente, `⇧Tab`/`↑` anterior, `⏎` o `→` elegir, `esc` cerrar. Si no hay opciones propias, completa zsh |
| `⌃R` | Busca en el historial: cada comando con ✓/✗, carpeta y hace cuánto. `Tab` alterna "solo esta carpeta", `⏎` lo deja en el editor |
| `⌃C` / `⌃U` / `⌃K` / `⌃W` / `⌃A` / `⌃E` | Borrar todo · hasta el inicio · hasta el final · palabra · ir al inicio / final |
| `⌃D` | Con el editor vacío, fin de entrada (cierra el shell) |
| `⌃L` | Limpiar la pestaña |
| `(` `[` `{` `"` `'` `` ` `` | Se cierran solos; escribir el cierre lo salta y `⌫` borra el par (desactivable) |

### SSH y programas de pantalla completa

`ssh servidor` (interactivo) instala la integración de yaat en la sesión
remota, para zsh y bash, sin dejar nada permanente: los archivos van a
`$TMPDIR/yaat-<uid>/` del servidor y se cargan además de tu configuración
remota. Así también hay bloques, exit codes y carpeta (`servidor:/ruta`) en
el servidor, y `Tab` usa el completado remoto. Con un comando remoto
(`ssh host ls`), `-N`, `-T`, `-W`, `scp`, `rsync` o `git`, ssh se usa tal cual.
Se desactiva en Configuración → Terminal y agente.

vim, htop, less, man, tmux y demás apps de pantalla completa corren sobre un
emulador xterm completo (crate `vt100`): regiones de scroll, colores, anchos,
respuestas al programa (posición del cursor), portapapeles OSC 52 y ratón
(rueda y clics). Al salir se vuelve a los bloques.

El historial enriquecido (comando, exit code, carpeta, fecha y duración) se
guarda en `~/.config/yaat/history.jsonl` (permisos 600) y se combina con tu
`~/.zsh_history`.

Mientras corre un comando, o dentro de vim/htop/less, las teclas van crudas
al programa como en cualquier terminal. Si tu shell no marca el inicio del
input (OSC 133 B), yaat vuelve a teclear directo en ZLE.

En el pie de cada bloque: **▾/▸** pliega la salida, **reejecutar**, y si
falló, **◆ arreglar con IA** (propone el comando corregido; tú confirmas).
Mientras un comando corre, el bloque muestra el tiempo transcurrido. Si una
pestaña en segundo plano termina un comando, aparece un punto verde/rojo; si
la ventana no tiene el foco y el comando duró más de 10 s, el icono rebota
en el Dock. Cerrar una pestaña con algo corriendo pide confirmación. La
barra de estado muestra el proveedor y modelo activos (clic = configuración) y el interruptor **auto** del modo automático del agente (clic = activar/desactivar; vale desde la siguiente misión).

### El harness

`⌘⇧K` con una misión escrita: el agente llama herramientas (`run_command`,
`read_file`, `read_files`, `list_dir`, `edit_file`, `write_file`,
`start_interactive`/`send_keys`/`close_interactive`, `delegate_analysis`), ve cada resultado y
decide el paso siguiente. El bucle acepta **varias `tool_calls` en un mismo turno** (se ejecutan
en orden y todas vuelven al modelo). Además de `read_file`, `read_files(paths)` lee varios
archivos en una sola llamada (hasta 16, ~60 KB en total) y el prompt pide agrupar lecturas o
devolver varias `read_file` en el mismo turno, en vez de gastar un turno por archivo.

**Comandos largos.** Al agotarse `YAAT_AGENT_TIMEOUT` el comando no se mata a ciegas: yaat
pregunta si esperar 5 min más, pasarlo a **segundo plano** o matarlo. El agente dispone de
`run_background`, `check_background` y `stop_background`, la línea «corriendo» muestra tiempo,
bytes y última línea de salida, y tras dos timeouts seguidos deja de reintentar y explica qué
probó. El prompt le pide medir antes de recorrer árboles grandes, excluir carpetas generadas y
filtrar por tamaño antes de calcular hashes. Los pasos del registro se muestran en una sola
línea (cortados con «…») aunque el comando sea de varias líneas.

Si escribes una frase en lenguaje natural y pulsas `Enter`, yaat entra en el flujo **one-shot**
(una sola llamada a `propose_command`). Si luego pulsas `⌘⇧K` con esa consulta pendiente, la
promociona a misión del agente; si no hay texto, avisa con un toast.

Los comandos del agente corren en un `zsh -l -c` **aparte** (no en tu
prompt): sin TTY, con timeout, paginadores desactivados y sin tus API keys
en el entorno. Su `cd` persiste entre pasos. Aparecen en la pestaña como
bloques marcados "agente".

**Modo automático** (activo por defecto, interruptor **auto** en la barra de estado o casilla en Configuración): el agente crea, edita y explora sin pedir nada y solo pregunta antes de comandos que pueden borrar (`rm`, `rmdir`, `trash`, `git clean`, `git reset --hard`, `find -delete`…). La detección es deliberadamente amplia. Apagado, rige el modo manual de abajo. Las herramientas MCP siguen pidiendo aprobación en ambos modos.

**Límite de pasos.** Cada 50 pasos sin terminar, el agente te pregunta si continúa otros 50 en vez de cortarse solo.

En modo manual, los comandos de solo lectura corren solos; los que crean, borran,
sobrescriben, instalan, ejecutan código indirecto (`$(…)`, `<(…)`,
`fd -x`, `rg --pre`…) o tocan credenciales piden tu aprobación. Las rutas
con credenciales (`~/.ssh`, `.env`, `~/.config/yaat`…) no se leen, y los
tokens que aparezcan en salidas se redactan antes de ir al modelo.

La misión solo se cierra vía `finish(status, evidence)` — y la app **audita
la evidencia**: rechaza un "done" cuyo último comando falló o cuyos archivos
citados no existen en disco.

**Programas interactivos.** Para REPLs (`python3`, `node`), depuradores
(`lldb`, `gdb`, `pdb`) o apps de pantalla completa (`top`, `htop`, `less`,
`vim`) el agente usa `start_interactive` / `send_keys` / `close_interactive`:
cada programa corre en su propio PTY de 100×30 (no en tu pestaña) y el
agente lee la pantalla tal como la verías tú. La ves en vivo encima del log.
Abrir un programa que no sea de solo lectura pide aprobación, y en un REPL
cada línea que se confirma con Enter también; **«Aprobar todo en este
programa»** deja de preguntar por esa sesión. Los visores (`top`, `less`,
`man`…) no piden nada. Todo se cierra al terminar la misión.

**Agentes externos (Claude Code / Codex).** Con `delegate_coding_agent(agent, prompt, cwd?,
timeout_secs?)` el agente delega una tarea de programación a `claude -p` (Claude Code) o
`codex exec` (Codex) si están instalados. Pide aprobación antes de lanzarlo (puede modificar
archivos), bloquea hasta que termina (timeout por defecto 300 s) y devuelve la salida al modelo;
el resultado aparece como bloque del agente. Los prefijos de comando se cambian en Configuración →
Terminal y agente o con `YAAT_CLAUDE_CODE_CMD` / `YAAT_CODEX_CMD`. También puedes lanzarlo desde
el prompt con `/claude <tarea>` o `/codex <tarea>`.

**Subagentes de análisis (`delegate_analysis`).** Para revisar varios archivos o un proyecto
entero el agente principal puede llamar a `delegate_analysis(paths, question)`: lanza
subagentes de **solo lectura** en paralelo (cada uno con su propio contexto y solo
`read_file`, `read_files`, `list_dir` y `run_command` si el comando es de solo lectura; sin
editar, instalar, sudo ni lanzar más subagentes), hasta 12 rutas por llamada y 6 pasos por
subagente. También se puede usar en `/plan` (solo lectura). Cada uno
devuelve un análisis individual en Markdown que se guarda en `$TMPDIR/yaat-reportes/subagente-….md`
(se abre desde los botones «subagentes» del log o desde Agentes) y se agrega en la respuesta al
agente principal y en la sección «Subagentes» del reporte final. La concurrencia se ajusta en
Configuración → Terminal y agente o con `YAAT_SUBAGENT_CONCURRENCY` (1–8, por defecto 2; con
Ollama local conviene 1–2). En misiones por SSH no está disponible.

**Sugerencias proactivas.** Si activas `YAAT_PROACTIVE=1` o Configuración → Terminal y agente →
«sugerencias proactivas de IA tras cada comando», al terminar un comando yaat pide en segundo
plano al modelo activo un único próximo comando útil (con el cwd y los últimos 4 bloques, salida
recortada). Aparece como texto fantasma en el prompt vacío; se acepta con `→` o `⌃E` y se
descarta al escribir o ejecutar otro comando. Gasta una petición por comando.

**Reporte en Markdown.** Al terminar la misión (o un agente en segundo plano), yaat guarda el
resultado, los pasos y los análisis de subagentes en un `.md` temporal
(`$TMPDIR/yaat-reportes/reporte-….md`) y lo muestra en un panel lateral con el renderizador
Markdown, en vez de volcarlo en el log del terminal. El panel permite copiar el Markdown, abrir
el `.md` en el editor o cerrarlo con `Esc` (el primer `Esc` cierra el panel; el siguiente oculta
el reporte del agente); el botón «ver reporte» lo reabre. Los análisis individuales de cada
subagente quedan en `$TMPDIR/yaat-reportes/subagente-….md` y se abren desde los botones
«subagentes» del log o del panel de Agentes.

**Edición de archivos con diff.** Para cambiar código el agente usa
`edit_file` (reemplazo exacto de un fragmento) o `write_file` (archivo
completo). En modo manual la aprobación trae el botón **Ver cambios**, que abre el diff en el visor lateral (no se vuelca en el terminal). «Aprobar todas
las ediciones» deja de preguntar en esa misión. Cada edición queda como
un bloque de una línea (`editó archivo (+a −d)`), sin el contenido.

### MCP

Configuración → **MCP** conecta servidores MCP al agente:

- **Catálogo con un clic**: GitHub y Linear (servidores remotos oficiales,
  pegas tu token), Archivos, Git, Web (fetch), Memoria y Navegador
  (Playwright). Los locales necesitan `npx` (Node) o `uvx` (uv).
- **Otro servidor**: un comando (`npx -y paquete`) o una URL (`https://…/mcp`).
- **probar** conecta y cuenta sus herramientas; **confiar** hace que sus
  llamadas no pidan aprobación.

Las herramientas marcadas de solo lectura corren solas; las demás piden
aprobación («Aprobar todo de este servidor» vale para la misión). En `/plan`
solo entran las de solo lectura. La lista vive en `~/.config/yaat/mcp.json`
(formato `mcpServers`, como Claude Desktop o Cursor) y los tokens en el
Llavero (macOS) o en `~/.config/yaat/mcp-tokens` con permisos 600 (Linux).

### Revisión de cambios

`⌘⇧G` abre el `git diff` del repo de la pestaña: lo que está en el índice,
lo modificado y los archivos nuevos, por hunk.

- **añadir / sacar** un archivo o un solo hunk del índice;
- **descartar** un archivo o un hunk (pide un segundo clic: no se deshace);
- **comentar** un hunk y mandar todo **al agente** con tus comentarios (y
  una instrucción opcional), o **al chat** como contexto.

El panel se actualiza solo cuando termina un comando o el agente edita algo. El campo
**«buscar en ruta, diff o comentarios…»** filtra archivos, hunks (también por su comentario) y
muestra cuántos archivos/hunks coinciden.

### Voz

`⌘⇧M` (Linux `Ctrl+Shift+M`), o **dictar** en el chat: habla y vuelve a
pulsarlo para terminar (`esc` cancela). El texto queda en tu prompt (o en el
chat) para revisarlo antes de enviarlo.

- **OpenAI** (por defecto, `gpt-transcribe` con tu `OPENAI_API_KEY`), o
- **whisper.cpp** local, sin red: `brew install whisper-cpp` y la ruta a un
  modelo `ggml-*.bin` en Configuración → Voz.

Con «leer en voz alta» activado, las respuestas del chat y el resultado del
agente se leen con `say` (macOS) o `spd-say`/`espeak-ng` (Linux). La app
empaquetada declara el uso del micrófono y el permiso `audio-input` al
firmarse; la primera vez macOS te pregunta.

### /plan, /agente y /chat

En el prompt de yaat:

| Escribes | Pasa |
|---|---|
| `/plan agrega tests al parser` | El agente (con el **modelo de planificación** si lo configuraste; si no, el del agente) investiga **sin cambiar nada** (con `read_file`, `read_files`, `list_dir`, `delegate_analysis` y `run_command` solo si es de solo lectura; lo que modificaría algo se rechaza solo) y propone un plan: título, resumen y pasos. **Ejecutar plan** lo lanza (con aprobaciones como siempre) y los pasos se van marcando; **Ajustar** vuelve a planificar con tus cambios; **guardar .md** lo deja en `~/.config/yaat/plans/`. |
| `/agente …` | Igual que `⌘⇧K`: una misión. |
| `/claude …` · `/codex …` | Lanza una misión que delega la tarea en Claude Code o Codex con `delegate_coding_agent` (con aprobación). |
| `/chat …` | Abre el chat con esa pregunta. |
| `/abrir ruta` | Abre el archivo en el editor de código. |
| `/fondo …` | Lanza la misión como agente en segundo plano, en esta carpeta. |

### Reglas del agente

Lo que el agente, `/plan` y el chat deben seguir siempre («usa pnpm», «no
hagas commits», «responde en español»):

- **globales**: Configuración → Reglas del agente (`~/.config/yaat/rules.md`);
- **del proyecto**: `AGENTS.md` o `.yaat/rules.md` en la carpeta actual o en
  sus padres, hasta la raíz del repo git.

El log del agente dice qué reglas cargó. Ninguna regla salta la aprobación de
comandos.

### Chat

`⌘J` (Linux `Ctrl+Shift+J`) abre el chat a la derecha. Cada conversación
tiene título (sale de la primera pregunta; se puede renombrar), se guarda en
`~/.config/yaat/chats/` y se elige en la lista de arriba. Para darle
contexto:

- botón **al chat** en cualquier bloque (o **+ último bloque**): comando y
  salida;
- **+ archivo** (ruta absoluta, con `~` o relativa a la carpeta actual), o
  suelta archivos sobre la ventana.

Los adjuntos se redactan (tus API keys y tokens no salen) y las rutas con
credenciales no se adjuntan. Los comandos de la respuesta traen **insertar**
(a tu prompt, para revisarlos) y **ejecutar**. `Enter` envía y `Mayús+Enter`
hace salto de línea.

**Compactar conversaciones largas.** Cuando una conversación supera 24 mensajes activos, antes
de enviar se resume automáticamente lo antiguo (dejando literales los 12 últimos) y el resumen
se guarda en el JSON de la conversación y se manda al modelo como contexto. El botón
**«compactar»** lo hace a mano en cualquier momento y el contador «N resumidos» indica cuántos
mensajes están cubiertos por el resumen. Los mensajes originales siguen visibles en el historial
local.

### Biblioteca: workflows, notebooks, prompts y entornos

`⌘⇧L` (Linux `Ctrl+Shift+L`) abre la biblioteca. Todo es un archivo de texto
en `~/.config/yaat/drive/` (personal) o en la carpeta del equipo:

- **Workflows**: comandos guardados con `{{parámetros}}`
  (`kubectl logs {{pod}} -n {{ns}}`). «usar» pide los valores (con su valor
  por defecto), muestra el comando final y lo **ejecuta** o lo **inserta** en
  tu prompt; los valores van entre comillas de shell. Desde la paleta:
  «Guardar el último comando como workflow» y «Workflow: …».
- **Notebooks**: Markdown con bloques `` ```sh `` que se ejecutan en la pestaña
  activa, uno por uno o **todos** (se detiene en el primer error y marca el
  exit de cada bloque). «Guardar esta pestaña como notebook» convierte una
  sesión en un runbook.
- **Prompts**: instrucciones que repites, con `{{parámetros}}`, para el chat
  o como misión del agente.
- **Entornos**: conjuntos de variables (staging, prod…) que aplicas a una
  pestaña con un clic. Los valores **secretos** van a tu Llavero (o a un
  archivo 600 en Linux) y nunca al archivo del entorno; se aplican con un
  archivo temporal que se borra al instante, así que no quedan en pantalla
  ni en el historial.

### Equipo

- **Carpeta del equipo** (Biblioteca → Equipo): un repo git, Dropbox o
  iCloud Drive. Lo que guardes «en equipo» va ahí y lo ve todo el que la
  comparta; si es un repo git, **Sincronizar** hace commit, `pull --rebase` y
  `push`. Los secretos de los entornos no se comparten: cada quien pone los
  suyos.
- **Compartir la pestaña en vivo**: un enlace con token que muestra tus
  comandos y su salida mientras trabajas, en **solo lectura**, a quien esté
  en tu red local (o solo en esta máquina). La salida va redactada (API keys
  y secretos de tus entornos). Deja de funcionar al dejar de compartir, al
  cerrar la pestaña o al salir de yaat. No hay servidor en la nube: para
  alguien fuera de tu red, usa una VPN como Tailscale.

### Archivos y editor de código

`⌘⇧O` (Linux `Ctrl+Shift+O`) abre el árbol de archivos del repo (o de la
carpeta del panel activo) y, al abrir un archivo, un editor a la derecha:

- Resaltado de sintaxis para Rust, C/C++, JS/TS, Python, shell, Go, Swift,
  JSON, TOML, YAML y Markdown, con los colores del tema.
- Pestañas por archivo (`*` = sin guardar), `⌘S` guarda, Enter mantiene la
  sangría y Tab usa 4 espacios (o tabulador si el archivo ya los usa).
- Markdown con **vista previa** (títulos, listas, tareas, citas, tablas y
  bloques de código). Las celdas de texto de los notebooks usan la misma.
- Buscar por nombre (difuso) en el árbol; **dentro del archivo**, `⌘F` (con el editor
  enfocado) lleva el foco al campo «buscar en archivo…»: muestra el contador de coincidencias y
  los botones anterior/siguiente seleccionan cada una sin distinguir mayúsculas. «cd aquí» lleva
  la terminal a la carpeta del archivo y «al chat» lo adjunta.
- Si el archivo cambia en disco (p. ej. lo editó el agente) se recarga solo;
  si además tenías cambios sin guardar, te avisa en vez de pisarlos.
- `/abrir ruta` lo abre desde el input. No abre binarios, archivos de más de
  2 MB ni rutas con credenciales.

### Agentes en segundo plano

`⌘⇧A` (Linux `Ctrl+Shift+A`) abre el panel de agentes: misiones que siguen
trabajando sin ocupar una pestaña, en esta máquina o **en otra por SSH**.
`/fondo misión` lanza una aquí, en la carpeta del panel activo.

- En «dónde» eliges esta máquina, un host de tu `~/.ssh/config` o escribes
  `usuario@host`. En remoto, comandos, lecturas, ediciones (con diff) y
  programas interactivos corren allá; la conexión se reusa entre pasos.
- yaat no pide contraseñas: usa tu llave (ssh-agent o `IdentityFile`). Si no
  conecta, el agente lo dice y para.
- Las aprobaciones son las mismas que en una pestaña (Aprobar / Aprobar todo
  / Rechazar). La barra de estado dice cuántos esperan o trabajan y, si la
  ventana no está al frente, llega una notificación del sistema.
- «a una pestaña» abre lo que hizo como bloques; hasta 6 a la vez.
- Al terminar, el reporte se abre en el panel Markdown (y queda «ver reporte» en su ficha).
  `delegate_analysis` no está disponible en misiones por SSH.
- En remoto no se conectan tus servidores MCP (corren en esta máquina).
- Mueren al cerrar yaat: es «segundo plano» dentro de la app, no un servicio
  en la nube.

### Ventanas, atajo global y colores de pestaña

- `⌘N` abre otra ventana que empieza en la carpeta del panel activo. Cada
  ventana es su propio proceso (en el `.app`, con `open -n`); solo la primera
  restaura y guarda la última sesión, así las ventanas extra no la pisan.
- **Atajo global** (Configuración → Atajos → Atajo global, o
  `YAAT_GLOBAL_HOTKEY`): funciona aunque yaat no esté al frente. Lo trae y le
  da el foco o, si ya estaba al frente, lo minimiza. Usa `cmd`, `ctrl`, `alt`
  (option) y `shift` con una letra, un número, `space` o `` ` ``, p. ej.
  `ctrl+alt+space`. Lo registra la primera ventana; si otra app ya usa esa
  combinación, yaat lo avisa.
- **Colores de pestaña**: clic derecho en la pestaña y uno de 7 colores (o
  «Sin color»). Se guardan en las distribuciones (`"color": "blue"`) y en la
  última sesión.

### Diagnóstico

Los fallos de IA quedan en `~/.config/yaat/log`.

## Estado del proyecto

Hecho: modo automático del agente con interruptor en la barra de estado, proveedor «Compatible OpenAI» (URL propia), pestañas a todo el ancho, tema Cristal y restauración de la última sesión por defecto; bloques (OSC 133) con plegado, marcadores e iconos de acción; editor
de input propio con autosugerencias y completado; historial enriquecido;
paleta de comandos; buscar en la salida; pestañas, splits, varias ventanas,
colores de pestaña, atajo global y distribuciones guardadas; temas y
apariencia; bloques en SSH y emulación completa (vim, htop, tmux); IA de un
paso, agente con aprobaciones, programas interactivos, `/plan`, reglas, MCP,
revisión de diffs, chat con contexto y voz; workflows, notebooks, prompts,
entornos y carpeta de equipo; editor de código con árbol y Markdown; agentes
en segundo plano locales o por SSH; lectura por lotes (`read_files`), subagentes
de solo lectura para análisis (`delegate_analysis`), orquestación de Claude Code
y Codex, sugerencias proactivas, compactación de conversaciones largas, búsqueda
en revisión y editor, y reportes en Markdown en panel lateral.

Rendimiento con salidas masivas: virtualización también **dentro** de cada bloque (solo se
maquetan las líneas visibles), recorte de líneas antiguas en bloques (no una a una), lectura y
parseo del PTY por presupuesto por frame (256 KB / 6 ms) con canal acotado para hacer
backpressure, y contexto de sugerencias proactivas leyendo solo la cola. El parser ANSI sigue
en el hilo de UI, pero ya no bloquea frames enteros con salidas gigantes.

Pendiente:
- agentes que sigan vivos al cerrar la app (hoy mueren con yaat; no hay daemon);
- compartir sesiones por internet sin VPN (la compartición actual es solo en la red local);
- probar el dictado con micrófono real (el código `cpal`/OpenAI/`whisper.cpp` está, faltan pruebas en hardware);
- soporte de Windows (hoy macOS y Linux con `zsh`);
- sacar el parser ANSI del hilo de UI para salidas extremas (hoy va con presupuesto de 256 KB / 6 ms por frame).

## Desarrollo

```sh
cargo test               # tests unitarios
cargo run --bin smoke    # PTY + zsh + bloques de punta a punta
cargo clippy --all-targets -- -D warnings
```

La CI (GitHub Actions) corre `fmt`, `clippy`, tests y `smoke` en macOS y Linux,
comprueba el MSRV (Rust 1.80) con `cargo check --all-targets --locked` y pasa
`cargo audit` y `cargo deny check` (política en `deny.toml` y `.cargo/audit.toml`).
