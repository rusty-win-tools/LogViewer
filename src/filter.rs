use crate::lines::{Line, Span};
use regex::{Regex, RegexBuilder};
use std::{ops::Range, sync::LazyLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
    Other,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Self::Trace => "Trace",
            Self::Debug => "Debug",
            Self::Info => "Info",
            Self::Warn => "Warn",
            Self::Error => "Error",
            Self::Fatal => "Fatal",
            Self::Other => "Other",
        }
    }

    fn token(word: &str) -> Option<Self> {
        if word.len() > 11 {
            return None;
        }
        match word.to_ascii_uppercase().as_str() {
            "TRACE" | "TRC" | "VERBOSE" | "VRB" => Some(Self::Trace),
            "DEBUG" | "DBG" => Some(Self::Debug),
            "INFO" | "INF" | "INFORMATION" | "NOTICE" => Some(Self::Info),
            "WARN" | "WRN" | "WARNING" => Some(Self::Warn),
            "ERROR" | "ERR" | "SEVERE" | "FAIL" => Some(Self::Error),
            "FATAL" | "FTL" | "PANIC" | "CRITICAL" | "CRIT" | "ALERT" => Some(Self::Fatal),
            _ => None,
        }
    }

    pub fn detect(text: &str) -> Self {
        static FIELD: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"(?i)"(?:level|severity|severityText|log\.level|lvl)"\s*:\s*"([a-z]+)""#)
                .expect("valid level field")
        });
        if text.contains('"')
            && let Some(capture) = FIELD.captures(text)
        {
            return Self::token(&capture[1]).unwrap_or(Self::Other);
        }
        text[..text.floor_char_boundary(text.len().min(192))]
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .find_map(Self::token)
            .unwrap_or(Self::Other)
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    #[default]
    All,
    WarnPlus,
    ErrorPlus,
    Only(Level),
}

impl Severity {
    pub const OPTIONS: [Self; 10] = [
        Self::All,
        Self::WarnPlus,
        Self::ErrorPlus,
        Self::Only(Level::Trace),
        Self::Only(Level::Debug),
        Self::Only(Level::Info),
        Self::Only(Level::Warn),
        Self::Only(Level::Error),
        Self::Only(Level::Fatal),
        Self::Only(Level::Other),
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::All => "All levels",
            Self::WarnPlus => "Warn +",
            Self::ErrorPlus => "Error +",
            Self::Only(level) => level.name(),
        }
    }

    fn accepts(self, text: &str) -> bool {
        match self {
            Self::All => true,
            Self::WarnPlus => matches!(
                Level::detect(text),
                Level::Warn | Level::Error | Level::Fatal
            ),
            Self::ErrorPlus => matches!(Level::detect(text), Level::Error | Level::Fatal),
            Self::Only(level) => Level::detect(text) == level,
        }
    }
}

#[derive(Default, Clone, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub regex: bool,
    pub case: bool,
    pub severity: Severity,
}

#[derive(Clone)]
pub struct Filter {
    pattern: Option<Regex>,
    severity: Severity,
}

impl Filter {
    pub fn compile(query: &Query) -> Result<Self, String> {
        let pattern = if query.text.is_empty() {
            None
        } else {
            let expr = if query.regex {
                query.text.clone()
            } else {
                regex::escape(&query.text)
            };
            Some(
                RegexBuilder::new(&expr)
                    .case_insensitive(!query.case)
                    .size_limit(2 * 1024 * 1024)
                    .dfa_size_limit(1024 * 1024)
                    .build()
                    .map_err(|e| e.to_string())?,
            )
        };
        Ok(Self {
            pattern,
            severity: query.severity,
        })
    }

    pub fn all(&self) -> bool {
        self.severity == Severity::All && self.pattern.is_none()
    }

    pub fn matches(&self, line: Line<'_>) -> bool {
        if self.all() {
            return true;
        }
        let text = line.text();
        self.pattern
            .as_ref()
            .is_none_or(|pattern| pattern.is_match(&text))
            && self.severity.accepts(&text)
    }

