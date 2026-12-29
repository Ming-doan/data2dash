//! Interactive terminal prompts with hidden secret entry and mockable test I/O.

use std::{
    collections::VecDeque,
    fs::OpenOptions,
    io::{self, BufRead, BufReader, Write},
    os::fd::AsFd,
};

use rustix::termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcsetattr};
use zeroize::Zeroizing;

/// Abstraction over terminal output and line/secret input for interactive flows and tests.
pub trait PromptIo {
    fn print(&mut self, line: &str);
    fn prompt_line(&mut self, prompt: &str) -> Result<String, String>;
    fn prompt_secret(&mut self, prompt: &str) -> Result<Zeroizing<String>, String>;
}

/// Terminal prompt implementation that prefers `/dev/tty` when stdin is piped.
pub struct TerminalPrompt {
    use_dev_tty: bool,
}

impl Default for TerminalPrompt {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalPrompt {
    #[must_use]
    pub fn new() -> Self {
        let use_dev_tty = !io::IsTerminal::is_terminal(&io::stdin())
            && OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/tty")
                .is_ok();
        Self { use_dev_tty }
    }

    fn read_line_raw(&self, hidden: bool) -> Result<Zeroizing<String>, String> {
        if self.use_dev_tty {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/tty")
                .map_err(|e| format!("cannot open /dev/tty: {e}"))?;
            let _guard = if hidden {
                Some(disable_echo(&file)?)
            } else {
                None
            };
            let mut reader = BufReader::new(&file);
            let mut line = Zeroizing::new(String::new());
            let read = reader
                .read_line(&mut line)
                .map_err(|e| format!("failed to read input: {e}"))?;
            if read == 0 {
                return Err("unexpected end of input".to_owned());
            }
            trim_line_end(&mut line);
            return Ok(line);
        }

        let stdin = io::stdin();
        let _guard = if hidden {
            Some(disable_echo(&stdin)?)
        } else {
            None
        };
        let mut line = Zeroizing::new(String::new());
        let read = stdin
            .lock()
            .read_line(&mut line)
            .map_err(|e| format!("failed to read input: {e}"))?;
        if read == 0 {
            return Err("unexpected end of input".to_owned());
        }
        trim_line_end(&mut line);
        Ok(line)
    }
}

impl PromptIo for TerminalPrompt {
    fn print(&mut self, line: &str) {
        let mut stderr = io::stderr().lock();
        let _ = writeln!(stderr, "{line}");
        let _ = stderr.flush();
    }

    fn prompt_line(&mut self, prompt: &str) -> Result<String, String> {
        {
            let mut stderr = io::stderr().lock();
            let _ = write!(stderr, "{prompt}");
            let _ = stderr.flush();
        }
        let line = self.read_line_raw(false)?;
        Ok(line.as_str().to_owned())
    }

    fn prompt_secret(&mut self, prompt: &str) -> Result<Zeroizing<String>, String> {
        {
            let mut stderr = io::stderr().lock();
            let _ = write!(stderr, "{prompt}");
            let _ = stderr.flush();
        }
        let secret = self.read_line_raw(true)?;
        {
            let mut stderr = io::stderr().lock();
            let _ = writeln!(stderr);
            let _ = stderr.flush();
        }
        Ok(secret)
    }
}

struct EchoGuard<Fd: AsFd> {
    fd: Fd,
    original: Termios,
}

impl<Fd: AsFd> Drop for EchoGuard<Fd> {
    fn drop(&mut self) {
        let _ = tcsetattr(&self.fd, OptionalActions::Now, &self.original);
    }
}

fn disable_echo<Fd: AsFd>(fd: Fd) -> Result<Option<EchoGuard<Fd>>, String> {
    let Ok(original) = tcgetattr(&fd) else {
        return Ok(None);
    };
    let mut masked = original.clone();
    masked.local_modes.remove(LocalModes::ECHO);
    tcsetattr(&fd, OptionalActions::Flush, &masked)
        .map_err(|e| format!("cannot disable terminal echo: {e}"))?;
    Ok(Some(EchoGuard { fd, original }))
}

fn trim_line_end(buf: &mut Zeroizing<String>) {
    while buf.ends_with('\n') || buf.ends_with('\r') {
        buf.pop();
    }
}

/// Prompts for a yes/no choice with a default value.
pub fn prompt_yes_no(
    io: &mut dyn PromptIo,
    question: &str,
    default_yes: bool,
) -> Result<bool, String> {
    let suffix = if default_yes { "[Y/n]" } else { "[y/N]" };
    loop {
        let answer = io.prompt_line(&format!("{question} {suffix}: "))?;
        let trimmed = answer.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            return Ok(default_yes);
        }
        match trimmed.as_str() {
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => io.print("Please enter y or n."),
        }
    }
}

/// Prompts for a numbered menu choice (`1..=max`), returning a 0-based index.
pub fn prompt_choice(
    io: &mut dyn PromptIo,
    title: &str,
    options: &[&str],
    default_idx: usize,
) -> Result<usize, String> {
    io.print("");
    io.print(title);
    for (idx, opt) in options.iter().enumerate() {
        let marker = if idx == default_idx { " (default)" } else { "" };
        io.print(&format!("  {}) {}{}", idx + 1, opt, marker));
    }
    loop {
        let raw = io.prompt_line(&format!(
            "Select [1-{}] (default {}): ",
            options.len(),
            default_idx + 1
        ))?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(default_idx);
        }
        if let Ok(num) = trimmed.parse::<usize>()
            && (1..=options.len()).contains(&num)
        {
            return Ok(num - 1);
        }
        io.print(&format!("Enter a number between 1 and {}.", options.len()));
    }
}

/// Deterministic scripted prompt I/O for unit tests.
#[derive(Default)]
pub struct ScriptedPrompt {
    pub outputs: Vec<String>,
    lines: VecDeque<String>,
    secrets: VecDeque<Zeroizing<String>>,
}

impl ScriptedPrompt {
    pub fn new(
        lines: impl IntoIterator<Item = &'static str>,
        secrets: impl IntoIterator<Item = &'static str>,
    ) -> Self {
        Self {
            outputs: Vec::new(),
            lines: lines.into_iter().map(str::to_owned).collect(),
            secrets: secrets
                .into_iter()
                .map(|s| Zeroizing::new(s.to_owned()))
                .collect(),
        }
    }
}

impl PromptIo for ScriptedPrompt {
    fn print(&mut self, line: &str) {
        self.outputs.push(line.to_owned());
    }

    fn prompt_line(&mut self, prompt: &str) -> Result<String, String> {
        self.outputs.push(prompt.to_owned());
        self.lines
            .pop_front()
            .ok_or_else(|| "scripted prompt ran out of lines".to_owned())
    }

    fn prompt_secret(&mut self, prompt: &str) -> Result<Zeroizing<String>, String> {
        self.outputs.push(prompt.to_owned());
        self.secrets
            .pop_front()
            .ok_or_else(|| "scripted prompt ran out of secrets".to_owned())
    }
}
