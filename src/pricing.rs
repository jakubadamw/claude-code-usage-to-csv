use std::collections::HashMap;

use anyhow::Context as _;
use serde::Deserialize;

use crate::loader::UsageEntry;

/// URL for the LiteLLM model pricing database.
const LITELLM_PRICING_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";

/// Token threshold for tiered pricing (Claude models with 1M context windows).
const TIERED_THRESHOLD: u64 = 200_000;

/// Provider prefixes to try when looking up a model name in the pricing database.
const PROVIDER_PREFIXES: &[&str] = &[
    "anthropic/",
    "claude-3-5-",
    "claude-3-",
    "claude-",
    "openrouter/openai/",
];

/// Pricing information for a single model, as published by LiteLLM.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct ModelPricing {
    pub input_cost_per_token: Option<f64>,
    pub output_cost_per_token: Option<f64>,
    pub cache_creation_input_token_cost: Option<f64>,
    pub cache_read_input_token_cost: Option<f64>,
    // Tiered pricing for tokens above the 200k threshold.
    pub input_cost_per_token_above_200k_tokens: Option<f64>,
    pub output_cost_per_token_above_200k_tokens: Option<f64>,
    pub cache_creation_input_token_cost_above_200k_tokens: Option<f64>,
    pub cache_read_input_token_cost_above_200k_tokens: Option<f64>,
}

/// A map from model name to its pricing information.
pub type PricingDatabase = HashMap<String, ModelPricing>;

/// Fetch the pricing database from LiteLLM's GitHub repository.
///
/// The raw JSON contains many fields per model; we only deserialise the
/// pricing-related ones and silently skip models that fail to parse.
pub fn fetch_pricing() -> anyhow::Result<PricingDatabase> {
    let response = reqwest::blocking::get(LITELLM_PRICING_URL)
        .context("Failed to fetch LiteLLM pricing data")?;

    let raw: HashMap<String, serde_json::Value> = response
        .json()
        .context("Failed to parse LiteLLM pricing JSON")?;

    let pricing = raw
        .into_iter()
        .filter_map(|(name, value)| {
            serde_json::from_value::<ModelPricing>(value)
                .ok()
                .map(|pricing| (name, pricing))
        })
        .collect();

    Ok(pricing)
}

/// Look up pricing for a model by trying the exact name, then various
/// provider-prefixed variants, and finally a case-insensitive substring match.
pub fn lookup_model_pricing<'db>(
    model_name: &str,
    database: &'db PricingDatabase,
) -> Option<&'db ModelPricing> {
    // Exact match.
    if let Some(pricing) = database.get(model_name) {
        return Some(pricing);
    }

    // Try with provider prefixes.
    for prefix in PROVIDER_PREFIXES {
        let candidate = format!("{prefix}{model_name}");
        if let Some(pricing) = database.get(&candidate) {
            return Some(pricing);
        }
    }

    // Case-insensitive substring match.
    let lower = model_name.to_lowercase();
    database
        .iter()
        .find(|(key, _)| {
            let key_lower = key.to_lowercase();
            key_lower.contains(&lower) || lower.contains(&key_lower)
        })
        .map(|(_, pricing)| pricing)
}

/// Calculate the tiered cost for a given number of tokens.
///
/// If the token count exceeds the threshold and a tiered price is available,
/// tokens up to the threshold are charged at the base rate and the remainder
/// at the tiered rate.
fn calculate_tiered_cost(
    total_tokens: u64,
    base_price: Option<f64>,
    tiered_price: Option<f64>,
) -> f64 {
    if total_tokens == 0 {
        return 0.0;
    }

    if total_tokens > TIERED_THRESHOLD
        && let Some(tiered) = tiered_price
    {
        let below = TIERED_THRESHOLD.min(total_tokens);
        let above = total_tokens - TIERED_THRESHOLD;
        let base_cost = base_price.map_or(0.0, |base| below as f64 * base);
        return base_cost + above as f64 * tiered;
    }

    base_price.map_or(0.0, |base| total_tokens as f64 * base)
}

/// Calculate the cost for a single usage entry from its token counts and model pricing.
pub fn calculate_cost_from_pricing(entry: &UsageEntry, pricing: &ModelPricing) -> f64 {
    let input_cost = calculate_tiered_cost(
        entry.input_tokens,
        pricing.input_cost_per_token,
        pricing.input_cost_per_token_above_200k_tokens,
    );

    let output_cost = calculate_tiered_cost(
        entry.output_tokens,
        pricing.output_cost_per_token,
        pricing.output_cost_per_token_above_200k_tokens,
    );

    let cache_creation_cost = calculate_tiered_cost(
        entry.cache_creation_input_tokens,
        pricing.cache_creation_input_token_cost,
        pricing.cache_creation_input_token_cost_above_200k_tokens,
    );

    let cache_read_cost = calculate_tiered_cost(
        entry.cache_read_input_tokens,
        pricing.cache_read_input_token_cost,
        pricing.cache_read_input_token_cost_above_200k_tokens,
    );

    input_cost + output_cost + cache_creation_cost + cache_read_cost
}

/// Resolve the final cost for each entry.
///
/// Uses the pre-calculated `costUSD` from Claude Code when available (this reflects
/// the actual pricing at the time of the API call). Falls back to calculating from
/// tokens using the current LiteLLM pricing database.
pub fn resolve_costs(entries: &mut [UsageEntry], database: &PricingDatabase) {
    for entry in entries.iter_mut() {
        if entry.cost_usd.is_some() {
            // Pre-calculated cost is the most accurate; keep it.
            continue;
        }

        let cost = lookup_model_pricing(&entry.model, database)
            .map(|pricing| calculate_cost_from_pricing(entry, pricing))
            .unwrap_or(0.0);

        entry.cost_usd = Some(cost);
    }
}
