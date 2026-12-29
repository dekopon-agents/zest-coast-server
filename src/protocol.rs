//! What goes over the wire. PROTOCOL.md says it for people; protocol/examples.json shows it.
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;
/// Protocols this server speaks, oldest first.
pub const SPOKEN: [u32; 1] = [VERSION];
/// Bytes in one message. The biggest kit in the game is 760, and quoting it as a string adds half again.
pub const MAX_MESSAGE: usize = 2048;
pub const MAX_BODY: usize = 64;
const MAX_KIT: usize = 1024;
const MAX_KEEP: usize = 512;
const MAX_MORE: usize = 256;
const MAX_ITEM: usize = 200;
const MAX_SLUG: usize = 32;
const MAX_LAPS: u8 = 9;

pub const SEATS: usize = 8;
pub const TICKS_PER_SECOND: u32 = 60;

const CLOCK: u8 = 1;
const STATE: u8 = 2;

/// A message that isn't one of ours. The sender is hung up on.
#[derive(Debug, PartialEq, Eq)]
pub struct Bad;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Say {
    Hello(Hello),
    Kit {
        kit: String,
    },
    Setup(Setup),
    /// Another course now, whatever is on.
    Switch {
        world: u32,
        #[serde(flatten)]
        setup: Setup,
    },
    Ready {
        world: u32,
        on: bool,
    },
    Loaded {
        load: u32,
    },
    Start {
        world: u32,
    },
    Progress(Progress),
    Finish {
        world: u32,
        tick: u32,
    },
    Emote {
        world: u32,
        id: String,
    },
    Duck {
        world: u32,
        to: u8,
    },
    /// Something thrown, or a hit, or whatever else the browsers make of it. Never read here.
    Item {
        world: u32,
        body: String,
    },
    Awake {
        on: bool,
    },
    Leave,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Hello {
    pub v: u32,
    pub rules: u32,
    pub name: String,
    pub kit: String,
    pub room: Option<String>,
    pub token: Option<String>,
    pub setup: Option<Setup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    pub course: String,
    pub laps: u8,
    pub catch_up: bool,
    /// Whatever else the browsers agree on. Never read here, and empty from a page that doesn't know of it.
    #[serde(default)]
    pub more: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub world: u32,
    /// Laps finished.
    pub lap: u8,
    /// Metres along the course since the start, for placing whoever doesn't finish.
    pub at: f64,
    /// Whatever the browser wants back if it has to come back. Never read here.
    pub keep: String,
}

impl Say {
    /// Which race, or which wait between races, this was said in. Without one it is true whenever it arrives.
    pub fn world(&self) -> Option<u32> {
        match self {
            Say::Switch { world, .. }
            | Say::Ready { world, .. }
            | Say::Start { world }
            | Say::Progress(Progress { world, .. })
            | Say::Finish { world, .. }
            | Say::Emote { world, .. }
            | Say::Duck { world, .. }
            | Say::Item { world, .. } => Some(*world),
            Say::Hello(_)
            | Say::Kit { .. }
            | Say::Setup(_)
            | Say::Loaded { .. }
            | Say::Awake { .. }
            | Say::Leave => None,
        }
    }
}

/// The only part of any hello that every protocol shares.
#[derive(Deserialize)]
struct Version {
    v: u32,
}

/// Whether we speak what this hello speaks. Oldest first.
pub fn version(text: &str, spoken: &[u32]) -> Result<(), Why> {
    let Version { v } = serde_json::from_str(text).or(Err(Why::BadMessage))?;
    if spoken.contains(&v) {
        Ok(())
    } else if spoken.iter().all(|ours| v < *ours) {
        Err(Why::OldPage)
    } else {
        Err(Why::OldServer)
    }
}

/// The first message on a socket.
pub fn hello(text: &str) -> Result<Hello, Why> {
    version(text, &SPOKEN)?;
    match say(text) {
        Ok(Say::Hello(hello)) if hello.room.is_some() || hello.setup.is_some() => Ok(hello),
        _ => Err(Why::BadMessage),
    }
}

pub fn say(text: &str) -> Result<Say, Bad> {
    let mut say: Say = serde_json::from_str(text).or(Err(Bad))?;
    let fine = match &mut say {
        Say::Hello(hello) => {
            hello.name = crate::names::clean(&hello.name);
            hello.kit.len() <= MAX_KIT && hello.setup.as_ref().is_none_or(sound)
        }
        Say::Kit { kit } => kit.len() <= MAX_KIT,
        Say::Setup(setup) | Say::Switch { setup, .. } => sound(setup),
        Say::Progress(progress) => progress.keep.len() <= MAX_KEEP && progress.at.abs() < 1e6,
        Say::Emote { id, .. } => slug(id),
        Say::Duck { to, .. } => usize::from(*to) < SEATS,
        Say::Item { body, .. } => plain(body, MAX_ITEM),
        Say::Ready { .. }
        | Say::Loaded { .. }
        | Say::Start { .. }
        | Say::Finish { .. }
        | Say::Awake { .. }
        | Say::Leave => true,
    };
    if fine { Ok(say) } else { Err(Bad) }
}

fn sound(setup: &Setup) -> bool {
    slug(&setup.course) && (1..=MAX_LAPS).contains(&setup.laps) && plain(&setup.more, MAX_MORE)
}

/// A control character takes six bytes in JSON, so none may come in where the length matters.
pub fn plain(text: &str, most: usize) -> bool {
    text.len() <= most && !text.bytes().any(|b| b.is_ascii_control())
}

fn slug(id: &str) -> bool {
    (1..=MAX_SLUG).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// One craft at one tick. The body is for browsers: it can grow without a new server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Craft {
    pub seat: u8,
    pub tick: u32,
    len: u8,
    body: [u8; MAX_BODY],
}

impl Craft {
    pub fn new(seat: u8, tick: u32, from: &[u8]) -> Option<Self> {
        let mut body = [0; MAX_BODY];
        body.get_mut(..from.len())?.copy_from_slice(from);
        Some(Self {
            seat,
            tick,
            len: u8::try_from(from.len()).ok()?,
            body,
        })
    }

