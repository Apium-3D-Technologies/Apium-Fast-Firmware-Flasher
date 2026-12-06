use super::*;

const ROUNDED: [&str; 5] = [
    "╭─────╮ ╭─────╮ ╭─────╮",
    "│ ╭───╯ ╰───╮ │ │ ╭───╯",
    "│ ╰─╮     ╭─╯ │ │ ╰─╮  ",
    "│ ╭─╯     ╰─╮ │ │ ╭─╯  ",
    "╰─╯         ╰─╯ ╰─╯    ",
];
const SQUARE: [&str; 5] = [
    "┌─────┐ ┌─────┐ ┌─────┐",
    "│ ┌───┘ └───┐ │ │ ┌───┘",
    "│ └─┐     ┌─┘ │ │ └─┐  ",
    "│ ┌─┘     └─┐ │ │ ┌─┘  ",
    "└─┘         └─┘ └─┘    ",
];
const WIDTH: u16 = 23;
const HEIGHT: u16 = ROUNDED.len() as u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Corners {
    Rounded,
    Square,
}

impl Corners {
    pub(super) fn detect() -> Self {
        Self::for_terminal(
            &std::env::var("TERM").unwrap_or_default(),
            &std::env::var("FFF_LOGO_STYLE").unwrap_or_default(),
        )
    }

    pub(super) fn for_terminal(term: &str, preference: &str) -> Self {
        match preference {
            "rounded" => Self::Rounded,
            "square" => Self::Square,
            _ if term == "linux" || term.starts_with("linux-") => Self::Square,
            _ => Self::Rounded,
        }
    }
}

pub(super) fn height(width: u16, available: u16) -> u16 {
    if width >= WIDTH && available >= HEIGHT {
        HEIGHT
    } else {
        available.min(1)
    }
}

pub(super) fn render(frame: &mut Frame<'_>, area: Rect, corners: Corners) {
    let text = if height(area.width, area.height) == HEIGHT {
        let rows = match corners {
            Corners::Rounded => ROUNDED,
            Corners::Square => SQUARE,
        };
        rows.into_iter().map(Line::raw).collect()
    } else {
        vec![Line::raw(DISPLAY_NAME)]
    };
    // Follow the terminal's foreground and background in both light and dark themes.
    frame.render_widget(
        Paragraph::new(text)
            .alignment(Alignment::Center)
            .style(Style::new().fg(Color::Reset).bg(Color::Reset).bold()),
        area,
    );
}
