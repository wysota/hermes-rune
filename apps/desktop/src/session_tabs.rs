//! Open session tabs, kept per profile.
//!
//! This is the pure model behind parallel session panels (HER-162). It only decides which sessions
//! are open, which one is active for each profile, and how the limit and closing work. It does not
//! hold transcripts, drafts or subscriptions; those still belong to the single active session in
//! `State`. Nothing here touches the UI or the gateway, so it can be tested without a window.
//!
//! Only `open` is called from the app today. `activate` and `close` are the API for the tab bar
//! that comes next; they are covered by the tests below, so the module allows dead code.

#![allow(dead_code)]

use std::collections::BTreeMap;

/// Most tabs one profile may keep open at the same time.
pub const SESSION_TAB_LIMIT: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTab {
    pub profile: String,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTabError {
    /// The profile already has `SESSION_TAB_LIMIT` tabs open; close one first.
    Full,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SessionTabs {
    /// Tabs in the order they were opened. Each profile's tabs keep their relative order.
    tabs: Vec<SessionTab>,
    /// Active session id per profile. Absent when the profile has no tabs.
    active: BTreeMap<String, String>,
}

impl SessionTabs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Tabs of one profile, in open order.
    pub fn tabs_for(&self, profile: &str) -> Vec<&SessionTab> {
        self.tabs
            .iter()
            .filter(|tab| tab.profile == profile)
            .collect()
    }

    /// The active session of one profile.
    pub fn active_for(&self, profile: &str) -> Option<&str> {
        self.active.get(profile).map(String::as_str)
    }

    pub fn contains(&self, profile: &str, session_id: &str) -> bool {
        self.tabs
            .iter()
            .any(|tab| tab.profile == profile && tab.session_id == session_id)
    }

    /// Opens a session tab and makes it active. Opening a session that is already open only
    /// activates it, so a tab is never shown twice.
    pub fn open(&mut self, profile: &str, session_id: &str) -> Result<(), SessionTabError> {
        if !self.contains(profile, session_id) {
            if self.tabs_for(profile).len() >= SESSION_TAB_LIMIT {
                return Err(SessionTabError::Full);
            }
            self.tabs.push(SessionTab {
                profile: profile.to_owned(),
                session_id: session_id.to_owned(),
            });
        }
        self.active
            .insert(profile.to_owned(), session_id.to_owned());
        Ok(())
    }

    /// Makes an open tab active. Returns false when that session is not open for the profile.
    pub fn activate(&mut self, profile: &str, session_id: &str) -> bool {
        if !self.contains(profile, session_id) {
            return false;
        }
        self.active
            .insert(profile.to_owned(), session_id.to_owned());
        true
    }

    /// Closes a tab. If it was active, the neighbour to its left becomes active, or the one to
    /// its right when it was first. Other profiles are never touched.
    pub fn close(&mut self, profile: &str, session_id: &str) -> bool {
        let own: Vec<String> = self
            .tabs_for(profile)
            .iter()
            .map(|tab| tab.session_id.clone())
            .collect();
        let Some(position) = own.iter().position(|id| id == session_id) else {
            return false;
        };
        let was_active = self.active_for(profile) == Some(session_id);
        if let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.profile == profile && tab.session_id == session_id)
        {
            self.tabs.remove(index);
        }
        if was_active {
            // Left neighbour first; for the first tab, the one that now sits in its place.
            let next = if position > 0 {
                own.get(position - 1)
            } else {
                own.get(position + 1)
            };
            match next {
                Some(next) => {
                    self.active.insert(profile.to_owned(), next.clone());
                }
                None => {
                    self.active.remove(profile);
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_activates_and_reopening_does_not_duplicate() {
        let mut tabs = SessionTabs::new();
        tabs.open("work", "s1").unwrap();
        tabs.open("work", "s2").unwrap();
        assert_eq!(tabs.active_for("work"), Some("s2"));
        tabs.open("work", "s1").unwrap();
        assert_eq!(tabs.active_for("work"), Some("s1"));
        assert_eq!(tabs.tabs_for("work").len(), 2, "no duplicate tab");
    }

    #[test]
    fn a_profile_holds_at_most_the_limit_and_others_are_unaffected() {
        let mut tabs = SessionTabs::new();
        for index in 0..SESSION_TAB_LIMIT {
            tabs.open("work", &format!("s{index}")).unwrap();
        }
        assert_eq!(
            tabs.open("work", "one-too-many"),
            Err(SessionTabError::Full)
        );
        assert_eq!(tabs.tabs_for("work").len(), SESSION_TAB_LIMIT);
        // Another profile still has room.
        tabs.open("home", "h1").unwrap();
        assert_eq!(tabs.active_for("home"), Some("h1"));
    }

    #[test]
    fn activate_only_accepts_open_tabs_of_the_same_profile() {
        let mut tabs = SessionTabs::new();
        tabs.open("work", "s1").unwrap();
        tabs.open("home", "h1").unwrap();
        assert!(tabs.activate("work", "s1"));
        assert!(
            !tabs.activate("work", "h1"),
            "h1 belongs to another profile"
        );
        assert!(!tabs.activate("work", "missing"));
        assert_eq!(tabs.active_for("work"), Some("s1"));
        assert_eq!(tabs.active_for("home"), Some("h1"));
    }

    #[test]
    fn closing_the_active_tab_moves_to_a_neighbour() {
        let mut tabs = SessionTabs::new();
        for id in ["a", "b", "c"] {
            tabs.open("work", id).unwrap();
        }
        assert!(tabs.activate("work", "b"));
        assert!(tabs.close("work", "b"));
        assert_eq!(tabs.active_for("work"), Some("a"), "left neighbour first");

        assert!(tabs.activate("work", "a"));
        assert!(tabs.close("work", "a"));
        assert_eq!(
            tabs.active_for("work"),
            Some("c"),
            "right neighbour when first"
        );

        assert!(tabs.close("work", "c"));
        assert_eq!(tabs.active_for("work"), None);
        assert!(tabs.tabs_for("work").is_empty());
    }

    #[test]
    fn closing_an_inactive_tab_keeps_the_active_one() {
        let mut tabs = SessionTabs::new();
        tabs.open("work", "a").unwrap();
        tabs.open("work", "b").unwrap();
        assert!(tabs.close("work", "a"));
        assert_eq!(tabs.active_for("work"), Some("b"));
        assert!(!tabs.close("work", "a"), "already closed");
    }

    #[test]
    fn closing_in_one_profile_does_not_change_another_profiles_active_tab() {
        let mut tabs = SessionTabs::new();
        tabs.open("work", "w1").unwrap();
        tabs.open("home", "h1").unwrap();
        tabs.open("home", "h2").unwrap();
        assert!(tabs.close("work", "w1"));
        assert_eq!(tabs.active_for("home"), Some("h2"));
        assert!(tabs.tabs_for("work").is_empty());
        assert_eq!(tabs.tabs_for("home").len(), 2);
    }
}
