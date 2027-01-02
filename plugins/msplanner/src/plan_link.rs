// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a person enters for the plan: the link to it, or its id.

use crate::query::{decoded, parameter};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanLink {
    pub id: String,
    /// The company the plan belongs to, always as a GUID in lower case.
    pub tenant: Option<String>,
}

impl PlanLink {
    /// `None` when the text names no plan.
    pub fn parse(text: &str) -> Option<PlanLink> {
        let text = text.trim();
        if is_id(text) {
            return Some(PlanLink {
                id: text.to_string(),
                tenant: None,
            });
        }
        let address = text.split_once("://").map_or(text, |(_, address)| address);
        let (path, rest) = address
            .find(['?', '#'])
            .map_or((address, ""), |at| address.split_at(at));
        let rest = rest.replace(['?', '#'], "&");
        let id = parameter(&rest, "planId")
            .or_else(|| after_plan(&decoded(path)))
            .or_else(|| after_plan(&parameter(&rest, "planRoute")?))
            .filter(|id| is_id(id))?;
        let tenant = ["tid", "tenantId"]
            .iter()
            .find_map(|name| parameter(&rest, name).filter(|value| is_guid(value)))
            .or_else(|| tenant_in(path));
        Some(PlanLink {
            id,
            tenant: tenant.map(|tenant| tenant.to_ascii_lowercase()),
        })
    }
}

/// The step of the path behind `plan`.
fn after_plan(path: &str) -> Option<String> {
    let mut steps = path.split('/');
    steps.find(|step| ["plan", "planviews"].contains(&step.to_ascii_lowercase().as_str()))?;
    steps.next().map(str::to_string)
}

/// The older addresses begin with the tenant.
fn tenant_in(path: &str) -> Option<String> {
    path.split('/')
        .skip(1)
        .find(|step| *step != "teamsui")
        .filter(|step| is_guid(step))
        .map(str::to_string)
}

fn is_id(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub fn is_guid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12])
        && groups
            .iter()
            .all(|group| group.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "Wk-9_xHbUUSfJ1aT0tPqRWQAFabc";
    const TENANT: &str = "0000aaaa-11bb-cccc-dd22-eeeeee333333";

    fn parsed(text: &str) -> Option<(String, Option<String>)> {
        PlanLink::parse(text).map(|link| (link.id, link.tenant))
    }

    #[test]
    fn a_link_gives_the_plan_and_its_company() {
        for link in [
            format!("https://planner.cloud.microsoft/webui/plan/{ID}/view/board?tid={TENANT}"),
            format!("https://planner.cloud.microsoft/webui/v1/plan/{ID}?tid={TENANT}"),
            format!(" planner.cloud.microsoft/webui/plan/{ID}/view/board/task/T1?x=1&tid={TENANT} "),
            format!("https://tasks.office.com/{TENANT}/en-US/Home/Planner/#/plantaskboard?groupId=g&planId={ID}"),
            format!("https://tasks.office.com/{TENANT}/Home/PlanViews/{ID}?Type=PlanLink&Channel=Link"),
            format!("https://tasks.teams.microsoft.com/teamsui/{TENANT}/Home/PlannerFrame?page=7&planId={ID}"),
            format!("https://tasks.teams.microsoft.com/teamsui/{TENANT}/Home/PlannerFrame?page=7&planRoute=%2Fv1%2Fplan%2F{ID}"),
        ] {
            assert_eq!(
                parsed(&link),
                Some((ID.into(), Some(TENANT.into()))),
                "{link}"
            );
        }
    }

    #[test]
    fn only_a_guid_names_the_company() {
        for link in [
            format!("https://tasks.office.com/contoso.com/Home/Plan/{ID}"),
            format!("https://planner.cloud.microsoft/webui/plan/{ID}?tid=contoso.com"),
            format!("https://planner.cloud.microsoft/webui/plan/{ID}?tid=..%2Fcommon"),
            format!("https://planner.cloud.microsoft/webui/plan/{ID}"),
            ID.to_string(),
        ] {
            assert_eq!(parsed(&link), Some((ID.into(), None)), "{link}");
        }
        let loud = TENANT.to_uppercase();
        let link = format!("https://planner.cloud.microsoft/webui/plan/{ID}?tid={loud}");
        assert_eq!(parsed(&link).unwrap().1.as_deref(), Some(TENANT));
    }

    #[test]
    fn what_names_no_plan_is_none() {
        for text in [
            "",
            "my plan",
            "https://planner.cloud.microsoft/webui/mytasks",
            "https://planner.cloud.microsoft/webui/premiumplan/p/org/o",
            "https://planner.cloud.microsoft/webui/plan/",
            "https://planner.cloud.microsoft/webui/plan/a%20b",
        ] {
            assert_eq!(parsed(text), None, "{text:?}");
        }
    }
}
