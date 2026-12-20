use super::{Ctx, Field, FieldKind, Output, Widget, fit_with, get_int, text};
use crate::i18n::{t, tf};
use crate::slot::{Size, Slot, Width};
use anyhow::{Context, Result};
use async_trait::async_trait;
use chrono::{Datelike, NaiveDate};
use serde::Deserialize;
use std::time::Duration;

/// Languages that serve Wikipedia's "On this day" feed.
const LANGUAGES: &[&str] = &["en", "de", "fr", "es", "it", "pt", "sv", "ru", "uk", "tr", "ar", "bs", "zh"];
const TIMEOUT: Duration = Duration::from_secs(20);
/// Wikimedia asks API clients for a descriptive User-Agent with a way to reach the project.
const USER_AGENT: &str =
    concat!("daily-printed/", env!("CARGO_PKG_VERSION"), " (", env!("CARGO_PKG_REPOSITORY"), ")");
/// People shown per list (births, deaths).
const PEOPLE: usize = 3;

pub struct OnThisDay;

#[async_trait]
impl Widget for OnThisDay {
    fn id(&self) -> &'static str {
        "onthisday"
    }
    fn name(&self) -> &'static str {
        "On this day"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Third, Width::Full)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "On this day"),
            Field::new("events", "Number of events", FieldKind::Number, 5),
            Field::new("births", "Include births", FieldKind::Bool, true),
            Field::new("deaths", "Include deaths", FieldKind::Bool, true),
            Field::new("quote", "Include a quote of the day", FieldKind::Bool, true),
        ]
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let flag = |k: &str| s.get(k).and_then(|v| v.as_bool()).unwrap_or(true);
        let today = chrono::Local::now().date_naive();
        let res = ctx
            .http
            .get(feed_url(ctx.lang, today))
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .timeout(TIMEOUT)
            .send()
            .await?
            .error_for_status()?;
        let feed = parse(&res.text().await?)?;
        let events = (get_int(s, "events").clamp(1, 15) as usize).min(ctx.room.items(2, 1));
        let day = select(feed, events, flag("births"), flag("deaths"));
        if day.events.is_empty() && day.births.is_empty() && day.deaths.is_empty() {
            anyhow::bail!("Wikipedia has no entries for today");
        }
        let wide = ctx.room.columns(2) > 1;
        Ok(render(&day, flag("quote").then(|| quote(today, ctx.lang)), wide, ctx.lang))
    }
}

/// The feed in the publication language, or the English one when Wikipedia has none for it.
fn feed_url(lang: &str, day: NaiveDate) -> String {
    let lang = crate::i18n::language(lang).code;
    let wiki = LANGUAGES.iter().find(|l| **l == lang).unwrap_or(&"en");
    format!("https://{wiki}.wikipedia.org/api/rest_v1/feed/onthisday/all/{:02}/{:02}", day.month(), day.day())
}

