// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What the plugins for GitHub, GitLab and Gitea share: the sign-in, the
//! accounts, the choice of an account for a repository, the settings and the
//! commands. Each plugin adds what only its own server knows, as a [`Forge`],
//! and exports itself with [`export_forge!`].

#![deny(clippy::all)]

#[cfg(test)]
joy_test_env::isolate!();

pub mod accounts;
pub mod address;
pub mod api;
pub mod commands;
pub mod manifest;
pub mod oauth;
pub mod pick;
pub mod refused;
pub mod remote;
pub mod repositories;
pub mod site;
pub mod tools;

use joy_plugin_sdk::http::Response;
use joy_plugin_sdk::nodes::{to_json, Node};
use joy_plugin_sdk::remote::{Access, Account, MailAddress, Release};
use joy_plugin_sdk::repositories::{Details, Repository};
use joy_plugin_sdk::texts::Texts;
use joy_plugin_sdk::{ui, Error};

use accounts::Tokens;
use api::Api;
use refused::{Answer, Refused, Why};
use site::{Known, Paths, Site};
use tools::Login;

#[doc(hidden)]
pub use joy_plugin_sdk;

/// The account behind a token.
#[derive(Debug, Clone)]
pub struct Who {
    /// Without its addresses.
    pub account: Account,
    /// What the token is allowed, where the answer says so.
    pub scopes: Option<Vec<String>>,
}

/// What an account may do in a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reach {
    pub write: bool,
}

/// An address a server made up to hide the real one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alias {
    pub login: String,
    pub id: Option<String>,
    /// The server it belongs to.
    pub host: String,
}

pub struct NewRepository<'a> {
    pub name: &'a str,
    /// Another owner than the account itself.
    pub owner: Option<&'a str>,
    pub private: bool,
}

/// What one kind of server knows about itself. A refusal with
/// [`Why::NotFound`] means the server does not find it or does not show it.
pub trait Forge: 'static {
    const ID: &'static str;
    const DISPLAY: &'static str;
    /// One short line on what the plugin does.
    /// The servers the plugin reaches without a setting.
    const HOSTS: &'static [&'static str];
    /// The environment variables that may hold a token.
    const ENV: &'static [&'static str];
    /// The commands of the other tool, as the manifest names them.
    const COMMANDS: &'static [&'static str];
    /// The other tool whose sign-ins count too.
    const TOOL: &'static str;
    /// What Git sends as the user name beside a token.
    const USERNAME: &'static str;
    /// What a person should know before a sign-in that is only to read.
    const READS: Option<&'static str> = None;
    /// Joy's own app registration at a known server, by its address. It
    /// comes with the plugin as a built-in value of the client ID setting,
    /// which joy gives only where the person's computer is the host.
    const CLIENT_IDS: &'static [(&'static str, &'static str)] = &[];
    const KNOWN: &'static [Known];
    const PATHS: Paths;

    /// Those of [`Forge::ENV`] that are meant for the server on `host`, in the
    /// order they count.
    fn env(_host: &str) -> &'static [&'static str] {
        Self::ENV
    }

    /// What a sign-in for this use asks for, separated by blanks.
    fn scopes(access: Access) -> &'static str;

    /// Whether the host is this kind of server by its name alone.
    fn knows(host: &str) -> bool;

    /// The plugin's own texts.
    fn texts() -> &'static Texts;

    /// Where the API of the server at `address` is.
    fn api(address: &str) -> String;

    /// Asks a server that nobody named whether it is one of this kind.
    fn runs_at(api: &Api) -> bool;

    /// What a refusal says beyond its status.
    fn refusal(site: &Site, response: &Response) -> Option<Refused>;

    /// Checks the scopes somebody entered in the settings.
    fn check_scopes(_scopes: &str) -> Result<(), String> {
        Ok(())
    }

    /// What the browser's address needs besides the usual: the login to offer
    /// and whether to show the choice of accounts.
    fn authorize_with(_login: Option<&str>, _choose: Option<bool>) -> Vec<(&'static str, String)> {
        Vec::new()
    }

    fn alias(address: &str) -> Option<Alias>;

    fn tool_logins() -> Result<Vec<Login>, Error>;

    fn tool_token(login: &Login) -> Result<Option<String>, Error>;

    /// The other tool's own command to sign out, where its list says enough.
    fn tool_sign_out(login: &Login) -> Option<String>;

    fn user(api: &Api) -> Answer<Who>;

    fn addresses(api: &Api) -> Answer<Vec<MailAddress>>;

    /// Ends a sign-in on the server, where it can.
    fn revoke(_site: &Site, _client_id: &str, _tokens: &Tokens) {}

    fn reach(api: &Api, path: &str) -> Answer<Reach>;

    /// Whether a repository the server does not find is none the token just
    /// may not see.
    fn sees_private(api: &Api) -> bool;

    fn details(api: &Api, path: &str) -> Answer<Details>;

    fn file(api: &Api, path: &str, file: &str) -> Answer<String>;

    fn files(api: &Api, path: &str) -> Answer<(Vec<String>, bool)>;

    fn protected(api: &Api, path: &str) -> Answer<Vec<String>>;

    fn search(api: &Api, query: Option<&str>, page: u32) -> Answer<(Vec<Repository>, Option<u32>)>;

    /// The scopes that are missing to create a repository.
    fn lacks_to_create(scopes: &[String], private: bool) -> Vec<String>;

    fn create(api: &Api, new: &NewRepository) -> Answer<Repository>;

    /// The scopes that are missing to publish a release.
    fn lacks_to_release(_scopes: &[String]) -> Vec<String> {
        Vec::new()
    }

    fn publish(_api: &Api, _path: &str, _release: &Release) -> Answer<Option<String>> {
        Err(Refused::new(
            Why::Unavailable,
            format!("Joy does not publish releases on {} yet", Self::DISPLAY),
        ))
    }
}

