use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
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
    /// migrate old configs (see [`Config::migrate`]), never written back.
    #[serde(skip_serializing)]
    pub editorial: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    /// Widget id from the registry, e.g. "hackernews".
    pub widget: String,
    /// 1-based page this section is printed on.
    pub page: u32,
    /// Widget-specific settings (see `Widget::fields`).
    #[serde(default)]
    pub settings: toml::Table,
}

impl Default for Config {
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

impl Config {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("config.toml")
    }

    /// Missing file = defaults.
    pub fn load(data_dir: &Path) -> Result<Self> {
        let path = Self::path(data_dir);
        match std::fs::read_to_string(&path) {
            Ok(s) => {
                let mut cfg: Self =
                    toml::from_str(&s).with_context(|| format!("parsing {}", path.display()))?;
                cfg.migrate();
                Ok(cfg)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// The editorial used to be a special block on top of page 1, written when `llm.editorial`
    /// was on and an LLM was configured. Put an editorial section in the same place instead.
    fn migrate(&mut self) {
        let llm_on = !matches!(self.llm.provider.as_str(), "" | "none");
        let id = crate::widgets::editorial::ID;
        if self.llm.editorial.take() == Some(true) && llm_on && !self.sections.iter().any(|s| s.widget == id)
        {
            self.sections.insert(0, Section { widget: id.into(), page: 1, settings: toml::Table::new() });
        }
    }

    /// Atomic write (temp file + rename) so a crash never leaves a half-written config.
    pub fn save(&self, data_dir: &Path) -> Result<()> {
        std::fs::create_dir_all(data_dir)?;
        let path = Self::path(data_dir);
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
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
        Section { widget: widget.into(), page, settings: toml::Table::new() }
    }

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config { pages: 2, ..Default::default() };
        cfg.printer.name = "Office".into();
        cfg.llm.provider = "anthropic".into();
        let mut s = section("hackernews", 1);
        s.settings.insert("count".into(), 7.into());
        cfg.sections.push(s);
        cfg.sections.push(section("weather", 2));
        cfg.save(dir.path()).unwrap();
        assert_eq!(Config::load(dir.path()).unwrap(), cfg);
    }

    #[test]
    fn missing_file_is_default_and_partial_file_fills_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Config::load(dir.path()).unwrap(), Config::default());
        std::fs::write(Config::path(dir.path()), "pages = 3\n[printer]\nname = \"x\"\n").unwrap();
        let cfg = Config::load(dir.path()).unwrap();
        assert_eq!(cfg.pages, 3);
        assert!(cfg.printer.duplex);
        assert_eq!(cfg.schedule.time, "07:00");
    }

    #[test]
    fn layout_groups_by_page_keeping_order_and_clamping() {
        let cfg = Config {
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
        let cfg: Config = toml::from_str(include_str!("../config.example.toml")).unwrap();
        assert_eq!(cfg.sections.len(), 3);
    }

    #[test]
    fn old_editorial_option_becomes_a_section_on_top_of_page_one() {
        let dir = tempfile::tempdir().unwrap();
        let old = "pages = 2\n[llm]\nprovider = \"anthropic\"\neditorial = true\n\
                   [[sections]]\nwidget = \"weather\"\npage = 1\n";
        std::fs::write(Config::path(dir.path()), old).unwrap();
        let cfg = Config::load(dir.path()).unwrap();
        let widgets: Vec<(&str, u32)> = cfg.sections.iter().map(|s| (s.widget.as_str(), s.page)).collect();
        assert_eq!(widgets, vec![("editorial", 1), ("weather", 1)]);
        assert_eq!(cfg.llm.editorial, None);

        // Saved once, the old key is gone and loading again doesn't add a second editorial.
        cfg.save(dir.path()).unwrap();
        assert!(!std::fs::read_to_string(Config::path(dir.path())).unwrap().contains("editorial = "));
        assert_eq!(Config::load(dir.path()).unwrap(), cfg);

        // Off, or on without an LLM (it never printed anything then): nothing to migrate.
        for old in [
            "[llm]\nprovider = \"anthropic\"\neditorial = false\n",
            "[llm]\nprovider = \"none\"\neditorial = true\n",
        ] {
            std::fs::write(Config::path(dir.path()), old).unwrap();
            assert!(Config::load(dir.path()).unwrap().sections.is_empty(), "{old}");
        }
    }

    #[test]
    fn old_configs_load_in_english_and_keep_loading_with_per_widget_languages() {
        let dir = tempfile::tempdir().unwrap();
        let old = "title = \"Old\"\n[[sections]]\nwidget = \"puzzles\"\npage = 1\n[sections.settings]\n\
                   language = \"es\"\n[[sections]]\nwidget = \"onthisday\"\npage = 1\n\
                   [sections.settings]\nlanguage = \"de\"\n";
        std::fs::write(Config::path(dir.path()), old).unwrap();
        let cfg = Config::load(dir.path()).unwrap();
        assert_eq!(cfg.language, "en");
        for s in &cfg.sections {
            let w = crate::widgets::find(&s.widget).unwrap();
            let settings = crate::widgets::with_defaults(&w.fields(), &s.settings);
            assert_eq!(crate::widgets::check(&w.fields(), &settings), Ok(()), "{}", s.widget);
        }
        std::fs::write(Config::path(dir.path()), "language = \"es\"\n").unwrap();
        assert_eq!(Config::load(dir.path()).unwrap().language, "es");
    }

    #[test]
    fn layout_always_has_requested_pages() {
        let cfg = Config { pages: 3, ..Default::default() };
        assert_eq!(cfg.layout().len(), 3);
        let cfg = Config { pages: 0, ..Default::default() };
        assert_eq!(cfg.layout().len(), 1);
    }
}
