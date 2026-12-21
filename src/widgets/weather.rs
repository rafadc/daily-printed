use super::{Ctx, Field, FieldKind, Output, Widget, get_int, get_str, text};
use crate::i18n::{self, t, tf};
use crate::slot::{Room, Size, Slot, Width};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::Deserialize;

pub struct Weather;

#[async_trait]
impl Widget for Weather {
    fn id(&self) -> &'static str {
        "weather"
    }
    fn name(&self) -> &'static str {
        "Weather by hours"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Quarter, Width::Full)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Weather"),
            Field::new("location", "Location name (geocoded)", FieldKind::Text, ""),
            Field::new("latitude", "Latitude (optional, overrides name)", FieldKind::Text, ""),
            Field::new("longitude", "Longitude (optional)", FieldKind::Text, ""),
            Field::new("units", "Units", FieldKind::Select(&["celsius", "fahrenheit"]), "celsius"),
            Field::new("step", "Hours between columns", FieldKind::Number, 2),
        ]
    }

    fn setup(&self, s: &toml::Table) -> Option<String> {
        let coords =
            get_str(s, "latitude").parse::<f64>().is_ok() && get_str(s, "longitude").parse::<f64>().is_ok();
        (!coords && get_str(s, "location").trim().is_empty())
            .then(|| "Set a location name or latitude/longitude".into())
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let (lat, lon, place) =
            match (get_str(s, "latitude").parse::<f64>(), get_str(s, "longitude").parse::<f64>()) {
                (Ok(lat), Ok(lon)) => {
                    let name = get_str(s, "location");
                    (lat, lon, if name.is_empty() { format!("{lat:.2}, {lon:.2}") } else { name.to_string() })
                }
                _ => geocode(ctx.http, get_str(s, "location"), ctx.lang).await?,
            };
        let units = get_str(s, "units");
        let url = format!(
            "https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}\
             &hourly=temperature_2m,precipitation_probability,weather_code\
             &daily=temperature_2m_max,temperature_2m_min,sunrise,sunset\
             &timezone=auto&forecast_days=1&temperature_unit={units}"
        );
        let body = ctx.http.get(url).send().await?.error_for_status()?.text().await?;
        let day = parse(&body)?;
        Ok(render(&place, &day, get_int(s, "step").clamp(1, 6) as usize, &ctx.room, ctx.lang))
    }
}

/// Place search, with names in the publication language.
fn geocode_request(http: &reqwest::Client, name: &str, lang: &str) -> reqwest::RequestBuilder {
    http.get("https://geocoding-api.open-meteo.com/v1/search").query(&[
        ("name", name.trim()),
        ("count", "1"),
        ("language", i18n::language(lang).code),
    ])
}

async fn geocode(http: &reqwest::Client, name: &str, lang: &str) -> Result<(f64, f64, String)> {
    if name.trim().is_empty() {
        bail!("set a location name or latitude/longitude");
    }
    #[derive(Deserialize)]
    struct Res {
        results: Option<Vec<Place>>,
    }
    #[derive(Deserialize)]
    struct Place {
        name: String,
        latitude: f64,
        longitude: f64,
        country: Option<String>,
    }
    let res: Res = geocode_request(http, name, lang).send().await?.error_for_status()?.json().await?;
    let p = res
        .results
        .and_then(|r| r.into_iter().next())
        .with_context(|| format!("location {name:?} not found"))?;
    let label = match p.country {
        Some(c) => format!("{}, {c}", p.name),
        None => p.name,
    };
    Ok((p.latitude, p.longitude, label))
}

#[derive(Debug, PartialEq)]
pub struct Day {
    pub min: f64,
    pub max: f64,
    pub unit: String,
    pub sunrise: String,
    pub sunset: String,
    pub hours: Vec<Hour>,
}

#[derive(Debug, PartialEq)]
pub struct Hour {
    /// "HH:MM", local time of the location.
    pub time: String,
    pub temp: f64,
    pub precip: u8,
    pub condition: &'static str,
}

