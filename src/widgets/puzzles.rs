//! Daily pencil puzzles, generated locally (no network): a Sudoku and a word search.
//! Everything is seeded from the date, so tomorrow's issue can rebuild today's puzzles and
//! print their solutions.

use super::{Ctx, Field, FieldKind, Output, Widget, get_int, get_str, text};
use crate::i18n::{t, tf};
use crate::slot::{Room, Size, Slot, Width};
use anyhow::{Result, bail};
use async_trait::async_trait;
use chrono::{Days, NaiveDate};

pub struct Puzzles;

const DIFFICULTIES: &[&str] = &["easy", "medium", "hard"];

#[async_trait]
impl Widget for Puzzles {
    fn id(&self) -> &'static str {
        "puzzles"
    }
    fn name(&self) -> &'static str {
        "Puzzles"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Half, Width::Full)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Puzzles"),
            Field::new("sudoku", "Sudoku", FieldKind::Bool, true),
            Field::new("difficulty", "Sudoku difficulty", FieldKind::Select(DIFFICULTIES), "medium"),
            Field::new("wordsearch", "Word search", FieldKind::Bool, true),
            Field::new("size", "Word search size (8 to 15)", FieldKind::Number, 12),
            Field::new(
                "words",
                "Your own words, comma separated (empty = built-in list)",
                FieldKind::Text,
                "",
            ),
            Field::new("solutions", "Print yesterday's solutions", FieldKind::Bool, true),
        ]
    }

    fn setup(&self, s: &toml::Table) -> Option<String> {
        (!flag(s, "sudoku") && !flag(s, "wordsearch"))
            .then(|| "No puzzle selected: enable the sudoku, the word search or both".into())
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        build(s, chrono::Local::now().date_naive(), &ctx.room, ctx.lang)
    }
}

fn flag(s: &toml::Table, key: &str) -> bool {
    s.get(key).and_then(|v| v.as_bool()).unwrap_or(true)
}

/// Cell sizes in mm for the sudoku and the word search (0 = left out) and whether yesterday's
/// solutions fit, so the puzzles fill `room` without leaving it. A word search that would get too
/// small next to the sudoku is left out.
fn cells(room: &Room, sudoku: bool, words: Option<(usize, usize)>, solutions: bool) -> (f64, f64, bool) {
    let solutions = solutions && room.height_mm >= 110.0;
    let h = room.height_mm - if solutions { 38.0 } else { 0.0 } - 7.0; // kicker line
    let w = room.width_mm;
    // Word search: n×n letters plus its word list, three words a row.
    let ws = |n: usize, list: usize, w: f64| {
        let list_h = list.div_ceil(3) as f64 * 4.6 + 2.0;
        (w / n as f64).min((h - list_h) / n as f64).clamp(1.0, 5.8)
    };
    let su = |w: f64| (w / 9.0).min(h / 9.0).clamp(1.0, 7.2);
    match (sudoku, words) {
        (true, Some((n, list))) => {
            // Side by side: the sudoku gets 9 parts of the width, the word search 0.8 n.
            let part = (w - 8.0) / (9.0 + 0.8 * n as f64);
            let (s, c) = (su(part * 9.0), ws(n, list, part * 0.8 * n as f64));
            if c < 3.2 { (su(w), 0.0, solutions) } else { (s, c, solutions) }
        }
        (true, None) => (su(w), 0.0, solutions),
        (false, Some((n, list))) => (0.0, ws(n, list, w), solutions),
        (false, None) => (0.0, 0.0, false),
    }
}

