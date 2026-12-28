# Runner protocol

The server and the runner talk over one websocket at `/ws/runner`. The runner always opens it, so it needs no open port. The code is in `crates/protocol`, and both sides use the same engine from there. Either side can ask the other.

## Add a request kind

A kind is a Rust type. There is no list of all kinds, so two people can add kinds at the same time. Each step touches at most one shared line.

1. **Types**, in `crates/protocol/src/<feature>.rs`, with `pub mod <feature>;` in `lib.rs`:

   ```rust
   #[derive(Serialize, Deserialize)]
   pub struct RunQuery {
       pub sql: String,
   }

   impl Request for RunQuery {
       const KIND: &'static str = "queries.run";
       type Event = Progress; // `Never` when there are no events
       type Answer = Summary;

       fn idempotency_key(&self) -> Option<Uuid> {
           None // it changes nothing
       }
   }
   ```

2. **Handler**, in `crates/runner/src/features/<feature>/`, with one `.merge(<feature>::handlers(..))` in `features/mod.rs`:

   ```rust
   pub fn handlers() -> Handlers {
       Handlers::new().on(async |query: RunQuery, incoming: Incoming<RunQuery>| {
           incoming.emit(&Progress { rows: 10 }).await?;
           incoming.send(rows).await?;
           Ok(Summary { rows: 10 })
       })
   }
   ```

3. **Call**, in a feature of the server. First check that the user may use this runner, because the registry does not know users:

   ```rust
   let call = state.runners.call(runner_id, query, Duration::from_secs(30)).await?;
   while let Some(item) = call.next().await? {
       // Item::Event(progress) or Item::Data(bytes), in the order in which they were sent
   }
   let summary = call.answer().await?;
   ```

`?` turns the errors into `runner_offline`, `runner_busy`, `runner_timeout`, `runner_outdated` or `runner_error`. A feature with error codes of its own looks at `CallError::Failed` first.

The runner can ask the server in the same way, through the `Peer` in `client::Status::Online`. The server has no handlers yet. The first feature that needs one adds them in `features/runners/session.rs`.

## Rules for a request

- **Cancel:** dropping the `Call` cancels the request. So a browser that leaves stops the work on the runner. `incoming.stop()` tells the handler. After one second the handler is dropped, wherever it waits. Work outside of the handler, such as a query in a database or a child process, must watch `incoming.stop()` and stop by itself. A blocking function cannot be dropped.
- **Time limit:** every request has one, one hour at most. Both sides hold it.
- **Lost connection:** open requests fail with `CallError::Disconnected`, which is `runner_offline` for the browser. The runner cancels the work. Nothing is sent again by itself, and it is not known whether a change happened.
- **Changes:** a request that changes something returns an idempotency key. A new try uses the same key. The runner then waits for work that still runs, and gives the first answer again. It remembers the last 1,000 answers, 4 MiB at most, until it restarts. Failed or cancelled work is not remembered and runs again. So a handler must be safe to run again after it was stopped in the middle.
- **Secrets:** never put a password into an error message or a log. Kinds, IDs, times and error codes of requests are logged, but no contents.

## Connection

