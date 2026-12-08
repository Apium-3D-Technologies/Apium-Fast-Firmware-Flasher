use super::*;
use crate::cli::prompt::Selection;

pub(super) struct PortConsent {
    conflict: PortConflict,
    pub(super) reply: Sender<bool>,
    pub(super) selection: Selection,
}

impl PortConsent {
    pub(super) fn new(conflict: PortConflict, reply: Sender<bool>) -> Self {
        Self {
            conflict,
            reply,
            selection: Selection::default(),
        }
    }
}

impl App {
    pub(super) fn render_port_consent(
        &self,
        frame: &mut Frame<'_>,
        mut area: Rect,
        consent: &PortConsent,
    ) {
        if area.is_empty() {
            return;
        }
        if area.height >= 8 {
            let header = Rect { height: 1, ..area };
            render_header(frame, header, self.mode_title(header.width));
            area.y += 1;
            area.height -= 1;
        }

        let width = area.width.min(68);
        let mut dialog = Rect::new(
            area.x + (area.width - width) / 2,
            area.y,
            width,
            area.height,
        );
        let block = (width >= 24 && area.height >= 6).then(|| {
            panel(" Serial port in use ")
                .title_style(Style::new().fg(ACTION_KEY).bold())
                .padding(Padding::horizontal(1))
        });
        let inner = block.as_ref().map_or(dialog, |block| block.inner(dialog));

        let question = if inner.width >= 39 {
            "Terminate these processes and continue?"
        } else {
            "Terminate processes?"
        };
        let show_question = inner.width >= 20 && inner.height >= 3;
        let show_keys = inner.width >= 17 && inner.height >= 4;
        let footer_height = 1 + u16::from(show_question) + u16::from(show_keys);
        let gap = u16::from(inner.height >= 7);

        let mut lines = vec![Line::from(vec![
            Span::styled("Port  ", Style::new().fg(Color::Cyan)),
            Span::raw(consent.conflict.port.as_str()),
        ])];
        lines.extend(consent.conflict.owners.iter().map(|owner| {
            Line::from(vec![
                Span::styled(format!("PID {}  ", owner.pid), Style::new().fg(Color::Cyan)),
                Span::raw(owner.display_name()),
            ])
        }));
        let details = Paragraph::new(lines).wrap(Wrap { trim: true });
        let detail_height = details.line_count(inner.width);
        let chrome = dialog.height - inner.height + gap + footer_height;
        dialog.height = detail_height
            .saturating_add(usize::from(chrome))
            .min(usize::from(area.height)) as u16;
        dialog.y += (area.height - dialog.height) / 2;
        let inner = if let Some(block) = block {
            let inner = block.inner(dialog);
            frame.render_widget(block, dialog);
            inner
        } else {
            dialog
        };
        let [body, _, question_area, choices_area, keys_area] = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(gap),
            Constraint::Length(u16::from(show_question)),
            Constraint::Length(1),
            Constraint::Length(u16::from(show_keys)),
        ])
        .areas(inner);

        let limit = detail_height
            .saturating_sub(usize::from(body.height))
            .min(usize::from(u16::MAX)) as u16;
        self.detail_max_scroll.set(limit);
        frame.render_widget(
            details.scroll((self.index.min(usize::from(limit)) as u16, 0)),
            body,
        );
        frame.render_widget(
            Paragraph::new(question)
                .centered()
                .style(Style::new().bold()),
            question_area,
        );
        let yes = consent.selection.yes;
        let labels = if inner.width >= 13 {
            ["No", "Yes"]
        } else {
            ["N", "Y"]
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                choice(labels[0], !yes, Color::Black, ACTION_KEY),
                Span::raw("  "),
                choice(labels[1], yes, ON_ACCENT, ACCENT),
            ]))
            .centered(),
            choices_area,
        );
        let keys = if limit > 0 {
            if inner.width >= 25 {
                "←/→ Enter Esc · PgUp/PgDn"
            } else {
                "←/→ Enter Esc Pg↓"
            }
        } else if inner.width >= 41 {
            "←/→ Select · Enter Confirm · Esc Cancel"
        } else {
            "←/→ · Enter · Esc"
        };
        frame.render_widget(
            Paragraph::new(keys)
                .centered()
                .style(Style::new().fg(ACTION_KEY)),
            keys_area,
        );
    }
}

fn choice(label: &str, selected: bool, foreground: Color, background: Color) -> Span<'static> {
    if selected {
        Span::styled(
            format!("› {label} "),
            Style::new().fg(foreground).bg(background).bold(),
        )
    } else {
        Span::raw(format!("  {label} "))
    }
}