/// The whole section for `date`, built-in words in the publication language, sized to `room`.
/// Pure, so tests can pin the date.
pub fn build(s: &toml::Table, date: NaiveDate, room: &Room, lang: &str) -> Result<Output> {
    let words_lang = crate::i18n::language(lang).code;
    let (want_sudoku, want_words) = (flag(s, "sudoku"), flag(s, "wordsearch"));
    if !want_sudoku && !want_words {
        bail!("no puzzle selected: enable the sudoku, the word search or both");
    }
    let difficulty = get_str(s, "difficulty");
    let size = get_int(s, "size").clamp(8, 15) as usize;
    let custom: Vec<&str> = get_str(s, "words").split(',').map(str::trim).filter(|w| !w.is_empty()).collect();
    let list: Vec<&str> = if custom.is_empty() { builtin(words_lang).to_vec() } else { custom.clone() };
    let label = if custom.is_empty() { words_lang } else { "custom" };
    let filler = if words_lang == "es" { ALPHABET_ES } else { ALPHABET_EN };
    let make_words = |d| word_search(d, label, size, &list, filler);

    let mut today = vec![];
    let mut answers = vec![];
    let mut digest = vec![];
    let ws_today = if want_words { Some(make_words(date)) } else { None };
    if ws_today.as_ref().is_some_and(|ws| ws.words.is_empty()) {
        bail!("no usable words: use words of 3 to {size} letters");
    }
    let (su_cell, ws_cell, solutions) =
        cells(room, want_sudoku, ws_today.as_ref().map(|ws| (size, ws.words.len())), flag(s, "solutions"));
    let yesterday = date.checked_sub_days(Days::new(1)).filter(|_| solutions);
    if want_sudoku {
        let (puzzle, _) = sudoku(date, difficulty);
        today.push(format!(
            "[#kicker({}) #v(0.2em) #{}]",
            text(&tf(lang, "Sudoku · {}", &[&t(lang, difficulty)])),
            sudoku_typst(&puzzle, &format!("{su_cell:.2}mm"), &format!("{:.1}pt", su_cell * 1.8))
        ));
        digest.push(format!("a {difficulty} sudoku"));
        if let Some(y) = yesterday {
            answers.push(sudoku_typst(&sudoku(y, difficulty).1, "0.3cm", "6pt"));
        }
    }
    if let Some(ws) = ws_today.filter(|_| ws_cell > 0.0) {
        let list = ws.words.iter().map(|w| text(w)).collect::<Vec<_>>().join(", ");
        today.push(format!(
            "[#kicker({}) #v(0.2em) #{} #v(0.3em) \
             #grid(columns: (1fr, 1fr, 1fr), row-gutter: 0.45em, column-gutter: 0.6em, \
             ..({list},).map(w => text(size: 8.5pt, tracking: 0.05em, w)))]",
            text(t(lang, "Word search")),
            letters_typst(
                &ws.grid,
                size,
                None,
                &format!("{ws_cell:.2}mm"),
                &format!("{:.1}pt", ws_cell * 1.72)
            ),
        ));
        digest.push(format!("a word search hiding {} words", ws.words.len()));
        if let Some(y) = yesterday {
            let ws = make_words(y);
            answers.push(letters_typst(&ws.grid, size, Some(&ws.used), "0.26cm", "5.5pt"));
        }
    }

    let mut typst = format!(
        "#grid(columns: ({}), column-gutter: 1.6em, {})\n",
        if today.len() == 2 { "auto, 1fr" } else { "1fr" },
        today.join(", ")
    );
    if !answers.is_empty() {
        typst.push_str(&format!(
            "#v(0.6em)\n#block(breakable: false, {{ text(size: 7pt, fill: muted, style: \"italic\", \
             {}); v(0.1em); \
             grid(columns: {}, column-gutter: 1.2em, {}) }})\n",
            text(t(lang, "Yesterday's solutions")),
            answers.len(),
            answers.join(", ")
        ));
    }
    Ok(Output { typst, digest: format!("Puzzles: {} for today.", digest.join(" and ")) })
}

