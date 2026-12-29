# What Claude Code prints

`recorded/` is real output of Claude Code 2.1.355, recorded on 2026-12-29 against the local
server in `api.rs`: no account and no model. Paths and addresses are replaced, and
`status_plan` uses a made-up login. `docs/agents.md` says how to record the files again.

`from_docs/` is written by hand, for cases that cannot be produced without an account. Each
page is on `code.claude.com/docs/en/` and was read on 2026-12-29.

| File             | From                                                                          |
| ---------------- | ----------------------------------------------------------------------------- |
| `usage_limit`    | `agent-sdk/typescript`: `SDKRateLimitEvent`, `SDKAssistantMessageError`       |
| `superseded`     | `agent-sdk/typescript`: `supersedes` of `SDKAssistantMessage`                 |
| `extra_tool`     | `agent-sdk/typescript`: the init message                                      |
| `hook_first`     | `agent-sdk/typescript`: `SDKHookStartedMessage`, `SDKHookResponseMessage`     |
| `console_status` | `cli-reference`: `claude auth status`; `agent-sdk/typescript`: `ApiKeySource` |

No page shows what `auth status` prints for a Console login, so `console_status` is a guess
until somebody with a Console account has checked it.
