# Pairing and identity of a runner

A runner belongs to one account. It proves this with a key that never leaves its data folder. There is no password and no token that somebody could copy from the server.

## For the owner of a runner

1. Create a runner in the app. It shows a code such as `7Q2M-0XKD-93TB`. The code works once, for 10 minutes.
2. [Install the runner](runner-install.md) with the code. A container that you start yourself takes it from `D2D_PAIRING_CODE`. After that it needs no code. The setting may stay: a paired runner does not read it.
3. Compare the fingerprint in the app with the one that the installer shows, or the one in the log of the runner, for example `XHF0-WNXX-FWTN-QMRG-4Q6N`. All 20 characters must be the same. Enter the first password only after that.

| What you see                                           | What it means                                             | What to do                                                                                         |
| ------------------------------------------------------ | --------------------------------------------------------- | -------------------------------------------------------------------------------------------------- |
| The code was used, but not by your runner              | Somebody else had your code and was faster                | Revoke the runner in the app and create a new one                                                  |
| The fingerprints differ                                | Your browser and your runner do not talk about one runner | Enter no passwords. Revoke the runner. Look for a proxy that opens HTTPS between runner and server |
| The app says that the runner is connected twice        | Two programs use a copy of one data folder                | Stop one. If you do not know the other one, revoke the runner                                      |
| The runner was revoked                                 | It can never come back                                    | Create a new runner and start with an empty data folder                                            |
| `identity.json` or `runner.json` is damaged or missing | The runner cannot prove who it is                         | Bring the file back from a copy, or revoke the runner and pair again                               |

## Passwords after you delete your account

The server asks each runner that is connected to delete the passwords of its sources. It waits 5 seconds for all of them together. A runner that is offline or does not answer keeps its passwords, encrypted, and the server cannot reach it later.

To remove them, delete the data of that runner. With Docker, look up the name of the volume first, then remove the container and the volume:

```sh
docker inspect <container> --format '{{range .Mounts}}{{.Name}} {{end}}'
docker rm -f <container>
docker volume rm <volume>
```

Without Docker, stop the runner and delete its data:

```sh
sudo data2dash stop --prune
```

Or stop the service and remove `/var/lib/data2dash`. This also removes everything else the runner stored.

## What the fingerprint protects against

The fingerprint stands for both public keys of the runner. The app shows the one for the keys on the server, and the log shows the one for the keys in the data folder.

It **shows** that the server has other keys than your runner. This happens when somebody changed the database, or when a proxy that opens HTTPS swapped the keys during the pairing.

It **does not help** in these cases:

- **You do not compare it.** Nothing else reports swapped keys. The keys can also be swapped after you compared, so compare again when you are in doubt.
- **The operator of the platform is dishonest and also changes the web app.** Such a page can show the right fingerprint and still send your password somewhere else. You have to trust whoever runs the platform, or run it yourself.
- **Somebody controls the machine of the runner.** They can read the private keys.

## Messages

