//! Watchlist of stocks, ETFs, indices and cryptocurrencies with a 30-day sparkline.
//!
//! Stock data comes from the Yahoo Finance chart endpoint. It is **unofficial and
//! undocumented** and may change or start rejecting requests at any time; it sits behind
//! [`Provider`] so another source can replace it without touching the rest of the widget.
//! Crypto data comes from the CoinGecko public API (no key needed, rate limited).

use super::{Ctx, Field, FieldKind, Output, Widget, fit_n, get_str, problem, text};
use crate::i18n::t;
use crate::slot::{Size, Slot, Width};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_TICKERS: usize = 20;
const CURRENCIES: &[&str] = &["usd", "eur", "gbp", "jpy", "chf", "cad", "aud"];

pub struct Markets;

#[async_trait]
impl Widget for Markets {
    fn id(&self) -> &'static str {
        "markets"
    }
    fn name(&self) -> &'static str {
        "Markets"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Quarter, Width::Full)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Markets"),
            Field::new(
                "tickers",
                "Tickers, comma separated: Yahoo symbols (AAPL, ^GSPC, VWCE.DE) or crypto:<CoinGecko id> (crypto:bitcoin)",
                FieldKind::Text,
                "^GSPC, ^IXIC, ^STOXX50E, AAPL, crypto:bitcoin, crypto:ethereum",
            ),
            Field::new("currency", "Currency for crypto prices", FieldKind::Select(CURRENCIES), "usd"),
            Field::new("sparkline", "Show 30-day sparklines", FieldKind::Bool, true),
        ]
    }

    fn setup(&self, s: &toml::Table) -> Option<String> {
        problem(parse_tickers(get_str(s, "tickers")))
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let tickers = parse_tickers(get_str(s, "tickers"))?;
        let currency = get_str(s, "currency");
        let rows = futures::future::join_all(tickers.iter().map(|t| async move {
            let r = quote(ctx.http, t, currency).await;
            (t.symbol.clone(), r)
        }))
        .await;
        if let Some(Err(e)) = rows.iter().all(|(_, r)| r.is_err()).then(|| &rows[0].1) {
            bail!("{e:#}");
        }
        let sparkline = s.get("sparkline").and_then(|v| v.as_bool()).unwrap_or(true);
        Ok(render(&rows, sparkline, ctx.room.columns(2) > 1, ctx.lang))
    }
}

#[derive(Debug, PartialEq)]
pub enum Kind {
    Stock,
    Crypto,
}

#[derive(Debug, PartialEq)]
pub struct Ticker {
    pub kind: Kind,
    pub symbol: String,
}

/// Parse the `tickers` setting: comma or newline separated, `crypto:` prefix for CoinGecko ids,
/// optional `stock:` prefix for Yahoo symbols.
pub fn parse_tickers(s: &str) -> Result<Vec<Ticker>> {
    let mut out = vec![];
    for item in s.split([',', '\n']).map(str::trim).filter(|i| !i.is_empty()) {
        let (kind, sym) = match item.split_once(':') {
            Some((k, sym)) if k.trim().eq_ignore_ascii_case("crypto") => {
                (Kind::Crypto, sym.trim().to_lowercase())
            }
            Some((k, sym)) if k.trim().eq_ignore_ascii_case("stock") => {
                (Kind::Stock, sym.trim().to_uppercase())
            }
            Some(_) => bail!("invalid ticker {item:?}: use SYMBOL or crypto:<id>"),
            None => (Kind::Stock, item.to_uppercase()),
        };
        let ok = !sym.is_empty()
            && sym.len() <= 40
            && sym.chars().all(|c| c.is_ascii_alphanumeric() || "^.-=_".contains(c));
        if !ok {
            bail!("invalid ticker {item:?}");
        }
        out.push(Ticker { kind, symbol: sym });
    }
    if out.is_empty() {
        bail!("add at least one ticker");
    }
    if out.len() > MAX_TICKERS {
        bail!("too many tickers ({}), the maximum is {MAX_TICKERS}", out.len());
    }
    Ok(out)
}

