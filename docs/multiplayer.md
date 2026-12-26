# Multiplayer

**Status: design.** Nothing is built yet. Decisions taken with the user on 2026-12-26 are
in *Decisions*; the rest is the proposed way to get there, and what has not been checked
by running code is listed in *Not verified yet*. The work is followed in #133.

A game made with OxideEngine can be played by several people:

- one player **hosts** the match on their own PC and plays in it, for a group of friends;
- or the game is built as a **dedicated server**, a program without a window that runs on
  a machine of the developer, on Windows or on Linux.

It is the same game, the same code and the same saved world in both cases, and when it is
played alone.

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
- Whoever hosts can **save the match for everybody** (the case in mind is a survival
  game). See *A world that lasts*.

Proposed and not contested:

- The first kind of game that must work well is **co-op for 2 to 8 players with one who
  hosts**. Competitive games need the same base plus the last phases.

## Where we are

Read in the code of `dev` on 2026-12-26.

**What helps**

- Physics and Tarsia advance on Bevy's fixed step (64 steps a second by default; Rapier
  follows it, `oxide_physics::follow_fixed_timestep`). Every input and every state can
  carry the number of its step.
- `CharacterInput` (what a character wants to do) is apart from `CharacterState` (what
  happened), and the controller is kinematic: it asks the world questions, it does not
  need the whole physics to step. A client can run again the last steps of its own
  character.
- An instance of an Actor is "a file and what differs" (`docs/actors.md`): making one on
  another machine takes a path and a short list of changes, not models.
- Several systems are already **functions of the level's time**: surface waves and baked
  flow (`docs/water.md`, *Multiplayer*), wind, gusts and the weather
  (`oxide_weather_core`). With a shared clock they are the same for everybody and send
  nothing.
- Tarsia runs on the fixed step, delivers `send`, `ask`, `spawn` and `despawn` in an order
  that does not depend on threads, and keeps the last 600 steps of the state of the
  scripts for Time-Travel (`docs/tarsia.md`).
- Graphics, audio and game UI are features of `oxide_runtime` that can be turned off.

**What is in the way**

- The game assumes one local player. `ActionState`, `PlayerControls` and `MatchState` are
  global resources; the controllers (`oxide_gameplay::character`) give the same input to
  *every* character that has the component, and run in `Update`, once a frame, not once a
  step.
- Nothing says which player owns which character.
- `Paused` stops the time of the whole game.
- Rapier is built with `parallel` and `simd8`: two machines do not get the same result
  from the same step. The design does not need them to.
- An object of a level has an id only in the level file; a running game does not keep it.
- Saves are made for a few named things, not for a world (*A world that lasts*).
- `terrain` and `water` need the `render` feature to compile. A server needs their
  collisions and buoyancy and not their drawing.
