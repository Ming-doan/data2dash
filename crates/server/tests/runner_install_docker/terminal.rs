//! A command in a pseudo-terminal, as a person sees it.

use std::{
    io::{Read, Write},
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::mpsc::{Receiver, channel},
    thread,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(60);

pub struct Terminal {
    script: Child,
    keyboard: ChildStdin,
    output: Receiver<Vec<u8>>,
    /// Everything that was shown.
    pub screen: String,
    read_to: usize,
}

impl Terminal {
    /// Starts a shell command with the folder and the environment of `settings`.
    pub fn start(settings: &Command, command: &str) -> Self {
        // A real terminal starts with SIGHUP enabled; reset it in case the test runner ignores it.
        let mut script = Command::new("env");
        script.args([
            "--default-signal=HUP",
            "script",
            "--quiet",
            "--flush",
            "--return",
            "--command",
            command,
            "/dev/null",
        ]);
        for (name, value) in settings.get_envs() {
            script.env(name, value.unwrap());
        }
        script.current_dir(settings.get_current_dir().unwrap());
        script.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut script = script.spawn().expect("`script` makes the terminal");
        let mut shown = script.stdout.take().unwrap();
        let (sender, output) = channel();
        thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(length @ 1..) = shown.read(&mut buffer) {
                if sender.send(buffer[..length].to_vec()).is_err() {
                    break;
                }
            }
        });
        Self {
            keyboard: script.stdin.take().unwrap(),
            script,
            output,
            screen: String::new(),
            read_to: 0,
        }
    }

    /// Waits until `prompt` is visible after what was answered before. Then types `answer`.
    pub fn answer(&mut self, prompt: &str, answer: &str) {
        self.wait_for(prompt);
        writeln!(self.keyboard, "{answer}").unwrap();
    }

    /// Waits until `text` is visible. Then the terminal is gone, as when a connection drops.
    pub fn close_at(mut self, text: &str) {
        self.wait_for(text);
        self.script.kill().unwrap();
        self.script.wait().unwrap();
    }

    fn wait_for(&mut self, prompt: &str) {
        let deadline = Instant::now() + LIMIT;
        loop {
            if let Some(at) = self.screen[self.read_to..].find(prompt) {
                self.read_to += at + prompt.len();
                break;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left) {
                Ok(bytes) => self.screen += &String::from_utf8_lossy(&bytes),
                Err(_) => panic!("{prompt:?} is not visible:\n{}", self.screen),
            }
        }
    }

    /// Waits for the end.
    pub fn finish(&mut self) -> ExitStatus {
        while let Ok(bytes) = self.output.recv_timeout(LIMIT) {
            self.screen += &String::from_utf8_lossy(&bytes);
        }
        let _ = self.script.kill();
        self.script.wait().unwrap()
    }
}