/// Typst table for a Sudoku grid (0 = empty), thick lines around the 3×3 boxes.
fn sudoku_typst(g: &Grid, cell: &str, size: &str) -> String {
    let cells: Vec<String> = g.iter().map(|&d| if d == 0 { "[]".into() } else { format!("[{d}]") }).collect();
    format!(
        "table(columns: ({cell},) * 9, rows: ({cell},) * 9, inset: 0pt, align: center + horizon, \
         stroke: (x, y) => (left: if calc.rem(x, 3) == 0 {{ 1.2pt }} else {{ 0.3pt }}, \
         top: if calc.rem(y, 3) == 0 {{ 1.2pt }} else {{ 0.3pt }}, \
         right: if x == 8 {{ 1.2pt }}, bottom: if y == 8 {{ 1.2pt }}), \
         ..({},).map(c => text(size: {size}, c)))",
        cells.join(", ")
    )
}

/// Typst grid of letters. With `keep`, only those cells are shown (a solution).
fn letters_typst(grid: &[char], n: usize, keep: Option<&[bool]>, cell: &str, size: &str) -> String {
    let cells: Vec<String> = grid
        .iter()
        .enumerate()
        .map(|(i, c)| if keep.is_none_or(|k| k[i]) { text(&c.to_string()) } else { "\"\"".into() })
        .collect();
    format!(
        "block(stroke: 0.6pt, inset: 2pt, table(columns: ({cell},) * {n}, rows: ({cell},) * {n}, \
         inset: 0pt, stroke: none, align: center + horizon, \
         ..({},).map(c => text(size: {size}, c))))",
        cells.join(", ")
    )
}

/// Small deterministic PRNG (splitmix64), seeded from the date and a label.
struct Rng(u64);

impl Rng {
    fn new(date: NaiveDate, label: &str) -> Self {
        // FNV-1a: stable across Rust versions, unlike `DefaultHasher`.
        let seed = format!("{date}:{label}")
            .bytes()
            .fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
        Rng(seed)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            v.swap(i, self.below(i + 1));
        }
    }
}

// ---------- Sudoku ----------

type Grid = [u8; 81];

/// Digits (as bits 1..=9) that can go in cell `i`.
fn candidates(g: &Grid, i: usize) -> u16 {
    let (r, c) = (i / 9, i % 9);
    let (br, bc) = (r / 3 * 3, c / 3 * 3);
    let mut used = 0u16;
    for k in 0..9 {
        used |= 1 << g[r * 9 + k];
        used |= 1 << g[k * 9 + c];
        used |= 1 << g[(br + k / 3) * 9 + bc + k % 3];
    }
    !used & 0b11_1111_1110
}

/// Number of solutions, counting at most `limit`. With `rng`, tries digits in random order and
/// stops at the first solution, leaving it in `g` (used to fill an empty grid).
fn solve(g: &mut Grid, limit: usize, rng: &mut Option<&mut Rng>) -> usize {
    // Most constrained empty cell first.
    let Some((i, cands)) =
        (0..81).filter(|&i| g[i] == 0).map(|i| (i, candidates(g, i))).min_by_key(|(_, m)| m.count_ones())
    else {
        return 1;
    };
    let mut digits: Vec<u8> = (1..=9).filter(|d| cands & (1 << d) != 0).collect();
    if let Some(r) = rng {
        r.shuffle(&mut digits);
    }
    let mut found = 0;
    for d in digits {
        g[i] = d;
        found += solve(g, limit - found, rng);
        if found >= limit {
            return found; // keep the grid filled
        }
    }
    g[i] = 0;
    found
}

/// Today's (puzzle, solution). The puzzle always has exactly one solution.
pub fn sudoku(date: NaiveDate, difficulty: &str) -> (Grid, Grid) {
    let mut rng = Rng::new(date, &format!("sudoku:{difficulty}"));
    let mut solution = [0u8; 81];
    solve(&mut solution, 1, &mut Some(&mut rng));
    let clues = match difficulty {
        "easy" => 40,
        "hard" => 24, // ponytail: a clue count, not a solving-technique grade; hard stops at minimal
        _ => 31,
    };
    let mut puzzle = solution;
    let mut order: Vec<usize> = (0..81).collect();
    rng.shuffle(&mut order);
    let mut left = 81;
    for i in order {
        if left <= clues {
            break;
        }
        let keep = puzzle[i];
        puzzle[i] = 0;
        if solve(&mut puzzle.clone(), 2, &mut None) == 1 {
            left -= 1;
        } else {
            puzzle[i] = keep;
        }
    }
    (puzzle, solution)
}

