//! Widgets produce the sections of the newspaper. See CONTRIBUTING.md for how to add one.

use crate::llm::Llm;
use anyhow::Result;
use async_trait::async_trait;

pub mod agenda;
pub mod editorial;
pub mod email;
pub mod github;
pub mod hackernews;
pub mod homeassistant;
pub mod markets;
pub mod onthisday;
pub mod podcasts;
pub mod puzzles;
pub mod rss;
pub mod sports;
pub mod tasks;
pub mod transport;
pub mod weather;

/// Every widget, in the order the settings page offers them. Register new widgets here.
pub fn registry() -> Vec<Box<dyn Widget>> {
    vec![
        Box::new(hackernews::HackerNews),
        Box::new(weather::Weather),
        Box::new(puzzles::Puzzles),
        Box::new(onthisday::OnThisDay),
        Box::new(markets::Markets),
        Box::new(editorial::Editorial),
        Box::new(agenda::Agenda),
        Box::new(rss::Rss),
        Box::new(email::Email),
        Box::new(tasks::Tasks),
        Box::new(github::GitHub),
        Box::new(homeassistant::HomeAssistant),
        Box::new(podcasts::Podcasts),
        Box::new(sports::Sports),
        Box::new(transport::Transport),
    ]
}

pub fn find(id: &str) -> Option<Box<dyn Widget>> {
    registry().into_iter().find(|w| w.id() == id)
}

#[async_trait]
pub trait Widget: Send + Sync {
    /// Stable id stored in publication.toml.
    fn id(&self) -> &'static str;
    /// Human name for the settings page.
    fn name(&self) -> &'static str;
    /// Settings shown in the settings form; defaults are filled in before `fetch`.
    fn fields(&self) -> Vec<Field>;
    /// Fetch data and render it as a Typst snippet (see `render.rs` for the helpers in scope).
    async fn fetch(&self, settings: &toml::Table, ctx: &Ctx<'_>) -> Result<Output>;
}

pub struct Ctx<'a> {
    pub http: &'a reqwest::Client,
    /// `None` in plain mode.
    pub llm: Option<&'a dyn Llm>,
    /// Publication language, a BCP 47 code. Fixed text goes through `crate::i18n`.
    pub lang: &'a str,
}

pub struct Output {
    /// Typst markup for the section body. Wrap all external text with [`text`].
    pub typst: String,
    /// Plain-text digest the editorial widget reads to sum up the issue.
    pub digest: String,
}

pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
    pub default: toml::Value,
}

pub enum FieldKind {
    Text,
    Number,
    Bool,
    Select(&'static [&'static str]),
    /// A credential: stored like `Text`, but never echoed back by the settings page.
    /// Submitting it blank keeps the stored value.
    Secret,
}

impl Field {
    pub fn new(
        key: &'static str,
        label: &'static str,
        kind: FieldKind,
        default: impl Into<toml::Value>,
    ) -> Self {
        Self { key, label, kind, default: default.into() }
    }

    /// Convert a submitted form value (None = absent, e.g. unchecked box) to a typed TOML value.
    /// `Err` is a message for the user; invalid values must not be saved.
    pub fn parse(&self, raw: Option<&str>) -> Result<toml::Value, String> {
        match (&self.kind, raw.map(str::trim)) {
            (FieldKind::Bool, v) => Ok(toml::Value::Boolean(v.is_some())),
            (_, None) | (FieldKind::Number, Some("")) => Ok(self.default.clone()),
            (FieldKind::Number, Some(v)) => {
                v.parse().map(toml::Value::Integer).map_err(|_| format!("{v:?} is not a whole number"))
            }
            (FieldKind::Select(opts), Some(v)) if !opts.contains(&v) => Err(one_of(opts)),
            (_, Some(v)) => Ok(toml::Value::String(v.to_string())),
        }
    }
}

fn one_of(opts: &[&str]) -> String {
    format!("must be one of: {}", opts.join(", "))
}

