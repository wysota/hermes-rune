//! Desktop-side handlers for the gateway's `plugin.request` server request (HER-209).
//!
//! A plugin's gateway half asks its desktop half for an answer by sending `plugin.request` with
//! `{plugin, name, payload}` (plus the `session_id` the request belongs to). Only a handler that was
//! registered for exactly that `(plugin, name)` pair runs. Anything else is answered with
//! `{ok: false, error}` so the gateway is never left waiting and no human is asked to type a value
//! for a plugin request.

use std::collections::HashMap;

use serde_json::{Value, json};

/// A desktop handler: receives the request `payload`, returns the JSON value or a safe error text.
pub type PluginHandler = Box<dyn Fn(&Value) -> Result<Value, String>>;

/// Registered `plugin.request` handlers keyed by `(plugin, name)`.
#[derive(Default)]
pub struct PluginRequestHandlers {
    handlers: HashMap<(String, String), PluginHandler>,
}

/// The `(plugin, name)` pair of a `plugin.request`, both trimmed and non-empty.
fn request_key(params: &Value) -> Option<(String, String)> {
    let field = |key: &str| {
        params
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    Some((field("plugin")?, field("name")?))
}

impl PluginRequestHandlers {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register the handler for `plugin`/`name`. Returns false, and keeps the existing handler, when
    /// the pair is empty or already registered.
    pub fn register(&mut self, plugin: &str, name: &str, handler: PluginHandler) -> bool {
        let (plugin, name) = (plugin.trim(), name.trim());
        if plugin.is_empty() || name.is_empty() {
            return false;
        }
        let key = (plugin.to_owned(), name.to_owned());
        if self.handlers.contains_key(&key) {
            return false;
        }
        self.handlers.insert(key, handler);
        true
    }

    /// True when a request with these params would reach a registered handler.
    pub fn has_handler(&self, params: &Value) -> bool {
        request_key(params).is_some_and(|key| self.handlers.contains_key(&key))
    }

    /// The JSON-RPC result for a `plugin.request`:
    /// - a registered handler's value as `{ok: true, value}`;
    /// - the handler's error as `{ok: false, error}`;
    /// - `{ok: false, error}` when the request is malformed or no handler is registered.
    pub fn answer(&self, params: &Value) -> Value {
        let Some(key) = request_key(params) else {
            return json!({"ok": false, "error": "malformed plugin request: plugin and name are required"});
        };
        let Some(handler) = self.handlers.get(&key) else {
            return json!({
                "ok": false,
                "error": format!(
                    "the desktop has no handler for plugin `{}` request `{}`",
                    key.0, key.1
                ),
            });
        };
        let payload = params.get("payload").cloned().unwrap_or(Value::Null);
        match handler(&payload) {
            Ok(value) => json!({"ok": true, "value": value}),
            Err(error) => json!({"ok": false, "error": error}),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    fn request(plugin: &str, name: &str) -> Value {
        json!({"session_id": "rt-1", "plugin": plugin, "name": name, "payload": {"city": "Gdańsk"}})
    }

    #[test]
    fn a_request_without_a_registered_handler_is_answered_with_an_error() {
        let handlers = PluginRequestHandlers::new();
        let answer = handlers.answer(&request("weather", "forecast"));
        assert_eq!(answer["ok"], json!(false));
        assert!(answer["error"].as_str().unwrap().contains("no handler"));
        assert!(!handlers.has_handler(&request("weather", "forecast")));
    }

    #[test]
    fn only_the_handler_of_the_named_plugin_and_request_runs() {
        let calls = Rc::new(Cell::new(0));
        let mut handlers = PluginRequestHandlers::new();
        let counter = calls.clone();
        assert!(handlers.register(
            "weather",
            "forecast",
            Box::new(move |payload| {
                counter.set(counter.get() + 1);
                Ok(json!({"seen": payload["city"]}))
            }),
        ));
        assert!(handlers.has_handler(&request("weather", "forecast")));

        assert_eq!(
            handlers.answer(&request("weather", "forecast")),
            json!({"ok": true, "value": {"seen": "Gdańsk"}})
        );
        // Another plugin, or another request of the same plugin, never reaches this handler.
        assert_eq!(
            handlers.answer(&request("news", "forecast"))["ok"],
            json!(false)
        );
        assert_eq!(
            handlers.answer(&request("weather", "alerts"))["ok"],
            json!(false)
        );
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn a_handler_error_is_returned_as_a_safe_failure() {
        let mut handlers = PluginRequestHandlers::new();
        handlers.register(
            "weather",
            "forecast",
            Box::new(|_| Err("service offline".into())),
        );
        assert_eq!(
            handlers.answer(&request("weather", "forecast")),
            json!({"ok": false, "error": "service offline"})
        );
    }

    #[test]
    fn malformed_requests_and_duplicate_or_empty_registrations_are_refused() {
        let mut handlers = PluginRequestHandlers::new();
        assert!(!handlers.register(" ", "forecast", Box::new(|_| Ok(Value::Null))));
        assert!(!handlers.register("weather", "", Box::new(|_| Ok(Value::Null))));
        assert!(handlers.register("weather", "forecast", Box::new(|_| Ok(json!(1)))));
        assert!(!handlers.register(
            "weather",
            "forecast",
            Box::new(|_| Ok(json!("replacement")))
        ));
        assert_eq!(
            handlers.answer(&request("weather", "forecast")),
            json!({"ok": true, "value": 1}),
            "the first registration stays"
        );

        let missing_name = json!({"plugin": "weather", "payload": {}});
        let answer = handlers.answer(&missing_name);
        assert_eq!(answer["ok"], json!(false));
        assert!(answer["error"].as_str().unwrap().contains("malformed"));
    }
}
