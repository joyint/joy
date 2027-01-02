# Joy plugin SDK

A Joy plugin is one WebAssembly file. It runs inside Joy, on every operating
system, and reaches only what the person allowed it.

## Start

```sh
rustup target add wasm32-wasip2
cargo new --lib hello
```

`Cargo.toml`:

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
joy-plugin-sdk = "1"
```

`src/lib.rs`:

```rust,no_run
use joy_plugin_sdk::nodes::{to_json, Node};
use joy_plugin_sdk::plugin::*;
use joy_plugin_sdk::{project, Error};

struct Hello;

impl Plugin for Hello {
    fn describe() -> Manifest {
        Manifest {
            id: "hello".into(),
            display: "Hello".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            summary: "Counts the items of a project.".into(),
            rights: Rights {
                items: ItemRights::READ,
                ..no_rights()
            },
        }
    }

    fn commands() -> Vec<Command> {
        vec![Command {
            name: "count".into(),
            summary: "Count the items".into(),
            args: vec![],
        }]
    }

    fn run(command: String, _args: Vec<(String, String)>) -> Result<String, Error> {
        match command.as_str() {
            "count" => Ok(to_json(&Node::value("Items", project::items()?.len()))),
            other => Err(Error::NotFound(format!("there is no command {other}"))),
        }
    }

    fn settings() -> Vec<Field> {
        vec![]
    }

    fn choices(_: String, _: Option<String>) -> Result<Vec<(String, String)>, Error> {
        Ok(vec![])
    }

    fn check(_: String, _: String) -> Result<(), Error> {
        Ok(())
    }
}

