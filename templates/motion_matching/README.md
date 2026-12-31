# {{title}}

Made from the **Motion Matching** template of OxideEngine: a character that starts, stops, turns
and sneaks as a person does, among people who walk each in their own way.

| Input | Action |
|---|---|
| W A S D | walk, relative to the camera |
| Shift | run |
| C | crouch, and up again |
| Space | jump |
| Mouse | orbit the camera |
| Mouse wheel | zoom |
| Esc | pause menu |
| Shift+F1 (editor) | free the mouse; click to capture it again |

There is no walk, no run and no transition between them to draw. The character has some minutes of
movement: several times a second it looks there for the pose that best goes on from the one it is
in, towards where you want to go, and plays from that moment.

## Look inside

- **See it think.** Press Play and turn on **Show › Motion Paths**: white is where a character
  wants to go, orange is where the movement that plays takes it.
- **Its movement.** [`Content/characters/player.oxanim`](Content/characters/player.oxanim) opens
  in the animation editor. Among the motion sets, **Movement** has the clips. Go inside the state
  *Movement* and choose the node *Find the Pose*: its **Try It** sends the character around
  without a game.
- **Tags.** The clips of who sneaks have the tag `crouch`. The node asks for them while the
  parameter `crouch` is on, and [`src/crouch.rs`](src/crouch.rs) turns it on and off.
- **The walkers** share one motion set, [`Content/characters/walkers.oxanim`](Content/characters/walkers.oxanim),
  with the ways to walk of six people, each with its tag. `Style` of the component
  [`Walker`](src/walker.rs) chooses one: change it in Details.
- **The ground** has a line every two metres, a circle and posts to go around, a ramp and steps:
  look at the feet.

## Your own movement

Bring your clips to `Content`, add them to the graph with **Retarget** on if they are of another
skeleton, and to the motion set: starts, stops and turns at each speed matter more than long
walks. Record or make them at the speeds the character goes at. The guide has the rest:
<https://oxideengine.org/gameplay/motion-matching/>.

Where the movement in this template comes from, and what to write in your credits if you keep it:
[`Content/movement/CREDITS.md`](Content/movement/CREDITS.md).

Run it with hot-restart, outside the editor: `oxide-dev run .`