#[derive(Debug, PartialEq)]
pub struct Quote {
    pub name: String,
    pub price: f64,
    /// Daily change in percent.
    pub change: Option<f64>,
    pub currency: String,
    /// About 30 days of prices, oldest first.
    pub history: Vec<f64>,
}

/// A price data source: builds the request URL and parses the response, so parsing is
/// testable without the network.
pub trait Provider: Sync {
    fn url(&self, symbol: &str, currency: &str) -> String;
    fn parse(&self, body: &str, symbol: &str, currency: &str) -> Result<Quote>;
}

/// Yahoo Finance chart endpoint (unofficial, no key).
pub struct Yahoo;
/// CoinGecko public API (no key).
pub struct CoinGecko;

async fn quote(http: &reqwest::Client, t: &Ticker, currency: &str) -> Result<Quote> {
    let p: &dyn Provider = match t.kind {
        Kind::Stock => &Yahoo,
        Kind::Crypto => &CoinGecko,
    };
    let res = http.get(p.url(&t.symbol, currency)).timeout(TIMEOUT).send().await?;
    let status = res.status();
    let body = res.text().await?;
    // Yahoo explains unknown symbols in a 404 body, so try the body before the status.
    p.parse(&body, &t.symbol, currency).with_context(|| format!("{}: HTTP {status}", t.symbol))
}

impl Provider for Yahoo {
    fn url(&self, symbol: &str, _: &str) -> String {
        let mut url = reqwest::Url::parse("https://query1.finance.yahoo.com/v8/finance/chart/").unwrap();
        url.path_segments_mut().unwrap().pop_if_empty().push(symbol);
        url.query_pairs_mut().append_pair("range", "1mo").append_pair("interval", "1d");
        url.into()
    }

    fn parse(&self, body: &str, symbol: &str, _: &str) -> Result<Quote> {
        #[derive(Deserialize)]
        struct Raw {
            chart: Chart,
        }
        #[derive(Deserialize)]
        struct Chart {
            result: Option<Vec<Res>>,
            error: Option<Err>,
        }
        #[derive(Deserialize)]
        struct Err {
            description: String,
        }
        #[derive(Deserialize)]
        struct Res {
            meta: Meta,
            indicators: Ind,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Meta {
            currency: Option<String>,
            short_name: Option<String>,
            regular_market_price: f64,
            regular_market_change_percent: Option<f64>,
        }
        #[derive(Deserialize)]
        struct Ind {
            quote: Vec<Q>,
        }
        #[derive(Deserialize)]
        struct Q {
            close: Vec<Option<f64>>,
        }
        let raw: Raw = serde_json::from_str(body).context("unexpected Yahoo Finance response")?;
        if let Some(e) = raw.chart.error {
            bail!("{symbol}: {}", e.description);
        }
        let r = raw.chart.result.and_then(|r| r.into_iter().next()).context("no data")?;
        let history: Vec<f64> = r
            .indicators
            .quote
            .into_iter()
            .next()
            .map(|q| q.close.into_iter().flatten().collect())
            .unwrap_or_default();
        let change = r.meta.regular_market_change_percent.or_else(|| match history.as_slice() {
            [.., a, b] if *a != 0.0 => Some((b / a - 1.0) * 100.0),
            _ => None,
        });
        Ok(Quote {
            name: r.meta.short_name.unwrap_or_else(|| symbol.to_string()),
            price: r.meta.regular_market_price,
            change,
            currency: r.meta.currency.unwrap_or_default(),
            history,
        })
    }
}

impl Provider for CoinGecko {
    fn url(&self, id: &str, currency: &str) -> String {
        // Hourly points for 30 days: the last one is the current price, 24 back is yesterday.
        format!("https://api.coingecko.com/api/v3/coins/{id}/market_chart?vs_currency={currency}&days=30")
    }

