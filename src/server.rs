//! Sockets, tasks and time. One task per room and one per socket. Every queue between them has a bound, and nothing a
//! room does ever waits for a socket.
use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::serve::ListenerExt;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tokio::time::{MissedTickBehavior, interval, interval_at, sleep, timeout};

use crate::protocol::{self, Craft, Frame, Hello, MAX_MESSAGE, SPOKEN, Say, Tell, Why};
use crate::room::{Conn, Ms, Out, Room};
use crate::stats::{Held, Stats, add};
use crate::voice::{self, Board, Ice};

const ROOMS: usize = 12;
/// Sockets without a seat. With 8 seats in each of 12 rooms that makes 150, and strangers can't use up the seats.
const STRANGERS: usize = 54;
/// The same for voice, on top.
const VOICE_STRANGERS: usize = 16;
const BEAT: Duration = Duration::from_micros(33_333);
const HELLO_WITHIN: Duration = Duration::from_secs(10);
const WRONG_CODE: Duration = Duration::from_secs(1);
/// Browsers answer a ping even from a hidden tab, so silence means the device has gone.
const PING: Duration = Duration::from_secs(5);
const SILENCE: Duration = Duration::from_secs(15);
const STUCK: Duration = Duration::from_secs(10);
const FAREWELL: Duration = Duration::from_secs(2);
/// Packets: a second's worth at once, then sixty a second. Beyond that they are read slowly and thrown away.
const PACKETS: (f64, f64) = (60.0, 60.0);
/// Everything else, which can't be thrown away: a finish may be among it. It is read as fast as this and no faster.
const WORDS: (f64, f64) = (30.0, 5.0);
/// Things thrown, and hits: this many at once, then so many a second. Beyond that they are thrown away. Seven others at
/// full tilt come to 28 a second for each player, on top of 30 packets.
const ITEMS: (f64, f64) = (10.0, 4.0);
/// Notes between voices: enough at once to meet three others, then so many a second. None can be thrown away, so beyond
/// that they are read no faster.
const SIGNALS: (f64, f64) = (100.0, 10.0);
/// Somebody with this many words still waiting gets no items: losing one is better than losing the connection.
const BEHIND: usize = OUTBOX / 2;
const OUTBOX: usize = 64;
const FLOOD_PAUSE: Duration = Duration::from_millis(2);
const LAST_RACES: Duration = Duration::from_secs(5 * 60);

/// No I, L, O, 0 or 1.
const ALPHABET: &[u8; 31] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const CODE: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Open,
    /// Races finish, nothing starts.
    Closing,
    Shut,
}

pub struct App {
    /// Touched when a room opens, closes or is joined, never while it is played in.
    rooms: Mutex<HashMap<String, mpsc::Sender<In>>>,
    strangers: Arc<Semaphore>,
    /// None when voice is off.
    voice: Option<Ice>,
    voice_strangers: Arc<Semaphore>,
    origins: Vec<String>,
    stage: watch::Sender<Stage>,
    conns: AtomicU64,
    stats: Stats,
}

enum In {
    Join {
        conn: Conn,
        hello: Hello,
        outbox: Outbox,
        seated: oneshot::Sender<Result<Instant, Why>>,
    },
    Say(Conn, Say),
    Moved(Conn, u8, u16, Vec<Craft>),
    Gone(Conn),
    /// Whose token is this? None if it holds no seat.
    Voice {
        token: String,
        answer: oneshot::Sender<Option<Place>>,
    },
}

/// A seat, for the voice of whoever has it.
struct Place {
    player: u32,
    seat: u8,
    board: Arc<Board>,
}

/// How a room reaches one player. Dropping it closes the socket once what is in it has gone.
struct Outbox {
    words: mpsc::Sender<Utf8Bytes>,
    /// Only ever the newest packet: a slow phone skips the ones between.
    packet: watch::Sender<Bytes>,
}

struct Inbox {
    words: mpsc::Receiver<Utf8Bytes>,
    packet: watch::Receiver<Bytes>,
}

impl App {
    pub fn new(origins: &str, voice: Option<Ice>) -> Arc<Self> {
        Arc::new(Self {
            rooms: Mutex::default(),
            strangers: Arc::new(Semaphore::new(STRANGERS)),
            voice,
            voice_strangers: Arc::new(Semaphore::new(VOICE_STRANGERS)),
            origins: origins
                .split(',')
                .map(|o| o.trim().trim_end_matches('/').to_owned())
                .filter(|o| !o.is_empty())
                .collect(),
            stage: watch::Sender::new(Stage::Open),
            conns: AtomicU64::new(0),
            stats: Stats::default(),
        })
    }

