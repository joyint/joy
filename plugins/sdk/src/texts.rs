// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The plugin's short texts from `texts.json` beside its `Cargo.toml`. The same
//! file is what a translator copies to `texts.<lang>.json`.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::plugin::Plugin;

/// The texts of `texts.json`, read when the plugin is built.
#[macro_export]
macro_rules! texts {
    () => {{
        static TEXTS: ::std::sync::LazyLock<$crate::texts::Texts> =
            ::std::sync::LazyLock::new(|| {
                $crate::texts::Texts::new(include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/texts.json"
                )))
            });
        &*TEXTS
    }};
}

/// Where a text is missing, its key stands in for it.
pub struct Texts(Value);

impl Texts {
    pub fn new(json: &str) -> Texts {
        Texts(serde_json::from_str(json).unwrap_or_default())
    }

    /// One line on what the plugin does.
    pub fn summary(&self) -> String {
        self.at(&["summary"], "summary")
    }

    /// The label of a setting.
    pub fn setting(&self, key: &str) -> String {
        self.at(&["settings", key], key)
    }

    /// What a command does.
    pub fn command(&self, name: &str) -> String {
        self.at(&["commands", name, "summary"], name)
    }

    /// The label of a command's argument.
    pub fn arg(&self, command: &str, key: &str) -> String {
        self.at(&["commands", command, "args", key], key)
    }

    /// The label of a value the plugin offers for a setting or an argument.
    pub fn choice(&self, key: &str, value: &str) -> String {
        self.at(&["choices", key, value], value)
    }

    fn at(&self, path: &[&str], key: &str) -> String {
        path.iter()
            .try_fold(&self.0, |place, key| place.get(key))
            .and_then(Value::as_str)
            .unwrap_or(key)
            .to_string()
    }
}

/// The kind of a setting in words, as the settings table of a README and
/// `joy <plugin> config` say it.
pub fn kind_in_words(field: &crate::plugin::Field, german: bool) -> String {
    use crate::plugin::FieldScope;
    let (scope, own, per_server) = match german {
        true => (
            match field.scope {
                FieldScope::Global => "global",
                FieldScope::Project => "Projekt",
            },
            "eigener Wert",
            "je Server",
        ),
        false => (
            match field.scope {
                FieldScope::Global => "global",
                FieldScope::Project => "project",
            },
            "own value",
            "per server",
        ),
    };
    let mut words = vec![scope];
    if field.personal {
        words.push(own);
    }
    if field.per_server {
        words.push(per_server);
    }
    words.join(", ")
}

/// Where a README does not end with the chapter for platform operators, whose
/// heading is `## For platform operators` or, in German, `## Für
/// Plattformbetreiber`. Empty when it is the last chapter.
pub fn operators_chapter_differences(readme: &str, german: bool) -> Vec<String> {
    let heading = match german {
        true => "## Für Plattformbetreiber",
        false => "## For platform operators",
    };
    let last = readme.lines().rfind(|line| line.starts_with("## "));
    match last {
        Some(line) if line.trim() == heading => Vec::new(),
        Some(line) => vec![format!("the last chapter is {line:?}, not {heading:?}")],
        None => vec![format!("there is no chapter {heading:?}")],
    }
}

/// Where the table under the settings heading of a README (rows of the form
/// `| `key` | meaning | kind |`) differs from the plugin's own settings. Empty when they agree. A plugin
/// without settings has no table.
pub fn table_differences<P: Plugin>(readme: &str, german: bool) -> Vec<String> {
    let mut wanted: std::collections::BTreeMap<String, String> = P::settings()
        .iter()
        .map(|field| (field.key.clone(), kind_in_words(field, german)))
        .collect();
    let heading = match german {
        true => "## Einstellungen",
        false => "## Settings",
    };
    let table = readme
        .lines()
        .skip_while(|line| line.trim() != heading)
        .skip(1)
        .take_while(|line| !line.starts_with('#'));
    let mut found = Vec::new();
    for line in table.filter(|line| line.starts_with("| `")) {
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        let (Some(key), Some(kind)) = (cells.first(), cells.last()) else {
            continue;
        };
        let key = key.trim_matches('`');
        match wanted.remove(key) {
            Some(say) if say == *kind => {}
            Some(say) => found.push(format!("{key} is {say}, the table says {kind}")),
            None => found.push(format!("{key} is in the table and no setting")),
        }
    }
    found.extend(
        wanted
            .keys()
            .map(|key| format!("{key} is not in the table")),
    );
    found
}