joy_plugin_sdk::export_plugin!(Hello);
```

Build it and put it where Joy looks:

```sh
cargo build --release --target wasm32-wasip2
mkdir -p ~/.local/share/joy/plugins/hello
cp target/wasm32-wasip2/release/hello.wasm ~/.local/share/joy/plugins/hello/
joy hello count
```

The file and its directory carry the plugin's id. On Windows the directory is
`%LOCALAPPDATA%\joy\plugins`. To use the plugin in one project only, put it at
`.joy/plugins/hello/hello.wasm` there.

[Developing plugins](https://joyint.com/joy/docs/plugin-development/) builds a
larger plugin step by step, with settings, a sign-in, a call to a server and a
test. Its source is
[plugins/example/digest](https://github.com/joyint/joy/tree/main/plugins/example/digest).

## Rights

`describe` names what the plugin needs. Joy shows it to the person before the
plugin runs for the first time, and holds the plugin to it.

| Right | Opens |
|-------|-------|
| `hosts: Host::Name` | a server, or with `*.example.com` every server below a name; https on port 443 only |
| `hosts: Host::Setting` | the address in the setting, or in the optional argument, of this key |
| `hosts: Host::Remotes` | the servers of the project's Git remotes the plugin handles |
| `items` | reading, creating and changing items |
| `commands` | programs, each written out with every argument, a placeholder in angle brackets: `tool token --host <server>` |
| `env` | environment variables, by name |
| `vouches_identity` | the plugin tells Joy who the person is |

`describe`, `commands` and `settings` are called without any rights. A plugin
that creates or changes items is a member of the project, added by a manager.

## What a plugin can use

| Module | For |
|--------|-----|
| `project` | items, comments, milestones, members; needs the item rights |
| `config` | the plugin's settings |
| `storage` | the plugin's own data, and locks |
| `secrets` | credentials, each for one address |
| `context` | for whom the call is made, and the project's remotes |
| `ui` | show, ask, open a browser |
| `exec` | the commands the rights name |
| `http` | requests to the servers the rights name |
| `nodes` | the output of a command |

Besides `Plugin` a plugin implements what it can: `remote::Remote` answers for
the servers of Git remotes, `repositories::Repositories` for the repositories on
them, `wake::Wake` is called regularly while a project is open. Each has its own
`export_*!`.

## Commands, settings and output

`commands` is a list of `Command` with `Argument`s, `settings` a list of `Field`.
Their `kind` is `text`, `number`, `bool`, `choice` or `address` (a web address the
plugin may reach).

A setting is one of two kinds, and the declaration alone decides where its value
lives:

- `global(key)`: the person's own value on this machine, the same in every
  project. It needs no project and is never written into a repository.
  `.per_server()` keeps one value for each server.
- `project(key)`: the value of one project, shared with everybody through Git.
  `.personal()` makes it the person's own value for that project, which is not
  shared.

```rust
fn settings() -> Vec<Field> {
    settings![
        global("server").address(),
        project("plan").choice().required(),
        project("interval").number().personal().default("5"),
    ]
}
```

A `default` holds everywhere, on a platform too. A built-in value, written
`global("client-id").per_server().built_in_for("https://github.com", "ID")` or
`global("region").built_in("eu")`, is the maker's own and holds only on a
person's computer where they set none; joy resolves it, so the plugin just asks
for the key, and on a platform an administrator has to set the value first.
A host that is not a person's own computer starts joy with `JOY_BUILT_IN_VALUES=off`, and then joy treats these values as missing, just as on a platform.

A plugin can tell how it stands for a project. Export `State` with
`export_state!` and answer `state::ready("Signed in.")`,
`state::needs_sign_in("Nobody is signed in.", "login")`, `state::pending(..)` or
`state::unknown(..)`; joy asks only when a list or page opens, gives it a few
seconds and shows "could not check" otherwise. An output node `Node::copy(text)`
holds up to 2000 characters to copy, which the CLI prints as they are.

A plugin lists its settings with their kind in a table in every `README`, and
`texts::table_differences` tells a test where the table differs from `settings`.

- A required argument has its place on the command line, an optional one is
  `--key <value>`, a `bool` is a switch, and a secret is asked for.
- A command answers with one tree of nodes: `value`, `table`, `list`, `text` and
  `group`. Joy prints it, `--json` gives it as it is, and the app draws it. A
  view is one of `plain`, `badge`, `sparkline`, `bar`, `line`, `pie`, `ranking`.
- An error carries one sentence for the person. Say in it what to do next.

## Texts

`texts.json` beside `Cargo.toml` holds the short texts of a plugin in English,
and `texts!()` reads them when the plugin is built:

```json
{
  "summary": "Counts the items of a project.",
  "settings": { "<key>": "Label" },
  "commands": {
    "count": { "summary": "Count the items", "args": { "<key>": "Label" } }
  },
  "choices": { "<key>": { "<value>": "Label" } }
}
```

`joy_plugin_sdk::texts!().command("count")` answers what the command does;
`summary`, `setting`, `arg` and `choice` answer the other texts. A translation
is a copy named `texts.<lang>.json`, such as `texts.de.json`, and lies beside the
published plugin like `README.<lang>.md`. `texts::differences` tells a test what
a file lacks.

## Limits

| Call | Time |
|------|------|
| `describe`, `commands`, `settings` | 5 seconds |
| `choices`, `check`, questions about a remote | 30 seconds |
| publishing a release, creating a repository, `wake` | 2 minutes |
| a command | 10 minutes |
| the command `login` | 16 minutes |
| a program from the rights | 20 seconds |

A call may use 256 MB of memory, and an answer of a server may have 64 MB.
Nothing stays in memory between two calls; keep it in `storage`. Do long work in
parts, save after each, and go on in the next call.

What you print to stderr is kept when a call stops: run Joy with
`JOY_LOG=debug`.

## Versions

Every interface has its own version, and this crate's version follows them. Joy
loads a plugin when it offers the same major version, in the plugin's minor
version or a later one.

## Signature

The last section of a plugin file is a custom section `joy:signature` with an
Ed25519 signature over every byte in front of it. Joy knows a few makers by
their keys. Every other plugin works the same, and Joy shows its vendor as
unknown.

The interfaces themselves are the WIT files in `wit/`; any language that builds
components can use them.