    fn rooms(&self) -> MutexGuard<'_, HashMap<String, mpsc::Sender<In>>> {
        self.rooms.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The caller's origin, if it is one of ours. Browsers don't apply CORS to sockets, so this is the only check there is.
    fn origin<'h>(&self, headers: &'h HeaderMap) -> Option<&'h str> {
        let origin = headers.get(header::ORIGIN)?.to_str().ok()?;
        let any_port = |ours: &str| {
            matches!(ours, "http://localhost" | "http://127.0.0.1")
                && origin
                    .strip_prefix(ours)
                    .is_some_and(|port| port.starts_with(':'))
        };
        self.origins
            .iter()
            .any(|ours| ours == origin || any_port(ours))
            .then_some(origin)
    }

    /// A wrong code is answered slowly, so that nobody can try them all.
    async fn find_room(&self, code: &str) -> Result<mpsc::Sender<In>, Why> {
        let found = self.rooms().get(&code.to_ascii_uppercase()).cloned();
        if found.is_none() {
            sleep(WRONG_CODE).await;
        }
        found.ok_or(Why::NoRoom)
    }

    /// A place for somebody at the door, or why not.
    fn admit(
        &self,
        headers: &HeaderMap,
        places: &Arc<Semaphore>,
    ) -> Result<OwnedSemaphorePermit, StatusCode> {
        let place = if self.origin(headers).is_none() {
            Err(StatusCode::FORBIDDEN)
        } else {
            Arc::clone(places)
                .try_acquire_owned()
                .or(Err(StatusCode::SERVICE_UNAVAILABLE))
        };
        if place.is_err() {
            add(&self.stats.refused_total, 1);
        }
        place
    }

    fn open_room(self: &Arc<Self>, hello: &Hello) -> Result<mpsc::Sender<In>, Why> {
        let setup = hello.setup.clone().ok_or(Why::BadMessage)?;
        let mut rooms = self.rooms();
        if *self.stage.borrow() != Stage::Open {
            return Err(Why::Restart);
        }
        if rooms.len() >= ROOMS {
            return Err(Why::Busy);
        }
        let code = loop {
            let code = code();
            if !rooms.contains_key(&code) {
                break code;
            }
        };
        let (to, from) = mpsc::channel(256);
        rooms.insert(code.clone(), to.clone());
        add(&self.stats.rooms_opened_total, 1);
        tokio::spawn(run(
            Arc::clone(self),
            Room::new(code.clone(), setup),
            code,
            from,
        ));
        Ok(to)
    }
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system has a random source");
    bytes
}

fn code() -> String {
    let mut code = String::new();
    while code.len() < CODE {
        // 248 is the last multiple of 31 in a byte; keeping the rest would favour the first few letters.
        code.extend(
            random::<16>()
                .into_iter()
                .filter(|b| *b < 248)
                .take(CODE - code.len())
                .map(|b| char::from(ALPHABET[usize::from(b) % ALPHABET.len()])),
        );
    }
    code
}

fn token() -> String {
    random::<16>().iter().map(|b| format!("{b:02x}")).collect()
}

/// Takes the room off the list however its task ends, a panic included.
struct Listed {
    app: Arc<App>,
    code: String,
    board: Arc<Board>,
}

impl Drop for Listed {
    fn drop(&mut self) {
        self.app.rooms().remove(&self.code);
        self.board.close(Why::NoRoom);
    }
}

