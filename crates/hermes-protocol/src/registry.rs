//! Registry of named, independent Hermes gateway connections.
//!
//! A profile (or any other caller-chosen key) owns its own [`GatewayClient`] and WebSocket
//! connection. Requests are routed by key, so concurrent profiles never share request ids, active
//! profile state or socket lifetime. Dropping or removing one entry closes only that connection.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use serde_json::Value;

use crate::client::{Connection, GatewayClient, Notice};
use crate::error::ProtocolError;
use crate::model::{CapabilitiesResult, ClientIdentity};

/// Metadata for one live connection in a [`ConnectionRegistry`]. Contains no credentials.
#[derive(Debug, Clone)]
pub struct ConnectionInfo {
    pub key: String,
    pub profile: String,
    pub host: String,
    pub capabilities: CapabilitiesResult,
}

struct RegistryEntry {
    info: ConnectionInfo,
    /// Cloneable request handle; `Sync` and safe to share across threads.
    client: GatewayClient,
    /// Owns the socket thread and its notice receiver; removing the entry drops and joins it.
    owned: Mutex<Connection>,
}

/// Multiple independent gateway connections addressed by key (normally the active profile).
///
/// Each entry owns a distinct socket thread. Requests and server-request replies are routed to
/// the entry selected by key; closing one entry leaves all others connected.
pub struct ConnectionRegistry {
    entries: HashMap<String, RegistryEntry>,
}

impl Default for ConnectionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectionRegistry {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    /// Keys of all live connections, sorted for deterministic UI/test snapshots.
    pub fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.entries.keys().cloned().collect();
        keys.sort();
        keys
    }

    pub fn info(&self, key: &str) -> Option<ConnectionInfo> {
        self.entries.get(key).map(|entry| entry.info.clone())
    }

    /// Dial `target` into its own socket and register it under `key`. `profile` becomes that
    /// connection's default profile for profile-scoped RPC methods. Replacing an existing key
    /// closes the previous connection only after the new one has completed its handshake.
    pub fn connect(
        &mut self,
        key: &str,
        profile: &str,
        target: crate::attach::GatewayTarget,
        identity: ClientIdentity,
    ) -> Result<ConnectionInfo, ProtocolError> {
        let key = normalize_key(key)?;
        let profile = normalize_profile(profile);
        let connection = GatewayClient::connect(target, identity)?;
        connection.client.set_profile(Some(profile.as_str()));
        self.register(key, profile, connection)
    }

    /// Register an already established connection. Mostly useful to embed callers that built
    /// the connection separately (for example to reuse an imported remote session).
    pub fn register(
        &mut self,
        key: String,
        profile: String,
        connection: Connection,
    ) -> Result<ConnectionInfo, ProtocolError> {
        let key = normalize_key(&key)?;
        let profile = normalize_profile(&profile);
        connection.client.set_profile(Some(profile.as_str()));
        let info = ConnectionInfo {
            key: key.clone(),
            profile,
            host: connection.target.display_host.clone(),
            capabilities: connection.capabilities.clone(),
        };
        let client = connection.client.clone();
        self.entries.insert(
            key,
            RegistryEntry {
                info: info.clone(),
                client,
                owned: Mutex::new(connection),
            },
        );
        Ok(info)
    }

    /// A cloneable handle to the connection's client. Requests sent through it still go to this
    /// entry's socket, but callers that need routing guarantees should prefer the registry methods.
    pub fn client(&self, key: &str) -> Option<GatewayClient> {
        self.entries.get(key).map(|entry| entry.client.clone())
    }

    /// Move the connection's notice receiver to a caller-managed bridge. Can be taken once per
    /// connection.
    pub fn take_notices(&mut self, key: &str) -> Option<Receiver<Notice>> {
        self.entries
            .get_mut(key)?
            .owned
            .get_mut()
            .ok()?
            .take_notices()
    }

    /// Route one ordinary JSON-RPC request to the connection registered under `key`.
    pub fn request(&self, key: &str, method: &str, params: Value) -> Result<Value, ProtocolError> {
        let entry = self.entry(key)?;
        entry.client.request(method, params)
    }

    /// Route a request with an explicit profile override on the selected connection.
    pub fn request_for_profile(
        &self,
        key: &str,
        profile: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, ProtocolError> {
        let entry = self.entry(key)?;
        entry.client.request_for_profile(profile, method, params)
    }

    pub fn request_with_timeout(
        &self,
        key: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ProtocolError> {
        let entry = self.entry(key)?;
        entry.client.request_with_timeout(method, params, timeout)
    }

    /// Answer a server → client request on the selected connection.
    pub fn respond(&self, key: &str, id: Value, result: Value) -> Result<(), ProtocolError> {
        let entry = self.entry(key)?;
        entry.client.respond(id, result)
    }

    /// Reject a server → client request on the selected connection.
    pub fn respond_error(
        &self,
        key: &str,
        id: Value,
        code: i64,
        message: &str,
    ) -> Result<(), ProtocolError> {
        let entry = self.entry(key)?;
        entry.client.respond_error(id, code, message)
    }

    /// Close and remove one connection. Other connections keep running.
    pub fn remove(&mut self, key: &str) -> bool {
        self.entries.remove(key).is_some()
    }

    /// Close every connection and empty the registry.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn entry(&self, key: &str) -> Result<&RegistryEntry, ProtocolError> {
        self.entries
            .get(key)
            .ok_or_else(|| ProtocolError::Config(format!("unknown gateway connection `{key}`")))
    }
}

fn normalize_key(key: &str) -> Result<String, ProtocolError> {
    let key = key.trim();
    if key.is_empty() {
        return Err(ProtocolError::Config(
            "gateway connection key must not be empty".to_owned(),
        ));
    }
    Ok(key.to_owned())
}

fn normalize_profile(profile: &str) -> String {
    let profile = profile.trim();
    if profile.is_empty() {
        "default".to_owned()
    } else {
        profile.to_owned()
    }
}
