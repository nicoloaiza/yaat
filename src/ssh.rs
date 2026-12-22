//! Bloques en SSH: `ssh host` (interactivo, sin comando remoto) instala la
//! integración de yaat en la sesión remota, para zsh y bash, sin dejar nada
//! permanente: los archivos van a `$TMPDIR/yaat-<uid>/` en el servidor y se
//! cargan además de tu configuración remota (`.zshrc`, `.bash_profile`…).
//!
//! Lo hace una función `ssh` de la integración local de zsh, que solo envuelve
//! las sesiones interactivas: con un comando remoto, `-N`, `-T`, `-W`, `-O`,
//! `-G`, o si desactivas la opción, llama a `ssh` tal cual. scp, rsync y git
//! no pasan por ella.

/// Integración para bash (OSC 133 A/B/C/D + OSC 7), cargada tras tu perfil.
pub const BASH_INTEGRATION: &str = r#"# yaat bash integration
[[ $- == *i* ]] || return 0
__yaat_had=0
# hasta el primer prompt nada cuenta como comando tuyo
__yaat_in_prompt=1
__yaat_preexec() {
  [[ $__yaat_in_prompt == 1 ]] && return
  [[ -n ${COMP_LINE-} ]] && return
  # el propio PROMPT_COMMAND (también tras un Enter vacío) no es un comando
  [[ $BASH_COMMAND == __yaat_precmd* ]] && return
  if [[ $__yaat_had == 0 ]]; then
    __yaat_had=1
    printf '\e]133;C\a'
  fi
}
__yaat_precmd() {
  local e=$?
  __yaat_in_prompt=1
  if [[ $__yaat_had == 1 ]]; then
    printf '\e]133;D;%d\a' "$e"
    __yaat_had=0
  fi
  printf '\e]133;A\a'
  printf '\e]7;file://%s%s\a' "${HOSTNAME:-$(hostname)}" "$PWD"
}
__yaat_prompt_end() {
  # B al final del prompt (aunque otro PROMPT_COMMAND lo haya reescrito)
  [[ $PS1 == *'133;B'* ]] || PS1="$PS1\[\e]133;B\a\]"
  __yaat_in_prompt=0
}
PROMPT_COMMAND="__yaat_precmd${PROMPT_COMMAND:+;$PROMPT_COMMAND};__yaat_prompt_end"
trap '__yaat_preexec' DEBUG
"#;

/// rcfile de bash: emula un shell de login y luego carga la integración.
pub const BASH_RC: &str = r#"# Generado por yaat (sesión SSH)
[ -f /etc/profile ] && . /etc/profile
if [ -f ~/.bash_profile ]; then . ~/.bash_profile
elif [ -f ~/.bash_login ]; then . ~/.bash_login
elif [ -f ~/.profile ]; then . ~/.profile
elif [ -f ~/.bashrc ]; then . ~/.bashrc
fi
. "$(dirname "${BASH_SOURCE[0]}")/integration.bash"
"#;