async fn run(app: Arc<App>, mut room: Room, code: String, mut inbox: mpsc::Receiver<In>) {
    let board = Arc::new(Board::default());
    let listed = Listed {
        app: Arc::clone(&app),
        code,
        board: Arc::clone(&board),
    };
    let stats = &app.stats;
    let _open = Held::new(&stats.rooms);
    let mut away = Held::none(&stats.players_away);
    let opened = Instant::now();
    let since = || Ms::try_from(opened.elapsed().as_millis()).unwrap_or(Ms::MAX);
    let mut stage = app.stage.subscribe();
    let mut outboxes: HashMap<Conn, Outbox> = HashMap::new();
    let mut beat = interval(BEAT);
    beat.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            due = beat.tick() => {
                if due.elapsed() > Duration::from_millis(10) {
                    add(&stats.late_beats_total, 1);
                }
                let now = since();
                let stage = *stage.borrow_and_update();
                if stage != Stage::Open {
                    room.close();
                }
                room.beat(now);
                away.set(room.away() as u64);
                if let Some(why) = if stage == Stage::Shut { Some(Why::Restart) } else { room.over(now) } {
                    deliver(&mut room, &mut outboxes, now, stats);
                    board.close(why);
                    // Off the list first, so that nobody joins a room that is saying goodbye.
                    drop(listed);
                    let bye = Utf8Bytes::from(Tell::Bye { why }.text());
                    for outbox in outboxes.values() {
                        outbox.words.try_send(bye.clone()).ok();
                    }
                    return;
                }
                board.keep(|player| room.seated(player));
                for (conn, outbox) in &outboxes {
                    if let Some(packet) = room.packet(now, *conn) {
                        outbox.packet.send_replace(packet.into());
                    }
                }
            }
            Some(said) = inbox.recv() => match said {
                In::Join { conn, hello, outbox, seated } => {
                    let answer = room.join(since(), conn, hello, token());
                    if answer.is_ok() {
                        outboxes.insert(conn, outbox);
                    }
                    if seated.send(answer.map(|()| opened)).is_err() {
                        room.dropped(since(), conn);
                        outboxes.remove(&conn);
                    }
                }
                In::Say(conn, say) => room.hear(since(), conn, say),
                In::Moved(conn, world, ack, crafts) => {
                    if let Some(trip) = room.moved(since(), conn, world, ack, &crafts) {
                        stats.round_trips.add(trip);
                    }
                }
                In::Gone(conn) => {
                    outboxes.remove(&conn);
                    room.dropped(since(), conn);
                }
                In::Voice { token, answer } => {
                    let place = room.holder(&token).map(|(player, seat)| Place { player, seat, board: Arc::clone(&board) });
                    // They may have hung up meanwhile.
                    answer.send(place).ok();
                }
            },
        }
        deliver(&mut room, &mut outboxes, since(), stats);
    }
}

fn deliver(room: &mut Room, outboxes: &mut HashMap<Conn, Outbox>, now: Ms, stats: &Stats) {
    let mut slow = Vec::new();
    let mut put = |conn: Conn, outbox: &Outbox, text: Utf8Bytes| {
        if outbox.words.try_send(text).is_err() {
            slow.push(conn);
        }
    };
    for out in room.drain() {
        match out {
            Out::One(conn, text) => {
                if let Some(outbox) = outboxes.get(&conn) {
                    put(conn, outbox, text.into());
                }
            }
            Out::All(text) => {
                let text = Utf8Bytes::from(text);
                for (conn, outbox) in &*outboxes {
                    put(*conn, outbox, text.clone());
                }
            }
            Out::Others(from, text) => {
                let text = Utf8Bytes::from(text);
                for (conn, outbox) in outboxes.iter().filter(|(conn, _)| **conn != from) {
                    if outbox.words.capacity() > OUTBOX - BEHIND {
                        put(*conn, outbox, text.clone());
                    } else {
                        add(&stats.items_skipped_total, 1);
                    }
                }
            }
            Out::Bye(conn, why) => {
                if let Some(outbox) = outboxes.remove(&conn) {
                    put(conn, &outbox, Tell::Bye { why }.text().into());
                }
            }
        }
    }
    for conn in slow {
        if outboxes.remove(&conn).is_some() {
            add(&stats.slow_total, 1);
            room.dropped(now, conn);
        }
    }
}

async fn play(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let stranger = match app.admit(&headers, &app.strangers) {
        Ok(stranger) => stranger,
        Err(status) => return status.into_response(),
    };
    upgrade
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .read_buffer_size(4096)
        .write_buffer_size(0)
        .on_upgrade(move |socket| async move {
            let _open = Held::new(&app.stats.sockets);
            let (mut to, mut from) = socket.split();
            let visited = visit(&app, stranger, &mut to, &mut from).await;
            part(&app.stats, visited, to, from).await;
        })
}

