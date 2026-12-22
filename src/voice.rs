//! Voz: dictar con el micrófono (⌘⇧M) y escuchar las respuestas.
//!
//! - Grabación con cpal (CoreAudio en macOS, ALSA en Linux), en memoria.
//! - Transcripción con OpenAI (`gpt-transcribe` por defecto, tu
//!   OPENAI_API_KEY) o con whisper.cpp local (`whisper-cli`, sin red).
//! - Lectura en voz alta con `say` (macOS) o `spd-say`/`espeak-ng` (Linux).
//!
//! El audio nunca se guarda en disco salvo el temporal que necesita
//! whisper.cpp, que se borra al terminar.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// Frecuencia que esperan los modelos de voz.
pub const RATE: u32 = 16_000;
/// Grabación máxima (después se corta sola).
pub const MAX_SECS: u64 = 300;

pub struct Recorder {
    _stream: cpal::Stream,
    buf: Arc<Mutex<Vec<f32>>>,
    /// Nivel reciente (0–1) para el indicador.
    level: Arc<Mutex<f32>>,
    rate: u32,
    pub started: Instant,
}

impl Recorder {
    /// Empieza a grabar del micrófono por defecto.
    pub fn start() -> Result<Recorder, String> {
        let host = cpal::default_host();
        let dev = host
            .default_input_device()
            .ok_or("no hay micrófono (o yaat no tiene permiso para usarlo)")?;
        let cfg = dev
            .default_input_config()
            .map_err(|e| format!("micrófono: {e}"))?;
        let rate = cfg.sample_rate().0;
        let channels = cfg.channels() as usize;
        let buf = Arc::new(Mutex::new(Vec::<f32>::with_capacity(rate as usize * 30)));
        let level = Arc::new(Mutex::new(0.0f32));
        let max = rate as usize * MAX_SECS as usize;
        let err = |e| eprintln!("yaat: error del micrófono: {e}");
        macro_rules! input {
            ($t:ty, $conv:expr) => {{
                let (b, l) = (buf.clone(), level.clone());
                dev.build_input_stream(
                    &cfg.clone().into(),
                    move |data: &[$t], _| {
                        let conv = $conv;
                        let mut b = b.lock().unwrap();
                        let mut peak = 0.0f32;
                        for frame in data.chunks(channels.max(1)) {
                            let s =
                                frame.iter().map(|&x| conv(x)).sum::<f32>() / frame.len() as f32;
                            peak = peak.max(s.abs());
                            if b.len() < max {
                                b.push(s);
                            }
                        }
                        if let Ok(mut l) = l.lock() {
                            *l = *l * 0.7 + peak * 0.3;
                        }
                    },
                    err,
                    None,
                )
            }};
        }
        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => input!(f32, |x: f32| x),
            cpal::SampleFormat::I16 => input!(i16, |x: i16| x as f32 / i16::MAX as f32),
            cpal::SampleFormat::U16 => input!(u16, |x: u16| (x as f32 - 32768.0) / 32768.0),
            cpal::SampleFormat::I32 => input!(i32, |x: i32| x as f32 / i32::MAX as f32),
            f => return Err(format!("formato de micrófono no soportado: {f:?}")),
        }
        .map_err(|e| format!("no se pudo abrir el micrófono: {e}"))?;
        stream
            .play()
            .map_err(|e| format!("no se pudo grabar: {e}"))?;
        Ok(Recorder {
            _stream: stream,
            buf,
            level,
            rate,
            started: Instant::now(),
        })
    }

    pub fn level(&self) -> f32 {
        self.level.lock().map(|l| *l).unwrap_or(0.0).min(1.0)
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Para y devuelve el audio como WAV mono de 16 kHz.
    pub fn finish(self) -> Vec<u8> {
        let samples = self.buf.lock().map(|b| b.clone()).unwrap_or_default();
        wav(&resample(&samples, self.rate, RATE), RATE)
    }
}

/// Remuestreo lineal (suficiente para voz).
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let n = (input.len() as f64 / ratio) as usize;
    (0..n)
        .map(|i| {
            let pos = i as f64 * ratio;
            let k = pos as usize;
            let frac = (pos - k as f64) as f32;
            let a = input[k.min(input.len() - 1)];
            let b = input[(k + 1).min(input.len() - 1)];
            a + (b - a) * frac
        })
        .collect()
}

