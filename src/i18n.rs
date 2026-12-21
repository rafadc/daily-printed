//! The publication language: every fixed text the printed issue shows, in one place.
//!
//! Strings are looked up by their English text, so English needs no table and a missing key
//! falls back to English. To add a language, add one entry to [`LANGUAGES`] with its table.

use chrono::{Datelike, NaiveDateTime};

pub struct Language {
    /// BCP 47 primary language subtag, e.g. "es".
    pub code: &'static str,
    /// Name used in the settings page and in LLM prompts ("Write in Spanish.").
    pub name: &'static str,
    /// English text → translation.
    pub table: &'static [(&'static str, &'static str)],
}

/// Languages offered in the settings. The first one is the default.
pub const LANGUAGES: &[Language] = &[
    Language { code: "en", name: "English", table: &[] },
    Language { code: "es", name: "Spanish", table: ES },
];

const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The language for a BCP 47 code ("es", "es-ES"), English for anything unknown.
pub fn language(code: &str) -> &'static Language {
    let primary = code.split(['-', '_']).next().unwrap_or_default();
    LANGUAGES.iter().find(|l| l.code.eq_ignore_ascii_case(primary)).unwrap_or(&LANGUAGES[0])
}

/// `en` in the publication language, or `en` itself when there is no translation.
pub fn t<'a>(lang: &str, en: &'a str) -> &'a str {
    language(lang).table.iter().find(|(k, _)| *k == en).map_or(en, |(_, v)| v)
}

/// [`t`], then each `{}` replaced by the next argument, in order.
pub fn tf(lang: &str, en: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::new();
    for (i, part) in t(lang, en).split("{}").enumerate() {
        if let Some(arg) = i.checked_sub(1).and_then(|i| args.get(i)) {
            out += &arg.to_string();
        }
        out += part;
    }
    out
}

/// A chrono format where `%A`/`%a` (weekday) and `%B`/`%b` (month) come out in the publication
/// language. The pattern itself is translated too, so languages can reorder it.
/// ponytail: short names are the first three letters of the long ones; fine for en and es.
pub fn date(lang: &str, d: NaiveDateTime, pattern: &str) -> String {
    let weekday = t(lang, WEEKDAYS[d.weekday().num_days_from_monday() as usize]);
    let month = t(lang, MONTHS[d.month0() as usize]);
    let short = |s: &str| s.chars().take(3).collect::<String>();
    let p = t(lang, pattern)
        .replace("%A", weekday)
        .replace("%a", &short(weekday))
        .replace("%B", month)
        .replace("%b", &short(month));
    d.format(&p).to_string()
}

/// Appended to every LLM system prompt.
pub fn write_in(lang: &str) -> String {
    format!(" Write in {}.", language(lang).name)
}

