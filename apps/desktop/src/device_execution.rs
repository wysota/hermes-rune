//! "Execution on this computer" (HER-296): the desktop's side of the gateway's `device.*` requests.
//!
//! What lives here: each agent's saved setting (`unset` until the user answers, then `on` or
//! `off`), the grants minted for chats, the consent cards waiting for an answer, and the running
//! `device.exec` scripts that `device.cancel` can stop. The protocol rules live in
//! `hermes_protocol::user_device` and the runner in `hermes_protocol::device_exec`; this module
//! joins them to the app's state. Nothing here is persisted except the device id and the saved
//! settings, which go to `preferences.json`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use hermes_protocol::device_exec::{self, ExecOutcome, ExecSpec};
use hermes_protocol::user_device::{ConsentMode, DeviceGrants, new_device_id, parse_exec_params};
use serde_json::{Value, json};

use crate::preferences::DeviceExecutionPrefs;

/// The connection id this window declares. Rune holds one gateway connection per window.
pub const LOCAL_CONNECTION: &str = "local";

/// The methods this module answers.
pub const DEVICE_METHODS: &[&str] = &[
    "device.authorize",
    "device.exec",
    "device.cancel",
    "device.release",
];

pub fn is_device_method(method: &str) -> bool {
    DEVICE_METHODS.contains(&method)
}

/// A consent card waiting for the user's answer about one agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingConsent {
    pub agent_key: String,
    pub profile: String,
    pub session_id: String,
    pub tool: String,
    pub summary: String,
    /// Every `device.authorize` request (id and its chat) that waits on this answer.
    pub waiting: Vec<(Value, String)>,
}

/// Desktop-side state for `device.*`.
pub struct DeviceExecution {
    pub device_id: String,
    /// The saved setting per agent key. An agent with no entry is `unset`.
    pub agents: BTreeMap<String, ConsentMode>,
    pub grants: DeviceGrants,
    pub consents: Vec<PendingConsent>,
    /// Cancel flags of the scripts running now, by `exec_id`.
    pub running: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    /// The host label shown on consent cards: this computer's host name.
    pub machine_label: String,
    /// Every answer sent, for tests that have no connection to send it on.
    #[cfg(test)]
    pub replies: Vec<(Value, Value)>,
}

/// The key a setting is saved under: the JSON pair `[connection, profile]`.
pub fn agent_key(profile: &str) -> String {
    json!([LOCAL_CONNECTION, profile]).to_string()
}

fn profile_of(params: &Value) -> String {
    params
        .get("profile")
        .and_then(Value::as_str)
        .filter(|profile| !profile.is_empty())
        .unwrap_or("default")
        .to_owned()
}

impl DeviceExecution {
    /// Starts from the saved settings. A missing device id is generated and kept.
    pub fn from_prefs(prefs: &DeviceExecutionPrefs) -> Self {
        let device_id = if prefs.device_id.len() >= 8 {
            prefs.device_id.clone()
        } else {
            new_device_id()
        };
        let agents = prefs
            .agents
            .iter()
            .filter_map(|(key, value)| Some((key.clone(), ConsentMode::from_saved(value)?)))
            .collect();
        Self {
            grants: DeviceGrants::new(&device_id),
            device_id,
            agents,
            consents: Vec::new(),
            running: Arc::new(Mutex::new(HashMap::new())),
            machine_label: hermes_protocol::user_device::local_hostname(),
            #[cfg(test)]
            replies: Vec::new(),
        }
    }

    pub fn to_prefs(&self) -> DeviceExecutionPrefs {
        DeviceExecutionPrefs {
            device_id: self.device_id.clone(),
            agents: self
                .agents
                .iter()
                .map(|(key, mode)| (key.clone(), mode.as_str().to_owned()))
                .collect(),
        }
    }

    pub fn mode_for(&self, profile: &str) -> ConsentMode {
        self.agents
            .get(&agent_key(profile))
            .copied()
            .unwrap_or(ConsentMode::Unset)
    }

    /// Saves an agent's setting. Every grant is dropped, as the original does when a setting
    /// changes, so the next `device.exec` needs a fresh `device.authorize`.
    pub fn set_mode(&mut self, profile: &str, mode: ConsentMode) {
        self.agents.insert(agent_key(profile), mode);
        self.grants.revoke_all();
    }

    /// The profiles of this connection whose setting is Off.
    pub fn off_profiles(&self) -> Vec<String> {
        self.agents
            .iter()
            .filter(|(_, mode)| **mode == ConsentMode::Off)
            .filter_map(|(key, _)| {
                let (connection, profile) = serde_json::from_str::<(String, String)>(key).ok()?;
                (connection == LOCAL_CONNECTION).then_some(profile)
            })
            .collect()
    }

    /// Adds a `device.authorize` to the consent card for its agent, opening one if none is waiting.
    pub fn park_consent(
        &mut self,
        id: Value,
        profile: &str,
        session_id: &str,
        tool: &str,
        summary: &str,
    ) -> bool {
        let key = agent_key(profile);
        if let Some(card) = self.consents.iter_mut().find(|card| card.agent_key == key) {
            card.waiting.push((id, session_id.to_owned()));
            return false;
        }
        self.consents.push(PendingConsent {
            agent_key: key,
            profile: profile.to_owned(),
            session_id: session_id.to_owned(),
            tool: tool.to_owned(),
            summary: summary.to_owned(),
            waiting: vec![(id, session_id.to_owned())],
        });
        true
    }

