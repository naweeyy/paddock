//! Terminal output helpers: colors (off when not a TTY or NO_COLOR is set) and a
//! progress bar.

use std::io::IsTerminal;
use std::sync::OnceLock;

use indicatif::{ProgressBar, ProgressStyle};

use paddock_client::Progress;

fn color_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("NO_COLOR").is_none() && std::io::stdout().is_terminal())
}

fn paint(code: &str, s: &str) -> String {
    if color_enabled() {
        format!("\x1b[{code}m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

pub fn green(s: &str) -> String {
    paint("32", s)
}
pub fn red(s: &str) -> String {
    paint("31", s)
}
pub fn yellow(s: &str) -> String {
    paint("33", s)
}
pub fn cyan(s: &str) -> String {
    paint("36", s)
}
pub fn bold(s: &str) -> String {
    paint("1", s)
}
pub fn dim(s: &str) -> String {
    paint("2", s)
}

pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// Byte progress bar, shown only for transfers worth watching.
#[derive(Default)]
pub struct Bar {
    bar: Option<ProgressBar>,
}

impl Progress for Bar {
    fn start(&mut self, label: &str, total: u64) {
        if total < 512 * 1024 || !std::io::stderr().is_terminal() {
            return;
        }
        let bar = ProgressBar::new(total);
        bar.set_style(
            ProgressStyle::with_template(
                "{msg:>8} [{bar:30}] {bytes}/{total_bytes} {bytes_per_sec}",
            )
            .unwrap()
            .progress_chars("=> "),
        );
        bar.set_message(label.to_string());
        self.bar = Some(bar);
    }

    fn advance(&mut self, bytes: u64) {
        if let Some(b) = &self.bar {
            b.inc(bytes);
        }
    }

    fn finish(&mut self) {
        if let Some(b) = self.bar.take() {
            b.finish_and_clear();
        }
    }
}

/// Render a FiveM console message: `^0`…`^9` color codes become ANSI colors on a
/// terminal and are removed otherwise; stray ANSI sequences are removed when
/// colors are off.
pub fn fivem_text(s: &str) -> String {
    let color = color_enabled();
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut colored = false;
    while let Some(c) = chars.next() {
        if c == '^'
            && let Some(d) = chars.peek().and_then(|d| d.to_digit(10))
        {
            chars.next();
            if color {
                let code = match d {
                    0 => "0",
                    1 => "31",
                    2 => "32",
                    3 => "33",
                    4 => "34",
                    5 => "36",
                    6 => "35",
                    7 => "37",
                    8 => "91",
                    _ => "90",
                };
                out.push_str(&format!("\x1b[{code}m"));
                colored = d != 0;
            }
            continue;
        }
        if c == '\x1b' && !color {
            // Skip an ANSI CSI sequence: ESC [ ... final byte.
            if chars.peek() == Some(&'[') {
                chars.next();
                for f in chars.by_ref() {
                    if ('@'..='~').contains(&f) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    if colored {
        out.push_str("\x1b[0m");
    }
    out
}

/// One console line for the terminal.
pub fn console_line(l: &paddock_core::proto::ConsoleLine) -> String {
    let channel = l.channel.strip_prefix("script:").unwrap_or(&l.channel);
    if channel.is_empty() {
        fivem_text(&l.message)
    } else {
        format!(
            "{} {}",
            dim(&format!("[{channel}]")),
            fivem_text(&l.message)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::fivem_text;

    #[test]
    fn strips_codes_without_a_terminal() {
        // Tests do not run on a TTY, so colors are off.
        assert_eq!(fivem_text("^1error^0 in ^3main.lua"), "error in main.lua");
        assert_eq!(fivem_text("\x1b[31mred\x1b[0m"), "red");
        assert_eq!(fivem_text("2^3 = 8"), "2 = 8");
        assert_eq!(fivem_text("caret ^ alone"), "caret ^ alone");
    }
}