/// The end of a socket, with the reason for somebody who never got a seat.
async fn part(stats: &Stats, visited: Result<(), Why>, mut to: To, mut from: From) {
    if let Err(why) = visited {
        add(&stats.refused_total, 1);
        let bye = Message::Text(Tell::Bye { why }.text().into());
        timeout(STUCK, async { to.send(bye).await.ok() }).await.ok();
    }
    timeout(STUCK, to.close()).await.ok();
    // Hanging up with packets still unread resets the connection, and the goodbye is lost with it.
    timeout(FAREWELL, async {
        while let Some(Ok(_)) = from.next().await {}
    })
    .await
    .ok();
}

type To = SplitSink<WebSocket, Message>;
type From = SplitStream<WebSocket>;

/// One socket from hello to goodbye. An error is for somebody who never got a seat.
async fn visit(
    app: &Arc<App>,
    stranger: OwnedSemaphorePermit,
    to: &mut To,
    from: &mut From,
) -> Result<(), Why> {
    let Ok(Some(Ok(Message::Text(first)))) = timeout(HELLO_WITHIN, from.next()).await else {
        return Err(Why::BadMessage);
    };
    let hello = protocol::hello(&first)?;
    let room = match &hello.room {
        None => app.open_room(&hello)?,
        Some(code) => app.find_room(code).await?,
    };
    let conn = app.conns.fetch_add(1, Relaxed);
    let (words, words_in) = mpsc::channel(OUTBOX);
    let (packet, packet_in) = watch::channel(Bytes::new());
    let (seated, answer) = oneshot::channel();
    let join = In::Join {
        conn,
        hello,
        outbox: Outbox { words, packet },
        seated,
    };
    // A room that closed while we were on our way is no room.
    room.send(join).await.or(Err(Why::NoRoom))?;
    let opened = answer.await.or(Err(Why::NoRoom))??;
    drop(stranger);
    let _playing = Held::new(&app.stats.players);
    let (clock, clock_in) = mpsc::channel(4);
    let inbox = Inbox {
        words: words_in,
        packet: packet_in,
    };
    tokio::select! {
        () = listen(app, conn, from, &room, opened, &clock) => {}
        () = talk(&app.stats, to, inbox, clock_in) => {}
    }
    room.send(In::Gone(conn)).await.ok();
    Ok(())
}

struct Allowance {
    left: f64,
    most: f64,
    a_second: f64,
    at: Instant,
}

impl Allowance {
    fn new((most, a_second): (f64, f64), at: Instant) -> Self {
        Self {
            left: most,
            most,
            a_second,
            at,
        }
    }

    fn take(&mut self, now: Instant) -> bool {
        self.left = self
            .most
            .min(self.left + (now - self.at).as_secs_f64() * self.a_second);
        self.at = now;
        let some = self.left >= 1.0;
        if some {
            self.left -= 1.0;
        }
        some
    }
}

/// Until the socket closes, goes silent or says something that isn't ours.
async fn listen(
    app: &App,
    conn: Conn,
    from: &mut From,
    room: &mpsc::Sender<In>,
    opened: Instant,
    clock: &mpsc::Sender<Bytes>,
) {
    let (mut packets, mut words, mut items) = (
        Allowance::new(PACKETS, opened),
        Allowance::new(WORDS, opened),
        Allowance::new(ITEMS, opened),
    );
    while let Ok(Some(Ok(message))) = timeout(SILENCE, from.next()).await {
        let now = Instant::now();
        add(&app.stats.messages_in_total, 1);
        let heard = match message {
            Message::Text(text) => match protocol::say(&text) {
                Ok(Say::Item { .. }) if !items.take(now) => {
                    add(&app.stats.dropped_total, 1);
                    sleep(FLOOD_PAUSE).await;
                    true
                }
                // Not counted with the words, or a food fight would hold up its own finish.
                Ok(say @ Say::Item { .. }) => room.send(In::Say(conn, say)).await.is_ok(),
                Ok(say) => {
                    while !words.take(Instant::now()) {
                        sleep(Duration::from_millis(50)).await;
                    }
                    room.send(In::Say(conn, say)).await.is_ok()
                }
                Err(protocol::Bad) => false,
            },
            Message::Binary(_) | Message::Ping(_) | Message::Pong(_) if !packets.take(now) => {
                add(&app.stats.dropped_total, 1);
                sleep(FLOOD_PAUSE).await;
                true
            }
            Message::Binary(bytes) => match protocol::frame(&bytes) {
                Ok(Frame::Clock(echo)) => {
                    let ms = u32::try_from((now - opened).as_millis()).unwrap_or(u32::MAX);
                    clock.try_send(protocol::clock(echo, ms).into()).ok();
                    true
                }
                // A busy room can miss a packet: there is another behind it.
                Ok(Frame::State { world, ack, crafts }) => {
                    room.try_send(In::Moved(conn, world, ack, crafts)).ok();
                    true
                }
                Err(protocol::Bad) => false,
            },
            Message::Ping(_) | Message::Pong(_) => true,
            Message::Close(_) => return,
        };
        if !heard {
            add(&app.stats.hung_up_total, 1);
            return;
        }
    }
}