    /// Takes the card for `agent_key` after the user answered it.
    pub fn take_consent(&mut self, agent_key: &str) -> Option<PendingConsent> {
        let index = self
            .consents
            .iter()
            .position(|card| card.agent_key == agent_key)?;
        Some(self.consents.remove(index))
    }

    /// The `device.authorize` answer for a request, given the agent's setting.
    pub fn authorize(&mut self, profile: &str, session_id: &str, consented: bool) -> Value {
        let mode = self.mode_for(profile);
        self.grants
            .authorize(mode, consented, session_id, Instant::now())
    }
}

/// The profile a `device.*` request names (`default` when it names none).
pub fn request_profile(params: &Value) -> String {
    profile_of(params)
}

/// The shell `device.exec` runs, or the refusal the agent is shown.
pub fn shell() -> Result<PathBuf, &'static str> {
    device_exec::resolve_shell()
}

/// The operating system's name as the settings page shows it.
pub fn os_label() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        _ => "This computer",
    }
}

/// The shell `device.exec` runs, by name, or `None` when there is none.
pub fn shell_label() -> Option<&'static str> {
    shell()
        .ok()
        .map(|_| if cfg!(windows) { "Git Bash" } else { "bash" })
}

/// Runs a `device.exec` script to completion (blocking; call from a worker thread). The flag
/// stays registered in `running` until this returns, so `device.cancel` can reach it.
pub fn run_exec(
    running: &Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    exec_id: &str,
    shell: &Path,
    spec: ExecSpec<'_>,
    cancel: &AtomicBool,
) -> std::io::Result<ExecOutcome> {
    let outcome = device_exec::run(shell, spec, cancel);
    if let Ok(mut map) = running.lock() {
        map.remove(exec_id);
    }
    outcome
}

/// Validates `device.exec` params. Returns the refusal code and message on failure.
pub fn validate_exec(
    params: &Value,
) -> Result<hermes_protocol::user_device::DeviceExecParams, (i64, String)> {
    parse_exec_params(params).map_err(|refusal| (refusal.code(), refusal.message()))
}

/// Shape of the `device.exec` answer.
pub fn exec_result(outcome: &ExecOutcome) -> Value {
    json!({
        "output": outcome.output,
        "exit_code": outcome.exit_code,
        "truncated": outcome.truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> DeviceExecution {
        DeviceExecution::from_prefs(&DeviceExecutionPrefs::default())
    }

    #[test]
    fn an_agent_without_a_setting_is_unset_and_settings_round_trip() {
        let mut device = fresh();
        assert_eq!(device.mode_for("default"), ConsentMode::Unset);
        device.set_mode("work", ConsentMode::Off);
        let prefs = device.to_prefs();
        assert_eq!(
            prefs.agents.get(&agent_key("work")).map(String::as_str),
            Some("off")
        );
        let again = DeviceExecution::from_prefs(&prefs);
        assert_eq!(again.mode_for("work"), ConsentMode::Off);
        assert_eq!(again.device_id, device.device_id);
    }

    #[test]
    fn a_missing_device_id_is_generated_and_kept() {
        let device = fresh();
        assert!(device.device_id.len() >= 8);
        assert_eq!(device.to_prefs().device_id, device.device_id);
    }

    #[test]
    fn requests_for_one_agent_share_a_single_card() {
        let mut device = fresh();
        assert!(device.park_consent(json!("r1"), "default", "s1", "terminal", "ls"));
        assert!(!device.park_consent(json!("r2"), "default", "s1", "terminal", "pwd"));
        assert_eq!(device.consents.len(), 1);
        assert_eq!(device.consents[0].waiting.len(), 2);
        let card = device.take_consent(&agent_key("default")).unwrap();
        assert_eq!(card.waiting[1].0, json!("r2"));
        assert!(device.consents.is_empty());
    }

    #[test]
    fn a_declaration_lists_only_local_profiles_set_to_off() {
        let mut device = fresh();
        device.set_mode("work", ConsentMode::Off);
        device.set_mode("default", ConsentMode::On);
        let host = hermes_protocol::user_device::probe_host(&device.device_id, None);
        let decl = hermes_protocol::user_device::declaration(
            &host,
            LOCAL_CONNECTION,
            &device.off_profiles(),
        );
        assert_eq!(decl["mode"], json!("always"));
        assert_eq!(decl["off_profiles"], json!(["work"]));
        assert_eq!(decl["connection_id"], json!(LOCAL_CONNECTION));
    }

    #[test]
    fn a_setting_change_drops_the_grants() {
        let mut device = fresh();
        let grant = device.authorize("default", "s1", true)["grant"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            device
                .grants
                .check_exec(&grant, "s1", Instant::now())
                .is_ok()
        );
        device.set_mode("default", ConsentMode::Off);
        assert!(
            device
                .grants
                .check_exec(&grant, "s1", Instant::now())
                .is_err()
        );
    }
}
