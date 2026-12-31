use crate::book::{Refusal, Take};
use crate::files::OccasionAction;
use exmanager_core::occasions::AgentId;
use exmanager_core::people::PersonId;
use rmcp::schemars;
use serde::Deserialize;

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub(super) struct ListArgs {
    /// Only the matters directly within this matter id.
    pub(super) within: Option<String>,
    /// Include done and dropped matters.
    #[serde(default)]
    pub(super) all_states: bool,
    /// `mine`: only what the person holds; `free`: only what nobody else holds.
    pub(super) held: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(super) struct IdArgs {
    pub(super) id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(super) struct AddArgs {
    /// The result, in the person's words.
    pub(super) title: String,
    /// The matter it lies within.
    pub(super) within: Option<String>,
    /// Due date, milliseconds since 1970 UTC.
    pub(super) due: Option<i64>,
    /// `person:ID` or `group:ID`; the caller when absent.
    pub(super) doer: Option<String>,
    /// `person:ID` or `group:ID`; the caller when absent.
    pub(super) needed_by: Option<String>,
    /// Link to the message or call it came from.
    pub(super) source: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub(super) struct ChangeArgs {
    pub(super) id: String,
    /// Refuse the write unless this revision from read_matter is still current.
    pub(super) if_revision: Option<String>,
    pub(super) title: Option<String>,
    /// New due date, milliseconds since 1970 UTC.
    pub(super) due: Option<i64>,
    #[serde(default)]
    pub(super) clear_due: bool,
    /// `open`, `done` (close it) or `dropped`.
    pub(super) state: Option<String>,
    /// Move it within this matter.
    pub(super) move_to: Option<String>,
    /// Move it to the top.
    #[serde(default)]
    pub(super) move_to_top: bool,
    /// Person ids who may see it too; only its watcher shares.
    #[serde(default)]
    pub(super) share_with: Vec<String>,
    #[serde(default)]
    pub(super) unshare: Vec<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub(super) struct TakeArgs {
    pub(super) id: String,
    /// Give the held work back to whoever needs it.
    #[serde(default)]
    pub(super) release: bool,
    /// As the watcher, hand the work to this person who sees the matter.
    pub(super) hand_to: Option<String>,
}

impl TakeArgs {
    pub(super) fn action(&self) -> Result<Take, Refusal> {
        match (self.release, self.hand_to.as_deref()) {
            (false, None) => Ok(Take::Hold),
            (true, None) => Ok(Take::Release),
            (false, Some(to)) => Ok(Take::HandTo(PersonId(to.into()))),
            (true, Some(_)) => Err(Refusal::Invalid("use release or hand_to, not both".into())),
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(super) struct SplitArgs {
    pub(super) id: String,
    /// Titles of the steps that will lie within it.
    pub(super) steps: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(super) struct SearchArgs {
    /// Words that must all occur in the title or source.
    pub(super) text: String,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub(super) struct FindsArgs {
    /// Answer this find; without it the waiting finds are listed.
    pub(super) answer: Option<String>,
    /// The person's yes (true) or no (false) to `answer`.
    pub(super) yes: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(super) struct OccasionArgs {
    /// A visible matter and the stable reason for writing.
    pub(super) id: String,
    pub(super) reason: String,
    /// `claim`, `said`, or `answered`.
    pub(super) action: String,
    /// A stable id for this agent; required for claim and said.
    pub(super) agent: Option<String>,
    /// The addressee for said, or the person who replied for answered.
    pub(super) to: Option<String>,
    /// The exact message or reply already received; this tool sends nothing.
    pub(super) text: Option<String>,
}

impl OccasionArgs {
    pub(super) fn action(&self) -> Result<OccasionAction, Refusal> {
        let invalid = || {
            Refusal::Invalid("give a reason and use claim with agent, said with agent/to/text, or answered with to/text".into())
        };
        if self.reason.trim().is_empty() {
            return Err(invalid());
        }
        let nonempty = |text: &Option<String>| text.clone().filter(|s| !s.trim().is_empty());
        match (
            self.action.as_str(),
            nonempty(&self.agent),
            nonempty(&self.to),
            nonempty(&self.text),
        ) {
            ("claim", Some(agent), None, None) => Ok(OccasionAction::Claim(AgentId(agent))),
            ("said", Some(agent), Some(to), Some(text)) => {
                Ok(OccasionAction::Said(AgentId(agent), PersonId(to), text))
            }
            ("answered", None, Some(from), Some(text)) => {
                Ok(OccasionAction::Answered(PersonId(from), text))
            }
            _ => Err(invalid()),
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(super) struct ReminderArgs {
    /// A nonempty stable id for this agent, distinct from other agents of the same person.
    agent: String,
}

impl ReminderArgs {
    pub(super) fn agent(self) -> Result<AgentId, Refusal> {
        if self.agent.trim().is_empty() {
            Err(Refusal::Invalid("give a nonempty agent id".into()))
        } else {
            Ok(AgentId(self.agent))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminders_require_a_nonempty_agent_id() {
        assert!(ReminderArgs { agent: " ".into() }.agent().is_err());
        assert_eq!(
            ReminderArgs {
                agent: "invented-one".into()
            }
            .agent()
            .unwrap(),
            AgentId("invented-one".into())
        );
    }

    #[test]
    fn an_occasion_requires_a_reason_and_action_specific_fields() {
        let mut args = OccasionArgs {
            id: "matter".into(),
            reason: "invented due".into(),
            action: "claim".into(),
            agent: Some("inner".into()),
            to: None,
            text: None,
        };
        assert!(matches!(args.action(), Ok(OccasionAction::Claim(_))));
        args.action = "said".into();
        assert!(args.action().is_err());
        args.to = Some("person".into());
        args.text = Some("invented message".into());
        assert!(matches!(args.action(), Ok(OccasionAction::Said(..))));
        args.action = "answered".into();
        args.agent = None;
        assert!(matches!(args.action(), Ok(OccasionAction::Answered(..))));
        args.reason.clear();
        assert!(args.action().is_err());
    }
}
