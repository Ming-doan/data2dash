# Network of a runner

A runner opens all connections by itself. It needs no open port and works in a network that blocks every incoming connection.

## Outgoing addresses

All use HTTPS on port 443. Your data sources come on top, with their own addresses and ports.

| Address                                                                                       | Needed for                                         | When                               |
| --------------------------------------------------------------------------------------------- | -------------------------------------------------- | ---------------------------------- |
| Your platform server, for example `data.example.com`                                          | The websocket `/ws/runner`                         | Always                             |
| `ghcr.io`, `pkg-containers.githubusercontent.com`                                             | The runner image. Docker on the host loads it      | Setup and updates (Docker)         |
| `github.com`, `release-assets.githubusercontent.com`                                          | Native `.deb` / `.rpm` runner packages             | Setup and updates (Linux systemd)  |
| `claude.ai`, `downloads.claude.ai`                                                            | Download of Claude Code                       | Setup, with Claude Code            |
| `api.anthropic.com`                                                                           | Claude                                        | Always, with Claude Code           |
| `claude.ai`, `platform.claude.com`                                                            | Sign-in with a plan or a Console account      | With Claude Code, not for API keys |
| `releases.openai.com`, `github.com`, `api.github.com`, `release-assets.githubusercontent.com` | Download of Codex                             | Setup, with Codex                  |
| `api.openai.com`                                                                              | OpenAI models with an API key                 | Always, with Codex and a key       |
| `chatgpt.com`, `auth.openai.com`                                                              | OpenAI models and sign-in with a ChatGPT plan | Always, with Codex and a plan      |
| The address of your provider                                                                  | Models of Azure OpenAI or another provider    | Always, with that provider         |
| Approved website hosts of your scripts                                                        | Script `ctx.fetch`                            | When a script runs, direct HTTPS   |

The browser in which you sign in needs more addresses than the runner. The vendors can change their addresses. [Anthropic keeps a list](https://code.claude.com/docs/en/network-config#network-access-requirements). For Codex the addresses come from its [source code](https://github.com/openai/codex), as checked in December 2026.

## Proxy

Set these variables when you [install the runner](runner-install.md), which stores them. Small letters work too.

| Variable        | Meaning                                                                                              |
| --------------- | ---------------------------------------------------------------------------------------------------- |
| `HTTPS_PROXY`   | The outgoing proxy, for example `http://user:password@proxy.example.com:3128`. `https://` works too  |
| `NO_PROXY`      | Comma-separated host names that are reached directly. A name also covers the names below it          |
| `SSL_CERT_FILE` | A PEM file with the certificate authorities to trust. Needed when the proxy opens and re-signs HTTPS |

Special characters in the user name or the password are written in percent form, for example `%40` for `@`.

The proxy must allow connections that stay open. The runner sends a sign of life every 25 seconds.

Script `ctx.fetch` calls ignore `HTTPS_PROXY` and connect directly over HTTPS on port 443, because the runner must inspect the resolved IP address of every hop and block private or internal addresses.

## Databases on the same machine

When a runner works directly on Linux with `systemd`, databases on the same machine are reached at `127.0.0.1` directly.

When a runner runs in Docker and a database runs directly on the host machine outside the runner container, connect to `host.docker.internal` instead of `127.0.0.1`.

- **macOS and Windows (Docker Desktop)**: `host.docker.internal` works out of the box.
- **Linux (Docker Engine)**: the installer sets this up. For a container that you start yourself, add `--add-host=host.docker.internal:host-gateway`.
- **Database listen address and firewall**: the database must listen on the Docker bridge interface (for example `listen_addresses` in PostgreSQL, not `localhost` only) and any host firewall must allow connections from the container bridge subnet to the database port.
