//! Riders for load tests. They speak the real protocol, ride in circles and race until the time is up.
use std::f64::consts::TAU;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, sleep_until};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, header};

use crate::protocol::{self, Craft, VERSION};
use crate::room::tick;
use crate::{Failure, USAGE};

const LAPS: u8 = 2;
/// Just over what the server takes for the fastest a lap can be.
const LAP_TICKS: u32 = 11 * 60;
/// As long as one can be.
const ITEM: &str = "a tomato at (12.5, 3.0, -40.25), on its way since tick 5400 with a speed of (18.0, 6.5, -2.0), and as much more about it as fits in what the server takes, to see what a food fight costs at its worst.!";
const KIT: &str = r##"{"head":"cedar-ranger-cap","face":"handlebar-mustache","eyewear":"safety-glasses","torso":"pirate-stripes","neck":"least-wake-lanyard","arms":"mint-wristbands","waist":"floral-shorts","feet":"roller-skates","back":"cedar-tree-backpack","hand":"cardboard-sword","craft":"broker-bullet","emote":"wave","tints":{"torso":{"primary":"#ff8800"}}}"##;

struct Options {
    url: String,
    rooms: usize,
    riders: usize,
    seconds: u64,
    /// Thrown by each rider in each second of a race.
    items: u32,
}

fn options(args: &[String]) -> Result<Options, Failure> {
    let mut options = Options {
        url: "ws://127.0.0.1:8080/play".into(),
        rooms: 8,
        riders: protocol::SEATS,
        seconds: 60,
        items: 2,
    };
    for pair in args.chunks(2) {
        let [name, value] = pair else {
            return Err(USAGE.into());
        };
        match name.as_str() {
            "--url" => options.url.clone_from(value),
            "--rooms" => options.rooms = value.parse()?,
            "--riders" => options.riders = value.parse()?,
            "--seconds" => options.seconds = value.parse()?,
            "--items" => options.items = value.parse()?,
            _ => return Err(USAGE.into()),
        }
    }
    Ok(options)
}

#[derive(Default)]
struct Tally {
    sent: AtomicU64,
    packets: AtomicU64,
    words: AtomicU64,
    bytes: AtomicU64,
    races: AtomicU64,
    items: AtomicU64,
    /// How old other riders were when a packet brought them, in ticks.
    ages: Mutex<Vec<u32>>,
}

pub async fn run(args: &[String]) -> Result<(), Failure> {
    let options = Arc::new(options(args)?);
    let tally = Arc::new(Tally::default());
    let until = Instant::now() + Duration::from_secs(options.seconds);
    let mut riders = JoinSet::new();
    for room in 0..options.rooms {
        let (code, codes) = watch::channel(None);
        let mut code = Some(code);
        for number in 0..options.riders {
            // One after another, or they use up the places for sockets without a seat.
            let after = Duration::from_millis(((room * options.riders + number) * 15) as u64);
            let rider = ride(
                Arc::clone(&options),
                number,
                code.take(),
                codes.clone(),
                until,
                Arc::clone(&tally),
            );
            riders.spawn(async move {
                sleep(after).await;
                rider.await
            });
        }
    }
    let mut lost = 0;
    while let Some(rider) = riders.join_next().await {
        if let Err(error) = rider? {
            lost += 1;
            eprintln!("lost a rider: {error}");
        }
    }
    let mut ages = std::mem::take(&mut *tally.ages.lock().unwrap_or_else(PoisonError::into_inner));
    ages.sort_unstable();
    let age = |share: usize| {
        ages.get(ages.len() * share / 100)
            .map_or(0.0, |t| f64::from(*t) * 1000.0 / 60.0)
    };
    let races = tally.races.load(Relaxed) / options.riders.max(1) as u64;
    let a_second = |count: &AtomicU64| count.load(Relaxed) / options.seconds.max(1);
    println!(
        "{} rooms of {} for {} s: {} messages/s up, {} packets/s and {} words/s down, {} of them items, {} kB/s down, riders {:.0} ms old (99%: {:.0} ms), {races} races finished, {lost} riders lost",
        options.rooms,
        options.riders,
        options.seconds,
        a_second(&tally.sent),
        a_second(&tally.packets),
        a_second(&tally.words),
        a_second(&tally.items),
        a_second(&tally.bytes) / 1000,
        age(50),
        age(99),
    );
    if lost > 0
        || (options.riders > 1 && tally.packets.load(Relaxed) == 0)
        || (options.seconds >= 60 && races < options.rooms as u64)
        || (options.seconds >= 60
            && options.riders > 1
            && options.items > 0
            && tally.items.load(Relaxed) == 0)
    {
        return Err("the load test failed".into());
    }
    Ok(())
}

