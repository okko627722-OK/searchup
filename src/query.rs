use crate::config::expand_home;
use crate::index::{FileHit, FileKind};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    #[default]
    All,
    Apps,
    Files,
    Actions,
}

impl Scope {
    pub const TABS: [(Self, &'static str); 4] = [
        (Self::All, "All"),
        (Self::Apps, "Apps"),
        (Self::Files, "Files"),
        (Self::Actions, "Actions"),
    ];
}

pub struct Query<'a> {
    pub text: &'a str,
    pub scope: Scope,
    pub kind: Option<FileKind>,
}

pub struct SearchFilter {
    pub name: &'static str,
    pub label: &'static str,
    scope: Scope,
    kind: Option<FileKind>,
}

pub const SEARCH_FILTERS: &[SearchFilter] = &[
    SearchFilter::new("app", "Applications", Scope::Apps, None),
    SearchFilter::new("file", "Files and folders", Scope::Files, None),
    SearchFilter::new("folder", "Folders", Scope::Files, Some(FileKind::Directory)),
    SearchFilter::new(
        "document",
        "Documents, including PDFs",
        Scope::Files,
        Some(FileKind::Document),
    ),
    SearchFilter::new("pdf", "PDF documents", Scope::Files, Some(FileKind::Pdf)),
    SearchFilter::new("image", "Images", Scope::Files, Some(FileKind::Image)),
    SearchFilter::new("audio", "Audio files", Scope::Files, Some(FileKind::Audio)),
    SearchFilter::new("video", "Video files", Scope::Files, Some(FileKind::Video)),
    SearchFilter::new("action", "Actions and calculations", Scope::Actions, None),
];

impl SearchFilter {
    const fn new(
        name: &'static str,
        label: &'static str,
        scope: Scope,
        kind: Option<FileKind>,
    ) -> Self {
        Self {
            name,
            label,
            scope,
            kind,
        }
    }
}

impl<'a> Query<'a> {
    pub fn parse(input: &'a str, scope: Scope) -> Self {
        let text = input.trim();
        let mut query = Self {
            text,
            scope,
            kind: None,
        };
        let token = text.split_whitespace().next().unwrap_or_default();
        let lower = token.to_ascii_lowercase();
        let Some(kind) = lower.strip_prefix("kind:") else {
            return query;
        };
        let kind = if kind == "application" { "app" } else { kind };
        let Some(filter) = SEARCH_FILTERS.iter().find(|filter| filter.name == kind) else {
            return query;
        };
        query.scope = filter.scope;
        query.kind = filter.kind;
        query.text = text[token.len()..].trim_start();
        query
    }
}

pub fn answer(input: &str) -> Option<String> {
    convert(input).or_else(|| calculate(input))
}

pub fn add_direct_path(hits: &mut Vec<FileHit>, text: &str, kind: Option<FileKind>) {
    if kind.is_some() || !text.starts_with(['/', '~']) {
        return;
    }
    let path = expand_home(Path::new(text));
    if path.is_absolute()
        && let Ok(metadata) = path.metadata()
    {
        hits.retain(|hit| hit.path != path);
        hits.insert(
            0,
            FileHit {
                path,
                directory: metadata.is_dir(),
                snippet: String::new(),
            },
        );
    }
}

fn number(value: f64) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    if value == 0.0 {
        return Some("0".into());
    }
    if value.abs() >= 1e12 || value.abs() < 1e-8 {
        return Some(format!("{value:.8e}"));
    }
    Some(
        format!("{value:.9}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .into(),
    )
}

fn calculate(text: &str) -> Option<String> {
    let normalized = text
        .to_lowercase()
        .replace(['×', '·'], "*")
        .replace('÷', "/")
        .replace('−', "-")
        .replace('π', "pi")
        .replace("**", "^");
    let explicit = normalized.starts_with('=');
    let text = normalized.trim_start_matches('=').trim();
    if text.len() > 160
        || !text.is_ascii()
        || (!explicit
            && !text.contains(['+', '-', '*', '/', '^', '%', '('])
            && !["pi", "e"].contains(&text))
    {
        return None;
    }
    let mut parser = Calculator { rest: text };
    let value = parser.expression(0)?;
    parser
        .rest
        .trim()
        .is_empty()
        .then(|| number(value))
        .flatten()
}

struct Calculator<'a> {
    rest: &'a str,
}

