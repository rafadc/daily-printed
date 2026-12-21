# Contributing

Thanks for helping! Issues and pull requests are welcome.

## Development

```sh
cargo run -- --data-dir ./dev-data --dry-run serve   # settings page on :8080
cargo run -- --data-dir ./dev-data preview out.pdf   # build a PDF
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
```

Tests must not use the network: put recorded API responses in `tests/fixtures/`
and test the parsing. Use fake places, names and printers in examples and fixtures,
and never commit real configs or API keys.

## Layout

| File | What |
|---|---|
| `src/main.rs` | CLI, the legacy `config.toml` migration on startup and the daily scheduler |
| `src/config.rs` | `Publication` model, load/save, the publications on disk (create, rename, duplicate, delete, migrate), page layout |
| `src/slot.rs` | Slots: section sizes and widths, how a page's sections are placed, the room each one gets |
| `src/web.rs` | Publication list and make-up page (axum, plain HTML forms) |
| `src/issue.rs` | Builds an issue (fetch sections, then editorials, render) and prints it with `lp` |
| `src/render.rs` | Typst template and PDF compilation |
| `src/llm.rs` | `Llm` trait with Anthropic and OpenAI-compatible providers |
| `src/widgets/` | The widget trait, registry and widgets |

## Writing a widget

A widget turns some data into one section of the paper. Users can add it several
times, each instance with its own settings and page.

1. Create `src/widgets/my_widget.rs`:

```rust
use super::{Ctx, Field, FieldKind, Output, Widget, get_str, text};
use anyhow::Result;
use async_trait::async_trait;

pub struct Quote;

#[async_trait]
impl Widget for Quote {
    fn id(&self) -> &'static str { "quote" }          // stored in publication.toml, never change it
    fn name(&self) -> &'static str { "Quote of the day" }

    // Rendered as form fields on the settings page. Defaults fill missing keys.
    // A "title" field, if present, is used as the section heading.
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Quote of the day"),
            Field::new("author", "Author", FieldKind::Text, "Anonymous"),
        ]
    }

    async fn fetch(&self, settings: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        // ctx.http is a shared reqwest client; ctx.llm is Some(..) when an LLM is configured.
        let quote = "Simplicity is prerequisite for reliability.";
        let author = get_str(settings, "author");
        Ok(Output {
            // Typst markup. ALWAYS pass external text through `text()`, which makes a
            // Typst string literal, so `#`, `*`, `$`… in the data can't break the layout.
            typst: format!("#text(size: 14pt, style: \"italic\", {})\\\n— #{}", text(quote), text(author)),
            // Plain text the editorial widget reads to sum up the issue.
            digest: format!("Quote: {quote} ({author})"),
        })
    }
}
```

2. Register it in `src/widgets/mod.rs`: add `pub mod my_widget;` and
   `Box::new(my_widget::Quote)` to `registry()`.
3. Optionally give it a default size with `fn slot(&self) -> Slot` (a third of the page,
   full width, if you don't).

### Fitting the slot

Every section prints in a fixed box on its page, its slot (see
`knowledge/Slot.md`). The box clips, so nothing ever spills onto another section or
another sheet, but clipping alone cuts text mid-line. Make the content fit:

- `ctx.room` is the space you have (`width_mm`, `height_mm`, `columns(n)` for how many
  text columns to use, `items(lines_each, cols)` for a rough count). Use it to fetch,
  summarize or ask the LLM for no more than fits.
- Print lists with `widgets::fit(&items, cols, total)`: each item is a Typst
  expression (`[...]`, `block(...)`), and the renderer measures them, shows as many
  whole items as fit down the columns and ends with "…and N more" (`total` counts the
  items you didn't pass too). `fit_with` takes extra options such as `head: kicker(..)`
  for a heading above the list.
- For tables, `widgets::fit_n(n, total, "k => ...")` shows the largest `k` rows that fit.
- For prose (LLM text), `widgets::prose(text, cols)` ends after the last whole sentence
  that fits.
- Typst's `layout` sees the whole slot, not what is left of it: put headings in the
  `head:` of `fit`, or inside the content you fit, never loose above it.

That's it: it shows up under *Add a section* on the settings page.

Guidelines:

- Errors (and panics) from `fetch`, and Typst that fails to compile, don't break the
  issue: the section prints "Could not load: …" instead. Settings are checked
  against `fields()` (e.g. a `Select` only accepts its options) before `fetch` runs
  and when the settings form is saved. Inside a list (like stories), skip or degrade
  single items rather than failing the whole section.
- The printed issue is for reading, never for configuring: no "add a token" or "set
  a URL" on paper. Return what the settings still lack from `setup()`; the make-up
  shows it on the section's block, and the issue only prints "not set up" without
  calling `fetch`. A section that can print part of its content without some setting
  (like GitHub releases without a token) prints that part, and says what is missing
  in the field's label.
- Mark a setting the section can't print without, and that has no default or
  environment fallback, with `.required()` (e.g. a stop name). A new section is
  still added with it empty; the make-up flags it on the block until it's filled in.
- A widget that must remember something between issues (e.g. Trivia's last questions)
  keeps a small file in the publication's directory, `ctx.dir`, which is `None` in tests.
- Set timeouts on slow calls; the whole section is cut off after 3 minutes.
- Everything must work without an LLM. Use `ctx.llm` only to improve the output,
  and fall back when it fails.
- In the Typst snippet you can use `accent` (red in color mode, black in B&W),
  `muted` (grey), `kicker(..)`, `fit(..)`, `fit-n(..)`, `prose(..)`, `table(..)` and
  anything else in Typst (but no `pagebreak`: a section never leaves its slot).
  Keep it readable in black & white.
- An issue has one language, `ctx.lang` (a BCP 47 code). Pass every fixed text you
  print through `i18n::t(ctx.lang, "English text")` (or `i18n::tf` with `{}` arguments,
  `i18n::date` for dates) and add its translation to the tables in `src/i18n.rs`;
  missing ones fall back to English. Append `i18n::write_in(ctx.lang)` to LLM system
  prompts, and ask APIs for that language when they take one. Don't add a per-widget
  language setting.
- Add a test with a fixture for any parsing logic.
- Put the most important item on the first line of `digest`: without an LLM the
  editorial prints that line as the section's headline.

### Adding a language

Add one `Language` entry (code, English name, table) to `LANGUAGES` in
`src/i18n.rs`. Its table maps the English text of every fixed string to the
translation, including the weekday and month names and the date patterns; anything
missing falls back to English. The new language then shows up in the settings.

### Credentials

Declare tokens, passwords and private URLs as `FieldKind::Secret` with an empty
default. The settings page shows a password input that never contains the stored
value; submitting it blank keeps the stored value and a "Forget stored value" box
removes it. Never put a secret in `Output`, error messages or logs.

Also accept an environment variable, so the secret can stay out of `publication.toml`.
The stored value wins; the variable is the fallback (like the LLM API key):

```rust
Field::new("token", "API token (or DAILY_PRINTED_MYSERVICE_TOKEN)", FieldKind::Secret, ""),

// in fetch:
let token = match get_str(settings, "token") {
    "" => std::env::var("DAILY_PRINTED_MYSERVICE_TOKEN").unwrap_or_default(),
    t => t.to_string(),
};
```
