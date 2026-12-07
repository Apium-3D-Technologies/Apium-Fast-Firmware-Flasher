use std::{borrow::Cow, collections::VecDeque, sync::LazyLock};

use anyhow::{Result, ensure};
use regex::Regex;

const MAX_LINE_BYTES: usize = 8192;
pub(crate) const MAX_CHANNELS: usize = 16;
const MAX_POINTS: usize = 600;
const CONFIRM_ROWS: usize = 3;
const MAX_CANDIDATES: usize = 8;

static LABEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}_][\p{L}\p{N}_.%°()/\[\]-]{0,47}$").unwrap());
static PAIR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"([\p{L}_][\p{L}\p{N}_.%°()/\[\]-]{0,47})\s*[:=]\s*",
        r"([+-]?(?:(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?|(?i:nan|inf(?:inity)?)))"
    ))
    .unwrap()
});
static PAIR_SEPARATOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:(?:°?[CF]|K|%|rpm|[mk]?[AVW]|k?Hz|ms|us|µs|s|Pa|hPa|g|m/s²)\s*)?[,;|\s]*$")
        .unwrap()
});

#[derive(Clone, Copy)]
pub(super) enum Boundary {
    Continuous,
    Restart { at_line_start: bool },
    Loss { at_line_start: bool },
}

pub(crate) struct Chunk {
    pub(super) text: String,
    pub(super) boundary: Boundary,
}

