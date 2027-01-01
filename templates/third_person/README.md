# {{title}}

Made from the **Third Person** template of OxideEngine: an animated character
with a camera that orbits it, in a small showcase of what the engine does.

| Input | Action |
|---|---|
| W A S D | walk, relative to the camera |
| Shift | run |
| Space | jump |
| Mouse | orbit the camera |
| Mouse wheel | zoom |
| Tab | next view: behind the player, from above, point and click |
| Q / E, middle mouse | turn the camera (from above) |
| Left click | walk there (point and click) |
| Esc | pause menu |
| Shift+F1 (editor) | free the mouse; click to capture it again |

What is in the level ([`Content/levels/main.scn.ron`](Content/levels/main.scn.ron)):

- **Player**: an Actor ([`Content/characters/player.oxactor`](Content/characters/player.oxactor), double-click to open
  it): the Mannequin (ours, with the animations of Quaternius' Universal Animation Library; both CC0)
  with a `ThirdPersonController`; the **Camera** has a `Cameraman`: a spring
  arm that never goes through walls, a view from above like a strategy game
  and point and click, with smooth transitions between them (Tab switches;
  the Mode buttons in Details too). Both come with the engine
  (`oxide_runtime::gameplay`).
  Its `CharacterAnimation` makes the animation ([`Content/characters/mannequin/mannequin.oxanim`](Content/characters/mannequin/mannequin.oxanim),
  open it in the animation editor) follow the character's speed and jumps.
- **Cube**: a shader of the Content ([`Content/shaders/pulse.wesl`](Content/shaders/pulse.wesl); edit it with
  the editor open and the cube changes at once), spun by the game component
  in [`src/rotator.rs`](src/rotator.rs), with a quiet spatial hum ([`Content/audio/hum.wav`](Content/audio/hum.wav)).
- **Material samples**: node-graph materials (`Content/materials/*.oxmat`,
  double-click to open them in the material editor): stone with triplanar
  maps on the ground, animated lava and its blue instance, a crystal using a
  material function, water and a leaf moved by the wind.
- **Campfire**: an Actor ([`Content/props/campfire.oxactor`](Content/props/campfire.oxactor)) with three particle
  effects (`Content/effects/*.oxfx`): drag it from the Content Browser to light another one.
- **Stroller**: an Actor too, a second Mannequin that strolls around the campfire
  ([`src/stroller.rs`](src/stroller.rs)).
- A ramp, a platform and steps to climb, and Actors that come with the engine (Add menu): a **Door** that opens by itself,
  a **Moving Platform**, a **Jump Pad** and coins (**Pickup**) that end up in the player's `Inventory`.

The game starts from the standard main menu, and Esc opens the pause menu
(`Content/ui/screens/*.oxui`, editable with the UI Editor; strings in
`Content/ui/locale/*.oxloc`).

Run it with hot-restart, outside the editor: `oxide-dev run .`
