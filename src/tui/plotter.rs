use std::collections::BTreeSet;

use ratatui::{
    symbols::Marker,
    widgets::{Axis, Chart, Dataset, GraphType},
};

use super::*;
use crate::monitor::plot::{History, MAX_CHANNELS, Plot};

const WINDOW: u64 = 300;
const COLORS: [Color; MAX_CHANNELS] = [
    Color::Cyan,
    Color::LightGreen,
    Color::LightMagenta,
    Color::Yellow,
    Color::LightBlue,
    Color::LightRed,
    Color::Green,
    Color::Magenta,
    Color::Rgb(255, 159, 67),
    Color::Rgb(129, 236, 236),
    Color::Rgb(183, 135, 245),
    Color::Rgb(223, 230, 120),
    Color::Rgb(80, 145, 255),
    Color::Rgb(254, 134, 181),
    Color::Rgb(75, 186, 139),
    Color::Rgb(239, 177, 115),
];

#[derive(Default)]
pub(super) struct Plotter {
    pub(super) data: Plot,
    paused: Option<History>,
    hidden: BTreeSet<String>,
    selected: usize,
    viewport: Viewport,
}

impl App {
    pub(super) fn switch_serial_view(&mut self, screen: Screen) {
        let status = std::mem::take(&mut self.status);
        self.set_screen(screen);
        self.status = status;
    }

    pub(super) fn plotter_key(&mut self, key: KeyCode) {
        match key {
            KeyCode::Tab | KeyCode::F(6) => self.switch_serial_view(Screen::Monitor),
            KeyCode::Char('p' | 'P') | KeyCode::F(7) => {
                self.start_input(Edit::PlotPattern, self.plotter.data.pattern().to_owned())
            }
            KeyCode::Up => self.plotter.selected = self.plotter.selected.saturating_sub(1),
            KeyCode::Down => {
                self.plotter.selected = (self.plotter.selected + 1)
                    .min(self.plotter.history().series.len().saturating_sub(1));
            }
            KeyCode::Enter => {
                if let Some(series) = self.plotter.history().series.get(self.plotter.selected) {
                    let name = series.name.clone();
                    if !self.plotter.hidden.remove(&name) {
                        self.plotter.hidden.insert(name);
                    }
                }
            }
            KeyCode::Char(' ') if !self.plotter.history().series.is_empty() => {
                self.plotter.paused = if self.plotter.paused.is_some() {
                    None
                } else {
                    Some(self.plotter.data.history.clone())
                };
            }
            KeyCode::Char('c' | 'C') => {
                self.plotter.data.clear();
                self.plotter.reset_view();
            }
            _ => {}
        }
    }
}

impl Plotter {
    pub(super) fn set_pattern(&mut self, source: &str) -> Result<()> {
        self.data.set_pattern(source)?;
        self.reset_view();
        Ok(())
    }

    fn reset_view(&mut self) {
        self.paused = None;
        self.hidden.clear();
        self.selected = 0;
        self.viewport.first.set(0);
    }

    fn history(&self) -> &History {
        self.paused.as_ref().unwrap_or(&self.data.history)
    }