const ES: &[(&str, &str)] = &[
    // Dates
    ("Monday", "lunes"),
    ("Tuesday", "martes"),
    ("Wednesday", "miércoles"),
    ("Thursday", "jueves"),
    ("Friday", "viernes"),
    ("Saturday", "sábado"),
    ("Sunday", "domingo"),
    ("January", "enero"),
    ("February", "febrero"),
    ("March", "marzo"),
    ("April", "abril"),
    ("May", "mayo"),
    ("June", "junio"),
    ("July", "julio"),
    ("August", "agosto"),
    ("September", "septiembre"),
    ("October", "octubre"),
    ("November", "noviembre"),
    ("December", "diciembre"),
    ("%A, %-d %B %Y", "%A, %-d de %B de %Y"),
    ("%A %-d %B", "%A %-d de %B"),
    ("%b %-d", "%-d %b"),
    ("Today", "Hoy"),
    ("Tomorrow", "Mañana"),
    // Masthead, footer, notes
    ("Printed at home", "Impreso en casa"),
    ("No. 1 · Free", "N.º 1 · Gratis"),
    ("Page", "Página"),
    ("Could not load", "No se pudo cargar"),
    ("Could not load: {}", "No se pudo cargar: {}"),
    ("the widget crashed", "el widget ha fallado"),
    ("timed out", "se agotó el tiempo de espera"),
    ("not set up", "sin configurar"),
    // Default section titles
    ("Agenda", "Agenda"),
    ("Daily prompt", "Ejercicio del día"),
    ("From the editor", "Del editor"),
    ("Mail", "Correo"),
    ("Home", "Casa"),
    ("Markets", "Mercados"),
    ("On this day", "Tal día como hoy"),
    ("Listen & watch", "Para escuchar y ver"),
    ("Puzzles", "Pasatiempos"),
    ("Headlines", "Titulares"),
    ("Sports", "Deportes"),
    ("Today's tasks", "Tareas de hoy"),
    ("Departures", "Salidas"),
    ("Weather", "El tiempo"),
    // Agenda
    ("All day", "Todo el día"),
    ("Today · {}", "Hoy · {}"),
    ("Tomorrow · {}", "Mañana · {}"),
    ("Nothing scheduled.", "Nada previsto."),
    ("(no title)", "(sin título)"),
    ("Could not load calendar {}: {}", "No se pudo cargar el calendario {}: {}"),
    // Editorial
    ("Nothing else in today's issue yet.", "Todavía no hay nada más en la edición de hoy."),
    ("In today's issue", "En la edición de hoy"),
    ("p. {}", "pág. {}"),
    // Email
    ("unread", "sin leer"),
    ("flagged", "con marca"),
    ("from the last {} hours", "de las últimas {} horas"),
    ("No {} messages in {}.", "No hay mensajes {} en {}."),
    ("1 {} message in {}", "1 mensaje {} en {}"),
    ("{} {} messages in {}", "{} mensajes {} en {}"),
    ("(unknown sender)", "(remitente desconocido)"),
    ("(no subject)", "(sin asunto)"),
    // Hacker News
    ("{} · {} points · {} comments", "{} · {} puntos · {} comentarios"),
    // GitHub
    ("Awaiting your review", "Esperando tu revisión"),
    ("Your pull requests", "Tus pull requests"),
    ("Assigned issues", "Issues asignadas"),
    ("New releases", "Nuevas versiones"),
    ("Could not load releases", "No se pudieron cargar las versiones"),
    ("by {}", "de {}"),
    ("draft", "borrador"),
    ("CI passing", "CI correcta"),
    ("CI failing", "CI fallando"),
    ("CI running", "CI en curso"),
    ("no CI", "sin CI"),
    ("approved", "aprobada"),
    ("changes requested", "cambios solicitados"),
    ("updated {}", "actualizada el {}"),
    ("pre-release", "versión preliminar"),
    ("{} of {}", "{} de {}"),
    ("Nothing here.", "Nada por aquí."),
    ("no new release · latest {}, {}", "sin versiones nuevas · última {}, {}"),
    ("no releases yet", "aún sin versiones"),
    // Home Assistant
    ("Low battery", "Batería baja"),
    ("All batteries are fine.", "Todas las baterías están bien."),
    ("not found", "no encontrado"),
    ("unavailable", "no disponible"),
    ("unknown", "desconocido"),
    // Markets
    ("Lines: last 30 days.", "Líneas: últimos 30 días."),
    // On this day
    ("Born", "Nacimientos"),
    ("Died", "Defunciones"),
    ("{} BC", "{} a. C."),
    // Podcasts, RSS
    ("{} min ago", "hace {} min"),
    ("{} h ago", "hace {} h"),
    // Puzzles
    ("Sudoku · {}", "Sudoku · {}"),
    ("easy", "fácil"),
    ("medium", "media"),
    ("hard", "difícil"),
    ("Word search", "Sopa de letras"),
    ("Yesterday's solutions", "Soluciones de ayer"),
    // Sports
    ("Results", "Resultados"),
    ("Fixtures", "Próximos partidos"),
    ("v", "vs."),
    ("No matches for your teams.", "No hay partidos de tus equipos."),
    ("Not loaded: {}", "No se pudo cargar: {}"),
    // Tasks
    ("Nothing due. Enjoy the day.", "Nada pendiente. Disfruta del día."),
    ("{} task", "{} tarea"),
    ("{} tasks", "{} tareas"),
    (" · {} overdue", " · {} con retraso"),
    ("…and {} more", "…y {} más"),
    ("Overdue · {}", "Con retraso · {}"),
    // Transport
    ("No departures in this window.", "No hay salidas en esta franja."),
    (" cancelled", " cancelado"),
    // Trivia
    ("Trivia", "Pregunta del día"),
    ("Your answer:", "Tu respuesta:"),
    ("Answer", "Respuesta"),
    ("Yesterday's answer", "Respuesta de ayer"),
    ("Answer from {}", "Respuesta del {}"),
    ("Previous answer", "Respuesta anterior"),
    ("%-d %B", "%-d de %B"),
    // Weather
    ("Clear", "Despejado"),
    ("Mostly clear", "Mayormente despejado"),
    ("Partly cloudy", "Parcialmente nublado"),
    ("Overcast", "Cubierto"),
    ("Fog", "Niebla"),
    ("Drizzle", "Llovizna"),
    ("Rain", "Lluvia"),
    ("Heavy rain", "Lluvia intensa"),
    ("Freezing rain", "Lluvia helada"),
    ("Snow", "Nieve"),
    ("Thunderstorm", "Tormenta"),
    ("Unknown", "Desconocido"),
    (
        "{} · High {}{} · Low {}{} · Max chance of rain {}% · Sunrise {} · Sunset {}",
        "{} · Máx. {}{} · Mín. {}{} · Prob. máx. de lluvia {}% · Amanecer {} · Atardecer {}",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn day(s: &str) -> NaiveDateTime {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap().and_hms_opt(8, 30, 0).unwrap()
    }

    #[test]
    fn spanish_strings_and_dates() {
        assert_eq!(t("es", "Departures"), "Salidas");
        assert_eq!(t("es-ES", "Printed at home"), "Impreso en casa");
        assert_eq!(
            tf("es", "{} {} messages in {}", &[&3, &"sin leer", &"INBOX"]),
            "3 mensajes sin leer en INBOX"
        );
        assert_eq!(date("es", day("2026-12-19"), "%A, %-d %B %Y"), "sábado, 19 de diciembre de 2026");
        assert_eq!(date("es", day("2026-01-05"), "%a %-d %b, %H:%M"), "lun 5 ene, 08:30");
        assert_eq!(write_in("es"), " Write in Spanish.");
    }

    #[test]
    fn english_is_the_fallback() {
        assert_eq!(t("en", "Departures"), "Departures");
        assert_eq!(t("xx", "Departures"), "Departures");
        assert_eq!(t("es", "a key nobody translated"), "a key nobody translated");
        assert_eq!(
            tf("fr", "{} · {} points · {} comments", &[&"a.com", &3, &4]),
            "a.com · 3 points · 4 comments"
        );
        assert_eq!(date("en", day("2026-12-19"), "%A, %-d %B %Y"), "Saturday, 19 December 2026");
        assert_eq!(date("en", day("2026-09-01"), "%a %-d %b"), "Tue 1 Sep");
        assert_eq!(language("pt-BR").code, "en");
    }

    #[test]
    fn every_translation_keeps_its_placeholders() {
        for l in LANGUAGES {
            for (en, tr) in l.table {
                assert_eq!(en.matches("{}").count(), tr.matches("{}").count(), "{}: {en:?}", l.code);
            }
        }
    }
}
