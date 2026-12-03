use std::{
    env,
    io::{self, IsTerminal, Write},
};

use clap::builder::styling::{AnsiColor, Style, Styles};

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
        "Run {COMMAND}fff{COMMAND:#} to open the interactive tui.  Use {COMMAND}fff list{COMMAND:#} to see connected micro-controllers.\n\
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
