use super::*;
use eframe::egui::{Event, Key, Modifiers};

#[test]
fn historial_filtra_por_prefijo() {
    let h: Vec<String> = ["git status", "ls", "git log"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(hist_step(&h, None, -1, "git"), Some(2));
    assert_eq!(hist_step(&h, Some(2), -1, "git"), Some(0));
    assert_eq!(hist_step(&h, Some(0), -1, "git"), Some(0));
    assert_eq!(hist_step(&h, Some(0), 1, "git"), Some(2));
    assert_eq!(hist_step(&h, Some(2), 1, "git"), None);
}

#[test]
fn cierre_automatico() {
    let t = |s: &str| Event::Text(s.into());
    assert_eq!(
        autoclose_key(&t("("), "echo ", 5),
        Some(EditorKey::Pair('(', ')'))
    );
    // dentro de una palabra, la comilla no se duplica (don't)
    assert_eq!(autoclose_key(&t("'"), "don", 3), None);
    assert_eq!(
        autoclose_key(&t("\""), "echo ", 5),
        Some(EditorKey::Pair('"', '"'))
    );
    // con texto pegado a la derecha, no
    assert_eq!(autoclose_key(&t("("), "ab", 1), None);
    // escribir el cierre que ya está: avanzar
    assert_eq!(autoclose_key(&t(")"), "f()", 2), Some(EditorKey::SkipOver));
    let bs = Event::Key {
        key: Key::Backspace,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    assert_eq!(autoclose_key(&bs, "f()", 2), Some(EditorKey::DeletePair));
    assert_eq!(autoclose_key(&bs, "f(x)", 3), None);
}

#[test]
fn atajos_emacs() {
    assert_eq!(emacs("echo hola mundo", 15, 'w'), ("echo hola ".into(), 10));
    assert_eq!(emacs("echo hola", 4, 'u'), (" hola".into(), 0));
    assert_eq!(emacs("echo hola", 4, 'k'), ("echo".into(), 4));
    assert_eq!(emacs("a\nbc", 3, 'a').1, 2);
    assert_eq!(emacs("a\nbc", 2, 'e').1, 4);
}

#[test]
fn bytes_de_envio() {
    assert_eq!(submit_bytes("ls", true), b"\x15ls\r".to_vec());
    assert_eq!(
        submit_bytes("echo a\necho b", true),
        b"\x15\x1b[200~echo a\necho b\x1b[201~\r".to_vec()
    );
}

#[test]
fn teclas_del_editor() {
    let k = |key, m: Modifiers| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: m,
    };
    let base = KeyCtx {
        first_line: true,
        last_line: true,
        at_end: true,
        ..KeyCtx::default()
    };
    let none = Modifiers::NONE;
    assert_eq!(
        classify(&k(Key::Enter, none), base),
        Some(EditorKey::Submit)
    );
    assert_eq!(
        classify(&k(Key::Enter, Modifiers::SHIFT), base),
        Some(EditorKey::NewLine)
    );
    let mid = KeyCtx {
        first_line: false,
        ..base
    };
    assert_eq!(classify(&k(Key::ArrowUp, none), mid), None);
    assert_eq!(
        classify(&k(Key::ArrowUp, none), base),
        Some(EditorKey::HistPrev)
    );
    assert_eq!(
        classify(&k(Key::Tab, none), base),
        Some(EditorKey::Complete)
    );
    // → acepta la sugerencia solo si hay una y el cursor está al final
    assert_eq!(classify(&k(Key::ArrowRight, none), base), None);
    let ghost = KeyCtx {
        has_ghost: true,
        ..base
    };
    assert_eq!(
        classify(&k(Key::ArrowRight, none), ghost),
        Some(EditorKey::AcceptGhost)
    );
    // menú abierto: ↓/Tab navegan, ⏎ elige, esc cierra
    let menu = KeyCtx {
        menu_open: true,
        ..base
    };
    assert_eq!(
        classify(&k(Key::Tab, none), menu),
        Some(EditorKey::MenuNext)
    );
    assert_eq!(
        classify(&k(Key::ArrowDown, none), menu),
        Some(EditorKey::MenuNext)
    );
    assert_eq!(
        classify(&k(Key::Enter, none), menu),
        Some(EditorKey::MenuAccept)
    );
    assert_eq!(
        classify(&k(Key::Escape, none), menu),
        Some(EditorKey::MenuClose)
    );
    // ⌃R abre la búsqueda; dentro, ⏎ elige y Tab cambia de alcance
    assert_eq!(
        classify(&k(Key::R, Modifiers::CTRL), base),
        Some(EditorKey::SearchOpen)
    );
    let search = KeyCtx {
        search_open: true,
        ..base
    };
    assert_eq!(
        classify(&k(Key::Enter, none), search),
        Some(EditorKey::SearchAccept)
    );
    assert_eq!(
        classify(&k(Key::Tab, none), search),
        Some(EditorKey::SearchToggleHere)
    );
    assert_eq!(classify(&k(Key::A, none), search), None);
}
