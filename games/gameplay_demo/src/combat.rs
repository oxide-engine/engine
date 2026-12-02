//! Salute delle guardie e santuario: le regole che la UI mostra.
//!
//! - **Guardie.** Hanno [`Health`]: saltandoci sopra perdono un punto e
//!   restano stordite ([`Stunned`]) per un attimo, ferme e innocue; a zero
//!   restano a terra più a lungo e poi si rialzano con la salute piena. La
//!   barra della vita sopra di loro è `Content/ui/enemy_bar.oxui` (UI nel
//!   mondo, binding `self:Health`).
//! - **Santuario.** Vicino al santuario l'HUD mostra il prompt "[E] ..."
//!   (`Hud::prompt`); l'azione `interact` ridà una vita, una volta a partita.
//!
//! [`Hud`] raccoglie i valori che l'HUD legge e che il framework non ha già
//! (tempo rimasto, prompt, avvisi).

use bevy::prelude::*;
use oxide_runtime::gameplay::prelude::*;

use crate::game::{Enemy, Player, PlayerIntent, planar};

/// Salute di una guardia.
#[derive(Component, Reflect, Debug, Clone, PartialEq)]
#[reflect(Component, Default)]
pub struct Health {
    pub current: f32,
    pub max: f32,
}

impl Default for Health {
    fn default() -> Self {
        Self { current: 3.0, max: 3.0 }
    }
}

/// Una guardia colpita: per `secs` secondi non si muove e non cattura.
#[derive(Component, Reflect, Debug, Clone, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Stunned {
    pub secs: f32,
}

/// Il santuario: ridà una vita, una volta a partita.
#[derive(Component, Reflect, Debug, Clone, PartialEq)]
#[reflect(Component, Default)]
pub struct Shrine {
    /// Distanza da cui si può usare.
    pub radius: f32,
    pub used: bool,
}

impl Default for Shrine {
    fn default() -> Self {
        Self { radius: 1.8, used: false }
    }
}

/// Quello che l'HUD mostra oltre allo stato del framework.
#[derive(Resource, Reflect, Debug, Clone, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct Hud {
    /// Secondi rimasti della partita.
    pub time_left: f32,
    /// Chiave del prompt d'interazione (`@prompt.shrine`); vuoto: nessuno.
    pub prompt: String,
    /// Avviso temporaneo (salvataggi, santuario) e secondi che gli restano.
    pub toast: String,
    pub toast_secs: f32,
}

impl Hud {
    pub fn toast(&mut self, text: impl Into<String>) {
        self.toast = text.into();
        self.toast_secs = 2.5;
    }
}

/// Secondi di stordimento dopo un colpo; a salute zero, prima di rialzarsi.
pub const STUN_SECS: f32 = 1.5;
pub const KNOCKOUT_SECS: f32 = 6.0;

pub fn plugin(app: &mut App) {
    app.init_resource::<Hud>()
        .add_systems(
            Update,
            (stomp_guards, recover_guards, use_shrine).chain().in_set(GameplaySystems).before(crate::game::check_defeat),
        )
        .add_systems(Update, update_hud.in_set(crate::game::GameSet::Present))
        .add_observer(reset_on_match);
}

/// Saltare sopra una guardia: un punto di salute in meno e un attimo di
/// stordimento; il giocatore resta invulnerabile quanto basta per andarsene.
fn stomp_guards(
    mut players: Query<(&mut Player, &Transform)>,
    mut guards: Query<(&Enemy, &Transform, &mut Health, Option<&mut Stunned>, Entity)>,
    mut commands: Commands,
) {
    let Ok((mut player, player_transform)) = players.single_mut() else { return };
    let here = player_transform.translation;
    for (enemy, transform, mut health, stunned, entity) in &mut guards {
        if stunned.as_ref().is_some_and(|s| s.secs > 0.0) {
            continue;
        }
        let close = planar(here).distance(planar(transform.translation)) < player.radius + enemy.radius;
        let above = here.y > transform.translation.y + enemy.radius * 0.9;
        if !(close && above) {
            continue;
        }
        health.current = (health.current - 1.0).max(0.0);
        let secs = if health.current <= 0.0 { KNOCKOUT_SECS } else { STUN_SECS };
        match stunned {
            Some(mut stunned) => stunned.secs = secs,
            None => {
                commands.entity(entity).insert(Stunned { secs });
            }
        }
        player.invulnerable_secs = player.invulnerable_secs.max(0.6);
        info!("guardia colpita: salute {}/{}", health.current, health.max);
    }
}

/// Lo stordimento passa; chi era a zero si rialza con la salute piena.
fn recover_guards(time: Res<Time>, mut guards: Query<(&mut Stunned, &mut Health)>) {
    for (mut stunned, mut health) in &mut guards {
        if stunned.secs <= 0.0 {
            continue;
        }
        stunned.secs = (stunned.secs - time.delta_secs()).max(0.0);
        if stunned.secs == 0.0 && health.current <= 0.0 {
            health.current = health.max;
        }
    }
}

