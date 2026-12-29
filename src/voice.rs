//! Voice chat: who in a room can be heard, and the notes their browsers pass each other to get connected. The sound
//! goes from browser to browser and never comes here. PROTOCOL.md says it for people.
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::ws::Utf8Bytes;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use tokio::sync::mpsc;

use crate::protocol::{self, Bad, Why};

pub const VERSION: u32 = 1;
/// Bytes in one message. A browser's description of itself is 2 to 4 KB, and quoting it as a string adds to that.
pub const MAX_MESSAGE: usize = 10 * 1024;
const MAX_BODY: usize = 8 * 1024;
/// Everybody sends to everybody, so each one more costs every other an upload. Past four it wants a server in the middle.
pub const VOICES: usize = 4;
/// Messages waiting for one browser. Whoever has more is hung up on, and comes back to a clean start.
pub const OUTBOX: usize = 64;
/// How long a password for the relay works, and how often there is a new one.
const PASS: Duration = Duration::from_secs(15 * 60);
pub const RENEW: Duration = Duration::from_secs(10 * 60);
/// How often everybody is told who is here, news or not. A page can't see a ping, so this is how it knows a dead line.
pub const REMIND: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Say {
    Hello(Hello),
    Signal(Signal),
}

#[derive(Debug, PartialEq, Deserialize)]
pub struct Hello {
    pub v: u32,
    pub room: String,
    /// From the `welcome` on `/play`.
    pub token: String,
}

/// Something for one other browser. The body is never read here.
#[derive(Debug, PartialEq, Deserialize)]
pub struct Signal {
    pub to: String,
    pub body: String,
}

/// The first message on a socket.
pub fn hello(text: &str) -> Result<Hello, Why> {
    protocol::version(text, &[VERSION])?;
    match serde_json::from_str(text) {
        Ok(Say::Hello(hello)) => Ok(hello),
        _ => Err(Why::BadMessage),
    }
}

/// Every message after it.
pub fn signal(text: &str) -> Result<Signal, Bad> {
    match serde_json::from_str(text) {
        Ok(Say::Signal(signal)) if protocol::plain(&signal.body, MAX_BODY) => Ok(signal),
        _ => Err(Bad),
    }
}

#[derive(Serialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Tell<'a> {
    Welcome {
        v: u32,
        id: &'a str,
        seat: u8,
        ice: Vec<IceServer<'a>>,
    },
    /// Everybody who can be heard, whoever is told included. Sent whole whenever it changes.
    Voices {
        voices: Vec<VoiceView<'a>>,
    },
    Signal {
        from: &'a str,
        seat: u8,
        body: &'a str,
    },
    Ice {
        ice: Vec<IceServer<'a>>,
    },
}

impl Tell<'_> {
    fn text(&self) -> Utf8Bytes {
        serde_json::to_string(self)
            .expect("plain structs with string keys always serialise")
            .into()
    }
}

#[derive(Serialize)]
struct VoiceView<'a> {
    id: &'a str,
    seat: u8,
}

/// As a browser's `RTCPeerConnection` takes it.
#[derive(Debug, PartialEq, Serialize)]
struct IceServer<'a> {
    urls: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    credential: Option<String>,
}

struct Turn {
    urls: Vec<String>,
    /// Shared with coturn, and nobody else: no message and no log may hold it.
    secret: String,
}

/// Where browsers find out their own addresses, and who carries the sound when they can't reach each other.
pub struct Ice {
    stun: Vec<String>,
    turn: Option<Turn>,
}

impl Ice {
    /// Two lists separated by commas, either of which may be empty, and the relay's secret.
    pub fn new(stun: &str, turn: &str, secret: &str) -> Result<Self, String> {
        let stun = urls("STUN_URLS", stun, ["stun:", "stuns:"])?;
        let turn = urls("TURN_URLS", turn, ["turn:", "turns:"])?;
        if turn.is_empty() != secret.is_empty() {
            return Err("TURN_URLS and TURN_SECRET go together: set both or neither".into());
        }
        let turn = (!turn.is_empty()).then(|| Turn {
            urls: turn,
            secret: secret.to_owned(),
        });
        Ok(Self { stun, turn })
    }

    /// The relay takes any name that starts with a time to come, if the password is that name signed with the secret.
    fn servers(&self, id: &str, now: Duration) -> Vec<IceServer<'_>> {
        let mut servers = Vec::new();
        if !self.stun.is_empty() {
            servers.push(IceServer {
                urls: &self.stun,
                username: None,
                credential: None,
            });
        }
        if let Some(Turn { urls, secret }) = &self.turn {
            let username = format!("{}:{id}", (now + PASS).as_secs());
            let mut mac =
                Hmac::<Sha1>::new_from_slice(secret.as_bytes()).expect("a key may have any length");
            mac.update(username.as_bytes());
            servers.push(IceServer {
                urls,
                credential: Some(STANDARD.encode(mac.finalize().into_bytes())),
                username: Some(username),
            });
        }
        servers
    }

    pub fn welcome(&self, id: &str, seat: u8) -> Utf8Bytes {
        Tell::Welcome {
            v: VERSION,
            id,
            seat,
            ice: self.servers(id, unix_time()),
        }
        .text()
    }

    pub fn renewed(&self, id: &str) -> Utf8Bytes {
        Tell::Ice {
            ice: self.servers(id, unix_time()),
        }
        .text()
    }
}

