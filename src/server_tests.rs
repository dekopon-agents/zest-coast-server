use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message as Sent};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use super::*;
use crate::room::tick;

const PAGE: &str = "https://dekopon-agents.github.io";

struct House {
    port: u16,
    app: Arc<App>,
    stop: Option<oneshot::Sender<()>>,
    served: JoinHandle<io::Result<()>>,
}

async fn house() -> House {
    house_with(None).await
}

async fn house_with(voice: Option<Ice>) -> House {
    let listener = async || TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (public, metrics) = (listener().await, listener().await);
    let port = public.local_addr().unwrap().port();
    let app = App::new(&format!("{PAGE},http://localhost"), voice);
    let (stop, stopped) = oneshot::channel::<()>();
    let served = tokio::spawn(serve(Arc::clone(&app), public, metrics, async {
        stopped.await.unwrap()
    }));
    House {
        port,
        app,
        stop: Some(stop),
        served,
    }
}

struct Guest(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl House {
    async fn knock(&self, origin: Option<&str>) -> Result<Guest, Error> {
        self.knock_at("play", origin).await
    }

    async fn knock_at(&self, door: &str, origin: Option<&str>) -> Result<Guest, Error> {
        let mut request = format!("ws://127.0.0.1:{}/{door}", self.port)
            .into_client_request()
            .unwrap();
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("origin", origin.parse().unwrap());
        }
        connect_async(request)
            .await
            .map(|(socket, _)| Guest(socket))
    }

    async fn enter(&self, room: Option<&str>, token: Option<&str>) -> (Guest, Value) {
        let mut guest = self.knock(Some(PAGE)).await.unwrap();
        guest.say(json!({"t": "hello", "v": 1, "rules": 1, "name": "Deke", "kit": "{}", "room": room, "token": token, "setup": {"course": "x", "laps": 2, "catch_up": true}})).await;
        let first = guest.hear(|_| true).await;
        (guest, first)
    }

    /// Into voice chat with what `welcome` said, and the first answer.
    async fn speak(&self, code: &Value, token: &Value) -> (Guest, Value) {
        let mut guest = self.knock_at("voice", Some(PAGE)).await.unwrap();
        guest
            .say(json!({"t": "hello", "v": 1, "room": code, "token": token}))
            .await;
        let first = guest.hear(|_| true).await;
        (guest, first)
    }

    async fn get(&self, path: &str, origin: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut tcp = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        tcp.write_all(
            format!(
                "GET {path} HTTP/1.1\r\nhost: x\r\norigin: {origin}\r\nconnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut answer = String::new();
        tcp.read_to_string(&mut answer).await.unwrap();
        answer
    }
}

impl Guest {
    async fn say(&mut self, value: Value) {
        self.0.send(Sent::text(value.to_string())).await.unwrap();
    }

    /// The next message that fits. Panics if the server hangs up first.
    async fn hear(&mut self, fits: impl Fn(&Value) -> bool) -> Value {
        timeout(Duration::from_secs(20), async {
            loop {
                if let Sent::Text(text) = self.0.next().await.unwrap().unwrap() {
                    let value = serde_json::from_str(&text).unwrap();
                    if fits(&value) {
                        return value;
                    }
                }
            }
        })
        .await
        .unwrap()
    }

    async fn wait_for_the_end(mut self) {
        let end = async { while let Some(Ok(_)) = self.0.next().await {} };
        timeout(Duration::from_secs(20), end).await.unwrap();
    }
}

#[tokio::test]
async fn only_our_own_pages_get_in() {
    let house = house().await;
    for origin in [
        None,
        Some("https://example.com"),
        Some("null"),
        Some("http://localhost.example.com"),
        Some("https://dekopon-agents.github.io.example.com"),
    ] {
        match house.knock(origin).await {
            Err(Error::Http(answer)) => assert_eq!(answer.status(), 403, "{origin:?}"),
            other => panic!("{origin:?} got {:?}", other.is_ok()),
        }
    }
    house.knock(Some("http://localhost:4173")).await.unwrap();

    let ours = house.get("/status", PAGE).await;
    assert!(
        ours.contains(&format!("access-control-allow-origin: {PAGE}\r\n"))
            && ours.contains("\"protocols\":[1]"),
        "{ours}"
    );
    assert!(
        !house
            .get("/healthz", "https://example.com")
            .await
            .contains("access-control")
    );
    assert!(
        house
            .get("/metrics", PAGE)
            .await
            .starts_with("HTTP/1.1 404")
    );
}

#[tokio::test]
async fn a_wrong_code_is_answered_slowly_and_a_right_one_in_any_case() {
    let house = house().await;
    let began = Instant::now();
    let (_, answer) = house.enter(Some("AAAAAA"), None).await;
    assert_eq!(answer, json!({"t": "bye", "why": "no_room"}));
    assert!(began.elapsed() >= WRONG_CODE);

    let (_host, welcome) = house.enter(None, None).await;
    let code = welcome["code"].as_str().unwrap();
    assert!(
        code.len() == CODE && code.bytes().all(|b| ALPHABET.contains(&b)),
        "{code}"
    );
    let (_, joined) = house.enter(Some(&code.to_lowercase()), None).await;
    assert_eq!(joined["seat"], 1);
}

#[tokio::test]
async fn one_bad_guest_does_not_spoil_it_for_the_rest() {
    let house = house().await;
    let (mut host, welcome) = house.enter(None, None).await;
    let code = welcome["code"].as_str().unwrap().to_owned();
    let (mut friend, _) = house.enter(Some(&code), None).await;

    // Nonsense, too much at once, a flood, and somebody who never reads.
    let (mut nonsense, _) = house.enter(Some(&code), None).await;
    nonsense.0.send(Sent::binary(vec![9, 9, 9])).await.unwrap();
    nonsense.wait_for_the_end().await;
    let (mut huge, _) = house.enter(Some(&code), None).await;
    huge.0
        .send(Sent::text("x".repeat(MAX_MESSAGE + 1)))
        .await
        .ok();
    huge.wait_for_the_end().await;
    let (mut flood, _) = house.enter(Some(&code), None).await;
    let flood =
        tokio::spawn(
            async move { while flood.0.send(Sent::binary(vec![2, 1, 0, 0])).await.is_ok() {} },
        );
    let (_deaf, _) = house.enter(Some(&code), None).await;

    let began = Instant::now();
    let mut packets = 0;
    let mut beat = interval(BEAT);
    while began.elapsed() < Duration::from_secs(3) {
        tokio::select! {
            _ = beat.tick() => {
                let craft = Craft::new(0, tick(u64::try_from(began.elapsed().as_millis()).unwrap()), &[7; 30]).unwrap();
                host.0.send(Sent::binary(protocol::state(1, 0, [craft].iter()))).await.unwrap();
            }
            Some(Ok(Sent::Binary(bytes))) = friend.0.next() => {
                let Ok(Frame::State { ack, crafts, .. }) = protocol::frame(&bytes) else { panic!("a bad packet") };
                assert_eq!(crafts[0].body(), [7; 30]);
                friend.0.send(Sent::binary(protocol::state(1, ack, [].iter()))).await.unwrap();
                packets += 1;
            }
        }
    }
    assert!(packets > 45, "only {packets} in three seconds");
    assert!(house.app.stats.dropped_total.load(Relaxed) > 100);
    flood.abort();
}

#[tokio::test]
async fn a_second_tab_takes_over_and_the_clock_carries_on() {
    let house = house().await;
    let (mut old, welcome) = house.enter(None, None).await;
    let (code, token) = (
        welcome["code"].as_str().unwrap(),
        welcome["token"].as_str().unwrap(),
    );
    let ask = async |guest: &mut Guest| {
        guest
            .0
            .send(Sent::binary([1, 1, 2, 3, 4, 5, 6, 7, 8].to_vec()))
            .await
            .unwrap();
        loop {
            if let Sent::Binary(bytes) = guest.0.next().await.unwrap().unwrap() {
                assert_eq!(bytes[..9], [1, 1, 2, 3, 4, 5, 6, 7, 8]);
                return u32::from_le_bytes(bytes[9..13].try_into().unwrap());
            }
        }
    };
    sleep(Duration::from_millis(300)).await;
    let before = ask(&mut old).await;
    let (mut new, again) = house.enter(Some(code), Some(token)).await;
    assert_eq!(again["seat"], welcome["seat"]);
    assert_eq!(old.hear(|m| m["t"] == "bye").await["why"], "elsewhere");
    let after = ask(&mut new).await;
    assert!(before >= 300 && after >= before, "{before} then {after}");
}

#[tokio::test]
async fn rooms_run_out_and_come_back() {
    let house = house().await;
    let mut hosts = Vec::new();
    for _ in 0..ROOMS {
        let (host, welcome) = house.enter(None, None).await;
        assert_eq!(welcome["t"], "welcome");
        hosts.push(host);
    }
    assert_eq!(house.enter(None, None).await.1["why"], "busy");
    assert_eq!(
        house.app.strangers.available_permits(),
        STRANGERS,
        "a seat must not cost a stranger's place"
    );
}

#[tokio::test]
async fn stopping_says_goodbye_and_ends() {
    let mut house = house().await;
    let (mut host, _) = house.enter(None, None).await;
    house.stop.take().unwrap().send(()).unwrap();
    assert_eq!(host.hear(|m| m["t"] == "bye").await["why"], "restart");
    host.wait_for_the_end().await;
    timeout(Duration::from_secs(10), &mut house.served)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(house.app.rooms().is_empty());
}

#[tokio::test]
async fn a_room_comes_off_the_list_even_if_it_panics() {
    let house = house().await;
    let (_host, welcome) = house.enter(None, None).await;
    let code = welcome["code"].as_str().unwrap().to_owned();
    let task = tokio::spawn({
        let listed = Listed {
            app: Arc::clone(&house.app),
            code: code.clone(),
            board: Arc::default(),
        };
        async move {
            let _listed = listed;
            panic!("on purpose");
        }
    });
    assert!(task.await.is_err());
    assert_eq!(house.enter(Some(&code), None).await.1["why"], "no_room");
}

#[test]
fn an_allowance_forgives_a_burst_but_not_a_flood() {
    let began = Instant::now();
    let mut allowance = Allowance::new(PACKETS, began);
    let took = |allowance: &mut Allowance, at, tries| {
        (0..tries)
            .filter(|_| allowance.take(began + Duration::from_millis(at)))
            .count()
    };
    // A second without network arrives all at once.
    assert_eq!(took(&mut allowance, 1000, 34), 34);
    assert_eq!(took(&mut allowance, 1000, 500), 26);
    assert_eq!(took(&mut allowance, 1500, 500), 30);
}

#[tokio::test]
async fn a_race_is_called_off_for_another_and_things_fly_in_it() {
    let house = house().await;
    let (mut host, welcome) = house.enter(None, None).await;
    let code = welcome["code"].as_str().unwrap().to_owned();
    let (mut friend, _) = house.enter(Some(&code), None).await;
    let room = host.hear(|m| m["players"][1]["seat"] == 1).await;
    host.say(json!({"t": "start", "world": room["world"]}))
        .await;
    for guest in [&mut host, &mut friend] {
        guest
            .say(json!({"t": "loaded", "load": room["load"]}))
            .await;
    }
    let race = host.hear(|m| m["phase"] == "race").await;
    host.say(json!({"t": "switch", "world": race["world"], "course": "y", "laps": 2, "catch_up": true, "more": "night"})).await;
    let mut world = Value::Null;
    for guest in [&mut host, &mut friend] {
        let room = guest
            .hear(|m| m["phase"] == "loading" && m["setup"]["course"] == "y")
            .await;
        assert_eq!(
            (&room["setup"]["more"], &room["race"]),
            (&"night".into(), &Value::Null)
        );
        guest
            .say(json!({"t": "loaded", "load": room["load"]}))
            .await;
    }
    for guest in [&mut host, &mut friend] {
        world = guest.hear(|m| m["phase"] == "race").await["world"].clone();
    }

    // More at once than anybody can throw. The rest are lost, the thrower isn't, and what they say next is heard.
    for number in 0..100 {
        host.say(json!({"t": "item", "world": world, "body": number.to_string()}))
            .await;
    }
    host.say(json!({"t": "emote", "world": world, "id": "wave"}))
        .await;
    let mut items = Vec::new();
    loop {
        let word = friend.hear(|m| m["t"] == "item" || m["t"] == "emote").await;
        if word["t"] == "emote" {
            break;
        }
        assert_eq!(word["seat"], 0);
        items.push(word["body"].as_str().unwrap().to_owned());
    }
    assert_eq!(
        items[..10],
        std::array::from_fn::<_, 10, _>(|i| i.to_string())
    );
    assert!(items.len() < 100, "{}", items.len());
    assert!(house.app.stats.dropped_total.load(Relaxed) > 0);
}

#[test]
fn a_food_fight_never_costs_anybody_their_connection() {
    let hello = |room: Option<&str>| Hello {
        v: 1,
        rules: 1,
        name: "Deke".into(),
        kit: "{}".into(),
        room: room.map(str::to_owned),
        token: None,
        setup: None,
    };
    let setup = protocol::Setup {
        course: "x".into(),
        laps: 2,
        catch_up: true,
        more: String::new(),
    };
    let (mut room, stats) = (Room::new("AAAAAA".into(), setup), Stats::default());
    let (mut outboxes, mut inboxes) = (HashMap::new(), Vec::new());
    for conn in 1..=2 {
        room.join(0, conn, hello(None), conn.to_string()).unwrap();
        let (words, words_in) = mpsc::channel(OUTBOX);
        let (packet, packet_in) = watch::channel(Bytes::new());
        outboxes.insert(conn, Outbox { words, packet });
        inboxes.push(Inbox {
            words: words_in,
            packet: packet_in,
        });
    }
    room.hear(0, 1, Say::Start { world: 1 });
    room.beat(crate::room::LOADING);
    deliver(&mut room, &mut outboxes, 0, &stats);
    let friend = &mut inboxes[1];
    while friend.words.try_recv().is_ok() {}
    for _ in 0..200 {
        let body = "splat".into();
        room.hear(0, 1, Say::Item { world: 2, body });
        deliver(&mut room, &mut outboxes, 0, &stats);
    }
    assert_eq!(friend.words.len(), BEHIND);
    assert_eq!(stats.items_skipped_total.load(Relaxed), 200 - BEHIND as u64);
    let id = "wave".into();
    room.hear(0, 1, Say::Emote { world: 2, id });
    deliver(&mut room, &mut outboxes, 0, &stats);
    assert_eq!((friend.words.len(), outboxes.len()), (BEHIND + 1, 2));
}

async fn talkative() -> House {
    let ice = Ice::new("stun:x", "turn:x", "north-wind").unwrap();
    house_with(Some(ice)).await
}

fn voices(count: usize) -> impl Fn(&Value) -> bool {
    move |m| m["voices"].as_array().is_some_and(|v| v.len() == count)
}

#[tokio::test]
async fn voice_is_shut_unless_asked_for_and_only_to_our_own_pages() {
    let quiet = house().await;
    match quiet.knock_at("voice", Some(PAGE)).await {
        Err(Error::Http(answer)) => assert_eq!(answer.status(), 404),
        other => panic!("got {:?}", other.is_ok()),
    }
    assert!(quiet.get("/status", PAGE).await.contains("\"voice\":false"));
    let house = talkative().await;
    match house.knock_at("voice", Some("https://example.com")).await {
        Err(Error::Http(answer)) => assert_eq!(answer.status(), 403),
        other => panic!("got {:?}", other.is_ok()),
    }
    assert!(house.get("/status", PAGE).await.contains("\"voice\":true"));
}

#[tokio::test]
async fn only_somebody_with_a_seat_can_speak() {
    let house = talkative().await;
    let (_host, welcome) = house.enter(None, None).await;
    let (code, token) = (&welcome["code"], &welcome["token"]);
    let refused = async |code: &Value, token: &Value, why: &str| {
        let began = Instant::now();
        let (guest, answer) = house.speak(code, token).await;
        assert_eq!(answer, json!({"t": "bye", "why": why}));
        assert!(began.elapsed() >= WRONG_CODE);
        guest.wait_for_the_end().await;
    };
    let (made_up, empty, nowhere) = (json!("0".repeat(32)), json!(""), json!("AAAAAA"));
    tokio::join!(
        refused(code, &made_up, "no_seat"),
        refused(code, &empty, "no_seat"),
        refused(&nowhere, token, "no_room"),
    );
    let (_voice, answer) = house.speak(code, token).await;
    assert_eq!(
        (&answer["t"], &answer["seat"]),
        (&"welcome".into(), &0.into())
    );
    assert_ne!(answer["id"], *token, "everybody hears the id");
    assert_eq!(answer["ice"][1]["urls"], json!(["turn:x"]));
    assert!(!answer.to_string().contains("north-wind"));
    assert_eq!(
        house.app.voice_strangers.available_permits(),
        VOICE_STRANGERS,
        "a voice must not cost a stranger's place"
    );
}

#[tokio::test]
async fn two_voices_find_each_other_and_neither_can_pass_for_somebody_else() {
    let house = talkative().await;
    let (_host, mine) = house.enter(None, None).await;
    let code = mine["code"].as_str().unwrap();
    let (mut friend, theirs) = house.enter(Some(code), None).await;
    let (mut a, me) = house.speak(&mine["code"], &mine["token"]).await;
    let (mut b, them) = house.speak(&theirs["code"], &theirs["token"]).await;
    let here = a.hear(voices(2)).await;
    assert_eq!(
        here["voices"],
        json!([{"id": me["id"], "seat": 0}, {"id": them["id"], "seat": 1}])
    );
    b.hear(voices(2)).await;

    a.say(json!({"t": "signal", "to": them["id"], "body": "hi", "from": them["id"], "seat": 5}))
        .await;
    assert_eq!(
        b.hear(|_| true).await,
        json!({"t": "signal", "from": me["id"], "seat": 0, "body": "hi"})
    );

    // With nothing new to say, the list still comes, so that a page can tell a dead line from a quiet one.
    let began = Instant::now();
    a.hear(voices(2)).await;
    assert!(began.elapsed() <= voice::REMIND + Duration::from_secs(1));

    // Back on a new socket: another id, and the old one means nobody.
    let (mut c, again) = house.speak(&theirs["code"], &theirs["token"]).await;
    assert_ne!(again["id"], them["id"]);
    assert_eq!(b.hear(|m| m["t"] == "bye").await["why"], "elsewhere");
    b.wait_for_the_end().await;
    for (to, body) in [(&them, "late"), (&again, "new")] {
        a.say(json!({"t": "signal", "to": to["id"], "body": body}))
            .await;
    }
    assert_eq!(c.hear(|m| m["t"] == "signal").await["body"], "new");

    // Who gives up the seat gives up the voice.
    a.hear(|m| voices(2)(m) && m["voices"][1]["id"] == again["id"])
        .await;
    friend.say(json!({"t": "leave"})).await;
    assert_eq!(c.hear(|m| m["t"] == "bye").await["why"], "left");
    a.hear(voices(1)).await;
}

#[tokio::test]
async fn a_flood_of_notes_holds_up_no_craft_and_a_voice_and_a_ride_end_apart() {
    let house = talkative().await;
    let (mut host, mine) = house.enter(None, None).await;
    let (mut friend, theirs) = house.enter(mine["code"].as_str(), None).await;
    let (mut a, _) = house.speak(&mine["code"], &mine["token"]).await;
    let (mut b, them) = house.speak(&theirs["code"], &theirs["token"]).await;
    a.hear(voices(2)).await;

    let began = Instant::now();
    let most = SIGNALS.0 as usize + 10;
    let ask = async {
        let mut slowest = Duration::ZERO;
        while began.elapsed() < Duration::from_millis(900) {
            let asked = Instant::now();
            host.0
                .send(Sent::binary([1, 1, 2, 3, 4, 5, 6, 7, 8].to_vec()))
                .await
                .unwrap();
            while !matches!(host.0.next().await.unwrap().unwrap(), Sent::Binary(b) if b[0] == 1) {}
            slowest = slowest.max(asked.elapsed());
            sleep(Duration::from_millis(30)).await;
        }
        slowest
    };
    let flood = async {
        for number in 0..most {
            let body = format!("{number} {}", "x".repeat(8000));
            a.say(json!({"t": "signal", "to": them["id"], "body": body}))
                .await;
        }
    };
    let read = async {
        for number in 0..most {
            let note = b.hear(|m| m["t"] == "signal").await;
            assert!(
                note["body"]
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("{number} "))
            );
        }
        began.elapsed()
    };
    let (slowest, (), took) = tokio::join!(ask, flood, read);
    assert!(slowest < Duration::from_millis(500), "waited {slowest:?}");
    // Every one arrives, in order, and those past the first hundred no faster than allowed.
    assert!(took >= Duration::from_millis(800), "all in {took:?}");

    // The ride's line drops and the voice goes on. A voice says nonsense and the ride goes on.
    friend.0.close(None).await.unwrap();
    host.hear(|m| m["players"][1]["away"] == true).await;
    a.say(json!({"t": "signal", "to": them["id"], "body": "still here"}))
        .await;
    b.hear(|m| m["body"] == "still here").await;
    a.0.send(Sent::text("x".repeat(voice::MAX_MESSAGE + 1)))
        .await
        .ok();
    a.wait_for_the_end().await;
    b.hear(voices(1)).await;
    host.say(json!({"t": "ready", "world": 1, "on": true}))
        .await;
    host.hear(|m| m["players"][0]["ready"] == true).await;
}

#[tokio::test]
async fn a_server_that_stops_says_goodbye_to_voices_too() {
    let mut house = talkative().await;
    let (_host, welcome) = house.enter(None, None).await;
    let (mut voice, _) = house.speak(&welcome["code"], &welcome["token"]).await;
    house.stop.take().unwrap().send(()).unwrap();
    assert_eq!(voice.hear(|m| m["t"] == "bye").await["why"], "restart");
    voice.wait_for_the_end().await;
    timeout(Duration::from_secs(10), &mut house.served)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
