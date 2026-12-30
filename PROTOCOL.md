# The protocol, version 1

One WebSocket per player, at `/play`. Text messages are JSON objects with a type in `t`. Binary messages carry clocks and craft. Numbers in binary are little endian. [`protocol/examples.json`](protocol/examples.json) holds an example of every message, and both sides test against it.

Each browser rides its own craft and says where it is. The server owns the room, the clock, the start, the finishing order and the results. It never looks inside a craft.

A message from a browser is at most 2,048 bytes, and one from the server at most 4,096. A message that doesn't decode ends the connection. A message that decodes but makes no sense now, such as `start` from somebody who isn't the host, is ignored.

Text and binary messages share one stream, in order. Craft can be dropped, and so can an `item`. No other text ever is. Somebody who falls more than 64 text messages behind is disconnected, and comes back with their token to the room as it is.

## Worlds

`world` in `room` is a count that goes up when the water under everybody changes: when the host picks another course or something else in `more`, when a race is set on the grid, and when it is over or called off. So a world is one race, or one wait between races.

Whatever is only true in one world says which it was meant for, and is ignored in any other: a late tap on Start, last race's duck, a craft still on the old course, a switch meant for the race before. Use the `world` from the last `room` you handled. `setup`, `kit`, `loaded`, `awake` and `leave` are true whenever they arrive and carry none.

## Coming in

The browser speaks first, within ten seconds:

```json
{"t":"hello","v":1,"rules":7,"name":"Deke","kit":"{…}","room":"K7M2QX","token":null}
```

- `v`: this protocol's number. `t` and `v` keep their meaning in every version.
- `rules`: the number of the game's rules. See [Versions](#versions).
- `name`: cleaned by the server to 16 visible characters. Use the name in `room`, and draw it as text.
- `kit`: any string up to 1,024 bytes, passed on unread. Check a friend's kit before wearing it.
- `room`: the code from the link, or `null` to open a new room. A new room needs `setup` too, as below.
- `token`: from the last `welcome`, kept in session storage, or `null`. It takes back the same seat for 60 seconds after a drop. If the seat has gone it is ignored and you join as somebody new.

The answer is `welcome`, then a `kit` for every other player, then `room`. Or it is `bye`.

```json
{"t":"welcome","v":1,"code":"K7M2QX","seat":2,"token":"…","now":5400,"away":0,"progress":null}
```

`seat`, 0 to 7, is you, everywhere below. `now` is the room's tick as this was sent, which will do until the clock is measured. `progress` is the last one you sent, if you are coming back to a race that is still on, and `away` is how many ticks ago the server last heard from you. After 600 or more, go back to your last gate, and don't play out or claim what you missed.

## The browser says

| `t` | With | |
|---|---|---|
| `setup` | `course`, `laps` (1–9), `catch_up`, `more` | Host only, between races |
| `switch` | `world`, and all of `setup` | Host only. Another course now, whatever is on. See below |
| `kit` | `kit` | Changed clothes |
| `loaded` | `load` | Everything in the room up to this `load` is ready to draw. Once for each `load` |
| `ready` | `world`, `on` | Ready, or after a race Again. See below |
| `start` | `world` | Host only. Doesn't wait for `ready` |
| `progress` | `world`, `lap` (laps finished), `at` (metres since the start), `keep` (any string up to 512 bytes) | Every second and at each gate. `keep` comes back in `welcome` |
| `finish` | `world`, `tick` | Send it before the first craft packet from after the line |
| `emote` | `world`, `id` | |
| `duck` | `world`, `to` | A seat |
| `item` | `world`, `body` (any string up to 200 bytes without control characters) | Something thrown, or a hit. Riders only, during a race. See below |
| `awake` | `on` | `false` as the tab is hidden, `true` when it is back. Also `true` about once a minute while somebody is really playing |
| `leave` | | Gives up the seat at once. Don't send it on `pagehide`: a refresh fires that too |

The first race starts when everyone awake is ready and there are at least two, or when the host says. After a race it starts when everyone awake has tapped Again, or at `again` if anybody has. If nobody has by then, nothing starts, and the next to tap gives the others 20 seconds more. Riders who are in can tap while the rest are still out. `ready` in `players` says whether a tap was heard: one that was on its way as the race ended was not. A tap that was heard still counts after the host picks another course.

Every start then waits until everyone awake has loaded, for at most 20 seconds, and gives four seconds' notice of Go. None of that needs the host.