    pub(super) fn shortcuts(&self) -> Vec<&'static str> {
        let mut keys = vec!["[TAB/ESC] Monitor", "[P] Pattern"];
        if !self.history().series.is_empty() {
            if self.history().series.len() > 1 {
                keys.push("[↑↓] Channel");
            }
            keys.extend([
                "[ENTER] Show/hide",
                if self.paused.is_some() {
                    "[SPACE] Resume"
                } else {
                    "[SPACE] Pause"
                },
                "[C] Clear",
            ]);
        }
        keys
    }

    pub(super) fn render(&self, frame: &mut Frame<'_>, area: Rect) {
        let history = self.history();
        let mode = if self.data.pattern().is_empty() {
            "Auto"
        } else {
            "Custom pattern"
        };
        let state = if self.paused.is_some() {
            "Paused"
        } else {
            "Live"
        };
        let title = format!("{state} · {mode}");
        if history.series.is_empty() {
            let hint = if self.data.pattern().is_empty() {
                "Waiting for measurements. Use named values, JSON, or three rows with the same numeric columns."
            } else {
                "Waiting for measurements matching the custom pattern."
            };
            render_text(frame, area, &title, hint);
            return;
        }

        let legend_height = history
            .series
            .len()
            .min(4)
            .min(usize::from(area.height.saturating_sub(5)));
        let [chart, legend] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(legend_height as u16)])
                .areas(area);
        self.render_chart(frame, chart, &title, history);
        if legend_height == 0 {
            return;
        }
        let offset = self
            .viewport
            .start(self.selected, history.series.len(), legend_height);
        let lines: Vec<_> = history
            .series
            .iter()
            .enumerate()
            .skip(offset)
            .take(legend_height)
            .map(|(index, series)| {
                let selected = if index == self.selected { "› " } else { "  " };
                let hidden = self.hidden.contains(&series.name);
                let value = series
                    .points
                    .back()
                    .map(|point| value_label(point.value))
                    .unwrap_or_default();
                let style = Style::new().fg(if hidden { MUTED } else { COLORS[index] });
                let status = if hidden { " (hidden)" } else { "" };
                Line::from(vec![
                    Span::raw(selected),
                    Span::styled(format!("{}  {value}{status}", series.name), style),
                ])
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), legend);
    }

    fn render_chart(&self, frame: &mut Frame<'_>, area: Rect, title: &str, history: &History) {
        let first = history.last_sample.saturating_sub(WINDOW - 1).max(1);
        let last = history.last_sample.max(first + 1);
        let mut bounds: Option<[f64; 2]> = None;
        let mut segments = Vec::new();
        for (index, series) in history.series.iter().enumerate() {
            if self.hidden.contains(&series.name) {
                continue;
            }
            let mut segment = None;
            for point in series
                .points
                .iter()
                .skip_while(|point| point.sample < first)
            {
                if segment != Some(point.segment) {
                    segments.push((COLORS[index], Vec::new()));
                    segment = Some(point.segment);
                }
                bounds = Some(match bounds {
                    Some([min, max]) => [min.min(point.value), max.max(point.value)],
                    None => [point.value, point.value],
                });
                segments
                    .last_mut()
                    .unwrap()
                    .1
                    .push(((point.sample - first) as f64, point.value));
            }
        }
        let Some([min, max]) = bounds else {
            render_text(
                frame,
                area,
                title,
                "No visible measurements in this window.",
            );
            return;
        };

        // Keep the chart's range finite even for very large but valid sensor values.
        let scale = min.abs().max(max.abs()).max(f64::MIN_POSITIVE);
        let y_bounds = if min == max {
            [min / scale - 0.1, max / scale + 0.1]
        } else {
            [min / scale, max / scale]
        };
        for (_, points) in &mut segments {
            for (_, value) in points {
                *value /= scale;
            }
        }
        let datasets = segments
            .iter()
            .map(|(color, points)| {
                Dataset::default()
                    .data(points)
                    .marker(Marker::Braille)
                    .graph_type(GraphType::Line)
                    .style(Style::new().fg(*color))
            })
            .collect();
        let axis_style = Style::new().fg(MUTED);
        let x_axis = Axis::default()
            .title("Sample")
            .style(axis_style)
            .bounds([0.0, (last - first) as f64])
            .labels([first.to_string(), last.to_string()]);
        let y_axis = Axis::default()
            .style(axis_style)
            .bounds(y_bounds)
            .labels(if min == max {
                vec![String::new(), value_label(min), String::new()]
            } else {
                vec![value_label(min), value_label(max)]
            });
        frame.render_widget(
            Chart::new(datasets)
                .block(panel(title))
                .x_axis(x_axis)
                .y_axis(y_axis),
            area,
        );
    }
}

fn value_label(value: f64) -> String {
    if value.abs() >= 10_000.0 || (value != 0.0 && value.abs() < 0.01) {
        format!("{value:.2e}")
    } else {
        format!("{value:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::monitor::plot::Chunk;

    #[test]
    fn plotter_draws_channels_and_keeps_collecting_when_paused() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.switch_serial_view(Screen::Plotter);
        app.status = "Connected".into();
        app.plotter
            .data
            .push(Chunk::contiguous("temp=23 fan=1200\ntemp=24 fan=1250\n"));

        let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
        let frame = terminal.draw(|frame| app.render(frame))?;
        let screen = frame
            .buffer
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(screen.contains("temp  24"), "{screen}");
        assert!(screen.contains("fan  1250"), "{screen}");
        assert!(
            screen
                .chars()
                .any(|c| ('\u{2801}'..='\u{28ff}').contains(&c))
        );

        app.plotter_key(KeyCode::Down);
        app.plotter_key(KeyCode::Enter);
        assert!(app.plotter.hidden.contains("fan"));
        app.plotter_key(KeyCode::Char(' '));
        app.plotter
            .data
            .push(Chunk::contiguous("temp=26 fan=1300\n"));
        assert_eq!(app.plotter.history().last_sample, 2);
        app.plotter_key(KeyCode::Char(' '));
        assert_eq!(app.plotter.history().last_sample, 3);

        let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        app.key(tab);
        assert!(app.screen == Screen::Monitor);
        assert_eq!(app.status, "Connected");
        app.monitor_input = "plotter".into();
        app.key(tab);
        assert!(app.screen == Screen::Plotter);
        assert_eq!(app.plotter.history().last_sample, 3);
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert!(matches!(app.edit, Some(Edit::PlotPattern)));
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.screen == Screen::Plotter);
        app.key(tab);
        assert!(app.screen == Screen::Monitor);
        assert_eq!(app.monitor_input, "plotter");
        Ok(())
    }
}
