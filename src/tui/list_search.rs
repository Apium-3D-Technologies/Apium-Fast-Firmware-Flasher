use super::*;

const MAX_QUERY_CHARS: usize = 160;

#[derive(Default)]
pub(super) struct ListSearch {
    input: PathInput,
    pub(super) focused: bool,
    matches: Option<Vec<usize>>,
}

impl ListSearch {
    pub(super) fn key(&mut self, key: KeyEvent) -> bool {
        let modifiers = key.modifiers - KeyModifiers::SHIFT;
        let plain = modifiers.is_empty();
        match key.code {
            KeyCode::Char('f' | 'F') if modifiers == KeyModifiers::CONTROL => self.focused = true,
            KeyCode::Char('/') if plain && !self.focused => self.focused = true,
            KeyCode::Esc if plain && (self.focused || self.has_filter()) => *self = Self::default(),
            KeyCode::Tab | KeyCode::BackTab if plain && self.focused => self.focused = false,
            KeyCode::Left
            | KeyCode::Right
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::Backspace
            | KeyCode::Delete
                if plain && self.focused =>
            {
                self.input.edit(key)
            }
            KeyCode::Char('a' | 'A') if modifiers == KeyModifiers::CONTROL && self.focused => {
                self.input.selected = true;
            }
            KeyCode::Char(ch)
                if self.focused
                    && (plain || modifiers == (KeyModifiers::CONTROL | KeyModifiers::ALT))
                    && !ch.is_control() =>
            {
                self.insert(ch.encode_utf8(&mut [0; 4]));
            }
            _ => return false,
        }
        true
    }

    pub(super) fn insert(&mut self, text: &str) {
        let existing = if self.input.selected {
            0
        } else {
            self.query().chars().count()
        };
        let text: String = text
            .chars()
            .map(|ch| if ch.is_whitespace() { ' ' } else { ch })
            .filter(|ch| !ch.is_control())
            .take(MAX_QUERY_CHARS.saturating_sub(existing))
            .collect();
        if !text.is_empty() {
            self.focused = true;
            self.input.insert(&text);
        }
    }

    pub(super) fn query(&self) -> &str {
        &self.input.value
    }

    pub(super) fn has_filter(&self) -> bool {
        self.matches.is_some()
    }

    pub(super) fn count(&self, total: usize) -> usize {
        self.matches.as_ref().map_or(total, Vec::len)
    }

    pub(super) fn index(&self, displayed: usize) -> Option<usize> {
        match &self.matches {
            Some(matches) => matches.get(displayed).copied(),
            None => Some(displayed),
        }
    }

    pub(super) fn items<'a, T>(&'a self, items: &'a [T]) -> impl Iterator<Item = &'a T> {
        (0..self.count(items.len())).filter_map(|index| items.get(self.index(index)?))
    }

    pub(super) fn rank(&self, entries: impl Iterator<Item = Vec<String>>) -> Option<Vec<usize>> {
        let query = self.query().to_lowercase();
        let terms: Vec<_> = query.split_whitespace().collect();
        if terms.is_empty() {
            return None;
        }
        let mut matches: Vec<_> = entries
            .enumerate()
            .filter_map(|(index, fields)| {
                let fields: Vec<_> = fields.iter().map(|field| field.to_lowercase()).collect();
                let score: Option<usize> = terms
                    .iter()
                    .map(|term| {
                        fields
                            .iter()
                            .filter_map(|field| rank_term(term, field))
                            .min()
                    })
                    .sum();
                score.map(|score| (score, index))
            })
            .collect();
        matches.sort_unstable();
        Some(matches.into_iter().map(|(_, index)| index).collect())
    }

    pub(super) fn update(&mut self, matches: Option<Vec<usize>>) {
        self.matches = matches;
    }

    pub(super) fn height(available: u16) -> u16 {
        if available >= 11 { 3 } else { 1 }
    }

    pub(super) fn render(&self, frame: &mut Frame<'_>, area: Rect) {
        if area.is_empty() {
            return;
        }
        let edge = if self.focused { Color::Cyan } else { MUTED };
        let bar = Block::default()
            .borders(if area.height >= 3 {
                Borders::ALL
            } else {
                Borders::LEFT | Borders::RIGHT
            })
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(edge))
            .padding(Padding::horizontal(1));
        let input = bar.inner(area);
        frame.render_widget(bar, area);

