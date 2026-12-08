use std::sync::OnceLock;
use tiktoken_rs::{CoreBPE, cl100k_base};

static TOKENIZER: OnceLock<CoreBPE> = OnceLock::new();

fn bpe() -> &'static CoreBPE {
    TOKENIZER.get_or_init(|| cl100k_base().expect("cl100k_base tokenizer init"))
}

/// Counts tokens using `cl100k_base` without panicking on special tokens inside code or logs.
pub fn count_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    bpe().encode_with_special_tokens(text).len() as u64
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelRate {
    pub input_per_million: f64,
    pub output_per_million: f64,
}

/// Resolves approximate per-million USD token pricing for common Claude Code, Cursor,
/// OpenAI, Gemini, DeepSeek, and local models.
pub fn pricing_for_model(model: &str) -> ModelRate {
    let m = model.trim().to_ascii_lowercase();
    let base = m.rsplit('/').next().unwrap_or(m.as_str());

    if m.starts_with("local/") || m.starts_with("ollama/") || m.contains(":free") {
        return ModelRate {
            input_per_million: 0.0,
            output_per_million: 0.0,
        };
    }

    if base.contains("opus") {
        ModelRate {
            input_per_million: 15.0,
            output_per_million: 75.0,
        }
    } else if base.contains("haiku") {
        ModelRate {
            input_per_million: 0.80,
            output_per_million: 4.00,
        }
    } else if base.contains("sonnet") || base.contains("claude") {
        ModelRate {
            input_per_million: 3.00,
            output_per_million: 15.00,
        }
    } else if base.contains("gpt-4o-mini") || base.contains("gpt-4.1-mini") || base.contains("gpt-5-mini") {
        ModelRate {
            input_per_million: 0.15,
            output_per_million: 0.60,
        }
    } else if base.contains("o4-mini") || base.contains("o3-mini") {
        ModelRate {
            input_per_million: 1.10,
            output_per_million: 4.40,
        }
    } else if base.contains("gpt-5") || base.contains("gpt-4.1") || base.contains("gpt-4o") || base.contains("o3") {
        ModelRate {
            input_per_million: 2.50,
            output_per_million: 10.00,
        }
    } else if base.contains("gemini") && base.contains("flash") {
        ModelRate {
            input_per_million: 0.15,
            output_per_million: 0.60,
        }
    } else if base.contains("gemini") {
        ModelRate {
            input_per_million: 1.25,
            output_per_million: 10.00,
        }
    } else if base.contains("deepseek") {
        ModelRate {
            input_per_million: 0.27,
            output_per_million: 1.10,
        }
    } else {
        // Conservative Sonnet-class default so spend warnings never under-report.
        ModelRate {
            input_per_million: 3.00,
            output_per_million: 15.00,
        }
    }
}

pub fn estimate_cost_usd(model: &str, input_tokens: u64, output_tokens: u64) -> f64 {
    let rate = pricing_for_model(model);
    let in_cost = (input_tokens as f64 / 1_000_000.0) * rate.input_per_million;
    let out_cost = (output_tokens as f64 / 1_000_000.0) * rate.output_per_million;
    in_cost + out_cost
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
        let sonnet = pricing_for_model("anthropic/claude-sonnet-4-6");
        assert!((sonnet.input_per_million - 3.0).abs() < 1e-9);
        assert!((sonnet.output_per_million - 15.0).abs() < 1e-9);

        let local = pricing_for_model("ollama/qwen2.5-coder");
        assert_eq!(local.input_per_million, 0.0);

        let cost = estimate_cost_usd("claude-sonnet-4-6", 1_000_000, 100_000);
        assert!((cost - 4.50).abs() < 1e-9);
    }
}
