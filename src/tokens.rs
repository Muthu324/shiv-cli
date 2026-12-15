//! Token estimation and cost modeling.
//!
//! Tokens are counted with `cl100k_base` via `tiktoken-rs`. cl100k_base is an
//! OpenAI-family tokenizer and is NOT the tokenizer used by Claude or other
//! providers. Every number produced here is an estimate, is labeled as such,
//! and must not be presented as an invoice or a provider-exact count.
//!
//! Pricing lives in a static, versioned built-in table. A local JSON pricing
//! file can override it (`--pricing-file`); nothing is ever downloaded.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use tiktoken_rs::{CoreBPE, cl100k_base};

static TOKENIZER: OnceLock<CoreBPE> = OnceLock::new();

fn bpe() -> &'static CoreBPE {
    TOKENIZER.get_or_init(|| cl100k_base().expect("cl100k_base tokenizer init"))
}

/// Counts tokens using `cl100k_base` without panicking on special tokens inside code or logs.
///
/// IMPORTANT: this is an approximation of the input size, not a provider-exact token count.
pub fn count_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    bpe().encode_with_special_tokens(text).len() as u64
}

/// Human-readable label describing the estimator (used in UI output).
pub const TOKEN_ESTIMATOR_LABEL: &str = "cl100k_base approximate (not provider-exact)";

/// Version tag for the built-in pricing table shipped with this binary.
/// Bump whenever any number in the table changes.
pub const PRICING_TABLE_VERSION: &str = "2026-12-v1";

/// Per-million-token USD pricing for one model. All four rates are used in cost
/// estimation; cache rates tell you what cached reads/writes cost.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ModelRate {
    pub input_per_million: f64,
    pub cache_read_per_million: f64,
    pub cache_creation_per_million: f64,
    pub output_per_million: f64,
}

impl ModelRate {
    /// Convenience constructor for input/output-only rates. Cache rates default to Anthropic-style
    /// ratios (cache read = 10% of input, cache write = 125% of input).
    fn simple(input: f64, output: f64) -> Self {
        Self {
            input_per_million: input,
            cache_read_per_million: input * 0.1,
            cache_creation_per_million: input * 1.25,
            output_per_million: output,
        }
    }
}

/// Built-in per-million USD pricing (versioned: see PRICING_TABLE_VERSION).
/// Values approximate published list rates at the time of the current release;
/// they are estimates, not invoice data. Local/free models price at zero.
pub fn builtin_rate(model: &str) -> ModelRate {
    let m = model.trim().to_ascii_lowercase();
    let base = m.rsplit('/').next().unwrap_or(m.as_str());

    if m.starts_with("local/") || m.starts_with("ollama/") || m.contains(":free") {
        return ModelRate::simple(0.0, 0.0);
    }

    if base.contains("opus") {
        ModelRate::simple(15.0, 75.0)
    } else if base.contains("haiku") {
        ModelRate::simple(0.80, 4.00)
    } else if base.contains("sonnet") || base.contains("claude") {
        ModelRate::simple(3.00, 15.00)
    } else if base.contains("gpt-4o-mini")
        || base.contains("gpt-4.1-mini")
        || base.contains("gpt-5-mini")
    {
        ModelRate::simple(0.15, 0.60)
    } else if base.contains("o4-mini") || base.contains("o3-mini") {
        ModelRate::simple(1.10, 4.40)
    } else if base.contains("gpt-5")
        || base.contains("gpt-4.1")
        || base.contains("gpt-4o")
        || base.contains("o3")
    {
        ModelRate::simple(2.50, 10.00)
    } else if base.contains("gemini") && base.contains("flash") {
        ModelRate::simple(0.15, 0.60)
    } else if base.contains("gemini") {
        ModelRate::simple(1.25, 10.00)
    } else if base.contains("deepseek") {
        ModelRate::simple(0.27, 1.10)
    } else {
        // Conservative Sonnet-class default so spend warnings never under-report.
        ModelRate::simple(3.00, 15.00)
    }
}

/// A resolved pricing table: built-in defaults with optional local overrides.
#[derive(Debug, Clone)]
pub struct PricingTable {
    pub version: String,
    pub source: String,
    custom: HashMap<String, ModelRate>,
}

