//! A daily writing prompt: an exercise to do by hand on the paper, with numbered ruled lines.

use super::{Ctx, Field, FieldKind, Output, Widget, get_str, text};
use crate::slot::{Size, Slot, Width};
use anyhow::Result;
use async_trait::async_trait;
use chrono::{Datelike, NaiveDate};

const MODES: &[&str] = &["rotate daily", "random", "fixed"];
/// Lines for a prompt that names no count.
const DEFAULT_COUNT: usize = 5;
const MAX_COUNT: usize = 30;

pub struct Prompt;

#[async_trait]
impl Widget for Prompt {
    fn id(&self) -> &'static str {
        "prompt"
    }
    fn name(&self) -> &'static str {
        "Daily prompt"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Third, Width::Half)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Daily prompt"),
            Field::new(
                "prompts",
                "Prompts, one per line: \"Write 5 ideas\" or \"5 | Write ideas\" (empty = built-in list)",
                FieldKind::Lines,
                "",
            ),
            Field::new("mode", "Pick", FieldKind::Select(MODES), "rotate daily"),
            Field::new(
                "invent",
                "With an agent: invent a fresh prompt in this spirit",
                FieldKind::Bool,
                false,
            ),
        ]
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let list = prompts(get_str(s, "prompts"), ctx.lang);
        let today = chrono::Local::now().date_naive();
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.subsec_nanos();
        let mut chosen = pick(&list, get_str(s, "mode"), today, nanos as usize).clone();
        let invent = s.get("invent").and_then(|v| v.as_bool()).unwrap_or(false);
        if let (true, Some(llm)) = (invent, ctx.llm) {
            match llm.complete(&system(ctx.lang), &examples(&list), 200).await {
                Ok(answer) => match answer.lines().map(parse).find(|p| !p.text.is_empty()) {
                    Some(p) => chosen = p,
                    None => {
                        eprintln!("prompt: the agent answered nothing usable, printing the list's prompt")
                    }
                },
                Err(e) => eprintln!("prompt: LLM failed, printing the list's prompt: {e:#}"),
            }
        }
        Ok(render(&chosen, ctx.room.slot.width == Width::Full))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub text: String,
    /// Ruled lines to write on.
    pub count: usize,
}

/// "5 | Write ideas" or "Write 5 ideas" (the first number in the text); no number means
/// [`DEFAULT_COUNT`]. Counts are kept between 1 and [`MAX_COUNT`].
pub fn parse(line: &str) -> Item {
    let line = line.trim();
    let (count, text) = match line.split_once('|') {
        Some((n, t)) if n.trim().parse::<usize>().is_ok() => (n.trim().parse().ok(), t.trim()),
        _ => (line.split(|c: char| !c.is_ascii_digit()).find_map(|w| w.parse().ok()), line),
    };
    Item { text: text.to_string(), count: count.unwrap_or(DEFAULT_COUNT).clamp(1, MAX_COUNT) }
}

/// The user's prompts, or the built-in ones in the publication language.
pub fn prompts(raw: &str, lang: &str) -> Vec<Item> {
    let own: Vec<Item> = raw.lines().map(parse).filter(|p| !p.text.is_empty()).collect();
    if !own.is_empty() {
        return own;
    }
    let list = match crate::i18n::language(lang).code {
        "es" => DEFAULTS_ES,
        _ => DEFAULTS,
    };
    list.iter().map(|l| parse(l)).collect()
}

/// "rotate daily" is the same all day, so the preview and the print agree; "fixed" is the first.
fn pick<'a>(list: &'a [Item], mode: &str, date: NaiveDate, random: usize) -> &'a Item {
    let i = match mode {
        "fixed" => 0,
        "random" => random,
        _ => date.num_days_from_ce().unsigned_abs() as usize,
    };
    &list[i % list.len()]
}

fn system(lang: &str) -> String {
    format!(
        "You write one daily writing exercise for a printed newspaper, to be done by hand on \
         numbered lines. Invent a fresh one in the spirit of the examples, not a copy. Answer with \
         a single line in the form \"N | prompt\", where N is the number of items to write (3 to 12), \
         nothing else.{}",
        crate::i18n::write_in(lang)
    )
}

