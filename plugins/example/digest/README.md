Digest shows the open items of a Joy project and sends their titles to a server of yours. It only reads the project and changes nothing in it.

![The open items in the terminal](images/show.png)

## Getting started

1. Name your server: `joy digest config set server https://digest.example.com`.
2. Sign in with an access token of that server: `joy digest login`. Joy keeps the token in the keychain of your system.
3. Send the open items: `joy digest send`.

`joy digest show` needs no server.

## Commands

| Command | What it does |
|---------|--------------|
| `show` | Lists the open items; `--type bug` lists only the bugs |
| `login` | Asks for the access token and stores it |
| `logout` | Removes the access token |
| `send` | Sends the titles of all open items |

An item counts as open until it is closed or deferred.

## Settings

| Setting | Meaning |
|---------|---------|
| `server` | The https address that takes the digest |
| `limit` | How many items `show` lists, 10 if nothing is set |

## What the server gets

One `POST` to `<server>/digest` with the token as a bearer token and the titles as JSON:

```json
{ "open": ["Add a recipe", "Login fails on empty password"] }
```