    pub fn body(&self) -> &[u8] {
        &self.body[..usize::from(self.len)]
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    /// The sender's own time, sent back as it came.
    Clock([u8; 8]),
    State {
        /// The low byte of the count in `room`.
        world: u8,
        ack: u16,
        crafts: Vec<Craft>,
    },
}

pub fn frame(bytes: &[u8]) -> Result<Frame, Bad> {
    match bytes {
        [CLOCK, echo @ ..] => Ok(Frame::Clock(echo.try_into().or(Err(Bad))?)),
        [STATE, world, a, b, crafts @ ..] => Ok(Frame::State {
            world: *world,
            ack: u16::from_le_bytes([*a, *b]),
            crafts: records(crafts)?,
        }),
        _ => Err(Bad),
    }
}

fn records(mut rest: &[u8]) -> Result<Vec<Craft>, Bad> {
    let mut crafts = Vec::new();
    while let [seat, len, a, b, c, d, after @ ..] = rest {
        if crafts.len() == SEATS {
            return Err(Bad);
        }
        let (body, next) = after.split_at_checked(usize::from(*len)).ok_or(Bad)?;
        crafts.push(Craft::new(*seat, u32::from_le_bytes([*a, *b, *c, *d]), body).ok_or(Bad)?);
        rest = next;
    }
    if rest.is_empty() {
        Ok(crafts)
    } else {
        Err(Bad)
    }
}

/// The same shape both ways: from a browser `number` is the last packet it got, from here it is this packet's own.
pub fn state<'a>(world: u8, number: u16, crafts: impl Iterator<Item = &'a Craft>) -> Vec<u8> {
    let mut out = Vec::with_capacity(272);
    out.extend([STATE, world]);
    out.extend(number.to_le_bytes());
    for craft in crafts {
        out.extend([craft.seat, craft.len]);
        out.extend(craft.tick.to_le_bytes());
        out.extend(craft.body());
    }
    out
}

pub fn clock(echo: [u8; 8], now: u32) -> Vec<u8> {
    let mut out = vec![CLOCK];
    out.extend(echo);
    out.extend(now.to_le_bytes());
    out
}

#[derive(Debug, Serialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Tell<'a> {
    Welcome {
        v: u32,
        code: &'a str,
        seat: u8,
        token: &'a str,
        now: u32,
        /// Ticks since this player was last heard from.
        away: u32,
        progress: Option<&'a Progress>,
    },
    Kit {
        seat: u8,
        kit: &'a str,
    },
    Room(RoomView<'a>),
    Emote {
        now: u32,
        seat: u8,
        id: &'a str,
    },
    Duck {
        now: u32,
        from: u8,
        to: u8,
    },
    Item {
        now: u32,
        seat: u8,
        body: &'a str,
    },
    Bye {
        why: Why,
    },
}

impl Tell<'_> {
    pub fn text(&self) -> String {
        serde_json::to_string(self).expect("plain structs with string keys always serialise")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    BadMessage,
    OldPage,
    OldServer,
    NoRoom,
    /// Only for a voice: the token holds no seat.
    NoSeat,
    Full,
    Busy,
    Elsewhere,
    Idle,
    Left,
    Restart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseView {
    Lobby,
    Loading,
    Race,
}

/// Everything there is to know about a room. Sent whole whenever any of it changes.
#[derive(Debug, Serialize)]
pub struct RoomView<'a> {
    pub world: u32,
    pub now: u32,
    pub phase: PhaseView,
    pub host: u8,
    pub anyone: bool,
    pub closing: bool,
    pub setup: &'a Setup,
    pub load: u32,
    pub again: Option<u32>,
    pub players: Vec<PlayerView<'a>>,
    pub race: Option<RaceView<'a>>,
}

#[derive(Debug, Serialize)]
pub struct PlayerView<'a> {
    pub seat: u8,
    pub name: &'a str,
    pub rules: u32,
    pub ready: bool,
    pub loaded: bool,
    pub away: bool,
    pub points: u32,
}

#[derive(Debug, Serialize)]
pub struct RaceView<'a> {
    pub race: u32,
    pub course: &'a str,
    pub laps: u8,
    pub catch_up: bool,
    pub more: &'a str,
    pub start: u32,
    pub last_lap: Option<u32>,
    pub ends: Option<u32>,
    pub over: bool,
    /// In grid order, the front row first.
    pub riders: Vec<RiderView<'a>>,
}

#[derive(Debug, Serialize)]
pub struct RiderView<'a> {
    pub seat: u8,
    pub name: &'a str,
    pub finish: Option<u32>,
    pub place: Option<u8>,
    pub points: u32,
}

#[cfg(test)]
#[path = "protocol_tests.rs"]
pub mod tests;
