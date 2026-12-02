use super::*;

const F: [&str; 5] = ["╭─────╮", "│ ╭───╯", "│ ╰─╮  ", "│ ╭─╯  ", "╰─╯    "];
const WIDTH: u16 = 3 * 7 + 2;
const HEIGHT: u16 = F.len() as u16;

pub(super) fn height(width: u16, available: u16) -> u16 {
    if width >= WIDTH && available >= HEIGHT {
        HEIGHT
    } else {
        available.min(1)
    }
}

pub(super) fn render(frame: &mut Frame<'_>, area: Rect) {
    let text = if height(area.width, area.height) == HEIGHT {
        F.into_iter()
            .map(|row| {
                let mirror: String = row
                    .chars()
                    .rev()
                    .map(|symbol| match symbol {
                        '╭' => '╮',
                        '╮' => '╭',
                        '╰' => '╯',
                        '╯' => '╰',
                        _ => symbol,
                    })
                    .collect();
                Line::raw(format!("{row} {mirror} {row}"))
            })
            .collect()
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
