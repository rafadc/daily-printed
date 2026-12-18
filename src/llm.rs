//! Optional LLM ("the agent"). Everything works without one.

use crate::config;
use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::time::Duration;

pub const ANTHROPIC_DEFAULT_MODEL: &str = "claude-sonnet-5-5";
pub const OPENAI_DEFAULT_BASE_URL: &str = "http://localhost:11434/v1";
pub const OPENAI_DEFAULT_MODEL: &str = "llama3.2";

#[async_trait]
pub trait Llm: Send + Sync {
    async fn complete(&self, system: &str, prompt: &str, max_tokens: u32) -> Result<String>;
}

/// Build the configured provider, or `None` for plain mode.
pub fn from_config(cfg: &config::Llm, http: &reqwest::Client) -> Result<Option<Box<dyn Llm>>> {
    let model = |default: &str| if cfg.model.is_empty() { default.to_string() } else { cfg.model.clone() };
    let key = |env: &str| {
        if cfg.api_key.is_empty() { std::env::var(env).unwrap_or_default() } else { cfg.api_key.clone() }
    };
    Ok(match cfg.provider.as_str() {
        "" | "none" => None,
        "anthropic" => {
            let api_key = key("ANTHROPIC_API_KEY");
            if api_key.is_empty() {
                bail!("LLM provider is anthropic but no API key is set (settings or ANTHROPIC_API_KEY)");
            }
            Some(Box::new(Anthropic { http: http.clone(), api_key, model: model(ANTHROPIC_DEFAULT_MODEL) }))
        }
        "openai" => Some(Box::new(OpenAiCompatible {
            http: http.clone(),
            api_key: key("OPENAI_API_KEY"),
            model: model(OPENAI_DEFAULT_MODEL),
            base_url: if cfg.base_url.is_empty() {
                OPENAI_DEFAULT_BASE_URL.into()
            } else {
                cfg.base_url.trim_end_matches('/').into()
            },
        })),
        other => bail!("unknown LLM provider {other:?}"),
    })
}

struct Anthropic {
    http: reqwest::Client,
    api_key: String,
    model: String,
}

#[async_trait]
impl Llm for Anthropic {
    async fn complete(&self, system: &str, prompt: &str, max_tokens: u32) -> Result<String> {
        let res: Value = self
            .http
            .post("https://api.anthropic.com/v1/messages")
            .timeout(Duration::from_secs(90))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&json!({
                "model": self.model,
                "max_tokens": max_tokens,
                "system": system,
                "messages": [{"role": "user", "content": prompt}],
            }))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let text: String = res["content"]
            .as_array()
            .context("anthropic: no content in response")?
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect();
        non_empty(text)
    }
}

struct OpenAiCompatible {
    http: reqwest::Client,
    api_key: String,
    model: String,
    base_url: String,
}

#[async_trait]
impl Llm for OpenAiCompatible {
    async fn complete(&self, system: &str, prompt: &str, max_tokens: u32) -> Result<String> {
        let mut req =
            self.http.post(format!("{}/chat/completions", self.base_url)).timeout(Duration::from_secs(180));
        if !self.api_key.is_empty() {
            req = req.bearer_auth(&self.api_key);
        }
        let res: Value = req
            .json(&json!({
                "model": self.model,
                "max_tokens": max_tokens,
                "messages": [
                    {"role": "system", "content": system},
                    {"role": "user", "content": prompt},
                ],
            }))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        non_empty(res["choices"][0]["message"]["content"].as_str().unwrap_or_default().to_string())
    }
}

fn non_empty(s: String) -> Result<String> {
    let s = s.trim().to_string();
    if s.is_empty() { Err(anyhow!("LLM returned an empty answer")) } else { Ok(s) }
}
