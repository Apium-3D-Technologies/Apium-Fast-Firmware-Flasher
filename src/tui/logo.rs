use super::*;

const AFK: [&str; 5] = [
    r"    _     _____  _  __",
    r"   / \   |  ___|| |/ /",
    r"  / _ \  | |_   | ' / ",
    r" / ___ \ |  _|  | . \ ",
    r"/_/   \_\|_|    |_|\_\",
];

const WIDTH: u16 = AFK[0].len() as u16;
const HEIGHT: u16 = AFK.len() as u16;

pub(super) fn height(width: u16, available: u16) -> u16 {
    if width >= WIDTH && available >= HEIGHT {
        HEIGHT
    } else {
        available.min(1)
    }
}

pub(super) fn render(frame: &mut Frame<'_>, area: Rect) {
    let text = if height(area.width, area.height) == HEIGHT {
        AFK.into_iter().map(Line::raw).collect()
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
