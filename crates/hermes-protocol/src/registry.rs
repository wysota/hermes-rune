//! Registry of named, independent Hermes gateway connections.
//!
//! A profile (or any other caller-chosen key) owns its own [`GatewayClient`] and WebSocket
//! connection. Requests are routed by key, so concurrent profiles never share request ids, active
//! profile state or socket lifetime. Dropping or removing one entry closes only that connection.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;

use crate::client::{Connection, GatewayClient, Notice};
use crate::error::ProtocolError;
use crate::model::{CapabilitiesResult, ClientIdentity};

/// Metadata for one live connection in a [`ConnectionRegistry`]. Contains no credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionStatus {
    Ready,
    Closed,
}

#[derive(Debug, Clone)]
pub struct ConnectionInfo {
    pub key: String,
    pub profile: String,
    pub host: String,
    /// HTTP(S) origin for same-profile REST calls when the gateway exposed one (no credentials).
    pub origin: Option<String>,
    /// True when this entry has loopback local-gateway HTTP metadata for native REST/media calls.
    pub local_http_available: bool,
    /// True when the caller attached a retained imported remote session (reference only; no
    /// cookie/token/header material is stored or shown here).
    pub remote_session: bool,
    pub status: ConnectionStatus,
    pub capabilities: CapabilitiesResult,
    /// Monotonic identity of this socket registration. Replacing or redialling a key gets a new
    /// instance, letting callers discard queued notices from the previous socket.
    pub instance: u64,
}

#[derive(Debug, Clone)]
struct RouteIdentity {
    key: String,
    profile: String,
    instance: u64,
}

struct RegistryEntry {
    info: ConnectionInfo,
    /// Cloneable request handle; `Sync` and safe to share across threads.
    client: GatewayClient,
    /// Owns the socket thread and its notice receiver; removing the entry drops and joins it.
    owned: Mutex<Connection>,
    /// Current routing identity read by the notice bridge; updated by [`ConnectionRegistry::rekey`].
    identity: Arc<RwLock<RouteIdentity>>,
    status: Arc<RwLock<ConnectionStatus>>,
    /// Bridge forwarding this connection's notices into the shared routed stream.
    forwarder: Option<JoinHandle<()>>,
}

/// A gateway notice tagged with the connection key and profile that produced it.
///
/// Events and server → client requests from different sockets share one receiver but remain
/// attributable, so callers can update the matching profile workspace and reply through the
/// correct connection.
#[derive(Debug, Clone)]
pub struct RoutedNotice {
    pub key: String,
    pub profile: String,
    /// Registration instance from the emitting socket; compare with [`ConnectionInfo::instance`]
    /// to ignore notices still queued from a previous socket under the same key.
    pub instance: u64,
    pub notice: Notice,
}

