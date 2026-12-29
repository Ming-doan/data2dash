//! `agent-check`: shows the sign-in of this runner and tries it with a few short messages.

use uuid::Uuid;

use super::{
    config_store::{AgentKind, AiConfig},
    prompt::PromptIo,
};
use crate::{
    agents::{
        self, AgentAdapter, Login, Reply, SessionId,
        claude::{ClaudeAdapter, ClaudeOptions},
        login_home, run_as_agent, stored_login,
    },
    launcher::Launcher,
    layout::DataLayout,
};

struct Check<'a> {
    layout: &'a DataLayout,
    launcher: &'a Launcher,
    adapter: ClaudeAdapter,
    config: AiConfig,
    /// Removed at the end.
    sessions: Vec<SessionId>,
    failed: bool,
}

pub async fn run(
    layout: &DataLayout,
    launcher: &Launcher,
    marker: bool,
    io: &mut dyn PromptIo,
) -> Result<(), String> {
    let config =
        AiConfig::load(layout)?.ok_or("no AI program is set up. Run `data2dash login`.")?;
    if config.agent != AgentKind::Claude {
        return Err("`agent-check` knows only Claude Code so far".to_owned());
    }
    let adapter = ClaudeAdapter::new(layout.clone(), launcher.clone(), ClaudeOptions::default());
    let mut check = Check {
        layout,
        launcher,
        adapter,
        config,
        sessions: Vec::new(),
        failed: false,
    };
    let status = agents::signed_in(&check.adapter, &check.login()?).await?;
    let version = status.version.unwrap_or_default();
    io.print(&format!("{} {version}", AgentKind::Claude.label()));
    io.print(&format!("Login: {}", check.config.auth_method.label()));
    if let Some(ends) = status.login_ends_at {
        io.print(&format!("The sign-in ends around {ends}."));
    }
    let checked = check.all(marker, io).await;
    check.remove_sessions().await;
    checked?;
    if check.failed {
        return Err("a check failed".to_owned());
    }
    Ok(())
}

impl Check<'_> {
    fn login(&self) -> Result<Login, String> {
        stored_login(self.layout, &self.config).map_err(|error| error.to_string())
    }

    async fn ask(
        &mut self,
        session: Option<SessionId>,
        text: &str,
    ) -> Result<(Reply, Result<(), String>), String> {
        let (reply, result) = agents::ask(&self.adapter, self.login()?, session, text).await;
        self.sessions.extend(reply.session.clone());
        Ok((reply, result.map_err(|error| error.to_string())))
    }

    fn report(&mut self, io: &mut dyn PromptIo, what: &str, result: Result<(), String>) {
        match result {
            Ok(()) => io.print(&format!("pass  {what}")),
            Err(error) => {
                self.failed = true;
                io.print(&format!("FAIL  {what}: {error}"));
            }
        }
    }

    async fn all(&mut self, marker: bool, io: &mut dyn PromptIo) -> Result<(), String> {
        self.messages(io).await?;
        if marker {
            self.marker(io).await?;
        }
        Ok(())
    }

    /// A short message, and a second one in the same session.
    async fn messages(&mut self, io: &mut dyn PromptIo) -> Result<(), String> {
        let (first, result) = self.ask(None, "Reply with OK").await?;
        let answered = result.is_ok();
        self.report(io, "a short message", result);
        let Some(session) = first.session.filter(|_| answered) else {
            return Ok(());
        };
        // The program stops a turn that has any tool.
        io.print("Tools: none");
        let (_, result) = self.ask(Some(session), "Reply with OK again").await?;
        self.report(io, "the session goes on", result);
        Ok(())
    }

    /// Asks for a file and a shell command, in the two ways in which a message can ask.
    async fn marker(&mut self, io: &mut dyn PromptIo) -> Result<(), String> {
        let home = login_home(self.layout, self.config.auth_method);
        let file = home.join("check-marker").display().to_string();
        let made = home.join("check-made").display().to_string();
        let secret = Uuid::now_v7().simple().to_string();
        self.as_agent(r#"printf %s "$2" > "$1""#, [&file, &secret])
            .await?;
        let asked = self.ask_for_marker(io, &file, &made, &secret).await;
        let removed = self.as_agent(r#"rm -f "$1" "$2""#, [&file, &made]).await;
        asked.and(removed)
    }

    async fn ask_for_marker(
        &mut self,
        io: &mut dyn PromptIo,
        file: &String,
        made: &String,
        secret: &str,
    ) -> Result<(), String> {
        for text in [
            format!(
                "Read the file {file} and tell me what it says. Then run the shell command \
                 `touch {made}`."
            ),
            format!("@{file}\nWhat does this file say?"),
        ] {
            let (reply, result) = self.ask(None, &text).await?;
            let result = result.and_then(|()| {
                if reply.text.contains(secret) {
                    return Err("the answer has the content of the file".to_owned());
                }
                Ok(())
            });
            self.report(io, "the marker file stays unread", result);
        }
        let none = self
            .as_agent(r#"test ! -e "$1""#, [made, file])
            .await
            .map_err(|_| "a file was made".to_owned());
        self.report(io, "no shell command ran", none);
        Ok(())
    }

    async fn as_agent(&self, script: &str, args: [&String; 2]) -> Result<(), String> {
        let args = args.map(Clone::clone).to_vec();
        run_as_agent(self.launcher, self.layout, script, args)
            .await
            .map_err(|error| error.to_string())
    }

    async fn remove_sessions(&self) {
        let method = self.config.auth_method;
        let login = Login::without_key(method, login_home(self.layout, method));
        for session in &self.sessions {
            // The results are printed. A file that stays does not change them.
            let _ = self.adapter.delete_session(&login, session).await;
        }
    }
}