`switch` is `setup` and `start` in one, and it works at any time. During a race it calls the race off. That race gets no places, no points and no results, and `race` is `null` until the next one starts. Points from earlier races stay. The room goes to `loading`, and from there it is a start like any other: answer `loaded`, and the race begins by itself. If everyone has the course already, the next `room` you hear may be the next race, with no `loading` and no `null` between, so tell races apart by `world`. Its grid takes everyone with the host's rules who hasn't been away for ten seconds, late friends included.

- While a race is on, only the seat in `host` can do it, even when `anyone` is set.
- While a race is loading, another course or `more` gives everyone the 20 seconds again. Other laps don't.
- The course that is on already starts over, with nothing to load.
- Two taps before the first is answered count once, because the second names a world that has gone. A switch that is still on its way as the loading ends is lost for the same reason. Show the course in `setup`, not the one that was tapped.
- Once `closing` is set it does nothing, because no other race could start.

`more` is any string up to 256 bytes without control characters, passed on unread, for whatever else the browsers agree on. Leave it out and it is empty, also when it was set before. A change to it counts as a new course: `world` and `load` go up.

`item` goes to everybody else at once, unread. Each rider can send 10 at once and 4 a second after that, and the server drops the rest. They don't count toward the limit below. Before the race is on, after it is over and from a late friend they are ignored.

Course and emote ids are up to 32 of `a-z`, `0-9` and `-`.

Beyond 30 at once or 5 a second the server reads them more slowly, and everything behind them waits.

## The server says

**`room`** is everything there is to know, sent whole whenever any of it changes. There are no separate events for joins, laps, places or results: compare it with the one before. Missing one costs nothing.

- `world`, as above. `now`: the room's tick as this was sent.
- `phase`: `lobby`, `loading` or `race`.
- `host`: a seat. `anyone`: the host has been away ten seconds, so anybody may do the host's jobs.
- `setup`, as the host sent it, always with `more`. `load` goes up when there is a new kit, course or `more`. Load, then answer `loaded` with that number.
- `again`: the tick when the votes for another race are counted without the rest, or `null`.
- `players`: `seat`, `name`, `rules`, `ready`, `loaded`, `away` (gone or hidden), `points` for the evening.
- `race`: the race that is on, or the last one, or `null`.
  - `race`: its number in this room. Pay a player's points once for each room code and race number, however often the results arrive. A race that was called off leaves a gap in the numbers. `course`, `laps`, `catch_up` and `more` are settled when it starts.
  - `start`: Go. The race clock is `tick - start`: negative in the countdown and zero at Go, on every screen. Waves run on the room's ticks.
  - `last_lap`: the tick the last-lap surprise begins, about a second ahead, or `null`. If it has already passed when you hear of it, change the course at once.
  - `ends`: the tick when everybody still out is placed by distance, or `null` until somebody finishes.
  - `over`: these are the results.
  - `riders`, front of the grid first: `seat`, `name`, `finish` (tick or `null`), `place` (`null` until certain), `points`.
- `closing`: the server is about to restart. This race can finish.

A finish waits up to two seconds for the others to report past it. A place, once given, never changes, so a finish that arrives after that goes behind it, whatever its tick. Finishes within 3 ticks of the first one in that place share it: at 0, 3 and 5 the places are 1, 1 and 3. A seat that isn't in `riders` is a late friend riding about. Nobody new gets the seat of a rider who left, so with eight in the race a newcomer hears `full` until it is over.

**`kit`**: `seat`, `kit`. **`emote`**: `now`, `seat`, `id`. **`duck`**: `now`, `from`, `to`; the browser in seat `to` puts the duck in front of its own rider. You hear your own as well.

**`item`**: `now`, `seat` (who sent it), `body`. You don't hear your own. It belongs to the `world` of the last `room` before it. Any string may arrive, so check it, and ignore one from a seat you aren't drawing, or from before your first `room`. One sent while you were reconnecting never comes, so whatever has to last belongs in a craft's body. Somebody with 32 text messages still waiting is sent no items until they catch up.

**`bye`** is the last message on a connection.

| `why` | What to do |
|---|---|
| `no_room` | The code is wrong or the room has closed. The answer takes a second |
| `full` | Eight already |
| `busy` | Every room is taken. Try later |
| `old_page` | This page speaks a protocol the server has dropped. Reload |
| `old_server` | The page is newer than the server. Try later |
| `elsewhere` | The same player opened another tab. Stop, and don't reconnect |
| `idle` | Nobody had raced or touched anything for half an hour |
| `restart` | The server is restarting. The room is gone; open another in a minute |
| `left` | You asked |
| `bad_message` | A bug |

