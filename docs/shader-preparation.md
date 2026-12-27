# Shader preparation

What the graphics card runs is a *pipeline*: a shader together with how it is used (the vertices, the
blending, the options of the camera). A pipeline is known only when something is drawn that way for the
first time, and making one takes from a few milliseconds to seconds. Without preparation that is a
stutter in the middle of the game, or an object that shows up late.

The engine writes down what a game asks for and makes it all again at the next start, before the level is
seen. For who plays, both are "shaders".

## The project setting

**Project Settings > Project > Compile Shaders First** (`[game] compile_shaders_first`). It is on in new
projects; one made before turns it on there.

- **On**: a game that runs on its own opens on a screen of the engine with the name of the game, a bar
  and the count. First everything known is compiled, then the start level loads behind the screen with the
  time stopped, and it is seen when it has all it needs.
- **Off**: the start level opens at once. The shaders are prepared all the same, meanwhile; the screen, if
  the game wants one, is its own.

Inside the editor there is no screen: the shaders are prepared while the project opens.

```powershell
oxide editor project.set key=game.compile_shaders_first value=true
```

The screen is a UI document, `oxide/screens/compiling_shaders.oxui`. A file with the same path in the
Content of a project takes its place: it is enough to change how it looks.

## A screen of your own

| Where | What |
|---|---|
| UI document | `ShaderCompilation.fraction` (0..1), `.percent`, `.done`, `.total`, `.ready` in a binding |
| Tarsia | `shaders.ready()`, `shaders.progress()`, `shaders.done()`, `shaders.total()` |
| Rust | the resource `ShaderCompilation`, the condition `shaders_ready`, the message `ShadersReady` (`oxide_render::shader_preparation`) |
| CLI | `oxide editor game.brp method=world.get_resources params={"resource":"oxide_render::shader_preparation::ShaderCompilation"}` |

`ready` becomes true when nothing is being compiled and no mesh is loading, and stays true.
`ShaderCompilation::start_again` begins again, for a screen in front of another level.

The simplest is a small level, the start level of the project, with a UI Root that shows your document and
this system, which opens the real one:

```tarsia
system OpenWhenReady {
    initial state Loading {
        when shaders.ready() {
            become Opening
        }
    }
    state Opening {
        level.open("levels/main.scn.ron")
        wait forever
    }
}
```

In Rust, over a level that is already loading:

```rust
use oxide_render::shader_preparation::{ShaderCompilation, shaders_ready};

app.add_systems(Update, open_the_doors.run_if(shaders_ready));

fn progress(compilation: Res<ShaderCompilation>, mut bars: Query<&mut Node, With<MyBar>>) {
    for mut bar in &mut bars {
        bar.width = percent(compilation.fraction * 100.0);
    }
}
```

## The file

`shaders.oxshaders` holds the pipelines, with their shaders by name, the shaders that the engine writes
from material graphs, effects and terrains, and the text of each shader with everything it imports already in
it.

- In development it is in `.oxide/shaders` of the project, and it grows while the game is played, in the
  editor too. Playing through the levels once before packaging is what makes it complete.
- Packaging puts it in the archive of the game.
- What a player's machine asks for besides that, because of another graphics card or other settings, is added
  in `%LOCALAPPDATA%\<game>\shaders`.
- What nobody asks for in 40 runs is forgotten; after 6, if it comes from a graph, since each change to a
  material is another shader.

It can be deleted at any time. Without it the first start compiles what the level in view needs, and writes
it.

The binary code that the driver makes is kept by the driver itself: on a machine where the game never ran,
or after an update of the driver, the first start takes longer. Fpstest has 330 pipelines: about 7 seconds
the first time and 2 the next ones, on an RTX 4080 and a Ryzen 9 5950X.

A level opened during play, with shaders that the list does not have yet, does not stop the game: they are
compiled on half the threads of the machine, and things appear as they are ready. For a loading screen between
two levels there is `start_again`.

## How it works

`oxide_render/src/shader_preparation.rs` reads and writes the file and follows the progress;
`oxide_runtime/src/shader_screen.rs` has the screen. The rest is in the engine's copy of `bevy_render`
(`third_party/bevy_render/OXIDE.md`): the pipelines by name, the composition of the shaders on several
threads, and the composed text looked up by a hash of all its sources and definitions, so a shader that
changed is never the old one.