/// WAV PCM 16 bits mono.
pub fn wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + data_len as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes()); // PCM
    v.extend_from_slice(&1u16.to_le_bytes()); // mono
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * 2).to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let x = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        v.extend_from_slice(&x.to_le_bytes());
    }
    v
}

/// Segundos de audio de un WAV de `wav()`.
pub fn wav_secs(w: &[u8]) -> f32 {
    w.len().saturating_sub(44) as f32 / (RATE as f32 * 2.0)
}

/// Cuerpo multipart/form-data con campos de texto y el archivo.
pub fn multipart(boundary: &str, fields: &[(&str, &str)], file: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    for (k, v) in fields {
        b.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n")
                .as_bytes(),
        );
    }
    b.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"voz.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    b.extend_from_slice(file);
    b.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    b
}

/// Pasa el audio a texto con el motor configurado.
pub fn transcribe(wav_bytes: &[u8]) -> Result<String, String> {
    let cfg = crate::config::get();
    if wav_secs(wav_bytes) < 0.3 {
        return Err("no se grabó nada (¿el micrófono está silenciado?)".into());
    }
    let text = match cfg.voice_engine.as_str() {
        "whisper-cpp" => whisper_cpp(wav_bytes, &cfg.whisper_model, &cfg.voice_lang)?,
        _ => openai(wav_bytes, &cfg)?,
    };
    let t = text.trim().to_string();
    if t.is_empty() {
        Err("no se entendió nada: prueba otra vez, más cerca del micrófono".into())
    } else {
        Ok(t)
    }
}

fn openai(wav_bytes: &[u8], cfg: &crate::config::Config) -> Result<String, String> {
    if cfg.openai_key.trim().is_empty() {
        return Err(
            "la voz con OpenAI necesita OPENAI_API_KEY (Configuración, sección OpenAI) o elige whisper.cpp local".into(),
        );
    }
    let model = if cfg.voice_model.trim().is_empty() {
        "gpt-transcribe"
    } else {
        cfg.voice_model.trim()
    };
    let lang = cfg.voice_lang.trim();
    let mut fields: Vec<(&str, &str)> = vec![
        ("model", model),
        (
            "prompt",
            "Dictado para una terminal: comandos de shell, rutas, git, cargo, npm.",
        ),
    ];
    // los modelos anteriores aceptan el idioma fijo
    if !lang.is_empty() && !model.starts_with("gpt-transcribe") {
        fields.push(("language", lang));
    }
    let boundary = format!(
        "yaat{:x}",
        std::process::id() as u64 ^ Instant::now().elapsed().as_nanos() as u64 ^ 0x9e37_79b9
    );
    let body = multipart(&boundary, &fields, wav_bytes);
    let res = ureq::post("https://api.openai.com/v1/audio/transcriptions")
        .timeout(Duration::from_secs(120))
        .set(
            "Authorization",
            &format!("Bearer {}", cfg.openai_key.trim()),
        )
        .set(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        )
        .send_bytes(&body);
    match res {
        Ok(r) => {
            let v: serde_json::Value = r.into_json().map_err(|e| e.to_string())?;
            Ok(v["text"].as_str().unwrap_or_default().to_string())
        }
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(String::from))
                .unwrap_or(body);
            Err(format!(
                "OpenAI respondió {code}: {}",
                msg.chars().take(200).collect::<String>()
            ))
        }
        Err(e) => Err(format!("no se pudo llamar a OpenAI: {e}")),
    }
}

