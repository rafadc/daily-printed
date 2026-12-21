use super::{Ctx, Field, FieldKind, Output, Widget, fit_with, get_int, get_str, problem, text};
use crate::i18n::t;
use crate::slot::{Size, Slot, Width};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use std::time::Duration;

const TOKEN_ENV: &str = "DAILY_PRINTED_HA_TOKEN";
const TIMEOUT: Duration = Duration::from_secs(15);

pub struct HomeAssistant;

#[async_trait]
impl Widget for HomeAssistant {
    fn id(&self) -> &'static str {
        "homeassistant"
    }
    fn name(&self) -> &'static str {
        "Home Assistant"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Quarter, Width::Half)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Home"),
            Field::new(
                "url",
                "Home Assistant URL (e.g. http://homeassistant.local:8123)",
                FieldKind::Text,
                "",
            ),
            Field::new("token", "Long-lived access token (or DAILY_PRINTED_HA_TOKEN)", FieldKind::Secret, ""),
            Field::new(
                "entities",
                "Entities, comma separated (entity_id or entity_id=Label)",
                FieldKind::Text,
                "",
            ),
            Field::new("low_battery", "List devices with low battery", FieldKind::Bool, true),
            Field::new("battery_threshold", "Low battery below (%)", FieldKind::Number, 20),
        ]
    }

    fn setup(&self, s: &toml::Table) -> Option<String> {
        if let Some(e) = problem(base_url(get_str(s, "url"))) {
            return Some(e);
        }
        match parse_entities(get_str(s, "entities")) {
            Err(e) => Some(format!("{e:#}")),
            Ok(es) if es.is_empty() && !low_battery(s) => {
                Some("Add some entities or turn on the low battery list".into())
            }
            _ if token(s).is_empty() => Some(format!("Set a long-lived access token or {TOKEN_ENV}")),
            _ => None,
        }
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let base = base_url(get_str(s, "url"))?;
        let entities = parse_entities(get_str(s, "entities"))?;
        let low_battery = low_battery(s);
        let token = token(s);
        let res = ctx
            .http
            .get(format!("{base}/api/states"))
            .bearer_auth(token)
            .timeout(TIMEOUT)
            .send()
            .await
            .context("Home Assistant is unreachable")?;
        if res.status() == reqwest::StatusCode::UNAUTHORIZED {
            bail!("Home Assistant rejected the access token");
        }
        let states = parse_states(&res.error_for_status()?.text().await?)?;
        let threshold = low_battery.then(|| get_int(s, "battery_threshold").clamp(1, 100) as f64);
        Ok(render(&rows(&entities, &states), &batteries(&states, threshold), ctx.room.columns(2), ctx.lang))
    }
}

fn low_battery(s: &toml::Table) -> bool {
    s.get("low_battery").and_then(|v| v.as_bool()).unwrap_or(true)
}

/// The stored value wins; the env var is the fallback (same as the LLM key).
fn token(s: &toml::Table) -> String {
    match get_str(s, "token").trim() {
        "" => std::env::var(TOKEN_ENV).unwrap_or_default().trim().to_string(),
        t => t.to_string(),
    }
}

/// Validate the base URL and drop a trailing slash.
pub fn base_url(raw: &str) -> Result<String> {
    let url = raw.trim().trim_end_matches('/');
    if url.is_empty() {
        bail!("set the Home Assistant URL");
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) || url.contains(char::is_whitespace) {
        bail!("Home Assistant URL {url:?} must start with http:// or https://");
    }
    Ok(url.to_string())
}

/// `sensor.a=Label, binary_sensor.b` → `[(id, Some(label)), (id, None)]`.
pub fn parse_entities(raw: &str) -> Result<Vec<(String, Option<String>)>> {
    raw.split([',', '\n'])
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(|e| {
            let (id, label) = match e.split_once('=') {
                Some((id, label)) => (id.trim(), Some(label.trim().to_string()).filter(|l| !l.is_empty())),
                None => (e, None),
            };
            let ok = id.split_once('.').is_some_and(|(domain, obj)| {
                let valid =
                    |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                valid(domain) && valid(obj)
            });
            if !ok {
                bail!("{id:?} is not an entity id (like sensor.living_room_temperature)");
            }
            Ok((id.to_lowercase(), label))
        })
        .collect()
}

#[derive(Debug, Deserialize)]
pub struct State {
    pub entity_id: String,
    pub state: String,
    #[serde(default)]
    pub attributes: Attributes,
}

