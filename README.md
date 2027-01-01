# Localux

**Control Matter bulbs from a Raspberry Pi, without a cloud or an account.**

[Version française](README.fr.md)

<p>
  <img src="docs/images/home.webp" width="260" alt="Home page of the app, in simulation: air sensor, rooms, brightness sliders, scenes and lamp cards">
  <img src="docs/images/scenes.webp" width="260" alt="Scenes page of the app, with the scene templates">
  <img src="docs/images/schedules.webp" width="260" alt="Schedules page of the app, in simulation: lights off at a set time, and lights off when leaving">
</p>

Localux is a small server written in Rust. It runs on a Raspberry Pi, talks to Matter over Thread bulbs by radio, and serves its own web app, which you install on your phone from the browser. Scenes, sunrise alarms and schedules run on the Pi, so they work with the phone off or the internet down.

I wrote it to get what Philips Hue offers, with cheaper bulbs.

## Is it for you?

| Your situation | Suggestion |
|---|---|
| You want to read a complete Matter controller application in Rust, from the radio queue to the web app | Yes, start with the [layout](#how-it-is-built) |
| You have a Raspberry Pi, a Thread USB stick and a few Matter bulbs, and you are at ease with a terminal | Yes, but read the [limits](#limits) first |
| You just want to see the app | Run it with [simulated bulbs](#try-it-without-hardware) |
| You want motion sensors, plugs, many brands, or a supported product | Use [Home Assistant](https://www.home-assistant.io/) |

The app, the code comments and the detailed documentation are in French.

## What it does

- Rooms, with one brightness and one tint or colour for the whole room, cards that show the real colour of each lamp, and "all off".
- Static, looping or progressive scenes. They adapt to each bulb: a white bulb never receives a colour.
- Sunrise alarms and "lights off" times, correct across daylight saving changes.
- Lights off when you leave. Every 30 s, the Pi checks whether your phone is on the home Wi-Fi, and it turns off the rooms you chose once the phone has been gone for 5 to 30 minutes. It uses no location, and there is nothing to install on the phone.
- Matter wireless buttons (short, double or long press) and air sensors (CO₂, PM2.5, temperature, humidity), with a 30-day history. So far, this part has only run in [simulation](#limits).
- Access token, HTTPS with a local certificate authority that can only certify private names and addresses.
- Optional remote access through [Tailscale](https://tailscale.com/), with nothing open to the internet.
- Backup and restore, so that a dead SD card does not mean pairing every bulb again.

## Try it without hardware

You need [Rust](https://rustup.rs) 1.89 or later and a C compiler.

```bash
git clone https://github.com/Arnvalen/localux-public
cd localux-public
cargo run -p localux-server -- serve
```

Open <https://localhost:8443>. Two simulated bulbs are waiting, one in colour and one white, with a simulated button and air sensor. Your browser will warn you about the certificate, because the program has just created its own certificate authority in `data/tls/`.

## Install it on a Raspberry Pi

This is what it runs on at my place, and the only setup I have tested:

| Part | Model |
|---|---|
| Computer | Raspberry Pi 3B, Raspberry Pi OS Lite 64-bit (Trixie) |
| Thread radio | Sonoff ZBDongle-E, flashed with an OpenThread RCP firmware |
| Bulbs | IKEA KAJPLATS E14 (colour) and E27 (white) |
| Phone | Android, Chrome |

The [installation guide](docs/DEPLOY.md) (in French) covers the SD card, the border router, pairing, remote access and backups. The PC scripts are written for PowerShell on Windows. The guide gives the equivalent commands for Linux.

## How it is built

| Folder | Role |
|---|---|
| `crates/localux-domain` | Devices, capabilities, scenes, alarms. Knows nothing about Matter or the network |
| `crates/localux-matter` | `MatterBackend` interface, with a simulated backend and a real one based on [`matter-controller`](https://crates.io/crates/matter-controller) |
| `crates/localux-store` | SQLite storage |
| `crates/localux-server` | HTTPS API, scene engine, scheduler, command queues, embedded web app |
| `frontend/` | Web app in plain JavaScript modules, no dependency and no build step |
| `vendor/matter-controller` | Copy of the Matter library with [one fix](vendor/matter-controller/LOCALUX.md): it forgets a command that nobody is waiting for any more |
| `deploy/`, `scripts/` | Installation, maintenance and checks |

The part I had to rework most is the [delivery of commands](docs/NETWORK-COMMANDS.md):

- **One queue per bulb.** A bulb that does not answer does not slow down the others.
- **Only the last wish is sent.** A setting replaced by a newer one never leaves the queue, and "off" cancels everything that is waiting.
- **Written before being sent.** Manual commands go to SQLite first. After a power cut, those still valid are sent again.
- **An acknowledgement is not a state.** A bulb can accept a command without obeying. Localux reads the state back, and the app tells you when it could not confirm it.

The queue has a [mathematical model](docs/THEORIE-FILE.md) (in French). [Lean](https://lean-lang.org/) checks the proofs that the bulb ends up in the last acknowledged state, despite lost, late and duplicated messages, and that no queue that cannot see the future guarantees a shorter wait when settings replace one another. The proofs cover the model. The Rust code is tied to it by random tests.

On my Raspberry Pi 3B, the API replied in 175 ms and 113 ms (medians of 12 commands for each bulb), the bulb's acknowledgement included.

## Limits

- Tested with **two bulbs of one brand**, on one Raspberry Pi. Other Matter lights may work, I have not tried any.
- No plugs and no motion sensors. Buttons and air sensors are written and tested in simulation, but I do not own any yet, so they have never been paired for real.
- My Pi runs version 1.3.2. The new command queue has only run on the real bulbs in normal conditions. I have not yet cut the power of a bulb to see it recover. Room tint and lights off when leaving have been tried on the real bulbs, once each. Two of the fixes made in 1.1.2 have not: what happens after a radio error while a bulb is being described, and when a bulb is slow to answer just before being turned off.
- Leaving is noticed through the Wi-Fi only. Turning the phone's Wi-Fi off, or an empty battery, counts as leaving. If the router gives the phone another address, you have to change it in the app.
- The Thread stick sometimes drops out for a few seconds. Localux retries, but I have not found the cause.
- It reads what the bulb reports. It cannot see whether the light is really on.
- The E14 bulb has a defect (firmware 1.2.0): when colour and brightness fades follow each other without a pause, as the sunrise alarm did before 1.3.2, it flickers, then stays lit while reporting that it is off. I saw it five times out of five. Each fade now ends 1 s before the next one, and both trials with this pause went well. I do not know the exact cause inside the bulb. If it gets stuck, turn it on, pick blue, then turn it off.
- This is a personal project, not a certified Matter product.

## Tests

```bash
cargo test --workspace                             # simulated bulbs, no radio
node --test scripts/command-transport-check.mjs    # phone side of the command queue
bash scripts/wifi-watchdog-check.sh                # decisions of the Wi-Fi watchdog
lean docs/preuve/File.lean                         # proofs of the command queue (Lean 4.37.1)
```

## With help from an AI

The code, the tests and the documentation were written with an AI assistant. The need, the constraints and the decisions are mine.

## Licence

[Apache-2.0](LICENSE). You can use, change and redistribute it, including commercially. If you redistribute it, keep the [NOTICE](NOTICE) file, which credits this project.

Matter, Thread, IKEA, Philips Hue, Raspberry Pi, Sonoff and Tailscale are trademarks of their owners. Localux is not affiliated with any of them.

More about the project: [arnvalen.ch](https://arnvalen.ch/en/projects/localux.html).
