//! Trivia: one quiz question per issue about the configured topics. Written by the LLM in the
//! publication language, or taken from the free Open Trivia DB (English only) in plain mode. The
//! last questions are kept in `<publication dir>/trivia.json`, to avoid repeats, to reprint the
//! same question for the rest of the day and to reveal yesterday's answer.

use super::{Ctx, Field, FieldKind, Output, Widget, get_str, text};
use crate::i18n::{self, t, tf};
use crate::llm::Llm;
use crate::slot::{Size, Slot, Width};
use anyhow::{Context, Result, anyhow, bail, ensure};
use async_trait::async_trait;
use base64::Engine;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

pub struct Trivia;

const DIFFICULTIES: &[&str] = &["easy", "medium", "hard"];
const FORMATS: &[&str] = &["multiple-choice", "open"];
const REVEALS: &[&str] = &["upside-down", "next-issue"];
/// Questions kept per publication.
const KEEP: usize = 60;
const FILE: &str = "trivia.json";
const LETTERS: [&str; 4] = ["A", "B", "C", "D"];

#[async_trait]
impl Widget for Trivia {
    fn id(&self) -> &'static str {
        "trivia"
    }
    fn name(&self) -> &'static str {
        "Trivia"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Third, Width::Half)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Trivia"),
            Field::new(
                "topics",
                "Topics, comma separated (without an LLM, questions come from Open Trivia DB, in English only)",
                FieldKind::Text,
                "history, biology, mathematics, statistics",
            ),
            Field::new("difficulty", "Difficulty", FieldKind::Select(DIFFICULTIES), "medium"),
            Field::new("format", "Format", FieldKind::Select(FORMATS), "multiple-choice"),
            Field::new(
                "reveal",
                "Answer: upside down at the bottom, or in the next issue",
                FieldKind::Select(REVEALS),
                "upside-down",
            ),
        ]
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let today = chrono::Local::now().date_naive();
        let topics: Vec<&str> =
            get_str(s, "topics").split(',').map(str::trim).filter(|t| !t.is_empty()).collect();
        let (difficulty, multiple) = (get_str(s, "difficulty"), get_str(s, "format") != "open");
        let key = format!("{}|{difficulty}|{multiple}", topics.join(",").to_lowercase());
        let store = ctx.dir.map(|d| d.join(FILE));
        let history = store.as_deref().map(load).unwrap_or_default();
        let mine: Vec<&Question> = history.iter().filter(|q| q.key == key).collect();
        let q = match mine.iter().rev().find(|q| q.date == today.to_string()) {
            // Same question all day: a preview and the print agree, and the LLM is asked once.
            Some(q) => (*q).clone(),
            None => {
                let topic = next_topic(&topics, mine.last().map(|q| q.topic.as_str()));
                let seen: Vec<&str> = history.iter().map(|q| q.question.as_str()).collect();
                let mut q = ask(ctx, topic, difficulty, multiple, &seen).await?;
                q.key = key.clone();
                q.date = today.to_string();
                if let Some(path) = &store {
                    if let Err(e) = save(path, &q) {
                        eprintln!("trivia: could not save {}: {e:#}", path.display());
                    }
                }
                q
            }
        };
        let prev = mine.iter().rev().find(|p| p.date < q.date).copied();
        let reveal =
            if get_str(s, "reveal") == "next-issue" { Reveal::NextIssue(prev) } else { Reveal::UpsideDown };
        Ok(render(&q, reveal, today, ctx.room.columns(2) > 1, ctx.lang))
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Question {
    /// Day it was printed, `YYYY-MM-DD`.
    #[serde(default)]
    date: String,
    /// Which section settings asked for it (topics, difficulty, format), so two Trivia sections
    /// each keep their own question and answer.
    #[serde(default)]
    key: String,
    topic: String,
    question: String,
    /// Empty for an open question.
    #[serde(default)]
    options: Vec<String>,
    answer: String,
    #[serde(default)]
    explanation: String,
    /// "Open Trivia DB" when it did not come from the LLM.
    #[serde(default)]
    source: String,
}

/// The topic after `last` in `topics`, cycling; the first one to start or when `last` was removed.
fn next_topic<'a>(topics: &[&'a str], last: Option<&str>) -> &'a str {
    let Some(first) = topics.first() else { return "general knowledge" };
    match last.and_then(|l| topics.iter().position(|t| t.eq_ignore_ascii_case(l))) {
        Some(i) => topics[(i + 1) % topics.len()],
        None => first,
    }
}