/// What a file of texts lacks and what it has too much, for a test of the
/// plugin. `choices` are the keys whose values the plugin itself fixes.
///
/// ```ignore
/// for texts in [include_str!("../texts.json"), include_str!("../texts.de.json")] {
///     assert_eq!(joy_plugin_sdk::texts::differences::<Hello>(texts, &[]), [""; 0]);
/// }
/// ```
pub fn differences<P: Plugin>(json: &str, choices: &[&str]) -> Vec<String> {
    let texts = match serde_json::from_str(json) {
        Ok(Value::Object(texts)) => Value::Object(texts),
        _ => return vec!["the file is no JSON object".to_string()],
    };
    let mut wanted = BTreeSet::from([vec!["summary".to_string()]]);
    let mut want = |path: &[&str]| {
        wanted.insert(path.iter().map(ToString::to_string).collect());
    };
    for field in P::settings() {
        want(&["settings", &field.key]);
    }
    for command in P::commands() {
        want(&["commands", &command.name, "summary"]);
        for arg in command.args {
            want(&["commands", &command.name, "args", &arg.key]);
        }
    }
    for key in choices {
        for (value, _) in P::choices(key.to_string(), None).unwrap_or_default() {
            want(&["choices", key, &value]);
        }
    }
    let mut there = BTreeSet::new();
    collect(&texts, &mut Vec::new(), &mut there);
    let missing = wanted.difference(&there).map(|path| ("missing", path));
    let unknown = there.difference(&wanted).map(|path| ("unknown", path));
    missing
        .chain(unknown)
        .map(|(what, path)| format!("{what}: {}", path.join(" / ")))
        .collect()
}

/// The paths of all texts that are not empty, and of everything that is none.
fn collect(place: &Value, path: &mut Vec<String>, there: &mut BTreeSet<Vec<String>>) {
    match place {
        Value::Object(entries) => {
            for (key, value) in entries {
                path.push(key.clone());
                collect(value, path, there);
                path.pop();
            }
        }
        Value::String(text) if text.trim().is_empty() => {}
        Value::String(_) => {
            there.insert(path.clone());
        }
        _ => {
            there.insert([path.as_slice(), &["no text".to_string()]].concat());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::{no_rights, Argument, Command, Field, FieldScope, Manifest};
    use crate::Error;

    const TEXTS: &str = r#"{
        "summary": "Says hello.",
        "settings": { "name": "Name" },
        "commands": { "greet": { "summary": "Greet somebody", "args": { "tone": "Tone" } } },
        "choices": { "tone": { "kind": "Kind" } }
    }"#;

    struct Hello;

    fn field(key: &str, label: String) -> Field {
        Field {
            key: key.into(),
            label,
            kind: "text".into(),
            scope: FieldScope::Global,
            personal: false,
            per_server: false,
            required: false,
            secret: false,
            default_value: None,
            built_in: Vec::new(),
        }
    }

    fn argument(key: &str, label: String) -> Argument {
        Argument {
            key: key.into(),
            label,
            kind: "text".into(),
            required: false,
            secret: false,
            default_value: None,
        }
    }

    impl Plugin for Hello {
        fn describe() -> Manifest {
            Manifest {
                id: "hello".into(),
                display: "Hello".into(),
                version: "1.0.0".into(),
                summary: Texts::new(TEXTS).summary(),
                rights: no_rights(),
            }
        }

        fn commands() -> Vec<Command> {
            vec![Command {
                name: "greet".into(),
                summary: Texts::new(TEXTS).command("greet"),
                args: vec![argument("tone", Texts::new(TEXTS).arg("greet", "tone"))],
            }]
        }

        fn settings() -> Vec<Field> {
            vec![field("name", Texts::new(TEXTS).setting("name"))]
        }

        fn choices(key: String, _: Option<String>) -> Result<Vec<(String, String)>, Error> {
            let label = Texts::new(TEXTS).choice(&key, "kind");
            Ok(vec![("kind".into(), label)])
        }

        fn check(_: String, _: String) -> Result<(), Error> {
            Ok(())
        }

        fn run(_: String, _: Vec<(String, String)>) -> Result<String, Error> {
            Ok(String::new())
        }
    }

    #[test]
    fn a_plugin_answers_the_texts_of_its_file() {
        assert_eq!(Hello::describe().summary, "Says hello.");
        assert_eq!(Hello::settings()[0].label, "Name");
        let greet = &Hello::commands()[0];
        assert_eq!(greet.summary, "Greet somebody");
        assert_eq!(greet.args[0].label, "Tone");
        let offered = Hello::choices("tone".into(), None).unwrap();
        assert_eq!(offered, [("kind".to_string(), "Kind".to_string())]);
    }

    #[test]
    fn a_missing_text_is_answered_with_its_key() {
        let texts = Texts::new("{}");
        assert_eq!(texts.setting("name"), "name");
        assert_eq!(texts.command("greet"), "greet");
        assert_eq!(texts.choice("tone", "kind"), "kind");
    }

    #[test]
    fn a_file_is_compared_with_what_the_plugin_has() {
        assert_eq!(differences::<Hello>(TEXTS, &["tone"]), [""; 0]);
        let wrong = TEXTS
            .replace("\"Tone\"", "\" \"")
            .replace("\"name\"", "\"nmae\"");
        assert_eq!(
            differences::<Hello>(&wrong, &["tone"]),
            [
                "missing: commands / greet / args / tone",
                "missing: settings / name",
                "unknown: settings / nmae",
            ]
        );
        assert_eq!(
            differences::<Hello>("[]", &[]),
            ["the file is no JSON object"]
        );
    }
}
