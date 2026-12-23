use serde_json::{Value, json};

use super::*;

pub fn examples(list: &str) -> Vec<Value> {
    let all: Value = serde_json::from_str(include_str!("../protocol/examples.json")).unwrap();
    all[list].as_array().unwrap().clone()
}

pub fn example(list: &str, name: &str) -> Value {
    examples(list)
        .into_iter()
        .find(|e| e["name"] == name)
        .unwrap()["text"]
        .clone()
}

pub fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn crafts(means: &Value) -> Vec<Craft> {
    let craft = |c: &Value| {
        Craft::new(
            c["seat"].as_u64().unwrap() as u8,
            c["tick"].as_u64().unwrap() as u32,
            &unhex(c["body"].as_str().unwrap()),
        )
        .unwrap()
    };
    means["crafts"]
        .as_array()
        .unwrap()
        .iter()
        .map(craft)
        .collect()
}

/// Numbers that change on every run, printed on failure by the test that uses them.
pub struct Dice(pub u64);

impl Dice {
    pub fn roll(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % below
    }
}

#[test]
fn every_example_from_a_browser_is_understood() {
    for example in examples("from_browser") {
        let name = &example["name"];
        if let Some(hex) = example["hex"].as_str() {
            let bytes = unhex(hex);
            match frame(&bytes) {
                Ok(Frame::Clock(echo)) => assert_eq!(
                    f64::from_le_bytes(echo),
                    example["means"]["t0"].as_f64().unwrap()
                ),
                Ok(Frame::State {
                    world,
                    ack,
                    crafts: found,
                }) => {
                    assert_eq!(
                        (u64::from(world), u64::from(ack), &found),
                        (
                            example["means"]["world"].as_u64().unwrap(),
                            example["means"]["ack"].as_u64().unwrap(),
                            &crafts(&example["means"])
                        ),
                        "{name}"
                    );
                    assert_eq!(state(world, ack, found.iter()), bytes, "{name}");
                }
                Err(Bad) => panic!("{name}"),
            }
        } else {
            let text = example["text"].to_string();
            let say = say(&text).unwrap_or_else(|_| panic!("{name}"));
            if let Say::Hello(found) = say {
                assert_eq!(hello(&text), Ok(found.clone()), "{name}");
                assert!(["Deke", "Pip"].contains(&found.name.as_str()));
            }
        }
    }
    let setup = Setup {
        course: "cedar-cove".into(),
        laps: 3,
        catch_up: false,
        more: r#"{"night":true,"items":true}"#.into(),
    };
    assert_eq!(
        say(&example("from_browser", "another course now").to_string()),
        Ok(Say::Switch { world: 2, setup })
    );
    // A page from before there was more.
    let Ok(Say::Setup(old)) = say(&example("from_browser", "pick a course").to_string()) else {
        panic!("not a setup")
    };
    assert_eq!(old.more, "");
    assert_eq!(
        say(&example("from_browser", "finish").to_string()),
        Ok(Say::Finish {
            world: 2,
            tick: 9731
        })
    );
}

#[test]
fn what_the_server_says_matches_its_examples() {
    let progress = Progress {
        world: 2,
        lap: 1,
        at: 812.5,
        keep: r#"{"gate":2,"score":4200}"#.into(),
    };
    let token = "00112233445566778899aabbccddeeff";
    for (name, tell) in [
        (
            "welcome",
            Tell::Welcome {
                v: 1,
                code: "K7M2QX",
                seat: 2,
                token,
                now: 90,
                away: 0,
                progress: None,
            },
        ),
        (
            "welcome back",
            Tell::Welcome {
                v: 1,
                code: "K7M2QX",
                seat: 2,
                token,
                now: 5400,
                away: 750,
                progress: Some(&progress),
            },
        ),
        (
            "kit",
            Tell::Kit {
                seat: 0,
                kit: r#"{"head":"cedar-ranger-cap","craft":"zest-runner"}"#,
            },
        ),
        (
            "emote",
            Tell::Emote {
                now: 5400,
                seat: 1,
                id: "wave",
            },
        ),
        (
            "duck",
            Tell::Duck {
                now: 5400,
                from: 1,
                to: 3,
            },
        ),
        (
            "item",
            Tell::Item {
                now: 5400,
                seat: 1,
                body: r#"{"throw":"tomato","tick":5398}"#,
            },
        ),
        (
            "bye, bad_message",
            Tell::Bye {
                why: Why::BadMessage,
            },
        ),
        ("bye, old_page", Tell::Bye { why: Why::OldPage }),
        (
            "bye, old_server",
            Tell::Bye {
                why: Why::OldServer,
            },
        ),
        ("bye, no_room", Tell::Bye { why: Why::NoRoom }),
        ("bye, full", Tell::Bye { why: Why::Full }),
        ("bye, busy", Tell::Bye { why: Why::Busy }),
        (
            "bye, elsewhere",
            Tell::Bye {
                why: Why::Elsewhere,
            },
        ),
        ("bye, idle", Tell::Bye { why: Why::Idle }),
        ("bye, left", Tell::Bye { why: Why::Left }),
        ("bye, restart", Tell::Bye { why: Why::Restart }),
    ] {
        assert_eq!(
            serde_json::from_str::<Value>(&tell.text()).unwrap(),
            example("from_server", name),
            "{name}"
        );
    }
    for example in examples("from_server")
        .iter()
        .filter(|e| e["hex"].is_string())
    {
        let (means, bytes) = (&example["means"], unhex(example["hex"].as_str().unwrap()));
        let made = match means["t0"].as_f64() {
            Some(t0) => clock(t0.to_le_bytes(), means["room"].as_u64().unwrap() as u32),
            None => state(
                means["world"].as_u64().unwrap() as u8,
                means["number"].as_u64().unwrap() as u16,
                crafts(means).iter(),
            ),
        };
        assert_eq!(made, bytes, "{}", example["name"]);
    }
}