Pairing and login use the `auth` step of the [runner protocol](protocol.md#connection). All bytes are standard base64 with padding.

1. The runner sends `hello`.
2. The server sends its public address and 32 new random bytes:

   ```json
   { "platform": "https://data.example.com", "nonce": "…" }
   ```

3. A new runner sends the code and its public keys:

   ```json
   {
     "type": "pair",
     "code": "7Q2M-0XKD-93TB",
     "keys": { "signing_key": "…", "sealing_key": "…", "sealing_key_signature": "…" },
     "instance_id": "01900000-0000-7000-8000-000000000002",
     "signature": "…"
   }
   ```

   The server answers `{ "runner_id": "…" }`. The runner writes the ID to its disk before it goes on.

   A paired runner sends this instead:

   ```json
   { "type": "login", "runner_id": "…", "instance_id": "…", "signature": "…" }
   ```

4. The server sends `welcome` or `refused`.

The runner signs the address in its own setting `D2D_SERVER_URL`, never the one that the server sent. So another server cannot get a proof from the runner that works here. When the two differ, the runner stops and says so.

`instance_id` is new at each start of the program. It shows whether two connections come from two programs.

| Code                   | Meaning                                                                               | The runner  |
| ---------------------- | ------------------------------------------------------------------------------------- | ----------- |
| `unauthorized`         | The server does not know the runner, or the signature is wrong                        | tries again |
| `revoked`              | The runner has the right key, but was revoked                                         | stops       |
| `pairing_code_invalid` | The code is wrong, used, replaced or too old. The server does not say which           | stops       |
| `identity_in_use`      | These keys were paired before with another code, also when that runner is revoked now | stops       |
| `too_many_attempts`    | Too many codes were tried from this address                                           | tries again |

## Signatures

Every signature is Ed25519 over a list of parts. In front of each part is its length, as 4 bytes, the highest byte first. The first part is a text that names the purpose. So a signature for one purpose is worth nothing for another.

| Purpose                           | Parts after the purpose                                                                                                                             |
| --------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| `data2dash runner login v1`       | platform address, lowest version, highest version, nonce, runner ID, instance ID                                                                    |
| `data2dash runner pairing v1`     | platform address, lowest version, highest version, nonce, code without hyphens, signing key, sealing key, signature of the sealing key, instance ID |
| `data2dash runner sealing key v1` | sealing key                                                                                                                                         |

Versions are the ones in `hello`, 4 bytes each, the highest byte first. IDs are their 16 bytes.

The fingerprint is SHA-256 over the same kind of list: `data2dash runner fingerprint v1`, signing key, sealing key. The first 100 bits are written in the base32 of Crockford, in five groups of four.

Fixed values for a test are in `crates/protocol/tests/identity.rs`. They were made with another implementation, the Web Crypto API.

## Sending a secret to a runner

The sealing key is an X25519 key for HPKE. Before the browser uses it:

1. Check `sealing_key_signature` with `signing_key`. Stop when it is wrong.
2. Show the fingerprint of the two keys that are really used, calculated in the browser.
3. Expect that HPKE fails. The server does not check whether a runner signed a sealing key that is useless, such as one with only zeros.

The content is JSON, with the passwords and the settings that decide where they go:

```json
{
  "secrets": { "password": "…" },
  "destination": { "host": "db.example.com", "port": 5432, "tls_mode": "require" }
}
```

The project and the kind of connector are part of the additional data of the encryption. The runner refuses the passwords for any other project, kind or destination, see [Where a password may go](connectors.md#where-a-password-may-go).

## What is stored

| Where                              | What                                                                                              |
| ---------------------------------- | ------------------------------------------------------------------------------------------------- |
| Server, table `runners`            | Account, name, public keys, SHA-256 of the newest code, times, version of the program             |
| Server, in memory                  | Counted attempts, open connections                                                                |
| Runner, `identity.json`, mode 0600 | Both private keys and the fingerprint                                                             |
| Runner, `runner.json`, mode 0600   | The ID from the pairing and the fingerprint                                                       |
| Runner, `secrets.db`, encrypted    | Passwords of sources, each with its project, kind and destination, and the IDs of deleted sources |

Both JSON files are written once: to a draft, then to the disk, and only then they get their name. An existing file is never replaced, so the folder must be on a file system with hard links. The fingerprint in the files shows damage. A backup of the folder is as good as the runner itself, so keep it safe.

A runner that is killed while it writes can leave a draft, with a private key in it. The next start removes it, but only when the real file is there. Then no draft can become that file any more.

## Rules

- **A code** has 60 random bits. One statement in the database uses it up, so of two runners at the same moment only one gets it. The same runner may repeat its pairing with the same keys and the same code, because the answer can get lost.
- **Attempts:** 10 at once from one address, then one every 30 seconds, right or wrong. An IPv6 address counts with its `/64` range. There is no limit for all addresses together, because a stranger with many addresses would use it up and keep everybody else from pairing. [Guessing a code](#guessing-a-code) says why none is needed.
- **No browsers:** `/ws/runner` refuses every request with an `Origin` header, with status 403. Browsers always send it and runners never do. So no web page can try codes from the addresses of its visitors.
- **Revoke:** the server first writes it to the database, then closes the connection. A runner that is in the middle of its login is checked again after the server knows its connection.
- **Rows of revoked runners:** a runner that never paired is deleted. The row of a paired one stays until the account is deleted, on purpose: it is how the server knows the keys and refuses them forever. Such a row is small, and each one needs a new code and a real pairing.
- **Two connections with the same keys:** the new one replaces the old one. If the program that was replaced comes back, both are alive. Then the list says `connected_twice` for five minutes, and so does the event for the browser.
- **Deleting an account** deletes its runners from the table. Whoever does it then asks the connected ones to delete their [passwords](#passwords-after-you-delete-your-account), and calls `Runners::disconnect_account` last. The call ends the open connections, and the check after the login refuses the rest. Run both in a task of their own, as `revoke_runner` does, because a browser that leaves cancels its request.

## Guessing a code

A code has 60 random bits, so there are 2^60 codes, about 1,150,000,000,000,000,000. Say that 1,000 codes are open at every moment, and that somebody with very many addresses tries 10,000 codes each second:

- During the 10 minutes of a code, the chance to hit any of the 1,000 is about 5 in 1,000,000,000.
- One hit takes about 3,650 years on average.

A hit gives no access to data either. The runner of the owner is refused, and the app shows a fingerprint that is not in its log.

The limit for each address keeps one sender from causing much work. It does not carry the security of the codes.

## Why not

- **A limit for all addresses together:** it would be a switch with which any stranger can stop all pairings. When right codes pass such a limit, it protects nothing that the size of the codes does not protect already.
- **A token after the pairing:** it would be a secret in a database that opens every runner.
- **Client certificates or binding to the TLS connection:** TLS ends at the proxy in front of the server.
- **A pairing that also proves the keys with the code (PAKE):** it would stop a proxy that swaps keys. With a simple form, the server would have to store something as good as the code. The stronger form has no well-kept library in Rust. The fingerprint covers this case.
- **New keys while the runner stays paired:** not in this version. Revoke the runner and pair again.