impl Calculator<'_> {
    fn take(&mut self, prefix: char) -> bool {
        self.rest = self.rest.trim_start();
        if let Some(rest) = self.rest.strip_prefix(prefix) {
            self.rest = rest;
            return true;
        }
        false
    }

    fn expression(&mut self, minimum: u8) -> Option<f64> {
        let mut value = if self.take('-') {
            -self.expression(5)?
        } else if self.take('+') {
            self.expression(5)?
        } else {
            self.atom()?
        };
        loop {
            self.rest = self.rest.trim_start();
            let (operator, left, right) = match self.rest.as_bytes().first() {
                Some(b'+' | b'-') => (self.rest.as_bytes()[0], 1, 2),
                Some(b'*' | b'/' | b'%') => (self.rest.as_bytes()[0], 3, 4),
                Some(b'^') => (b'^', 5, 5),
                _ => break,
            };
            if left < minimum {
                break;
            }
            self.rest = &self.rest[1..];
            let rhs = self.expression(right)?;
            value = match operator {
                b'+' => value + rhs,
                b'-' => value - rhs,
                b'*' => value * rhs,
                b'/' => value / rhs,
                b'%' => value % rhs,
                b'^' => value.powf(rhs),
                _ => unreachable!(),
            };
        }
        value.is_finite().then_some(value)
    }

    fn atom(&mut self) -> Option<f64> {
        if self.take('(') {
            let value = self.expression(0)?;
            return self.take(')').then_some(value);
        }
        let alpha = self
            .rest
            .bytes()
            .take_while(u8::is_ascii_alphabetic)
            .count();
        if alpha > 0 {
            let (word, rest) = self.rest.split_at(alpha);
            self.rest = rest;
            let operation: fn(f64) -> f64 = match word {
                "pi" => return Some(std::f64::consts::PI),
                "e" => return Some(std::f64::consts::E),
                "sqrt" => f64::sqrt,
                "abs" => f64::abs,
                "sin" => f64::sin,
                "cos" => f64::cos,
                "tan" => f64::tan,
                "log" => f64::ln,
                _ => return None,
            };
            return self.atom().map(operation);
        }
        let digits = self
            .rest
            .bytes()
            .take_while(|byte| byte.is_ascii_digit() || *byte == b'.')
            .count();
        let (value, rest) = self.rest.split_at(digits);
        self.rest = rest;
        value.parse().ok()
    }
}

fn convert(text: &str) -> Option<String> {
    let text = text.to_ascii_lowercase();
    let (left, destination) = text
        .split_once(" to ")
        .or_else(|| text.split_once(" in "))?;
    let split = left.find(|character: char| character.is_alphabetic() || character == '°')?;
    let value = left[..split].trim().parse::<f64>().ok()?;
    let from = unit(left[split..].trim())?;
    let to = unit(destination.trim())?;
    if from.0 != to.0 {
        return None;
    }
    let result = (value * from.2 + from.3 - to.3) / to.2;
    Some(format!("{} {}", number(result)?, to.1))
}

fn unit(symbol: &str) -> Option<(&'static str, &'static str, f64, f64)> {
    Some(match symbol {
        "mm" => ("length", "mm", 0.001, 0.0),
        "cm" => ("length", "cm", 0.01, 0.0),
        "m" | "meters" | "metres" => ("length", "m", 1.0, 0.0),
        "km" | "kilometers" | "kilometres" => ("length", "km", 1000.0, 0.0),
        "in" | "inch" | "inches" => ("length", "in", 0.0254, 0.0),
        "ft" | "foot" | "feet" => ("length", "ft", 0.3048, 0.0),
        "yd" | "yards" => ("length", "yd", 0.9144, 0.0),
        "mi" | "mile" | "miles" => ("length", "mi", 1609.344, 0.0),
        "mg" => ("mass", "mg", 0.000001, 0.0),
        "g" => ("mass", "g", 0.001, 0.0),
        "kg" | "kilograms" => ("mass", "kg", 1.0, 0.0),
        "lb" | "lbs" | "pounds" => ("mass", "lb", 0.45359237, 0.0),
        "oz" | "ounces" => ("mass", "oz", 0.028349523125, 0.0),
        "ml" => ("volume", "mL", 0.001, 0.0),
        "l" | "liters" | "litres" => ("volume", "L", 1.0, 0.0),
        "gal" | "gallons" => ("volume", "gal", 3.785411784, 0.0),
        "ms" => ("time", "ms", 0.001, 0.0),
        "s" | "seconds" => ("time", "s", 1.0, 0.0),
        "min" | "minutes" => ("time", "min", 60.0, 0.0),
        "h" | "hr" | "hours" => ("time", "h", 3600.0, 0.0),
        "mph" => ("speed", "mph", 0.44704, 0.0),
        "km/h" | "kph" => ("speed", "km/h", 1.0 / 3.6, 0.0),
        "m/s" => ("speed", "m/s", 1.0, 0.0),
        "°c" | "c" | "celsius" => ("temperature", "°C", 1.0, 0.0),
        "°f" | "f" | "fahrenheit" => ("temperature", "°F", 5.0 / 9.0, -160.0 / 9.0),
        "k" | "kelvin" => ("temperature", "K", 1.0, -273.15),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_and_conversions() {
        assert_eq!(answer("(5 + 3) × 12").as_deref(), Some("96"));
        assert_eq!(answer("2 ^ 3 ^ 2").as_deref(), Some("512"));
        assert_eq!(answer("-2 ^ 2").as_deref(), Some("-4"));
        assert_eq!(answer("32 F in C").as_deref(), Some("0 °C"));
        assert_eq!(answer("5 mi to km").as_deref(), Some("8.04672 km"));
        assert_eq!(answer("19 / 0"), None);
        assert_eq!(answer("5 kg to ft"), None);
    }
}
