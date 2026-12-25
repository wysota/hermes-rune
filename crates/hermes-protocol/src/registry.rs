//! Registry of named, independent Hermes gateway connections.
//!
//! A profile (or any other caller-chosen key) owns its own [`GatewayClient`] and WebSocket
//! connection. Requests are routed by key, so concurrent profiles never share request ids, active
//! profile state or socket lifetime. Dropping or removing one entry closes only that connection.

use std::collections::HashMap;
use std::fmt;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;

use crate::attach::{Endpoint, LocalGatewayAccess};
use crate::auth::{
    RemoteSession, list_local_gateway_sessions, list_remote_sessions_for_profile_with_headers,
    profile_rest_request, read_gateway_media_for, search_gateway_sessions,
};
use crate::client::{Connection, GatewayClient, Notice};
use crate::error::ProtocolError;
use crate::model::{CapabilitiesResult, ClientIdentity, PaginatedSessions, SessionSearchResult};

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

/// Routing context for one profile connection: the safe origin, loopback local HTTP metadata,
/// an optional in-memory `RemoteSession` reference (never serialized; redacted in `Debug`) and
/// the endpoint used for REST/media calls. Callers obtain it by profile key from the registry and
/// never fall back to another profile's active endpoint.
#[derive(Clone)]
pub struct ConnectionRoute {
    key: String,
    instance: u64,
    endpoint: Endpoint,
    local_http: Option<LocalGatewayAccess>,
}

impl fmt::Debug for ConnectionRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionRoute")
            .field("key", &self.key)
            .field("instance", &self.instance)
            .field("origin", &self.origin())
            .field(
                "local_http",
                &self.local_http.as_ref().map(|a| &a.api_origin),
            )
            .field(
                "remote_session",
                &self.remote_session().map(|s| s.credential_kind()),
            )
            .finish()
    }
}

impl ConnectionRoute {
    /// Profile key that owns this route.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Socket registration instance this route belongs to.
    pub fn instance(&self) -> u64 {
        self.instance
    }

    /// Safe HTTP(S) origin for REST calls (never contains tokens, headers or credentials).
    pub fn origin(&self) -> Option<String> {
        match &self.endpoint {
            Endpoint::RemoteSignIn { session } => safe_origin(session.base_url()),
            Endpoint::Remote { url, .. } => safe_origin(url),
            Endpoint::LocalAttach { .. } => self
                .local_http
                .as_ref()
                .and_then(|access| safe_origin(&access.api_origin)),
        }
    }

    /// Loopback local-gateway HTTP metadata stored for this entry, if any (no secrets).
    pub fn local_http(&self) -> Option<&LocalGatewayAccess> {
        self.local_http.as_ref()
    }

    /// True when this entry has loopback local-gateway HTTP metadata.
    pub fn has_local_http(&self) -> bool {
        self.local_http.is_some()
    }

    /// True when the active transport is a local attach (REST uses loopback local HTTP).
    pub fn is_local_attach(&self) -> bool {
        matches!(self.endpoint, Endpoint::LocalAttach { .. })
    }

    /// True when local loopback REST may be used for this profile (a named profile needs a home).
    pub fn local_rest_allowed(&self, profile: Option<&str>, profile_home: Option<&str>) -> bool {
        self.local_http.is_some()
            && (profile.is_none() || profile_home.is_some_and(|home| !home.trim().is_empty()))
    }

    /// Retained in-memory remote session reference (cookie/token owner), if this route uses one.
    pub fn remote_session(&self) -> Option<Arc<RemoteSession>> {
        match &self.endpoint {
            Endpoint::RemoteSignIn { session } => Some(session.clone()),
            _ => None,
        }
    }

