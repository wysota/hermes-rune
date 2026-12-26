//! The desktop side of the `device.*` server requests (HER-296): each agent's consent setting, the
//! grant table, and `device.exec` validation. It mirrors Hermes Desktop's authority
//! (`electron/user-device/authority.ts`): a grant is always a `session` grant with a 12-hour
//! lifetime, bound to the chat it was minted for, and dropped when the setting changes or the
//! app restarts. Nothing here runs a command; `device_exec` does that.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};

/// The `device.*` requests the desktop answers once the consent card and executor are wired.
pub const DEVICE_SERVER_REQUESTS: &[&str] = &[
    "device.authorize",
    "device.exec",
    "device.cancel",
    "device.release",
];

/// Lifetime of a session grant (Desktop's `GRANT_TTL_S`).
pub const GRANT_TTL: Duration = Duration::from_secs(12 * 60 * 60);
/// `timeout_s` when the request names none (Desktop's `DEFAULT_TIMEOUT_S`).
pub const DEFAULT_TIMEOUT_S: u64 = 180;
/// Largest `timeout_s` a request may name (Desktop's `MAX_TIMEOUT_S`).
pub const MAX_TIMEOUT_S: u64 = 24 * 60 * 60;

/// An agent's saved setting for this computer. `Unset` is the default: the first
/// `device.authorize` asks the user with a consent card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentMode {
    Unset,
    On,
    Off,
}

impl ConsentMode {
    /// Parses a saved value (`unset`, `on`, `off`). Anything else is not a setting.
    pub fn from_saved(value: &str) -> Option<Self> {
        match value {
            "unset" => Some(Self::Unset),
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unset => "unset",
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

/// Why a `device.*` request was refused. The code is the one the gateway expects back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceRefusal {
    /// The request names another install's device id (4404).
    AnotherDevice,
    /// A field is missing or malformed; only the field name is reported, never its value (4001).
    Malformed(String),
    /// The grant is unknown, expired, released or for another chat (4403).
    Refused(&'static str),
}

impl DeviceRefusal {
    pub fn code(&self) -> i64 {
        match self {
            Self::AnotherDevice => 4404,
            Self::Malformed(_) => 4001,
            Self::Refused(_) => 4403,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::AnotherDevice => "request is for another device".to_owned(),
            Self::Malformed(field) => format!("malformed device request: {field}"),
            Self::Refused(reason) => (*reason).to_owned(),
        }
    }
}

struct Grant {
    session_id: String,
    expires_at: Instant,
}

/// The grants minted by this desktop, keyed by their token. Each is bound to one chat session.
pub struct DeviceGrants {
    device_id: String,
    grants: HashMap<String, Grant>,
}

impl DeviceGrants {
    pub fn new(device_id: &str) -> Self {
        Self {
            device_id: device_id.to_owned(),
            grants: HashMap::new(),
        }
    }

    /// Declines a request for another install. A missing `device_id` is malformed.
    pub fn check_device(&self, params: &Value) -> Result<(), DeviceRefusal> {
        match params.get("device_id").and_then(Value::as_str) {
            Some(id) if id == self.device_id => Ok(()),
            Some(_) => Err(DeviceRefusal::AnotherDevice),
            None => Err(DeviceRefusal::Malformed("device_id".to_owned())),
        }
    }

    /// The `device.authorize` answer. `Off` is refused; `Unset` is refused unless the user just
    /// allowed it on the consent card (`consented`); `On` mints a grant at once.
    pub fn authorize(
        &mut self,
        mode: ConsentMode,
        consented: bool,
        session_id: &str,
        now: Instant,
    ) -> Value {
        match mode {
            ConsentMode::Off => json!({"denied": true, "reason": "off"}),
            ConsentMode::Unset if !consented => {
                json!({"denied": true, "reason": "not allowed yet"})
            }
            ConsentMode::Unset | ConsentMode::On => {
                let grant = self.mint(session_id, now);
                json!({
                    "grant": grant,
                    "scope": "session",
                    "expires_in_s": GRANT_TTL.as_secs(),
                })
            }
        }
    }

    /// Checks a grant before `device.exec` runs. It must exist, be for `session_id`, and not be
    /// expired.
    pub fn check_exec(
        &self,
        grant: &str,
        session_id: &str,
        now: Instant,
    ) -> Result<(), DeviceRefusal> {
        let entry = self
            .grants
            .get(grant)
            .ok_or(DeviceRefusal::Refused("the grant is unknown"))?;
        if entry.session_id != session_id {
            return Err(DeviceRefusal::Refused("the grant is for another chat"));
        }
        if now >= entry.expires_at {
            return Err(DeviceRefusal::Refused("the grant expired"));
        }
        Ok(())
    }

    /// `device.release`: forget a grant. Returns whether it existed.
    pub fn release(&mut self, grant: &str) -> bool {
        self.grants.remove(grant).is_some()
    }

    /// Drops every grant, as when the user changes the setting or the app restarts.
    pub fn revoke_all(&mut self) {
        self.grants.clear();
    }

    fn mint(&mut self, session_id: &str, now: Instant) -> String {
        let mut bytes = [0_u8; 24];
        SystemRandom::new()
            .fill(&mut bytes)
            .expect("the system random source is available");
        let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        self.grants.insert(
            token.clone(),
            Grant {
                session_id: session_id.to_owned(),
                expires_at: now + GRANT_TTL,
            },
        );
        token
    }
}

/// Validated `device.exec` params.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceExecParams {
    pub exec_id: String,
    pub grant: String,
    pub command: String,
    pub login: bool,
    pub timeout_s: u64,
    pub stdin: Option<String>,
    pub cwd: Option<String>,
}

/// Parses and validates `device.exec` params. Only field names appear in refusals, never values.
pub fn parse_exec_params(params: &Value) -> Result<DeviceExecParams, DeviceRefusal> {
    let text = |key: &str, max: usize| -> Result<String, DeviceRefusal> {
        let value = params
            .get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| DeviceRefusal::Malformed(key.to_owned()))?;
        if value.len() > max {
            return Err(DeviceRefusal::Malformed(key.to_owned()));
        }
        Ok(value.to_owned())
    };
    let exec_id = text("exec_id", 64)?;
    if exec_id.trim().is_empty() {
        return Err(DeviceRefusal::Malformed("exec_id".to_owned()));
    }
    let grant = text("grant", 200)?;
    let command = text("command", usize::MAX)?;
    let timeout_s = match params.get("timeout_s") {
        None | Some(Value::Null) => DEFAULT_TIMEOUT_S,
        Some(value) => value
            .as_u64()
            .filter(|seconds| (1..=MAX_TIMEOUT_S).contains(seconds))
            .ok_or_else(|| DeviceRefusal::Malformed("timeout_s".to_owned()))?,
    };
    let optional = |key: &str, max: usize| -> Result<Option<String>, DeviceRefusal> {
        match params.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(_) => text(key, max).map(Some),
        }
    };
    Ok(DeviceExecParams {
        exec_id,
        grant,
        command,
        login: params
            .get("login")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        timeout_s,
        stdin: optional("stdin", usize::MAX)?,
        cwd: optional("cwd", 4096)?,
    })
}

