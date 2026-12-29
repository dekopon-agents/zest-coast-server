# zest-coast-server

Rooms for up to eight friends racing in [Zest Coast](https://dekopon-agents.github.io/play/zest-coast/), a watercraft game in the browser.

Each browser rides its own craft, so steering never waits for the network. The server owns everything the players have to agree on: the room, the clock, the start, the last lap, the finishing order and the results. It passes each craft on without looking inside. A cheat can cheat; it's for friends.

One program, one task per room, nothing on disk. A restart ends every room.

## Run it

```sh
ORIGINS=http://localhost cargo run
```

| Setting | Default | |
|---|---|---|
| `ORIGINS` | `https://dekopon-agents.github.io` | Pages allowed in, separated by commas. `http://localhost` allows any port |
| `LISTEN` | `0.0.0.0:8080` | `/play`, `/voice`, `/healthz` and `/status` |
| `METRICS_LISTEN` | `0.0.0.0:9090` | `/metrics`, on its own port so that the public one doesn't show it |
| `VOICE` | `off` | `on` lets players talk to each other |
| `STUN_URLS`, `TURN_URLS` | | For voice: where browsers find their address, and a relay. Lists separated by commas |
| `TURN_SECRET` | | The relay's `static-auth-secret`. Needed with `TURN_URLS`. Never sent to anybody |

Voice needs coturn beside it. [deploy/](deploy/README.md) sets that up on a Raspberry Pi.

Put it behind something that does the encryption. It holds 12 rooms and 54 sockets that aren't in one, and with voice 16 more. On SIGTERM it opens no rooms and starts no races, gives the races that are on five minutes to finish, and exits, so allow it 320 seconds.

The image is `ghcr.io/dekopon-agents/zest-coast-server`, for arm64 and amd64. It runs as user 65532 and needs no disk. Each release names the digest, and `gh attestation verify` says where it came from.

## Write a client

[PROTOCOL.md](PROTOCOL.md) is all of it. Each release carries `examples.json`, with every message as it goes over the wire, for both sides to test against.

## Work on it

| File | |
|---|---|
| `src/protocol.rs` | What goes over the wire, and what is refused |
| `src/room.rs` | The rules of a room. No sockets, and it is told the time, so tests move the clock |
| `src/voice.rs` | Who can be heard in a room, the notes between their browsers, and passwords for the relay |
| `src/server.rs` | Sockets, tasks, limits, stopping |
| `src/bots.rs` | Riders for load tests |

```sh
cargo test
ORIGINS=https://dekopon-agents.github.io cargo run --release &
cargo run --release -- bots --rooms 8 --seconds 60
```

Eight full rooms for two minutes on an Apple M5 Max, with the longest items there are:

| Version | Items a second from each rider | Of one core | Memory |
|---|---|---|---|
| 0.1.1 | | 5.3% | 5.3 MB |
| 0.2.0 | none | 5.5% | 5.3 MB |
| 0.2.0 | 2 | 5.7% | 5.4 MB |
| 0.2.0 | 4, the most allowed | 6.7% | 5.3 MB |

To release, raise the version in `Cargo.toml`, merge, and run the Cut release workflow with `v` and the version.

Report a security problem through [private reporting](https://github.com/dekopon-agents/zest-coast-server/security/advisories/new), not an issue.

Apache-2.0 or MIT, as you like.
