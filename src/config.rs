use crate::slot::{self, Size, Slot, Width};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Publication {
    pub title: String,
    /// BCP 47 code of the publication language (see `i18n::LANGUAGES`).
    pub language: String,
    pub pages: u32,
    pub printer: Printer,
    pub schedule: Schedule,
    pub llm: Llm,
    pub sections: Vec<Section>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Printer {
    /// CUPS destination name, empty = not configured.
    pub name: String,
    pub duplex: bool,
    pub color: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Schedule {
    pub enabled: bool,
    /// Local time of day, "HH:MM".
    pub time: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Llm {
    /// "none", "anthropic" or "openai" (any OpenAI-compatible server, e.g. Ollama).
    pub provider: String,
    /// Empty = provider default.
    pub model: String,
    /// Empty = read from ANTHROPIC_API_KEY / OPENAI_API_KEY.
    pub api_key: String,
    /// Only for "openai"; empty = http://localhost:11434/v1 (Ollama).
    pub base_url: String,
    /// Old "write a front-page editorial" option, now the `editorial` widget. Only read to
    /// migrate old configs (see [`Publication::migrate`]), never written back.
    #[serde(skip_serializing)]
    pub editorial: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    /// Widget id from the registry, e.g. "hackernews".
    pub widget: String,
    /// 1-based page this section is printed on.
    pub page: u32,
    /// Share of the page's height; `None` = the widget's default (see [`Section::slot`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    /// Full page width or one of two columns; `None` = the widget's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<Width>,
    /// Widget-specific settings (see `Widget::fields`).
    #[serde(default)]
    pub settings: toml::Table,
}

impl Default for Publication {
    fn default() -> Self {
        Self {
            title: "The Daily Printed".into(),
            language: "en".into(),
            pages: 1,
            printer: Printer::default(),
            schedule: Schedule::default(),
            llm: Llm::default(),
            sections: vec![],
        }
    }
}

impl Default for Printer {
    fn default() -> Self {
        Self { name: String::new(), duplex: true, color: false }
    }
}

impl Default for Schedule {
    fn default() -> Self {
        Self { enabled: false, time: "07:00".into() }
    }
}

impl Default for Llm {
    fn default() -> Self {
        Self {
            provider: "none".into(),
            model: String::new(),
            api_key: String::new(),
            base_url: String::new(),
            editorial: None,
        }
    }
}

impl Publication {
    /// `<dir>/publication.toml`, where `dir` is the publication's own directory (see [`dir`]).
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("publication.toml")
    }

    /// Missing keys get defaults; a missing file is an error.
    pub fn load(dir: &Path) -> Result<Self> {
        let path = Self::path(dir);
        let s = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let mut p: Self = toml::from_str(&s).with_context(|| format!("parsing {}", path.display()))?;
        p.migrate();
        Ok(p)
    }

    /// The editorial used to be a special block on top of page 1, written when `llm.editorial`
    /// was on and an LLM was configured. Put an editorial section in the same place instead.
    fn migrate(&mut self) {
        let llm_on = !matches!(self.llm.provider.as_str(), "" | "none");
        let id = crate::widgets::editorial::ID;
        if self.llm.editorial.take() == Some(true) && llm_on && !self.sections.iter().any(|s| s.widget == id)
        {
            self.sections.insert(0, Section::new(id, 1));
        }
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        write_atomic(&Self::path(dir), &toml::to_string_pretty(self)?)
    }

    /// Sections grouped per page, in configured order. Always `pages` entries;
    /// sections pointing past the last page land on the last page, page 0 on page 1.
    pub fn layout(&self) -> Vec<Vec<&Section>> {
        let pages = self.pages.max(1);
        let mut out = vec![Vec::new(); pages as usize];
        for s in &self.sections {
            out[(s.page.clamp(1, pages) - 1) as usize].push(s);
        }
        out
    }
}

impl Section {
    pub fn new(widget: &str, page: u32) -> Self {
        Section { widget: widget.into(), page, size: None, width: None, settings: toml::Table::new() }
    }

    /// The slot this section fills: its own size and width, else its widget's default.
    pub fn slot(&self) -> Slot {
        // An unknown widget only prints a short note.
        let default =
            crate::widgets::find(&self.widget).map_or(Slot::new(Size::Quarter, Width::Full), |w| w.slot());
        Slot::new(self.size.unwrap_or(default.size), self.width.unwrap_or(default.width))
    }
}

impl Publication {
    /// Twelfths of each page its sections use (see [`slot::plan`]); more than [`slot::PAGE`] is
    /// an over-full page.
    pub fn page_use(&self) -> Vec<u32> {
        self.plan().into_iter().map(|(_, used)| used).collect()
    }

    /// Each page of [`Publication::layout`] placed by [`slot::plan`]: where its sections go and
    /// the twelfths they use. The make-up drawing, its fill text and the over-full checks all
    /// come from this, so they can't disagree.
    pub fn plan(&self) -> Vec<(Vec<slot::Place>, u32)> {
        self.layout().iter().map(|p| slot::plan(&p.iter().map(|s| s.slot()).collect::<Vec<_>>())).collect()
    }

    /// 1-based pages whose sections don't fit, as a message for the user; `None` when all fit.
    pub fn overfull(&self) -> Option<String> {
        let over: Vec<String> = self
            .page_use()
            .iter()
            .enumerate()
            .filter(|(_, u)| **u > slot::PAGE)
            .map(|(i, u)| format!("page {} is {} too full", i + 1, twelfths(u - slot::PAGE)))
            .collect();
        (!over.is_empty()).then(|| over.join(", "))
    }
}

/// "a quarter", "a third", "5/12"… of a page, for messages.
pub fn twelfths(n: u32) -> String {
    match n {
        0 => "nothing".into(),
        3 => "a quarter".into(),
        4 => "a third".into(),
        6 => "half".into(),
        12 => "a whole page".into(),
        n => format!("{n}/12 of a page"),
    }
}

/// Temp file + rename, so a crash never leaves a half-written file.
fn write_atomic(path: &Path, text: &str) -> Result<()> {
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Each publication has its own directory, `<data dir>/publications/<slug>/`, holding
/// `publication.toml` and its `last-issue.pdf`. Rejects anything that is not a slug.
pub fn dir(data_dir: &Path, slug: &str) -> Result<PathBuf> {
    let ok =
        !slug.is_empty() && slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    anyhow::ensure!(ok, "not a publication: {slug:?}");
    Ok(data_dir.join("publications").join(slug))
}

/// URL- and file-safe name from a title: "El Diario de León" → "el-diario-de-leon".
pub fn slug(title: &str) -> String {
    let s: String = title
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            c if c.is_ascii_alphanumeric() => c,
            _ => '-',
        })
        .collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    if s.is_empty() { "publication".into() } else { s }
}

/// `slug(title)`, or `-2`, `-3`… after it if taken. `current` counts as free (a rename to a
/// similar title keeps its slug).
fn free_slug(data_dir: &Path, title: &str, current: Option<&str>) -> String {
    let base = slug(title);
    (1..)
        .map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") })
        .find(|s| Some(s.as_str()) == current || !data_dir.join("publications").join(s).exists())
        .expect("some slug is free")
}

/// Slugs of every publication, sorted.
pub fn list(data_dir: &Path) -> Result<Vec<String>> {
    let entries = match std::fs::read_dir(data_dir.join("publications")) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e).context("listing publications"),
    };
    let mut slugs: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|s| dir(data_dir, s).is_ok_and(|d| Publication::path(&d).exists()))
        .collect();
    slugs.sort();
    Ok(slugs)
}