/// Base64 estándar (para pasar los archivos sin problemas de comillas).
pub fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Comando remoto que `ssh -t host <esto>` ejecuta: escribe la integración
/// en una carpeta temporal del servidor y abre tu shell con ella. Es POSIX
/// sh y va envuelto en `exec /bin/sh -c '…'` para funcionar aunque tu shell
/// remoto sea fish u otro. Sin base64 en el servidor, abre el shell normal.
pub fn remote_bootstrap(zsh_integration: &str, zsh_bridge: &str) -> String {
    let files = [
        ("integration.zsh", zsh_integration),
        ("zshenv", zsh_bridge),
        ("integration.bash", BASH_INTEGRATION),
        ("bashrc", BASH_RC),
    ];
    let mut script = String::from(
        "d=\"${TMPDIR:-/tmp}/yaat-$(id -u)\"; mkdir -p \"$d/z\" && chmod 700 \"$d\"; \
         dec() { base64 -d 2>/dev/null || base64 -D 2>/dev/null || openssl base64 -d -A; }; ok=1; ",
    );
    for (name, content) in files {
        script.push_str(&format!(
            "printf %s {} | dec > \"$d/{name}\" || ok=0; ",
            base64_encode(content.as_bytes())
        ));
    }
    script.push_str(
        "cp \"$d/zshenv\" \"$d/z/.zshenv\" 2>/dev/null; \
         cp \"$d/integration.zsh\" \"$d/z/shell-integration.zsh\" 2>/dev/null; \
         s=\"${SHELL:-/bin/sh}\"; \
         if [ \"$ok\" = 1 ]; then case \"$s\" in \
           *zsh) YAAT_ORIG_ZDOTDIR=\"${ZDOTDIR-}\" ZDOTDIR=\"$d/z\" exec \"$s\" -l ;; \
           *bash) exec \"$s\" --rcfile \"$d/bashrc\" -i ;; \
         esac; fi; \
         exec \"$s\" -l",
    );
    // ni comillas simples ni saltos de línea dentro: va entre '…'
    debug_assert!(!script.contains('\''));
    format!("exec /bin/sh -c '{script}'")
}

/// Función `ssh` para la integración local de zsh. Lee el comando remoto
/// del archivo `ssh-bootstrap` junto a ella.
pub const ZSH_SSH_WRAPPER: &str = r#"
# ssh interactivo -> integración de yaat también en el servidor
_yaat_ssh_interactive() {
  local host="" a
  while (( $# )); do
    a=$1; shift
    if [[ -n $host ]]; then return 1; fi   # hay comando remoto
    case $a in
      --) (( $# )) || return 1; host=$1; shift ;;
      -[OWQ]|-[OWQ]?*) return 1 ;;              # control, stdio, consultas
      -[bcDEeFIiJLlmoPpRSw]) shift ;;           # opción con valor aparte
      -[bcDEeFIiJLlmoPpRSw]?*) ;;               # opción con valor pegado
      -*) [[ $a == -*[NTGVf]* ]] && return 1 ;; # -N -T -G -V -f
      *) host=$a ;;
    esac
  done
  [[ -n $host ]]
}
ssh() {
  local boot=${_yaat_zdir}/ssh-bootstrap
  if [[ -n ${YAAT_NO_SSH_INTEGRATION-} || ! -t 0 || ! -r $boot ]] || ! _yaat_ssh_interactive "$@"; then
    command ssh "$@"
    return
  fi
  command ssh -t "$@" "$(<$boot)"
}
"#;

/// Nombre de esta máquina (para saber si un OSC 7 viene de un servidor).
pub fn local_hostname() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        let r = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
        if r == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            return String::from_utf8_lossy(&buf[..end]).into_owned();
        }
    }
    std::env::var("HOSTNAME").unwrap_or_default()
}

/// ¿`host` (de un OSC 7) es esta máquina?
pub fn is_local(host: &str, local: &str) -> bool {
    let short = |h: &str| h.split('.').next().unwrap_or(h).to_ascii_lowercase();
    host.is_empty() || host == "localhost" || short(host) == short(local)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_como_el_estandar() {
        assert_eq!(base64_encode(b"hola"), "aG9sYQ==");
        assert_eq!(base64_encode(b"ab"), "YWI=");
        assert_eq!(base64_encode(b"abc"), "YWJj");
    }

    #[test]
    fn el_bootstrap_va_entre_comillas_simples() {
        let b = remote_bootstrap("echo zsh", "echo puente");
        assert!(b.starts_with("exec /bin/sh -c '"));
        assert!(b.ends_with('\''));
        assert_eq!(b.matches('\'').count(), 2);
        assert!(!b.contains('\n'));
    }

    #[test]
    fn host_local_o_remoto() {
        assert!(is_local("", "mac"));
        assert!(is_local("MAC.local", "mac"));
        assert!(!is_local("servidor", "mac"));
    }
}