/// The facts this computer declares to the gateway (the original's `UserDeviceDescriptor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceHost {
    pub device_id: String,
    pub os: &'static str,
    pub os_version: String,
    pub arch: String,
    pub hostname: String,
    pub username: String,
    pub home: String,
    /// The shell `device.exec` runs, or `None` when there is none (Windows without Git Bash).
    pub shell: Option<String>,
    pub temp_dir: String,
}

/// A new install id: 32 random hex digits (the gateway accepts 8 to 64 of `[A-Za-z0-9_-]`).
pub fn new_device_id() -> String {
    let mut bytes = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("the system random source is available");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// This computer's host name, or `unknown` when none can be read.
pub fn local_hostname() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|name| !name.is_empty())
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

/// Gathers this computer's facts. Runs commands (`sw_vers`) on macOS, so call it off the UI thread.
pub fn probe_host(device_id: &str, shell: Option<&std::path::Path>) -> DeviceHost {
    let os = match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        _ => "linux",
    };
    let env = |key: &str| std::env::var(key).ok().filter(|value| !value.is_empty());
    let os_version = match os {
        "macos" => std::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .map(|version| format!("macOS {}", version.trim()))
            .unwrap_or_else(|| "macOS".to_owned()),
        "windows" => "Windows".to_owned(),
        _ => std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|text| {
                text.lines()
                    .find_map(|line| line.strip_prefix("PRETTY_NAME="))
                    .map(|name| name.trim_matches('"').to_owned())
            })
            .unwrap_or_else(|| "Linux".to_owned()),
    };
    DeviceHost {
        device_id: device_id.to_owned(),
        os,
        os_version,
        arch: std::env::consts::ARCH.to_owned(),
        hostname: local_hostname(),
        username: env("USER")
            .or_else(|| env("USERNAME"))
            .unwrap_or_else(|| "unknown".to_owned()),
        home: env("HOME")
            .or_else(|| env("USERPROFILE"))
            .unwrap_or_default(),
        shell: shell.map(|path| format!("bash ({})", path.display())),
        temp_dir: std::env::temp_dir().to_string_lossy().into_owned(),
    }
}