/// Parse an Open-Meteo forecast response (see `tests/fixtures/open-meteo.json`).
pub fn parse(json: &str) -> Result<Day> {
    #[derive(Deserialize)]
    struct Raw {
        hourly: Hourly,
        hourly_units: Option<Units>,
        daily: Daily,
    }
    #[derive(Deserialize)]
    struct Units {
        temperature_2m: String,
    }
    #[derive(Deserialize)]
    struct Hourly {
        time: Vec<String>,
        temperature_2m: Vec<Option<f64>>,
        precipitation_probability: Vec<Option<f64>>,
        weather_code: Vec<Option<u8>>,
    }
    #[derive(Deserialize)]
    struct Daily {
        temperature_2m_max: Vec<f64>,
        temperature_2m_min: Vec<f64>,
        sunrise: Vec<String>,
        sunset: Vec<String>,
    }
    let raw: Raw = serde_json::from_str(json).context("unexpected Open-Meteo response")?;
    let h = raw.hourly;
    let hhmm = |t: &str| t.split('T').nth(1).unwrap_or(t).to_string();
    let hours = h
        .time
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            Some(Hour {
                time: hhmm(t),
                temp: (*h.temperature_2m.get(i)?)?,
                precip: h.precipitation_probability.get(i).copied().flatten().unwrap_or(0.0).round() as u8,
                condition: condition(h.weather_code.get(i).copied().flatten().unwrap_or(0)),
            })
        })
        .collect();
    let d = raw.daily;
    Ok(Day {
        min: *d.temperature_2m_min.first().context("no daily min")?,
        max: *d.temperature_2m_max.first().context("no daily max")?,
        unit: raw.hourly_units.map_or("°C".into(), |u| u.temperature_2m),
        sunrise: d.sunrise.first().map(|t| hhmm(t)).unwrap_or_default(),
        sunset: d.sunset.first().map(|t| hhmm(t)).unwrap_or_default(),
        hours,
    })
}

/// Whole degrees, without the "-0" that `{:.0}` prints for -0.4.
fn round(t: f64) -> i64 {
    t.round() as i64
}

/// WMO weather interpretation codes, as documented by Open-Meteo.
pub fn condition(code: u8) -> &'static str {
    match code {
        0 => "Clear",
        1 => "Mostly clear",
        2 => "Partly cloudy",
        3 => "Overcast",
        45 | 48 => "Fog",
        51..=57 => "Drizzle",
        61 | 63 | 80 | 81 => "Rain",
        65 | 82 => "Heavy rain",
        66 | 67 => "Freezing rain",
        71..=77 | 85 | 86 => "Snow",
        95..=99 => "Thunderstorm",
        _ => "Unknown",
    }
}

/// Fewer hour columns in a narrow slot, and no temperature bars in a short one.
fn render(place: &str, day: &Day, step: usize, room: &Room, lang: &str) -> Output {
    let deg = day.unit.trim_start_matches('°').chars().next().map_or("°".into(), |c| format!("°{c}"));
    let max_cols = ((room.width_mm / 11.0) as usize).max(1);
    let step = step.max(day.hours.len().div_ceil(max_cols));
    let hours: Vec<&Hour> = day.hours.iter().step_by(step).collect();
    let bar_em = if room.height_mm < 45.0 { 0.0 } else { 3.0 };
    // Most common daytime condition makes the headline.
    let mut counts: Vec<(&str, usize)> = vec![];
    for h in day.hours.iter().filter(|h| h.time.as_str() >= "08:00" && h.time.as_str() <= "20:00") {
        match counts.iter_mut().find(|(c, _)| *c == h.condition) {
            Some((_, n)) => *n += 1,
            None => counts.push((h.condition, 1)),
        }
    }
    let headline = counts.iter().max_by_key(|(_, n)| *n).map_or("—", |(c, _)| c);
    let rain = day.hours.iter().map(|h| h.precip).max().unwrap_or(0);
    let summary = tf(
        lang,
        "{} · High {}{} · Low {}{} · Max chance of rain {}% · Sunrise {} · Sunset {}",
        &[&t(lang, headline), &round(day.max), &deg, &round(day.min), &deg, &rain, &day.sunrise, &day.sunset],
    );

    let span = (day.max - day.min).max(1.0);
    let cells = |f: &dyn Fn(&Hour) -> String| {
        hours.iter().map(|h| format!("[{}]", f(h))).collect::<Vec<_>>().join(", ")
    };
    let typst = format!(
        "#grid(columns: (auto, 1fr), column-gutter: 1em, align: horizon,\n\
         text(size: 22pt, weight: \"bold\", {place}),\n\
         text(size: 10.5pt, style: \"italic\", {summary}))\n\
         #v(0.4em)\n\
         #table(columns: {n}, stroke: none, align: center + bottom, inset: (x: 2pt, y: 3pt),\n\
           table.hline(stroke: 0.4pt + muted),\n\
           {time},\n\
           {bars},\n\
           {temp},\n\
           {rain},\n\
           {cond},\n\
           table.hline(stroke: 0.4pt + muted))",
        place = text(place),
        summary = text(&summary),
        n = hours.len().max(1),
        time = cells(&|h| format!("#text(size: 8pt, weight: \"bold\", {})", text(&h.time))),
        bars = cells(&|h| format!(
            "#box(width: 60%, height: {:.1}em, fill: accent)",
            0.4 + bar_em * (h.temp - day.min) / span
        )),
        temp = cells(&|h| format!(
            "#text(size: 11pt, weight: \"bold\", {})",
            text(&format!("{}{deg}", round(h.temp)))
        )),
        rain = cells(&|h| format!("#text(size: 8pt, {})", text(&format!("☂ {}%", h.precip)))),
        cond = cells(&|h| format!("#text(size: 7pt, fill: muted, {})", text(t(lang, h.condition)))),
    );
    Output { typst, digest: format!("Weather in {place}: {summary}") }
}

