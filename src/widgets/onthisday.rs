use super::{Ctx, Field, FieldKind, Output, Widget, get_int, get_str, text};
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
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "On this day"),
            Field::new("language", "Wikipedia language", FieldKind::Select(LANGUAGES), "en"),
            Field::new("events", "Number of events", FieldKind::Number, 5),
            Field::new("births", "Include births", FieldKind::Bool, true),
            Field::new("deaths", "Include deaths", FieldKind::Bool, true),
            Field::new("quote", "Include a quote of the day", FieldKind::Bool, true),
        ]
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let flag = |k: &str| s.get(k).and_then(|v| v.as_bool()).unwrap_or(true);
        let today = chrono::Local::now().date_naive();
        let url = format!(
            "https://{}.wikipedia.org/api/rest_v1/feed/onthisday/all/{:02}/{:02}",
            get_str(s, "language"),
            today.month(),
            today.day()
        );
        let res = ctx
            .http
            .get(url)
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .timeout(TIMEOUT)
            .send()
            .await?
            .error_for_status()?;
        let feed = parse(&res.text().await?)?;
        let day = select(feed, get_int(s, "events").clamp(1, 15) as usize, flag("births"), flag("deaths"));
        if day.events.is_empty() && day.births.is_empty() && day.deaths.is_empty() {
            anyhow::bail!("Wikipedia has no entries for today");
        }
        Ok(render(&day, flag("quote").then(|| quote(today))))
    }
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
/// list (it is sorted by year) so one edition mixes eras instead of only recent celebrities.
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

fn year(e: &Entry) -> String {
    match e.year.unwrap_or_default() {
        y if y < 0 => format!("{} BC", -y),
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

/// The same quote all day, a different one the next day.
pub fn quote(date: NaiveDate) -> (&'static str, &'static str) {
    QUOTES[date.num_days_from_ce().unsigned_abs() as usize % QUOTES.len()]
}

fn render(day: &Day, quote: Option<(&str, &str)>) -> Output {
    let rows = |list: &[Entry], size: &str| {
        list.iter()
            .map(|e| {
                format!(
                    "text(size: {size}, weight: \"bold\", {}), text(size: {size}, {}),",
                    text(&year(e)),
                    text(&e.text)
                )
            })
            .collect::<String>()
    };
    let list = |list: &[Entry], size: &str| {
        format!(
            "#grid(columns: (auto, 1fr), column-gutter: 0.6em, row-gutter: 0.55em, {})\n",
            rows(list, size)
        )
    };
    let mut people = String::new();
    for (label, l) in [("Born", &day.births), ("Died", &day.deaths)] {
        if !l.is_empty() {
            people += &format!("#kicker({})\n#v(-0.3em)\n{}#v(0.4em)\n", text(label), list(l, "8.5pt"));
        }
    }
    let events = if day.events.is_empty() { String::new() } else { list(&day.events, "9.5pt") };
    let mut typst = if people.is_empty() {
        events
    } else {
        format!("#grid(columns: (2fr, 1fr), column-gutter: 1.4em,\n[{events}],\n[{people}])\n")
    };
    if let Some((q, author)) = quote {
        typst += &format!(
            "#v(0.3em)\n#line(length: 100%, stroke: 0.4pt + muted)\n\
             #align(center, block(width: 85%, {{ text(size: 11pt, style: \"italic\", {}); \
             linebreak(); text(size: 8pt, fill: muted, {}) }}))\n",
            text(&format!("“{q}”")),
            text(&format!("— {author}"))
        );
    }
    let digest_list = |label: &str, l: &[Entry]| {
        l.iter().map(|e| format!("- {label}{}: {}\n", year(e), e.text)).collect::<String>()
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
        assert_eq!(quote(d), quote(d));
        assert_ne!(quote(d), quote(d.succ_opt().unwrap()));
    }

    #[test]
    fn renders_bc_years_and_escapes_text() {
        let mut feed = parse(FIXTURE).unwrap();
        feed.events[1].text = "A \"quoted\" #hash".into();
        let out = render(&select(feed, 10, true, true), Some(("Q.", "A")));
        assert!(out.typst.contains(r#""44 BC""#), "{}", out.typst);
        assert!(out.typst.contains(r#""A \"quoted\" #hash""#));
        assert!(out.typst.contains("kicker(\"Born\")") && out.typst.contains("kicker(\"Died\")"));
        assert!(out.digest.contains("- born 1840: Cy Placeholder"), "{}", out.digest);
        assert!(out.digest.contains("Quote of the day: \"Q.\" (A)"));
        let out = render(&select(parse(FIXTURE).unwrap(), 2, false, false), None);
        assert!(!out.typst.contains("kicker") && !out.typst.contains("line("));
    }

    #[test]
    fn snippet_compiles() {
        let out = render(&select(parse(FIXTURE).unwrap(), 5, true, true), Some(quote(NaiveDate::MIN)));
        let mut ed = crate::render::Edition {
            title: "Test".into(),
            date: "today".into(),
            color: false,
            editorial: None,
            pages: vec![vec![crate::render::RenderedSection {
                title: "On this day".into(),
                body: Ok(out.typst),
            }]],
        };
        assert!(crate::render::edition_pdf(&mut ed).unwrap().starts_with(b"%PDF"));
        let src = crate::render::source(&ed);
        assert!(!src.contains("unavailable(\""), "{src}");
    }
}
