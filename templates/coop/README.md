# {{title}}

Made from the **Co-op** template of OxideEngine: a campfire, a dark wood, and shades that fear the light. Carry wood to
the fire and keep it burning until dawn, alone or with up to eight players.

The same game, with the same code, is played in four ways:

| | How |
|---|---|
| **Alone** | *Play alone* |
| **Two on one screen** | *Two on this screen*: the first player has keyboard and mouse, the second a gamepad |
| **One hosts, the others join** | *Host a game*, and *Find a game* on the other computers |
| **On a server of yours** | `oxide package --server linux`, then *Find a game*: see [Put a server online](#put-a-server-online) |

- [How it is played](#how-it-is-played)
- [Try it in the editor](#try-it-in-the-editor)
- [Play with friends](#play-with-friends)
- [Put a server online](#put-a-server-online)
- [What is in the project](#what-is-in-the-project)
- [Make it your game](#make-it-your-game)
- [When something does not work](#when-something-does-not-work)

## How it is played

| Keyboard and mouse | Gamepad | |
|---|---|---|
| W A S D | left stick | walk |
| Shift | press the left stick | run |
| Space | South (A, Cross) | jump |
| Mouse | right stick | look around |
| **E** | West (X, Square) | pick up a log, put the wood on the fire, hold to help a friend who is down |
| **Q** | North (Y, Triangle) | plant a torch: it takes a log |
| Esc | Start | pause |

- The campfire burns wood. If it goes out, the night is lost. With more players it is hungrier.
- The shades come for the nearest player and hurt whoever they touch. They do not enter the light: that of the campfire,
  which is wider the more wood it has, or that of a torch.
- Who has no health left falls. A friend who holds **E** beside them gets them up. When nobody can help, they lose one of
  their three lives and come back by the fire.
- At dawn the night is won. The next one has more shades, and your torches are still there.

## Try it in the editor

Press **Play** for one player. For more, open the menu with the people beside Play and choose how many: the viewport is
the player who hosts, each of the others has a window. Press Play, then *Start with everybody* in the viewport. From the same
menu you can try a slow network. **Window › Players** shows who plays, how late they are and how often their character had to be
corrected.

For two on one screen press Play, then *Two on this screen*. Connect a gamepad first: without one the second player
can only watch, and their half of the screen says so.

## Play with friends

**In the same house.** One chooses *Host a game* and *Start*. The others choose *Find a game*: the match is in the list.
The first time, Windows asks whoever hosts whether the game may use the network: say yes.

**In another house.** Whoever hosts opens **UDP port 7777** in their router, towards their computer, and tells the others
their public address, which they write in *Find a game*. If opening a port is not possible, use a server.

**A password** keeps out who does not know it, and encrypts what travels. Without one anybody who finds the match can join.

A game that began alone can be opened to others too: *Esc*, then *Let others join*. The same menu adds the second player on
this screen, so two people on a sofa can play with two in another city.

The camp can be saved (*Esc*, *Save / Load*) by whoever hosts: the nights, the torches, and every player with their things.

## Put a server online

A server is this same game without window, graphics card or sound. It is always on, and nobody has to host.

In short: one command on your PC builds the server; you copy it to a machine that is always on, and start it; you write its
address in the game, once. From then on *Find a game* shows that server to everybody, and every other one you add.

```text
 your PC                       a machine on the internet          who plays
 oxide package --server linux
        └── copy ───────────►  the server, UDP port 7777  ◄────── Find a game › Join
                                        ▲
                                        └── "I am here too" ──── your other servers
```

You need a machine with a public address: any small rented Linux server (a *VPS*), 64-bit Intel or AMD, with 1 GB of memory
or more.

### 1. Build it, on your PC

Once, to compile for Linux from Windows:

```powershell
winget install zig.zig
```

```powershell
cargo install cargo-zigbuild
```

Then, in the folder of the project:

```powershell
oxide package --server linux
```

The result is in `Build/`, a folder and a `.zip`: the program, the game's content, a `README.txt`, a `Dockerfile` and a
`.service` file.

### 2. Put it on the machine

Copy the `.zip` there (`scp`, or the file manager of your provider), unzip it, and open **UDP port 7777** in the firewall of the
machine and in the one of the provider, if it has one. To try it:

```bash
chmod +x ./*Server
./*Server --name "My first server" --world camp
```

It says on which port it is open. Leave it running, and on your PC choose *Find a game* and write the address of the machine:
you are in.

### 3. Leave it always on

Read `README.txt` in the package: it has the commands, already with the names of your game, for a service of the machine
(systemd) or for Docker. In both cases the server starts with the machine, starts again if something goes wrong, and saves
the world every five minutes and when it stops.

| Option | |
|---|---|
| `--name "Forest camp"` | what is read in the list |
| `--password friends` | only who knows it gets in, and the connection is encrypted; better in the variable `OXIDE_PASSWORD` |
| `--max-players 8` | how many can play |
| `--world camp` | keeps a camp: who comes back finds it, with their things |
| `--port 7778` | for a second server on the same machine |

### 4. The list of servers

Write the address of your server in [`src/servers.rs`](src/servers.rs), a name or a number, and compile the game:

```rust
const SERVERS: &[&str] = &["play.mygame.com"];
```

Now *Find a game* shows it to everybody, with its name, its players, its delay and a mark if it wants a password. A click, and
you play.

**More servers.** Build them with that same line and start them wherever you like. Each one tells the server you wrote there
that it exists, and that one tells whoever opens the list: they appear by themselves, and disappear when they
close. You do not have to publish the game again, and there is no other service to run.

A name is better than a number: when the machine changes, you change where the name points, and the games of your players find it.

### 5. When you change the game

Players and server must have the same version: a server of another one is in the list, marked, and cannot be joined. Build
the server again, stop it, replace its files and start it. The worlds are in another folder, and stay.

## What is in the project

The level is [`Content/levels/camp.scn.ron`](Content/levels/camp.scn.ron). What it is made of are Actors: double-click one to open it.

| Actor | |
|---|---|
| [`characters/player.oxactor`](Content/characters/player.oxactor) | a player; the Player Starts of the level make one for each |
| [`characters/shade.oxactor`](Content/characters/shade.oxactor) | a shade, with its script |
| [`props/campfire.oxactor`](Content/props/campfire.oxactor), [`props/torch.oxactor`](Content/props/torch.oxactor) | what burns |
| [`props/log.oxactor`](Content/props/log.oxactor) | wood; where it falls are the *Log Spots* of the level |
| `props/pine*.oxactor` | the trees |

The code is short, a file for each thing:

| File | |
|---|---|
| [`src/night.rs`](src/night.rs) | the rules of the match, and the sky that turns |
| [`src/fire.rs`](src/fire.rs) | fire: burning, light, how far it keeps the shades |
| [`src/wood.rs`](src/wood.rs) | the logs |
| [`src/hands.rs`](src/hands.rs) | E and Q |
| [`src/health.rs`](src/health.rs) | getting hurt, falling, being helped |
| [`src/shades.rs`](src/shades.rs), [`Content/scripts/shade.ox`](Content/scripts/shade.ox) | the shades: what they feel in Rust, what they want in Tarsia |
| [`src/players.rs`](src/players.rs) | colours, names, the logs on the back |
| [`src/hud.rs`](src/hud.rs), [`src/menu.rs`](src/menu.rs) | what the screens show and do; the screens are in `Content/ui/screens` |
| [`src/servers.rs`](src/servers.rs) | your servers |

### Why it works for everybody

There is no network code in the rules. Four habits are enough:

1. **What happens goes in `FixedUpdate`, in the set `GameplaySystems`.** It runs only on the machine that decides: yours
   when you are alone, the host's, or the server. Look at `burn` in `src/fire.rs`.
2. **What it looks like goes in `Update`.** It runs on every machine, from what is known there. Look at `glow`, beside it.
3. **What the others must know is shared:** `app.share::<Fire>()`, once. When the server changes a `Fire`, it changes everywhere.
   An Actor that the server spawns, a log or a torch, appears on every machine by itself.
4. **A character obeys the `PlayerInput` of its player,** not the keyboard. Look at `use_hands` in `src/hands.rs`: it does not know
   who sits here and who is far away.

Two smaller ones: change a shared value when it means something, not at every step (`burn` runs once a second); and what
everybody can work out alone does not have to travel (the hour of the sky, in `src/night.rs`).

## Make it your game

- **Numbers.** How long a night is: `NIGHT_SECS`. How hungry the fire is: `burn`. How many shades come: `wanted` in `src/shades.rs`.
- **The shades.** Change `Content/scripts/shade.ox` while the game plays and save it: they change their mind at once.
- **The wood.** Move the trees, the rocks and the Log Spots in the editor. The paths of the shades follow.
- **Something new to share.** Write a component with `#[derive(Component, Reflect, Default)]` and `#[reflect(Component, Default)]`, say
  `app.share::<YourComponent>()`, and change it in a system of `GameplaySystems`.
- **The HUD.** Open `Content/ui/screens/hud.oxui` in the UI Editor. What begins with `player:` is of the player whose screen it is, so
  it is right also when the screen is divided.
- **The screen divided another way:** `SplitScreen { layout: SplitLayout::Stacked, ..default() }` as a resource. Up to four can play
  on one computer: `LocalPlayers(4)`, with a gamepad for each after the first.

## When something does not work

| | |
|---|---|
| The match is not in the list, in the same house | the firewall of whoever hosts stops it: allow the game in *Windows Security › Firewall*; or write the address that the pause menu shows |
| *Nobody answered* | the address, the port or the password is wrong, or UDP port 7777 is closed on the way |
| *That game is another version* | build and give the same version to everybody, server included |
| The second player does not move | connect a gamepad: the first one goes to them |
| The server says that the port is used | another one is running: stop it, or use `--port` |
| What does the server say? | `journalctl -fu <name>` with systemd, `docker logs` with Docker, or `logs/game.log` in its data folder |

What is still to come: invites through Steam, which need no open ports. This template was tried with several games on one
computer, on Windows and on Linux with a simulated slow network, not yet for days on a rented server.

---

The Mannequin is from Quaternius' Universal Animation Library (CC0). The other models are made for this template (CC0). More on
multiplayer in the documentation: https://oxideengine.org/gameplay/multiplayer