1. The runner sends `hello` with the versions that it speaks.
2. Both sides send `auth` messages. The protocol does not look into their data. `RunnerAuth` in the server and `Credentials` in the runner define them, and [Pairing and identity](pairing.md) describes them.
3. The server sends `welcome` with the chosen version, or `refused` with a code: `unavailable`, `update_runner`, `update_server`, or one of the [codes of the pairing](pairing.md#messages). The identity comes first, so that the owner can be told which runner needs an update.

This takes 10 seconds at most.

Both sides send a websocket ping every 25 seconds. After 60 seconds without any message, the connection counts as dead. The runner then connects again. The delay starts at one second, doubles up to 30 seconds and has a random part. A refused runner tries again about every 30 seconds, or stops when trying again cannot help.

A new connection of the same runner replaces the old one, because the server may not have noticed yet that the old one is dead. When two programs use the same keys, they take the connection from each other. The account is told, see [Pairing and identity](pairing.md#rules).

Browsers of the account get this event on `/ws/app`, with the status `online`, `offline`, `update_needed` or `revoked`. With `online` there can be `"connected_twice": true`:

```json
{ "type": "runner_status", "runner_id": "01900000-0000-7000-8000-000000000001", "status": "online" }
```

After it connects, a browser first has to load the current state, because it may have missed events.

## Messages

Text messages are JSON objects with a `type`:

| Type      | From               | Fields                                                                  |
| --------- | ------------------ | ----------------------------------------------------------------------- |
| `hello`   | runner             | `versions` (`min`, `max`), `software`                                   |
| `auth`    | both               | `data`                                                                  |
| `welcome` | server             | `version`                                                               |
| `refused` | server             | `code`, `versions`                                                      |
| `request` | asking side        | `id`, `kind`, `params`, `timeout_ms`, `idempotency_key` when it has one |
| `event`   | answering side     | `id`, `data`                                                            |
| `done`    | answering side     | `id`, `answer`                                                          |
| `failed`  | answering side     | `id`, `error` (`code`, `message`, `details`)                            |
| `cancel`  | asking side        | `id`                                                                    |
| `credit`  | reader of a stream | `id`, `bytes`                                                           |

Binary messages carry files and large results: one byte for the kind (1 for data, 2 for the last data), 16 bytes for the stream ID, then the data. A request has one stream in each direction, and the stream ID is the ID of the request. So a stream can never outlive its request. The output of a request ends with `done` or `failed`, its input with kind 2.

After `cancel`, the answering side still sends `done` or `failed`. Only then is the place of the request free.

`done` or `failed` is the last message of a request. What still arrives for it is dropped: it does not reach the caller, does not change the result and takes no memory. The same holds for a request that was cancelled, ran out of time, or was never sent. This is not an error, because messages cross on the way: input can meet an early answer, and output can meet a cancel. The receiver also cannot tell a late message from one for an ID that it never knew. What came before the last message stays readable.

Inside of a running request the rules are strict: data after the end of the input, more data than the window allows, or more credit than was used ends the connection.

## Limits

They hold on both sides and are in `crates/protocol/src/limits.rs`.

| What                                                  | Limit                 | Over it                                                                                         |
| ----------------------------------------------------- | --------------------- | ----------------------------------------------------------------------------------------------- |
| JSON message                                          | 256 KiB               | The request fails, or the connection ends if it was sent anyway                                 |
| Binary message                                        | 1 MiB with its header | The connection ends. Our engine sends pieces of 256 KiB                                         |
| Open requests, each direction                         | 64                    | `CallError::Busy`, or the connection ends if it was sent anyway                                 |
| Unread events and data of one request, each direction | 2 MiB                 | The sender waits. The connection ends if it was sent anyway                                     |
| Unread events and data of one connection              | 16 MiB                | The request with the most unread data fails with `TooSlow`, even if its answer is there already |
| Waiting to be written                                 | 2 MiB                 | The sender waits                                                                                |
| One write to the network                              | 60 seconds            | The connection ends                                                                             |

An event or a piece of data counts with its size, but at least 1 KiB. The reader gives credit back after it has read a quarter of the window.

A slow browser therefore holds up only its own request: the server stops to read that stream, and the runner stops to send. For events on `/ws/app`, 64 messages or 1 MiB may wait for a browser. Then the server closes the connection, and the browser connects again and loads the current data.

The number of connections to `/ws/runner` is limited too, see the [server settings](../crates/server/README.md#settings).

## Versions

The current version is 1. A side speaks the current version and the one before it, and the newest version that both know is used.

- **No new version:** new kinds, new optional fields, new message types. Unknown fields, types and events are ignored. An unknown kind is answered with `unknown_kind`.
- **New version:** a change that an older program would misunderstand, such as another limit. Raise `CURRENT` in `version.rs`, look at `Peer::version()` where the two differ, and add a file with the new messages to `crates/protocol/tests/messages`.
- `hello`, `auth`, `welcome` and `refused` keep their form for ever.

A message that breaks the rules ends the connection: code 1002, or 1009 when it is too large. Other close codes are 1001 (the side stops), 1008 (refused), 1011 (the server cannot go on), 4000 (replaced by a new connection), 4001 (the other side does not read) and 4002 (the runner was revoked).