- `windows` is a dependency without conditions in several crates of the runtime (#10,
  #64), and `oxide_build` packages for Windows only.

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

Today "the player" is the character with `PlayerPawn`. These become three things, as in
another engine:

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
- A component of the game is shared when the game says so. The setting is in the Actor
  and in Details, in words about the task ("Shared with other players"), and in code.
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

**Proposal, to be designed in its phase.** Tarsia already knows what a script reads and
writes, so the compiler can carry the rules of the network and the author writes none in
the common case:

- a script runs **on the server**;
- its fields that are not `private`, which are already what other scripts may read, reach
  the clients by themselves;
- `on frame`, which is already limited to what is visual or local, runs on every machine;
- `send` and `ask` to an entity work as today; when the sender is a client they travel to
  the server, which knows which player sent them and can refuse;
- what a script on a client may not do (write the state of the server) is an error of the
  compiler, as reading non-deterministic water is a warning today.

Later, a script of the player's own pawn can be predicted with the 600 steps that the
runtime already keeps.

Components written in Tarsia have no Rust type. They travel inside a Rust component that
carries their shared fields (*Not verified yet*).

## A world that lasts

The server has the whole world, so the server saves, whether it is the PC of the host or a
dedicated one.

- The same save works everywhere: a world started alone can be opened to friends and later
  moved to a dedicated server, without converting it.
- A client does not save: it asks the server.
- If the host leaves, the match ends; the world stays on the host's PC. Moving the host to
  another player during a match is out of scope.

What today's saves (`oxide_gameplay::save`) lack for a game like a survival:

| Missing | What is needed |
|---|---|
| An object made during play comes back as an empty entity: `Actor` is a component of the engine and is not saved | the save keeps the Actor and its changes, and builds the instance again |
| Every saved object wants a name or an id written by hand | an id given by the engine, **the same one the network uses**: from the level file for placed objects, from the server for those made during play |
| One player | the data of each player (pawn, inventory, place) under a stable identity, kept while that player is away |
| One JSON file | a binary format in regions, and an automatic save that does not stop the game |
| The ground changed by play (#100) | it enters the save and reaches who joins |

## In the editor and from the CLI

another engine is the reference: Play with a number of players.

- **Play** takes how many players and whether a separate server runs. The viewport shows
  the first player; the others are windows of their own. Stop closes everything.
- The other games start from the level **as it is in the editor**, unsaved changes
  included, not from the file on disk.
- A slow network can be simulated: delay, jitter, lost packets.
- A panel shows who is connected, the delay of each, the traffic, and which objects are
  shared and whose they are.
- Everything is reachable from the control API and from `oxide editor …`, the choice of
  which player a `game.brp` call talks to included, so that an agent can test a match
  without a mouse.
- Tests run a server and its clients in one process, step by step, without sockets.

The text of the editor speaks of players and matches, never of ports and processes.

## Outside one PC

- **Transport.** The bytes go through an existing library, not one of ours, behind an
  interface of `oxide_net`: plain UDP for a local network and for development, another one
  where a service asks for it.
- **Friends at home.** Two PCs behind home routers do not reach each other directly. A
  service in the middle is needed (invites, lobbies, relay); the first one is Steam.
- **Dedicated server.** The game built without `render`, `audio` and `ui`. A public server
  needs an encrypted connection and a check of who connects.
- **Linux server.** `x86_64-unknown-linux-gnu`, without a window.
  1. The runtime compiles for Linux: `windows` only under `cfg(windows)` (phase 0 of #10,
     shared with #64). This part depends on nothing else here and can start at any time.
  2. `terrain` and `water` are split into what simulates and what draws.
  3. The build: first try cross compiling from Windows (`cargo-zigbuild`). If it is not
     reliable, the official way is a Docker image that builds on the developer's machine.
  4. `oxide-package` gets a server target, for Windows and for Linux.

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

| Phase | What | Done when |
|---|---|---|
| 0. Trial | Two games joined with replicon and one transport, in a worktree, nothing merged | measured with 8 players and 200 bodies; yes or no to replicon; the transport is chosen |
| 1. Players | Player entity, input for each player and each step, controllers in the fixed step, score for each player, pause; games and templates updated | two local players with two gamepads; everything that exists plays as before |
| 2. Basic network | `oxide_net`, host and client, id of objects, Actors and shared components, clock, interpolation, "copy only" bodies, Play with players, simulated network, panel, CLI | the Third Person template in 4 windows on one PC |
| 3. Prediction | the player's own character, correction and smoothing | with 150 ms of simulated delay the character answers at once and a test bounds the error |
| 4. Tarsia | the rules of *Tarsia* | `gameplay_demo` played by two people with no network code in its scripts |
| 5. A world that lasts | *A world that lasts* | a world built by two players is saved by the host and comes back, pawns included |
| 6. Dedicated server | server build for Windows, then for Linux; encrypted connection; `oxide-package` | a server on a rented Linux machine, players from two homes |
| 7. Services | Steam (invites, lobbies, relay); a Multiplayer template | two PCs behind home routers join from an invite |
| 8. Scale | only what is near is sent, priorities, rewinding the world for shots (lag compensation), a transport for the browser (#64) | the Landscape template with many players |

Phases 0 and 1 can run together: phase 1 does not depend on the library, and is useful by
itself. Step 1 of *Linux server* can run beside any phase. Until phase 3 the player's own
character answers with the delay of the network, which on one PC cannot be seen.

## Risks

- **Bevy upgrades.** Going to a new Bevy waits for replicon and for the transport, as it
  already waits for `bevy_rapier3d`.
- **Play in the editor.** The game that plays is the one that edits. The extra games must
  get the level from it, and hot-restart must restart them all.
- **Physics on a client.** A body simulated twice jitters; the "copy only" state has to
  cover every kind of body, joints and characters standing on moving floors included.
- **Prediction against a moving world.** A character on a `Mover`, or pushing a body, is
  predicted against things that the client only knows a little in the past.
- **Size of the work on saves.** Phase 5 changes the save format; with no backward
  compatibility during development, the saves of the demos are remade, not migrated.

## Out of scope

Worlds with thousands of players and servers that hand players to each other; moving the
host during a match; prediction of every physics body; rollback of the whole world;
consoles.

## Not verified yet

Phase 0 answers these by running code:

- that replicon, Rapier and our runtime work together in two processes, and what it costs
  in time and in traffic;
- how replicon matches objects of the level on both sides (its `Signature`), read in its
  documentation only;
- how shared fields of Tarsia components travel: replicon registers Rust types, and its
  documentation shows no rule for a component known only by its id;
- which transport: reliability, encryption, Steam and browser backends were read as
  version numbers on crates.io, not tried;
- that the character controller, run again for several steps in a frame, gives the result
  the server gets within a small tolerance;
- cross compiling the headless runtime from Windows to Linux.
