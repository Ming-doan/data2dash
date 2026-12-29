# AI programs

The runner answers a chat message with the AI program of its owner. Claude Code is supported.
Codex can be installed and signed in, and cannot answer yet.

The code is in [`crates/runner/src/agents`](../crates/runner/src/agents), and the requests are
in [`crates/protocol/src/agents.rs`](../crates/protocol/src/agents.rs).

## Rules

- The program has the tools of the platform and no other tool. It reads no file and runs no
  shell command. The adapter compares the tool list at the start of each message and stops the
  program when it differs.
- Each sign-in method has its own home, so a plan, a Console account and an API key never mix.
  A chat stays with the sign-in that it started with. After a change, the next message gets
  `agent_session_lost`, and the one after it starts a new session.
- The session ID of the program stays on the runner, in `state/agents.db`. A chat of one
  project cannot be continued for another.
- At most 2 turns run at once and 8 wait. A turn ends after 10 minutes, at the 51st tool call,
  or when nobody waits for it. Its place is free when its processes are gone.
- The server asks the runner for the status each time and stores nothing. A sign-in that ends
  within 10 days is marked. Only a Claude plan has such a date, and it is counted as 3 days
  earlier than the program says, because the sign-in can end that early.

## The contract of an adapter

`AgentAdapter` in [`adapter.rs`](../crates/runner/src/agents/adapter.rs):

- `check` says which program and sign-in there is. It asks no model.
- `run` answers one message. It sends `Ready` first, and only after it has proven that the
  program has exactly the tools of the turn. When it is stopped, it returns only after the
  whole process group is gone. Dropping its future kills the group too.
- `delete_session` removes what the program wrote about a session. An unknown one is fine.

An error is an `AgentError`. Each has a code that the app can translate. An adapter never logs
the text of a chat or what the program prints.

To add one, implement the trait in a folder beside `claude/` and add it to the list of
`Agents::new` in `main.rs`. Give each of its sign-in methods a home in `agents/mod.rs`.

## Claude Code

Every message is one process. Each of these settings matters:

| Setting                             | Why                                                                                             |
| ----------------------------------- | ----------------------------------------------------------------------------------------------- |
| `--tools ""`, `--strict-mcp-config` | No tool of the program                                                                          |
| `client_composed` in the input      | Without it, `@/path` in a message sends that file to the AI service, and `/name` runs a command |
| `--setting-sources ""`              | No settings file changes anything                                                               |
| `cleanupPeriodDays` 3650            | Without it, a session is deleted after 30 days                                                  |
| `CLAUDE_CODE_MCP_ALLOWLIST_ENV`     | The API key does not reach the tool server                                                      |

The command line is in [`command.rs`](../crates/runner/src/agents/claude/command.rs) and the
variables are in [`mod.rs`](../crates/runner/src/agents/claude/mod.rs).

### Tests with the real program

```sh
cargo test -p data2dash-runner --locked --test claude_program -- --ignored
```

It downloads Claude Code of the minimum version into `target/test-programs` and runs it against
a local server that plays the Messages API. No account is used and no model is asked. `just
test-integration` runs it too.

### Record again

```sh
D2D_RECORD=1 cargo test -p data2dash-runner --locked --test claude_program -- --ignored --exact recordings_are_current
```

Read the diff of `crates/runner/tests/claude/recorded` before you commit it: no path or name of
your machine belongs there.

### Raise the minimum version

1. Change `MINIMUM_VERSION` in `agents/claude/mod.rs`, and the number in the cache step of
   `.github/workflows/ci.yml`.
2. Record again, and update the version and date in `crates/runner/tests/claude/README.md`.
3. Run all tests with the real program.

`data2dash update` installs the newest version of the program, so a runner that is too old gets
a new one this way.

## Check a sign-in with a real account

The tests use no account. This shows that a sign-in works, with a few short messages that are
billed to it:

```sh
docker exec -it data2dash-runner data2dash-runner agent-check --marker
```

It prints the kind of sign-in, its end date if it has one, `Tools: none`, and `pass` or `FAIL`
for a message, for a second one in the same session, for a file that must stay unread and for a
shell command that must not run. It removes its sessions at the end. The output holds no key,
email or token. `data2dash-runner` is the name of the container, unless you chose another one.

### Before a release that changes a sign-in

Needed: a Claude plan, a Console account and an API key.

1. `data2dash login`, Claude Code, **Claude plan**. Run the check. Expected: `Login: Claude plan`
   and an end date.
2. `data2dash login` with an **Anthropic API key**. Run the check. Expected: `Login: Anthropic
   API key` and no end date. In the Claude Console the usage of this key has grown. The usage of
   the plan has not.
3. `data2dash login` with an **Anthropic Console account**. Run the check. Expected: `Login:
   Anthropic Console account`. The Console shows the usage, and not under the key of step 2. If
   the sign-in offers both "Sign in with your Console account" and "Create an API key", try both.
4. Go back to **Claude plan** and run the check. The plan is used again, although the key and
   the Console sign-in are still on the runner.

If a check says that the program uses another sign-in, it shows the two values that the program
reported. They belong in `agents/claude/status.rs` and `agents/claude/stream.rs`.
