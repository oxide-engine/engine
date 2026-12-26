/// The mind of a shade. It comes for the nearest player and stays with them; the light of a
/// fire sends it away.
///
/// It runs where the match is decided, on the server, and everybody sees the same shade:
/// there is nothing about the network in here.
component ShadeMind requires NavAgent {
    @range(0.5..12.0) @unit("m/s")
    hunting_speed: float = 3.7
    @range(0.5..12.0) @unit("m/s")
    fleeing_speed: float = 6.5

    /// What it feels: the game writes these two at every step (`src/shades.rs`).
    private in_the_light: bool = false
    private dark: vec3 = vec3(0.0, 0.0, 0.0)

    initial state Hunting {
        when in_the_light {
            become Fleeing
        }
        loop {
            if let player = find_nearest(Player) {
                NavAgent.follow(player, speed: hunting_speed)
            }
            wait tick
        }
    }

    state Fleeing {
        NavAgent.move_to(dark, speed: fleeing_speed)
        // It needs a moment to forget the fire.
        wait 1.2s
        become Hunting
    }
}