/// Multiple independent gateway connections addressed by key (normally the active profile).
///
/// Each entry owns a distinct socket thread. Requests and server-request replies are routed to
/// the entry selected by key; closing one entry leaves all others connected.
pub struct ConnectionRegistry {
    entries: HashMap<String, RegistryEntry>,
    notice_tx: Option<Sender<RoutedNotice>>,
    next_instance: u64,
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
            notice_tx: None,
            next_instance: 1,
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
        self.entries.get(key).map(|entry| {
            let mut info = entry.info.clone();
            info.status = *entry
                .status
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            info
        })
    }

    /// Redial an existing key with the same profile, replacing its socket/instance.
    pub fn reconnect(
        &mut self,
        key: &str,
        target: crate::attach::GatewayTarget,
        identity: ClientIdentity,
    ) -> Result<ConnectionInfo, ProtocolError> {
        let profile = self
            .entries
            .get(key)
            .map(|entry| entry.info.profile.clone())
            .ok_or_else(|| ProtocolError::Config(format!("unknown gateway connection `{key}`")))?;
        self.connect(key, &profile, target, identity)
    }

    /// Mark whether a retained imported remote session is attached to this connection. Only the
    /// boolean reference is stored; cookies/tokens/headers stay in their existing in-memory owner.
    pub fn set_remote_session(&mut self, key: &str, present: bool) -> bool {
        let Some(entry) = self.entries.get_mut(key) else {
            return false;
        };
        entry.info.remote_session = present;
        true
    }

    /// Safe REST origin for the selected profile connection, if known.
    pub fn rest_origin(&self, key: &str) -> Option<&str> {
        self.entries.get(key)?.info.origin.as_deref()
    }

    /// True when this connection can route loopback native REST/media calls.
    pub fn has_local_http(&self, key: &str) -> bool {
        self.entries
            .get(key)
            .is_some_and(|entry| entry.info.local_http_available)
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
        let instance = self.next_instance;
        self.next_instance = self.next_instance.wrapping_add(1).max(1);
        let info = ConnectionInfo {
            key: key.clone(),
            profile,
            host: connection.target.display_host.clone(),
            origin: connection.target.origin.clone(),
            local_http_available: connection.target.local_http.is_some(),
            remote_session: false,
            status: ConnectionStatus::Ready,
            capabilities: connection.capabilities.clone(),
            instance,
        };
        let client = connection.client.clone();
        let mut connection = connection;
        let identity = Arc::new(RwLock::new(RouteIdentity {
            key: key.clone(),
            profile: info.profile.clone(),
            instance,
        }));
        let status = Arc::new(RwLock::new(ConnectionStatus::Ready));
        let notices = if self.notice_tx.is_some() {
            connection.take_notices()
        } else {
            None
        };
        let forwarder = match (&self.notice_tx, notices) {
            (Some(sender), Some(receiver)) => Some(spawn_notice_forwarder(
                identity.clone(),
                status.clone(),
                receiver,
                sender.clone(),
            )?),
            _ => None,
        };
        // Replacing a key closes the old socket and stops its bridge before installing the new
        // entry, so stale events cannot be attributed to the replacement connection.
        if let Some(old) = self.entries.remove(&key) {
            drop(old.owned);
            if let Some(handle) = old.forwarder {
                let _ = handle.join();
            }
        }
        self.entries.insert(
            key,
            RegistryEntry {
                info: info.clone(),
                client,
                owned: Mutex::new(connection),
                identity,
                status,
                forwarder,
            },
        );
        Ok(info)
    }

    /// Enable the shared routed notice stream and return its receiver. All existing connections
    /// are attached immediately and connections registered later attach automatically.
    ///
    /// Returns `None` when routing was already enabled; calling this more than once would detach
    /// the earlier receiver from future connections.
    pub fn route_notices(&mut self) -> Option<Receiver<RoutedNotice>> {
        if self.notice_tx.is_some() {
            return None;
        }
        let (sender, receiver) = channel();
        self.notice_tx = Some(sender.clone());
        for entry in self.entries.values_mut() {
            if entry.forwarder.is_some() {
                continue;
            }
            let notices = entry
                .owned
                .get_mut()
                .ok()
                .and_then(|connection| connection.take_notices());
            if let Some(notices) = notices {
                match spawn_notice_forwarder(
                    entry.identity.clone(),
                    entry.status.clone(),
                    notices,
                    sender.clone(),
                ) {
                    Ok(handle) => entry.forwarder = Some(handle),
                    Err(_) => {
                        // A forwarder can only fail here if the OS refuses a thread; keep the
                        // connection usable and report no routed notices for it rather than panic.
                    }
                }
            }
        }
        Some(receiver)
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

    /// Answer the server → client request carried by a routed notice through the connection
    /// that emitted it. Rejects a notice that is not a server request.
    pub fn answer_routed(&self, routed: &RoutedNotice, result: Value) -> Result<(), ProtocolError> {
        let Notice::ServerRequest { id, .. } = &routed.notice else {
            return Err(ProtocolError::Config(
                "routed notice is not a server request".to_owned(),
            ));
        };
        self.respond(&routed.key, id.clone(), result)
    }

    /// Reject the server → client request carried by a routed notice through the connection
    /// that emitted it.
    pub fn decline_routed(
        &self,
        routed: &RoutedNotice,
        code: i64,
        message: &str,
    ) -> Result<(), ProtocolError> {
        let Notice::ServerRequest { id, .. } = &routed.notice else {
            return Err(ProtocolError::Config(
                "routed notice is not a server request".to_owned(),
            ));
        };
        self.respond_error(&routed.key, id.clone(), code, message)
    }

    /// Move a connection to another key/profile without redialling (for example after switching
    /// the active Hermes profile on the same socket). Refuses to overwrite an existing key.
    pub fn rekey(&mut self, old_key: &str, new_key: &str, profile: &str) -> bool {
        let Ok(new_key) = normalize_key(new_key) else {
            return false;
        };
        if self.entries.contains_key(&new_key) {
            return false;
        }
        let Some(mut entry) = self.entries.remove(old_key) else {
            return false;
        };
        let profile = normalize_profile(profile);
        entry.info.key = new_key.clone();
        entry.info.profile = profile.clone();
        entry.client.set_profile(Some(profile.as_str()));
        {
            let mut identity = entry
                .identity
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            identity.key = new_key.clone();
            identity.profile = profile;
        }
        self.entries.insert(new_key, entry);
        true
    }

    /// Close and remove one connection. Other connections keep running.
    pub fn remove(&mut self, key: &str) -> bool {
        let Some(entry) = self.entries.remove(key) else {
            return false;
        };
        drop(entry.owned);
        if let Some(handle) = entry.forwarder {
            let _ = handle.join();
        }
        true
    }

    /// Close every connection and empty the registry.
    pub fn clear(&mut self) {
        let entries: Vec<RegistryEntry> = self.entries.drain().map(|(_, entry)| entry).collect();
        for entry in entries {
            drop(entry.owned);
            if let Some(handle) = entry.forwarder {
                let _ = handle.join();
            }
        }
    }

    fn entry(&self, key: &str) -> Result<&RegistryEntry, ProtocolError> {
        self.entries
            .get(key)
            .ok_or_else(|| ProtocolError::Config(format!("unknown gateway connection `{key}`")))
    }
}

impl Drop for ConnectionRegistry {
    fn drop(&mut self) {
        self.clear();
    }
}

fn spawn_notice_forwarder(
    identity: Arc<RwLock<RouteIdentity>>,
    status: Arc<RwLock<ConnectionStatus>>,
    notices: Receiver<Notice>,
    sender: Sender<RoutedNotice>,
) -> Result<JoinHandle<()>, ProtocolError> {
    std::thread::Builder::new()
        .name("hermes-notice-route".to_owned())
        .spawn(move || {
            for notice in notices {
                if matches!(notice, Notice::Closed { .. }) {
                    *status
                        .write()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                        ConnectionStatus::Closed;
                }
                let identity = identity
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                if sender
                    .send(RoutedNotice {
                        key: identity.key,
                        profile: identity.profile,
                        instance: identity.instance,
                        notice,
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .map_err(|error| {
            ProtocolError::Transport(format!("could not spawn notice router: {error}"))
        })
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