impl PricingTable {
    /// The built-in table shipped with this binary.
    pub fn builtin() -> Self {
        Self {
            version: PRICING_TABLE_VERSION.to_string(),
            source: "built-in".to_string(),
            custom: HashMap::new(),
        }
    }

    /// Resolved display label, e.g. "2026-12-v1 (built-in)".
    pub fn label(&self) -> String {
        format!("{} ({})", self.version, self.source)
    }

    /// Returns a per-model rate, preferring custom-file overrides.
    /// Lookup matches on the exact model name or its final path segment
    /// ("anthropic/claude-sonnet-4-6" matches a key "claude-sonnet-4-6").
    pub fn rate_for(&self, model: &str) -> ModelRate {
        let m = model.trim().to_ascii_lowercase();
        if let Some(rate) = self.custom.get(&m) {
            return *rate;
        }
        let base = m.rsplit('/').next().unwrap_or(m.as_str()).to_string();
        if let Some(rate) = self.custom.get(&base) {
            return *rate;
        }
        builtin_rate(model)
    }
}

impl Default for PricingTable {
    fn default() -> Self {
        Self::builtin()
    }
}

#[derive(Debug, Deserialize)]
struct PricingFileJson {
    version: Option<String>,
    rates: HashMap<String, RateInput>,
}

#[derive(Debug, Deserialize)]
struct RateInput {
    input: Option<f64>,
    output: Option<f64>,
    cache_read: Option<f64>,
    cache_creation: Option<f64>,
}

/// Loads a local pricing override file (JSON). The file format:
///
/// ```json
/// {
///   "version": "2026-12-v1",
///   "rates": {
///     "claude-sonnet-4-6": { "input": 3.00, "output": 15.00 }
///   }
/// }
/// ```
///
/// `input`/`output` alone implicitly set cache-read/cache-creation rates to
/// 10% / 125% of the input rate, matching the built-in defaults. Explicit
/// `cache_read` / `cache_creation` values override those defaults.
///
/// Validation: every rate must be finite and in [0, 1_000_000]; a rate must
/// provide either `input` or `output`. The file is never uploaded anywhere.
pub fn load_pricing_file(path: &Path) -> anyhow::Result<PricingTable> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("failed to read pricing file {}: {e}", path.display()))?;
    let parsed: PricingFileJson = serde_json::from_str(&raw)
        .map_err(|e| anyhow::anyhow!("invalid pricing file {}: {e}", path.display()))?;

    if parsed.rates.is_empty() {
        anyhow::bail!("pricing file {} contains no rates", path.display());
    }

    let mut custom: HashMap<String, ModelRate> = HashMap::new();
    for (name, input) in parsed.rates {
        let in_rate = input.input;
        let out_rate = input.output;
        if in_rate.is_none() && out_rate.is_none() {
            anyhow::bail!(
                "pricing file {}: entry \"{name}\" must provide \"input\" or \"output\"",
                path.display()
            );
        }
        let in_rate = in_rate.unwrap_or(0.0);
        let out_rate = out_rate.unwrap_or(0.0);
        let rate = ModelRate {
            input_per_million: in_rate,
            output_per_million: out_rate,
            cache_read_per_million: input.cache_read.unwrap_or(in_rate * 0.1),
            cache_creation_per_million: input.cache_creation.unwrap_or(in_rate * 1.25),
        };
        for (field, value) in [
            ("input", rate.input_per_million),
            ("cache_read", rate.cache_read_per_million),
            ("cache_creation", rate.cache_creation_per_million),
            ("output", rate.output_per_million),
        ] {
            if !value.is_finite() || value < 0.0 || value > 1_000_000.0 {
                anyhow::bail!(
                    "pricing file {}: rate \"{name}\" field \"{field}\" must be a finite number in [0, 1_000_000], got {value}",
                    path.display()
                );
            }
        }
        custom.insert(name.to_ascii_lowercase(), rate);
    }

    Ok(PricingTable {
        version: parsed.version.unwrap_or_else(|| "custom".to_string()),
        source: format!("file:{}", path.display()),
        custom,
    })
}

