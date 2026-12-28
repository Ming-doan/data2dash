# Runner

The program on the user's machine. It connects to the platform server and works on its requests. See the [protocol](../../docs/protocol.md) and the [network guide](../../docs/network.md).

## Settings

| Variable                                   | Required | Meaning                                                                                          |
| ------------------------------------------ | -------- | ------------------------------------------------------------------------------------------------ |
| `D2D_SERVER_URL`                           | yes      | The public address of the platform server. `http://` works only for a server on the same machine |
| `HTTPS_PROXY`, `NO_PROXY`, `SSL_CERT_FILE` | no       | See the [network guide](../../docs/network.md#proxy)                                             |
| `D2D_LOG`                                  | no       | Log levels, default `info`. Libraries never log below `info`, because they would write secrets   |

Until pairing (#15) is done, every server refuses the runner with `unauthorized`.

## Folders

- `client`: keeps the connection open.
- `connect`: the way to the server, with proxy and TLS.
- `credentials`: the proof of identity.
- `features`: one folder for each feature with its request handlers.
