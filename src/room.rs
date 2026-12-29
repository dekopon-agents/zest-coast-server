//! The rules of a room: who is in it, when a race starts, who won. No sockets and no clock of its own: whoever drives
//! it says what time it is.
use crate::protocol::{
    Craft, Hello, PhaseView, PlayerView, Progress, RaceView, RiderView, RoomView, SEATS, Say,
    Setup, TICKS_PER_SECOND, Tell, VERSION, Why, state,
};

/// Milliseconds since the room opened.
pub type Ms = u64;
/// One socket, for as long as the server runs. A player who comes back has a new one.
pub type Conn = u64;

/// How long a seat, and the progress in it, waits for a player who dropped.
pub const KEEP_SEAT: Ms = 60_000;
/// After this long nobody waits for a player who is away, host or not.
pub const AWAY: Ms = 10_000;
pub const LOADING: Ms = 20_000;
/// Three on the clock, and one for the news to arrive.
pub const COUNTDOWN: Ms = 4_000;
/// Notice before the last lap changes the course.
const LAST_LAP_NOTICE: Ms = 1_000;
/// How long a finish waits for the others to report past it.
pub const SETTLE: Ms = 2_000;
const DEAD_HEAT_TICKS: u32 = 3;
pub const AFTER_FIRST: Ms = 45_000;
/// After a race, whoever wants another waits this long for the rest.
pub const AGAIN: Ms = 20_000;
const LONGEST_RACE: Ms = 15 * 60_000;
/// No course can be lapped in less. Keeps a made-up finish from ending everyone's race.
const FASTEST_LAP: Ms = 10_000;
pub const EMPTY: Ms = 60_000;
/// The same once the server is stopping, when nobody gains by the wait.
pub const EMPTY_AT_THE_END: Ms = 5_000;
pub const QUIET: Ms = 30 * 60_000;
/// How far ahead of the room a browser's clock may run before its word is refused.
const AHEAD: Ms = 500;
/// A craft not heard from for this long is left out of packets.
const FRESH: Ms = 500;
/// Packets on their way to one player before the rest wait, about two thirds of a second. Every hop to a phone has a
/// buffer, and only the phone knows what has come out at the end.
const IN_FLIGHT: u16 = 20;
/// Room for the packets in flight. A power of two, so that it still fits when the numbers wrap.
const SENT_AT: usize = 32;

pub fn tick(at: Ms) -> u32 {
    u32::try_from(at * u64::from(TICKS_PER_SECOND) / 1000).unwrap_or(u32::MAX)
}

#[derive(Debug)]
pub enum Out {
    One(Conn, String),
    All(String),
    /// Everybody but this one. Worth nothing late, so it is left out for somebody who is behind.
    Others(Conn, String),
    /// The last word on a socket.
    Bye(Conn, Why),
}

struct Player {
    id: u32,
    seat: u8,
    token: String,
    name: String,
    kit: String,
    rules: u32,
    conn: Option<Conn>,
    /// Since when the socket has been gone.
    dropped: Option<Ms>,
    /// Since when nobody has been looking: no socket, or a hidden tab.
    away: Option<Ms>,
    ready: bool,
    loaded: u32,
    points: u32,
    craft: Option<(Ms, Craft)>,
    sent: u16,
    acked: u16,
    /// When each packet in flight was sent, by the end of its number. None for one that wouldn't be answered at once.
    sent_at: [Option<Ms>; SENT_AT],
}

impl Player {
    fn away_for(&self, now: Ms) -> Ms {
        self.away.map_or(0, |since| now.saturating_sub(since))
    }
}

struct Rider {
    id: u32,
    seat: u8,
    name: String,
    progress: Option<Progress>,
    /// The tick, and when we heard.
    finish: Option<(u32, Ms)>,
    place: Option<u8>,
    points: u32,
}

