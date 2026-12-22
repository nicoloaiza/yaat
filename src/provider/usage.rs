//! Uso de tokens, precios y costo acumulado de la sesión.

use super::*;

#[derive(Default, Clone, Copy, Debug)]
pub(super) struct Usage {
    pub(super) input: u64,
    pub(super) output: u64,
    pub(super) cache_write: u64,
    pub(super) cache_read: u64,
}

/// Precio por millón de tokens (input, output) en USD.
#[derive(Clone, Copy, Debug)]
pub(super) struct Pricing {
    pub(super) input: f64,
    pub(super) output: f64,
    /// Tramo largo: si el prompt (input + cache) pasa de `.0` tokens, toda
    /// la petición se cobra a (`.1`, `.2`). Haiku 5.5 lo tiene.
    pub(super) long: LongTier,
}

/// Peticiones hechas con un modelo del que yaat no sabe el precio.
pub static UNPRICED: AtomicU64 = AtomicU64::new(0);

/// Precio de lista de Anthropic (USD por millón de tokens), por prefijo del
/// id del modelo. Para otro modelo: YAAT_PRICE_IN / YAAT_PRICE_OUT.
pub(super) type LongTier = Option<(u64, f64, f64)>;
pub(super) const CLAUDE_PRICES: &[(&str, f64, f64, LongTier)] = &[
    ("claude-haiku-5-5", 0.10, 0.50, Some((100_000, 0.50, 2.50))),
    ("claude-sonnet-5-5", 2.0, 10.0, None),
    ("claude-opus-5-5", 4.0, 20.0, None),
    ("claude-haiku-4-5", 1.0, 5.0, None),
];

pub(super) fn claude_price(model: &str) -> Option<Pricing> {
    let m = model.trim();
    CLAUDE_PRICES
        .iter()
        .find(|(id, ..)| {
            m == *id || m.starts_with(&format!("{id}-")) || m.starts_with(&format!("{id}@"))
        })
        .map(|&(_, input, output, long)| Pricing {
            input,
            output,
            long,
        })
}

/// ¿El id del modelo pertenece a una modalidad gratuita? Los proveedores
/// gratuitos usan sufijos como `-free` (OrcaRouter) o `:free` (OpenRouter).
pub(super) fn is_free_model(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    m.ends_with("-free") || m.ends_with(":free") || m == "orcarouter/free"
}

impl Pricing {
    pub(super) fn free() -> Self {
        Pricing {
            input: 0.0,
            output: 0.0,
            long: None,
        }
    }

    /// YAAT_PRICE_IN/OUT si están; si no, el precio de lista del modelo de
    /// Claude, o $0 para los modelos gratuitos (`-free` / `:free`). Para el
    /// resto no inventamos un coste.
    pub(super) fn for_config(cfg: &Config) -> Option<Pricing> {
        match (cfg.price_in, cfg.price_out, cfg.provider) {
            (Some(i), Some(o), _) => Some(Pricing {
                input: i,
                output: o,
                long: None,
            }),
            (_, _, ProviderKind::Claude) => claude_price(&cfg.model_claude),
            _ if is_free_model(cfg.active_model()) => Some(Pricing::free()),
            _ => None,
        }
    }

    pub(super) fn cost(&self, u: Usage) -> f64 {
        let prompt = u.input + u.cache_write + u.cache_read;
        let (input, output) = match self.long {
            Some((limit, i, o)) if prompt > limit => (i, o),
            _ => (self.input, self.output),
        };
        // escritura de cache = 1.25× input; lectura de cache = 0.1× input
        (u.input as f64 * input
            + u.cache_write as f64 * input * 1.25
            + u.cache_read as f64 * input * 0.1
            + u.output as f64 * output)
            / 1_000_000.0
    }
}

/// Registra el uso de una respuesta. Sin precio (Ollama, o un modelo sin
/// precio configurado) suma tokens pero no coste.
pub(super) fn track_usage(u: Usage, pricing: Option<Pricing>) {
    REQUESTS.fetch_add(1, Ordering::Relaxed);
    TOKENS_IN.fetch_add(u.input + u.cache_write + u.cache_read, Ordering::Relaxed);
    TOKENS_CACHED.fetch_add(u.cache_read, Ordering::Relaxed);
    TOKENS_OUT.fetch_add(u.output, Ordering::Relaxed);
    match pricing {
        Some(p) => {
            COST_MICROS.fetch_add((p.cost(u) * 1_000_000.0) as u64, Ordering::Relaxed);
        }
        None => {
            UNPRICED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Snapshot para la barra de estado: (tokens_in, tokens_out, requests, USD).
pub fn usage_snapshot() -> (u64, u64, u64, f64) {
    (
        TOKENS_IN.load(Ordering::Relaxed),
        TOKENS_OUT.load(Ordering::Relaxed),
        REQUESTS.load(Ordering::Relaxed),
        COST_MICROS.load(Ordering::Relaxed) as f64 / 1_000_000.0,
    )
}