If the connection drops without a `bye`, reconnect with the token: after a second, then two, then four.

## Clocks

Room time is milliseconds since the room opened. A tick is a sixtieth of a second of it: `tick = floor(ms * 60 / 1000)`. Waves, craft packets, starts and finishes all use room ticks.

To read it, send 9 bytes, and get 13 back at once:

| Byte | Browser | Server |
|---|---|---|
| 0 | `1` | `1` |
| 1–8 | anything, such as `performance.now()` as an f64 | the same 8 bytes |
| 9–12 | | room time, u32 |

With `t0` sent and `t1` received, `offset = room - (t0 + t1) / 2`. Take it from the quickest of the last dozen or so answers, because a slow answer is slow in one direction. Ask ten times on arrival, then every two seconds. During a race move toward a new offset by a few milliseconds a second, and never jump. A new connection to the same room has the same clock. A new room has a new one.

The race runs on this clock and not on frames. A device that falls behind runs every tick it missed, hands off.

The server refuses craft and finishes more than half a second ahead of its own clock.

## Craft

The same packet goes both ways, 30 times a second:

| Byte | |
|---|---|
| 0 | `2` |
| 1 | the low byte of `world` |
| 2–3 | u16. From the server, this packet's number. From the browser, the number of the last packet it got, or 0 |
| 4… | craft, one after another, at most 8 |

Each craft:

| Byte | |
|---|---|
| 0 | seat |
| 1 | length of the body, at most 64 |
| 2–5 | u32, the tick this was true |
| 6… | the body |

Ignore the craft in a packet from another world, but do acknowledge it. Send your own craft. Later one browser may ride others too; today the server drops any seat but yours. While you have no craft, send the four bytes alone, so that the server knows you are listening. It sends at most 20 packets beyond the last one you acknowledged and then waits, which is what keeps a slow phone from falling further and further behind.

The server sends the newest of every other craft heard from in the last half second, about 30 times a second. A tick you have already seen is a repeat. A craft that stops coming should coast, then fade.

If `bufferedAmount` isn't zero, skip a craft packet instead of adding to the queue. Beyond 60 binary messages at once, or 60 a second after that, clocks included, the server drops the extra.

### The body

This part is between browsers. The server passes it on unread, so it can change without a new server. It only ever grows at the end: read the fields you know, ignore the rest, and use the default for any that are missing. Changing a field means a new rules number. Any bytes at all may arrive, so clamp before using them as an index.

| Byte | Type | Field | Unit |
|---|---|---|---|
| 0 | i16 | x | 1/32 m |
| 2 | i16 | y | 1/256 m |
| 4 | i16 | z | 1/32 m |
| 6 | i16 | vx | 1/256 m/s |
| 8 | i16 | vy | 1/256 m/s |
| 10 | i16 | vz | 1/256 m/s |
| 12 | u16 | yaw | 1/65536 turn |
| 14 | i8 | pitch | 1/80 rad |
| 15 | i8 | roll | 1/80 rad |
| 16 | i16 | spin | 1/2048 rad/s |
| 18 | i8 | steer, as eased by the craft | 1/127 |
| 19 | u8 | throttle, as eased by the craft | 1/255 |
| 20 | i8 | steer held | 1/127 |
| 21 | u8 | throttle held, low 4 bits; brake held, high 4 bits | 1/15 |
| 22 | u16 | flags, below | |
| 24 | u8 | meter | 1/255 |
| 25 | u8 | seconds in the air | 1/50 s |
| 26 | u8 | seconds left of down, or else of spinout | 1/100 s |
| 27 | u8 | wobble | 1/100 s |
| 28 | u8 | trick time | 1/100 s |
| 29 | u8 | rest before the next hop | 1/100 s |
| 30 | u8 | taps: ticks before this one that hop last went down, low 4 bits; boost, high 4 bits. 15 for none lately | tick |