#[test]
fn nonsense_is_refused() {
    for example in examples("refused") {
        match (example["text"].as_str(), example["hex"].as_str()) {
            (Some(text), _) => assert_eq!(say(text), Err(Bad), "{}", example["name"]),
            (_, Some(hex)) => assert_eq!(frame(&unhex(hex)), Err(Bad), "{}", example["name"]),
            _ => panic!("{example}"),
        }
    }
    let said = |value: Value| say(&value.to_string()).is_ok();
    for (most, message) in [
        (
            1024,
            (|x| json!({"t": "kit", "kit": x})) as fn(String) -> Value,
        ),
        (200, |x| json!({"t": "item", "world": 1, "body": x})),
        (
            256,
            |x| json!({"t": "setup", "course": "x", "laps": 1, "catch_up": true, "more": x}),
        ),
        (
            256,
            |x| json!({"t": "switch", "world": 1, "course": "x", "laps": 1, "catch_up": true, "more": x}),
        ),
    ] {
        assert!(said(message("x".repeat(most))), "{most}");
        assert!(!said(message("x".repeat(most + 1))), "{most}");
    }
    assert!(!said(json!({"t": "item", "world": 1, "body": "\u{1}"})));
}

#[test]
fn other_versions_are_told_which_way_to_go() {
    assert_eq!(hello(r#"{"t":"hello","v":0}"#), Err(Why::OldPage));
    assert_eq!(
        hello(r#"{"t":"hullo","v":2,"new":[]}"#),
        Err(Why::OldServer)
    );
    assert_eq!(hello(r#"{"t":"start","v":1}"#), Err(Why::BadMessage));
}

#[test]
fn a_million_random_messages_do_no_harm() {
    let seed = u64::from_le_bytes(std::array::from_fn(|i| {
        std::process::id().to_le_bytes()[i % 4] | 1
    }));
    println!("seed {seed}");
    let mut dice = Dice(seed);
    let mut real: Vec<Vec<u8>> = Vec::new();
    for example in examples("from_browser") {
        real.push(
            example["hex"]
                .as_str()
                .map_or_else(|| example["text"].to_string().into_bytes(), unhex),
        );
    }
    let mut understood = 0;
    for turn in 0..1_000_000 {
        let bytes: Vec<u8> = if turn % 2 == 0 {
            // Real messages with a few bytes changed get much further in than noise does.
            let mut bytes = real[dice.roll(real.len())].clone();
            for _ in 0..=dice.roll(4) {
                let at = dice.roll(bytes.len());
                bytes[at] = dice.roll(256) as u8;
            }
            bytes.truncate(1 + dice.roll(bytes.len() * 4));
            bytes
        } else {
            let mut bytes: Vec<u8> = (0..dice.roll(80)).map(|_| dice.roll(256) as u8).collect();
            if let Some(kind) = bytes.first_mut() {
                *kind %= 4;
            }
            bytes
        };
        if let Ok(Frame::State { world, ack, crafts }) = frame(&bytes) {
            assert_eq!(state(world, ack, crafts.iter()), bytes);
            understood += 1;
        }
        if let Ok(text) = str::from_utf8(&bytes) {
            understood += usize::from(say(text).is_ok());
            hello(text).ok();
        }
    }
    assert!(
        understood > 10_000,
        "only {understood} got past the first check"
    );
}