/// From the LLM when there is one (two tries), else, or when it fails, from Open Trivia DB.
async fn ask(
    ctx: &Ctx<'_>,
    topic: &str,
    difficulty: &str,
    multiple: bool,
    seen: &[&str],
) -> Result<Question> {
    let mut llm_err = None;
    if let Some(llm) = ctx.llm {
        for _ in 0..2 {
            match from_llm(llm, topic, difficulty, multiple, seen, ctx.lang).await {
                Ok(q) => return Ok(q),
                Err(e) => llm_err = Some(e),
            }
        }
    }
    match from_opentdb(ctx.http, topic, difficulty, multiple, seen).await {
        Ok(q) => Ok(q),
        Err(e) => match llm_err {
            Some(l) => bail!("no question: the LLM failed ({l:#}) and so did Open Trivia DB ({e:#})"),
            None => bail!("no question from Open Trivia DB: {e:#}"),
        },
    }
}

fn system(topic: &str, difficulty: &str, multiple: bool, seen: &[&str], lang: &str) -> String {
    let format = if multiple {
        "four short options (under 8 words each), exactly one correct; `answer` repeats the correct option word for word"
    } else {
        "no options (an empty list), an open question with a short answer of a few words"
    };
    let mut s = format!(
        "You write the daily trivia question of a printed newspaper. Ask one factual question about \
         {topic}, at {difficulty} difficulty, whose answer is verifiable and not open to debate. Keep \
         the question under 35 words, with {format}. The explanation is one or two sentences saying \
         why the answer is right. Reply with only a JSON object: {{\"question\": \"…\", \"options\": \
         [\"…\"], \"answer\": \"…\", \"explanation\": \"…\"}}."
    );
    if !seen.is_empty() {
        s += " Do not ask any of these again:\n";
        for q in seen.iter().rev().take(KEEP) {
            s += &format!("- {q}\n");
        }
    }
    s + &i18n::write_in(lang)
}

async fn from_llm(
    llm: &dyn Llm,
    topic: &str,
    difficulty: &str,
    multiple: bool,
    seen: &[&str],
    lang: &str,
) -> Result<Question> {
    let reply = llm
        .complete(&system(topic, difficulty, multiple, seen, lang), &format!("Topic: {topic}"), 700)
        .await?;
    let mut q = parse_llm(&reply, multiple)?;
    ensure!(!is_seen(&q.question, seen), "the LLM repeated an old question");
    q.topic = topic.to_string();
    shuffle(&mut q);
    Ok(q)
}

/// The JSON object in an LLM reply (models like to wrap it in prose or a code fence).
pub fn parse_llm(reply: &str, multiple: bool) -> Result<Question> {
    #[derive(Deserialize)]
    struct Raw {
        question: String,
        #[serde(default)]
        options: Vec<String>,
        answer: String,
        #[serde(default)]
        explanation: String,
    }
    let json = reply
        .find('{')
        .zip(reply.rfind('}'))
        .map(|(a, b)| &reply[a..=b])
        .context("no JSON in the LLM reply")?;
    let r: Raw = serde_json::from_str(json).context("unexpected JSON in the LLM reply")?;
    let tidy = |s: String| s.trim().to_string();
    let q = Question {
        question: tidy(r.question),
        options: if multiple { r.options.into_iter().map(tidy).collect() } else { vec![] },
        answer: tidy(r.answer),
        explanation: tidy(r.explanation),
        ..Default::default()
    };
    ensure!(!q.question.is_empty() && !q.answer.is_empty(), "the LLM left the question or the answer empty");
    if multiple {
        ensure!(q.options.len() == 4, "the LLM gave {} options instead of 4", q.options.len());
        ensure!(q.options.contains(&q.answer), "the LLM's answer is not one of its options");
    }
    Ok(q)
}

fn is_seen(question: &str, seen: &[&str]) -> bool {
    let norm = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let q = norm(question);
    seen.iter().any(|s| norm(s) == q)
}

/// Put the right option in a place that depends on the question, so it is not always A.
fn shuffle(q: &mut Question) {
    let Some(i) = q.options.iter().position(|o| *o == q.answer) else { return };
    let right = q.options.remove(i);
    let at = q.question.bytes().map(usize::from).sum::<usize>() % (q.options.len() + 1);
    q.options.insert(at, right);
}

