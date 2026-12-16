use std::{
    env,
    io::{self, IsTerminal, Write},
    sync::LazyLock,
};

use clap::builder::styling::{AnsiColor, Style, Styles};
use regex::Regex;
use serde_json::Value;

use crate::VERSION;

pub(super) const HEADING: Style = AnsiColor::BrightRed.on_default().bold();
pub(super) const COMMAND: Style = AnsiColor::Cyan.on_default().bold();
pub(super) const KEY: Style = AnsiColor::Yellow.on_default();
pub(super) const SUCCESS: Style = AnsiColor::Green.on_default().bold();
pub(super) const TITLE: Style = Style::new().bold();
pub(super) const HELP: Styles = Styles::styled()
    .header(HEADING)
    .usage(HEADING)
    .literal(COMMAND)
    .placeholder(KEY);

pub(super) fn root_help_template() -> String {
    use clap::Subcommand;

    // Render the command metadata with Clap so descriptions, alignment, colors,
    // and wrapping stay consistent with the individual command help pages.
    let mut command = super::Command::augment_subcommands(
        clap::Command::new(crate::NAME)
            .disable_help_subcommand(true)
            .subcommand(
                clap::Command::new("help")
                    .display_order(1)
                    .about("Print this message or the help of the given subcommand(s)"),
            ),
    )
    .styles(HELP)
    .max_term_width(100)
    .help_template("{subcommands}");
    let mut table = command.render_help().ansi().to_string();
    // Display-order decades define the four groups in the root command table.
    let mut visible: Vec<_> = command
        .get_subcommands()
        .filter(|child| !child.is_hide_set())
        .collect();
    visible.sort_by_key(|child| child.get_display_order());
    for pair in visible.windows(2) {
        if pair[0].get_display_order() / 10 != pair[1].get_display_order() / 10 {
            let label = format!("\n  {COMMAND}{}{COMMAND:#}", pair[1].get_name());
            table = table.replace(&label, &format!("\n{label}"));
        }
    }
    format!(
        "{{before-help}}{{usage-heading}} {{usage}}\n\n{HEADING}Commands:{HEADING:#}\n{}\n\n{HEADING}Options:{HEADING:#}\n{{options}}",
        table.trim_end()
    )
}

fn can_style(tty: bool) -> bool {
    tty && env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
        && env::var_os("TERM").as_deref() != Some("dumb".as_ref())
        && env::var_os("CLICOLOR").as_deref() != Some("0".as_ref())
}

fn styled_stdout() -> bool {
    styled_terminal(io::stdout().is_terminal())
}

pub(super) fn styled_stderr() -> bool {
    styled_terminal(io::stderr().is_terminal())
}

fn styled_terminal(tty: bool) -> bool {
    if !can_style(tty) {
        return false;
    }
    #[cfg(windows)]
    return crossterm::ansi_support::supports_ansi();
    #[cfg(not(windows))]
    true
}

pub(super) fn rich_output(plain: bool) -> bool {
    !plain && styled_stdout()
}

pub(super) fn highlight(text: &str, style: Style, rich: bool) -> String {
    if rich {
        format!("{style}{text}{style:#}")
    } else {
        text.to_owned()
    }
}

#[derive(Clone, Copy)]
pub(super) enum JsonFormat {
    Compact,
    Pretty,
}

impl JsonFormat {
    pub(super) fn from_flags(compact: bool, pretty: bool) -> Option<Self> {
        if pretty {
            Some(Self::Pretty)
        } else {
            compact.then_some(Self::Compact)
        }
    }

    pub(super) fn flag(self) -> &'static str {
        match self {
            Self::Compact => "--json",
            Self::Pretty => "--json-pretty",
        }
    }

    pub(super) fn write(self, document: &Value) -> io::Result<()> {
        match self {
            Self::Compact => writeln!(io::stdout().lock(), "{document}"),
            Self::Pretty if styled_stdout() => {
                let mut stdout = io::stdout().lock();
                write_highlighted_json(&mut stdout, &format!("{document:#}"))?;
                writeln!(stdout)
            }
            Self::Pretty => writeln!(io::stdout().lock(), "{document:#}"),
        }
    }
}