// ---------- Word search ----------

const ALPHABET_EN: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const ALPHABET_ES: &str = "ABCDEFGHIJKLMNÑOPQRSTUVWXYZ";

fn builtin(lang: &str) -> &'static [&'static str] {
    match lang {
        "es" => &[
            "café",
            "periódico",
            "mañana",
            "impresora",
            "lápiz",
            "jardín",
            "ventana",
            "río",
            "montaña",
            "desayuno",
            "amanecer",
            "biblioteca",
            "bicicleta",
            "vela",
            "naranja",
            "puerto",
            "trueno",
            "pueblo",
            "mercado",
            "puente",
            "isla",
            "farol",
            "pradera",
            "brújula",
            "diario",
            "tetera",
            "castillo",
            "bosque",
            "planeta",
            "silbato",
            "globo",
            "otoño",
        ],
        _ => &[
            "coffee",
            "paper",
            "morning",
            "printer",
            "puzzle",
            "pencil",
            "garden",
            "window",
            "river",
            "mountain",
            "breakfast",
            "sunrise",
            "library",
            "bicycle",
            "candle",
            "orange",
            "harbor",
            "thunder",
            "village",
            "market",
            "bridge",
            "island",
            "lantern",
            "meadow",
            "compass",
            "journal",
            "teapot",
            "castle",
            "forest",
            "planet",
            "whistle",
            "balloon",
        ],
    }
}

/// Upper case, accents removed (Ñ kept), anything that is not a letter dropped.
fn normalize(word: &str) -> String {
    word.chars()
        .flat_map(char::to_uppercase)
        .map(|c| match c {
            'Á' | 'À' | 'Â' | 'Ä' => 'A',
            'É' | 'È' | 'Ê' | 'Ë' => 'E',
            'Í' | 'Ì' | 'Î' | 'Ï' => 'I',
            'Ó' | 'Ò' | 'Ô' | 'Ö' => 'O',
            'Ú' | 'Ù' | 'Û' | 'Ü' => 'U',
            'Ç' => 'C',
            c => c,
        })
        .filter(|c| c.is_ascii_uppercase() || *c == 'Ñ')
        .collect()
}

pub struct WordSearch {
    /// `n * n` letters, row by row.
    pub grid: Vec<char>,
    /// The hidden words, sorted.
    pub words: Vec<String>,
    /// Cells that belong to a hidden word.
    pub used: Vec<bool>,
}

const DIRS: [(isize, isize); 8] = [(0, 1), (1, 0), (1, 1), (-1, 1), (0, -1), (-1, 0), (-1, -1), (1, -1)];

/// Hide up to `n` words from `list` in an `n × n` grid, in all eight directions.
pub fn word_search(date: NaiveDate, label: &str, n: usize, list: &[&str], filler: &str) -> WordSearch {
    let mut rng = Rng::new(date, &format!("words:{label}:{n}"));
    let mut pool: Vec<String> =
        list.iter().map(|w| normalize(w)).filter(|w| (3..=n).contains(&w.len())).collect();
    pool.sort();
    pool.dedup();
    rng.shuffle(&mut pool);
    let mut grid: Vec<Option<char>> = vec![None; n * n];
    let mut used = vec![false; n * n];
    let mut words = vec![];
    for w in pool {
        if words.len() == n {
            break;
        }
        let letters: Vec<char> = w.chars().collect();
        for _ in 0..200 {
            let (dr, dc) = DIRS[rng.below(8)];
            let (r0, c0) = (rng.below(n) as isize, rng.below(n) as isize);
            let cells: Vec<usize> = (0..letters.len() as isize)
                .map_while(|k| {
                    let (r, c) = (r0 + dr * k, c0 + dc * k);
                    ((0..n as isize).contains(&r) && (0..n as isize).contains(&c))
                        .then(|| r as usize * n + c as usize)
                })
                .collect();
            if cells.len() == letters.len()
                && cells.iter().zip(&letters).all(|(&i, &l)| grid[i].is_none_or(|g| g == l))
            {
                for (&i, &l) in cells.iter().zip(&letters) {
                    grid[i] = Some(l);
                    used[i] = true;
                }
                words.push(w);
                break;
            }
        }
    }
    words.sort();
    let filler: Vec<char> = filler.chars().collect();
    let grid = grid.into_iter().map(|c| c.unwrap_or_else(|| filler[rng.below(filler.len())])).collect();
    WordSearch { grid, words, used }
}

