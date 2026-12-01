// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! The WebSocket to Neuro, on its own thread: connecting (and reconnecting), `startup` and the
//! actions registered each time, messages in and out over channels. The game never waits on it.

use std::net::TcpStream;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};
use tungstenite::{Message, WebSocket};

/// The game's name to Neuro: always the same (the SDK's rule).
pub const GAME: &str = "Doom";

/// What comes in from the link.
#[derive(Debug, serde::Serialize)]
pub enum Incoming {
    /// connected (again): startup sent; the session registers the actions that fit and sends
    /// what it should
    Connected,
    /// the startup acknowledgement: who's playing ("evil", "Evil Neuro")
    Hello { character: String, display: String },
    /// an action: its id, name, and data (a JSON string, unchecked)
    Action {
        id: String,
        name: String,
        data: Option<String>,
    },
    /// `speech_finished`: a part of what she's saying is said (`last`: all of it; cut off
    /// counts, the server sends a final one then too)
    Speech { last: bool },
    /// lost the connection (it's tried again)
    Lost(String),
}

pub struct Link {
    out: Sender<Value>,
    /// Game-side clock and player for the optional decision trace.
    pub(super) trace_at: (i64, usize),
    pub incoming: Receiver<Incoming>,
}

impl Link {
    #[cfg(test)]
    pub(super) fn test_wire() -> (Self, Receiver<Value>) {
        let (out, wire) = channel();
        let (_, incoming) = channel();
        (
            Self {
                out,
                incoming,
                trace_at: (0, 0),
            },
            wire,
        )
    }

    /// Connect to `url` (ws://host:port) on a thread of its own (again whenever it's lost).
    pub fn start(url: &str) -> Link {
        let (out, out_rx) = channel::<Value>();
        let (in_tx, incoming) = channel::<Incoming>();
        let url = url.to_string();
        thread::spawn(move || run(&url, &out_rx, &in_tx));
        Link {
            out,
            incoming,
            trace_at: (0, 0),
        }
    }

    /// Send a message (command and data; the game's name added).
    pub fn send(&self, command: &str, data: Option<Value>) {
        let mut m = json!({ "command": command, "game": GAME });
        if let Some(d) = data {
            m["data"] = d;
        }
        crate::decisions::trace::event(self.trace_at.0, self.trace_at.1, "sdk_send", || &m);
        let _ = self.out.send(m);
    }

    pub(super) fn received(&self, phase: &'static str, poll: u64) -> Option<Incoming> {
        let input = self.incoming.try_recv().ok()?;
        crate::decisions::trace::event(
            self.trace_at.0,
            self.trace_at.1,
            "sdk_receive",
            || json!({"phase": phase, "poll": poll, "input": input}),
        );
        Some(input)
    }

    pub fn context(&self, message: &str, silent: bool) {
        self.send(
            "context",
            Some(json!({ "message": message, "silent": silent })),
        );
    }

    pub fn result(&self, id: &str, success: bool, message: &str) {
        self.send(
            "action/result",
            Some(json!({ "id": id, "success": success, "message": message })),
        );
    }

    /// `silent`: she picks without saying anything aloud about it (the SDK's, for decisions
    /// that come often and aren't worth a word each).
    pub fn force(&self, state: &str, query: &str, actions: &[&str], priority: &str, silent: bool) {
        let mut d = json!({ "state": state, "query": query, "ephemeral_context": true, "priority": priority, "action_names": actions });
        // (only when it's so: a server from before the field, Gary's for one, throws the whole
        // force away for a key it doesn't know)
        if silent {
            d["silent"] = json!(true);
        }
        self.send("actions/force", Some(d));
    }
}

