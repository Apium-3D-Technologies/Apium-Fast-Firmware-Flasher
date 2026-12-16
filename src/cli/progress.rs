use std::{
    io::{self, IsTerminal},
    sync::{Arc, Mutex, OnceLock, Weak, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};

use crossterm::{
    execute,
    terminal::{Clear, ClearType},
};

use crate::flash::{Progress, Stage};

use super::terminal::{self, COMMAND};

const BAR_WIDTH: usize = 16;
const SWEEP_FRAMES: usize = 2 * (BAR_WIDTH + 1);
const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const BLOCKS: [char; 9] = ['─', '▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];
const TICK: Duration = Duration::from_millis(80);

#[derive(Default)]
pub(crate) struct Bar(Option<Active>);

struct Active {
    line: Arc<Mutex<Line>>,
    stop: mpsc::Sender<()>,
    worker: Option<JoinHandle<()>>,
}

struct Line {
    message: String,
    percent: Option<usize>,
    frame: usize,
    paused: usize,
    stage: Option<Stage>,
    styled: bool,
}

fn active_lines() -> &'static Mutex<Vec<Weak<Mutex<Line>>>> {
    static LINES: OnceLock<Mutex<Vec<Weak<Mutex<Line>>>>> = OnceLock::new();
    LINES.get_or_init(Mutex::default)
}

struct Paused(Vec<Arc<Mutex<Line>>>);

impl Paused {
    fn new(lines: Vec<Arc<Mutex<Line>>>) -> Self {
        for line in &lines {
            let mut line = line.lock().unwrap();
            if line.paused == 0 {
                Line::clear();
            }
            line.paused += 1;
        }
        Self(lines)
    }
}

impl Drop for Paused {
    fn drop(&mut self) {
        for line in &self.0 {
            let mut line = line.lock().unwrap();
            line.paused -= 1;
            line.draw();
        }
    }
}

/// Host setup can run below the CLI's progress owner. Keep its sudo/installer
/// prompts readable, including nested suspensions and error returns.
pub(crate) fn suspend_active<T>(action: impl FnOnce() -> T) -> T {
    let lines = active_lines()
        .lock()
        .unwrap()
        .iter()
        .filter_map(Weak::upgrade)
        .collect();
    let _paused = Paused::new(lines);
    action()
}

impl Bar {
    pub(crate) fn start(label: &'static str, enabled: bool) -> Self {
        if !enabled || !io::stderr().is_terminal() {
            return Self::default();
        }
        let line = Arc::new(Mutex::new(Line {
            message: label.into(),
            percent: None,
            frame: 0,
            paused: 0,
            stage: None,
            styled: terminal::styled_stderr(),
        }));
        {
            let mut active = active_lines().lock().unwrap();
            active.retain(|line| line.strong_count() > 0);
            active.push(Arc::downgrade(&line));
        }
        line.lock().unwrap().draw();
        let tick_line = line.clone();
        let (stop, ticks) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("fff-progress".into())
            .spawn(move || {
                while ticks.recv_timeout(TICK) == Err(mpsc::RecvTimeoutError::Timeout) {
                    let mut line = tick_line.lock().unwrap();
                    if line.paused == 0 && line.percent.is_none() {
                        line.frame = line.frame.wrapping_add(1);
                        line.draw();
                    }
                }
            })
            .ok();
        Self(Some(Active { line, stop, worker }))
    }

    pub(crate) fn update(&self, progress: Progress) {
        if let Some(active) = &self.0 {
            let mut line = active.line.lock().unwrap();
            let percent = progress
                .fraction
                .map(|fraction| (fraction.clamp(0.0, 1.0) * 100.0).round() as usize);
            if line.stage == Some(progress.stage)
                && line.message == progress.message
                && line.percent == percent
            {
                return;
            }
            if line.stage != Some(progress.stage)
                && matches!(
                    progress.stage,
                    Stage::WaitingForBootloader | Stage::WaitingForReconnect
                )
            {
                Line::clear();
                eprintln!("{}", progress.message);
            }
            line.stage = Some(progress.stage);
            line.message = progress.message;
            line.percent = percent;
            line.draw();
        }
    }

    pub(crate) fn suspend<T>(&self, action: impl FnOnce() -> T) -> T {
        let _paused = Paused::new(self.0.iter().map(|active| active.line.clone()).collect());
        action()
    }

    pub(crate) fn finish(&mut self) {
        if let Some(mut active) = self.0.take() {
            active.stop();
            Line::clear();
        }
    }
}

impl Active {
    fn stop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Bar {
    fn drop(&mut self) {
        if let Some(active) = &mut self.0 {
            active.stop();
            Line::clear();
        }
    }
}

impl Line {
    fn clear() {
        let _ = execute!(
            io::stderr().lock(),
            crossterm::cursor::MoveToColumn(0),
            Clear(ClearType::CurrentLine)
        );
    }

    fn draw(&self) {
        if self.paused > 0 {
            return;
        }
        let (heading, track) = if let Some(percent) = self.percent {
            (format!("◉ {percent:>3}%"), measured_track(percent))
        } else {
            (
                SPINNER[self.frame % SPINNER.len()].to_string(),
                sweeping_track(self.frame),
            )
        };
        let text = render(
            &heading,
            &track,
            &self.message,
            self.styled,
            COMMAND,
            terminal_width(),
        );
        // Overwrite in place so the terminal never displays an empty frame.
        let _ = execute!(
            io::stderr().lock(),
            crossterm::cursor::MoveToColumn(0),
            crossterm::style::Print(text),
            Clear(ClearType::UntilNewLine)
        );
    }
}

fn measured_track(percent: usize) -> String {
    let eighths = percent * BAR_WIDTH * 8 / 100;
    (0..BAR_WIDTH)
        .map(|column| BLOCKS[eighths.saturating_sub(column * 8).min(8)])
        .collect()
}

fn sweeping_track(frame: usize) -> String {
    let tick = frame % SWEEP_FRAMES;
    let center = tick.min(SWEEP_FRAMES - tick);
    // Pad the sweep so its leading and trailing edges cross the ends of the track.
    (1..=BAR_WIDTH)
        .map(|column| match center.abs_diff(column) {
            0 => '█',
            1 => '▓',
            2 => '▒',
            _ => '─',
        })
        .collect()
}

fn terminal_width() -> usize {
    crossterm::terminal::size().map_or(80, |(width, _)| usize::from(width))
}

fn render(
    heading: &str,
    track: &str,
    label: &str,
    styled: bool,
    accent: clap::builder::styling::Style,
    width: usize,
) -> String {
    use ratatui::text::Span;

    // Leave the last terminal cell free to avoid a wrap before the next redraw.
    let mut remaining = width.saturating_sub(Span::raw(heading).width() + 1);
    let mut text = terminal::highlight(heading, accent, styled);
    if remaining >= BAR_WIDTH + 12 {
        text.push_str("  ");
        text.push_str(&terminal::highlight(track, accent, styled));
        remaining -= BAR_WIDTH + 2;
    }
    if remaining < 3 {
        return text;
    }
    text.push_str("  ");
    remaining -= 2;
    for ch in label.chars().filter(|ch| !ch.is_control()) {
        let mut buffer = [0; 4];
        let character: &str = ch.encode_utf8(&mut buffer);
        let cells = Span::raw(character).width();
        if cells > remaining {
            break;
        }
        text.push(ch);
        remaining -= cells;
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_track_shows_partial_cells_and_full_completion() {
        assert_eq!(measured_track(0), "─".repeat(BAR_WIDTH));
        assert_eq!(measured_track(50), "████████────────");
        assert_eq!(measured_track(51), "████████▏───────");
        assert_eq!(measured_track(100), "█".repeat(BAR_WIDTH));
    }

    #[test]
    fn waiting_track_sweeps_in_both_directions() {
        assert!(sweeping_track(1).starts_with('█'));
        assert!(sweeping_track(BAR_WIDTH).ends_with('█'));
        assert_eq!(sweeping_track(1), sweeping_track(SWEEP_FRAMES - 1));
    }

    #[test]
    fn narrow_terminals_keep_the_percentage_and_fit_wide_text() {
        let text = render("◉  51%", &measured_track(51), "接続中", false, COMMAND, 13);
        assert_eq!(text, "◉  51%  接続");
    }
}