#[derive(Debug, Default, Deserialize)]
pub struct Attributes {
    pub friendly_name: Option<String>,
    pub unit_of_measurement: Option<String>,
    pub device_class: Option<String>,
}

/// Parse `GET /api/states` (see `tests/fixtures/homeassistant-states.json`).
pub fn parse_states(json: &str) -> Result<Vec<State>> {
    serde_json::from_str(json).context("unexpected Home Assistant response")
}

#[derive(Debug, PartialEq)]
pub struct Row {
    pub label: String,
    pub value: String,
    /// Unavailable, unknown or missing: printed in grey.
    pub dim: bool,
}

/// One row per configured entity, in the configured order. Missing entities degrade to a note.
pub fn rows(entities: &[(String, Option<String>)], states: &[State]) -> Vec<Row> {
    entities
        .iter()
        .map(|(id, label)| match states.iter().find(|s| &s.entity_id == id) {
            Some(s) => Row {
                label: label.clone().unwrap_or_else(|| name(s)),
                value: value(s),
                dim: matches!(s.state.as_str(), "unavailable" | "unknown"),
            },
            None => Row { label: label.clone().unwrap_or(id.clone()), value: "not found".into(), dim: true },
        })
        .collect()
}

/// Battery sensors (device class `battery`, in %) under the threshold, lowest first.
pub fn batteries(states: &[State], threshold: Option<f64>) -> Option<Vec<Row>> {
    let threshold = threshold?;
    let mut low: Vec<(f64, &State)> = states
        .iter()
        .filter(|s| s.attributes.device_class.as_deref() == Some("battery"))
        .filter(|s| s.attributes.unit_of_measurement.as_deref() == Some("%"))
        .filter_map(|s| Some((s.state.parse::<f64>().ok()?, s)))
        .filter(|(level, _)| *level < threshold)
        .collect();
    low.sort_by(|a, b| a.0.total_cmp(&b.0));
    Some(low.into_iter().map(|(_, s)| Row { label: name(s), value: value(s), dim: false }).collect())
}

fn name(s: &State) -> String {
    s.attributes.friendly_name.clone().filter(|n| !n.trim().is_empty()).unwrap_or(s.entity_id.clone())
}

/// State plus unit, with long decimals cut to one place ("21.4566" °C → "21.5 °C").
fn value(s: &State) -> String {
    if matches!(s.state.as_str(), "unavailable" | "unknown") {
        return s.state.clone();
    }
    let state = match s.state.parse::<f64>() {
        Ok(n) if s.state.split('.').nth(1).is_some_and(|d| d.len() > 2) => format!("{n:.1}"),
        _ => s.state.replace('_', " "),
    };
    match s.attributes.unit_of_measurement.as_deref().map(str::trim) {
        Some("%") => format!("{state}%"),
        Some(u) if !u.is_empty() => format!("{state} {u}"),
        _ => state,
    }
}

/// Label/value rows, one fitted item each.
fn table(rows: &[Row], fill: &str, lang: &str) -> Vec<String> {
    rows.iter()
        .map(|r| {
            let fill = if r.dim { "muted" } else { fill };
            format!(
                "block(width: 100%, stroke: (bottom: 0.3pt + muted), inset: (x: 2pt, y: 3.5pt), \
                 grid(columns: (1fr, auto), column-gutter: 0.5em, align: (left + horizon, right + horizon), \
                 text(size: 9.5pt, {}), text(size: 10.5pt, weight: \"bold\", fill: {fill}, {})))",
                text(&r.label),
                // Dim rows say "unavailable", "unknown" or "not found".
                text(if r.dim { t(lang, &r.value) } else { &r.value })
            )
        })
        .collect()
}

/// Rows, then the low batteries, as one list down `cols` columns.
fn render(rows: &[Row], low: &Option<Vec<Row>>, cols: usize, lang: &str) -> Output {
    let mut items = table(rows, "black", lang);
    let mut digest: Vec<String> = rows.iter().map(|r| format!("{}: {}", r.label, r.value)).collect();
    if let Some(low) = low {
        items.push(format!("block(above: 0.6em, kicker({}))", text(t(lang, "Low battery"))));
        if low.is_empty() {
            items.push(format!("text(size: 9pt, fill: muted, {})", text(t(lang, "All batteries are fine."))));
        } else {
            items.extend(table(low, "accent", lang));
            digest.push(format!(
                "Low battery: {}",
                low.iter().map(|r| format!("{} {}", r.label, r.value)).collect::<Vec<_>>().join(", ")
            ));
        }
    }
    let typst = fit_with(&items, cols, items.len(), "spacing: 0pt");
    Output { typst, digest: format!("Home: {}", digest.join("; ")) }
}

