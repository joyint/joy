// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a person needs to get the company's approval: an explanation, the link
//! and a text to forward.

use crate::auth::LOGIN_ADDRESS;
use crate::host::Line;
use crate::query::form;

/// Who is asked to approve what.
pub struct Request<'a> {
    pub client_id: &'a str,
    /// The company, `organizations` while it is not known.
    pub tenant: &'a str,
    /// The address of the sign-in, which is registered for this client id.
    pub back: &'a str,
}

const SCOPES: &str = "https://graph.microsoft.com/Tasks.ReadWrite \
                      https://graph.microsoft.com/User.Read \
                      https://graph.microsoft.com/User.ReadBasic.All offline_access";

impl Request<'_> {
    pub fn link(&self) -> String {
        let query = form(&[
            ("client_id", self.client_id),
            ("scope", SCOPES),
            ("redirect_uri", self.back),
        ]);
        format!(
            "https://{LOGIN_ADDRESS}/{}/v2.0/adminconsent?{query}",
            self.tenant
        )
    }

    /// The text for the company's IT.
    fn text(&self) -> Line {
        let mut text = vec![
            "Hello,".to_string(),
            "I would like to use MS Planner for Joy. It keeps the items of a Joy project and the \
             tasks of a plan in Microsoft Planner the same. Microsoft asks for the approval of an \
             administrator of our company, once for everybody."
                .into(),
            format!("Program: MS Planner for Joy, client ID {}", self.client_id),
            "Rights, always on behalf of the person who signed in: Tasks.ReadWrite to read and \
             change plans and tasks, User.Read to see who signed in, User.ReadBasic.All to find \
             colleagues by their e-mail address, offline_access to stay signed in."
                .into(),
            format!("Link to approve it: {}", self.link()),
        ];
        if self.back.starts_with("http://127.0.0.1") {
            text.push(
                "After the approval Microsoft sends the browser to an address on your own \
                 computer, where nothing answers. The error page there is expected."
                    .into(),
            );
        }
        Line::Copy {
            label: "Text for your company's IT",
            text: text.join("\n\n"),
        }
    }

    fn link_line(&self) -> Line {
        Line::Value {
            label: "Link to approve it",
            value: self.link(),
        }
    }

    /// For somebody who is signed in while the approval is missing.
    pub fn pending(&self) -> Vec<Line> {
        vec![
            self.link_line(),
            Line::Text(
                "If your company lets employees approve it themselves, sign in once with all \
                 rights: `joy msplanner login --all-rights`"
                    .into(),
            ),
            Line::Text("Otherwise forward the text below to your company's IT.".into()),
            self.text(),
        ]
    }

    /// For somebody whom Microsoft does not let sign in without the approval.
    pub fn blocked(&self) -> Vec<Line> {
        vec![
            self.link_line(),
            Line::Text("Forward the text below to your company's IT.".into()),
            self.text(),
        ]
    }

    /// For somebody whose sign-in ended without a word about the approval.
    pub fn perhaps(&self) -> Vec<Line> {
        vec![
            Line::Text(
                "If Microsoft's page asked for an administrator, forward the text below to your \
                 company's IT."
                    .into(),
            ),
            self.text(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use joy_plugin_sdk::nodes::COPY_LIMIT;

    fn request(back: &str) -> Request<'_> {
        Request {
            client_id: "client",
            tenant: "organizations",
            back,
        }
    }

    fn whole(request: &Request) -> String {
        match request.text() {
            Line::Copy { text, .. } => text,
            line => panic!("{line:?} is not to copy"),
        }
    }

    #[test]
    fn the_link_asks_for_everything_the_plugin_needs() {
        assert_eq!(
            request("https://joy.example.com/back").link(),
            "https://login.microsoftonline.com/organizations/v2.0/adminconsent?client_id=client\
             &scope=https%3A%2F%2Fgraph.microsoft.com%2FTasks.ReadWrite%20\
             https%3A%2F%2Fgraph.microsoft.com%2FUser.Read%20\
             https%3A%2F%2Fgraph.microsoft.com%2FUser.ReadBasic.All%20offline_access\
             &redirect_uri=https%3A%2F%2Fjoy.example.com%2Fback"
        );
    }

    #[test]
    fn the_text_names_the_program_the_rights_and_the_link() {
        let asked = request("https://joy.example.com/back");
        let text = whole(&asked);
        for part in [
            "client ID client",
            "Tasks.ReadWrite",
            "User.Read ",
            "User.ReadBasic.All",
            "offline_access",
            &asked.link(),
        ] {
            assert!(text.contains(part), "{part} in {text}");
        }
        assert!(!text.contains("your own computer"));
        let here = whole(&request("http://127.0.0.1:4711"));
        assert!(here.contains("your own computer"));
    }

    /// Microsoft takes return addresses of up to 256 characters.
    #[test]
    fn the_text_with_the_longest_link_fits_a_node_to_copy() {
        let back = format!("https://{}/auth/msplanner/callback", "joy.".repeat(56));
        let back = format!("{}{}", &back[..8], &back[back.len() - 248..]);
        assert_eq!(back.len(), 256);
        let text = whole(&Request {
            client_id: "00001111-aaaa-2222-bbbb-3333cccc4444",
            tenant: "aaaabbbb-0000-cccc-1111-dddd2222eeee",
            back: &back,
        });
        assert!(text.chars().count() <= COPY_LIMIT, "{}", text.len());
        assert!(text.ends_with("callback"));
    }
}
