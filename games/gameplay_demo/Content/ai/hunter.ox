/// The hunter: purple enemy that patrols on the navmesh, chases the player
/// on sight and checks the last position seen before returning to the patrol.
component Hunter requires NavAgent {
    /// Maximum distance at which it sees the player (if nothing is in between).
    @range(0.0..50.0) @unit("m")
    sight: float = 7.0
    @range(0.5..20.0) @unit("m/s")
    chase_speed: float = 3.3
    @range(0.5..20.0) @unit("m/s")
    patrol_speed: float = 2.2
    waypoints: [vec3] = []

    player_visible: bool = false
    alert: bool = false
    private last_seen: vec3? = none

    fn can_see(target: entity) -> bool {
        let eye = Transform.position + vec3(0.0, 0.0, 0.3)
        let goal = target.Transform.position + vec3(0.0, 0.0, 0.3)
        let ok = distance(eye, goal) <= sight
            && !Physics.raycast_any(eye, goal, ignore: [self, target])
        player_visible = ok
        ok
    }

    fn visible_player() -> entity? {
        if let p = find_nearest(Player) {
            if can_see(p) {
                return p
            }
        }
        player_visible = false
        none
    }

    initial state Patrol {
        alert = false
        when let player = visible_player() {
            become Chase(player)
        }

        loop {
            for point in waypoints {
                NavAgent.move_to(point, speed: patrol_speed)
                wait 0.8s
            } else {
                wait tick
            }
        }
    }

    state Chase(target: entity) {
        alert = true
        sustained can_see(target) {
            loop {
                last_seen = target.Transform.position
                NavAgent.follow(target, speed: chase_speed)
                wait tick
            }
        }

        if let pos = last_seen {
            become Investigate(pos)
        } else {
            alert = false
            become Patrol
        }
    }

    state Investigate(pos: vec3) {
        when let player = visible_player() {
            become Chase(player)
        }
        defer {
            last_seen = none
            alert = false
        }

        NavAgent.move_to(pos, speed: chase_speed)
        wait 1.5s
        become Patrol
    }
}