fn whisper_cpp(wav_bytes: &[u8], model: &str, lang: &str) -> Result<String, String> {
    let model = model.trim();
    let model = match model.strip_prefix("~/") {
        Some(rest) => {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(rest)
        }
        None => std::path::PathBuf::from(model),
    };
    if !model.is_file() {
        return Err(
            "falta el modelo de whisper.cpp (Configuración, sección Voz: ruta a ggml-base.bin o similar)"
                .into(),
        );
    }
    let dir = crate::secrets::secure_temp_dir("yaat-voz").map_err(|e| e.to_string())?;
    let _guard = crate::secrets::TempDirGuard(dir.clone());
    let input = dir.join("voz.wav");
    std::fs::write(&input, wav_bytes).map_err(|e| e.to_string())?;
    let out_base = dir.join("voz");
    let lang = if lang.trim().is_empty() {
        "auto"
    } else {
        lang.trim()
    };
    // por zsh -l: el whisper-cli de brew está en el PATH de tu terminal
    let out = std::process::Command::new(crate::pty::zsh_path())
        .arg("-l")
        .arg("-c")
        .arg("exec whisper-cli \"$@\"")
        .arg("whisper")
        .arg("-m")
        .arg(&model)
        .arg("-f")
        .arg(&input)
        .arg("-l")
        .arg(lang)
        .arg("-nt")
        .arg("-otxt")
        .arg("-of")
        .arg(&out_base)
        .output()
        .map_err(|e| e.to_string());
    let text = std::fs::read_to_string(out_base.with_extension("txt"));
    // _guard borra `dir` (y todo lo que haya dentro) al salir, incluso si
    // `out?` corta aquí mismo.
    let out = out?;
    if !out.status.success() {
        return Err(if out.status.code() == Some(127) {
            "no encontré whisper-cli (en macOS: brew install whisper-cpp)".into()
        } else {
            format!(
                "whisper.cpp falló: {}",
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .last()
                    .unwrap_or("")
            )
        });
    }
    text.map_err(|e| format!("whisper.cpp no dejó texto: {e}"))
}

/// Texto apto para leer en voz alta: sin bloques de código ni Markdown.
pub fn speakable(text: &str) -> String {
    let mut out = Vec::new();
    let mut code = false;
    for l in text.lines() {
        if l.trim_start().starts_with("```") {
            if !code {
                out.push("(código en pantalla)".to_string());
            }
            code = !code;
            continue;
        }
        if code {
            continue;
        }
        let clean: String = l
            .chars()
            .filter(|c| !matches!(c, '*' | '`' | '#' | '_' | '>'))
            .collect();
        if !clean.trim().is_empty() {
            out.push(clean.trim().to_string());
        }
    }
    let mut s = String::new();
    for part in out {
        if !s.is_empty() {
            if !s.ends_with(['.', ':', ';', '!', '?', '…']) {
                s.push('.');
            }
            s.push(' ');
        }
        s.push_str(&part);
    }
    if s.chars().count() > 1500 {
        s = s.chars().take(1500).collect::<String>() + "…";
    }
    s
}

/// Lee el texto en voz alta (sin bloquear). Devuelve el proceso para poder
/// pararlo.
pub fn speak(text: &str) -> Option<std::process::Child> {
    let t = speakable(text);
    if t.is_empty() {
        return None;
    }
    let tries: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("say", &[])]
    } else {
        &[("spd-say", &["-w"]), ("espeak-ng", &[]), ("espeak", &[])]
    };
    for (cmd, args) in tries {
        if let Ok(c) = std::process::Command::new(cmd)
            .args(*args)
            .arg(&t)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            return Some(c);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_y_remuestreo() {
        let one_sec_48k: Vec<f32> = (0..48_000)
            .map(|i| ((i as f32) * 0.01).sin() * 0.5)
            .collect();
        let r = resample(&one_sec_48k, 48_000, RATE);
        assert_eq!(r.len(), 16_000);
        let w = wav(&r, RATE);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(&w[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), RATE);
        assert_eq!(w.len(), 44 + 32_000);
        assert!((wav_secs(&w) - 1.0).abs() < 0.01);
        assert!(resample(&[], 44_100, RATE).is_empty());
    }

    #[test]
    fn multipart_bien_formado() {
        let b = multipart("XX", &[("model", "gpt-transcribe")], b"RIFFdata");
        let s = String::from_utf8_lossy(&b);
        assert!(s.starts_with(
            "--XX\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ngpt-transcribe\r\n"
        ));
        assert!(s.contains(
            "filename=\"voz.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFFdata\r\n--XX--\r\n"
        ));
    }

    #[test]
    fn texto_para_leer() {
        let t = speakable("**Listo.** Corre esto:\n```sh\nrm -rf x\n```\n# Fin");
        assert_eq!(t, "Listo. Corre esto: (código en pantalla). Fin");
        assert!(!t.contains("rm -rf"));
    }
}
