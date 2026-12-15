use crate::Platform;

pub(crate) const VERSION: &str = "2026-12-15";
pub(crate) const CODEX_CREDITS_SOURCE: &str = "https://learn.chatgpt.com/docs/pricing#token-rates";
const GOOGLE_API_SOURCE: &str = "https://ai.google.dev/gemini-api/docs/pricing";
const AUTO_REVIEW_SOURCE: &str = "https://help.openai.com/en/articles/12642688";
const GEMINI_INTRO_END_MS: i64 = 1_796_083_200_000; // 2026-12-01T00:00:00Z
pub(crate) const LONG_INPUT_THRESHOLD: i64 = 272_000;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Rates {
    pub tier: &'static str,
    pub source: &'static str,
    // Millionths of the price per million Tokens.
    pub micros: [u64; 3],
}

impl Rates {
    const fn new(tier: &'static str, source: &'static str, micros: [u64; 3]) -> Self {
        Self {
            tier,
            source,
            micros,
        }
    }

    pub fn long_context(self) -> Self {
        let [input, cached, output] = self.micros;
        Self::new(
            "standard_long_context",
            self.source,
            [input * 2, cached * 2, output * 3 / 2],
        )
    }
}

pub(crate) struct ModelRates {
    pub api_model: &'static str,
    pub api: Rates,
    pub credits: Option<Rates>,
}

pub(crate) fn model_rates(platform: Platform, label: &str, at_ms: i64) -> Option<ModelRates> {
    let (model, source, api, credits) = match platform {
        Platform::Codex => match label {
            "gpt-6.3-astra" => (
                "gpt-6.3-astra",
                "https://developers.openai.com/api/docs/models/gpt-6.3-astra",
                [8_000_000, 400_000, 40_000_000],
                [200_000_000, 10_000_000, 1_000_000_000],
            ),
            "gpt-6.2-astra" => (
                "gpt-6.2-astra",
                "https://developers.openai.com/api/docs/models/gpt-6.2-astra",
                [8_000_000, 400_000, 40_000_000],
                [200_000_000, 10_000_000, 1_000_000_000],
            ),
            "gpt-6.2-sol" => (
                "gpt-6.2-sol",
                "https://developers.openai.com/api/docs/models/gpt-6.2-sol",
                [2_000_000, 100_000, 10_000_000],
                [50_000_000, 2_500_000, 250_000_000],
            ),
            "gpt-6-astra" => (
                "gpt-6-astra",
                "https://developers.openai.com/api/docs/models/gpt-6-astra",
                [10_000_000, 1_000_000, 50_000_000],
                [250_000_000, 25_000_000, 1_250_000_000],
            ),
            "gpt-6.1-sol" => (
                "gpt-6.1-sol",
                "https://developers.openai.com/api/docs/models/gpt-6.1-sol",
                [2_000_000, 100_000, 10_000_000],
                [50_000_000, 2_500_000, 250_000_000],
            ),
            "gpt-6.1-terra" => (
                "gpt-6.1-terra",
                "https://developers.openai.com/api/docs/models/gpt-6.1-terra",
                [1_000_000, 50_000, 5_000_000],
                [25_000_000, 1_250_000, 125_000_000],
            ),
            "gpt-6-luna" => (
                "gpt-6-luna",
                "https://developers.openai.com/api/docs/models/gpt-6-luna",
                [100_000, 10_000, 500_000],
                [2_500_000, 250_000, 12_500_000],
            ),
            _ => return None,
        },
        Platform::Antigravity => {
            let label = match label.split_once(" (") {
                Some((name, "Low)" | "Medium)" | "High)" | "XHigh)" | "Minimal)")) => name,
                _ => label,
            };
            let intro = at_ms < GEMINI_INTRO_END_MS;
            let (api_model, api) = match label {
                "gemini-4-hydrogen" | "Gemini 4 Hydrogen" | "Gemini 4 Hydrogen (Orchestrator)" => {
                    ("gemini-4-hydrogen", [1_500_000, 75_000, 7_500_000])
                }
                "gemini-4-neon" | "Gemini 4 Neon" => {
                    ("gemini-4-neon", [3_000_000, 150_000, 15_000_000])
                }
                "gemini-4-carbon" | "Gemini 4 Carbon" => (
                    "gemini-4-carbon",
                    if intro {
                        [2_000_000, 100_000, 10_000_000]
                    } else {
                        [4_000_000, 200_000, 20_000_000]
                    },
                ),
                "gemini-4-argon" | "Gemini 4 Argon" => (
                    "gemini-4-argon",
                    if intro {
                        [2_000_000, 100_000, 10_000_000]
                    } else {
                        [4_000_000, 200_000, 20_000_000]
                    },
                ),
                _ => return None,
            };
            let tier = if intro && matches!(api_model, "gemini-4-carbon" | "gemini-4-argon") {
                "standard_introductory"
            } else {
                "standard"
            };
            return Some(ModelRates {
                api_model,
                api: Rates::new(tier, GOOGLE_API_SOURCE, api),
                credits: None,
            });
        }
    };
    Some(ModelRates {
        api_model: model,
        api: Rates::new("standard", source, api),
        credits: Some(Rates::new(
            "chatgpt_standard",
            CODEX_CREDITS_SOURCE,
            credits,
        )),
    })
}

pub(crate) fn auto_review_rate(platform: Platform, label: &str) -> Option<Rates> {
    (platform == Platform::Codex && label == "codex-auto-review").then_some(Rates::new(
        "chatgpt_auto_review",
        AUTO_REVIEW_SOURCE,
        [0; 3],
    ))
}