/// Tells the person something while a command runs.
pub(crate) fn say(text: String) {
    ui::show(&to_json(&Node::text(text)));
}

/// Exports a [`Forge`] as a plugin.
#[macro_export]
macro_rules! export_forge {
    ($forge:ty) => {
        struct Exported;

        const _: () = {
            use $crate::joy_plugin_sdk::plugin::{Command, Field, Manifest, Plugin};
            use $crate::joy_plugin_sdk::remote::*;
            use $crate::joy_plugin_sdk::repositories::*;
            use $crate::joy_plugin_sdk::Error;

            impl Plugin for Exported {
                fn describe() -> Manifest {
                    $crate::manifest::describe::<$forge>(env!("CARGO_PKG_VERSION"))
                }

                fn commands() -> Vec<Command> {
                    $crate::commands::list::<$forge>()
                }

                fn settings() -> Vec<Field> {
                    $crate::manifest::settings::<$forge>()
                }

                fn choices(key: String, _: Option<String>) -> Result<Vec<(String, String)>, Error> {
                    Ok($crate::commands::choices(&key))
                }

                fn check(key: String, value: String) -> Result<(), Error> {
                    $crate::manifest::check::<$forge>(&key, &value)
                }

                fn run(command: String, args: Vec<(String, String)>) -> Result<String, Error> {
                    $crate::commands::run::<$forge>(&command, &args)
                }
            }

            impl Remote for Exported {
                fn handles(url: String) -> bool {
                    $crate::remote::handles::<$forge>(&url)
                }

                fn servers() -> Vec<String> {
                    $crate::remote::servers::<$forge>()
                }

                fn accounts(server: String) -> Result<Vec<Account>, Error> {
                    $crate::remote::accounts::<$forge>(&server).map_err(Error::from)
                }

                fn get_credential(
                    url: String,
                    access: Access,
                    renew: bool,
                ) -> Result<Credential, Refusal> {
                    $crate::remote::credential::<$forge>(&url, access, renew).map_err(Refusal::from)
                }

                fn web_url(url: String) -> Option<String> {
                    $crate::remote::web_url::<$forge>(&url)
                }

                fn get_account(url: String) -> Result<Account, Error> {
                    $crate::remote::account::<$forge>(&url).map_err(Error::from)
                }

                fn own_keys(url: String, member_keys: Vec<String>) -> Vec<String> {
                    $crate::remote::own_keys::<$forge>(&url, member_keys)
                }

                fn recognise_address(address: String) -> Option<String> {
                    <$forge as $crate::Forge>::alias(&address).map(|alias| alias.login)
                }

                fn publish_release(url: String, release: Release) -> Result<Option<String>, Error> {
                    $crate::remote::publish::<$forge>(&url, &release).map_err(Error::from)
                }
            }

            impl Repositories for Exported {
                fn inspect(url: String) -> Result<Details, Error> {
                    $crate::repositories::inspect::<$forge>(&url).map_err(Error::from)
                }

                fn read_file(url: String, path: String) -> Result<Option<String>, Error> {
                    $crate::repositories::read_file::<$forge>(&url, &path).map_err(Error::from)
                }

                fn list_files(url: String) -> Result<(Vec<String>, bool), Error> {
                    $crate::repositories::list_files::<$forge>(&url).map_err(Error::from)
                }

                fn protected_branches(url: String) -> Result<Vec<String>, Error> {
                    $crate::repositories::protected::<$forge>(&url).map_err(Error::from)
                }

                fn may_create(server: String) -> bool {
                    $crate::repositories::may_create::<$forge>(&server)
                }

                fn search(
                    server: String,
                    query: Option<String>,
                    page: Option<String>,
                ) -> Result<(Vec<Repository>, Option<String>), Error> {
                    $crate::repositories::search::<$forge>(
                        &server,
                        query.as_deref(),
                        page.as_deref(),
                    )
                    .map_err(Error::from)
                }

                fn create(
                    server: String,
                    name: String,
                    owner: Option<String>,
                    private: bool,
                ) -> Result<Repository, CreateRefusal> {
                    $crate::repositories::create::<$forge>(
                        &server,
                        &name,
                        owner.as_deref(),
                        private,
                    )
                    .map_err(CreateRefusal::from)
                }
            }
        };

        $crate::joy_plugin_sdk::export_plugin!(Exported);
        $crate::joy_plugin_sdk::export_remote!(Exported);
        $crate::joy_plugin_sdk::export_repositories!(Exported);
    };
}