/// Open Trivia DB category for a free-text topic (English or Spanish), General Knowledge when
/// nothing matches. The first word stem that starts a word of the topic wins.
pub fn category(topic: &str) -> u32 {
    const MAP: &[(&[&str], u32)] = &[
        (&["comput", "informát", "program", "software", "artificial"], 18),
        (&["math", "matem", "statist", "estadíst", "probab", "geomet", "álgebra", "algebra", "number"], 19),
        (
            &[
                "biolog", "chemi", "quím", "physic", "físic", "scien", "cienc", "astro", "nature", "natural",
                "medic",
            ],
            17,
        ),
        (&["animal", "zoolog", "wildlife", "fauna"], 27),
        (&["histor", "ancient", "war", "guerra"], 23),
        (&["geogra", "countr", "país", "capital", "map"], 22),
        (&["myth", "mitolog"], 20),
        (&["polit"], 24),
        (&["art", "arte", "paint", "pintur"], 25),
        (&["book", "libro", "literat", "novel"], 10),
        (&["film", "movie", "cine", "pelíc"], 11),
        (&["music", "músic"], 12),
        (&["tv", "televis"], 14),
        (&["video", "game", "videojueg"], 15),
        (&["sport", "deport", "fútbol", "football"], 21),
        (&["vehic", "car", "coche"], 28),
    ];
    let words: Vec<String> =
        topic.to_lowercase().split(|c: char| !c.is_alphanumeric()).map(String::from).collect();
    MAP.iter()
        .find(|(stems, _)| stems.iter().any(|s| words.iter().any(|w| w.starts_with(s))))
        .map_or(9, |(_, id)| *id)
}

async fn from_opentdb(
    http: &reqwest::Client,
    topic: &str,
    difficulty: &str,
    multiple: bool,
    seen: &[&str],
) -> Result<Question> {
    let mut url = format!(
        "https://opentdb.com/api.php?amount=20&type=multiple&encode=base64&category={}",
        category(topic)
    );
    if DIFFICULTIES.contains(&difficulty) {
        url += &format!("&difficulty={difficulty}");
    }
    let body =
        http.get(url).timeout(Duration::from_secs(20)).send().await?.error_for_status()?.text().await?;
    pick(parse_opentdb(&body)?, topic, multiple, seen).context("no new question in this category")
}

#[derive(Debug, Deserialize)]
pub struct Tdb {
    question: String,
    correct_answer: String,
    incorrect_answers: Vec<String>,
}

/// Parse an `api.php?encode=base64` response (see `tests/fixtures/opentdb.json`).
pub fn parse_opentdb(json: &str) -> Result<Vec<Tdb>> {
    #[derive(Deserialize)]
    struct Res {
        response_code: u8,
        #[serde(default)]
        results: Vec<Tdb>,
    }
    let r: Res = serde_json::from_str(json).context("unexpected Open Trivia DB response")?;
    match r.response_code {
        0 => {}
        1 => bail!("Open Trivia DB has no questions for this topic and difficulty"),
        5 => bail!("Open Trivia DB is rate limited, try again in a few seconds"),
        c => bail!("Open Trivia DB answered with code {c}"),
    }
    let b64 = |s: &str| -> Result<String> {
        let raw = base64::engine::general_purpose::STANDARD.decode(s)?;
        Ok(String::from_utf8(raw)?)
    };
    r.results
        .into_iter()
        .map(|t| {
            Ok(Tdb {
                question: b64(&t.question)?,
                correct_answer: b64(&t.correct_answer)?,
                incorrect_answers: t.incorrect_answers.iter().map(|a| b64(a)).collect::<Result<_>>()?,
            })
        })
        .collect::<Result<_>>()
        .map_err(|e: anyhow::Error| anyhow!("bad text from Open Trivia DB: {e}"))
}

/// The first question not asked before; for an open question, one that does not lean on its options.
pub fn pick(list: Vec<Tdb>, topic: &str, multiple: bool, seen: &[&str]) -> Option<Question> {
    let leans = |q: &str| {
        let q = q.to_lowercase();
        ["which of these", "which of the following", "which one of these", "not "]
            .iter()
            .any(|p| q.contains(p))
    };
    let t = list.into_iter().find(|t| !is_seen(&t.question, seen) && (multiple || !leans(&t.question)))?;
    let mut q = Question {
        topic: topic.to_string(),
        question: t.question,
        options: if multiple {
            [vec![t.correct_answer.clone()], t.incorrect_answers].concat()
        } else {
            vec![]
        },
        answer: t.correct_answer,
        source: "Open Trivia DB".into(),
        ..Default::default()
    };
    shuffle(&mut q);
    Some(q)
}

