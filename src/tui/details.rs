use super::*;
use ratatui::text::Text;

#[derive(Debug)]
pub(super) struct DetailPanel {
    pub(super) rows: Vec<DetailRow>,
    pub(super) footer: Option<&'static str>,
}

#[derive(Debug)]
pub(super) enum DetailRow {
    Heading(&'static str),
    Field(String, Text<'static>),
    Message(Text<'static>),
}

impl DetailPanel {
    pub(super) fn render(&self, frame: &mut Frame<'_>, area: Rect, index: usize) -> u16 {
        if area.is_empty() {
            return 0;
        }
        let body = match self.footer {
            Some(hint) => render_footer(frame, area, hint, Style::new().fg(Color::Yellow)),
            None => area,
        };

        let stacked = body.width < 33;
        let label_width = if stacked {
            body.width
        } else {
            let longest_label = self
                .rows
                .iter()
                .filter_map(|row| match row {
                    DetailRow::Field(label, _) => Some(Line::raw(label.as_str()).width() + 1),
                    _ => None,
                })
                .max()
                .unwrap_or_default();
            longest_label.min(usize::from(body.width) * 2 / 5).max(1) as u16
        };
        let value_indent = if stacked { 1 } else { label_width + 2 };
        let value_width = body.width.saturating_sub(value_indent);
        let mut cells = Vec::new();
        let mut top = 0u16;
        for row in &self.rows {
            match row {
                DetailRow::Heading(heading) => {
                    top = top.saturating_add(u16::from(top > 0));
                    let content = Text::styled(*heading, Style::new().bold());
                    top = push_cell(&mut cells, body.x, top, body.width, content);
                }
                DetailRow::Message(message) => {
                    top = push_cell(&mut cells, body.x, top, body.width, message.clone());
                }
                DetailRow::Field(label, value) => {
                    let label = Text::styled(format!("{label}:"), Style::new().fg(Color::Cyan));
                    let label_end = push_cell(&mut cells, body.x, top, label_width, label);
                    let value_top = if stacked { label_end } else { top };
                    let value_end = push_cell(
                        &mut cells,
                        body.x + value_indent,
                        value_top,
                        value_width,
                        value.clone(),
                    );
                    top = label_end.max(value_end);
                }
            }
        }

        let max_scroll = top.saturating_sub(body.height);
        let scroll = index.min(usize::from(max_scroll)) as u16;
        let end = scroll.saturating_add(body.height);
        for (rect, content) in cells {
            let first = rect.y.max(scroll);
            let last = rect.bottom().min(end);
            if first < last {
                frame.render_widget(
                    content.scroll((first - rect.y, 0)),
                    Rect::new(rect.x, body.y + (first - scroll), rect.width, last - first),
                );
            }
        }
        max_scroll
    }
}

impl App {
    pub(super) fn render_enter_hint(&self, frame: &mut Frame<'_>, area: Rect) -> Rect {
        match self.enter_hint() {
            Some(hint) => render_footer(frame, area, hint, Style::new().fg(ACTION_KEY).bold()),
            None => area,
        }
    }
}

fn render_footer(frame: &mut Frame<'_>, mut area: Rect, text: &str, style: Style) -> Rect {
    let footer = Paragraph::new(text)
        .alignment(Alignment::Center)
        .style(style)
        .wrap(Wrap { trim: true });
    let height = footer
        .line_count(area.width)
        .min(usize::from(area.height.saturating_sub(1))) as u16;
    area.height -= height;
    frame.render_widget(footer, Rect::new(area.x, area.bottom(), area.width, height));
    if height > 0 && area.height > 2 {
        area.height -= 1;
    }
    area
}

fn push_cell(
    cells: &mut Vec<(Rect, Paragraph<'static>)>,
    x: u16,
    top: u16,
    width: u16,
    text: Text<'static>,
) -> u16 {
    let content = Paragraph::new(text).wrap(Wrap { trim: true });
    let height = content.line_count(width).min(usize::from(u16::MAX - top)) as u16;
    cells.push((Rect::new(x, top, width, height), content));
    top + height
}