    fn parse(&self, body: &str, id: &str, currency: &str) -> Result<Quote> {
        #[derive(Deserialize)]
        struct Raw {
            prices: Option<Vec<(f64, f64)>>,
            error: Option<String>,
        }
        let raw: Raw = serde_json::from_str(body).context("unexpected CoinGecko response")?;
        if let Some(e) = raw.error {
            bail!("{id}: {e}");
        }
        let prices = raw.prices.unwrap_or_default();
        let &(last_t, price) = prices.last().context("no prices")?;
        let day_ago = prices.iter().find(|(t, _)| *t >= last_t - 86_400_000.0).map(|p| p.1);
        let mut name = id.replace('-', " ");
        name[..1].make_ascii_uppercase();
        Ok(Quote {
            name,
            price,
            change: day_ago.filter(|a| *a != 0.0).map(|a| (price / a - 1.0) * 100.0),
            currency: currency.to_uppercase(),
            history: prices.into_iter().map(|p| p.1).collect(),
        })
    }
}

/// "12,345.67"; more decimals for prices under 1.
fn fmt_price(p: f64) -> String {
    let s = format!("{:.*}", if p.abs() < 1.0 { 4 } else { 2 }, p.abs());
    let (int, dec) = s.split_once('.').unwrap_or((&s, ""));
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{}{grouped}.{dec}", if p < 0.0 { "-" } else { "" })
}

/// "▲ 1.46%" / "▼ 0.20%": arrows keep the direction readable in black & white.
fn fmt_change(c: Option<f64>) -> String {
    match c {
        Some(c) if c >= 0.005 => format!("▲ {:.2}%", c),
        Some(c) if c <= -0.005 => format!("▼ {:.2}%", -c),
        Some(_) => "= 0.00%".into(),
        None => "—".into(),
    }
}

/// A Typst polyline of the series scaled into a `w`×`h` pt box, with a dot on the last price.
fn sparkline(history: &[f64], w: f64, h: f64) -> String {
    // ponytail: plain decimation to ~60 points, fine for a 2 cm wide line.
    let step = history.len().div_ceil(60).max(1);
    let mut pts: Vec<f64> = history.iter().copied().step_by(step).collect();
    if let Some(&last) = history.last() {
        if history.len() > 1 && (history.len() - 1) % step != 0 {
            pts.push(last);
        }
    }
    if pts.len() < 2 {
        return String::new();
    }
    let (lo, hi) = pts.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &p| (lo.min(p), hi.max(p)));
    let span = if hi > lo { hi - lo } else { 1.0 };
    let xy = |i: usize, p: f64| (w * i as f64 / (pts.len() - 1) as f64, h - h * (p - lo) / span);
    let segs: Vec<String> = pts
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            let (x, y) = xy(i, p);
            format!("curve.{}(({x:.1}pt, {y:.1}pt))", if i == 0 { "move" } else { "line" })
        })
        .collect();
    let (ex, ey) = xy(pts.len() - 1, *pts.last().unwrap());
    format!(
        "box(width: {w}pt, height: {h}pt, {{ place(curve(stroke: 0.7pt + black, {})); \
         place(dx: {:.1}pt, dy: {:.1}pt, circle(radius: 1.1pt, fill: accent, stroke: none)) }})",
        segs.join(", "),
        ex - 1.1,
        ey - 1.1
    )
}

