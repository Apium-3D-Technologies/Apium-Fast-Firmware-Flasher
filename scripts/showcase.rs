use std::io;

fn main() -> anyhow::Result<()> {
    fff::tui::record_showcase(&mut io::BufWriter::new(io::stdout().lock()))
}
