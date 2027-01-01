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

```rust,ignore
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
            readme: "Counts the items of a project.".into(),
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

The file and its directory carry the plugin's id.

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

Besides `Plugin` a plugin implements what it can: `remote::Remote`,
`repositories::Repositories`, `wake::Wake`, each with its own `export_*!`.

## Good to know

- Nothing stays in memory between two calls. Keep it in `storage`.
- Every call has a time limit. Do long work in parts, save after each, and go on
  in the next call.
- `describe`, `commands` and `settings` are called without any rights.
- A credential goes only to the address it belongs to.
- What you print to stderr is in Joy's debug log.

The interfaces themselves are the WIT files in `wit/`; any language that builds
components can use them.
