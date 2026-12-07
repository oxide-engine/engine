/// Macchina a stati delle guardie rosse in Tarsia (`.ox`): pattugliano avanti
/// e indietro, inseguono a vista e, persa la traccia dopo almeno 1s in `Chase`,
/// tornano alla ronda.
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
