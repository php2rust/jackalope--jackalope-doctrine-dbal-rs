//! Upstream: jackalope/jackalope-doctrine-dbal src/Jackalope/Transport/DoctrineDBAL/Util/Xpath.php

use std::mem;

/// Makes texts safe for an `XPath` expression that is in a string of SQL.
#[derive(Debug, Clone, Copy)]
pub struct Xpath;

impl Xpath {
    /// Writes each backslash two times.
    #[must_use]
    pub fn escape_backslashes(query: &str) -> String {
        query.replace('\\', "\\\\")
    }

    /// The text as a string of `XPath` in double quotes, in a string of SQL.
    ///
    /// `XPath` 1.0 has no escape characters. Thus a text with quotes becomes
    /// a call of `concat()`.
    #[must_use]
    pub fn escape(query: &str) -> String {
        Self::escape_with(query, "\"", true)
    }

    /// [`Xpath::escape`] with other quotes around the text.
    ///
    /// `double_escape_single_quote` writes each single quote two times, as
    /// SQL needs it.
    #[must_use]
    pub fn escape_with(query: &str, enclosure: &str, double_escape_single_quote: bool) -> String {
        if !query.contains(['\'', '"']) {
            return format!("{enclosure}{query}{enclosure}");
        }
        let (single_quote, double_quote) = if double_escape_single_quote {
            ("\"''\"", "''\"''")
        } else {
            ("\"'\"", "'\"'")
        };

        let mut parts = Vec::new();
        let mut current = String::new();
        for character in query.chars() {
            let quote = match character {
                '\'' => single_quote,
                '"' => double_quote,
                other => {
                    current.push(other);
                    continue;
                }
            };
            if !current.is_empty() {
                parts.push(format!("{enclosure}{}{enclosure}", mem::take(&mut current)));
            }
            parts.push(quote.to_owned());
        }
        // PHP tests `if ($current)`: a last part "0" is lost.
        if !current.is_empty() && current != "0" {
            parts.push(format!("{enclosure}{current}{enclosure}"));
        }

        match parts.as_slice() {
            [first, rest @ ..] if rest.len() > 1 => {
                format!("concat({first}, {})", Self::concat_by2(rest))
            }
            parts => format!("concat({})", parts.join(", ")),
        }
    }

    /// Calls of `concat()` with two arguments each, for databases that do
    /// not take more.
    #[must_use]
    pub fn concat_by2(parts: &[String]) -> String {
        match parts {
            [first, second] => format!("concat({first}, {second})"),
            [first, rest @ ..] if !rest.is_empty() => {
                format!("concat({first}, {})", Self::concat_by2(rest))
            }
            // PHP does not end for fewer than two parts, and nothing calls
            // it in this way.
            parts => parts.concat(),
        }
    }
}