/// The `device` declaration `client.capabilities` carries while the setting is on (the original's
/// `always` declaration): the host facts, this connection's id, and the profiles set to Off.
pub fn declaration(host: &DeviceHost, connection_id: &str, off_profiles: &[String]) -> Value {
    json!({
        "device_id": host.device_id,
        "mode": "always",
        "os": host.os,
        "os_version": host.os_version,
        "arch": host.arch,
        "hostname": host.hostname,
        "username": host.username,
        "home": host.home,
        "shell": host.shell.clone().unwrap_or_default(),
        "shell_available": host.shell.is_some(),
        "cwd": host.home,
        "temp_dir": host.temp_dir,
        "computer_use": false,
        "app_version": env!("CARGO_PKG_VERSION"),
        "connection_id": connection_id,
        "off_profiles": off_profiles,
    })
}

/// The declaration that withdraws this computer from the connection.
pub fn off_declaration(device_id: &str, connection_id: &str) -> Value {
    json!({"mode": "off", "device_id": device_id, "connection_id": connection_id})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_declaration_carries_the_host_facts_and_the_off_profiles() {
        let host = DeviceHost {
            device_id: new_device_id(),
            os: "linux",
            os_version: "Ubuntu 24.04".to_owned(),
            arch: "x86_64".to_owned(),
            hostname: "box".to_owned(),
            username: "tek".to_owned(),
            home: "/home/tek".to_owned(),
            shell: Some("bash (/usr/bin/bash)".to_owned()),
            temp_dir: "/tmp".to_owned(),
        };
        let decl = declaration(&host, "local", &["work".to_owned()]);
        assert_eq!(decl["mode"], json!("always"));
        assert_eq!(decl["shell_available"], json!(true));
        assert_eq!(decl["cwd"], json!("/home/tek"));
        assert_eq!(decl["connection_id"], json!("local"));
        assert_eq!(decl["off_profiles"], json!(["work"]));
        assert_eq!(decl["device_id"].as_str().map(str::len), Some(32));
    }

    #[test]
    fn a_host_without_a_shell_says_so_and_the_withdrawal_names_the_device() {
        let host = probe_host(&new_device_id(), None);
        assert!(host.shell.is_none());
        let decl = declaration(&host, "local", &[]);
        assert_eq!(decl["shell_available"], json!(false));
        assert_eq!(decl["shell"], json!(""));
        let off = off_declaration("dev-1234567", "local");
        assert_eq!(
            off,
            json!({"mode": "off", "device_id": "dev-1234567", "connection_id": "local"})
        );
    }

    #[test]
    fn device_ids_are_distinct_and_within_the_gateway_pattern() {
        let a = new_device_id();
        let b = new_device_id();
        assert_ne!(a, b);
        assert!(a.len() >= 8 && a.len() <= 64);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    fn grants() -> DeviceGrants {
        DeviceGrants::new("dev-local-123")
    }

    #[test]
    fn a_request_for_another_install_is_declined_as_4404() {
        let table = grants();
        let refusal = table
            .check_device(&json!({"device_id": "dev-other-999"}))
            .unwrap_err();
        assert_eq!(refusal, DeviceRefusal::AnotherDevice);
        assert_eq!(refusal.code(), 4404);
        assert!(
            table
                .check_device(&json!({"device_id": "dev-local-123"}))
                .is_ok()
        );
        assert_eq!(
            table.check_device(&json!({})).unwrap_err(),
            DeviceRefusal::Malformed("device_id".to_owned())
        );
    }

    #[test]
    fn consent_modes_round_trip_and_reject_the_old_names() {
        for mode in [ConsentMode::Unset, ConsentMode::On, ConsentMode::Off] {
            assert_eq!(ConsentMode::from_saved(mode.as_str()), Some(mode));
        }
        assert_eq!(ConsentMode::from_saved("always"), None);
        assert_eq!(ConsentMode::from_saved("ask"), None);
    }

    #[test]
    fn off_is_refused_and_unset_is_refused_until_the_user_allows() {
        let mut table = grants();
        let now = Instant::now();
        let off = table.authorize(ConsentMode::Off, true, "s1", now);
        assert_eq!(off["denied"], json!(true));
        assert_eq!(off["reason"], json!("off"));
        assert!(off.get("grant").is_none());

        let unset = table.authorize(ConsentMode::Unset, false, "s1", now);
        assert_eq!(unset["reason"], json!("not allowed yet"));
        assert!(unset.get("grant").is_none());

        let allowed = table.authorize(ConsentMode::Unset, true, "s1", now);
        assert!(allowed.get("grant").and_then(Value::as_str).is_some());
    }

    #[test]
    fn an_on_agent_gets_a_session_grant_that_lasts_twelve_hours() {
        let mut table = grants();
        let now = Instant::now();
        let answer = table.authorize(ConsentMode::On, false, "s1", now);
        assert_eq!(answer["scope"], json!("session"));
        assert_eq!(answer["expires_in_s"], json!(12 * 60 * 60));
        let grant = answer["grant"].as_str().unwrap().to_owned();
        assert_eq!(grant.len(), 48, "24 random bytes in hex");
        assert!(table.check_exec(&grant, "s1", now).is_ok());
        let just_before = now + GRANT_TTL - Duration::from_secs(1);
        assert!(table.check_exec(&grant, "s1", just_before).is_ok());
        assert_eq!(
            table.check_exec(&grant, "s1", now + GRANT_TTL).unwrap_err(),
            DeviceRefusal::Refused("the grant expired")
        );
    }

    #[test]
    fn a_grant_is_bound_to_its_chat() {
        let mut table = grants();
        let now = Instant::now();
        let grant = table.authorize(ConsentMode::On, false, "s1", now)["grant"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            table.check_exec(&grant, "s2", now).unwrap_err(),
            DeviceRefusal::Refused("the grant is for another chat")
        );
    }

    #[test]
    fn an_unknown_grant_is_refused_as_4403_and_release_forgets_one() {
        let mut table = grants();
        let now = Instant::now();
        let refusal = table.check_exec("grant-404", "s1", now).unwrap_err();
        assert_eq!(refusal.code(), 4403);
        assert!(!table.release("grant-404"));

        let grant = table.authorize(ConsentMode::On, false, "s1", now)["grant"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(table.release(&grant));
        assert!(table.check_exec(&grant, "s1", now).is_err());
    }

    #[test]
    fn revoking_all_grants_refuses_every_later_exec() {
        let mut table = grants();
        let now = Instant::now();
        let grant = table.authorize(ConsentMode::On, false, "s1", now)["grant"]
            .as_str()
            .unwrap()
            .to_owned();
        table.revoke_all();
        assert!(table.check_exec(&grant, "s1", now).is_err());
    }

    #[test]
    fn exec_params_are_validated_with_safe_defaults() {
        let parsed = parse_exec_params(&json!({
            "device_id": "dev-local-123",
            "exec_id": "exec-1",
            "grant": "grant-1",
            "command": "ls -la",
        }))
        .unwrap();
        assert_eq!(parsed.timeout_s, 180);
        assert!(!parsed.login);
        assert_eq!(parsed.stdin, None);
        assert_eq!(parsed.cwd, None);

        let explicit = parse_exec_params(&json!({
            "exec_id": "exec-2", "grant": "grant-1", "command": "pwd",
            "login": true, "timeout_s": 30, "cwd": "/home/tek", "stdin": "x",
        }))
        .unwrap();
        assert!(explicit.login);
        assert_eq!(explicit.timeout_s, 30);
        assert_eq!(explicit.cwd.as_deref(), Some("/home/tek"));
        assert_eq!(explicit.stdin.as_deref(), Some("x"));
    }

    #[test]
    fn exec_params_reject_bad_ids_and_timeouts_naming_only_the_field() {
        let blank_exec = json!({"exec_id": "  ", "grant": "g", "command": "ls"});
        assert_eq!(
            parse_exec_params(&blank_exec).unwrap_err(),
            DeviceRefusal::Malformed("exec_id".to_owned())
        );
        let zero_timeout = json!({"exec_id": "e", "grant": "g", "command": "ls", "timeout_s": 0});
        assert_eq!(
            parse_exec_params(&zero_timeout).unwrap_err(),
            DeviceRefusal::Malformed("timeout_s".to_owned())
        );
        let too_long = json!({"exec_id": "e", "grant": "g", "command": "ls", "timeout_s": 86_401});
        assert!(parse_exec_params(&too_long).is_err());
        let missing_command = json!({"exec_id": "e", "grant": "g"});
        let refusal = parse_exec_params(&missing_command).unwrap_err();
        assert_eq!(refusal.message(), "malformed device request: command");
    }

    #[test]
    fn the_device_methods_list_is_the_four_contract_requests() {
        assert_eq!(DEVICE_SERVER_REQUESTS.len(), 4);
        assert!(
            DEVICE_SERVER_REQUESTS
                .iter()
                .all(|m| m.starts_with("device."))
        );
    }
}