    /// Clone of the route endpoint (contains any in-memory token/session; never display).
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Profile-scoped REST request through this entry's endpoint/local HTTP metadata.
    pub fn profile_rest(
        &self,
        profile_home: Option<&str>,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ProtocolError> {
        profile_rest_request(
            &self.endpoint,
            self.local_http.as_ref(),
            profile_home,
            method,
            path,
            body,
        )
    }

    /// Authoritative REST session list for this entry (local loopback or remote REST).
    pub fn list_sessions_for_profile(
        &self,
        profile_home: Option<&str>,
        limit: usize,
        offset: usize,
        profile: Option<&str>,
    ) -> Result<PaginatedSessions, ProtocolError> {
        match &self.endpoint {
            Endpoint::LocalAttach { .. } => {
                if !self.local_rest_allowed(profile, profile_home) {
                    return Err(ProtocolError::Config(
                        "local gateway REST access needs a profile home for a named profile"
                            .to_owned(),
                    ));
                }
                let access = self.local_http.as_ref().ok_or_else(|| {
                    ProtocolError::Config(
                        "Local gateway HTTP access metadata is unavailable.".to_owned(),
                    )
                })?;
                list_local_gateway_sessions(access, profile_home, limit, offset)
            }
            Endpoint::RemoteSignIn { session } => {
                session.list_sessions_for_profile(limit, offset, profile)
            }
            Endpoint::Remote {
                url,
                token,
                headers,
            } => list_remote_sessions_for_profile_with_headers(
                url,
                token.as_deref(),
                headers
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone())),
                limit,
                offset,
                profile,
            ),
        }
    }

    /// Search through this entry's gateway REST endpoint (profile-scoped).
    pub fn search_sessions_for_profile(
        &self,
        profile_home: Option<&str>,
        query: &str,
        limit: usize,
        profile: Option<&str>,
    ) -> Result<SessionSearchResult, ProtocolError> {
        search_gateway_sessions(
            &self.endpoint,
            self.local_http.as_ref(),
            profile_home,
            query,
            limit,
            profile,
        )
    }

    /// Read one media asset through this entry's endpoint (never mixed with another profile).
    pub fn read_media(
        &self,
        path: &str,
        session_id: Option<&str>,
        profile: Option<&str>,
    ) -> Result<Vec<u8>, ProtocolError> {
        read_gateway_media_for(&self.endpoint, path, session_id, profile)
    }
}

fn safe_origin(raw: &str) -> Option<String> {
    let parsed = crate::auth::http_base(raw).ok()?.0;
    let origin = parsed.origin().ascii_serialization();
    if origin == "null" {
        Some(parsed.as_str().trim_end_matches('/').to_owned())
    } else {
        Some(origin)
    }
}

fn route_from_target(
    key: String,
    instance: u64,
    target: &crate::attach::GatewayTarget,
) -> ConnectionRoute {
    let local_http = target.local_http.clone();
    let endpoint = if local_http.is_some() {
        Endpoint::LocalAttach { hermes_bin: None }
    } else {
        let url = target
            .url
            .strip_suffix("/api/ws")
            .unwrap_or(&target.url)
            .to_owned();
        Endpoint::Remote {
            url,
            token: None,
            headers: target.headers.clone(),
        }
    };
    ConnectionRoute {
        key,
        instance,
        endpoint,
        local_http,
    }
}

#[derive(Debug, Clone)]
struct RouteIdentity {
    key: String,
    profile: String,
    instance: u64,
}

struct RegistryEntry {
    info: ConnectionInfo,
    /// Profile routing metadata (origin, local_http, session reference); never exposed in
    /// `ConnectionInfo`/`Debug` with secrets.
    route: ConnectionRoute,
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
    /// Routes kept across a socket drop/reconnect (for example a `RemoteSession` reference and
    /// local HTTP metadata) keyed by profile; cleared when a new route is installed or on clear().
    retained_routes: HashMap<String, ConnectionRoute>,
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
            retained_routes: HashMap::new(),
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

    /// Store the profile routing metadata for a live connection entry. `origin`, local HTTP
    /// availability and the session reference are updated atomically and never duplicated in UI
    /// state.
    pub fn set_route(
        &mut self,
        key: &str,
        endpoint: Endpoint,
        local_http: Option<LocalGatewayAccess>,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(key) else {
            return false;
        };
        let route = ConnectionRoute {
            key: entry.info.key.clone(),
            instance: entry.info.instance,
            endpoint,
            local_http,
        };
        entry.info.origin = route.origin();
        entry.info.local_http_available = route.has_local_http();
        entry.info.remote_session = route.remote_session().is_some();
        self.retained_routes.remove(key);
        entry.route = route;
        true
    }