#[cfg(test)]
pub(crate) fn oversized(room: &Room) -> String {
    let fields = Puzzles.fields();
    let mut s = super::with_defaults(&fields, &toml::Table::new());
    s.insert("size".into(), 15.into());
    build(&s, NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(), room, "en").unwrap().typst
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 19).unwrap()
    }

    fn valid_solution(g: &Grid) -> bool {
        (0..81).all(|i| {
            let mut h = *g;
            let d = h[i];
            h[i] = 0;
            d != 0 && candidates(&h, i) & (1 << d) != 0
        })
    }

    #[test]
    fn sudoku_has_one_solution_matching_the_answer() {
        for (difficulty, max_clues) in [("easy", 40), ("medium", 31), ("hard", 31)] {
            let (puzzle, solution) = sudoku(day(), difficulty);
            assert!(valid_solution(&solution), "{difficulty}");
            let clues = puzzle.iter().filter(|&&d| d != 0).count();
            assert!(clues <= max_clues, "{difficulty}: {clues} clues");
            assert!(puzzle.iter().zip(&solution).all(|(&p, &s)| p == 0 || p == s));
            let mut g = puzzle;
            assert_eq!(solve(&mut g.clone(), 2, &mut None), 1, "{difficulty}");
            solve(&mut g, 1, &mut None);
            assert_eq!(g, solution);
        }
        let easy = sudoku(day(), "easy").0.iter().filter(|&&d| d != 0).count();
        let hard = sudoku(day(), "hard").0.iter().filter(|&&d| d != 0).count();
        assert!(hard < easy);
    }

    #[test]
    fn same_date_same_puzzle_next_date_different() {
        assert_eq!(sudoku(day(), "medium"), sudoku(day(), "medium"));
        assert_ne!(sudoku(day(), "medium").1, sudoku(day().succ_opt().unwrap(), "medium").1);
        let a = word_search(day(), "en", 12, builtin("en"), ALPHABET_EN);
        let b = word_search(day(), "en", 12, builtin("en"), ALPHABET_EN);
        assert_eq!((a.grid, a.words), (b.grid, b.words));
    }

    #[test]
    fn every_word_is_hidden_in_the_grid() {
        for (lang, abc) in [("en", ALPHABET_EN), ("es", ALPHABET_ES)] {
            let n = 12;
            let ws = word_search(day(), lang, n, builtin(lang), abc);
            assert!(ws.words.len() >= 8, "{lang}: {:?}", ws.words);
            let at = |r: isize, c: isize| {
                ((0..n as isize).contains(&r) && (0..n as isize).contains(&c))
                    .then(|| ws.grid[r as usize * n + c as usize])
            };
            for w in &ws.words {
                let w: Vec<char> = w.chars().collect();
                let found = (0..n * n).any(|i| {
                    DIRS.iter().any(|(dr, dc)| {
                        (0..w.len() as isize).all(|k| {
                            at(i as isize / n as isize + dr * k, i as isize % n as isize + dc * k)
                                == Some(w[k as usize])
                        })
                    })
                });
                assert!(found, "{lang}: {w:?} not in grid");
            }
            assert!(ws.grid.iter().all(|c| abc.contains(*c)));
        }
    }

    #[test]
    fn normalizes_words() {
        assert_eq!(normalize("Brújula"), "BRUJULA");
        assert_eq!(normalize("otoño"), "OTOÑO");
        assert_eq!(normalize(" ice-cream 2"), "ICECREAM");
    }

    #[test]
    fn custom_words_too_long_are_skipped() {
        let ws = word_search(day(), "custom", 8, &["cat", "extraordinarily", "dog"], ALPHABET_EN);
        assert_eq!(ws.words, vec!["CAT", "DOG"]);
    }

    fn settings(pairs: &[(&str, toml::Value)]) -> toml::Table {
        let fields = Puzzles.fields();
        let mut s = toml::Table::new();
        for (k, v) in pairs {
            s.insert(k.to_string(), v.clone());
        }
        let s = super::super::with_defaults(&fields, &s);
        super::super::check(&fields, &s).unwrap();
        s
    }

    #[test]
    fn section_renders_to_pdf_with_solutions() {
        let out = build(&settings(&[]), day(), &super::super::full_room(), "en").unwrap();
        assert!(out.typst.contains("Yesterday's solutions"));
        assert!(
            out.typst.contains("#table(") && out.typst.contains("#block("),
            "puzzles must be code, not text"
        );
        assert!(out.digest.contains("sudoku") && out.digest.contains("word search"));
        let src = crate::render::source(&crate::render::sample(&out.typst, Slot::PAGE));
        assert!(crate::render::pdf(src).unwrap().starts_with(b"%PDF"));
        // A small slot gets smaller puzzles and no solutions; a narrow one drops the word search.
        let small =
            build(&settings(&[]), day(), &Room::new(Slot::new(Size::Third, Width::Full), 2), "en").unwrap();
        assert!(!small.typst.contains("Yesterday's solutions") && small.typst.contains("Word search"));
        let narrow =
            build(&settings(&[]), day(), &Room::new(Slot::new(Size::Quarter, Width::Half), 1), "en").unwrap();
        assert!(!narrow.typst.contains("Word search") && narrow.typst.contains("Sudoku"), "{}", narrow.typst);
    }

    #[test]
    fn spanish_issue_hides_spanish_words() {
        // An old per-section language key is ignored: the publication language decides.
        let s = settings(&[("language", "en".into())]);
        let out = build(&s, day(), &super::super::full_room(), "es").unwrap();
        assert!(out.typst.contains("Sopa de letras") && out.typst.contains("Sudoku · media"));
        assert!(out.typst.contains("Soluciones de ayer"));
        let es = word_search(day(), "es", 12, builtin("es"), ALPHABET_ES);
        for w in &es.words {
            assert!(out.typst.contains(&format!("\"{w}\"")), "{w} in {}", out.typst);
        }
        assert!(!build(&s, day(), &super::super::full_room(), "en").unwrap().typst.contains("Sopa"));
    }

    #[test]
    fn options_change_the_section() {
        let only = build(
            &settings(&[("wordsearch", false.into()), ("solutions", false.into())]),
            day(),
            &super::super::full_room(),
            "en",
        )
        .unwrap();
        assert!(!only.typst.contains("Word search") && !only.typst.contains("Yesterday"));
        let none = build(
            &settings(&[("wordsearch", false.into()), ("sudoku", false.into())]),
            day(),
            &super::super::full_room(),
            "en",
        );
        assert!(none.err().unwrap().to_string().contains("no puzzle selected"));
        let bad = build(
            &settings(&[("sudoku", false.into()), ("words", "a, bb, 1234".into())]),
            day(),
            &super::super::full_room(),
            "en",
        );
        assert!(bad.err().unwrap().to_string().contains("no usable words"));
        let mut s = settings(&[]);
        s.insert("difficulty".into(), "impossible".into());
        assert!(super::super::check(&Puzzles.fields(), &s).is_err());
    }
}
