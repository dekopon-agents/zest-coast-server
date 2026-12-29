use serde_json::{Value, json};

use super::*;

const ME: &str = "5e0f3a9c1b7d2468a0b1c2d3e4f50617";
const FRIEND: &str = "c4d5e6f708192a3b4c5d6e7f80912a3b";
const STUN: &str = "stun:turn.example.com:3478";
const TURN: &str =
    "turn:turn.example.com:3478?transport=udp, turns:turn.example.com:5349?transport=tcp";

fn examples(list: &str) -> Vec<Value> {
    let all: Value = serde_json::from_str(include_str!("../protocol/examples.json")).unwrap();
    all["voice"][list].as_array().unwrap().clone()
}

fn said(text: &Utf8Bytes) -> Value {
    serde_json::from_str(text).unwrap()
}

/// Somebody at the board, and what they were told.
struct Seat {
    id: String,
    told: mpsc::Receiver<Utf8Bytes>,
}

fn sit(board: &Board, player: u32) -> Result<Seat, Why> {
    let (outbox, told) = mpsc::channel(OUTBOX);
    let id = format!("voice {player}.{}", board.voices().list.len());
    board.join(id.clone(), player, u8::try_from(player).unwrap(), outbox)?;
    Ok(Seat { id, told })
}

impl Seat {
    fn all(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.told.try_recv().ok())
            .map(|text| said(&text))
            .collect()
    }

    fn last(&mut self) -> Value {
        self.all().pop().unwrap()
    }
}

fn note(to: &str) -> Signal {
    Signal {
        to: to.into(),
        body: "x".into(),
    }
}

#[test]
fn what_browsers_say_is_understood() {
    let [first, rest @ ..] = &examples("from_browser")[..] else {
        panic!("no examples")
    };
    assert_eq!(hello(&first["text"].to_string()).unwrap().room, "K7M2QX");
    for example in rest {
        let text = &example["text"];
        let Signal { to, body } = signal(&text.to_string()).unwrap();
        assert_eq!(
            (json!(to), json!(body)),
            (text["to"].clone(), text["body"].clone())
        );
    }
}

#[test]
fn what_the_server_says_matches_its_examples() {
    let ice = Ice::new(STUN, TURN, "north-wind").unwrap();
    // The passwords in the examples run out at these times.
    let at = |seconds: u64| Duration::from_secs(seconds) - PASS;
    let view = |id, seat| VoiceView { id, seat };
    let offer = r#"{"type":"offer","sdp":"v=0\r\n"}"#;
    let real = [
        Tell::Welcome {
            v: VERSION,
            id: ME,
            seat: 2,
            ice: ice.servers(ME, at(1_767_000_900)),
        }
        .text(),
        Tell::Voices {
            voices: vec![view(FRIEND, 0), view(ME, 2)],
        }
        .text(),
        Tell::Signal {
            from: FRIEND,
            seat: 0,
            body: offer,
        }
        .text(),
        Tell::Ice {
            ice: ice.servers(ME, at(1_767_001_500)),
        }
        .text(),
        bye(Why::NoSeat),
    ];
    let examples = examples("from_server");
    assert_eq!(examples.len(), real.len());
    for (example, real) in examples.iter().zip(&real) {
        assert_eq!(example["text"], said(real), "{}", example["name"]);
    }
}

#[test]
fn what_makes_no_sense_is_refused() {
    let named = |v: u32| json!({"t": "hello", "v": v, "room": "K7M2QX", "token": ""}).to_string();
    assert_eq!(hello(&named(0)), Err(Why::OldPage));
    assert_eq!(hello(&named(2)), Err(Why::OldServer));
    for bad in [
        "",
        "{",
        r#"{"t":"hello","v":1}"#,
        r#"{"t":"signal","v":1,"to":"a","body":"b"}"#,
    ] {
        assert_eq!(hello(bad), Err(Why::BadMessage), "{bad}");
    }
    let body = |body: String| signal(&json!({"t": "signal", "to": ME, "body": body}).to_string());
    assert!(body("x".repeat(MAX_BODY)).is_ok());
    assert_eq!(body("x".repeat(MAX_BODY + 1)), Err(Bad));
    assert_eq!(body("a\nb".into()), Err(Bad));
    assert_eq!(signal(&named(1)), Err(Bad));
}