    pub fn preview(&self, number: u64, line: Line<'_>) -> Preview {
        let text = line.text();
        let level = Level::detect(&text);
        let matched = self
            .pattern
            .as_ref()
            .and_then(|p| p.find(&text))
            .filter(|m| !m.is_empty());
        let start = text.floor_char_boundary(matched.map_or(0, |m| m.start().saturating_sub(72)));
        let end = text.floor_char_boundary((start + 512).min(text.len()));
        let mut excerpt = String::new();
        if start > 0 {
            excerpt.push('…');
        }
        let highlight = matched.map(|m| {
            let local = |i: usize| excerpt.len() + i.min(end) - start;
            local(m.start())..local(m.end())
        });
        excerpt.push_str(&text[start..end].replace(['\t', '\r', '\0'], " "));
        if end < text.len() || line.span.clipped() {
            excerpt.push('…');
        }
        Preview {
            number,
            span: line.span,
            level,
            excerpt,
            highlight,
        }
    }
}

pub struct Preview {
    pub number: u64,
    pub span: Span,
    pub level: Level,
    pub excerpt: String,
    pub highlight: Option<Range<usize>>,
}

pub struct Detail {
    pub number: u64,
    pub span: Span,
    pub level: Level,
    pub raw: String,
    pub lossy: bool,
    pub json: Option<String>,
}

impl Detail {
    pub fn new(preview: &Preview, line: Line<'_>) -> Self {
        let text = line.text();
        let lossy = matches!(text, std::borrow::Cow::Owned(_));
        let json = if !lossy && !line.span.clipped() && text.len() <= 64 * 1024 {
            pretty_json(&text)
        } else {
            None
        };
        Self {
            number: preview.number,
            span: line.span,
            level: preview.level,
            raw: text.into_owned(),
            lossy,
            json,
        }
    }

    pub fn memory(&self) -> usize {
        self.raw.len() + self.json.as_ref().map_or(0, String::len)
    }
}

fn pretty_json(text: &str) -> Option<String> {
    let raw = text.trim();
    let candidate = if raw.ends_with('}') {
        &raw[raw.find('{')?..]
    } else if raw.starts_with('[') && raw.ends_with(']') {
        raw
    } else {
        return None;
    };
    let value: serde_json::Value = serde_json::from_str(candidate).ok()?;
    let pretty = serde_json::to_string_pretty(&value).ok()?;
    (pretty.len() <= 512 * 1024).then_some(pretty)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(s: &str) -> Line<'_> {
        Line {
            span: Span {
                offset: 0,
                len: s.len() as u64,
                complete: true,
            },
            bytes: s.as_bytes(),
        }
    }

    #[test]
    fn regex_literal_case_severity_and_json_details() {
        let line = sample("{\"message\":\"error File[9]\",\"level\":\"INFO\",\"x\":{\"n\":1}}\r\n");
        let mut query = Query {
            text: "file[9]".into(),
            ..Default::default()
        };
        let filter = Filter::compile(&query).unwrap();
        assert!(filter.matches(line));
        let preview = filter.preview(7, line);
        assert_eq!(preview.level, Level::Info);
        assert_eq!(
            &preview.excerpt[preview.highlight.clone().unwrap()],
            "File[9]"
        );
        let detail = Detail::new(&preview, line);
        assert!(detail.json.unwrap().contains("\n    \"n\": 1"));
        assert!(!detail.raw.ends_with('\r'));
        query.case = true;
        assert!(!Filter::compile(&query).unwrap().matches(line));
        query.regex = true;
        query.text = r"File\[\d+\]".into();
        query.severity = Severity::WarnPlus;
        let filter = Filter::compile(&query).unwrap();
        assert!(!filter.matches(line));
        assert!(filter.matches(sample("[WARN] File[9]\n")));
        assert!(filter.matches(sample("critical File[77]\r\n")));
        query.text = "(".into();
        assert!(Filter::compile(&query).is_err());
    }

    #[test]
    fn excerpt_follows_a_unicode_match_and_raw_message_is_preserved() {
        let text = format!("{} [ERR] λ {{\"ok\":false}}", "界".repeat(800));
        let line = sample(&text);
        let filter = Filter::compile(&Query {
            text: "λ".into(),
            ..Default::default()
        })
        .unwrap();
        let preview = filter.preview(1, line);
        assert_eq!(&preview.excerpt[preview.highlight.clone().unwrap()], "λ");
        let detail = Detail::new(&preview, line);
        assert_eq!(detail.raw, text);
        assert!(detail.json.unwrap().contains("false"));
    }
}