fn run(url: &str, out: &Receiver<Value>, incoming: &Sender<Incoming>) {
    loop {
        match connect(url) {
            Ok(mut ws) => {
                let hello = json!({ "command": "startup", "game": GAME });
                if ws.send(Message::text(hello.to_string())).is_ok() {
                    if incoming.send(Incoming::Connected).is_err() {
                        return; // (the game's gone: not connecting again for nobody)
                    }
                    let why = serve(&mut ws, out, incoming);
                    if incoming.send(Incoming::Lost(why)).is_err() {
                        return; // (the game's gone)
                    }
                }
            }
            Err(e) => {
                if incoming.send(Incoming::Lost(e)).is_err() {
                    return;
                }
            }
        }
        // (what was waiting to go out is for a connection that's gone: dropped, the session
        // syncs on reconnecting)
        while out.try_recv().is_ok() {}
        thread::sleep(Duration::from_secs(2));
    }
}

fn connect(url: &str) -> Result<WebSocket<TcpStream>, String> {
    let hostport = url
        .trim_start_matches("ws://")
        .split('/')
        .next()
        .unwrap_or("localhost:8000")
        .to_string();
    let stream = TcpStream::connect(&hostport).map_err(|e| format!("{hostport}: {e}"))?;
    stream.set_nodelay(true).ok();
    let (ws, _) = tungstenite::client(url, stream).map_err(|e| e.to_string())?;
    // (short reads, so what's to go out isn't held up by waiting for what comes in)
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(10)))
        .map_err(|e| e.to_string())?;
    Ok(ws)
}

/// The connection's life: what's to go out sent, what comes in passed on. Why it ended.
fn serve(
    ws: &mut WebSocket<TcpStream>,
    out: &Receiver<Value>,
    incoming: &Sender<Incoming>,
) -> String {
    loop {
        loop {
            match out.try_recv() {
                Ok(m) => {
                    if let Err(e) = ws.send(Message::text(m.to_string())) {
                        return e.to_string();
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return "the game's gone".into(),
            }
        }
        match ws.read() {
            Ok(Message::Text(t)) => {
                if let Some(i) = parse(t.as_str())
                    && incoming.send(i).is_err()
                {
                    return "the game's gone".into();
                }
            }
            Ok(Message::Close(_)) => return "closed".into(),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return e.to_string(),
        }
    }
}

/// A message from Neuro (malformed or unknown ones dropped, as the server drops ours).
fn parse(text: &str) -> Option<Incoming> {
    let v: Value = serde_json::from_str(text).ok()?;
    let data = v.get("data");
    match v.get("command")?.as_str()? {
        "action" => {
            let d = data?;
            Some(Incoming::Action {
                id: d.get("id")?.as_str()?.to_string(),
                name: d.get("name")?.as_str()?.to_string(),
                data: d.get("data").and_then(Value::as_str).map(str::to_string),
            })
        }
        "speech_finished" => Some(Incoming::Speech {
            // (no word of it: taken as the end, so she's never thought talking for ever)
            last: data
                .and_then(|d| d.get("isFinal"))
                .and_then(Value::as_bool)
                .unwrap_or(true),
        }),
        "startup" => {
            let s = data?.get("session")?;
            Some(Incoming::Hello {
                character: s
                    .get("characterId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                display: s
                    .get("displayName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{parse, Incoming};
    use crate::neuro::session::Character;

    /// She's talking till the final `speech_finished`.
    #[test]
    fn speech_parts() {
        let part = r#"{"command":"speech_finished","data":{"isFinal":false}}"#;
        let end = r#"{"command":"speech_finished","data":{"isFinal":true,"cancelled":true,"reason":"interrupted"}}"#;
        assert!(matches!(
            parse(part),
            Some(Incoming::Speech { last: false })
        ));
        assert!(matches!(parse(end), Some(Incoming::Speech { last: true })));
    }

    /// The startup's acknowledgement, as the stand-ins send it, says who's playing.
    #[test]
    fn startup_says_who() {
        let hello = crate::neuro::mock::hello().to_string();
        let Some(Incoming::Hello { character, display }) = parse(&hello) else {
            panic!("not a hello: {hello}");
        };
        assert_eq!(display, "Evil Neuro");
        assert_eq!(Character::of(&character), Character::Evil);
        assert_eq!(Character::of("Neuro"), Character::Neuro);
        assert_eq!(Character::of(""), Character::Unknown);
    }
}

#[cfg(test)]
mod characterization;