/// Prompt vicino al santuario; `interact` ridà una vita.
fn use_shrine(
    intent: Res<PlayerIntent>,
    mode: Res<GameMode>,
    mut matches: ResMut<MatchState>,
    mut hud: ResMut<Hud>,
    players: Query<&Transform, With<Player>>,
    mut shrines: Query<(&mut Shrine, &Transform)>,
) {
    let player = players.single().ok().map(|t| planar(t.translation));
    let mut prompt = String::new();
    for (mut shrine, transform) in &mut shrines {
        let near = player.is_some_and(|p| p.distance(planar(transform.translation)) <= shrine.radius);
        if !near || shrine.used {
            continue;
        }
        if matches.lives_left >= mode.lives {
            prompt = "@prompt.shrine_full".into();
            continue;
        }
        prompt = "@prompt.shrine".into();
        if intent.interact {
            shrine.used = true;
            matches.lives_left += 1;
            hud.toast("@toast.shrine");
            prompt.clear();
        }
    }
    if hud.prompt != prompt {
        hud.prompt = prompt;
    }
}

fn update_hud(time: Res<Time<Real>>, mode: Res<GameMode>, matches: Res<MatchState>, state: Res<State<GameState>>, mut hud: ResMut<Hud>) {
    let left = matches.time_left(&mode).unwrap_or(0.0);
    if (hud.time_left - left).abs() >= 0.05 {
        hud.time_left = left;
    }
    if hud.toast_secs > 0.0 {
        hud.toast_secs = (hud.toast_secs - time.delta_secs()).max(0.0);
        if hud.toast_secs == 0.0 {
            hud.toast.clear();
        }
    }
    // Fuori dalla partita il prompt non ha senso.
    if *state.get() != GameState::Playing && !hud.prompt.is_empty() {
        hud.prompt.clear();
    }
}

fn reset_on_match(
    _started: On<MatchStarted>,
    mut guards: Query<(&mut Health, Option<&mut Stunned>)>,
    mut shrines: Query<&mut Shrine>,
) {
    for (mut health, stunned) in &mut guards {
        health.current = health.max;
        if let Some(mut stunned) = stunned {
            stunned.secs = 0.0;
        }
    }
    for mut shrine in &mut shrines {
        shrine.used = false;
    }
}

/// Una guardia stordita non cattura e non si muove.
pub fn is_stunned(stunned: Option<&Stunned>) -> bool {
    stunned.is_some_and(|s| s.secs > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::tests::{app, run};

    fn guard_health(app: &mut App, guard: Entity) -> (f32, f32) {
        let health = app.world().get::<Health>(guard).unwrap().clone();
        let stun = app.world().get::<Stunned>(guard).map_or(0.0, |s| s.secs);
        (health.current, stun)
    }

    #[test]
    fn jumping_on_a_guard_stuns_it_and_knocks_it_out_at_zero() {
        let mut app = app();
        // Lontano dal punto in cui nasce il giocatore.
        let home = Vec3::new(4.0, 0.55, 0.0);
        let guard = app
            .world_mut()
            .spawn((Enemy { home, patrol_speed: 0.0, sight: 0.0, ..default() }, StateMachine::new("guard"), Transform::from_translation(home)))
            .id();
        app.update();
        assert_eq!(guard_health(&mut app, guard), (3.0, 0.0), "le guardie nascono con la salute piena");
        // Il giocatore sopra la guardia (come a metà di un salto).
        let player = app.world_mut().query_filtered::<Entity, With<Player>>().single(app.world()).unwrap();
        app.world_mut().get_mut::<Transform>(player).unwrap().translation = Vec3::new(4.0, 1.4, 0.0);
        app.update();
        let (health, stun) = guard_health(&mut app, guard);
        assert_eq!(health, 2.0);
        assert!(stun > 0.0);
        // Stordita non cattura: la partita va avanti senza perdere vite.
        run(&mut app, 10, Vec2::ZERO);
        let matches = app.world().resource::<MatchState>();
        assert_eq!((matches.lives_left, matches.respawn_in), (3, None));
        // Lo stordimento passa.
        run(&mut app, 80, Vec2::ZERO);
        assert_eq!(guard_health(&mut app, guard).1, 0.0);
    }

    #[test]
    fn the_shrine_shows_a_prompt_and_gives_back_a_life_once() {
        let mut app = app();
        app.world_mut().spawn((Shrine::default(), Transform::from_xyz(1.0, 0.3, 0.0)));
        app.world_mut().resource_mut::<MatchState>().lives_left = 2;
        run(&mut app, 2, Vec2::ZERO);
        assert_eq!(app.world().resource::<Hud>().prompt, "@prompt.shrine");
        app.world_mut().resource_mut::<PlayerIntent>().interact = true;
        app.update();
        app.world_mut().resource_mut::<PlayerIntent>().interact = false;
        run(&mut app, 2, Vec2::ZERO);
        assert_eq!(app.world().resource::<MatchState>().lives_left, 3);
        let hud = app.world().resource::<Hud>();
        assert_eq!((hud.prompt.as_str(), hud.toast.as_str()), ("", "@toast.shrine"));
        // Una volta sola: niente prompt anche con una vita in meno.
        app.world_mut().resource_mut::<MatchState>().lives_left = 2;
        run(&mut app, 2, Vec2::ZERO);
        assert_eq!(app.world().resource::<Hud>().prompt, "");
        assert!(app.world_mut().query::<&Shrine>().single(app.world()).unwrap().used);
        // Una nuova partita lo rimette a posto.
        app.world_mut().write_message(GameFlow::StartMatch);
        run(&mut app, 3, Vec2::ZERO);
        assert!(!app.world_mut().query::<&Shrine>().single(app.world()).unwrap().used);
    }
}