#[test]
fn settings_that_cannot_work_are_refused() {
    let empty = Ice::new("", " , ", "").unwrap();
    assert!(empty.servers(ME, Duration::ZERO).is_empty());
    assert!(
        Ice::new(STUN, TURN, "").is_err(),
        "a relay without a secret"
    );
    assert!(
        Ice::new(STUN, "", "north-wind").is_err(),
        "a secret for nothing"
    );
    assert!(Ice::new(TURN, "", "").is_err());
    let error = Ice::new("", "turn.example.com", "north-wind")
        .err()
        .unwrap();
    assert!(!error.contains("north-wind"), "{error}");
}

#[test]
fn a_note_says_who_it_is_really_from_and_reaches_nobody_else() {
    let board = Board::default();
    let [mut a, mut b, mut c] = [0, 1, 2].map(|player| sit(&board, player).unwrap());
    for seat in [&mut a, &mut b, &mut c] {
        assert_eq!(seat.last()["voices"].as_array().unwrap().len(), 3);
    }
    board.relay(&a.id, &note(&b.id));
    assert_eq!(
        b.all(),
        [json!({"t": "signal", "from": a.id, "seat": 0, "body": "x"})]
    );
    // To nobody, to oneself, and from somebody who isn't here.
    board.relay(&a.id, &note("voice 9"));
    board.relay(&a.id, &note(&a.id));
    board.relay("voice 9", &note(&b.id));
    for seat in [&mut a, &mut b, &mut c] {
        assert!(seat.all().is_empty());
    }
}

#[test]
fn four_can_talk_and_a_second_tab_takes_the_place_of_the_first() {
    let board = Board::default();
    let mut seats: Vec<Seat> = (0..4).map(|player| sit(&board, player).unwrap()).collect();
    assert_eq!(sit(&board, 4).err(), Some(Why::Full));
    let again = sit(&board, 0).unwrap();
    assert_eq!(seats[0].last(), json!({"t": "bye", "why": "elsewhere"}));
    // What was meant for the old one, or comes from it, is lost.
    seats[1].all();
    board.relay(&seats[1].id, &note(&seats[0].id));
    board.relay(&seats[0].id, &note(&seats[1].id));
    assert!(seats[1].all().is_empty());
    // Nor does its socket, closing at last, take the new one along.
    board.leave(&seats[0].id);
    assert!(board.voices().list.iter().any(|v| v.id == again.id));
    board.leave(&again.id);
    assert_eq!(seats[1].last()["voices"].as_array().unwrap().len(), 3);
    assert!(sit(&board, 4).is_ok());
}

#[test]
fn whoever_does_not_listen_is_dropped_and_the_others_hear_of_it() {
    let board = Board::default();
    let (mut a, mut deaf) = (sit(&board, 0).unwrap(), sit(&board, 1).unwrap());
    a.all();
    for _ in 0..OUTBOX {
        board.relay(&a.id, &note(&deaf.id));
    }
    assert_eq!(a.last()["voices"].as_array().unwrap().len(), 1);
    assert_eq!(deaf.all().len(), OUTBOX);
    assert!(deaf.told.is_closed());
}

#[test]
fn a_voice_lasts_as_long_as_its_seat_and_its_room() {
    let board = Board::default();
    let (mut a, mut b) = (sit(&board, 0).unwrap(), sit(&board, 1).unwrap());
    a.all();
    board.keep(|_| true);
    assert!(a.all().is_empty(), "nothing changed");
    board.keep(|player| player == 0);
    assert_eq!(b.last(), json!({"t": "bye", "why": "left"}));
    assert_eq!(a.last()["voices"].as_array().unwrap().len(), 1);
    board.close(Why::Restart);
    board.close(Why::NoRoom);
    assert_eq!(a.all(), [json!({"t": "bye", "why": "restart"})]);
    assert_eq!(sit(&board, 2).err(), Some(Why::NoRoom));
}
