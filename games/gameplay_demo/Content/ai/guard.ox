/// State machine of the red guards in Tarsia (`.ox`): they patrol back
/// and forth, chase on sight and, having lost the trail after at least 1s in `Chase`,
/// return to the patrol.
component Guard {
    @range(0.0..50.0) @unit("m")
    sight: float = 3.5
    @range(0.5..20.0) @unit("m/s")
    chase_speed: float = 3.6
    @range(0.5..20.0) @unit("m/s")
    patrol_speed: float = 2.5

    sees_player: bool = false
    on_patrol: bool = true
    current_state: string = "Patrol"

    initial state Patrol {
        current_state = "Patrol"
        when sees_player {
            become Chase
        }
        wait forever
    }

    state Chase {
        current_state = "Chase"
        wait 1.0s
        when !sees_player {
            become Return
        }
        wait forever
    }

    state Return {
        current_state = "Return"
        when sees_player {
            become Chase
        }
        when on_patrol {
            become Patrol
        }
        wait forever
    }
}