        const LABEL: &str = "Search: ";
        let width = input.width.saturating_sub(LABEL.len() as u16);
        let (query, cursor) = self.input.visible(width);
        let label = if self.focused {
            Color::Cyan
        } else {
            Color::Gray
        };
        let value = if self.query().is_empty() && !self.focused {
            Span::styled("[/] Type to filter", Style::new().fg(Color::Gray))
        } else {
            Span::styled(
                query,
                if self.input.selected && self.focused {
                    Style::new().add_modifier(Modifier::REVERSED)
                } else {
                    Style::new().fg(Color::White)
                },
            )
        };
        frame.render_widget(
            Line::from(vec![Span::styled(LABEL, Style::new().fg(label)), value]),
            input,
        );
        if self.focused && width > 0 && input.height > 0 {
            frame.set_cursor_position((
                input.x + LABEL.len() as u16 + cursor.min(width - 1),
                input.y,
            ));
        }
    }
}

fn rank_term(term: &str, field: &str) -> Option<usize> {
    if term == field {
        return Some(0);
    }
    if field.starts_with(term) {
        return Some(1);
    }
    let words = field
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty());
    if words.clone().any(|word| word.starts_with(term)) {
        return Some(2);
    }
    if field.contains(term) {
        return Some(3);
    }

    // Keep a purely numeric search literal. Mixed terms such as RP2060 can
    // match a nearby controller, with exact and partial matches ranked first.
    let term: Vec<_> = term.chars().collect();
    if term.len() < 3
        || !term.iter().all(|ch| ch.is_alphanumeric())
        || !term.iter().any(|ch| ch.is_alphabetic())
    {
        return None;
    }
    words
        .filter_map(|word| {
            let word: Vec<_> = word.chars().collect();
            if term.len() >= 4 && single_edit(&term, &word) {
                return Some(6);
            }
            let mut rest = word.as_slice();
            for ch in &term {
                let index = rest.iter().position(|candidate| candidate == ch)?;
                rest = &rest[index + 1..];
            }
            let gaps = word.len() - rest.len() - term.len();
            (gaps <= 4).then_some(4 + gaps)
        })
        .min()
}

fn single_edit(left: &[char], right: &[char]) -> bool {
    let (short, long) = if left.len() <= right.len() {
        (left, right)
    } else {
        (right, left)
    };
    let common = short.iter().zip(long).take_while(|(a, b)| a == b).count();
    let (short, long) = (&short[common..], &long[common..]);
    match (short, long) {
        // Insertion or deletion, including an extra character at the end.
        (_, [_, rest @ ..]) if long.len() == short.len() + 1 => short == rest,
        // A replaced character or an adjacent transposition.
        ([_, a @ ..], [_, b @ ..]) if a == b => true,
        ([a, b, rest_a @ ..], [c, d, rest_b @ ..]) => a == d && b == c && rest_a == rest_b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_field_inherits_the_terminal_background_and_keeps_focus_border() -> Result<()> {
        use ratatui::backend::TestBackend;

        for (height, row, edge) in [(1, 0, "│"), (3, 1, "╭")] {
            let mut search = ListSearch::default();
            let mut terminal = Terminal::new(TestBackend::new(40, height))?;
            for focused in [false, true] {
                if focused {
                    search.insert("RP2040");
                }
                terminal.draw(|frame| search.render(frame, frame.area()))?;
                let buffer = terminal.backend().buffer();
                assert_eq!(buffer[(0, 0)].symbol(), edge);
                assert_eq!(buffer[(0, 0)].fg, if focused { Color::Cyan } else { MUTED });
                assert!(buffer.content.iter().all(|cell| cell.bg == Color::Reset));
                let input: String = (0..40)
                    .map(|column| buffer[(column, row)].symbol())
                    .collect();
                assert!(input.contains(if focused {
                    "Search: RP2040"
                } else {
                    "Search: [/] Type to filter"
                }));
                let background = Color::Rgb(41, 47, 55);
                terminal.draw(|frame| {
                    frame.render_widget(
                        Block::default().style(Style::new().bg(background)),
                        frame.area(),
                    );
                    search.render(frame, frame.area());
                })?;
                assert!(
                    terminal
                        .backend()
                        .buffer()
                        .content
                        .iter()
                        .all(|cell| cell.bg == background)
                );
            }
        }
        Ok(())
    }

    #[test]
    fn ranks_partial_terms_and_typos_without_fuzzing_numeric_ids() {
        let entries = || {
            [
                vec!["Arduino Mega 2560".into(), "atmega2560".into()],
                vec!["Raspberry Pi Pico".into(), "rp2040".into()],
                vec!["Arduino Uno".into(), "atmega328p".into()],
            ]
            .into_iter()
        };
        for (query, expected) in [
            ("RP2060", vec![1]),
            ("2560", vec![0]),
            ("2561", vec![]),
            ("ATMEGA", vec![0, 2]),
            ("2560 MEG", vec![0]),
            ("MG2560", vec![0]),
        ] {
            let mut search = ListSearch::default();
            search.insert(query);
            assert_eq!(search.rank(entries()), Some(expected), "{query}");
        }
    }
}
