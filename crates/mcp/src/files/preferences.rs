//! The caller's own reminder preferences, in the same journal as matters.

use super::{Opened, private};
use crate::book::Refusal;
use exmanager_core::say::Settings;
use matters_in_files::batch::{Batch, Replacement, read_text};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};

const FILE: &str = "reminders.json";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub(crate) struct Preferences {
    /// Minutes east of UTC, between -720 and 840.
    pub offset_min: i32,
    /// Start of quiet hours, local minutes since midnight.
    pub quiet_start_min: u32,
    /// End of quiet hours; equal to start disables quiet hours.
    pub quiet_end_min: u32,
    /// Daily reminder limit, between 0 and 100.
    pub max_per_day: usize,
}

impl Default for Preferences {
    fn default() -> Self {
        let settings = Settings::default();
        Self {
            offset_min: settings.offset_min,
            quiet_start_min: settings.quiet_start_min,
            quiet_end_min: settings.quiet_end_min,
            max_per_day: settings.max_per_day,
        }
    }
}

impl Preferences {
    fn checked(self) -> Result<Self, Refusal> {
        if (-720..=840).contains(&self.offset_min)
            && self.quiet_start_min < 1440
            && self.quiet_end_min < 1440
            && self.max_per_day <= 100
        {
            Ok(self)
        } else {
            Err(Refusal::Invalid(
                "reminder settings are out of range".into(),
            ))
        }
    }

    pub(super) fn reminder_rules(&self) -> Settings {
        Settings {
            offset_min: self.offset_min,
            quiet_start_min: self.quiet_start_min,
            quiet_end_min: self.quiet_end_min,
            max_per_day: self.max_per_day,
            ..Settings::default()
        }
    }
}

fn unavailable() -> Refusal {
    Refusal::Invalid("private reminder settings are unavailable".into())
}

fn decode(text: Option<&str>) -> Result<Preferences, Refusal> {
    match text {
        Some(text) => serde_json::from_str::<Preferences>(text)
            .map_err(|_| unavailable())?
            .checked(),
        None => Ok(Preferences::default()),
    }
}

impl Opened<'_> {
    pub(crate) fn preferences(&self) -> Result<Preferences, Refusal> {
        let text = read_text(&self.vault()?.join(FILE)).map_err(|_| unavailable())?;
        decode(text.as_deref())
    }

    pub(crate) fn set_preferences(
        &mut self,
        preferences: Preferences,
    ) -> Result<Preferences, Refusal> {
        let preferences = preferences.checked()?;
        let before = read_text(&self.vault()?.join(FILE)).map_err(|_| unavailable())?;
        if decode(before.as_deref())? != preferences {
            let change = Replacement {
                file: private(self.person).map_err(|_| unavailable())?.join(FILE),
                before,
                after: Some(serde_json::to_string(&preferences).map_err(|_| unavailable())?),
            };
            self.commit(self.person, |key| {
                Ok(Batch {
                    key,
                    undo: vec![change.reversed()],
                    changes: vec![change],
                })
            })?;
        }
        Ok(preferences)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_ranges_are_shared_by_both_surfaces() {
        let defaults = decode(None).unwrap();
        assert_eq!(defaults.reminder_rules(), Settings::default());
        let chosen = Preferences {
            offset_min: 840,
            quiet_start_min: 0,
            quiet_end_min: 1439,
            max_per_day: 0,
        };
        let text = serde_json::to_string(&chosen).unwrap();
        assert_eq!(decode(Some(&text)).unwrap(), chosen);
        assert_eq!(chosen.reminder_rules().offset_min, 840);
        assert!(
            Preferences {
                max_per_day: 101,
                ..defaults.clone()
            }
            .checked()
            .is_err()
        );
        assert!(
            Preferences {
                quiet_end_min: 1440,
                ..defaults.clone()
            }
            .checked()
            .is_err()
        );
        assert!(
            Preferences {
                offset_min: -721,
                ..defaults
            }
            .checked()
            .is_err()
        );
        assert!(decode(Some("broken")).is_err());
        assert_eq!(
            unavailable().to_string(),
            "private reminder settings are unavailable"
        );
    }
}