/// As many rows as fit, in two side-by-side tables when `two` (newspaper columns).
fn render(rows: &[(String, Result<Quote>)], spark: bool, two: bool, lang: &str) -> Output {
    let cols = if spark { "(1fr, auto, auto, auto)" } else { "(1fr, auto, auto)" };
    let cells: Vec<String> = rows
            .iter()
            .map(|(sym, q)| match q {
                Ok(q) => {
                    let mut c = format!(
                        "[#text(weight: \"bold\", {}) #h(0.2em) #text(size: 6.5pt, fill: muted, {})], \
                         [#text(weight: \"bold\", {}) #text(size: 6.5pt, fill: muted, {})], \
                         text(weight: \"bold\", {})",
                        text(&q.name),
                        // CoinGecko ids repeat the name; only show symbols that add something.
                        text(if q.name.eq_ignore_ascii_case(&sym.replace('-', " ")) { "" } else { sym }),
                        text(&fmt_price(q.price)),
                        text(&q.currency),
                        text(&fmt_change(q.change)),
                    );
                    if spark {
                        c.push_str(&format!(", {}", sparkline(&q.history, 52.0, 11.0)));
                    }
                    c
                }
                Err(_) => {
                    let n = if spark { 3 } else { 2 };
                    format!(
                        "text(weight: \"bold\", {}), table.cell(colspan: {n}, text(size: 7.5pt, style: \"italic\", fill: muted, {}))",
                        text(sym),
                        text(t(lang, "unavailable"))
                    )
                }
            })
            .map(|c| format!("({c},)"))
            .collect();
    let mrows = if cells.is_empty() { "()".to_string() } else { format!("({},)", cells.join(",\n")) };
    let note = if spark {
        format!("v(0.2em); text(size: 6.5pt, fill: muted, {})", text(t(lang, "Lines: last 30 days.")))
    } else {
        String::new()
    };
    let build = if two && rows.len() >= 4 {
        "{ let h = calc.quo(k + 1, 2); grid(columns: (1fr, 1fr), column-gutter: 1.4em, \
         mtable(mrows.slice(0, h)), mtable(mrows.slice(h, k))) }"
    } else {
        "mtable(mrows.slice(0, k))"
    };
    let typst = format!(
        "#set par(justify: false)\n#let mrows = {mrows}\n\
         #let mtable(rs) = table(columns: {cols}, stroke: (x, y) => (bottom: 0.4pt + muted), inset: (x: 3pt, y: 4pt), \
         align: (x, y) => if x == 0 {{ left + horizon }} else {{ right + horizon }}, ..rs.flatten())\n{}",
        fit_n(rows.len(), rows.len(), &format!("{{ {build}; {note} }}"))
    );
    let digest = rows
        .iter()
        .map(|(sym, q)| match q {
            Ok(q) => format!("{} {} {} ({})", q.name, fmt_price(q.price), q.currency, fmt_change(q.change)),
            Err(e) => format!("{sym} unavailable ({e:#})"),
        })
        .collect::<Vec<_>>()
        .join("; ");
    Output { typst, digest: format!("Markets: {digest}") }
}

#[cfg(test)]
pub(crate) fn oversized(room: &crate::slot::Room) -> String {
    let rows: Vec<(String, Result<Quote>)> = (0..120)
        .map(|i| {
            let q = Quote {
                name: format!("Company {i} {}", super::long(8)),
                price: 1234.5,
                change: Some(-1.2),
                currency: "USD".into(),
                history: (0..30).map(f64::from).collect(),
            };
            (format!("T{i}"), if i % 7 == 0 { Err(anyhow::anyhow!("down")) } else { Ok(q) })
        })
        .collect();
    render(&rows, true, room.columns(2) > 1, "en").typst
}

/// The recorded quotes, for the sample issue in `docs/`.
#[cfg(test)]
pub(crate) fn sample(room: &crate::slot::Room) -> String {
    let yahoo = include_str!("../../tests/fixtures/markets-yahoo.json");
    let gecko = include_str!("../../tests/fixtures/markets-coingecko.json");
    let rows = vec![
        ("^GSPC".to_string(), Yahoo.parse(yahoo, "^GSPC", "usd")),
        ("bitcoin".to_string(), CoinGecko.parse(gecko, "bitcoin", "eur")),
    ];
    render(&rows, true, room.columns(2) > 1, "en").typst
}

#[cfg(test)]
mod tests {
    use super::*;

    const YAHOO: &str = include_str!("../../tests/fixtures/markets-yahoo.json");
    const GECKO: &str = include_str!("../../tests/fixtures/markets-coingecko.json");

    #[test]
    fn parses_tickers() {
        let t = parse_tickers(" ^gspc, crypto:Bitcoin\nstock:vwce.de ,, ").unwrap();
        assert_eq!(
            t,
            vec![
                Ticker { kind: Kind::Stock, symbol: "^GSPC".into() },
                Ticker { kind: Kind::Crypto, symbol: "bitcoin".into() },
                Ticker { kind: Kind::Stock, symbol: "VWCE.DE".into() },
            ]
        );
        assert!(parse_tickers("").is_err());
        assert!(parse_tickers("bond:x").is_err());
        assert!(parse_tickers("AAPL/../x").is_err());
        assert!(parse_tickers(&vec!["A"; 21].join(",")).is_err());
    }

