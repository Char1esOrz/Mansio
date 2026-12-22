//! What tokens cost at the providers' list prices, in US dollars per million tokens.
//!
//! From the providers' pricing pages, read on 2026-12-21:
//! <https://platform.claude.com/docs/en/about-claude/pricing>,
//! <https://developers.openai.com/api/docs/pricing> and
//! <https://aistudio.google.com/docs/pricing>.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::usage::Usage;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    /// Writes kept for an hour.
    pub cache_write_long: f64,
}

/// A price of the user's own.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OwnPrice {
    pub input: f64,
    pub output: f64,
    /// As input when left out.
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
}

impl From<&OwnPrice> for Price {
    fn from(own: &OwnPrice) -> Self {
        let cache_write = own.cache_write.unwrap_or(own.input);
        Self {
            input: own.input,
            output: own.output,
            cache_read: own.cache_read.unwrap_or(own.input),
            cache_write,
            cache_write_long: cache_write,
        }
    }
}

/// The user's prices, by model.
pub type OwnPrices = BTreeMap<String, OwnPrice>;

/// Claude's cache writes cost 1.25 times the input, or twice for an hour.
const fn claude(input: f64, output: f64, cache_read: f64) -> Price {
    Price {
        input,
        output,
        cache_read,
        cache_write: input * 1.25,
        cache_write_long: input * 2.,
    }
}

