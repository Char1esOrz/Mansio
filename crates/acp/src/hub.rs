//! One agent process shared by several sessions.
//!
//! An ACP server runs any number of sessions, and starting one is slow: `agy acp` takes
//! about four seconds before its first session, then well under one for each further
//! session. A [`Hub`] starts the agent once and routes what it sends to the session it
//! is about, so each chat sees only its own updates.

use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, Weak};

use futures::FutureExt as _;
use futures::channel::oneshot;
use futures::future::Shared;
use serde_json::Value;

use crate::{Client, Error, Event, Launch};

type Initialized = Shared<oneshot::Receiver<Result<Value, Error>>>;

/// Updates kept for a session nobody has subscribed to yet, such as the first updates
/// of a new session, which can arrive before `session/new` has answered with its ID.
const BUFFERED_PER_SESSION: usize = 2_000;

type Listener = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Default)]
struct Routes {
    listeners: HashMap<String, Listener>,
    buffered: HashMap<String, Vec<Event>>,
    /// Set when the agent's process ended, with the end of its stderr.
    closed: Option<String>,
}

/// A running agent whose sessions are routed to their own listeners.
pub struct Hub {
    client: Arc<Client>,
    routes: Arc<Mutex<Routes>>,
    initialized: Mutex<Option<Initialized>>,
}

impl Hub {
    /// Starts the agent.
    pub fn spawn(launch: &Launch) -> std::io::Result<Arc<Self>> {
        let routes: Arc<Mutex<Routes>> = Arc::default();
        let weak = Arc::downgrade(&routes);
        let client = Client::spawn(launch, move |event| route(&weak, event))?;
        Ok(Arc::new(Self {
            client: Arc::new(client),
            routes,
            initialized: Mutex::new(None),
        }))
    }

    /// Uses a server at the other end of `socket`.
    pub fn connect(socket: UnixStream) -> std::io::Result<Arc<Self>> {
        let routes: Arc<Mutex<Routes>> = Arc::default();
        let weak = Arc::downgrade(&routes);
        let client = Client::connect(socket, move |event| route(&weak, event))?;
        Ok(Arc::new(Self {
            client: Arc::new(client),
            routes,
            initialized: Mutex::new(None),
        }))
    }

    /// Negotiates the protocol once, however many sessions ask.
    pub async fn initialize(&self) -> Result<Value, Error> {
        let answer = self
            .initialized
            .lock()
            .unwrap()
            .get_or_insert_with(|| {
                self.client
                    .request("initialize", crate::initialize_params())
                    .shared()
            })
            .clone();
        answer.await.unwrap_or_else(|_| Err(Error::closed()))
    }

    pub fn client(&self) -> &Arc<Client> {
        &self.client
    }

    /// Whether the agent's process has ended.
    pub fn is_closed(&self) -> bool {
        self.routes.lock().unwrap().closed.is_some()
    }

    /// Sends what the agent says about `session_id` to `listener`, starting with what
    /// arrived before. If the agent has already stopped, `listener` hears that at once.
    /// Dropping the returned [`Route`] stops the routing.
    pub fn subscribe(
        self: &Arc<Self>,
        session_id: &str,
        listener: impl Fn(Event) + Send + Sync + 'static,
    ) -> Route {
        let listener: Listener = Arc::new(listener);
        let (earlier, closed) = {
            let mut routes = self.routes.lock().unwrap();
            routes
                .listeners
                .insert(session_id.to_owned(), listener.clone());
            (
                routes.buffered.remove(session_id).unwrap_or_default(),
                routes.closed.clone(),
            )
        };
        for event in earlier {
            listener(event);
        }
        if let Some(stderr) = closed {
            listener(Event::Closed { stderr });
        }
        Route {
            hub: Arc::downgrade(self),
            session_id: session_id.to_owned(),
        }
    }
}

/// Keeps a session's routing alive; see [`Hub::subscribe`].
pub struct Route {
    hub: Weak<Hub>,
    session_id: String,
}

impl Drop for Route {
    fn drop(&mut self) {
        if let Some(hub) = self.hub.upgrade() {
            let mut routes = hub.routes.lock().unwrap();
            routes.listeners.remove(&self.session_id);
            routes.buffered.remove(&self.session_id);
        }
    }
}

fn route(routes: &Weak<Mutex<Routes>>, event: Event) {
    let Some(routes) = routes.upgrade() else {
        return;
    };
    let session_id = match &event {
        Event::Update { session_id, .. } => session_id.clone(),
        Event::Permission(request) => request.session_id.clone(),
        Event::Withdrawn { session_id, .. } => session_id.clone(),
        Event::Closed { stderr } => {
            let listeners: Vec<Listener> = {
                let mut routes = routes.lock().unwrap();
                routes.closed = Some(stderr.clone());
                routes.buffered.clear();
                routes.listeners.values().cloned().collect()
            };
            for listener in listeners {
                listener(event.clone());
            }
            return;
        }
    };
    let listener = {
        let mut routes = routes.lock().unwrap();
        match routes.listeners.get(&session_id) {
            Some(listener) => listener.clone(),
            None => {
                let buffered = routes.buffered.entry(session_id).or_default();
                if buffered.len() < BUFFERED_PER_SESSION {
                    buffered.push(event);
                }
                return;
            }
        }
    };
    listener(event);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// A stand-in agent that sends one update to each of two sessions, then stops.
    fn two_sessions() -> Launch {
        let script = r#"
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"a","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"to a"}}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"b","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"to b"}}}}'
"#;
        Launch {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            working_directory: std::env::temp_dir(),
            through_login_shell: false,
            env: Vec::new(),
        }
    }

    fn text(event: &Event) -> String {
        match event {
            Event::Update {
                update: crate::SessionUpdate::AgentMessageChunk { content, .. },
                ..
            } => content.text(),
            Event::Closed { .. } => "closed".into(),
            _ => "other".into(),
        }
    }

    #[test]
    fn routes_each_session_to_its_listener() {
        let hub = Hub::spawn(&two_sessions()).unwrap();
        let (sender, receiver) = mpsc::channel();
        let route_a = hub.subscribe("a", {
            let sender = sender.clone();
            move |event| sender.send(("a", text(&event))).unwrap()
        });
        // Wait for the agent to finish, then subscribe late to "b": its update was kept.
        let first = receiver.recv().unwrap();
        while !hub.is_closed() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _route_b = hub.subscribe("b", move |event| sender.send(("b", text(&event))).unwrap());
        let mut seen = vec![first];
        while let Ok(event) = receiver.recv_timeout(std::time::Duration::from_millis(500)) {
            seen.push(event);
        }
        drop(route_a);
        seen.sort();
        assert_eq!(
            seen,
            [
                ("a", "closed".to_owned()),
                ("a", "to a".to_owned()),
                ("b", "closed".to_owned())
            ]
        );
    }
}