/// Store a new publication; returns its slug.
pub fn create(data_dir: &Path, p: &Publication) -> Result<String> {
    let slug = free_slug(data_dir, &p.title, None);
    p.save(&dir(data_dir, &slug)?)?;
    Ok(slug)
}

/// Copy of a publication's settings (not its last issue) as "<title> (copy)"; returns the new slug.
pub fn duplicate(data_dir: &Path, slug: &str) -> Result<String> {
    let mut p = Publication::load(&dir(data_dir, slug)?)?;
    p.title = format!("{} (copy)", p.title);
    create(data_dir, &p)
}

/// New title, and the slug that goes with it (the directory moves); returns the slug.
pub fn rename(data_dir: &Path, slug: &str, title: &str) -> Result<String> {
    let old = dir(data_dir, slug)?;
    let mut p = Publication::load(&old)?;
    p.title = title.trim().to_string();
    anyhow::ensure!(!p.title.is_empty(), "the name can't be empty");
    let new_slug = free_slug(data_dir, &p.title, Some(slug));
    let new = dir(data_dir, &new_slug)?;
    if new != old {
        std::fs::rename(&old, &new)
            .with_context(|| format!("moving {} to {}", old.display(), new.display()))?;
    }
    p.save(&new)?;
    Ok(new_slug)
}

/// Remove a publication with its last issue.
pub fn delete(data_dir: &Path, slug: &str) -> Result<()> {
    let d = dir(data_dir, slug)?;
    anyhow::ensure!(Publication::path(&d).exists(), "no publication {slug:?}");
    std::fs::remove_dir_all(&d).with_context(|| format!("removing {}", d.display()))
}

