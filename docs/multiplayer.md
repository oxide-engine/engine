# Multiplayer

**Status: phases 0 to 6 are built**, 7 and most of 8 are not. *What works* says what there is,
*What was measured* how it was tried, *Not done yet* what is missing. The work is followed in #133.

A game made with OxideEngine can be played by several people:

- one player **hosts** the match on their own PC and plays in it, for a group of friends;
- or the game is built as a **dedicated server**, a program without a window that runs on
  a machine of the developer, on Windows or on Linux.

It is the same game, the same code and the same saved world in both cases, and when it is
played alone.

## What works

| | |
|---|---|
| One screen | two to four players at one machine, each with a part of the window, a HUD and a gamepad (`docs/gameplay-framework.md`); whoever hosts can have a second player beside them |
| Finding a match | a list of servers: those in the house by themselves, those online through one that the game knows (*The list of servers*) |
| Hosting and joining | a player hosts and plays; the others join by address, also in the middle of a match; a password keeps the others out and encrypts the connection |
| Dedicated server | the game itself without window, graphics card or sound card, on Windows and on Linux; the Linux one is compiled on Windows (*Dedicated server*) |
| The own character | answers at once (prediction) and is put right by the server |
| The others | drawn a little in the past, between two known places |
| Levels and actors | the match opens the level of the server on every machine; doors, movers, pickups, scores and whatever is made or taken away during play are the same for everybody |
| Tarsia | scripts run on the server; their public fields reach everybody |
| The world | saved by whoever hosts, people included; a server keeps one by itself |
| Large Worlds | everybody loads and is told of what is near them, however far apart they are ([large-worlds.md](large-worlds.md)) |
| Editor | Play with 1 to 8 players, with a slow network on request |

In code there is little to know:

```rust
// The other players see this component (and the entity that has it).
app.share::<Health>();

// Rules: in the fixed step, in `GameplaySystems`. They run where the match is decided.
app.add_systems(FixedUpdate, burn.in_set(GameplaySystems));

// Looks: in `Update`. They run on every machine.
app.add_systems(Update, show_smoke);
```

- `GameplaySystems` in `FixedUpdate` runs only on the machine that decides;
  `has_authority` is the same question as a run condition.
- A character reads the input of whoever moves it (`PlayerInput` through `ControlledBy`),
  never the keyboard.
- `Shared` on an entity: the others have it, and see where it is, without a shared
  component of its own. `OnlyHere`: it is never sent.
- `SessionRequest::{Host, Join, Leave, Kick}` for the menus of a game, `Session` for what
  they show.

## The idea

**A game is always a server.** Played alone, the game is the server of itself, with one
local player and nobody connected. There is one way to write gameplay, not a single-player
one and a multiplayer one, so a game made from a template is ready for the network without
a second version of its code.

What follows from it:

- The **server has the authority**: it runs the rules, the physics and the scripts. The
  other machines (the **clients**) send what their player wants to do and show what the
  server says happened.
- A client never says where its character is. It sends **input**; the server moves the
  character. A modified client cannot put itself where it likes.
- The player's own character still answers at once: the client moves it right away with
  the same code as the server (**prediction**) and corrects itself when the server
  disagrees.
- Loading a save, joining a match that is running and starting a level are the same work:
  the world is built from data that the server has.

## Decisions

Taken with the user on 2026-12-26:

- Both ways of running a match exist: a player who hosts, and a dedicated server.
- The dedicated server for **Linux** comes early, long before the whole game on Linux
  (#10): rented servers are almost all Linux.
- The Linux server is built from Windows by **cross compiling** if that works well. If it
  turns out too complicated, the official way is **Docker on the developer's machine**.
  It works well: Docker is not needed.
- Whoever hosts can **save the match for everybody** (the case in mind is a survival
  game). See *A world that lasts*.

Proposed and not contested:

- The first kind of game that must work well is **co-op for 2 to 8 players with one who
  hosts**. Competitive games need the same base plus the last phases.

## How a match is made

### Who runs what

| Role | What it is | Has a player |
|---|---|---|
| Alone | the server of itself, nobody connected | yes |
| Host | a server that others join | yes |
| Dedicated server | a server without window, sound or UI | no |
| Client | shows the server's world, sends its player's input | yes |

Gameplay code asks one question, "do I simulate this object?" (`has_authority` in Rust).
Alone and on a server the answer is always yes. On a client it is no, except for what the
client predicts.

### Players

Three things, as in another engine (`oxide_gameplay::player`):

| Piece | What it holds | Who sees it |
|---|---|---|
| **Player** (an entity for each person) | name, score, lives, ping, a stable identity | everybody |
| **Input of the player** (on that entity) | the actions of that person, one value for each step | the owner and the server |
| **Pawn** (the character, any Actor) | who controls it | everybody |

- The controllers read the input of the player who controls their pawn, in `FixedUpdate`.
  On the machine of that player the input comes from keys and gamepad; on the server it
  comes from the network.
- A press between two steps is never lost: the engine keeps it for the next step.
- `GameMode` (the rules) exists on the server. `MatchState` and the players' scores are
  sent to everybody.
- `PlayerStart` makes a pawn for each player who joins and removes it when they leave.
- Pause: alone it stops time as today. With other people connected it is a decision of
  the game's rules (nobody, the host, a vote); the default is that it does not stop time.
- Two players on one PC (split screen, two gamepads) are two Players on the same machine:
  the same model, without a network.

### What travels

| What | How |
|---|---|
| An Actor made during play | its path and its changes, once; every machine builds it from its own files |
| An object placed in the level | nothing: every machine has the level; the two copies are matched by the object's id |
| A component marked as shared | when it changes, only to who needs it |
| Where things are | a few times a second, unreliable; the clients draw them a little in the past, between two known positions (**interpolation**) |
| The clock | the server's step, so that waves, weather, wind and anything that is a function of time agree |
| What a player does | the input of each step, with the number of the step |
| A message of the game | from a client to the server, or from the server to one or all (*Tarsia*) |

- The Actors of the engine (`Door`, `Mover`, `JumpPad`, `Pickup`, the characters) are
  shared without any work by the game. A `Mover` is a function of time and of its state,
  so it needs the clock and little else.
- A component of the game is shared when the game says so in code (`app.share::<T>()`). A
  setting in the Actor and in Details, in words about the task ("Shared with other
  players"), is still to be made.
- Models, materials, sounds and what is only for looks are never sent.

### What a client does

- **Other players and objects**: interpolation. Bodies that the server simulates are not
  simulated again on the client: `oxide_physics` gets a "copy only" state for them, so
  they do not fight the positions that arrive.
- **Its own character**: prediction. The client keeps the input of the steps that the
  server has not confirmed. When a state arrives from the server it compares; if they
  differ more than a small tolerance it takes the server's state and runs those steps
  again in the same frame. The correction is smoothed on screen.
- **Looks**: particles, sounds, camera, animation run on each machine.
  `CharacterAnimation` already drives the animation from how a character really moves, so
  it works on a copy too.
- Live water, which is not deterministic, stays as `docs/water.md` says: each client runs
  it for looks, the server corrects the coarse state.

## Tarsia

Who writes a script writes nothing about the network:

- scripts run **on the server**;
- their fields that are not `private`, which are already what other scripts may read, reach
  every machine by themselves. An entity in a field is the same object everywhere;
- an entity with a script is shared: where the script takes it, and what it `spawn`s, is
  seen by everybody;
- what a script asks of the camera, of the controls and of the music (`camera.view`,
  `controls.player`, `music.play`) happens on every machine: a scene that begins, begins
  for everybody;
- `Player` is any character that a player moves. With several of them `find_nearest(Player)`
  gives the nearest one, and `for p in entities with Player` all of them.

*Not done*: `on frame` (looks that run on every machine), and `send` from the machine of a
player to the server. Scripts cannot read the input of a player yet, so there is nothing
for them to send.

## A world that lasts

The server has the whole world, so the server saves, whether it is the PC of the host or a
dedicated one.

- The same save works everywhere: a world started alone can be opened to friends and later
  moved to a dedicated server, without converting it.
- A client does not save: it asks the server.
- If the host leaves, the match ends; the world stays on the host's PC. Moving the host to
  another player during a match is out of scope.

What is saved, how things are found again and what is still missing is in
`docs/gameplay-framework.md`, *Saves*. The names of the objects in a save are the ones the
network uses (`ObjectId`): from the level file for what the level places, from the server
for what is made during play.

`--oxide-world <name>` keeps a world: it is opened when the match begins, saved every five
minutes and when the program closes.

## In the editor and from the CLI

- **Play with players** (the button beside Play, and **Window › Players**): 1 to 8. The
  viewport shows the first, who hosts; the others are windows of their own. Stop closes
  everything.
- The other games start from the level **as it is in the editor**, unsaved changes
  included.
- A slow network can be simulated: delay, jitter, lost packets. Also while playing.
- The Players panel shows who plays, the delay of each, the traffic, and how often their
  character had to be put right.
- Everything is reachable from `oxide editor …`: `play.players`, `play.start players=3`,
  `net.status`, and `player=2` on `play.key`, `play.mouse` and `game.brp`, so an agent can
  try a match without a mouse.
- Tests run a server and its clients in one process, over the network of the machine
  (`oxide_gameplay::online::tests`, `oxide_runtime::net::tests`).

The text of the editor speaks of players and matches, never of ports and processes.

A game started by itself takes the same part: `--oxide-host [port]`, `--oxide-join
<address>`, `--oxide-player-name`, `--oxide-password` (or `OXIDE_PASSWORD`),
`--oxide-max-players`, `--oxide-world <name>`.

## Dedicated server

```powershell
oxide package --project <folder> --server linux
oxide package --project <folder> --server windows
```

The result is a folder and a zip: the program, the assets, a `README.txt` for whoever puts
it on a machine and, for Linux, a `Dockerfile`. It starts without arguments and opens a
match on UDP port 7777; `--port`, `--max-players`, `--password`, `--world` and `--data` say
the rest.

- **It is the same game.** `OXIDE_DEDICATED=1` when it is compiled makes it a server; the
  code of the game has no conditions in it. The renderer is in the program and never
  starts: no window, no graphics card, no sound card. Pictures are not read.
  `terrain` and `water` did not have to be split for this.
- **For Linux it is compiled on Windows** with `cargo-zigbuild` (zig is the linker and the
  C compiler). It needs `zig` and `cargo-zigbuild` installed; the standard library of Rust
  for Linux is added by itself. Docker is not needed.
- The program wants only the C library, from 2.28 on (Debian 10, Ubuntu 18.10). The
  libraries for sound cards and gamepads that the crates link are replaced by empty ones
  (`oxide_build::package::server`).
- Its systems run on one thread: waking the others for hundreds of short systems cost more
  than the systems.
- With nobody in it, it stands still (`GameMode::waits_for_players`): the time of the game stops, physics included, and it goes
  round ten times a second instead of 64. Who asks for the list is answered at once, and the time goes on as soon as somebody is
  connected (`rest_while_empty`).
- `kill`, systemd, Docker and Ctrl+C close it after the world is saved.

**Security.** With a password whoever does not know it stays out, and what travels is
encrypted with keys made for each connection (netcode's ChaCha20-Poly1305; the key of the
password is made with Argon2). Without a password anybody joins, the traffic is readable,
and the identity by which a player finds their things in a world is taken at their word.
A public server without a password should wait for accounts (phase 7).

**Friends at home.** Two PCs behind home routers do not reach each other directly: the port
must be opened in the router of whoever hosts, or a service in the middle is needed
(invites, lobbies, relay). The first one will be Steam.

## The list of servers

`oxide_net::online::browse`. Whoever hosts answers a question **on the port of the match**, so there is one port to open: which game
it is, its name, the level, how many play, whether it wants a password, the version. `Socket` gives these packets to an `Inbox`
before netcode sees them: they begin with `OXMATCH1`, as none of netcode's can.

- `LookForServers { nearby, addresses }` asks around the house (a broadcast from each address of the machine) and to the
  `KnownServers` of the game; the answers fill `ServerList`, which the UI shows with a `List`.
- **A server is the list of the others.** A dedicated one tells the `KnownServers` every 30 seconds that it is there
  (`HostOptions::announce` and `--announce` add others), and they tell whoever asks. The first server put online is the list, and there
  is no service to write, host or pay. The game of a player at home is not announced: nobody could reach it.
- **The version** is worked out, nobody writes it: the names of what is shared, and the fields inside with their types
  (`shape_of` in `online/share.rs`). Two builds of the same code have the same one on Windows and on Linux. A game with another
  one is marked in the list, and refused when it knocks.
- It comes from anybody, so: a question is 1100 bytes and an answer is never longer (a server cannot be used to flood somebody else); a
  server is in the list only after it answered, with a number that was sent to it, at the address it seems to write from; an address of
  a house is told only inside the house.
- From outside: `oxide.net.servers`.

## The template

`templates/coop` is a game that is played in every way described here, with a menu for each and a README that goes from the first Play
to a server online. It is also where the whole of this is tried.

## Libraries

Checked on crates.io on 2026-12-26; versions that declare Bevy `^0.20`.

| Need | Choice | Why |
|---|---|---|
| Replication: which entities and components reach which client, only what changed | `bevy_replicon` 0.45, inside `oxide_net` | active (0.45.11 on 2026-12-06); sends changes only, visibility and priority for each client, matches entities that both sides already have, the same code runs alone |
| Transport | one of `renet2` 1.0, `aeronet` 0.22, `bevy_quinnet` 0.24, chosen in phase 0 | each has a backend for replicon; `renet2` and `aeronet` also have one for Steam and for the browser |
| Prediction and interpolation | ours | the crates that replicon lists for it are unmaintained or at 0.0.1 |
| Players, authority, saves, tools | ours | they are the shape of the engine |

Not chosen:

- `lightyear` 0.31 has prediction and interpolation built in. It is a whole framework with
  its own handling of input and of physics, where we have our own input and Rapier; this
  was not tried, and phase 0 can look at it again if replicon disappoints.
- Lockstep or rollback of the whole world needs the same result on every machine, which
  Rapier with `parallel` and `simd8` does not give.
- A protocol of our own: much work on problems that are solved.

As with Rapier, the game never sees the types of these crates: it uses those of
`oxide_net`, so the library underneath can change.

## What we looked at

[Renzora](https://github.com/renzora/engine) (MIT or Apache-2.0, Bevy), read at its commit
of 2026-12-24, has a small and clear multiplayer, marked as alpha. Taken as a model for how it is *used*:

- Play that starts a host or a server and the extra clients, from a setting of the project;
- few components to say what is shared and whose it is;
- an object of the level recognised on every machine instead of made twice;
- a spawn that sends a path, not the content;
- one question in gameplay code, "do I simulate this?", that is always yes when alone;
- a panel with delay, lost packets and shared objects;
- tests with a real server and real clients in one process.

Where this design goes another way: the client sends input and not its position; not
everybody receives everything; changes are found with Bevy's change detection instead of
comparing serialized values; the transport is an existing library.

## Where the code goes

| Piece | Crate |
|---|---|
| Types shared with the editor (roles, status, settings of Play), no Bevy | `oxide_protocol::net` |
| Replication, clock, interpolation, prediction, transports, roles | `oxide_net` (new, Bevy), behind the `net` feature of `oxide_runtime` |
| Players, input for each player, rules on the server | `oxide_gameplay` |
| "Copy only" bodies, running a character's steps again | `oxide_physics` |
| Rules of the network in the compiler and in the runtime | `oxide_tarsia` |
| The id of objects, Actors in saves, saves in regions | `oxide_runtime`, `oxide_gameplay::save` |
| Play with players, the panel, the commands | `oxide_editor`, `oxide_protocol::editor_control`, `oxide_cli` |
| Server builds | `oxide_build` |

A game without multiplayer turns the feature off and pays nothing; its code is the same.

## Order of work

| Phase | What | State |
|---|---|---|
| 0. Trial | Two games joined with replicon and one transport | done: replicon and renet2 stay |
| 1. Players | Player entity, input for each player and each step, controllers in the fixed step, score for each player, pause | done; two gamepads were tried by tests only |
| 2. Basic network | host and client, ids, actors and shared components, clock, interpolation, Play with players, simulated network, panel, CLI | done |
| 3. Prediction | the player's own character, correction and smoothing | done |
| 4. Tarsia | scripts on the server, their fields everywhere | done, without `on frame` and `send` from a player |
| 5. A world that lasts | *A world that lasts* | done, without the ground changed by play (#100) |
| 6. Dedicated server | Windows and Linux, password and encryption, `oxide package --server` | done; not tried on a rented machine nor between two homes |
| 7. Services | Steam (invites, lobbies, relay), accounts | the list of servers, split screen and the Co-op template are done; Steam and accounts are not |
| 8. Scale | only what is near is sent, priorities, rewinding the world for shots (lag compensation), a transport for the browser (#64) | the first is done, in a Large World ([large-worlds.md](large-worlds.md)); the others are not |

## Not done yet

- **In a level like the others everything is sent to everybody.** Good for 2 to 8 players and
  hundreds of things that move. In a Large World each machine is told only of what is near who
  plays there; what is near is all sent at the same rate, without priorities (phase 8).
- **Prediction** is for characters. A vehicle, or a component of the game that moves
  something, answers with the delay of the network. Two characters that push each other are
  put right often: each machine sees the other one a little in the past.
- **Details does not say what is shared.** It is said in code (`app.share::<T>()`).
- **Live water** goes its own way on each machine; waves, wind, hour and weather agree.
- **IPv4 only.**
- **Two at one machine in somebody else's match**: a client has one player. Two together play alone or host.

## Out of scope

Worlds with thousands of players and servers that hand players to each other; moving the
host during a match; prediction of every physics body; rollback of the whole world;
consoles.

## What was measured

On one PC (Ryzen 9 5950X), 2026-12-26.

| | |
|---|---|
| Two games on Windows on the server for Linux (Ubuntu 22.04 in WSL), walking and jumping | no correction; every machine has the characters in the same place within 0.02 cm |
| Three games on Windows, 150 ms of delay, 10 of jitter, 1% lost, characters that bump into each other | same place within 0.06 cm once they stop; the characters that touch are put right several times a second |
| A character alone at 150 ms (test) | 11 corrections in 7 s, 9.4 cm at most in a frame |
| 8 players and 200 bodies that never rest (`bench_net`) | 0.9 ms a frame on the server, 94 kB/s to each |
| Two players in the Third Person template | 1 kB/s from each, 5 kB/s to each |
| A world with 10 000 changed objects, saved by itself while the game goes on | 60 frames of a millisecond, then one of 11 ms; all at once it is 33 ms. The file is 160 kB |
| The Linux server of the Third Person template, nobody in it, on a PC busy compiling | 6 ms a step (half a core), 390 MB of memory |
| Its package | 160 MB, 60 MB in the zip |
| A server of the Co-op template on Windows, on the same busy PC: with nobody in it, and with a player | 8% and 51% of a core |
| The Co-op template in a window of 1600×900, NVIDIA GeForce RTX 4080: one player, then two on the divided screen, while the PC compiled | 3.5 and 5.1 ms of graphics card a frame |
| The Co-op template on a Linux with systemd (Debian in Docker), with the commands of the package's README | it starts, is restarted with its world in under a second, and whoever comes back is where they were; 330 MB of memory |
| Two servers of the Co-op template (Ubuntu in WSL), the second told only of the first; a game on Windows that knows only the first | both in the list, joined with a click in less than a second |

**Not verified**: machines in two different homes, a rented server, more than three real
games together, a match that lasts hours.