fn examples(list: &[Item]) -> String {
    list.iter().map(|p| format!("{} | {}\n", p.count, p.text)).collect()
}

/// The prompt, then one numbered ruled line per item. The spacing fills the room (up to a
/// comfortable maximum); when the room is short, a wide slot uses two columns and then fewer
/// lines are drawn, never more than fit.
fn render(p: &Item, wide: bool) -> Output {
    let typst = format!(
        r#"#layout(size => {{
  let head = text(size: 12pt, weight: "bold", {prompt})
  let sp = 0.4em.to-absolute()
  let avail = (size.height - measure(head, width: size.width).height - sp) * 0.99
  let n = {count}
  let per = calc.max(0, calc.floor(avail / 7mm))
  let cols = if {wide} and n > per {{ 2 }} else {{ 1 }}
  let rows = calc.min(per, calc.ceil(n / cols))
  let shown = calc.min(n, rows * cols)
  let gap = if rows > 0 {{ calc.min(18mm, avail / rows) }} else {{ 0pt }}
  let row(i) = block(height: gap, width: 100%, spacing: 0pt, align(bottom, grid(columns: (1.6em, 1fr),
    align: bottom, text(size: 8pt, fill: muted, str(i + 1) + "."), line(length: 100%, stroke: 0.5pt + muted))))
  stack(spacing: sp, head, grid(columns: (1fr,) * cols, column-gutter: 1.4em,
    ..range(cols).map(c => stack(..range(c * rows, calc.min(shown, (c + 1) * rows)).map(row)))))
}})
"#,
        prompt = text(&p.text),
        count = p.count,
    );
    Output { typst, digest: format!("Today's writing prompt: {}\n", p.text) }
}

const DEFAULTS: &[&str] = &[
    "Write 5 business ideas",
    "Write 10 positive thoughts",
    "Write 3 ideas for a short film",
    "Write 5 things you are grateful for today",
    "Write 7 small things that would make today better",
    "Write 5 questions you would like answered",
    "Write 6 places you want to visit and why",
    "Write 5 skills you would like to learn",
    "Write 8 words that describe this morning",
    "Write 4 titles for books nobody has written yet",
    "Write 5 people you could thank this week",
    "Write 3 habits you want to keep",
    "Write 6 inventions the world still needs",
    "Write 5 things you did well this week",
];

const DEFAULTS_ES: &[&str] = &[
    "Escribe 5 ideas de negocio",
    "Escribe 10 pensamientos positivos",
    "Escribe 3 ideas para un cortometraje",
    "Escribe 5 cosas por las que hoy das las gracias",
    "Escribe 7 pequeñas cosas que mejorarían el día de hoy",
    "Escribe 5 preguntas a las que te gustaría encontrar respuesta",
    "Escribe 6 lugares que quieres visitar y por qué",
    "Escribe 5 habilidades que te gustaría aprender",
    "Escribe 8 palabras que describan esta mañana",
    "Escribe 4 títulos de libros que nadie ha escrito todavía",
    "Escribe 5 personas a las que podrías dar las gracias esta semana",
    "Escribe 3 hábitos que quieres mantener",
    "Escribe 6 inventos que el mundo todavía necesita",
    "Escribe 5 cosas que has hecho bien esta semana",
];