/// Before an instance could hold several publications it had one `<data dir>/config.toml`.
/// Move it, byte for byte (keys this version doesn't know survive), into a publication with its
/// `last-edition.pdf`, and keep the old file as `config.toml.migrated`. Returns the new slug.
pub fn migrate_legacy(data_dir: &Path) -> Result<Option<String>> {
    let old = data_dir.join("config.toml");
    let text = match std::fs::read_to_string(&old) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", old.display())),
    };
    let p: Publication = toml::from_str(&text).with_context(|| format!("parsing {}", old.display()))?;
    let slug = free_slug(data_dir, &p.title, None);
    let d = dir(data_dir, &slug)?;
    write_atomic(&Publication::path(&d), &text)?;
    let pdf = data_dir.join("last-edition.pdf");
    if pdf.exists() {
        std::fs::rename(&pdf, d.join("last-issue.pdf"))?;
    }
    // Last, so a crash before this only means migrating again, never losing the old config.
    std::fs::rename(&old, data_dir.join("config.toml.migrated"))?;
    Ok(Some(slug))
}

/// `--data-dir`, else `$XDG_DATA_HOME/daily-printed`, else `~/.local/share/daily-printed`.
pub fn default_data_dir() -> PathBuf {
    let base =
        std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into())).join(".local/share")
        });
    base.join("daily-printed")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(widget: &str, page: u32) -> Section {
        Section::new(widget, page)
    }

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Publication { pages: 2, ..Default::default() };
        cfg.printer.name = "Office".into();
        cfg.llm.provider = "anthropic".into();
        let mut s = section("hackernews", 1);
        s.settings.insert("count".into(), 7.into());
        cfg.sections.push(s);
        cfg.sections.push(section("weather", 2));
        cfg.save(dir.path()).unwrap();
        assert_eq!(Publication::load(dir.path()).unwrap(), cfg);
    }

    #[test]
    fn missing_file_is_an_error_and_partial_file_fills_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Publication::load(dir.path()).is_err());
        std::fs::write(Publication::path(dir.path()), "pages = 3\n[printer]\nname = \"x\"\n").unwrap();
        let cfg = Publication::load(dir.path()).unwrap();
        assert_eq!(cfg.pages, 3);
        assert!(cfg.printer.duplex);
        assert_eq!(cfg.schedule.time, "07:00");
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("The Daily Printed"), "the-daily-printed");
        assert_eq!(slug("  El Diario de León, nº 2!  "), "el-diario-de-leon-n-2");
        assert_eq!(slug("¿?"), "publication");
        for bad in ["", "..", "../etc", "a/b", "Caps", "a_b", "a b"] {
            assert!(dir(Path::new("/d"), bad).is_err(), "{bad}");
        }
        assert_eq!(dir(Path::new("/d"), "a-1").unwrap(), Path::new("/d/publications/a-1"));
    }

    fn titled(title: &str) -> Publication {
        Publication { title: title.into(), ..Default::default() }
    }

    #[test]
    fn several_publications_create_list_rename_duplicate_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        assert_eq!(list(d).unwrap(), Vec::<String>::new());
        let mut times = titled("Springfield Times");
        times.schedule.time = "06:30".into();
        assert_eq!(create(d, &times).unwrap(), "springfield-times");
        assert_eq!(create(d, &titled("Springfield Times")).unwrap(), "springfield-times-2");
        assert_eq!(create(d, &titled("Weekend")).unwrap(), "weekend");
        std::fs::create_dir_all(d.join("publications/stray")).unwrap(); // no publication.toml: ignored
        assert_eq!(list(d).unwrap(), ["springfield-times", "springfield-times-2", "weekend"]);
        let load = |s: &str| Publication::load(&dir(d, s).unwrap()).unwrap();
        assert_eq!(load("springfield-times"), times);

        // Each one saves on its own.
        let mut w = load("weekend");
        w.pages = 4;
        w.save(&dir(d, "weekend").unwrap()).unwrap();
        assert_eq!(load("weekend").pages, 4);
        assert_eq!(load("springfield-times").pages, 1);

        // Rename moves the directory with its last issue; a title with the same slug keeps it.
        std::fs::write(dir(d, "weekend").unwrap().join("last-issue.pdf"), b"%PDF").unwrap();
        assert_eq!(rename(d, "weekend", "Sunday Paper").unwrap(), "sunday-paper");
        assert!(dir(d, "sunday-paper").unwrap().join("last-issue.pdf").exists());
        assert_eq!(load("sunday-paper").pages, 4);
        assert_eq!(rename(d, "sunday-paper", "SUNDAY paper").unwrap(), "sunday-paper");
        assert_eq!(rename(d, "springfield-times-2", "Springfield Times").unwrap(), "springfield-times-2");
        assert!(rename(d, "sunday-paper", "  ").is_err());

        // Duplicate copies the settings, not the last issue.
        assert_eq!(duplicate(d, "springfield-times").unwrap(), "springfield-times-copy");
        let copy = load("springfield-times-copy");
        assert_eq!((copy.title.as_str(), copy.schedule.time.as_str()), ("Springfield Times (copy)", "06:30"));
        assert!(!dir(d, "springfield-times-copy").unwrap().join("last-issue.pdf").exists());

        delete(d, "sunday-paper").unwrap();
        assert!(!dir(d, "sunday-paper").unwrap().exists());
        assert!(delete(d, "sunday-paper").is_err());
        assert!(delete(d, "stray").is_err());
        assert_eq!(list(d).unwrap(), ["springfield-times", "springfield-times-2", "springfield-times-copy"]);
    }

    #[test]
    fn legacy_config_becomes_one_publication_with_nothing_lost() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        assert_eq!(migrate_legacy(d).unwrap(), None); // fresh install: nothing to do
        let old = "title = \"The Springfield Times\"\npages = 2\nfuture_key = \"kept\"\n\
                   [printer]\nname = \"Office_Laser\"\n[schedule]\nenabled = true\ntime = \"06:45\"\n\
                   [[sections]]\nwidget = \"weather\"\npage = 2\n[sections.settings]\nlocation = \"Springfield\"\n";
        std::fs::write(d.join("config.toml"), old).unwrap();
        std::fs::write(d.join("last-edition.pdf"), b"%PDF-old").unwrap();

        assert_eq!(migrate_legacy(d).unwrap().as_deref(), Some("the-springfield-times"));
        let pd = dir(d, "the-springfield-times").unwrap();
        assert_eq!(std::fs::read_to_string(Publication::path(&pd)).unwrap(), old); // byte for byte
        assert_eq!(std::fs::read(pd.join("last-issue.pdf")).unwrap(), b"%PDF-old");
        assert_eq!(std::fs::read_to_string(d.join("config.toml.migrated")).unwrap(), old);
        assert!(!d.join("config.toml").exists() && !d.join("last-edition.pdf").exists());
        let p = Publication::load(&pd).unwrap();
        assert_eq!(
            (p.pages, p.printer.name.as_str(), p.schedule.time.as_str()),
            (2, "Office_Laser", "06:45")
        );
        assert_eq!(p.sections[0].settings["location"].as_str(), Some("Springfield"));

        // Runs on every start: once migrated, nothing more happens.
        assert_eq!(migrate_legacy(d).unwrap(), None);
        assert_eq!(list(d).unwrap(), ["the-springfield-times"]);

        // A broken legacy file is reported and left alone.
        std::fs::write(d.join("config.toml"), "pages = [").unwrap();
        assert!(migrate_legacy(d).is_err());
        assert!(d.join("config.toml").exists());
    }

    #[test]
    fn layout_groups_by_page_keeping_order_and_clamping() {
        let cfg = Publication {
            pages: 2,
            sections: vec![
                section("a", 2),
                section("b", 1),
                section("c", 2),
                section("d", 9),
                section("e", 0),
            ],
            ..Default::default()
        };
        let names: Vec<Vec<&str>> =
            cfg.layout().iter().map(|p| p.iter().map(|s| s.widget.as_str()).collect()).collect();
        assert_eq!(names, vec![vec!["b", "e"], vec!["a", "c", "d"]]);
    }

    #[test]
    fn example_config_parses() {
        let cfg: Publication = toml::from_str(include_str!("../config.example.toml")).unwrap();
        assert_eq!(cfg.sections.len(), 3);
    }

    #[test]
    fn old_editorial_option_becomes_a_section_on_top_of_page_one() {
        let dir = tempfile::tempdir().unwrap();
        let old = "pages = 2\n[llm]\nprovider = \"anthropic\"\neditorial = true\n\
                   [[sections]]\nwidget = \"weather\"\npage = 1\n";
        std::fs::write(Publication::path(dir.path()), old).unwrap();
        let cfg = Publication::load(dir.path()).unwrap();
        let widgets: Vec<(&str, u32)> = cfg.sections.iter().map(|s| (s.widget.as_str(), s.page)).collect();
        assert_eq!(widgets, vec![("editorial", 1), ("weather", 1)]);
        assert_eq!(cfg.llm.editorial, None);

        // Saved once, the old key is gone and loading again doesn't add a second editorial.
        cfg.save(dir.path()).unwrap();
        assert!(!std::fs::read_to_string(Publication::path(dir.path())).unwrap().contains("editorial = "));
        assert_eq!(Publication::load(dir.path()).unwrap(), cfg);

        // Off, or on without an LLM (it never printed anything then): nothing to migrate.
        for old in [
            "[llm]\nprovider = \"anthropic\"\neditorial = false\n",
            "[llm]\nprovider = \"none\"\neditorial = true\n",
        ] {
            std::fs::write(Publication::path(dir.path()), old).unwrap();
            assert!(Publication::load(dir.path()).unwrap().sections.is_empty(), "{old}");
        }
    }

    #[test]
    fn old_configs_load_in_english_and_keep_loading_with_per_widget_languages() {
        let dir = tempfile::tempdir().unwrap();
        let old = "title = \"Old\"\n[[sections]]\nwidget = \"puzzles\"\npage = 1\n[sections.settings]\n\
                   language = \"es\"\n[[sections]]\nwidget = \"onthisday\"\npage = 1\n\
                   [sections.settings]\nlanguage = \"de\"\n";
        std::fs::write(Publication::path(dir.path()), old).unwrap();
        let cfg = Publication::load(dir.path()).unwrap();
        assert_eq!(cfg.language, "en");
        for s in &cfg.sections {
            let w = crate::widgets::find(&s.widget).unwrap();
            let settings = crate::widgets::with_defaults(&w.fields(), &s.settings);
            assert_eq!(crate::widgets::check(&w.fields(), &settings), Ok(()), "{}", s.widget);
        }
        std::fs::write(Publication::path(dir.path()), "language = \"es\"\n").unwrap();
        assert_eq!(Publication::load(dir.path()).unwrap().language, "es");
    }

    #[test]
    fn old_sections_without_a_size_get_their_widget_default() {
        let dir = tempfile::tempdir().unwrap();
        let old = "pages = 1\n[[sections]]\nwidget = \"puzzles\"\npage = 1\n\
                   [[sections]]\nwidget = \"weather\"\npage = 1\n[[sections]]\nwidget = \"gone\"\npage = 1\n";
        std::fs::write(Publication::path(dir.path()), old).unwrap();
        let mut cfg = Publication::load(dir.path()).unwrap();
        let slots: Vec<Slot> = cfg.sections.iter().map(Section::slot).collect();
        assert_eq!(
            slots,
            [
                Slot::new(Size::Half, Width::Full),
                Slot::new(Size::Quarter, Width::Full),
                Slot::new(Size::Quarter, Width::Full) // unknown widget: room for its note
            ]
        );
        // Saving keeps them unset (the default can change), an explicit size round-trips.
        cfg.save(dir.path()).unwrap();
        assert!(!std::fs::read_to_string(Publication::path(dir.path())).unwrap().contains("size"));
        cfg.sections[1].size = Some(Size::Third);
        cfg.sections[1].width = Some(Width::Half);
        cfg.save(dir.path()).unwrap();
        let text = std::fs::read_to_string(Publication::path(dir.path())).unwrap();
        assert!(text.contains("size = \"third\"") && text.contains("width = \"half\""), "{text}");
        assert_eq!(Publication::load(dir.path()).unwrap(), cfg);
    }

    #[test]
    fn over_full_pages_are_reported() {
        let sized = |w: &str, page, size| Section { size: Some(size), ..section(w, page) };
        let mut cfg = Publication {
            pages: 2,
            sections: vec![
                sized("rss", 1, Size::Half),
                sized("rss", 1, Size::Half),
                sized("rss", 2, Size::Full),
            ],
            ..Default::default()
        };
        assert_eq!(cfg.page_use(), [12, 12]);
        assert_eq!(cfg.overfull(), None);
        cfg.sections.push(sized("weather", 1, Size::Quarter));
        cfg.sections.push(sized("weather", 2, Size::Third));
        assert_eq!(
            cfg.overfull().as_deref(),
            Some("page 1 is a quarter too full, page 2 is a third too full")
        );
    }

    #[test]
    fn layout_always_has_requested_pages() {
        let cfg = Publication { pages: 3, ..Default::default() };
        assert_eq!(cfg.layout().len(), 3);
        let cfg = Publication { pages: 0, ..Default::default() };
        assert_eq!(cfg.layout().len(), 1);
    }
}