fn write_highlighted_json(mut writer: impl Write, document: &str) -> io::Result<()> {
    // Match complete strings first so their contents retain the string color.
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#""(?:[^"\\]|\\.)*"|-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?|true|false|null"#)
            .expect("valid JSON token pattern")
    });
    let mut previous_end = 0;
    for token in TOKEN.find_iter(document) {
        let text = token.as_str();
        let style = match text.as_bytes()[0] {
            b'"' if document.as_bytes().get(token.end()) == Some(&b':') => AnsiColor::BrightBlue,
            b'"' => AnsiColor::Green,
            b't' | b'f' => AnsiColor::Yellow,
            b'n' => AnsiColor::Magenta,
            _ => AnsiColor::Cyan,
        }
        .on_default();
        writer.write_all(&document.as_bytes()[previous_end..token.start()])?;
        write!(writer, "{style}{text}{style:#}")?;
        previous_end = token.end();
    }
    writer.write_all(&document.as_bytes()[previous_end..])
}

pub(super) fn notice(marker: &str, text: &str, style: Style) -> String {
    if io::stderr().is_terminal() {
        let marker = highlight(marker, style, styled_stderr());
        format!("{marker}  {text}")
    } else {
        text.to_owned()
    }
}

pub(super) fn print_clap(message: &clap::Error, plain: bool) -> io::Result<()> {
    let stderr = message.use_stderr();
    let tty = if stderr {
        io::stderr().is_terminal()
    } else {
        io::stdout().is_terminal()
    };
    if !plain && can_style(tty) {
        return message.print();
    }
    // Keep redirected help and errors plain even if a parent process forces color.
    if stderr {
        write!(io::stderr().lock(), "{}", message.render())
    } else {
        write!(io::stdout().lock(), "{}", message.render())
    }
}

fn heading() -> String {
    let f = format!("{HEADING}F{HEADING:#}{TITLE}");
    format!(
        "{HEADING}FFF{HEADING:#}  {f}ast{TITLE:#} {f}irmware{TITLE:#} {f}lasher{TITLE:#}  {COMMAND}v{VERSION}{COMMAND:#}"
    )
}

pub(super) fn intro() -> String {
    format!(
        "Run {COMMAND}fff{COMMAND:#} for the interactive menu or {COMMAND}fff list{COMMAND:#} to see connected boards.\n\
         Try {COMMAND}fff flash firmware.bin --dry-run{COMMAND:#} to preview an upload to a detected board.\n\
         Use {COMMAND}fff help <command>{COMMAND:#} for options and {COMMAND}fff guide permissions{COMMAND:#} for device setup."
    )
}

pub(super) fn overview() -> String {
    format!("{}\n\n{}", heading(), intro())
}

pub(super) fn examples(commands: &[&str]) -> String {
    let mut text = format!("{HEADING}Examples{HEADING:#}");
    for command in commands {
        text.push_str(&format!("\n  {COMMAND}{command}{COMMAND:#}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_highlighting_preserves_escaped_strings_and_indentation() -> anyhow::Result<()> {
        let document = serde_json::json!({
            "key": "München \"true\" \\ null\n\u{1b}",
            "values": [-1.25, 1e-20, true, false, null]
        });
        let plain = format!("{document:#}");
        let mut bytes = Vec::new();
        write_highlighted_json(&mut bytes, &plain)?;
        let highlighted = String::from_utf8(bytes)?;
        assert!(highlighted.contains("\x1b[94m\"key\"\x1b[0m: "));
        let value = document["key"].to_string();
        assert!(highlighted.contains(&format!("\x1b[32m{value}\x1b[0m")));
        assert!(highlighted.contains("\x1b[36m-1.25\x1b[0m"));
        let exponential = document["values"][1].to_string();
        assert!(highlighted.contains(&format!("\x1b[36m{exponential}\x1b[0m")));
        assert!(highlighted.contains("\x1b[33mtrue\x1b[0m"));
        assert!(highlighted.contains("\x1b[35mnull\x1b[0m"));
        assert_eq!(
            clap::builder::StyledStr::from(highlighted).to_string(),
            plain
        );
        Ok(())
    }
}