/// Estimated cost in USD for one turn with full usage detail.
/// This is not invoice data; cache-aware rates approximate provider-specific pricing.
pub fn estimate_cost_usd_detailed(
    table: &PricingTable,
    model: &str,
    input_tokens: u64,
    cache_read_tokens: u64,
    cache_creation_tokens: u64,
    output_tokens: u64,
) -> f64 {
    let rate = table.rate_for(model);
    let per_m = 1_000_000.0;
    let in_cost = (input_tokens as f64 / per_m) * rate.input_per_million;
    let cr_cost = (cache_read_tokens as f64 / per_m) * rate.cache_read_per_million;
    let cc_cost = (cache_creation_tokens as f64 / per_m) * rate.cache_creation_per_million;
    let out_cost = (output_tokens as f64 / per_m) * rate.output_per_million;
    in_cost + cr_cost + cc_cost + out_cost
}

/// Estimated cost in USD for one turn (no cache breakdown) using the built-in table.
pub fn estimate_cost_usd(model: &str, input_tokens: u64, output_tokens: u64) -> f64 {
    estimate_cost_usd_detailed(
        &PricingTable::builtin(),
        model,
        input_tokens,
        0,
        0,
        output_tokens,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_tokens_including_special_sequences() {
        assert_eq!(count_tokens(""), 0);
        assert!(count_tokens("hello world") >= 2);
        assert!(count_tokens("code with <|endoftext|> marker") >= 4);
    }

    #[test]
    fn resolves_provider_pricing_accurately() {
        let sonnet = builtin_rate("anthropic/claude-sonnet-4-6");
        assert!((sonnet.input_per_million - 3.0).abs() < 1e-9);
        assert!((sonnet.output_per_million - 15.0).abs() < 1e-9);
        assert!((sonnet.cache_read_per_million - 0.3).abs() < 1e-9);

        let local = builtin_rate("ollama/qwen2.5-coder");
        assert_eq!(local.input_per_million, 0.0);

        let cost = estimate_cost_usd("claude-sonnet-4-6", 1_000_000, 100_000);
        assert!((cost - 4.50).abs() < 1e-9);
    }

    #[test]
    fn detailed_cost_applies_cache_rates() {
        let table = PricingTable::builtin();
        // Sonnet: input 3, cache read 0.3, cache creation 3.75 (1.25x), output 15
        let cost = estimate_cost_usd_detailed(
            &table,
            "claude-sonnet-4-6",
            1_000_000,
            500_000,
            200_000,
            100_000,
        );
        // 3.00 + 0.15 + 0.75 + 1.50 = 5.40
        assert!((cost - 5.40).abs() < 1e-6);
    }

    #[test]
    fn estimates_do_not_claim_provider_precision() {
        assert!(TOKEN_ESTIMATOR_LABEL.contains("approximate"));
        assert!(PRICING_TABLE_VERSION.contains("2026"));
    }

    #[test]
    fn loads_custom_pricing_file() {
        let dir = std::env::temp_dir().join(format!("shiv_pricing_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pricing.json");
        std::fs::write(
            &path,
            r#"{ "version": "test-v1", "rates": { "claude-sonnet-4-6": { "input": 10.0, "output": 50.0 } } }"#,
        )
        .unwrap();

        let table = load_pricing_file(&path).unwrap();
        assert_eq!(table.version, "test-v1");
        let rate = table.rate_for("anthropic/claude-sonnet-4-6");
        assert!((rate.input_per_million - 10.0).abs() < 1e-9);
        assert!((rate.output_per_million - 50.0).abs() < 1e-9);
        // cache rates fall back to 0.1x / 1.25x of the input rate
        assert!((rate.cache_read_per_million - 1.0).abs() < 1e-9);
        assert!((rate.cache_creation_per_million - 12.5).abs() < 1e-9);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_invalid_pricing_file() {
        let dir = std::env::temp_dir().join(format!("shiv_pricing_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.json");
        std::fs::write(&path, r#"{ "rates": { "x": { "input": -5.0 } } }"#).unwrap();
        assert!(load_pricing_file(&path).is_err());

        std::fs::write(&path, r#"{ "rates": { "x": {} } }"#).unwrap();
        assert!(load_pricing_file(&path).is_err());

        std::fs::write(&path, r#"{ "rates": {} }"#).unwrap();
        assert!(load_pricing_file(&path).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