    /// Keep an endpoint/session route for a profile whose next connection is being negotiated
    /// (for example after interactive sign-in). Replaced once `set_route` stores the live route.
    pub fn retain_endpoint(&mut self, key: &str, endpoint: Endpoint) {
        self.retained_routes.insert(
            key.to_owned(),
            ConnectionRoute {
                key: key.to_owned(),
                instance: 0,
                endpoint,
                local_http: None,
            },
        );
    }

    /// Route for a live connection keyed by profile (cloned; safe to move into worker threads).
    pub fn route(&self, key: &str) -> Option<ConnectionRoute> {
        self.entries.get(key)?.route.clone().into()
    }

    /// Endpoint used to reconnect a profile: a freshly retained route (interactive sign-in)
    /// takes precedence over the previous live entry; otherwise the live route is used.
    pub fn endpoint_for(&self, key: &str) -> Option<Endpoint> {
        if let Some(route) = self.retained_routes.get(key) {
            return Some(route.endpoint.clone());
        }
        self.entries
            .get(key)
            .map(|entry| entry.route.endpoint.clone())
    }

    /// Retained in-memory remote session reference for one profile, if any.
    pub fn remote_session(&self, key: &str) -> Option<Arc<RemoteSession>> {
        if let Some(entry) = self.entries.get(key) {
            return entry.route.remote_session();
        }
        self.retained_routes.get(key)?.remote_session()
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

    /// Profile-scoped REST request routed by connection key.
    pub fn profile_rest(
        &self,
        key: &str,
        profile_home: Option<&str>,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ProtocolError> {
        self.route_or_err(key)?
            .profile_rest(profile_home, method, path, body)
    }

    /// Authoritative REST session list routed by connection key.
    pub fn list_sessions_for_profile(
        &self,
        key: &str,
        profile_home: Option<&str>,
        limit: usize,
        offset: usize,
        profile: Option<&str>,
    ) -> Result<PaginatedSessions, ProtocolError> {
        self.route_or_err(key)?
            .list_sessions_for_profile(profile_home, limit, offset, profile)
    }

    /// REST session search routed by connection key.
    pub fn search_sessions_for_profile(
        &self,
        key: &str,
        profile_home: Option<&str>,
        query: &str,
        limit: usize,
        profile: Option<&str>,
    ) -> Result<SessionSearchResult, ProtocolError> {
        self.route_or_err(key)?
            .search_sessions_for_profile(profile_home, query, limit, profile)
    }

    /// Media fetch routed by connection key.
    pub fn read_media(
        &self,
        key: &str,
        path: &str,
        session_id: Option<&str>,
        profile: Option<&str>,
    ) -> Result<Vec<u8>, ProtocolError> {
        self.route_or_err(key)?
            .read_media(path, session_id, profile)
    }

    fn route_or_err(&self, key: &str) -> Result<ConnectionRoute, ProtocolError> {
        self.route(key)
            .ok_or_else(|| ProtocolError::Config(format!("unknown gateway connection `{key}`")))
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
        let route = route_from_target(key.clone(), instance, &connection.target);
        self.retained_routes.remove(&key);
        self.entries.insert(
            key,
            RegistryEntry {
                info: info.clone(),
                route,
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
        entry.route.key = new_key.clone();
        entry.client.set_profile(Some(profile.as_str()));
        {
            let mut identity = entry
                .identity
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            identity.key = new_key.clone();
            identity.profile = profile;
        }
        // A pending/sign-in route for either key must not override the live route installed by
        // the rekey; the moved entry owns the current route.
        self.retained_routes.remove(old_key);
        self.retained_routes.remove(&new_key);
        self.entries.insert(new_key, entry);
        true
    }

    /// Close and remove one connection. Other connections keep running. The entry's safe route
    /// (including any in-memory `RemoteSession` reference) is retained for reconnect.
    pub fn remove(&mut self, key: &str) -> bool {
        let Some(entry) = self.entries.remove(key) else {
            return false;
        };
        self.retained_routes
            .entry(key.to_owned())
            .or_insert(entry.route);
        drop(entry.owned);
        if let Some(handle) = entry.forwarder {
            let _ = handle.join();
        }
        true
    }

    /// Close every connection and empty the registry.
    pub fn clear(&mut self) {
        self.retained_routes.clear();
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