#[cfg(test)]
pub(crate) fn oversized(room: &crate::slot::Room) -> String {
    let rows: Vec<Row> = (0..150)
        .map(|i| Row { label: format!("Sensor {i} {}", super::long(12)), value: "21 °C".into(), dim: false })
        .collect();
    let low = Some(
        (0..50).map(|i| Row { label: format!("Battery {i}"), value: "3%".into(), dim: false }).collect(),
    );
    render(&rows, &low, room.columns(2), "en").typst
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/homeassistant-states.json");

    #[test]
    fn validates_settings() {
        assert_eq!(base_url(" https://ha.example.org:8123/ ").unwrap(), "https://ha.example.org:8123");
        assert!(base_url("").is_err());
        assert!(base_url("ha.example.org").is_err());
        let e =
            parse_entities("sensor.living_room_temperature=Living room, binary_sensor.front_door,").unwrap();
        assert_eq!(e[0], ("sensor.living_room_temperature".into(), Some("Living room".into())));
        assert_eq!(e[1], ("binary_sensor.front_door".into(), None));
        assert!(parse_entities("").unwrap().is_empty());
        assert!(parse_entities("living room").unwrap_err().to_string().contains("not an entity id"));
        assert!(parse_entities("sensor.").is_err());
    }

    #[test]
    fn builds_rows_in_configured_order() {
        let states = parse_states(FIXTURE).unwrap();
        let e = parse_entities(
            "sensor.energy_yesterday=Energy yesterday, sensor.living_room_temperature, \
             sensor.garage_temperature, sensor.does_not_exist, sensor.washing_machine",
        )
        .unwrap();
        let r = rows(&e, &states);
        assert_eq!(r[0], Row { label: "Energy yesterday".into(), value: "12.3 kWh".into(), dim: false });
        assert_eq!(
            r[1],
            Row { label: "Living room temperature".into(), value: "21.5 °C".into(), dim: false }
        );
        assert_eq!(r[2], Row { label: "Garage temperature".into(), value: "unavailable".into(), dim: true });
        assert_eq!(r[3], Row { label: "sensor.does_not_exist".into(), value: "not found".into(), dim: true });
        assert_eq!(r[4].value, "washing done");
    }

    #[test]
    fn lists_low_batteries_lowest_first() {
        let states = parse_states(FIXTURE).unwrap();
        let low = batteries(&states, Some(20.0)).unwrap();
        let labels: Vec<_> = low.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["Back door sensor battery", "Hallway motion battery"]);
        assert_eq!(low[0].value, "4%");
        assert!(batteries(&states, None).is_none());
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_states("{\"message\": \"401: Unauthorized\"}").is_err());
    }

    #[test]
    fn renders_and_compiles() {
        let states = parse_states(FIXTURE).unwrap();
        let mut e = parse_entities("sensor.living_room_temperature=Living \"room\" #x").unwrap();
        let out = render(&rows(&e, &states), &batteries(&states, Some(20.0)), 2, "en");
        assert!(out.typst.contains(r#""Living \"room\" #x""#), "{}", out.typst);
        assert!(out.typst.contains("fill: accent, \"4%\""));
        assert!(out.digest.contains("Low battery: Back door sensor battery 4%"), "{}", out.digest);
        e.clear();
        let empty = render(&rows(&e, &states), &Some(vec![]), 2, "en");
        assert!(empty.typst.contains("All batteries are fine."));
        let es = render(&rows(&e, &states), &Some(vec![]), 2, "es");
        assert!(es.typst.contains("Batería baja") && es.typst.contains("Todas las baterías están bien."));
        let e = parse_entities("sensor.a, sensor.b, sensor.c, sensor.d, sensor.e").unwrap();
        let split = render(&rows(&e, &states), &None, 2, "en");
        assert!(split.typst.starts_with("#fit(") && split.typst.contains("cols: 2"), "{}", split.typst);
        for body in [out.typst, empty.typst, split.typst] {
            let ed = crate::render::sample(&body, crate::slot::Slot::PAGE);
            crate::render::pdf(crate::render::source(&ed)).unwrap();
        }
    }
}