/// Until the room drops our outbox or the other end stops taking what it is sent.
async fn talk(stats: &Stats, to: &mut To, mut inbox: Inbox, mut clock: mpsc::Receiver<Bytes>) {
    let mut ping = interval(PING);
    loop {
        let message = tokio::select! {
            biased;
            Some(reply) = clock.recv() => Message::Binary(reply),
            word = inbox.words.recv() => match word {
                Some(word) => Message::Text(word),
                None => return,
            },
            Ok(()) = inbox.packet.changed() => Message::Binary(inbox.packet.borrow_and_update().clone()),
            _ = ping.tick() => Message::Ping(Bytes::new()),
        };
        if !put(stats, to, message).await {
            return;
        }
    }
}

/// Whether the other end took it.
async fn put(stats: &Stats, to: &mut To, message: Message) -> bool {
    add(&stats.messages_out_total, 1);
    add(
        &stats.bytes_out_total,
        match &message {
            Message::Text(text) => text.len(),
            Message::Binary(bytes) => bytes.len(),
            Message::Ping(_) | Message::Pong(_) | Message::Close(_) => 0,
        },
    );
    matches!(timeout(STUCK, to.send(message)).await, Ok(Ok(())))
}

/// A socket of its own for voice, so that connecting two browsers never holds up a craft or a finish.
async fn voice(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if app.voice.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let stranger = match app.admit(&headers, &app.voice_strangers) {
        Ok(stranger) => stranger,
        Err(status) => return status.into_response(),
    };
    upgrade
        .max_message_size(voice::MAX_MESSAGE)
        .max_frame_size(voice::MAX_MESSAGE)
        .read_buffer_size(4096)
        .write_buffer_size(0)
        .on_upgrade(move |socket| async move {
            let _open = Held::new(&app.stats.sockets);
            let (mut to, mut from) = socket.split();
            let visited = match &app.voice {
                Some(ice) => speak(&app, ice, stranger, &mut to, &mut from).await,
                None => Ok(()),
            };
            part(&app.stats, visited, to, from).await;
        })
}

/// One voice from hello to goodbye. An error is for somebody who never got to speak.
async fn speak(
    app: &App,
    ice: &Ice,
    stranger: OwnedSemaphorePermit,
    to: &mut To,
    from: &mut From,
) -> Result<(), Why> {
    let Ok(Some(Ok(Message::Text(first)))) = timeout(HELLO_WITHIN, from.next()).await else {
        return Err(Why::BadMessage);
    };
    let hello = voice::hello(&first)?;
    let room = app.find_room(&hello.room).await?;
    let (answer, asked) = oneshot::channel();
    let ask = In::Voice {
        token: hello.token,
        answer,
    };
    room.send(ask).await.or(Err(Why::NoRoom))?;
    let Some(Place {
        player,
        seat,
        board,
    }) = asked.await.or(Err(Why::NoRoom))?
    else {
        sleep(WRONG_CODE).await;
        return Err(Why::NoSeat);
    };
    let id = token();
    let (words, words_in) = mpsc::channel(voice::OUTBOX);
    board.join(id.clone(), player, seat, words)?;
    drop(stranger);
    let _speaking = Held::new(&app.stats.voices);
    tokio::select! {
        () = overhear(&app.stats, &board, &id, from) => {}
        () = pass_on(&app.stats, ice, &board, (&id, seat), to, words_in) => {}
    }
    board.leave(&id);
    Ok(())
}

