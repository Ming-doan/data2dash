# Runner

The program on the user's machine. It connects to the platform server and works on its requests. See the [protocol](../../docs/protocol.md), [pairing and identity](../../docs/pairing.md) and the [network guide](../../docs/network.md).

## Settings

| Variable                                   | Required | Meaning                                                                                          |
| ------------------------------------------ | -------- | ------------------------------------------------------------------------------------------------ |
| `D2D_SERVER_URL`                           | yes      | The public address of the platform server. `http://` works only for a server on the same machine |
| `D2D_DATA_DIR`                             | yes      | The folder for the keys of this runner. It must outlive the container                            |
| `D2D_PAIRING_CODE`                         | once     | The code from the app. Only the first start needs it                                             |
| `HTTPS_PROXY`, `NO_PROXY`, `SSL_CERT_FILE` | no       | See the [network guide](../../docs/network.md#proxy)                                             |
| `D2D_LOG`                                  | no       | Log levels, default `info`. Libraries never log below `info`, because they would write secrets   |

The runner stops with an error when trying again cannot help, for example after it was revoked or when its code was used already.

## Folders

- `client`: keeps the connection open.
- `connect`: the way to the server, with proxy and TLS.
- `credentials`: pairing and the proof of identity.
- `identity`: the keys and their files.
- `features`: one folder for each feature with its request handlers.
