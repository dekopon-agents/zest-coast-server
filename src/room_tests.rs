use serde_json::Value;

use super::*;
use crate::protocol::tests::example;
use crate::protocol::{Frame, frame};

/// A room and a clock that moves when told to. Players are known by their connection.
struct Table {
    room: Room,
    now: Ms,
    heard: Vec<(Option<Conn>, Value)>,
}

impl Table {
    fn new() -> Self {
        let setup = Setup {
            course: "sunny-side-up".into(),
            laps: 2,
            catch_up: true,
        };
        Self {
            room: Room::new("K7M2QX".into(), setup),
            now: 0,
            heard: Vec::new(),
        }
    }

    /// A room with this many players, on connections 1, 2 and so on, in seats 0, 1 and so on.
    fn with(players: u64) -> Self {
        let mut table = Self::new();
        for conn in 1..=players {
            table.join(conn).unwrap();
        }
        table
    }

    fn join(&mut self, conn: Conn) -> Result<(), Why> {
        self.enter(conn, 7, None)
    }

    fn back(&mut self, conn: Conn, as_player: Conn) {
        self.enter(conn, 7, Some(format!("token {as_player}")))
            .unwrap();
    }

    fn enter(&mut self, conn: Conn, rules: u32, token: Option<String>) -> Result<(), Why> {
        let name = ["Deke", "Pip", "Limey"]
            .get(conn as usize - 1)
            .map_or_else(|| format!("P{conn}"), |n| (*n).into());
        let hello = Hello {
            v: 1,
            rules,
            name,
            kit: "{}".into(),
            room: None,
            token,
            setup: None,
        };
        self.room
            .join(self.now, conn, hello, format!("token {conn}"))?;
        self.listen();
        Ok(())
    }

    fn say(&mut self, conn: Conn, say: Say) {
        self.room.hear(self.now, conn, say);
        self.listen();
    }

    fn drop(&mut self, conn: Conn) {
        self.room.dropped(self.now, conn);
        self.listen();
    }

    fn listen(&mut self) {
        self.room.tell(self.now);
        for out in self.room.drain() {
            self.heard.push(match out {
                Out::One(conn, text) => (Some(conn), serde_json::from_str(&text).unwrap()),
                Out::All(text) => (None, serde_json::from_str(&text).unwrap()),
                Out::Bye(conn, why) => (
                    Some(conn),
                    serde_json::from_str(&Tell::Bye { why }.text()).unwrap(),
                ),
            });
        }
    }

    fn wait(&mut self, ms: Ms) {
        let until = self.now + ms;
        while self.now < until {
            self.now = until.min(self.now + 33);
            self.room.beat(self.now);
            self.listen();
        }
    }

    /// The room as everybody last heard it.
    fn view(&self) -> &Value {
        &self
            .heard
            .iter()
            .rev()
            .find(|(_, m)| m["t"] == "room")
            .unwrap()
            .1
    }

    fn to(&self, conn: Conn, t: &str) -> Option<&Value> {
        self.heard
            .iter()
            .rev()
            .find(|(to, m)| *to == Some(conn) && m["t"] == t)
            .map(|(_, m)| m)
    }

    fn phase(&self) -> &str {
        self.view()["phase"].as_str().unwrap()
    }