#[derive(Debug, Deserialize, Default)]
pub struct Feed {
    #[serde(default)]
    selected: Vec<Entry>,
    #[serde(default)]
    events: Vec<Entry>,
    #[serde(default)]
    births: Vec<Entry>,
    #[serde(default)]
    deaths: Vec<Entry>,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
pub struct Entry {
    /// Missing on some malformed items; those are dropped.
    #[serde(default)]
    text: String,
    year: Option<i64>,
}

/// Parse a `feed/onthisday/all` response (see `tests/fixtures/onthisday.json`).
pub fn parse(json: &str) -> Result<Feed> {
    serde_json::from_str(json).context("unexpected Wikipedia response")
}

#[derive(Debug, PartialEq)]
pub struct Day {
    pub events: Vec<Entry>,
    pub births: Vec<Entry>,
    pub deaths: Vec<Entry>,
}

/// Editor-selected events first, then the rest, oldest first. People are sampled across the
/// list (it is sorted by year) so one issue mixes eras instead of only recent celebrities.
pub fn select(feed: Feed, events: usize, births: bool, deaths: bool) -> Day {
    let ok = |e: &Entry| e.year.is_some() && !e.text.trim().is_empty();
    let mut ev: Vec<Entry> = vec![];
    for e in feed.selected.into_iter().chain(feed.events).filter(ok) {
        if ev.len() < events && !ev.iter().any(|x| x.text == e.text) {
            ev.push(e);
        }
    }
    let people = |list: Vec<Entry>, on: bool| {
        if !on {
            return vec![];
        }
        let list: Vec<Entry> = list.into_iter().filter(ok).collect();
        let n = PEOPLE.min(list.len());
        by_year((0..n).map(|i| list[i * list.len() / n].clone()).collect())
    };
    Day { events: by_year(ev), births: people(feed.births, births), deaths: people(feed.deaths, deaths) }
}

fn by_year(mut v: Vec<Entry>) -> Vec<Entry> {
    v.sort_by_key(|e| e.year);
    v
}

fn year(e: &Entry, lang: &str) -> String {
    match e.year.unwrap_or_default() {
        y if y < 0 => tf(lang, "{} BC", &[&-y]),
        y => y.to_string(),
    }
}

/// Public-domain quotes (authors dead for well over a century), one per day.
const QUOTES: &[(&str, &str)] = &[
    ("Well done is better than well said.", "Benjamin Franklin"),
    ("Lost time is never found again.", "Benjamin Franklin"),
    ("Little strokes fell great oaks.", "Benjamin Franklin"),
    ("If you would be loved, love and be lovable.", "Benjamin Franklin"),
    ("Always do right. This will gratify some people and astonish the rest.", "Mark Twain"),
    ("Courage is resistance to fear, mastery of fear — not absence of fear.", "Mark Twain"),
    ("Few things are harder to put up with than the annoyance of a good example.", "Mark Twain"),
    ("Experience is the name every one gives to their mistakes.", "Oscar Wilde"),
    ("To live is the rarest thing in the world. Most people exist, that is all.", "Oscar Wilde"),
    ("The only way to get rid of a temptation is to yield to it.", "Oscar Wilde"),
    ("To be great is to be misunderstood.", "Ralph Waldo Emerson"),
    ("Nothing can bring you peace but yourself.", "Ralph Waldo Emerson"),
    ("Self-trust is the first secret of success.", "Ralph Waldo Emerson"),
    ("Our life is frittered away by detail. Simplify, simplify.", "Henry David Thoreau"),
    ("I went to the woods because I wished to live deliberately.", "Henry David Thoreau"),
    ("Brevity is the soul of wit.", "William Shakespeare"),
    ("There is nothing either good or bad, but thinking makes it so.", "William Shakespeare"),
    ("Hope is the thing with feathers that perches in the soul.", "Emily Dickinson"),
    ("There is no charm equal to tenderness of heart.", "Jane Austen"),
    ("Do I contradict myself? Very well then I contradict myself.", "Walt Whitman"),
    ("These are the times that try men's souls.", "Thomas Paine"),
    ("Reading is to the mind what exercise is to the body.", "Richard Steele"),
    ("Hope springs eternal in the human breast.", "Alexander Pope"),
    ("To err is human, to forgive divine.", "Alexander Pope"),
    ("It was the best of times, it was the worst of times.", "Charles Dickens"),
    (
        "The world is a looking-glass, and gives back to every man the reflection of his own face.",
        "William Makepeace Thackeray",
    ),
    ("A merry heart doeth good like a medicine.", "Proverbs 17:22"),
];

/// Spanish public-domain quotes, for a Spanish issue.
const QUOTES_ES: &[(&str, &str)] = &[
    ("El que lee mucho y anda mucho, ve mucho y sabe mucho.", "Miguel de Cervantes"),
    ("La pluma es la lengua del alma.", "Miguel de Cervantes"),
    ("Donde una puerta se cierra, otra se abre.", "Miguel de Cervantes"),
    (
        "La libertad, Sancho, es uno de los más preciosos dones que a los hombres dieron los cielos.",
        "Miguel de Cervantes",
    ),
    ("Dime con quién andas, decirte he quién eres.", "Miguel de Cervantes"),
    ("Poderoso caballero es don Dinero.", "Francisco de Quevedo"),
    ("Lo bueno, si breve, dos veces bueno.", "Baltasar Gracián"),
    ("¿Qué es la vida? Un frenesí. ¿Qué es la vida? Una ilusión.", "Pedro Calderón de la Barca"),
    ("Que toda la vida es sueño, y los sueños, sueños son.", "Pedro Calderón de la Barca"),
    ("Volverán las oscuras golondrinas en tu balcón sus nidos a colgar.", "Gustavo Adolfo Bécquer"),
    ("Ande yo caliente, y ríase la gente.", "Luis de Góngora"),
    ("Nuestras vidas son los ríos que van a dar en la mar, que es el morir.", "Jorge Manrique"),
    ("Hombres necios que acusáis a la mujer sin razón.", "Sor Juana Inés de la Cruz"),
];

/// The same quote all day, a different one the next day. Quotes in the publication language
/// when there is a list for it, else in English.
pub fn quote(date: NaiveDate, lang: &str) -> (&'static str, &'static str) {
    let list = match crate::i18n::language(lang).code {
        "es" => QUOTES_ES,
        _ => QUOTES,
    };
    list[date.num_days_from_ce().unsigned_abs() as usize % list.len()]
}

/// Events and people as fitted lists (side by side when the slot is wide), the quote under them.
fn render(day: &Day, quote: Option<(&str, &str)>, wide: bool, lang: &str) -> Output {
    let rows = |list: &[Entry], size: &str| -> Vec<String> {
        list.iter()
            .map(|e| {
                format!(
                    "grid(columns: (3.4em, 1fr), column-gutter: 0.5em, text(size: {size}, weight: \"bold\", {}), text(size: {size}, {}))",
                    text(&year(e, lang)),
                    text(&e.text)
                )
            })
            .collect()
    };
    let events = rows(&day.events, "9.5pt");
    let mut people = vec![];
    for (label, l) in [("Born", &day.births), ("Died", &day.deaths)] {
        if !l.is_empty() {
            people.push(format!("kicker({})", text(t(lang, label))));
            people.extend(rows(l, "8.5pt"));
        }
    }
    let list = |items: &[String]| {
        fit_with(items, 1, items.len(), "spacing: 0.55em").trim_start_matches('#').trim().to_string()
    };
    let lists = if people.is_empty() {
        list(&events)
    } else if events.is_empty() {
        list(&people)
    } else if wide {
        format!("grid(columns: (2fr, 1fr), column-gutter: 1.4em, {}, {})", list(&events), list(&people))
    } else {
        list(&[events, people].concat())
    };
    let quote_box = quote.map_or("none".into(), |(q, author)| {
        format!(
            "{{ v(0.3em); line(length: 100%, stroke: 0.4pt + muted); \
             align(center, block(width: 85%, {{ text(size: 11pt, style: \"italic\", {}); \
             linebreak(); text(size: 8pt, fill: muted, {}) }})) }}",
            text(&format!("“{q}”")),
            text(&format!("— {author}"))
        )
    });
    // The lists take what the quote leaves.
    let typst = format!("#grid(rows: (1fr, auto), {lists}, {quote_box})\n");
    let digest_list = |label: &str, l: &[Entry]| {
        l.iter().map(|e| format!("- {label}{}: {}\n", year(e, "en"), e.text)).collect::<String>()
    };
    let mut digest = format!(
        "On this day:\n{}{}{}",
        digest_list("", &day.events),
        digest_list("born ", &day.births),
        digest_list("died ", &day.deaths)
    );
    if let Some((q, author)) = quote {
        digest += &format!("Quote of the day: \"{q}\" ({author})\n");
    }
    Output { typst, digest }
}

#[cfg(test)]
pub(crate) fn oversized(room: &crate::slot::Room) -> String {
    let e = |i: i64| Entry { text: super::long(50), year: Some(1000 + i) };
    let day = Day {
        events: (0..80).map(e).collect(),
        births: (0..60).map(e).collect(),
        deaths: (0..60).map(e).collect(),
    };
    render(&day, Some((&super::long(80), "Someone")), room.columns(2) > 1, "en").typst
}

/// The recorded feed, for the sample issue in `docs/`.
#[cfg(test)]
pub(crate) fn sample(room: &crate::slot::Room) -> String {
    let day = select(parse(include_str!("../../tests/fixtures/onthisday.json")).unwrap(), 6, true, false);
    render(&day, None, room.columns(2) > 1, "en").typst
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/onthisday.json");

    fn years(l: &[Entry]) -> Vec<i64> {
        l.iter().map(|e| e.year.unwrap()).collect()
    }

    #[test]
    fn selected_first_deduped_and_sorted() {
        let day = select(parse(FIXTURE).unwrap(), 3, true, true);
        // Both selected, then the first new regular event; the duplicate and the text-less one skipped.
        assert_eq!(years(&day.events), vec![1607, 1871, 1998]);
        let day = select(parse(FIXTURE).unwrap(), 10, true, true);
        assert_eq!(years(&day.events), vec![-44, 1607, 1871, 1998, 2005]);
    }

    #[test]
    fn people_are_spread_across_eras_and_optional() {
        let day = select(parse(FIXTURE).unwrap(), 5, true, true);
        assert_eq!(years(&day.births), vec![1840, 1950, 1990]);
        assert_eq!(years(&day.deaths), vec![1980]);
        let day = select(parse(FIXTURE).unwrap(), 5, false, false);
        assert!(day.births.is_empty() && day.deaths.is_empty());
    }

    #[test]
    fn missing_lists_and_garbage() {
        let day = select(parse(r#"{"births": []}"#).unwrap(), 5, true, true);
        assert_eq!(day, Day { events: vec![], births: vec![], deaths: vec![] });
        assert!(parse(r#"{"events": "nope"}"#).is_err());
        assert!(parse("<html>").is_err());
    }

    #[test]
    fn quote_is_stable_per_date() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 19).unwrap();
        assert_eq!(quote(d, "en"), quote(d, "en"));
        assert_ne!(quote(d, "en"), quote(d.succ_opt().unwrap(), "en"));
    }

    #[test]
    fn renders_bc_years_and_escapes_text() {
        let mut feed = parse(FIXTURE).unwrap();
        feed.events[1].text = "A \"quoted\" #hash".into();
        let out = render(&select(feed, 10, true, true), Some(("Q.", "A")), true, "en");
        assert!(out.typst.contains(r#""44 BC""#), "{}", out.typst);
        assert!(out.typst.contains(r#""A \"quoted\" #hash""#));
        assert!(out.typst.contains("kicker(\"Born\")") && out.typst.contains("kicker(\"Died\")"));
        assert!(out.digest.contains("- born 1840: Cy Placeholder"), "{}", out.digest);
        assert!(out.digest.contains("Quote of the day: \"Q.\" (A)"));
        let out = render(&select(parse(FIXTURE).unwrap(), 2, false, false), None, true, "en");
        assert!(!out.typst.contains("kicker") && !out.typst.contains("line("));
    }

    #[test]
    fn spanish_issue_reads_spanish_wikipedia_and_labels() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        assert_eq!(feed_url("es", day), "https://es.wikipedia.org/api/rest_v1/feed/onthisday/all/12/09");
        assert_eq!(feed_url("en", day), "https://en.wikipedia.org/api/rest_v1/feed/onthisday/all/12/09");
        let out =
            render(&select(parse(FIXTURE).unwrap(), 10, true, true), Some(quote(day, "es")), true, "es");
        assert!(out.typst.contains(r#""44 a. C.""#), "{}", out.typst);
        assert!(
            out.typst.contains("kicker(\"Nacimientos\")") && out.typst.contains("kicker(\"Defunciones\")")
        );
        assert!(QUOTES_ES.contains(&quote(day, "es-ES")) && QUOTES.contains(&quote(day, "xx")));
    }

    #[test]
    fn snippet_compiles() {
        let out = render(
            &select(parse(FIXTURE).unwrap(), 5, true, true),
            Some(quote(NaiveDate::MIN, "en")),
            true,
            "en",
        );
        let mut ed = crate::render::sample(&out.typst, Slot::PAGE);
        assert!(crate::render::issue_pdf(&mut ed).unwrap().starts_with(b"%PDF"));
        let src = crate::render::source(&ed);
        assert!(!src.contains("unavailable(\""), "{src}");
    }
}
