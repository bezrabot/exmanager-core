//! Several agents may write to one person, but each occasion is said once. An
//! occasion is a matter and a reason to write. An agent claims it first; the
//! others see who has it, what was said and what the person answered.

use crate::Millis;
use crate::matters::MatterId;
use crate::people::PersonId;
use serde::{Deserialize, Serialize};

/// A claim without a message frees the occasion after this time.
pub const CLAIM_TTL_MS: Millis = 5 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AgentId(pub String);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Occasion {
    pub matter: MatterId,
    /// Why now, e.g. `due:2026-12-31`.
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Standing {
    Claimed {
        by: AgentId,
        at: Millis,
    },
    Said {
        by: AgentId,
        /// Who it was said to: only their answer counts as the answer.
        to: PersonId,
        text: String,
        answer: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Write, and store this standing first.
    Speak(Standing),
    /// Somebody else has it: add something new or stay silent.
    Leave(Standing),
}

/// A live claim holds even against the agent that made it.
pub fn available(stored: Option<&Standing>, now: Millis) -> bool {
    match stored {
        None => true,
        Some(Standing::Claimed { at, .. }) => now.saturating_sub(*at) >= CLAIM_TTL_MS,
        Some(Standing::Said { .. }) => false,
    }
}

/// Decides a claim against what is stored for the occasion. The caller reads,
/// decides and stores under one lock, so of two agents only one may speak.
pub fn claim(stored: Option<&Standing>, agent: &AgentId, now: Millis) -> Decision {
    if let Some(standing) = stored.filter(|_| !available(stored, now)) {
        Decision::Leave(standing.clone())
    } else {
        Decision::Speak(Standing::Claimed {
            by: agent.clone(),
            at: now,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str) -> AgentId {
        AgentId(id.into())
    }

    fn claimed(by: &str, at: Millis) -> Standing {
        Standing::Claimed { by: agent(by), at }
    }

    #[test]
    fn of_two_agents_at_once_only_one_speaks() {
        let Decision::Speak(stored) = claim(None, &agent("dot"), 0) else {
            panic!("a free occasion was refused");
        };
        assert_eq!(
            claim(Some(&stored), &agent("inner"), 0),
            Decision::Leave(claimed("dot", 0))
        );
    }

    #[test]
    fn a_silent_claim_is_free_again() {
        let stored = claimed("dot", 0);
        let inner = agent("inner");
        assert!(matches!(
            claim(Some(&stored), &inner, CLAIM_TTL_MS - 1),
            Decision::Leave(_)
        ));
        let next = claim(Some(&stored), &inner, CLAIM_TTL_MS);
        assert_eq!(next, Decision::Speak(claimed("inner", CLAIM_TTL_MS)));
    }

    #[test]
    fn the_same_agent_cannot_repeat_its_own_fresh_claim() {
        let next = claim(Some(&claimed("dot", 0)), &agent("dot"), 7);
        assert_eq!(next, Decision::Leave(claimed("dot", 0)));
    }

    #[test]
    fn a_clock_that_moves_backwards_does_not_expire_a_claim() {
        let stored = claimed("dot", CLAIM_TTL_MS);
        assert!(matches!(
            claim(Some(&stored), &agent("inner"), 0),
            Decision::Leave(_)
        ));
    }

    #[test]
    fn what_was_said_is_never_said_again_and_shows_the_answer() {
        let said = Standing::Said {
            by: agent("dot"),
            to: PersonId("peter".into()),
            text: "The act is due today".into(),
            answer: Some("On Monday".into()),
        };
        for id in ["dot", "inner"] {
            let next = claim(Some(&said), &agent(id), CLAIM_TTL_MS * 9);
            assert_eq!(next, Decision::Leave(said.clone()));
        }
    }
}