    fn places(&self) -> Vec<Option<u64>> {
        self.view()["race"]["riders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["place"].as_u64())
            .collect()
    }

    fn load(&mut self, conn: Conn) {
        let load = u32::try_from(self.view()["load"].as_u64().unwrap()).unwrap();
        self.say(conn, Say::Loaded { load });
    }

    /// Straight to the first tick of a race with everyone in it.
    fn race(players: u64) -> Self {
        let mut table = Self::with(players);
        for conn in 1..=players {
            table.load(conn);
        }
        table.start(1);
        table.wait(33 + COUNTDOWN);
        assert_eq!(table.phase(), "race");
        table
    }

    fn at(&mut self, conn: Conn, tick: u32) {
        let craft = Craft::new(u8::try_from(conn - 1).unwrap(), tick, &[1, 2, 3]).unwrap();
        self.room
            .moved(self.now, conn, low(self.room.world), 0, &[craft]);
    }

    fn progress(&mut self, conn: Conn, lap: u8, at: f64) {
        self.say(
            conn,
            Say::Progress(Progress {
                world: self.room.world,
                lap,
                at,
                keep: format!("{at} m"),
            }),
        );
    }

    /// Everyone rides on for this long and says so.
    fn ride(&mut self, conns: &[Conn], ms: Ms) {
        self.wait(ms);
        for conn in conns {
            self.at(*conn, tick(self.now));
        }
    }

    fn finish(&mut self, conn: Conn, tick: u32) {
        let world = self.room.world;
        self.say(conn, Say::Finish { world, tick });
    }

    fn start(&mut self, conn: Conn) {
        let world = self.room.world;
        self.say(conn, Say::Start { world });
    }

    fn ready(&mut self, conn: Conn) {
        let world = self.room.world;
        self.say(conn, Say::Ready { world, on: true });
    }

    /// A race that everyone has just finished.
    fn raced(players: u64) -> Self {
        let mut table = Self::race(players);
        table.wait(40_000);
        let line = tick(table.now);
        for conn in 1..=players {
            table.finish(conn, line);
        }
        table.wait(33);
        assert_eq!(table.phase(), "lobby");
        table
    }
}

#[test]
fn a_whole_race_as_in_the_examples() {
    let mut t = Table::with(2);
    t.load(1);
    t.ready(1);
    assert_eq!(*t.view(), example("from_server", "lobby"));

    t.join(3).unwrap();
    for conn in 1..=3 {
        t.load(conn);
        t.ready(conn);
    }
    // The race is lined up on the next beat, and starts on the one after.
    t.now = 21_000 - 33;
    t.wait(33);
    assert_eq!(t.phase(), "loading");
    t.now = 21_000;
    t.room.beat(t.now);
    t.listen();
    assert_eq!(
        (t.phase(), &t.view()["race"]["start"]),
        ("race", &Value::from(1500))
    );

    t.wait(70_000 - t.now);
    t.progress(2, 1, 700.0);
    t.progress(3, 0, 600.0);
    t.wait(162_190 - t.now);
    t.finish(2, 9733);
    t.finish(1, 9731);
    for conn in 1..=3 {
        t.at(conn, 9740);
    }
    t.wait(45_100);
    assert_eq!(
        *t.view(),
        example("from_server", "results with a dead heat")
    );
}

#[test]
fn a_host_who_vanishes_does_not_hold_the_room() {
    let mut t = Table::race(2);
    t.wait(68_000 - t.now);
    t.drop(1);
    t.room.close();
    t.now = 68_000;
    t.wait(AWAY);
    let (view, example) = (t.view(), example("from_server", "last lap"));
    for key in [
        "phase", "host", "anyone", "closing", "players", "load", "world",
    ] {
        assert_eq!(view[key], example[key], "{key}");
    }

    let mut t = Table::with(3);
    t.start(2);
    assert_eq!(t.phase(), "lobby");
    t.say(1, Say::Awake { on: false });
    t.wait(AWAY - 100);
    t.start(2);
    assert_eq!(t.phase(), "lobby");
    t.wait(200);
    t.start(2);
    assert_eq!(t.phase(), "loading");

    // Leaving for good passes the job to whoever is awake and came first.
    let mut t = Table::with(3);
    t.say(2, Say::Awake { on: false });
    t.say(1, Say::Leave);
    assert_eq!(
        (
            t.view()["host"].as_u64(),
            t.to(1, "bye").unwrap()["why"].as_str()
        ),
        (Some(2), Some("left"))
    );
}

#[test]
fn a_start_waits_for_loading_but_not_for_ever() {
    let mut t = Table::with(3);
    t.say(3, Say::Awake { on: false });
    t.load(1);
    t.start(1);
    t.wait(LOADING - 100);
    assert_eq!(t.phase(), "loading");
    t.load(2);
    t.wait(33);
    // Player 3 has been asleep the whole time: not waited for, and not on the grid.
    assert_eq!((t.phase(), t.places().len()), ("race", 2));

    let mut t = Table::with(2);
    t.load(1);
    t.start(1);
    // Somebody new must not make everyone load again.
    t.wait(LOADING - 100);
    t.join(3).unwrap();
    assert_eq!(t.phase(), "loading");
    t.wait(200);
    assert_eq!((t.phase(), t.places().len()), ("race", 3));
    let start = t.view()["race"]["start"].as_u64().unwrap();
    assert!(
        start >= u64::from(tick(t.now)) + 200,
        "everyone needs to hear of it first"
    );
}

#[test]
fn a_late_friend_rides_about_and_joins_the_next_race() {
    let mut t = Table::race(2);
    t.join(3).unwrap();
    assert_eq!(
        (
            t.places().len(),
            t.view()["players"].as_array().unwrap().len()
        ),
        (2, 3)
    );
    t.wait(30_000);
    t.finish(3, tick(t.now));
    assert!(t.view()["race"]["ends"].is_null());
    t.at(3, tick(t.now));
    assert!(t.room.packet(t.now, 1).is_some());
}

#[test]
fn a_dropped_player_comes_back_to_the_same_race() {
    let mut t = Table::race(2);
    t.wait(20_000);
    t.progress(2, 1, 432.0);
    t.drop(2);
    t.wait(KEEP_SEAT - 1000);
    t.back(12, 2);
    let welcome = t.to(12, "welcome").unwrap();
    assert_eq!(
        (
            welcome["seat"].as_u64(),
            welcome["progress"]["keep"].as_str()
        ),
        (Some(1), Some("432 m"))
    );
    // Gone long enough for the browser to put them back at the last gate.
    assert!(welcome["away"].as_u64().unwrap() >= 59 * 60);
    t.finish(12, tick(t.now));
    assert!(t.view()["race"]["riders"][1]["finish"].is_u64());

    let mut t = Table::with(2);
    t.drop(2);
    t.wait(KEEP_SEAT + 100);
    assert_eq!(t.view()["players"].as_array().unwrap().len(), 1);
    t.back(12, 2);
    assert_ne!(t.to(12, "welcome").unwrap()["token"], "token 2");
}

#[test]
fn nobody_takes_the_seat_of_a_rider_who_left_the_race() {
    let mut t = Table::race(2);
    t.say(2, Say::Leave);
    t.join(3).unwrap();
    assert_eq!(t.to(3, "welcome").unwrap()["seat"], 2);

    // With no other seat left they wait for the race to end, and then the one who left makes way.
    let mut t = Table::race(8);
    t.say(2, Say::Leave);
    assert_eq!(t.join(9), Err(Why::Full));
    t.wait(40_000);
    for conn in [1, 3, 4, 5, 6, 7, 8] {
        t.finish(conn, tick(t.now));
    }
    t.wait(33);
    t.join(9).unwrap();
    assert_eq!(t.to(9, "welcome").unwrap()["seat"], 1);
    let riders = t.view()["race"]["riders"].as_array().unwrap();
    assert!(riders.iter().all(|r| r["seat"] != 1));
}

#[test]
fn the_newest_of_two_tabs_wins_and_the_older_can_do_nothing() {
    let mut t = Table::with(2);
    t.back(11, 1);
    assert_eq!(t.to(1, "bye").unwrap()["why"], "elsewhere");
    t.say(1, Say::Leave);
    t.drop(1);
    t.start(1);
    assert_eq!(
        (t.phase(), t.view()["players"][0]["away"].as_bool()),
        ("lobby", Some(false))
    );
    t.start(11);
    assert_eq!(t.phase(), "loading");
}

#[test]
fn a_place_waits_until_it_is_certain() {
    let mut t = Table::race(3);
    t.ride(&[1, 2, 3], 40_000);
    let line = tick(t.now);
    t.finish(1, line);
    t.wait(500);
    // Player 2 hasn't reported past the line, and might have crossed it first. So it proves.
    assert_eq!(t.places(), [None, None, None]);
    t.at(3, line + 20);
    t.finish(2, line - 10);
    t.wait(33);
    assert_eq!(t.places(), [Some(2), Some(1), None]);

    // A rider who says nothing holds a place back for two seconds and no longer.
    let mut t = Table::race(2);
    t.ride(&[1, 2], 40_000);
    let line = tick(t.now);
    t.finish(1, line);
    t.wait(SETTLE - 100);
    assert_eq!(t.places(), [None, None]);
    t.wait(200);
    assert_eq!(t.places(), [Some(1), None]);
    // Faster, but heard too late: the place that has been shown stands.
    t.finish(2, line - 60);
    t.wait(33);
    assert_eq!(t.places(), [Some(1), Some(2)]);
}

#[test]
fn a_dead_heat_shares_a_place_and_does_not_spread() {
    let mut t = Table::race(4);
    t.ride(&[1, 2, 3, 4], 40_000);
    let line = tick(t.now);
    for (conn, late) in [(1, 0), (2, 3), (3, 5), (4, 9)] {
        t.finish(conn, line + late);
    }
    t.wait(33);
    // 3 is within three ticks of 2, but not of 1, whose place it would be.
    assert_eq!(t.places(), [Some(1), Some(1), Some(3), Some(4)]);
    assert_eq!(t.view()["race"]["over"], true);
    let points: Vec<_> = t.view()["players"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["points"].as_u64().unwrap())
        .collect();
    assert_eq!(points, [4, 4, 2, 1]);

    // Again: the leaders start at the back.
    t.start(1);
    t.wait(LOADING + 100);
    let grid: Vec<_> = t.view()["race"]["riders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["seat"].as_u64().unwrap())
        .collect();
    assert_eq!(grid, [3, 2, 0, 1]);
}

#[test]
fn a_race_ends_45_seconds_after_the_first_and_places_the_rest_by_distance() {
    let mut t = Table::race(4);
    t.ride(&[1, 2, 3, 4], 40_000);
    t.progress(1, 0, 300.0);
    t.progress(3, 0, 500.0);
    t.finish(2, tick(t.now));
    t.wait(AFTER_FIRST - 100);
    assert_eq!(t.phase(), "race");
    t.wait(200);
    assert_eq!(
        (t.phase(), t.places()),
        ("lobby", vec![Some(3), Some(1), Some(2), Some(4)])
    );
}

#[test]
fn nobody_waits_long_for_a_rider_who_is_away() {
    let mut t = Table::race(2);
    t.ride(&[1, 2], 40_000);
    t.say(2, Say::Awake { on: false });
    t.finish(1, tick(t.now));
    t.wait(AWAY + 100);
    assert_eq!((t.phase(), t.places()), ("lobby", vec![Some(1), Some(2)]));

    // The whole house loses its network at once: the race is still there when it comes back.
    let mut t = Table::race(2);
    t.drop(1);
    t.drop(2);
    t.wait(KEEP_SEAT - 1000);
    t.back(11, 1);
    assert_eq!(t.phase(), "race");
}

#[test]
fn a_made_up_finish_is_ignored() {
    let mut t = Table::race(2);
    t.finish(1, tick(t.now));
    t.wait(30_000);
    t.finish(1, tick(t.now) + 60);
    t.finish(1, 0);
    t.say(
        1,
        Say::Finish {
            world: 1,
            tick: tick(t.now),
        },
    );
    assert!(t.view()["race"]["ends"].is_null());
}

#[test]
fn the_last_lap_is_named_once_and_in_the_future() {
    let mut t = Table::race(2);
    t.wait(30_000);
    t.progress(1, 0, 400.0);
    assert!(t.view()["race"]["last_lap"].is_null());
    t.progress(1, 1, 500.0);
    let named = t.view()["race"]["last_lap"].clone();
    assert_eq!(named, tick(t.now) + 60);
    t.wait(5_000);
    t.progress(2, 1, 500.0);
    t.progress(2, 255, 500.0);
    assert_eq!(t.view()["race"]["last_lap"], named);
}

#[test]
fn a_player_only_moves_their_own_craft_and_never_backwards_or_into_the_future() {
    let mut t = Table::with(2);
    t.wait(10_000);
    let mine = |tick| Craft::new(0, tick, &[9]).unwrap();
    let seen = |t: &mut Table| match t.room.packet(t.now, 2).map(|p| frame(&p)) {
        Some(Ok(Frame::State { crafts, .. })) => {
            crafts.iter().map(|c| (c.seat, c.tick)).collect::<Vec<_>>()
        }
        _ => vec![],
    };
    t.room
        .moved(t.now, 1, 1, 0, &[Craft::new(1, 500, &[]).unwrap()]);
    assert_eq!(seen(&mut t), []);
    for (tick, want) in [
        (600, 600),
        (590, 600),
        (602, 602),
        (640, 602),
        (u32::MAX, 602),
    ] {
        t.room.moved(t.now, 1, 1, 0, &[mine(tick)]);
        assert_eq!(seen(&mut t), [(0, want)], "{tick}");
    }
    t.wait(600);
    assert_eq!(seen(&mut t), []);
}

#[test]
fn a_player_who_stops_reading_is_sent_no_more_until_they_catch_up() {
    let mut t = Table::with(2);
    let mut sent = 0;
    for n in 1..200 {
        t.wait(33);
        t.at(1, n);
        sent += u16::from(t.room.packet(t.now, 2).is_some());
    }
    assert_eq!(sent, IN_FLIGHT);
    // An answer to a packet that was never sent changes nothing.
    t.room.moved(t.now, 2, 1, 3000, &[]);
    assert!(t.room.packet(t.now, 2).is_none());
    t.room.moved(t.now, 2, 1, 5, &[]);
    for _ in 0..5 {
        assert!(t.room.packet(t.now, 2).is_some());
    }
    assert!(t.room.packet(t.now, 2).is_none());
}

#[test]
fn different_rules_never_share_a_race_and_a_guest_cannot_stop_one() {
    let mut t = Table::with(2);
    t.enter(3, u32::MAX, None).unwrap();
    for conn in 1..=2 {
        t.load(conn);
        t.ready(conn);
    }
    t.wait(100);
    assert_eq!((t.phase(), t.places().len()), ("race", 2));
    t.at(1, 1);
    assert!(t.room.packet(t.now, 2).is_some());
    assert!(t.room.packet(t.now, 3).is_none());

    // The host's page turns out to be the old one, and reloads.
    let mut t = Table::with(1);
    t.enter(2, 8, None).unwrap();
    t.enter(11, 8, Some("token 1".into())).unwrap();
    t.start(11);
    t.wait(LOADING + 100);
    assert_eq!(t.places().len(), 2);
}

#[test]
fn a_ninth_player_is_turned_away() {
    let mut t = Table::with(8);
    assert_eq!(t.join(9), Err(Why::Full));
    t.say(4, Say::Leave);
    t.join(9).unwrap();
    assert_eq!(t.to(9, "welcome").unwrap()["seat"], 3);
}

#[test]
fn a_room_ends_when_nobody_wants_it() {
    let mut t = Table::with(2);
    t.drop(1);
    t.wait(EMPTY);
    t.drop(2);
    t.wait(EMPTY - 100);
    assert_eq!(t.room.over(t.now), None);
    t.wait(200);
    assert_eq!(t.room.over(t.now), Some(Why::Idle));

    let mut t = Table::with(2);
    t.wait(QUIET - 1000);
    t.say(1, Say::Awake { on: true });
    t.wait(QUIET - 1000);
    assert_eq!(t.room.over(t.now), None);
    t.wait(2000);
    assert_eq!(t.room.over(t.now), Some(Why::Idle));
}

#[test]
fn a_restart_lets_a_race_finish_and_starts_no_more() {
    let mut t = Table::race(2);
    t.room.close();
    t.ride(&[1, 2], 40_000);
    assert_eq!(t.room.over(t.now), None);
    t.finish(1, tick(t.now));
    t.finish(2, tick(t.now));
    t.wait(33);
    // Long enough to see how it went.
    assert_eq!(
        (t.view()["race"]["over"].as_bool(), t.room.over(t.now)),
        (Some(true), None)
    );
    t.wait(AGAIN);
    assert_eq!(t.room.over(t.now), Some(Why::Restart));

    // Nor does it wait for a race that everybody has left.
    let mut t = Table::race(2);
    t.room.close();
    for conn in 1..=2 {
        t.room.dropped(t.now, conn);
    }
    t.wait(EMPTY_AT_THE_END + 100);
    assert!(t.room.over(t.now).is_some());

    // Nor go on to start one that is loading.
    let mut t = Table::with(2);
    t.start(1);
    assert_eq!(t.phase(), "loading");
    t.room.close();
    t.wait(LOADING);
    assert_eq!(t.room.races, 0);

    let mut t = Table::with(2);
    t.room.close();
    t.start(1);
    assert_eq!(
        (t.phase(), t.room.over(t.now)),
        ("lobby", Some(Why::Restart))
    );
}

#[test]
fn loading_only_goes_forward() {
    let mut t = Table::with(2);
    t.load(1);
    t.load(2);
    t.start(1);
    t.say(2, Say::Loaded { load: 0 });
    t.wait(100);
    assert_eq!(t.phase(), "race");
    let heard = t.heard.len();
    for _ in 0..5 {
        t.say(2, Say::Loaded { load: u32::MAX });
    }
    assert_eq!(t.heard.len(), heard);
}

#[test]
fn a_seat_is_gone_after_a_minute_even_between_beats() {
    let mut t = Table::with(2);
    t.drop(2);
    t.now += KEEP_SEAT + 1;
    t.back(3, 2);
    assert_eq!(t.room.players.last().unwrap().id, 3);
}

#[test]
fn nobody_can_call_the_last_lap_before_it_could_be_ridden() {
    let mut t = Table::race(2);
    t.progress(1, 200, 0.0);
    assert!(t.room.race.as_ref().unwrap().last_lap.is_none());
}

#[test]
fn a_full_room_with_the_longest_names_fits_the_limit() {
    let mut t = Table::raced(8);
    let name = "🍊".repeat(16);
    for player in &mut t.room.players {
        player.name.clone_from(&name);
        player.points = u32::MAX;
    }
    for rider in &mut t.room.race.as_mut().unwrap().riders {
        rider.name.clone_from(&name);
    }
    let long = Tell::Room(t.room.view(t.now)).text().len();
    assert!(long <= 4096, "{long}");
}

#[test]
fn a_race_nobody_finishes_still_ends() {
    let mut t = Table::race(1);
    t.wait(LONGEST_RACE);
    assert_eq!(t.phase(), "lobby");
}

#[test]
fn what_was_said_before_the_world_changed_is_too_late() {
    let mut t = Table::race(2);
    t.wait(40_000);
    let raced = t.room.world;
    let line = tick(t.now);
    t.finish(1, line);
    t.finish(2, line);
    t.wait(33);
    // Taps from the end of the race, still on their way when it ended.
    t.say(1, Say::Start { world: raced });
    t.say(
        2,
        Say::Ready {
            world: raced,
            on: true,
        },
    );
    t.say(
        2,
        Say::Duck {
            world: raced,
            to: 0,
        },
    );
    assert_eq!(
        (t.phase(), t.view()["players"][1]["ready"].as_bool()),
        ("lobby", Some(false))
    );
    assert!(t.heard.iter().all(|(_, m)| m["t"] != "duck"));

    // Everybody is on the new course, except for one packet from the old one.
    let before = low(t.room.world);
    t.at(1, tick(t.now));
    t.say(
        1,
        Say::Setup(Setup {
            course: "cedar-cove".into(),
            laps: 2,
            catch_up: true,
        }),
    );
    assert!(t.room.packet(t.now, 2).is_none());
    let late = Craft::new(0, tick(t.now) + 2, &[]).unwrap();
    t.room.moved(t.now, 1, before, 0, &[late]);
    assert!(t.room.packet(t.now, 2).is_none());
    t.room.moved(t.now, 1, before + 1, 0, &[late]);
    assert!(t.room.packet(t.now, 2).is_some());
}

#[test]
fn again_starts_when_all_have_tapped_or_after_twenty_seconds() {
    let mut t = Table::raced(3);
    t.ready(1);
    t.ready(3);
    t.wait(AGAIN - 100);
    assert_eq!(t.phase(), "lobby");
    t.wait(200);
    assert_ne!(t.phase(), "lobby");

    // The first one in taps while the other is still out.
    let mut t = Table::race(2);
    t.wait(40_000);
    t.finish(1, tick(t.now));
    t.ready(1);
    t.finish(2, tick(t.now));
    t.wait(33);
    assert_eq!(t.phase(), "lobby");
    t.ready(2);
    t.wait(33);
    assert_ne!(t.phase(), "lobby");

    // Nobody wants one, so there is none. A vote after that gives the others twenty seconds more.
    let mut t = Table::raced(2);
    t.wait(5 * 60_000);
    assert_eq!((t.phase(), t.view()["again"].is_null()), ("lobby", true));
    t.ready(2);
    t.wait(AGAIN - 100);
    assert_eq!(t.phase(), "lobby");
    t.wait(200);
    assert_ne!(t.phase(), "lobby");
}

#[test]
fn the_host_can_leave_at_any_moment() {
    let loading = || {
        let mut t = Table::with(3);
        t.start(1);
        t
    };
    let countdown = || {
        let mut t = loading();
        t.wait(LOADING + 100);
        assert!(tick(t.now) < t.view()["race"]["start"].as_u64().unwrap() as u32);
        t
    };
    for leave in [true, false] {
        for mut t in [
            Table::with(3),
            loading(),
            countdown(),
            Table::race(3),
            Table::raced(3),
        ] {
            let before = t.phase().to_owned();
            if leave {
                t.say(1, Say::Leave);
            } else {
                t.drop(1);
                t.wait(AWAY + 100);
            }
            if before == "lobby" {
                t.start(2);
            }
            t.wait(LOADING + COUNTDOWN + 100);
            assert_eq!(t.phase(), "race", "{before}, left {leave}");
            t.wait(30_000);
            let line = tick(t.now);
            t.finish(2, line);
            t.finish(3, line);
            t.wait(KEEP_SEAT);
            assert_eq!(t.view()["race"]["over"], true, "{before}, left {leave}");
        }
    }
}