    #[test]
    fn parses_yahoo_fixture() {
        let q = Yahoo.parse(YAHOO, "^GSPC", "usd").unwrap();
        assert_eq!(q.name, "S&P 500");
        assert_eq!(q.currency, "USD");
        assert_eq!(q.price, 7301.33);
        assert_eq!(q.change, Some(1.455));
        assert_eq!(q.history.len(), 21);
    }

    #[test]
    fn yahoo_change_falls_back_to_closes_and_reports_errors() {
        let mut v: serde_json::Value = serde_json::from_str(YAHOO).unwrap();
        v["chart"]["result"][0]["meta"].as_object_mut().unwrap().remove("regularMarketChangePercent");
        let q = Yahoo.parse(&v.to_string(), "^GSPC", "usd").unwrap();
        assert!((q.change.unwrap() - 1.4553).abs() < 0.001, "{:?}", q.change);
        let err = r#"{"chart":{"result":null,"error":{"code":"Not Found","description":"No data found, symbol may be delisted"}}}"#;
        assert!(Yahoo.parse(err, "NOPE", "usd").unwrap_err().to_string().contains("delisted"));
        assert!(Yahoo.parse("<html>", "X", "usd").is_err());
    }

    #[test]
    fn yahoo_url_escapes_symbol() {
        assert_eq!(
            Yahoo.url("^GSPC", "usd"),
            "https://query1.finance.yahoo.com/v8/finance/chart/%5EGSPC?range=1mo&interval=1d"
        );
    }

    #[test]
    fn parses_coingecko_fixture() {
        let q = CoinGecko.parse(GECKO, "bitcoin", "eur").unwrap();
        assert_eq!(q.name, "Bitcoin");
        assert_eq!(q.currency, "EUR");
        assert_eq!(q.history.len(), 721);
        assert_eq!(q.price, *q.history.last().unwrap());
        assert!(q.change.unwrap().abs() < 20.0);
        assert!(CoinGecko.parse(r#"{"error":"coin not found"}"#, "nope", "eur").is_err());
    }

    #[test]
    fn formats_numbers() {
        assert_eq!(fmt_price(7301.333), "7,301.33");
        assert_eq!(fmt_price(1234567.0), "1,234,567.00");
        assert_eq!(fmt_price(0.12345), "0.1235");
        assert_eq!(fmt_price(-999.5), "-999.50");
        assert_eq!(fmt_change(Some(1.455)), "▲ 1.46%");
        assert_eq!(fmt_change(Some(-0.2)), "▼ 0.20%");
        assert_eq!(fmt_change(None), "—");
    }

    #[test]
    fn sparkline_is_decimated_and_flat_series_is_safe() {
        let s = sparkline(&(0..721).map(f64::from).collect::<Vec<_>>(), 52.0, 11.0);
        assert!(s.matches("curve.").count() <= 63, "{s}");
        assert!(s.contains("(52.0pt, 0.0pt)"), "last point at top right: {s}");
        assert!(sparkline(&[5.0, 5.0], 52.0, 11.0).contains("curve.line"));
        assert_eq!(sparkline(&[5.0], 52.0, 11.0), "");
    }

    #[test]
    fn renders_rows_and_failures() {
        let rows = vec![
            ("^GSPC".to_string(), Yahoo.parse(YAHOO, "^GSPC", "usd")),
            ("bitcoin".to_string(), CoinGecko.parse(GECKO, "bitcoin", "eur")),
            ("NOPE".to_string(), Err(anyhow::anyhow!("not found"))),
            ("AAPL".to_string(), Yahoo.parse(YAHOO, "AAPL", "usd")),
        ];
        let out = render(&rows, true, true, "en");
        assert!(out.typst.contains("grid(columns: (1fr, 1fr)"));
        assert!(out.typst.contains("\"unavailable\""));
        assert!(out.digest.contains("S&P 500 7,301.33 USD (▲ 1.46%)"), "{}", out.digest);
        assert!(out.digest.contains("NOPE unavailable (not found)"));
        assert!(!render(&rows[..1], false, true, "en").typst.contains("curve"));
    }
}