fn urls(setting: &str, list: &str, schemes: [&str; 2]) -> Result<Vec<String>, String> {
    let urls = list.split(',').map(str::trim).filter(|url| !url.is_empty());
    urls.map(|url| {
        if schemes.iter().any(|scheme| url.starts_with(scheme)) {
            Ok(url.to_owned())
        } else {
            Err(format!(
                "{setting}: {url} starts with neither {} nor {}",
                schemes[0], schemes[1]
            ))
        }
    })
    .collect()
}

fn unix_time() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

struct Voice {
    id: String,
    player: u32,
    seat: u8,
    outbox: mpsc::Sender<Utf8Bytes>,
}

#[derive(Default)]
struct Voices {
    list: Vec<Voice>,
    closed: bool,
}

impl Voices {
    fn text(&self) -> Utf8Bytes {
        let voices = self.list.iter().map(|v| VoiceView {
            id: &v.id,
            seat: v.seat,
        });
        Tell::Voices {
            voices: voices.collect(),
        }
        .text()
    }

    /// Tell everybody who is here. Somebody who doesn't take it is here no longer, which is news again.
    fn announce(&mut self) {
        loop {
            let text = self.text();
            let before = self.list.len();
            self.list
                .retain(|v| v.outbox.try_send(text.clone()).is_ok());
            if self.list.len() == before {
                return;
            }
        }
    }
}

fn bye(why: Why) -> Utf8Bytes {
    protocol::Tell::Bye { why }.text().into()
}

/// Passes notes between the voices of one room. The room says who has a seat and hears nothing of the rest, so however
/// much is passed, no craft waits for it. Nothing in here waits either.
#[derive(Default)]
pub struct Board(Mutex<Voices>);

impl Board {
    fn voices(&self) -> MutexGuard<'_, Voices> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new voice, known by an id that was never used before. A player has one: an older one makes way.
    pub fn join(
        &self,
        id: String,
        player: u32,
        seat: u8,
        outbox: mpsc::Sender<Utf8Bytes>,
    ) -> Result<(), Why> {
        let mut voices = self.voices();
        if voices.closed {
            return Err(Why::NoRoom);
        }
        if let Some(at) = voices.list.iter().position(|v| v.player == player) {
            let older = voices.list.remove(at);
            older.outbox.try_send(bye(Why::Elsewhere)).ok();
        }
        if voices.list.len() >= VOICES {
            return Err(Why::Full);
        }
        voices.list.push(Voice {
            id,
            player,
            seat,
            outbox,
        });
        voices.announce();
        Ok(())
    }

    pub fn here(&self) -> Utf8Bytes {
        self.voices().text()
    }

    pub fn leave(&self, id: &str) {
        let mut voices = self.voices();
        if let Some(at) = voices.list.iter().position(|v| v.id == id) {
            voices.list.remove(at);
            voices.announce();
        }
    }

    /// Who it is from is for us to say. To or from somebody who has gone it is too late to matter.
    pub fn relay(&self, from: &str, Signal { to, body }: &Signal) {
        let mut voices = self.voices();
        let Some(sender) = voices.list.iter().find(|v| v.id == from) else {
            return;
        };
        let text = Tell::Signal {
            from,
            seat: sender.seat,
            body,
        };
        let Some(at) = voices.list.iter().position(|v| v.id == *to && v.id != from) else {
            return;
        };
        // One lost note can leave two browsers waiting for each other for good.
        if voices.list[at].outbox.try_send(text.text()).is_err() {
            voices.list.remove(at);
            voices.announce();
        }
    }

    /// Hang up on whoever has lost their seat.
    pub fn keep(&self, seated: impl Fn(u32) -> bool) {
        let mut voices = self.voices();
        let before = voices.list.len();
        voices.list.retain(|v| {
            let stays = seated(v.player);
            if !stays {
                v.outbox.try_send(bye(Why::Left)).ok();
            }
            stays
        });
        if voices.list.len() != before {
            voices.announce();
        }
    }

    /// The room is over. Only the first reason is told.
    pub fn close(&self, why: Why) {
        let mut voices = self.voices();
        voices.closed = true;
        for voice in voices.list.drain(..) {
            voice.outbox.try_send(bye(why)).ok();
        }
    }
}

#[cfg(test)]
#[path = "voice_tests.rs"]
mod tests;