#[cfg(test)]
pub(crate) fn oversized(room: &crate::slot::Room) -> String {
    let hours: Vec<Hour> = (0..24)
        .map(|h| Hour { time: format!("{h:02}:00"), temp: h as f64, precip: 90, condition: "Thunderstorm" })
        .collect();
    let day = Day {
        min: 0.0,
        max: 23.0,
        unit: "°C".into(),
        sunrise: "08:00".into(),
        sunset: "18:00".into(),
        hours,
    };
    render(&super::long(30), &day, 1, room, "en").typst
}

/// The recorded forecast, for the sample issue in `docs/`.
#[cfg(test)]
pub(crate) fn sample(room: &crate::slot::Room) -> String {
    let day = parse(include_str!("../../tests/fixtures/open-meteo.json")).unwrap();
    render("Springfield", &day, 2, room, "en").typst
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/open-meteo.json");

    #[test]
    fn parses_fixture() {
        let day = parse(FIXTURE).unwrap();
        assert_eq!((day.min, day.max), (3.1, 12.4));
        assert_eq!(day.unit, "°C");
        assert_eq!((day.sunrise.as_str(), day.sunset.as_str()), ("08:33", "17:52"));
        assert_eq!(day.hours.len(), 24);
        assert_eq!(day.hours[0], Hour { time: "00:00".into(), temp: 4.2, precip: 0, condition: "Clear" });
        assert_eq!(day.hours[14], Hour { time: "14:00".into(), temp: 12.4, precip: 65, condition: "Rain" });
    }

    #[test]
    fn missing_hour_values_are_skipped_not_fatal() {
        let mut v: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
        v["hourly"]["temperature_2m"][0] = serde_json::Value::Null;
        let json = v.to_string();
        assert_eq!(parse(&json).unwrap().hours.len(), 23);
    }

    #[test]
    fn no_negative_zero() {
        assert_eq!(format!("{}", round(-0.4)), "0");
        assert_eq!(round(-2.6), -3);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse("{\"error\": true, \"reason\": \"bad\"}").is_err());
    }

    #[test]
    fn renders_summary() {
        let out = render("Exampleville", &parse(FIXTURE).unwrap(), 3, &super::super::full_room(), "en");
        assert!(out.digest.contains("High 12°C · Low 3°C"), "{}", out.digest);
        assert!(out.typst.contains("table(columns: 8"));
        let es = render("Exampleville", &parse(FIXTURE).unwrap(), 3, &super::super::full_room(), "es");
        assert!(es.digest.contains("Máx. 12°C · Mín. 3°C"), "{}", es.digest);
    }

    #[test]
    fn place_search_asks_for_the_publication_language() {
        let url = geocode_request(&reqwest::Client::new(), " Springfield ", "es")
            .build()
            .unwrap()
            .url()
            .to_string();
        assert!(url.ends_with("?name=Springfield&count=1&language=es"), "{url}");
    }
}