struct Race {
    number: u32,
    setup: Setup,
    start: Ms,
    last_lap: Option<u32>,
    ends: Option<Ms>,
    over: bool,
    /// The tick and place of the latest finisher to be given one.
    latest: Option<(u32, u8)>,
    riders: Vec<Rider>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Lobby,
    /// Until everyone has loaded this much, or this time.
    Loading {
        load: u32,
        until: Ms,
    },
    Race,
}

pub struct Room {
    code: String,
    setup: Setup,
    phase: Phase,
    players: Vec<Player>,
    race: Option<Race>,
    host: u32,
    anyone: bool,
    closing: bool,
    /// Goes up whenever there is something new to load.
    load: u32,
    next_id: u32,
    races: u32,
    /// Goes up when the water under everybody changes: a new course, a race, the end of one. Anything said in an
    /// earlier world is too late to count.
    world: u32,
    /// When the votes for another race stop waiting for the rest.
    again: Option<Ms>,
    /// The last sign that somebody still wants this room.
    stirred: Ms,
    empty: Option<Ms>,
    changed: bool,
    out: Vec<Out>,
}

impl Room {
    pub fn new(code: String, setup: Setup) -> Self {
        Self {
            code,
            setup,
            phase: Phase::Lobby,
            players: Vec::new(),
            race: None,
            host: 0,
            anyone: false,
            closing: false,
            load: 1,
            next_id: 1,
            races: 0,
            world: 1,
            again: None,
            stirred: 0,
            empty: Some(0),
            changed: false,
            out: Vec::new(),
        }
    }