/// The race this rider is in.
struct Heat {
    world: u64,
    start: u32,
    lap: u8,
    finished: bool,
}

async fn ride(
    options: Arc<Options>,
    number: usize,
    code: Option<watch::Sender<Option<String>>>,
    mut codes: watch::Receiver<Option<String>>,
    until: Instant,
    tally: Arc<Tally>,
) -> Result<(), Failure> {
    let room = if code.is_some() {
        None
    } else {
        codes.wait_for(Option::is_some).await?.clone()
    };
    let mut request = options.url.as_str().into_client_request()?;
    request.headers_mut().insert(
        header::ORIGIN,
        HeaderValue::from_static("https://dekopon-agents.github.io"),
    );
    let (mut socket, _) = connect_async(request).await?;
    let hello = json!({"t": "hello", "v": VERSION, "rules": 1, "name": format!("Bot {number}"), "kit": KIT, "room": room, "token": null,
        "setup": {"course": "sunny-side-up", "laps": LAPS, "catch_up": true}});
    socket.send(Message::text(hello.to_string())).await?;

    let began = Instant::now();
    let (mut seat, mut world, mut ack, mut beats) = (0, 0_u64, 0, 0_u32);
    // What we have already said we loaded, and the world we last voted in.
    let (mut loaded, mut voted) = (0, 0);
    // Room time less our own, from the quickest answer so far, and how long that one took.
    let (mut offset, mut quickest) = (None::<f64>, f64::MAX);
    let mut heat: Option<Heat> = None;
    let mut beat = interval(Duration::from_micros(33_333));
    beat.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let ours = || began.elapsed().as_secs_f64() * 1000.0;
    loop {
        let mut say = Vec::new();
        tokio::select! {
            () = sleep_until(until) => {
                socket.send(Message::text(r#"{"t":"leave"}"#)).await?;
                return Ok(());
            }
            _ = beat.tick() => {
                beats += 1;
                if beats % 30 == 1 {
                    let mut ping = vec![1];
                    ping.extend(ours().to_le_bytes());
                    say.push(Message::binary(ping));
                }
                let Some(offset) = offset else {
                    for message in say { socket.send(message).await?; }
                    continue;
                };
                let now = tick((ours() + offset).max(0.0) as u64);
                if let Some(heat) = heat.as_mut().filter(|heat| !heat.finished && now >= heat.start) {
                    let ridden = now - heat.start;
                    if (beats + number as u32) % 30 < options.items {
                        say.push(Message::text(json!({"t": "item", "world": heat.world, "body": ITEM}).to_string()));
                    }
                    // Everyone a little slower than the last, except for the odd dead heat.
                    let lap_ticks = LAP_TICKS + (number / 2) as u32 * 7;
                    let lap = u8::try_from(ridden / lap_ticks)?.min(LAPS);
                    if lap > heat.lap || beats % 30 == 0 {
                        heat.lap = lap;
                        say.push(Message::text(json!({"t": "progress", "world": heat.world, "lap": lap, "at": f64::from(ridden) * 0.3, "keep": "{}"}).to_string()));
                    }
                    if lap == LAPS {
                        heat.finished = true;
                        say.push(Message::text(json!({"t": "finish", "world": heat.world, "tick": heat.start + lap_ticks * u32::from(LAPS)}).to_string()));
                    }
                }
                let craft = Craft::new(seat, now, &body(now, number)).ok_or("a body fits in a craft")?;
                say.push(Message::binary(protocol::state(world.to_le_bytes()[0], ack, [craft].iter())));
            }
            heard = socket.next() => match heard.ok_or("the server hung up")?? {
                Message::Binary(bytes) if bytes.first() == Some(&1) => {
                    let sent = f64::from_le_bytes(bytes[1..9].try_into()?);
                    let theirs = f64::from(u32::from_le_bytes(bytes[9..13].try_into()?));
                    let trip = ours() - sent;
                    if trip < quickest {
                        quickest = trip;
                        offset = Some(theirs - (sent + trip / 2.0));
                    }
                }
                Message::Binary(bytes) => {
                    tally.packets.fetch_add(1, Relaxed);
                    tally.bytes.fetch_add(bytes.len() as u64, Relaxed);
                    let Ok(protocol::Frame::State { ack: number, crafts, .. }) = protocol::frame(&bytes) else { return Err("a packet that doesn't decode".into()) };
                    ack = number;
                    if let Some(offset) = offset {
                        let now = tick((ours() + offset).max(0.0) as u64);
                        tally.ages.lock().unwrap_or_else(PoisonError::into_inner).extend(crafts.iter().map(|c| now.saturating_sub(c.tick)));
                    }
                }
                Message::Text(text) => {
                    tally.words.fetch_add(1, Relaxed);
                    tally.bytes.fetch_add(text.len() as u64, Relaxed);
                    let word: Value = serde_json::from_str(&text)?;
                    match word["t"].as_str() {
                        Some("welcome") => {
                            seat = u8::try_from(word["seat"].as_u64().ok_or("a seat")?)?;
                            if let Some(code) = &code {
                                code.send_replace(word["code"].as_str().map(str::to_owned));
                            }
                        }
                        Some("room") => {
                            let load = word["load"].as_u64().ok_or("a load")?;
                            if load > loaded {
                                loaded = load;
                                say.push(Message::text(json!({"t": "loaded", "load": load}).to_string()));
                            }
                            world = word["world"].as_u64().ok_or("a world")?;
                            let start = word["race"]["start"].as_u64();
                            let running = word["phase"] == "race";
                            if let (true, None, Some(start)) = (running, &heat, start) {
                                heat = Some(Heat { world, start: u32::try_from(start)?, lap: 0, finished: false });
                            }
                            if !running && heat.take().is_some() {
                                tally.races.fetch_add(1, Relaxed);
                            }
                            if word["phase"] == "lobby" && voted < world && word["players"].as_array().map(Vec::len) == Some(options.riders) {
                                voted = world;
                                say.push(Message::text(json!({"t": "ready", "world": world, "on": true}).to_string()));
                            }
                        }
                        Some("item") => {
                            tally.items.fetch_add(1, Relaxed);
                        }
                        Some("bye") => return Err(format!("told {}", word["why"]).into()),
                        _ => {}
                    }
                }
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) | Message::Close(_) => {}
            },
        }
        for message in say {
            tally.sent.fetch_add(1, Relaxed);
            socket.send(message).await?;
        }
    }
}

/// Round and round at 18 metres a second, laid out as PROTOCOL.md says.
fn body(tick: u32, number: usize) -> Vec<u8> {
    let (radius, speed) = (60.0 + 3.0 * number as f64, 18.0);
    let turn = speed / radius;
    let angle = f64::from(tick) / 60.0 * turn;
    layout(&Ride {
        x: angle.sin() * radius,
        y: 0.3,
        z: angle.cos() * radius,
        vx: angle.cos() * speed,
        vz: -angle.sin() * speed,
        yaw: (angle + TAU / 4.0).rem_euclid(TAU),
        spin: turn,
        throttle: 1.0,
    })
}

struct Ride {
    x: f64,
    y: f64,
    z: f64,
    vx: f64,
    vz: f64,
    yaw: f64,
    spin: f64,
    throttle: f64,
}

#[allow(clippy::cast_possible_truncation)]
fn layout(ride: &Ride) -> Vec<u8> {
    let i16s = |value: f64, unit: f64| ((value * unit).round() as i16).to_le_bytes();
    let mut out = Vec::with_capacity(31);
    out.extend(i16s(ride.x, 32.0));
    out.extend(i16s(ride.y, 256.0));
    out.extend(i16s(ride.z, 32.0));
    out.extend(i16s(ride.vx, 256.0));
    out.extend(i16s(0.0, 256.0));
    out.extend(i16s(ride.vz, 256.0));
    out.extend((((ride.yaw / TAU * 65536.0).round() as u32) as u16).to_le_bytes());
    out.extend([0, 0]);
    out.extend(i16s(ride.spin, 2048.0));
    out.extend([
        0,
        (ride.throttle * 255.0) as u8,
        0,
        (ride.throttle * 15.0) as u8,
    ]);
    out.extend([0; 8]);
    // No hop or boost lately.
    out.push(0xff);
    out
}

#[cfg(test)]
mod tests {
    use crate::protocol::say;
    use crate::protocol::tests::{examples, unhex};

    #[test]
    fn bots_throw_the_longest_item_there_is() {
        let item = |body: &str| {
            say(&serde_json::json!({"t": "item", "world": 1, "body": body}).to_string()).is_ok()
        };
        assert!(item(super::ITEM));
        assert!(!item(&format!("{}!", super::ITEM)));
    }

    #[test]
    fn bots_lay_out_a_craft_as_the_examples_do() {
        let circle = examples("bodies").swap_remove(0);
        assert_eq!(super::body(0, 0), unhex(circle["hex"].as_str().unwrap()));
    }
}