Flags, from bit 0: hop held, boost held, boosting, flying, down, moved (put back on the course: jump, don't slide), shield, perched; bits 8–10 the handling level; bits 11–13 the trick (0 none, 1 leaf-spin, 2 peel-flip, 3 cedar-roll, 4 mustache-twirl); bit 14 set if the trick goes the negative way; bit 15 set while a landing waits for the water to take the craft. The taps are there because one shorter than the gap between packets would otherwise never be seen. Values too big for their field are clamped, not wrapped.

Bytes 31 to 37 are the landing the craft is still in the water from, and 38 is how far it has come:

| Byte | Type | Field | Unit |
|---|---|---|---|
| 31 | u8 | plunge | 1/255 |
| 32 | u8 | hard | 1/180 |
| 33 | u8 | deep | 1/250 m |
| 34 | u8 | grade | 1/255 |
| 35 | i8 | tip | 1/16 |
| 36 | i8 | rock | 1/32 |
| 37 | u8 | leant | 1/200 |
| 38 | i16 | travelled since the start | m |
| 40 | u8 | cough: seconds of half power left after a missed buoy | 1/100 s |

## Voice

A second WebSocket, at `/voice`, on which browsers introduce themselves to each other for WebRTC. The sound never comes to this server. It is there if `/status` says `"voice":true`. Whatever happens to it, the race goes on, and a drop of either socket leaves the other alone.

Everything is text, and a message is at most 10,240 bytes. One that doesn't decode ends the connection. Within ten seconds the browser says:

```json
{"t":"hello","v":1,"room":"K7M2QX","token":"…"}
```

`v` is the number of this part alone. `room` and `token` are from `welcome` on `/play`. The answer is

```json
{"t":"welcome","v":1,"id":"5e0f…","seat":2,"ice":[{"urls":["stun:…"]},{"urls":["turn:…"],"username":"…","credential":"…"}]}
```

`id` is this voice, for as long as this socket lasts. Every new socket gets another. `ice` goes into `RTCPeerConnection` as it is, and may be empty.

**`voices`**: everybody in voice chat, you included, each with `id` and `seat`. It comes whole whenever it changes, and every five seconds. Connect to every `id` that is new, and close the connection to one that has gone. With nothing for 15 seconds the line is dead.

**`signal`** goes to one other voice. Send `to` (an `id`) and `body`. It arrives with `from`, `seat` and `body`; the server fills in the first two, so nobody can pass for somebody else. One for an `id` that has gone is lost. `body` is any string up to 8,192 bytes without control characters, passed on unread. The game puts JSON in it: a description, `{"type":"offer","sdp":"…"}`, or a candidate, `{"candidate":"…","sdpMid":"0",…}`. Any string may arrive, so check it.

Both ends may make an offer at once. The one whose `id` sorts first is the polite one and gives way ([perfect negotiation](https://www.w3.org/TR/webrtc/#perfect-negotiation-example)).

**`ice`** brings new passwords for the relay every ten minutes, because each one stops working after fifteen. Use it for connections from then on, and hand it to those you have with `setConfiguration`.

Beyond 100 messages at once or 10 a second the server reads them more slowly. None are dropped. A browser with more than 64 waiting is disconnected.

**`bye`** is as on `/play`. If the connection drops without one, come back with the token.

| `why` | |
|---|---|
| `no_seat` | The token holds no seat in this room. The answer takes a second |
| `full` | Four are in voice chat already |
| `elsewhere` | The same player opened another voice socket |
| `left` | The seat was given up, or kept for a minute in vain |
| `no_room`, `restart`, `idle`, `old_page`, `old_server`, `bad_message` | As on `/play` |

A voice needs a seat, not a socket on `/play`: it goes on while the seat is kept. How loud each one is, is for the browser to work out from where it draws the riders. Nothing here checks it.

## Versions

Three numbers, and they move apart:

- **`v`, the protocol.** What this page describes. The server speaks this one and, once there is a second, the one before. `GET /status` lists them in `protocols`. The server ships first.
- **`rules`, the game.** Goes up whenever two pages would disagree about a craft, a course or a body. Only players whose number equals the host's are on the grid, and craft pass only between equal numbers. The higher number wins: a page that sees a higher one in `players`, while no race is on, reloads. Once per number, remembered in session storage, or a made-up number could reload everybody for ever.
- **The server's own version.** Nobody needs it but the operator. `switch`, `item` and `more` came with 0.2.0; an older one hangs up on the first two. It is new enough if `setup` in `room` has a `more`. `/voice` came with 0.3.0, and has a `v` of its own.

## Asking whether the server is up

`GET /healthz` answers `ok`. `GET /status` answers

```json
{"server":"0.3.0","protocols":[1],"voice":true,"open":true,"rooms":3,"most_rooms":12,"players":17}
```

Both can be fetched from the game's page.