    /// What to send since the last call.
    pub fn drain(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.out)
    }

    /// Only on the beat: eight players answering each other's news would otherwise send it all round dozens of times.
    fn tell(&mut self, now: Ms) {
        if std::mem::take(&mut self.changed) {
            let text = Tell::Room(self.view(now)).text();
            self.out.push(Out::All(text));
        }
    }

    /// Give up the seats of players who have been gone too long.
    fn expire(&mut self, now: Ms) {
        while let Some(at) = self
            .players
            .iter()
            .position(|p| p.dropped.is_some_and(|since| now >= since + KEEP_SEAT))
        {
            self.remove(now, at);
        }
    }

    /// Take a seat, or take back the one this token holds. `token` is for a new player.
    pub fn join(&mut self, now: Ms, conn: Conn, hello: Hello, token: String) -> Result<(), Why> {
        self.expire(now);
        let known = self
            .players
            .iter()
            .position(|p| Some(&p.token) == hello.token.as_ref());
        let mut changed_kit = known.is_none();
        let mut heard = None;
        let at = if let Some(at) = known {
            let player = &mut self.players[at];
            if let Some(older) = player.conn.replace(conn) {
                self.out.push(Out::Bye(older, Why::Elsewhere));
            }
            heard = player.craft.map(|(heard, _)| heard).or(player.dropped);
            player.name = hello.name;
            player.rules = hello.rules;
            (player.dropped, player.away) = (None, None);
            (player.loaded, player.sent, player.acked) = (0, 0, 0);
            player.sent_at = [None; SENT_AT];
            player.craft = None;
            if player.kit != hello.kit {
                player.kit = hello.kit;
                changed_kit = true;
            }
            at
        } else {
            let seat = self.free_seat().ok_or(Why::Full)?;
            let id = self.next_id;
            self.next_id += 1;
            if self.players.is_empty() {
                self.host = id;
            }
            self.players.push(Player {
                id,
                seat,
                token,
                name: hello.name,
                kit: hello.kit,
                rules: hello.rules,
                conn: Some(conn),
                dropped: None,
                away: None,
                ready: false,
                loaded: 0,
                points: 0,
                craft: None,
                sent: 0,
                acked: 0,
                sent_at: [None; SENT_AT],
            });
            self.players.len() - 1
        };
        self.greet(now, at, conn, heard.map_or(0, |since| tick(now - since)));
        if changed_kit {
            self.show_kit(at);
        }
        self.stirred = now;
        self.empty = None;
        self.changed = true;
        Ok(())
    }

    /// A rider who left is still in the race and its results, known to every page by the seat. Nobody else sits there
    /// while it can be helped; once the race is over the one who left makes way.
    fn free_seat(&mut self) -> Option<u8> {
        let free: Vec<u8> = (0..SEATS)
            .filter_map(|s| u8::try_from(s).ok())
            .filter(|s| self.players.iter().all(|p| p.seat != *s))
            .collect();
        let Some(race) = &mut self.race else {
            return free.first().copied();
        };
        let ridden = |s: &u8| race.riders.iter().any(|r| r.seat == *s);
        if let Some(clean) = free.iter().find(|s| !ridden(s)) {
            return Some(*clean);
        }
        let seat = *free.first().filter(|_| race.over)?;
        race.riders.retain(|r| r.seat != seat);
        Some(seat)
    }

    fn greet(&mut self, now: Ms, at: usize, conn: Conn, away: u32) {
        let player = &self.players[at];
        let running = self.race.as_ref().filter(|race| !race.over);
        let progress = running.and_then(|race| {
            race.riders
                .iter()
                .find(|r| r.id == player.id)?
                .progress
                .as_ref()
        });
        let welcome = Tell::Welcome {
            v: VERSION,
            code: &self.code,
            seat: player.seat,
            token: &player.token,
            now: tick(now),
            away,
            progress,
        };
        self.out.push(Out::One(conn, welcome.text()));
        for other in self.players.iter().filter(|p| p.id != player.id) {
            self.out.push(Out::One(
                conn,
                Tell::Kit {
                    seat: other.seat,
                    kit: &other.kit,
                }
                .text(),
            ));
        }
    }

    fn show_kit(&mut self, at: usize) {
        let Player { seat, kit, .. } = &self.players[at];
        self.load += 1;
        self.out
            .push(Out::All(Tell::Kit { seat: *seat, kit }.text()));
        self.changed = true;
    }

    /// The socket has gone. The seat is kept for a while.
    pub fn dropped(&mut self, now: Ms, conn: Conn) {
        let Some(player) = self.players.iter_mut().find(|p| p.conn == Some(conn)) else {
            return;
        };
        player.conn = None;
        player.dropped = Some(now);
        player.away.get_or_insert(now);
        self.changed = true;
        if self.players.iter().all(|p| p.conn.is_none()) {
            self.empty = Some(now);
        }
    }

    fn remove(&mut self, now: Ms, at: usize) {
        let gone = self.players.remove(at);
        if gone.id == self.host
            && let Some(next) = self.players.iter().min_by_key(|p| (p.away.is_some(), p.id))
        {
            self.host = next.id;
        }
        if self.players.iter().all(|p| p.conn.is_none()) {
            self.empty.get_or_insert(now);
        }
        self.changed = true;
    }

    pub fn hear(&mut self, now: Ms, conn: Conn, say: Say) {
        let Some(at) = self.players.iter().position(|p| p.conn == Some(conn)) else {
            return;
        };
        if say.world().is_some_and(|world| world != self.world) {
            return;
        }
        let player = &mut self.players[at];
        if !matches!(say, Say::Progress(_)) {
            self.stirred = now;
        }
        match say {
            Say::Hello(_) => {}
            Say::Kit { kit } => {
                if player.kit != kit {
                    player.kit = kit;
                    self.show_kit(at);
                }
            }
            Say::Setup(setup) => {
                if self.may_lead(at) && self.phase == Phase::Lobby {
                    self.set_up(setup);
                }
            }
            Say::Switch { setup, .. } => self.switch(now, at, setup),
            Say::Ready { on, .. } => {
                self.changed |= player.ready != on;
                player.ready = on;
                if on && self.race.as_ref().is_some_and(|race| race.over) {
                    self.again.get_or_insert(now + AGAIN);
                }
            }
            Say::Loaded { load } => {
                let load = load.min(self.load).max(player.loaded);
                self.changed |= player.loaded != load;
                player.loaded = load;
            }
            Say::Start { .. } => {
                if self.may_lead(at) {
                    self.line_up(now);
                }
            }
            Say::Progress(progress) => self.progress(now, at, progress),
            Say::Finish { tick, .. } => self.finish(now, at, tick),
            Say::Emote { id, .. } => self.out.push(Out::All(
                Tell::Emote {
                    now: tick(now),
                    seat: self.players[at].seat,
                    id: &id,
                }
                .text(),
            )),
            Say::Duck { to, .. } => self.out.push(Out::All(
                Tell::Duck {
                    now: tick(now),
                    from: self.players[at].seat,
                    to,
                }
                .text(),
            )),
            Say::Item { body, .. } => self.item(now, at, conn, &body),
            Say::Awake { on } => {
                self.changed |= player.away.is_some() == on;
                if !on {
                    // Answered on waking, these would say how long the nap was.
                    player.sent_at = [None; SENT_AT];
                }
                player.away = if on { None } else { player.away.or(Some(now)) };
            }
            Say::Leave => {
                self.out.push(Out::Bye(conn, Why::Left));
                self.remove(now, at);
            }
        }
    }

    /// Take on what the host wants next, and say whether there is anything new to load. What is in `more` is for the
    /// browsers to know, so any change to it might be.
    fn set_up(&mut self, setup: Setup) -> bool {
        let fresh = self.setup.course != setup.course || self.setup.more != setup.more;
        if fresh {
            self.load += 1;
            for player in &mut self.players {
                player.sent_at = [None; SENT_AT];
            }
            self.new_world();
        }
        self.changed |= self.setup != setup;
        self.setup = setup;
        fresh
    }

    /// Another course, and a race on it as soon as everyone has loaded. A race that is on is called off: no places, no
    /// points, as if it had never started.
    fn switch(&mut self, now: Ms, at: usize, setup: Setup) {
        let racing = self.phase == Phase::Race;
        let may = if racing {
            self.players[at].id == self.host
        } else {
            self.may_lead(at)
        };
        // A server that is stopping would call this race off and could start no other.
        if !may || self.closing {
            return;
        }
        let fresh = self.set_up(setup);
        if racing {
            self.race = None;
            if !fresh {
                self.new_world();
            }
        }
        if racing || fresh {
            // From the start again, so that everyone has the whole time to load this one.
            self.phase = Phase::Lobby;
        }
        self.line_up(now);
    }

    /// Straight on to everybody else. A late friend riding about has nothing to throw.
    fn item(&mut self, now: Ms, at: usize, conn: Conn, body: &str) {
        let Player { id, seat, .. } = self.players[at];
        let race = self.race.as_ref().filter(|race| !race.over);
        if race.is_some_and(|race| race.riders.iter().any(|r| r.id == id)) {
            let now = tick(now);
            self.out
                .push(Out::Others(conn, Tell::Item { now, seat, body }.text()));
        }
    }

    /// Whose token this is: the player's number, which nobody else ever gets, and the seat.
    pub fn holder(&self, token: &str) -> Option<(u32, u8)> {
        let player = self.players.iter().find(|p| p.token == token)?;
        Some((player.id, player.seat))
    }

    pub fn seated(&self, id: u32) -> bool {
        self.players.iter().any(|p| p.id == id)
    }

    /// How many are gone or hidden, their seats kept.
    pub fn away(&self) -> usize {
        self.players.iter().filter(|p| p.away.is_some()).count()
    }

    /// Where a player's own craft is. Anything else in the packet isn't theirs to say. Gives back how long ago the
    /// packet was sent that this is the first to acknowledge.
    pub fn moved(
        &mut self,
        now: Ms,
        conn: Conn,
        world: u8,
        ack: u16,
        crafts: &[Craft],
    ) -> Option<Ms> {
        let here = world == low(self.world);
        let player = self.players.iter_mut().find(|p| p.conn == Some(conn))?;
        let mut trip = None;
        if player.sent.wrapping_sub(ack) <= player.sent.wrapping_sub(player.acked) {
            if ack != player.acked {
                trip = player.sent_at[slot(ack)].map(|at| now.saturating_sub(at));
            }
            player.acked = ack;
        }
        for craft in crafts
            .iter()
            .filter(|c| here && c.seat == player.seat && c.tick <= tick(now + AHEAD))
        {
            if player.craft.is_none_or(|(_, last)| craft.tick > last.tick) {
                player.craft = Some((now, *craft));
            }
        }
        trip
    }

    /// The others, for one player, unless there is nothing new or too much is already on its way.
    pub fn packet(&mut self, now: Ms, conn: Conn) -> Option<Vec<u8>> {
        let at = self.players.iter().position(|p| p.conn == Some(conn))?;
        let me = &self.players[at];
        let number = me.sent.wrapping_add(1);
        if number.wrapping_sub(me.acked) > IN_FLIGHT {
            return None;
        }
        let others = self
            .players
            .iter()
            .filter(|p| p.id != me.id && p.rules == me.rules);
        let crafts: Vec<&Craft> = others
            .filter_map(|p| p.craft.as_ref())
            .filter(|(heard, _)| now < heard + FRESH)
            .map(|(_, craft)| craft)
            .collect();
        if crafts.is_empty() {
            return None;
        }
        let packet = state(low(self.world), number, crafts.into_iter());
        let me = &mut self.players[at];
        me.sent = number;
        // A page that is hidden, or still loading, answers when it is done with that.
        let answers = me.away.is_none() && me.loaded >= self.load;
        me.sent_at[slot(number)] = answers.then_some(now);
        Some(packet)
    }

    /// Whatever time alone brings. Called about thirty times a second.
    pub fn beat(&mut self, now: Ms) {
        self.expire(now);
        let anyone = self
            .players
            .iter()
            .any(|p| p.id == self.host && p.away_for(now) >= AWAY);
        self.changed |= anyone != self.anyone;
        self.anyone = anyone;
        match self.phase {
            Phase::Lobby => {
                let (mut here, mut ready) = (0, 0);
                for player in self
                    .players
                    .iter()
                    .filter(|p| p.away.is_none() && self.rides(p))
                {
                    here += 1;
                    ready += usize::from(player.ready);
                }
                // One player alone may ask for another race, but not by accident for the first.
                let all = ready == here && here > usize::from(self.race.is_none());
                let waited = self.again.is_some_and(|again| now >= again);
                if ready > 0 && (all || waited) {
                    self.line_up(now);
                } else if waited {
                    self.again = None;
                    self.changed = true;
                }
            }
            Phase::Loading { load, until } => {
                let (mut here, mut loaded) = (0, 0);
                for player in self
                    .players
                    .iter()
                    .filter(|p| p.away.is_none() && self.rides(p))
                {
                    here += 1;
                    loaded += usize::from(player.loaded >= load);
                }
                // With nobody looking there is nobody to say so, and it waits.
                if (here > 0 && loaded == here) || now >= until {
                    self.go(now);
                }
            }
            Phase::Race => self.judge(now),
        }
        self.tell(now);
    }

    /// No new races, not even one that is loading: once this one is over, so is the room.
    pub fn close(&mut self) {
        self.changed |= !self.closing;
        self.closing = true;
        if matches!(self.phase, Phase::Loading { .. }) {
            self.phase = Phase::Lobby;
        }
    }

    /// Whether the room is done, and what to tell anyone still in it.
    pub fn over(&self, now: Ms) -> Option<Why> {
        let running = self.phase == Phase::Race;
        let wait = if self.closing {
            EMPTY_AT_THE_END
        } else {
            EMPTY
        };
        if self.empty.is_some_and(|since| now >= since + wait)
            || (!running && now >= self.stirred + QUIET)
        {
            Some(Why::Idle)
        } else if self.closing && !running && self.again.is_none_or(|again| now >= again) {
            Some(Why::Restart)
        } else {
            None
        }
    }

    fn may_lead(&self, at: usize) -> bool {
        self.anyone || self.players[at].id == self.host
    }

    /// Two versions of the rules can't race each other. The host's page decides, so that nobody else can stop a race,
    /// or while the host is away the page of whoever has been here longest.
    fn rides(&self, player: &Player) -> bool {
        let host = self.players.iter().find(|p| p.id == self.host);
        let longest = self
            .players
            .iter()
            .filter(|p| self.anyone && p.away.is_none())
            .min_by_key(|p| p.id);
        longest
            .or(host)
            .is_some_and(|leader| leader.rules == player.rules)
    }

    fn line_up(&mut self, now: Ms) {
        if self.phase == Phase::Lobby && !self.closing {
            self.phase = Phase::Loading {
                load: self.load,
                until: now + LOADING,
            };
            self.again = None;
            self.changed = true;
        }
    }

    fn go(&mut self, now: Ms) {
        let mut grid: Vec<&Player> = self
            .players
            .iter()
            .filter(|p| self.rides(p) && p.away_for(now) < AWAY)
            .collect();
        self.changed = true;
        if grid.is_empty() {
            self.phase = Phase::Lobby;
            return;
        }
        // The evening's leader starts at the back.
        grid.sort_by_key(|p| (p.points, p.id));
        let riders = grid
            .iter()
            .map(|p| Rider {
                id: p.id,
                seat: p.seat,
                name: p.name.clone(),
                progress: None,
                finish: None,
                place: None,
                points: 0,
            })
            .collect();
        let start = now + COUNTDOWN;
        self.races += 1;
        self.race = Some(Race {
            number: self.races,
            last_lap: (self.setup.laps == 1).then(|| tick(start)),
            setup: self.setup.clone(),
            start,
            ends: None,
            over: false,
            latest: None,
            riders,
        });
        self.phase = Phase::Race;
        self.new_world();
        for player in &mut self.players {
            player.ready = false;
        }
    }

    /// Where anybody was in the old one means nothing here.
    fn new_world(&mut self) {
        self.world += 1;
        for player in &mut self.players {
            player.craft = None;
        }
    }

    fn progress(&mut self, now: Ms, at: usize, progress: Progress) {
        let id = self.players[at].id;
        let Some(race) = self.race.as_mut().filter(|r| !r.over && now >= r.start) else {
            return;
        };
        let Some(rider) = race
            .riders
            .iter_mut()
            .find(|r| r.id == id && r.finish.is_none())
        else {
            return;
        };
        let ridden = FASTEST_LAP * u64::from(race.setup.laps.saturating_sub(1));
        if race.last_lap.is_none()
            && now >= race.start + ridden
            && progress.lap.saturating_add(1) >= race.setup.laps
        {
            race.last_lap = Some(tick(now + LAST_LAP_NOTICE));
            self.changed = true;
        }
        rider.progress = Some(progress);
    }

    fn finish(&mut self, now: Ms, at: usize, crossed: u32) {
        let id = self.players[at].id;
        let Some(race) = self.race.as_mut().filter(|r| !r.over) else {
            return;
        };
        let soonest = race.start + FASTEST_LAP * u64::from(race.setup.laps);
        let Some(rider) = race
            .riders
            .iter_mut()
            .find(|r| r.id == id && r.finish.is_none())
        else {
            return;
        };
        if (tick(soonest)..=tick(now + AHEAD)).contains(&crossed) {
            rider.finish = Some((crossed, now));
            race.ends.get_or_insert(now + AFTER_FIRST);
            self.changed = true;
        }
    }

    fn judge(&mut self, now: Ms) {
        let Some(race) = &mut self.race else { return };
        // Once somebody has finished, the ones who are away get less patience.
        let patience = if race.ends.is_some() { AWAY } else { KEEP_SEAT };
        let still: Vec<&Player> = race
            .riders
            .iter()
            .filter(|r| r.finish.is_none())
            .filter_map(|r| self.players.iter().find(|p| p.id == r.id))
            .collect();
        let done = !still.iter().any(|p| p.away_for(now) < patience)
            || race.ends.is_some_and(|ends| now >= ends)
            || now >= race.start + LONGEST_RACE;

        let field = u32::try_from(race.riders.len()).unwrap_or(0);
        let mut given = race.riders.iter().filter(|r| r.place.is_some()).count();
        loop {
            let next = race
                .riders
                .iter_mut()
                .filter(|r| r.place.is_none())
                .filter_map(|r| r.finish.map(|(tick, heard)| (tick, heard, r)));
            let Some((crossed, heard, rider)) = next.min_by_key(|(tick, _, r)| (*tick, r.seat))
            else {
                break;
            };
            let past = |p: &&Player| {
                p.away.is_some()
                    || p.craft
                        .is_some_and(|(_, craft)| craft.tick > crossed + DEAD_HEAT_TICKS)
            };
            if !done && now < heard + SETTLE && !still.iter().all(past) {
                break;
            }
            // A place once shown never changes, so a finish that arrives late goes behind it.
            let place = match race.latest {
                Some((tick, place)) if tick.abs_diff(crossed) <= DEAD_HEAT_TICKS => place,
                _ => u8::try_from(given + 1).unwrap_or(u8::MAX),
            };
            if race.latest.is_none_or(|(_, latest)| latest != place) {
                race.latest = Some((crossed, place));
            }
            rider.place = Some(place);
            given += 1;
            self.changed = true;
        }
        if !done {
            return;
        }
        let mut rest: Vec<&mut Rider> = race
            .riders
            .iter_mut()
            .filter(|r| r.place.is_none())
            .collect();
        rest.sort_by(|a, b| distance(b).total_cmp(&distance(a)));
        for (behind, rider) in rest.into_iter().enumerate() {
            rider.place = u8::try_from(given + behind + 1).ok();
        }
        for rider in &mut race.riders {
            rider.points = field + 1 - rider.place.map_or(field, u32::from);
            if let Some(player) = self.players.iter_mut().find(|p| p.id == rider.id) {
                player.points += rider.points;
            }
        }
        race.over = true;
        self.phase = Phase::Lobby;
        self.again = Some(now + AGAIN);
        self.new_world();
        self.stirred = now;
        self.changed = true;
    }

    fn view(&self, now: Ms) -> RoomView<'_> {
        RoomView {
            world: self.world,
            now: tick(now),
            phase: match self.phase {
                Phase::Lobby => PhaseView::Lobby,
                Phase::Loading { .. } => PhaseView::Loading,
                Phase::Race => PhaseView::Race,
            },
            host: self
                .players
                .iter()
                .find(|p| p.id == self.host)
                .map_or(0, |p| p.seat),
            anyone: self.anyone,
            closing: self.closing,
            setup: &self.setup,
            load: self.load,
            again: self.again.map(tick),
            players: self
                .players
                .iter()
                .map(|p| PlayerView {
                    seat: p.seat,
                    name: &p.name,
                    rules: p.rules,
                    ready: p.ready,
                    loaded: p.loaded >= self.load,
                    away: p.away.is_some(),
                    points: p.points,
                })
                .collect(),
            race: self.race.as_ref().map(|race| RaceView {
                race: race.number,
                course: &race.setup.course,
                laps: race.setup.laps,
                catch_up: race.setup.catch_up,
                more: &race.setup.more,
                start: tick(race.start),
                last_lap: race.last_lap,
                ends: race.ends.map(tick),
                over: race.over,
                riders: race
                    .riders
                    .iter()
                    .map(|r| RiderView {
                        seat: r.seat,
                        name: &r.name,
                        finish: r.finish.map(|(tick, _)| tick),
                        place: r.place,
                        points: r.points,
                    })
                    .collect(),
            }),
        }
    }
}

fn low(world: u32) -> u8 {
    world.to_le_bytes()[0]
}

fn slot(number: u16) -> usize {
    usize::from(number) % SENT_AT
}

fn distance(rider: &Rider) -> f64 {
    rider.progress.as_ref().map_or(f64::NEG_INFINITY, |p| p.at)
}

#[cfg(test)]
#[path = "room_tests.rs"]
mod tests;