/// Check stored settings (publication.toml can be edited by hand) before a widget runs.
pub fn check(fields: &[Field], settings: &toml::Table) -> Result<(), String> {
    for f in fields {
        let Some(v) = settings.get(f.key) else { continue };
        let ok = match f.kind {
            FieldKind::Text | FieldKind::Secret => v.is_str(),
            FieldKind::Number => v.is_integer(),
            FieldKind::Bool => v.is_bool(),
            FieldKind::Select(opts) => v.as_str().is_some_and(|s| opts.contains(&s)),
        };
        if !ok {
            if let FieldKind::Secret = f.kind {
                return Err(format!("invalid setting {}: must be text", f.key)); // don't echo it
            }
            let hint = match f.kind {
                FieldKind::Select(opts) => one_of(opts),
                FieldKind::Number => "must be a whole number".into(),
                FieldKind::Bool => "must be true or false".into(),
                FieldKind::Text | FieldKind::Secret => "must be text".into(),
            };
            return Err(format!("invalid setting {} = {v}: {hint}", f.key));
        }
    }
    Ok(())
}

/// Section settings with every missing key filled from the field defaults.
pub fn with_defaults(fields: &[Field], settings: &toml::Table) -> toml::Table {
    let mut out = settings.clone();
    for f in fields {
        out.entry(f.key).or_insert_with(|| f.default.clone());
    }
    out
}

pub fn get_str<'a>(s: &'a toml::Table, key: &str) -> &'a str {
    s.get(key).and_then(|v| v.as_str()).unwrap_or_default()
}

pub fn get_int(s: &toml::Table, key: &str) -> i64 {
    s.get(key).and_then(|v| v.as_integer()).unwrap_or_default()
}

/// Escape arbitrary text as a Typst string literal, e.g. `#text("…")` → use as `#{text(x)}` or
/// pass to helper functions. External text must never be pasted into markup raw.
pub fn text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers "summary" and keeps every system prompt it was given.
    #[derive(Default)]
    pub struct RecordingLlm(std::sync::Mutex<Vec<String>>);

    impl RecordingLlm {
        pub fn systems(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl Llm for RecordingLlm {
        async fn complete(&self, system: &str, _: &str, _: u32) -> Result<String> {
            self.0.lock().unwrap().push(system.to_string());
            Ok("summary".into())
        }
    }

    #[test]
    fn text_escapes_typst_strings() {
        assert_eq!(text(r#"a "b" \c #d *e*"#), r#""a \"b\" \\c #d *e*""#);
        assert_eq!(text("x\ny\u{7}"), r#""x\ny""#);
    }

    #[test]
    fn field_parse() {
        let n = Field::new("n", "N", FieldKind::Number, 5);
        assert_eq!(n.parse(Some(" 12 ")), Ok(toml::Value::Integer(12)));
        assert_eq!(n.parse(Some("")), Ok(toml::Value::Integer(5)));
        assert!(n.parse(Some("nope")).is_err());
        let b = Field::new("b", "B", FieldKind::Bool, true);
        assert_eq!(b.parse(None), Ok(toml::Value::Boolean(false)));
        assert_eq!(b.parse(Some("on")), Ok(toml::Value::Boolean(true)));
    }

    #[test]
    fn invalid_secret_is_reported_without_its_value() {
        let mut s = toml::Table::new();
        s.insert("token".into(), 12345.into());
        let err = check(&[Field::new("token", "Token", FieldKind::Secret, "")], &s).unwrap_err();
        assert!(err.contains("token") && !err.contains("12345"), "{err}");
    }

    #[test]
    fn select_rejects_values_outside_its_options() {
        let u = Field::new("units", "Units", FieldKind::Select(&["celsius", "fahrenheit"]), "celsius");
        assert_eq!(u.parse(Some("fahrenheit")), Ok("fahrenheit".into()));
        assert_eq!(u.parse(Some("kelvin")), Err("must be one of: celsius, fahrenheit".into()));
        let mut s = toml::Table::new();
        s.insert("units".into(), "kelvin".into());
        let fields = [u];
        assert!(check(&fields, &s).unwrap_err().contains("units"));
        s.insert("units".into(), "celsius".into());
        assert_eq!(check(&fields, &s), Ok(()));
    }
}
