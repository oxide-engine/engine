//! Large World: a city, its suburbs and woods on 8 × 8 km, with as many placed objects as one
//! asks for. It is what `docs/large-worlds.md` measures with. See `README.md`.

mod bench;

use bevy::prelude::*;
use oxide_runtime::OxidePlugins;
use oxide_runtime::gameplay::prelude::*;

fn main() -> AppExit {
    App::new()
        .add_plugins(OxidePlugins::new("Large World"))
        .insert_resource(GameMode { start_in_menu: false, ..default() })
        .add_plugins(bench::BenchPlugin)
        .run()
}