/// OpenAI's writes cost 1.25 times the input; Google's list has no price for them.
const fn other(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Price {
    Price {
        input,
        output,
        cache_read,
        cache_write,
        cache_write_long: cache_write,
    }
}

const PRICES: &[(&str, Price)] = &[
    ("claude-fable-5-2", claude(8., 40., 0.2)),
    ("claude-mythos-5-2", claude(8., 40., 0.2)),
    ("claude-fable-5-1", claude(10., 50., 0.25)),
    ("claude-mythos-5-1", claude(10., 50., 0.25)),
    ("claude-fable-5", claude(10., 50., 1.)),
    ("claude-mythos-5", claude(10., 50., 1.)),
    ("claude-opus-5-6", claude(4., 20., 0.2)),
    ("claude-opus-5-5", claude(4., 20., 0.2)),
    ("claude-opus-5", claude(5., 25., 0.5)),
    ("claude-opus-4-8", claude(5., 25., 0.5)),
    ("claude-opus-4-7", claude(5., 25., 0.5)),
    ("claude-opus-4-6", claude(5., 25., 0.5)),
    ("claude-opus-4-5", claude(5., 25., 0.5)),
    ("claude-opus-4-1", claude(15., 75., 1.5)),
    ("claude-opus-4", claude(15., 75., 1.5)),
    ("claude-sonnet-5-6", claude(2., 10., 0.1)),
    ("claude-sonnet-5-5", claude(2., 10., 0.1)),
    ("claude-sonnet-5", claude(2., 10., 0.2)),
    ("claude-sonnet-4-6", claude(3., 15., 0.3)),
    ("claude-sonnet-4-5", claude(3., 15., 0.3)),
    ("claude-sonnet-4", claude(3., 15., 0.3)),
    ("claude-haiku-5-5", claude(0.1, 0.5, 0.01)),
    ("claude-haiku-4-5", claude(1., 5., 0.1)),
    ("gpt-6.3-astra", other(8., 40., 0.4, 10.)),
    ("gpt-6.2-astra", other(8., 40., 0.4, 10.)),
    ("gpt-6-astra", other(10., 50., 1., 12.5)),
    ("gpt-6.2-sol", other(2., 10., 0.1, 2.5)),
    ("gpt-6.1-sol", other(2., 10., 0.1, 2.5)),
    ("gpt-6-sol", other(2., 10., 0.2, 2.5)),
    ("gpt-6.1-terra", other(1., 5., 0.05, 1.25)),
    ("gpt-6-luna", other(0.1, 0.5, 0.01, 0.125)),
    ("gemini-4-carbon", other(4., 20., 0.2, 4.)),
    ("gemini-4-neon", other(3., 15., 0.15, 3.)),
    ("gemini-4-hydrogen", other(1.5, 7.5, 0.075, 1.5)),
];

/// The name the price lists use: without a provider before it, or a date or an effort
/// (as Antigravity adds) after it.
pub fn plain_name(model: &str) -> &str {
    let name = model.rsplit('/').next().unwrap_or(model);
    let mut name = name.split('[').next().unwrap_or(name);
    while let Some((rest, last)) = name.rsplit_once('-') {
        let date = last.len() == 8 && last.bytes().all(|byte| byte.is_ascii_digit());
        let effort = matches!(last, "low" | "medium" | "high" | "xhigh" | "max" | "tiered");
        if !date && !effort {
            break;
        }
        name = rest;
    }
    name
}

/// The price of a model's shorter requests, or none if it is not known.
pub fn price(model: &str, own: &OwnPrices) -> Option<Price> {
    let name = plain_name(model);
    own.get(model)
        .or_else(|| own.get(name))
        .map(Price::from)
        .or_else(|| {
            PRICES
                .iter()
                .find(|(listed, _)| *listed == name)
                .map(|(_, price)| *price)
        })
}

/// What one response cost in US dollars, or none if the model's price is not known.
pub fn cost(usage: &Usage, own: &OwnPrices) -> Option<f64> {
    let price = price(&usage.model, own)?;
    let name = plain_name(&usage.model);
    let prompt = usage.input + usage.cache_write + usage.cache_read;
    // Long prompts cost more with some models, the whole request then.
    let (mut input_rate, mut output_rate) =
        if own.contains_key(&usage.model) || own.contains_key(name) {
            (1., 1.)
        } else if name == "claude-haiku-5-5" && prompt > 100_000 {
            (5., 5.)
        } else if name.starts_with("gpt-6") && prompt > 272_000 {
            (2., 1.5)
        } else {
            (1., 1.)
        };
    if usage.fast {
        input_rate *= 2.;
        output_rate *= 2.;
    }
    let long = usage.cache_write_long.min(usage.cache_write);
    let input = usage.input as f64 * price.input
        + (usage.cache_write - long) as f64 * price.cache_write
        + long as f64 * price.cache_write_long
        + usage.cache_read as f64 * price.cache_read;
    Some((input * input_rate + usage.output as f64 * price.output * output_rate) / 1e6)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(model: &str) -> Usage {
        Usage {
            model: model.to_owned(),
            ..Usage::default()
        }
    }

    fn close(cost: Option<f64>, expected: f64) {
        let cost = cost.expect("a price");
        assert!((cost - expected).abs() < 1e-9, "{cost} is not {expected}");
    }

    #[test]
    fn counts_each_kind_of_token() {
        let record = Usage {
            input: 1_000_000,
            cache_write: 2_000_000,
            cache_write_long: 1_000_000,
            cache_read: 1_000_000,
            output: 1_000_000,
            ..usage("claude-opus-5-6")
        };
        close(cost(&record, &OwnPrices::new()), 4. + 5. + 8. + 0.2 + 20.);
        let fast = Usage {
            fast: true,
            ..record
        };
        close(cost(&fast, &OwnPrices::new()), 2. * 37.2);
    }

    #[test]
    fn long_prompts_cost_more() {
        let record = |model, cache_read| Usage {
            cache_read,
            output: 1_000_000,
            ..usage(model)
        };
        let none = OwnPrices::new();
        close(cost(&record("claude-haiku-5-5", 100_000), &none), 0.501);
        close(cost(&record("claude-haiku-5-5", 200_000), &none), 2.51);
        close(cost(&record("gpt-6.2-astra", 300_000), &none), 60.24);
    }

    #[test]
    fn knows_the_names_agents_write() {
        let none = OwnPrices::new();
        for (model, input) in [
            ("claude-haiku-4-5-20251001", 1.),
            ("claude-opus-5-5-medium", 4.),
            ("gemini-4-hydrogen-tiered-high", 1.5),
            ("agy-cli/gemini-4-neon", 3.),
        ] {
            assert_eq!(price(model, &none).map(|p| p.input), Some(input), "{model}");
        }
        // A newer model is not priced as an older one.
        assert_eq!(price("claude-opus-5-9", &none), None);
        assert_eq!(price("", &none), None);
    }

    #[test]
    fn the_users_prices_come_first() {
        let own: OwnPrices = serde_json::from_str(
            r#"{"local-model": {"input": 0, "output": 0}, "gpt-6-luna": {"input": 1, "output": 2}}"#,
        )
        .unwrap();
        assert_eq!(cost(&usage("local-model"), &own), Some(0.));
        assert_eq!(price("gpt-6-luna-high", &own).unwrap().cache_read, 1.);
    }
}
