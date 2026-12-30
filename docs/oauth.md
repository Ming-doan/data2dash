# Login with Google and GitHub

Each provider is optional. Without its client ID the server offers no button for it, and everything else works.

## Set up the apps

The server builds the callback address from `D2D_PUBLIC_URL`: the scheme, host and port, then `/api/auth/<provider>/callback`. Register exactly that address. The provider refuses any other.

| Provider | Live                                                        | Local development                                |
| -------- | ----------------------------------------------------------- | ------------------------------------------------ |
| Google   | `https://data2dash.mingdoan.id.vn/api/auth/google/callback` | `http://localhost:8080/api/auth/google/callback` |
| GitHub   | `https://data2dash.mingdoan.id.vn/api/auth/github/callback` | `http://localhost:8080/api/auth/github/callback` |

On your own server, use your own address, such as `https://data.example.com/api/auth/google/callback`.

### Google

1. Open the [Google Cloud console](https://console.cloud.google.com/) and pick or create a project.
2. Under **Google Auth Platform**, fill in **Branding**. Under **Audience**, choose **External**. While the app is in testing, only the listed test users can log in. Publish it to let everybody in.
3. Under **Data access**, add the scopes `openid`, `.../auth/userinfo.email` and `.../auth/userinfo.profile`.
4. Under **Clients**, create a client of the type **Web application**.
5. Under **Authorized redirect URIs**, add the live and the local address. One client can have both.
6. Put the client ID in `D2D_GOOGLE_CLIENT_ID` and the client secret in `D2D_GOOGLE_CLIENT_SECRET`.

### GitHub

One OAuth app can hold the live and the local address.

1. Open **Settings > Developer settings > [OAuth Apps](https://github.com/settings/developers) > New OAuth App**.
2. **Homepage URL**: the public address of your server.
3. **Authorization callback URL**: the live address from the table. Click **Add callback URL** for the local one.
4. Leave **wildcard matching** off for each address, and leave **Enable Device Flow** off. An app that was made before wildcard matching became a setting has it on: turn it off.
5. Create the app, then **Generate a new client secret**.
6. Put the client ID in `D2D_GITHUB_CLIENT_ID` and the secret in `D2D_GITHUB_CLIENT_SECRET`.

Restart the server. `GET /api/v1/auth/providers` lists the providers that are on.

## Accounts and logins

- A provider login belongs to an account through the ID of the person at the provider. A new address at the provider changes nothing.
- A new account needs an address that the provider marks as verified. For GitHub this is the primary address, not the public one of the profile.
- `D2D_SIGNUP` and its list apply to new accounts. An account that exists keeps working.
- A new account from a provider has no password. Its owner can set one with "forgot password".
- **An account with the same address is never linked by itself.** The person logs in to it, then adds the provider in their settings. To log in they use the password, or a provider that is linked already. Without either, "forgot password" sets a password.
- An address that somebody registered and nobody confirmed is not an account yet. A provider login with that address confirms it, without a password, and the old link stops working.
- One account has at most one login of each provider, and one provider login opens one account.

## Changes of login methods

Adding and removing a provider, and deleting the account, need more than an open session:

- With a password: the person types it.
- Without one: the person logged in during the last 10 minutes.

The last login method cannot be removed. A password counts, and so does each linked provider that is set up. Removing a provider ends all other sessions.

## What the web app gets

To log in, the app posts to `/api/v1/auth/oauth/<provider>/start`, then opens the `url` of the answer. To link, it posts to `/api/v1/auth/identities/<provider>/link`. Both take an optional `next`: a path of the app, default `/`.

The provider sends the browser to the callback, and the server redirects into the app. A success opens `next`. A failed login opens `/login?error=<code>`. A failed link opens `next?error=<code>`. The text for a code is `errors.<code>`.

| Code                     | Meaning                                                                    |
| ------------------------ | -------------------------------------------------------------------------- |
| `oauth_state_invalid`    | The login took more than 10 minutes, was used already or began elsewhere   |
| `oauth_cancelled`        | The person said no at the provider                                         |
| `oauth_failed`           | The provider refused or did not answer. The server log says more           |
| `oauth_email_unverified` | The provider has no verified address                                       |
| `invalid_email`          | The address has letters before the `@` that accounts do not take           |
| `oauth_account_exists`   | The address has an account: log in to it, then add the provider            |
| `signup_closed`          | No new account for this address                                            |
| `oauth_identity_taken`   | The provider login belongs to another account                              |
| `oauth_provider_linked`  | The account has another login of this provider                             |
| `not_logged_in`          | The session that asked for the link has ended or is not the one in use now |
| `internal_error`         | The server failed                                                          |

## Security

- The authorization code flow with PKCE, for both providers.
- `state` is the hash of a random value in a cookie of the browser. It works once, for 10 minutes, and is checked before anything else.
- An answer of a provider may have 64 KiB at most and has 10 seconds, its body included. A redirect is no answer.
- The tokens of a provider are used to read the ID and the address, then dropped. They are neither stored nor logged.
- Google: the server reads the ID and the address from the `userinfo` endpoint with the token that it got itself. It does not use the ID token.
- The provider addresses are fixed in the program. No setting changes them.

## Google Sheets source

Data2Dash uses the same Google Cloud app (or a dedicated one) with the non-sensitive `drive.file` scope and Google Picker, so the runner can read only the spreadsheets the user chooses.

### Set up the Google app

1. In your Google Cloud project, enable **Google Sheets API**, **Google Drive API**, and **Google Picker API**.
2. Under **Google Auth Platform > Data access**, add the scope `https://www.googleapis.com/auth/drive.file`.
3. Under **Clients**, edit your **Web application** OAuth client and add the source callback address under **Authorized redirect URIs** (beside the login callback if you also use Login with Google):

| Environment       | Source callback URI                                                  |
| ----------------- | -------------------------------------------------------------------- |
| Live              | `https://data2dash.mingdoan.id.vn/api/sources/oauth/google/callback` |
| Local development | `http://localhost:8080/api/sources/oauth/google/callback`            |
| On-prem           | `https://data.example.com/api/sources/oauth/google/callback`         |

4. Under **APIs & Services > Credentials**, create an **API key**, restrict it to **Google Picker API**, and restrict website HTTP referrers to your public URL (`https://data.example.com/*`) and `https://docs.google.com/*`.
5. Set all three environment variables on the server and restart it:
   - `D2D_GOOGLE_CLIENT_ID`
   - `D2D_GOOGLE_CLIENT_SECRET`
   - `D2D_GOOGLE_PICKER_KEY`

Without all three settings, the Google Sheets card is hidden and the rest of the app works normally.

### Token handling

- After Google redirects to `/api/sources/oauth/google/callback`, the server exchanges the authorization code, HPKE-seals the access and renewal tokens for the project's runner, and immediately drops the plaintext tokens without writing them to the database or logs.
- When an access token expires, the runner sends the renewal token to the server over `/ws/runner`, the server adds `D2D_GOOGLE_CLIENT_SECRET`, returns the new token to the runner, and stores neither.