#[cfg(any(test, feature = "showcase"))]
impl Chunk {
    pub(crate) fn contiguous(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            boundary: Boundary::Continuous,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Point {
    pub(crate) sample: u64,
    pub(crate) value: f64,
    pub(crate) segment: u64,
}

#[derive(Clone)]
pub(crate) struct Series {
    pub(crate) name: String,
    pub(crate) points: VecDeque<Point>,
}

#[derive(Clone, Default)]
pub(crate) struct History {
    pub(crate) series: Vec<Series>,
    pub(crate) last_sample: u64,
}

impl History {
    fn add(&mut self, values: impl IntoIterator<Item = (String, f64)>, sample: u64, segment: u64) {
        for (name, value) in values {
            let index = match self.series.iter().position(|series| series.name == name) {
                Some(index) => index,
                None if self.series.len() < MAX_CHANNELS => {
                    let index = self.series.len();
                    self.series.push(Series {
                        name,
                        points: VecDeque::new(),
                    });
                    index
                }
                None => continue,
            };
            let points = &mut self.series[index].points;
            let point = Point {
                sample,
                value,
                segment,
            };
            if points.back().is_some_and(|last| last.sample > sample) {
                // Confirmed table rows can predate interleaved named measurements.
                let index = points.partition_point(|point| point.sample < sample);
                points.insert(index, point);
            } else {
                points.push_back(point);
            }
            if points.len() > MAX_POINTS {
                points.pop_front();
            }
            self.last_sample = self.last_sample.max(sample);
        }
    }
}

#[derive(Default)]
pub(crate) struct Plot {
    pub(crate) history: History,
    line: String,
    skip_partial: bool,
    sample: u64,
    segment: u64,
    table: Option<Table>,
    pending: VecDeque<PendingTable>,
    pattern: Option<(String, Regex)>,
}

impl Plot {
    pub(crate) fn pattern(&self) -> &str {
        self.pattern.as_ref().map_or("", |(source, _)| source)
    }

    pub(crate) fn set_pattern(&mut self, source: &str) -> Result<()> {
        let pattern = if source.is_empty() {
            None
        } else {
            let regex = Regex::new(&format!(r"\A(?:{source})\z"))?;
            let names = regex.capture_names().flatten().count();
            ensure!(
                (1..=MAX_CHANNELS).contains(&names),
                "Use 1–{MAX_CHANNELS} named captures for numeric channels"
            );
            Some((source.to_owned(), regex))
        };
        self.clear();
        self.table = None;
        self.pattern = pattern;
        Ok(())
    }

    pub(crate) fn clear(&mut self) {
        let skip_partial = self.skip_partial || !self.line.is_empty();
        *self = Self {
            skip_partial,
            table: self.table.take(),
            pattern: self.pattern.take(),
            ..Self::default()
        };
    }

    pub(crate) fn push(&mut self, chunk: Chunk) {
        match chunk.boundary {
            Boundary::Continuous => {}
            Boundary::Restart { at_line_start } => {
                self.table = None;
                self.break_segment(at_line_start);
            }
            Boundary::Loss { at_line_start } => self.break_segment(at_line_start),
        }
        for part in chunk.text.split_inclusive(['\r', '\n']) {
            let end = part.ends_with(['\r', '\n']);
            let text = if end { &part[..part.len() - 1] } else { part };
            if self.line.len() + text.len() > MAX_LINE_BYTES {
                self.break_segment(false);
            }
            if !self.skip_partial {
                self.line.push_str(text);
            }
            if end {
                self.skip_partial = false;
                if !self.line.is_empty() {
                    let mut line = std::mem::take(&mut self.line);
                    self.observe(line.trim_matches(' '));
                    line.clear();
                    self.line = line;
                }
            }
        }
    }

    fn break_segment(&mut self, at_line_start: bool) {
        self.line.clear();
        self.skip_partial = !at_line_start;
        self.pending.clear();
        self.segment += 1;
    }

    fn observe(&mut self, line: &str) {
        if line.trim().is_empty() {
            return;
        }
        if let Some((_, pattern)) = &self.pattern {
            if let Some(captures) = pattern.captures(line.trim()) {
                let values = pattern.capture_names().flatten().filter_map(|name| {
                    let value = number(captures.name(name)?.as_str(), true)?;
                    Some((name.to_owned(), value))
                });
                self.sample += 1;
                self.history.add(values, self.sample, self.segment);
            }
            return;
        }

        let (line, marked) = telemetry_prefix(line);
        if line.is_empty() || (!marked && is_log(line)) {
            return;
        }
        if line.starts_with('{') {
            if let Ok(serde_json::Value::Object(fields)) = serde_json::from_str(line)
                && (marked
                    || !["level", "log_level", "severity"].iter().any(|key| {
                        fields
                            .get(*key)
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(is_log_level)
                    }))
            {
                let values = fields.into_iter().filter_map(|(name, value)| {
                    let value = value.as_f64().filter(|value| value.is_finite())?;
                    LABEL.is_match(&name).then_some((name, value))
                });
                self.sample += 1;
                self.history.add(values, self.sample, self.segment);
            }
            return;
        }
        if let Some(values) = named_values(line.trim()) {
            self.sample += 1;
            self.history.add(
                values
                    .into_iter()
                    .filter_map(|(name, value)| Some((name, value?))),
                self.sample,
                self.segment,
            );
            return;
        }
        if line.starts_with(['[', '<']) {
            return;
        }
        self.observe_table(line, marked);
    }

    fn observe_table(&mut self, line: &str, marked: bool) {
        let separator = Separator::detect(line);
        let Some(fields) = separator.fields(line) else {
            return;
        };
        let format = Format {
            separator,
            columns: fields.len(),
        };
        let candidate = self
            .pending
            .iter()
            .position(|pending| pending.table.format == format);
        let values = fields
            .iter()
            .map(|field| {
                if field.is_empty() {
                    Some(None)
                } else {
                    number(field, separator.decimal_comma()).map(Some)
                }
            })
            .collect::<Option<Vec<_>>>();
        let Some(values) = values else {
            if (self.table.is_none() || marked)
                && separator != Separator::Whitespace
                && fields.len() > 1
                && fields
                    .iter()
                    .enumerate()
                    .all(|(index, field)| LABEL.is_match(field) && !fields[..index].contains(field))
            {
                let names = fields.into_iter().map(Cow::into_owned).collect();
                if let Some(index) = candidate {
                    let pending = &mut self.pending[index];
                    if !pending.has_header || pending.rows.is_empty() || marked {
                        *pending = PendingTable::new(format, names);
                    }
                } else {
                    self.add_candidate(PendingTable::new(format, names));
                }
            }
            return;
        };
        let has_header = candidate.is_some_and(|index| self.pending[index].has_header);
        let table_matches = self
            .table
            .as_ref()
            .is_some_and(|table| table.format == format);
        if values.iter().all(Option::is_none)
            || (!table_matches && !has_header && values.iter().any(Option::is_none))
        {
            return;
        }
        if table_matches && candidate.is_none() {
            self.sample += 1;
            let table = self.table.as_ref().unwrap();
            self.history
                .add(table.named(values), self.sample, self.segment);
            return;
        }
        let index = match candidate {
            Some(index) => index,
            None if self.table.is_some() && !marked => return,
            None => self.add_candidate(PendingTable::new(format, Vec::new())),
        };
        self.sample += 1;
        let pending = &mut self.pending[index];
        pending.rows.push((self.sample, values));
        if marked || pending.rows.len() == CONFIRM_ROWS {
            let PendingTable { table, rows, .. } = self.pending.remove(index).unwrap();
            self.pending.clear();
            for (sample, values) in rows {
                self.history.add(table.named(values), sample, self.segment);
            }
            self.table = Some(table);
        }
    }

    fn add_candidate(&mut self, candidate: PendingTable) -> usize {
        if self.pending.len() == MAX_CANDIDATES {
            self.pending.pop_front();
        }
        self.pending.push_back(candidate);
        self.pending.len() - 1
    }
}

fn number(text: &str, decimal_comma: bool) -> Option<f64> {
    let text = text.trim();
    let value = if decimal_comma && text.contains(',') {
        text.replace(',', ".").parse::<f64>()
    } else {
        text.parse::<f64>()
    };
    value.ok().filter(|value| value.is_finite())
}

fn telemetry_prefix(line: &str) -> (&str, bool) {
    if let Some(rest) = line.strip_prefix('>') {
        return (rest.trim_start(), true);
    }
    for prefix in [
        "[data]",
        "[telemetry]",
        "[plot]",
        "data:",
        "telemetry:",
        "plot:",
    ] {
        if line
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        {
            return (line[prefix.len()..].trim_start(), true);
        }
    }
    (line, false)
}

fn is_log(line: &str) -> bool {
    let first = line
        .trim_start_matches('[')
        .split(|c: char| c.is_whitespace() || matches!(c, ':' | ']'))
        .next()
        .unwrap_or_default();
    is_log_level(first)
}

fn is_log_level(text: &str) -> bool {
    [
        "trace", "debug", "info", "notice", "warn", "warning", "error", "fatal",
    ]
    .iter()
    .any(|level| text.eq_ignore_ascii_case(level))
}

fn named_values(line: &str) -> Option<Vec<(String, Option<f64>)>> {
    let mut values = Vec::new();
    let mut end = 0;
    for capture in PAIR.captures_iter(line) {
        let pair = capture.get(0).unwrap();
        let gap = &line[end..pair.start()];
        if (end == 0 && !gap.is_empty())
            || (end != 0 && (gap.is_empty() || !PAIR_SEPARATOR.is_match(gap)))
        {
            return None;
        }
        let name = &capture[1];
        if values.len() == MAX_CHANNELS || values.iter().any(|(existing, _)| existing == name) {
            return None;
        }
        values.push((name.to_owned(), number(&capture[2], false)));
        end = pair.end();
    }
    (!values.is_empty() && PAIR_SEPARATOR.is_match(&line[end..])).then_some(values)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Separator {
    Whitespace,
    Character(u8),
}

impl Separator {
    fn detect(line: &str) -> Self {
        let mut quoted = false;
        let mut delimiters = [false; 4];
        let candidates = *b";\t|,";
        for byte in line.bytes() {
            if byte == b'"' {
                quoted = !quoted;
            } else if !quoted
                && let Some(index) = candidates.iter().position(|&candidate| candidate == byte)
            {
                delimiters[index] = true;
            }
        }
        candidates
            .into_iter()
            .zip(delimiters)
            .find(|&(_, present)| present)
            .map_or(Self::Whitespace, |(byte, _)| Self::Character(byte))
    }

    fn fields(self, line: &str) -> Option<Vec<Cow<'_, str>>> {
        let fields: Vec<_> = match self {
            Self::Character(byte) if line.contains('"') => {
                let mut reader = csv::ReaderBuilder::new()
                    .has_headers(false)
                    .delimiter(byte)
                    .from_reader(line.as_bytes());
                reader
                    .records()
                    .next()?
                    .ok()?
                    .iter()
                    .map(|field| Cow::Owned(field.trim().to_owned()))
                    .take(MAX_CHANNELS + 1)
                    .collect()
            }
            Self::Character(byte) => line
                .split(char::from(byte))
                .map(|field| Cow::Borrowed(field.trim()))
                .take(MAX_CHANNELS + 1)
                .collect(),
            Self::Whitespace => line
                .split_whitespace()
                .map(Cow::Borrowed)
                .take(MAX_CHANNELS + 1)
                .collect(),
        };
        (fields.len() <= MAX_CHANNELS && !fields.is_empty()).then_some(fields)
    }

    fn decimal_comma(self) -> bool {
        matches!(self, Self::Character(b';' | b'\t' | b'|'))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Format {
    separator: Separator,
    columns: usize,
}

struct Table {
    format: Format,
    names: Vec<String>,
}

impl Table {
    fn named(&self, values: Vec<Option<f64>>) -> impl Iterator<Item = (String, f64)> {
        self.names
            .iter()
            .zip(values)
            .filter_map(|(name, value)| Some((name.clone(), value?)))
    }
}

struct PendingTable {
    table: Table,
    has_header: bool,
    rows: Vec<(u64, Vec<Option<f64>>)>,
}

impl PendingTable {
    fn new(format: Format, names: Vec<String>) -> Self {
        let has_header = !names.is_empty();
        let names = if has_header {
            names
        } else {
            (1..=format.columns)
                .map(|index| format!("CH{index}"))
                .collect()
        };
        Self {
            table: Table { format, names },
            has_header,
            rows: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(plot: &Plot, name: &str) -> Vec<f64> {
        plot.history
            .series
            .iter()
            .find(|series| series.name == name)
            .map(|series| series.points.iter().map(|point| point.value).collect())
            .unwrap_or_default()
    }

    #[test]
    fn mixed_named_measurements_and_json_skip_diagnostics() {
        let mut plot = Plot::default();
        plot.push(Chunk::contiguous(concat!(
            "[INFO] temp=125 humidity=95\r\n",
            "{\"level\":\"info\",\"temp\":125,\"msg\":\"waking up\"}\r\n",
            "Boot complete, retry 3/5\r",
            "Temp=91 sensor stalled\n",
            "[DATA] temp:23.4 °C | fan=1200 rpm\n",
            "{\"temp\":24.1,\"fan\":1250,\"state\":\"ready\"}\n",
            ">fan:1.3e3,temp:25\n",
            "temp=25.5C fan=NaN\n",
            "temp=1e400\n",
        )));
        assert_eq!(plot.history.series.len(), 2);
        assert_eq!(values(&plot, "temp"), [23.4, 24.1, 25.0, 25.5]);
        assert_eq!(values(&plot, "fan"), [1200.0, 1250.0, 1300.0]);
    }

    #[test]
    fn csv_confirms_spaced_out_rows_and_keeps_interleaved_points_in_order() {
        let mut plot = Plot::default();
        plot.push(Chunk::contiguous(
            "\"temp\",\"fan\"\r\n\"20\",\"1000\"\n42\ntemp=21\n",
        ));
        assert_eq!(values(&plot, "temp"), [21.0]);
        plot.push(Chunk::contiguous(
            "Starting ADC 2 of 4\n22,1200\nWARN: 125\n23,1300\n",
        ));
        assert_eq!(values(&plot, "temp"), [20.0, 21.0, 22.0, 23.0]);
        assert_eq!(values(&plot, "fan"), [1000.0, 1200.0, 1300.0]);
        assert!(values(&plot, "CH1").is_empty());
        plot.push(Chunk::contiguous("123\n124\n125\n24,\n"));
        assert_eq!(values(&plot, "temp"), [20.0, 21.0, 22.0, 23.0, 24.0]);
        assert!(values(&plot, "CH1").is_empty());
    }

    #[test]
    fn positional_format_handles_decimal_comma_and_explicit_prefixes() {
        let mut plot = Plot::default();
        plot.push(Chunk::contiguous("23,4;56,9\n[INFO] Idle 31\n24,6;60,3\n"));
        assert!(plot.history.series.is_empty());
        plot.push(Chunk::contiguous("25;60,1\n"));
        assert_eq!(values(&plot, "CH1"), [23.4, 24.6, 25.0]);
        assert_eq!(values(&plot, "CH2"), [56.9, 60.3, 60.1]);
        plot.push(Chunk::contiguous("telemetry:26 61\n"));
        assert_eq!(values(&plot, "CH1"), [23.4, 24.6, 25.0, 26.0]);
    }

    #[test]
    fn split_lines_overflow_loss_and_reconnect_never_create_joined_samples() {
        let mut plot = Plot::default();
        plot.push(Chunk::contiguous("x=1"));
        plot.push(Chunk::contiguous("2\r"));
        plot.push(Chunk::contiguous("\nx=2"));
        plot.push(Chunk {
            text: "x=888\nx=3\n".to_owned(),
            boundary: Boundary::Loss {
                at_line_start: false,
            },
        });
        plot.push(Chunk::contiguous(&"n".repeat(MAX_LINE_BYTES + 1)));
        plot.push(Chunk::contiguous("x=999\nx=4\nx="));
        plot.push(Chunk {
            text: "x=5\nx=6\n".to_owned(),
            boundary: Boundary::Restart {
                at_line_start: true,
            },
        });
        assert_eq!(values(&plot, "x"), [12.0, 3.0, 4.0, 5.0, 6.0]);
        let segments: Vec<_> = plot.history.series[0]
            .points
            .iter()
            .map(|point| point.segment)
            .collect();
        assert_eq!(segments, [0, 1, 2, 3, 3]);
    }

    #[test]
    fn custom_pattern_is_exclusive_and_invalid_edits_keep_the_existing_rule() -> Result<()> {
        let mut plot = Plot::default();
        let pattern = r"ADC\[2\] => (?P<adc>\d+) \((?P<voltage>[\d.,]+) V\)";
        plot.set_pattern(pattern)?;
        assert!(plot.set_pattern(r"ADC\[2\] => \d+").is_err());
        assert_eq!(plot.pattern(), pattern);
        plot.push(Chunk::contiguous(
            "ADC[2] => 1847 (3,21 V)\nDEBUG ADC[2] => 999 (0.25 V)\nother=42\n",
        ));
        assert_eq!(values(&plot, "adc"), [1847.0]);
        assert_eq!(values(&plot, "voltage"), [3.21]);
        assert!(values(&plot, "other").is_empty());
        plot.set_pattern("")?;
        plot.push(Chunk::contiguous("other=42\n"));
        assert_eq!(values(&plot, "other"), [42.0]);
        assert!(values(&plot, "adc").is_empty());
        Ok(())
    }

    #[test]
    fn history_and_channel_count_are_bounded() {
        let mut plot = Plot::default();
        for value in 0..MAX_POINTS + 5 {
            plot.push(Chunk::contiguous(&format!("temp={value}\n")));
        }
        for index in 0..MAX_CHANNELS + 2 {
            plot.push(Chunk::contiguous(&format!("sensor{index}=1\n")));
        }
        let temperatures = values(&plot, "temp");
        assert_eq!(temperatures.len(), MAX_POINTS);
        assert_eq!(temperatures.first(), Some(&5.0));
        assert_eq!(plot.history.series.len(), MAX_CHANNELS);
    }
}
