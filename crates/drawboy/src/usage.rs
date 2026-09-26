//! Token accounting: one request's usage normalized across providers, and its list-price cost.
//!
//! Providers disagree on what "input tokens" means — Anthropic excludes cache reads and writes,
//! the OpenAI-shaped APIs include them — so every provider's report is normalized into one
//! [`TokenUsage`] at the transport boundary (`crate::transport`), and everything downstream
//! (the context gauge, compaction thresholds, the host's usage records) reads the one shape.

use serde::{Deserialize, Serialize};

/// One request's token accounting, normalized: `input` excludes every cached prompt token (read
/// or written), and `reasoning` is the part of `output` spent thinking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub reasoning: u64,
}

impl TokenUsage {
    /// Every prompt token the request carried, cached or not.
    pub fn prompt_tokens(&self) -> u64 {
        self.input + self.cache_read + self.cache_write
    }

    /// The context the next request inherits from this one: the whole prompt plus the reply,
    /// minus the reasoning — which the next turn's request drops.
    pub fn occupancy(&self) -> u64 {
        self.prompt_tokens() + self.output.saturating_sub(self.reasoning)
    }

    /// Whether nothing was reported (providers signal "no accounting" with an all-zero record).
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl std::ops::AddAssign for TokenUsage {
    fn add_assign(&mut self, other: Self) {
        self.input += other.input;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.output += other.output;
        self.reasoning += other.reasoning;
    }
}

/// List prices in USD per million tokens, from the models.dev catalog.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pricing {
    #[serde(flatten)]
    pub base: Rates,
    /// Higher rates that apply once a request's prompt exceeds a size, ascending by threshold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiers: Vec<PriceTier>,
}

/// One rate card.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    /// Cache-read price; `None` bills cache reads at the input price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    /// Cache-write price; `None` bills cache writes at the input price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
}

/// Rates for requests whose prompt is larger than `above_prompt_tokens`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceTier {
    pub above_prompt_tokens: u64,
    #[serde(flatten)]
    pub rates: Rates,
}

impl Pricing {
    /// The list-price cost of one request's `usage` in USD — an estimate: it knows nothing of
    /// negotiated rates, currency conversion, or a relay's markup. The request's prompt size picks
    /// the tier.
    pub fn estimate(&self, usage: &TokenUsage) -> f64 {
        const PER: f64 = 1_000_000.0;
        let prompt = usage.prompt_tokens();
        let rates = self
            .tiers
            .iter()
            .rev()
            .find(|tier| prompt > tier.above_prompt_tokens)
            .map_or(&self.base, |tier| &tier.rates);
        let tokens = |count: u64| count as f64 / PER;
        tokens(usage.input) * rates.input
            + tokens(usage.cache_read) * rates.cache_read.unwrap_or(rates.input)
            + tokens(usage.cache_write) * rates.cache_write.unwrap_or(rates.input)
            + tokens(usage.output) * rates.output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn occupancy_counts_the_whole_prompt_and_drops_reasoning() {
        let usage = TokenUsage {
            input: 1_000,
            cache_read: 9_000,
            cache_write: 500,
            output: 800,
            reasoning: 300,
        };
        assert_eq!(usage.prompt_tokens(), 10_500);
        assert_eq!(usage.occupancy(), 11_000);
        assert!(!usage.is_empty());
        assert!(TokenUsage::default().is_empty());
    }

    #[test]
    fn usage_accumulates() {
        let mut total = TokenUsage::default();
        total += TokenUsage {
            input: 1,
            cache_read: 2,
            cache_write: 3,
            output: 4,
            reasoning: 1,
        };
        total += TokenUsage {
            input: 10,
            output: 40,
            ..TokenUsage::default()
        };
        assert_eq!(total.input, 11);
        assert_eq!(total.output, 44);
        assert_eq!(total.reasoning, 1);
    }

    #[test]
    fn cost_bills_cache_at_its_own_price_or_the_input_price() {
        let usage = TokenUsage {
            input: 1_000_000,
            cache_read: 1_000_000,
            cache_write: 1_000_000,
            output: 1_000_000,
            reasoning: 0,
        };
        let priced = Pricing {
            base: Rates {
                input: 3.0,
                output: 15.0,
                cache_read: Some(0.3),
                cache_write: Some(3.75),
            },
            tiers: Vec::new(),
        };
        assert!((priced.estimate(&usage) - 22.05).abs() < 1e-9);
        let flat = Pricing {
            base: Rates {
                input: 1.0,
                output: 2.0,
                cache_read: None,
                cache_write: None,
            },
            tiers: Vec::new(),
        };
        assert!((flat.estimate(&usage) - 5.0).abs() < 1e-9);
    }

    #[test]
    fn the_prompt_size_picks_the_tier() {
        let pricing = Pricing {
            base: Rates {
                input: 4.0,
                output: 20.0,
                cache_read: None,
                cache_write: None,
            },
            tiers: vec![PriceTier {
                above_prompt_tokens: 272_000,
                rates: Rates {
                    input: 8.0,
                    output: 30.0,
                    cache_read: None,
                    cache_write: None,
                },
            }],
        };
        let small = TokenUsage {
            input: 1_000_000 / 10,
            output: 0,
            ..TokenUsage::default()
        };
        assert!((pricing.estimate(&small) - 0.4).abs() < 1e-9);
        let large = TokenUsage {
            input: 500_000,
            output: 0,
            ..TokenUsage::default()
        };
        assert!((pricing.estimate(&large) - 4.0).abs() < 1e-9);
    }
}