/// The kept questions, oldest first; none when the file is missing or unreadable.
fn load(path: &Path) -> Vec<Question> {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Add `q` and keep the last [`KEEP`] questions. Written to a temporary file and renamed, so a crash
/// never leaves half a file.
/// ponytail: one process-wide lock; reading and writing are quick, sections only wait on each other here.
fn save(path: &Path, q: &Question) -> Result<()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load(path);
    all.push(q.clone());
    let all = &all[all.len().saturating_sub(KEEP)..];
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(all)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub enum Reveal<'a> {
    /// Today's answer, upside down at the bottom of the section.
    UpsideDown,
    /// The answer to the previous question of this section, if there was one.
    NextIssue(Option<&'a Question>),
}

/// The answer line: "B) 90", or the answer alone for an open question.
fn answer_of(q: &Question) -> String {
    match q.options.iter().position(|o| *o == q.answer) {
        Some(i) => format!("{}) {}", LETTERS[i], q.answer),
        None => q.answer.clone(),
    }
}

/// Question and options at the top, the answer at the bottom, shrunk until everything fits the
/// slot (the explanation goes first if even the smallest size doesn't).
pub fn render(q: &Question, reveal: Reveal, today: NaiveDate, wide: bool, lang: &str) -> Output {
    let kicker = text(&format!("{} · {}", q.topic, t(lang, difficulty_of(q))));
    let options = if q.options.is_empty() {
        format!("text(fill: muted, {})", text(&format!("{} ______________________", t(lang, "Your answer:"))))
    } else {
        let cells: Vec<String> = q
            .options
            .iter()
            .zip(LETTERS)
            .map(|(o, l)| format!("[#text(weight: \"bold\", {}) #{}]", text(&format!("{l})")), text(o)))
            .collect();
        format!(
            "grid(columns: {}, column-gutter: 1.2em, row-gutter: 0.6em, {})",
            if wide { "(1fr, 1fr)" } else { "(1fr,)" },
            cells.join(", ")
        )
    };
    let source = if q.source.is_empty() {
        "none".to_string()
    } else {
        format!("text(size: 0.8em, fill: muted, {})", text(&q.source))
    };
    let top = format!(
        "{{ kicker({kicker}); v(0.3em); text(size: 1.15em, weight: \"bold\", {}); v(0.5em); {options} }}",
        text(&q.question)
    );
    let answer_block = |label: &str, a: &Question| {
        let expl = text(&a.explanation);
        format!(
            "block(width: 100%, {{ set text(size: 0.85em); set par(justify: false); \
             text(weight: \"bold\", {}); h(0.3em); {}; \
             if full and {expl} != \"\" {{ h(0.3em); text(fill: muted, {expl}) }} }})",
            text(&format!("{label}:")),
            text(&answer_of(a)),
        )
    };
    let bottom = match reveal {
        Reveal::UpsideDown => format!("rotate(180deg, {})", answer_block(t(lang, "Answer"), q)),
        Reveal::NextIssue(None) => "none".into(),
        Reveal::NextIssue(Some(p)) => {
            let label = match NaiveDate::parse_from_str(&p.date, "%Y-%m-%d") {
                Ok(d) if today.pred_opt() == Some(d) => t(lang, "Yesterday's answer").to_string(),
                Ok(d) => tf(lang, "Answer from {}", &[&i18n::date(lang, d.into(), "%-d %B")]),
                Err(_) => t(lang, "Previous answer").to_string(),
            };
            format!(
                "{{ line(length: 100%, stroke: 0.4pt + muted); v(0.1em); \
                 text(size: 0.9em, fill: muted, {}); linebreak(); {} }}",
                text(&p.question),
                answer_block(&label, p)
            )
        }
    };
    // Tried biggest first; the first that fits is printed.
    let typst = format!(
        "#layout(size => {{\n\
         let part(s, full, body) = {{ set text(size: 9.5pt * s); body }}\n\
         let parts(s, full) = (part(s, full, {top}), part(s, full, {source}), part(s, full, {bottom}))\n\
         let fits(s, full) = measure(block(width: size.width, stack(spacing: 1.2em, ..parts(s, full)))).height <= size.height\n\
         let tries = ((1.0, true), (0.9, true), (0.8, true), (0.8, false), (0.7, false), (0.6, false))\n\
         let found = tries.find(((s, full)) => fits(s, full))\n\
         let (s, full) = if found == none {{ tries.last() }} else {{ found }}\n\
         let (top, source, bottom) = parts(s, full)\n\
         block(width: 100%, height: size.height, grid(rows: (auto, 1fr, auto, auto), row-gutter: 0.4em, top, none, source, bottom))\n\
         }})\n"
    );
    let mut digest = format!("Trivia ({}): {}\n", q.topic, q.question);
    if let Reveal::NextIssue(Some(p)) = reveal {
        digest += &format!("Answer to the last question: {}\n", answer_of(p));
    }
    Output { typst, digest }
}

/// The difficulty is part of the key, `topics|difficulty|multiple`.
fn difficulty_of(q: &Question) -> &str {
    q.key.split('|').nth(1).filter(|d| DIFFICULTIES.contains(d)).unwrap_or("medium")
}

#[cfg(test)]
fn sample_question(long: bool) -> Question {
    let w = |n| if long { format!(" {}", super::long(n)) } else { String::new() };
    Question {
        date: "2026-12-20".into(),
        key: "statistics|medium|true".into(),
        topic: "Statistics".into(),
        question: format!(
            "Which measure of central tendency is least affected by extreme outliers?{}",
            w(120)
        ),
        options: vec!["Mean".into(), "Median".into(), "Range".into(), format!("Standard deviation{}", w(40))],
        answer: "Median".into(),
        explanation: format!(
            "The median only depends on the middle value, so a few very large or very small values barely move it.{}",
            w(120)
        ),
        source: String::new(),
    }
}

#[cfg(test)]
pub(crate) fn oversized(room: &crate::slot::Room) -> String {
    let q = sample_question(true);
    let d = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
    render(&q, Reveal::NextIssue(Some(&q)), d, room.columns(2) > 1, "en").typst
}

/// Made-up questions, for the screenshot in `docs/widgets/`.
#[cfg(test)]
pub(crate) fn sample(room: &crate::slot::Room) -> String {
    let q = sample_question(false);
    render(&q, Reveal::UpsideDown, NaiveDate::from_ymd_opt(2026, 12, 21).unwrap(), room.columns(2) > 1, "en")
        .typst
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slot::Room;
    use crate::widgets::tests::RecordingLlm;

    const FIXTURE: &str = include_str!("../../tests/fixtures/opentdb.json");

    #[test]
    fn opentdb_base64_is_decoded_and_repeats_skipped() {
        let list = parse_opentdb(FIXTURE).unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[1].question, "In the hexadecimal system, what number comes after 9?");
        assert_eq!(list[1].correct_answer, "The Letter A");
        let seen = [
            "In the complex plane, multiplying a given function by i rotates it anti-clockwise by how many degrees?",
        ];
        let q = pick(list, "Maths", true, &seen).unwrap();
        assert!(q.question.starts_with("In the hexadecimal"));
        assert_eq!(q.options.len(), 4);
        assert!(q.options.contains(&q.answer) && q.source == "Open Trivia DB" && q.topic == "Maths");
        assert!(
            parse_opentdb(r#"{"response_code":5,"results":[]}"#)
                .unwrap_err()
                .to_string()
                .contains("rate limited")
        );
        assert!(parse_opentdb("<html>").is_err());
    }

    #[test]
    fn open_questions_have_no_options() {
        let q = pick(parse_opentdb(FIXTURE).unwrap(), "Maths", false, &[]).unwrap();
        assert!(q.options.is_empty());
        assert_eq!(answer_of(&q), "90");
    }

    #[test]
    fn topics_map_to_categories() {
        assert_eq!(category("Statistics"), 19);
        assert_eq!(category("biología marina"), 17);
        assert_eq!(category("Historia de España"), 23);
        assert_eq!(category("artificial intelligence"), 18);
        assert_eq!(category("cooking"), 9);
    }

    #[test]
    fn topics_rotate() {
        let t = ["a", "b", "c"];
        assert_eq!(next_topic(&t, None), "a");
        assert_eq!(next_topic(&t, Some("a")), "b");
        assert_eq!(next_topic(&t, Some("C")), "a");
        assert_eq!(next_topic(&t, Some("gone")), "a");
        assert_eq!(next_topic(&[], None), "general knowledge");
    }

    #[test]
    fn llm_reply_is_parsed_and_checked() {
        let reply = "Here you go:\n```json\n{\"question\": \"Q?\", \"options\": [\"a\", \"b\", \"c\", \"d\"], \"answer\": \"c\", \"explanation\": \"Because.\"}\n```";
        let q = parse_llm(reply, true).unwrap();
        assert_eq!((q.question.as_str(), q.answer.as_str(), q.explanation.as_str()), ("Q?", "c", "Because."));
        assert!(parse_llm(&reply.replace("\"c\", \"exp", "\"z\", \"exp"), true).is_err());
        assert!(parse_llm(&reply.replace(", \"d\"", ""), true).is_err());
        assert!(parse_llm(&reply.replace(", \"d\"", ""), false).unwrap().options.is_empty());
        assert!(parse_llm("no", true).is_err());
    }

    #[tokio::test]
    async fn llm_is_asked_in_the_publication_language_without_repeats() {
        let llm = RecordingLlm::default();
        assert!(from_llm(&llm, "biology", "hard", true, &["Old one?"], "es").await.is_err()); // "summary" isn't JSON
        let s = &llm.systems()[0];
        assert!(s.contains("biology") && s.contains("hard") && s.contains("- Old one?"), "{s}");
        assert!(s.ends_with("Write in Spanish."), "{s}");
    }

    #[test]
    fn store_keeps_the_last_questions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert!(load(&path).is_empty());
        for i in 0..KEEP + 5 {
            save(&path, &Question { question: format!("Q{i}"), ..sample_question(false) }).unwrap();
        }
        let all = load(&path);
        assert_eq!(all.len(), KEEP);
        assert_eq!(all[0].question, "Q5");
        assert_eq!(all.last().unwrap().question, format!("Q{}", KEEP + 4));
    }

    #[test]
    fn reveals_and_translations() {
        let q = sample_question(false);
        let d = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let up = render(&q, Reveal::UpsideDown, d, true, "es").typst;
        assert!(
            up.contains("rotate(180deg") && up.contains("\"Respuesta:\"") && up.contains("\"B) Median\""),
            "{up}"
        );
        let next = render(&q, Reveal::NextIssue(Some(&q)), d, false, "es").typst;
        assert!(next.contains("\"Respuesta de ayer:\"") && !next.contains("rotate("), "{next}");
        let older = render(&q, Reveal::NextIssue(Some(&q)), d.succ_opt().unwrap(), false, "en").typst;
        assert!(older.contains("\"Answer from 20 December:\""), "{older}");
        let first = render(&q, Reveal::NextIssue(None), d, false, "en");
        assert!(!first.typst.contains("Median") || first.typst.contains("\"Median\""));
        assert!(!first.typst.contains("Answer"), "{}", first.typst);
        assert!(first.digest.starts_with("Trivia (Statistics): Which measure"));
    }

    #[test]
    fn snippets_compile_and_fit() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        for long in [false, true] {
            let q = sample_question(long);
            let open = Question { options: vec![], ..q.clone() };
            for slot in [Slot::new(Size::Quarter, Width::Half), Slot::new(Size::Third, Width::Full)] {
                let wide = Room::new(slot, 1).columns(2) > 1;
                for (q, reveal) in [(&q, Reveal::UpsideDown), (&open, Reveal::NextIssue(Some(&q)))] {
                    let out = render(q, reveal, d, wide, "en");
                    let mut ed = crate::render::sample(&out.typst, slot);
                    assert_eq!(crate::render::page_count(&ed).unwrap(), 1);
                    assert!(crate::render::issue_pdf(&mut ed).unwrap().starts_with(b"%PDF"));
                    assert!(!crate::render::source(&ed).contains("unavailable(\""));
                }
            }
        }
    }

    /// Writes the section of `docs/widgets/trivia.png` (made-up question) to `$DOCS_SAMPLE_PDF`.
    #[test]
    #[ignore]
    fn docs_screenshot() {
        let slot = Slot::new(Size::Third, Width::Half);
        let mut ed = crate::render::sample(&sample(&Room::new(slot, 2)), slot);
        ed.pages[0][0].title = "Trivia".into();
        let pdf = crate::render::issue_pdf(&mut ed).unwrap();
        std::fs::write(std::env::var("DOCS_SAMPLE_PDF").expect("set DOCS_SAMPLE_PDF"), pdf).unwrap();
    }
}
