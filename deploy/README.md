# Voice chat on a Raspberry Pi

Players hear each other from browser to browser. The Pi introduces them, and carries the sound only for those who can't reach each other. Two programs do that:

| Program | Does | Open to the internet |
|---|---|---|
| zest-coast-server | Introduces browsers, on `/voice` | TCP 443, through your reverse proxy to port 8080 |
| [coturn](https://github.com/coturn/coturn) | Tells browsers their own address (STUN) and relays for those who need it (TURN) | UDP and TCP 3478, TCP 5349, UDP 49160–49359 |

Keep 9090 and 8080 closed to the internet.

## First, find out whether the Pi can be a relay

Compare the public address that your router shows with what `curl https://api.ipify.org` says on the Pi. If they differ, or the router's is between 100.64.0.0 and 100.127.255.255, your provider shares one address among many customers (CGNAT). Nobody can then reach a relay on the Pi, whatever you forward. Run coturn on a small public server instead, with the same file. The game server can stay on the Pi.

A TUN interface on the Pi doesn't help: it changes nothing about the other players' networks.

## Set it up

1. Point a DNS name at your public address, such as `turn.example.com`. Don't put it behind a proxy such as Cloudflare's, which doesn't pass TURN.
2. Forward the ports in the table from your router to the Pi.
3. Check the clock with `timedatectl`. The relay's passwords carry the time, so it must say `System clock synchronized: yes`.
4. Get a certificate for the name, and let coturn's user read it. Restart coturn whenever the certificate is renewed.
5. Make a secret with `openssl rand -hex 32`. It stays on the Pi: never put it in the game's page or in a repository.
6. Install coturn. Copy [`turnserver.conf`](turnserver.conf) to `/etc/turnserver.conf`, replace the addresses, the name and the secret, and make the file readable only by coturn.
7. Give zest-coast-server these settings, from a file that only its operator can read:

```sh
VOICE=on
STUN_URLS=stun:turn.example.com:3478
TURN_URLS=turn:turn.example.com:3478?transport=udp,turn:turn.example.com:3478?transport=tcp,turns:turn.example.com:5349?transport=tcp
TURN_SECRET=the secret
```

`/status` then says `"voice":true`, and the game shows **Voice chat** to players with friends. Take `VOICE` out to switch it off: racing goes on without it.

## Try it

Open the game on two machines with `?voice=relay` on the address. Everything then goes through coturn, however near they are. Leave one address at a time in `TURN_URLS` to try UDP, TCP and TLS. `turnserver -v` logs every connection.

Then try it from networks that have nothing to do with each other: another home, a phone on mobile data, and somewhere that blocks UDP. On the Pi watch `top`, coturn's log and how much your line uploads.

## What it costs

Each player sends to every other, about 24 kbit/s before overhead. In a full room of four that is three uploads for each. If all of them need the relay, your line carries twelve streams in and twelve out, about 300 kbit/s each way before overhead.

Four is the most in one room's voice chat, though eight can race. More would need a server that mixes or forwards the sound (an SFU). That one could also listen, which coturn can't.

## What the others can find out

Browsers that connect directly learn each other's internet address. The game says so before a player turns voice on. `?voice=relay` hides it from the other players, though not from the Pi.

How loud somebody is, is worked out in each browser. A changed page could hear everybody in voice chat in its room, wherever they are.