#[cfg(test)]
pub(crate) mod testing {
    use std::sync::LazyLock;

    use super::*;

    /// A kind of server that exists only here.
    pub struct Sample;

    impl Forge for Sample {
        const ID: &'static str = "sample";
        const DISPLAY: &'static str = "Sample";
        const HOSTS: &'static [&'static str] = &["forge.example.com"];
        const ENV: &'static [&'static str] = &["SAMPLE_TOKEN"];
        const COMMANDS: &'static [&'static str] = &[];
        const TOOL: &'static str = "sample";
        const USERNAME: &'static str = "sample";
        const CLIENT_IDS: &'static [(&'static str, &'static str)] =
            &[("https://forge.example.com", "joy")];
        const KNOWN: &'static [Known] = &[Known {
            address: "https://forge.example.com",
            also: &["ssh.forge.example.com"],
        }];
        const PATHS: Paths = Paths {
            authorize: "/authorize",
            token: "/token",
            device: Some("/device"),
        };

        fn texts() -> &'static Texts {
            static NONE: LazyLock<Texts> = LazyLock::new(|| Texts::new("{}"));
            &NONE
        }

        fn scopes(access: Access) -> &'static str {
            match access {
                Access::Read => "read",
                _ => "read write",
            }
        }

        fn knows(host: &str) -> bool {
            host == "forge.example.com"
        }

        fn api(address: &str) -> String {
            format!("{address}/api")
        }

        fn runs_at(_: &Api) -> bool {
            false
        }

        fn refusal(_: &Site, _: &Response) -> Option<Refused> {
            None
        }

        fn alias(address: &str) -> Option<Alias> {
            let (login, host) = address.split_once("@hidden.")?;
            let (id, login) = login.split_once('+')?;
            Some(Alias {
                login: login.to_string(),
                id: (!id.is_empty()).then(|| id.to_string()),
                host: host.to_string(),
            })
        }

        fn tool_logins() -> Result<Vec<Login>, Error> {
            Ok(Vec::new())
        }

        fn tool_token(_: &Login) -> Result<Option<String>, Error> {
            Ok(None)
        }

        fn tool_sign_out(_: &Login) -> Option<String> {
            None
        }

        fn user(_: &Api) -> Answer<Who> {
            unreachable!()
        }

        fn addresses(_: &Api) -> Answer<Vec<MailAddress>> {
            unreachable!()
        }

        fn reach(_: &Api, _: &str) -> Answer<Reach> {
            unreachable!()
        }

        fn sees_private(_: &Api) -> bool {
            true
        }

        fn details(_: &Api, _: &str) -> Answer<Details> {
            unreachable!()
        }

        fn file(_: &Api, _: &str, _: &str) -> Answer<String> {
            unreachable!()
        }

        fn files(_: &Api, _: &str) -> Answer<(Vec<String>, bool)> {
            unreachable!()
        }

        fn protected(_: &Api, _: &str) -> Answer<Vec<String>> {
            unreachable!()
        }

        fn search(_: &Api, _: Option<&str>, _: u32) -> Answer<(Vec<Repository>, Option<u32>)> {
            unreachable!()
        }

        fn lacks_to_create(_: &[String], _: bool) -> Vec<String> {
            Vec::new()
        }

        fn create(_: &Api, _: &NewRepository) -> Answer<Repository> {
            unreachable!()
        }
    }
}