/// Until the socket closes, goes silent or says something that isn't ours.
async fn overhear(stats: &Stats, board: &Board, id: &str, from: &mut From) {
    let mut signals = Allowance::new(SIGNALS, Instant::now());
    while let Ok(Some(Ok(message))) = timeout(SILENCE, from.next()).await {
        add(&stats.messages_in_total, 1);
        if matches!(message, Message::Close(_)) {
            return;
        }
        while !signals.take(Instant::now()) {
            sleep(Duration::from_millis(50)).await;
        }
        match message {
            Message::Ping(_) | Message::Pong(_) | Message::Close(_) => {}
            Message::Text(text) if let Ok(signal) = voice::signal(&text) => {
                add(&stats.signals_total, 1);
                board.relay(id, &signal);
            }
            Message::Text(_) | Message::Binary(_) => {
                add(&stats.hung_up_total, 1);
                return;
            }
        }
    }
}

/// Until the board drops our outbox or the other end stops taking what it is sent.
async fn pass_on(
    stats: &Stats,
    ice: &Ice,
    board: &Board,
    (id, seat): (&str, u8),
    to: &mut To,
    mut words: mpsc::Receiver<Utf8Bytes>,
) {
    let mut ping = interval(PING);
    let every = |period| interval_at(tokio::time::Instant::now() + period, period);
    let (mut renew, mut remind) = (every(voice::RENEW), every(voice::REMIND));
    let mut message = Message::Text(ice.welcome(id, seat));
    while put(stats, to, message).await {
        message = tokio::select! {
            biased;
            word = words.recv() => match word {
                Some(word) => Message::Text(word),
                None => return,
            },
            _ = renew.tick() => Message::Text(ice.renewed(id)),
            _ = remind.tick() => Message::Text(board.here()),
            _ = ping.tick() => Message::Ping(Bytes::new()),
        };
    }
}

/// For the page to ask whether anybody is home.
fn open_to(app: &App, headers: &HeaderMap, body: impl IntoResponse) -> Response {
    let mut response = body.into_response();
    let out = response.headers_mut();
    out.insert(header::VARY, header::HeaderValue::from_static("Origin"));
    out.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    if app.origin(headers).is_some()
        && let Some(origin) = headers.get(header::ORIGIN)
    {
        out.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
    }
    response
}

async fn healthz(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    open_to(&app, &headers, "ok\n")
}

async fn status(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let status = serde_json::json!({
        "server": env!("CARGO_PKG_VERSION"),
        "protocols": SPOKEN,
        "voice": app.voice.is_some(),
        "open": *app.stage.borrow() == Stage::Open,
        "rooms": app.stats.rooms.load(Relaxed),
        "most_rooms": ROOMS,
        "players": app.stats.players.load(Relaxed),
    });
    open_to(
        &app,
        &headers,
        (
            [(header::CONTENT_TYPE, "application/json")],
            status.to_string(),
        ),
    )
}

/// Serves until `stop`, then lets races finish. Metrics have a port of their own so the public one can't show them.
pub async fn serve(
    app: Arc<App>,
    public: TcpListener,
    metrics: TcpListener,
    stop: impl Future<Output = ()>,
) -> io::Result<()> {
    let doors = Router::new()
        .route("/play", get(play))
        .route("/voice", get(voice))
        .route("/healthz", get(healthz))
        .route("/status", get(status))
        .with_state(Arc::clone(&app));
    let counters = Router::new()
        .route(
            "/metrics",
            get(|State(app): State<Arc<App>>| async move { app.stats.text() }),
        )
        .with_state(Arc::clone(&app));
    let public = public.tap_io(|tcp| {
        // Without this a packet can sit and wait for the next one.
        tcp.set_nodelay(true).ok();
    });
    tokio::select! {
        failed = async { axum::serve(public, doors).await } => failed,
        failed = async { axum::serve(metrics, counters).await } => failed,
        () = async { stop.await; wind_down(&app).await } => Ok(()),
    }
}

async fn wind_down(app: &App) {
    eprintln!(
        "stopping: no new races, {} rooms open",
        app.stats.rooms.load(Relaxed)
    );
    app.stage.send_replace(Stage::Closing);
    let empty = async {
        while app.stats.rooms.load(Relaxed) > 0 {
            sleep(Duration::from_millis(100)).await;
        }
    };
    if timeout(LAST_RACES, empty).await.is_err() {
        eprintln!("stopping: races still running, ending them");
    }
    app.stage.send_replace(Stage::Shut);
    let hung_up = async {
        while app.stats.sockets.load(Relaxed) > 0 {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(5), hung_up).await.ok();
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