#[cfg(test)]
pub(crate) fn oversized(room: &crate::slot::Room) -> String {
    render(&Item { text: super::long(120), count: MAX_COUNT }, room.slot.width == Width::Full).typst
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slot::Room;

    fn item(text: &str, count: usize) -> Item {
        Item { text: text.into(), count }
    }

    #[test]
    fn counts_come_inline_or_before_a_bar() {
        assert_eq!(parse("Write 5 business ideas"), item("Write 5 business ideas", 5));
        assert_eq!(parse(" 12 | Write positive thoughts "), item("Write positive thoughts", 12));
        assert_eq!(parse("Write some ideas"), item("Write some ideas", DEFAULT_COUNT));
        assert_eq!(parse("Write 500 words"), item("Write 500 words", MAX_COUNT));
        assert_eq!(parse("0 | Nothing"), item("Nothing", 1));
        assert_eq!(parse("a | b 3"), item("a | b 3", 3));
    }

    #[test]
    fn own_list_or_built_in_list_in_the_language() {
        let own = prompts("Write 3 ideas\r\n\n  \n4 | List films\n", "es");
        assert_eq!(own, vec![item("Write 3 ideas", 3), item("List films", 4)]);
        assert_eq!(prompts("", "en")[0], item("Write 5 business ideas", 5));
        assert_eq!(prompts(" ", "es-ES")[1], item("Escribe 10 pensamientos positivos", 10));
        assert_eq!(DEFAULTS.len(), DEFAULTS_ES.len());
        assert!(
            DEFAULTS.iter().chain(DEFAULTS_ES).all(|l| parse(l).count != DEFAULT_COUNT || l.contains('5'))
        );
    }

    #[test]
    fn rotation_is_stable_per_day() {
        let list = prompts("", "en");
        let d = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        assert_eq!(pick(&list, "rotate daily", d, 1), pick(&list, "rotate daily", d, 2));
        assert_ne!(pick(&list, "rotate daily", d, 0), pick(&list, "rotate daily", d.succ_opt().unwrap(), 0));
        assert_eq!(pick(&list, "fixed", d, 7), &list[0]);
        assert_eq!(pick(&list, "random", d, 3), &list[3]);
    }

    /// How many of the numbered lines `1.` to `count.` are drawn in `slot`, on one sheet.
    fn lines_drawn(slot: Slot, count: usize) -> usize {
        let out = render(&item("Write ideas", count), slot.width == Width::Full);
        let ed = crate::render::sample(&out.typst, slot);
        assert_eq!(crate::render::page_count(&ed).unwrap(), 1);
        let text = crate::render::text_of(&ed).unwrap();
        (1..=count).filter(|i| text.contains(&format!(" {i}. "))).count()
    }

    #[test]
    fn lines_fit_their_slot() {
        assert_eq!(lines_drawn(Slot::PAGE, 3), 3);
        assert_eq!(lines_drawn(Slot::new(Size::Third, Width::Half), 5), 5);
        let small = lines_drawn(Slot::new(Size::Quarter, Width::Half), MAX_COUNT);
        assert!(small > 2 && small < MAX_COUNT, "{small}");
        // A wide slot uses two columns before dropping lines.
        assert!(lines_drawn(Slot::new(Size::Quarter, Width::Full), MAX_COUNT) > small);
    }

    async fn run(s: &toml::Table, llm: Option<&dyn crate::llm::Llm>) -> Output {
        let http = reqwest::Client::new();
        let room = Room::new(Slot::new(Size::Third, Width::Half), 1);
        Prompt.fetch(s, &Ctx { http: &http, llm, lang: "es", room, dir: None }).await.unwrap()
    }

    #[tokio::test]
    async fn agent_invents_a_prompt_and_falls_back_to_the_list() {
        use crate::llm::Llm;
        struct FakeLlm(Result<&'static str, &'static str>);
        #[async_trait]
        impl Llm for FakeLlm {
            async fn complete(&self, system: &str, prompt: &str, _: u32) -> Result<String> {
                assert!(system.ends_with("Write in Spanish."), "{system}");
                assert!(prompt.contains("3 | Write ideas\n"), "{prompt}");
                self.0.map(String::from).map_err(anyhow::Error::msg)
            }
        }
        let mut s = toml::Table::new();
        s.insert("prompts".into(), "3 | Write ideas".into());
        s.insert("invent".into(), true.into());
        let out = run(&s, Some(&FakeLlm(Ok("\n7 | Escribe \"recetas\" #nuevas\n")))).await;
        assert!(out.typst.contains(r##""Escribe \"recetas\" #nuevas""##) && out.typst.contains("let n = 7"));
        let out = run(&s, Some(&FakeLlm(Err("rate limited")))).await;
        assert!(out.typst.contains(r#""Write ideas""#) && out.typst.contains("let n = 3"), "{}", out.typst);
        // Plain mode ignores the switch.
        assert!(run(&s, None).await.typst.contains(r#""Write ideas""#));
    }
}
