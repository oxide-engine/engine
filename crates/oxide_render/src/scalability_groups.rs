//! Gruppi di scalabilità `sg.*`: un livello (Low, Medium, High, Epic, o 0..3)
//! che scrive insieme più `r.*` con sorgente "scalabilità" (vedi
//! `docs/console-variables.md`).
//!
//! - Il livello di ogni gruppo sceglie una colonna di [`TABLE`].
//! - Epic sono i default: il gruppo toglie i suoi valori invece di scriverli,
//!   così valgono di nuovo il default o il valore del progetto.
//! - `sg.overall` imposta tutti i gruppi, sempre con sorgente "scalabilità": un
//!   gruppo impostato a mano (file utente, riga di comando, sessione) resta.
//! - Una `r.*` impostata a mano vince sul gruppo per la priorità delle sorgenti.

use bevy::prelude::*;
use oxide_cvar::{CvarAppExt, CvarHelp, CvarRegistry, CvarSource, reset_cvar, set_cvar};

/// Il livello di un gruppo. Epic sono i default del motore.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[reflect(Default, Clone)]
pub enum ScalabilityLevel {
    Low,
    Medium,
    High,
    #[default]
    Epic,
}

impl ScalabilityLevel {
    pub const ALL: [ScalabilityLevel; 4] = [Self::Low, Self::Medium, Self::High, Self::Epic];

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Epic => "Epic",
        }
    }
}

/// I livelli dei gruppi, registrati come `sg.*`.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default, Clone)]
pub struct ScalabilityGroups {
    #[reflect(@CvarHelp("Sets every quality group at once: Low, Medium, High or Epic (0-3)."))]
    pub overall: ScalabilityLevel,
    #[reflect(@CvarHelp("Shadow quality: shadow map sizes and contact shadows."))]
    pub shadows: ScalabilityLevel,
    #[reflect(@CvarHelp("Effects quality: reflections, motion blur and ambient occlusion."))]
    pub effects: ScalabilityLevel,
    #[reflect(@CvarHelp("Volumetrics quality: clouds, cloud shadows and height fog."))]
    pub volumetrics: ScalabilityLevel,
    #[reflect(@CvarHelp("Global illumination quality: Patina detail and ray distance."))]
    pub gi: ScalabilityLevel,
}

/// I gruppi che scrivono variabili (`sg.overall` scrive i gruppi).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Shadows,
    Effects,
    Volumetrics,
    Gi,
}

impl Group {
    pub const ALL: [Group; 4] = [Self::Shadows, Self::Effects, Self::Volumetrics, Self::Gi];

    pub fn cvar(self) -> &'static str {
        match self {
            Self::Shadows => "sg.shadows",
            Self::Effects => "sg.effects",
            Self::Volumetrics => "sg.volumetrics",
            Self::Gi => "sg.gi",
        }
    }

    fn level(self, groups: &ScalabilityGroups) -> ScalabilityLevel {
        match self {
            Self::Shadows => groups.shadows,
            Self::Effects => groups.effects,
            Self::Volumetrics => groups.volumetrics,
            Self::Gi => groups.gi,
        }
    }
}

/// I valori di ogni livello: Low, Medium, High, Epic. Low e Medium vengono
/// dalla qualità della vista dell'editor (`editor_quality` in `oxide_runtime`);
/// Epic sono i default (lo verifica un test).
pub const TABLE: &[(Group, &str, [&str; 4])] = &[
    (Group::Shadows, "r.shadows.directional_map_size", ["512", "1024", "2048", "2048"]),
    (Group::Shadows, "r.shadows.point_map_size", ["256", "512", "512", "1024"]),
    (Group::Shadows, "r.contact_shadows.enabled", ["0", "1", "1", "1"]),
    (Group::Effects, "r.ssr.enabled", ["0", "1", "1", "1"]),
    (Group::Effects, "r.motion_blur.max_samples", ["1", "1", "16", "32"]),
    (Group::Effects, "r.ssao.max_quality", ["Low", "Low", "High", "Ultra"]),
    (Group::Volumetrics, "r.clouds.max_steps", ["24", "48", "128", "256"]),
    (Group::Volumetrics, "r.clouds.shadows", ["0", "1", "1", "1"]),
    (Group::Volumetrics, "r.clouds.max_distance", ["15000", "25000", "0", "0"]),
    (Group::Volumetrics, "r.height_fog.max_steps", ["12", "24", "64", "128"]),
    (Group::Gi, "r.patina.max_quality", ["Low", "Medium", "High", "Epic"]),
    (Group::Gi, "r.patina.trace_distance_scale", ["0.5", "0.75", "1", "1"]),
];

pub(crate) fn build(app: &mut App) {
    app.register_type::<ScalabilityGroups>()
        .register_type::<ScalabilityLevel>()
        .register_cvars::<ScalabilityGroups>("sg")
        .add_systems(PreUpdate, apply_groups);
}

/// Porta i livelli cambiati nelle variabili. Si parte da Epic: all'avvio non
/// si scrive niente finché un gruppo non scende.
pub fn apply_groups(world: &mut World, mut applied: Local<ScalabilityGroups>) {
    let Some(groups) = world.get_resource::<ScalabilityGroups>().cloned() else {
        return;
    };
    if groups == *applied {
        return;
    }
    if groups.overall != applied.overall {
        for group in Group::ALL {
            let result = match groups.overall {
                ScalabilityLevel::Epic => reset_cvar(world, group.cvar(), CvarSource::Scalability).map(|_| ()),
                level => set_cvar(world, group.cvar(), level.name(), CvarSource::Scalability).map(|_| ()),
            };
            if let Err(err) = result {
                warn!("sg.overall: {err}");
            }
        }
    }
    // I gruppi dopo `sg.overall`, che può averli appena cambiati.
    let groups = world.resource::<ScalabilityGroups>().clone();
    for group in Group::ALL {
        let level = group.level(&groups);
        if level != group.level(&applied) {
            apply_group(world, group, level);
        }
    }
    *applied = groups;
}

/// Scrive (o a Epic toglie) le variabili di un gruppo.
fn apply_group(world: &mut World, group: Group, level: ScalabilityLevel) {
    for (_, name, values) in TABLE.iter().filter(|(owner, ..)| *owner == group) {
        // Le variabili di Patina esistono solo con il suo plugin.
        if !world.resource::<CvarRegistry>().contains(name) {
            continue;
        }
        let result = match level {
            ScalabilityLevel::Epic => reset_cvar(world, name, CvarSource::Scalability).map(|_| ()),
            level => set_cvar(world, name, values[level as usize], CvarSource::Scalability).map(|_| ()),
        };
        if let Err(err) = result {
            warn!("{}: {err}", group.cvar());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patina::PatinaSettings;
    use crate::scalability::RenderScalability;
    use bevy::ecs::system::IntoSystem;
    use oxide_cvar::cvar_info;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(oxide_cvar::CvarPlugin)
            .init_resource::<bevy::light::DirectionalLightShadowMap>()
            .init_resource::<bevy::light::PointLightShadowMap>()
            .init_resource::<PatinaSettings>();
        crate::scalability::build(&mut app);
        app.register_cvars::<PatinaSettings>("r.patina");
        app
    }

    fn info(app: &App, name: &str) -> oxide_cvar::CvarInfo {
        cvar_info(app.world(), name).unwrap()
    }

    #[test]
    fn groups_are_registered() {
        let app = app();
        for name in ["sg.overall", "sg.shadows", "sg.effects", "sg.volumetrics", "sg.gi"] {
            assert_eq!(info(&app, name).value.as_deref(), Some("Epic"), "{name}");
        }
    }

    /// Ogni variabile della tabella esiste e accetta i valori di ogni livello
    /// senza portarli nei limiti.
    #[test]
    fn every_level_is_valid() {
        let mut app = app();
        for (_, name, values) in TABLE {
            for value in values {
                let report = set_cvar(app.world_mut(), name, value, CvarSource::Runtime).unwrap();
                assert!(!report.clamped, "{name} = {value}");
            }
        }
    }

    /// Epic sono i default, campo per campo.
    #[test]
    fn epic_is_the_default() {
        let app = app();
        for (_, name, values) in TABLE {
            let info = info(&app, name);
            let epic = info.kind.parse(values[ScalabilityLevel::Epic as usize]).unwrap().to_string();
            assert_eq!(epic, info.default, "{name}");
        }
    }

    #[test]
    fn epic_changes_nothing() {
        let mut app = app();
        let scalability = app.world().resource::<RenderScalability>().clone();
        let patina = app.world().resource::<PatinaSettings>().clone();
        set_cvar(app.world_mut(), "sg.overall", "Low", CvarSource::Runtime).unwrap();
        app.update();
        assert_ne!(*app.world().resource::<RenderScalability>(), scalability);
        set_cvar(app.world_mut(), "sg.overall", "Epic", CvarSource::Runtime).unwrap();
        app.update();
        assert_eq!(*app.world().resource::<RenderScalability>(), scalability);
        assert_eq!(app.world().resource::<PatinaSettings>().trace_distance_scale, patina.trace_distance_scale);
        for (_, name, _) in TABLE {
            assert_eq!(info(&app, name).source, CvarSource::Default, "{name}");
        }
    }

    #[test]
    fn a_group_writes_its_column() {
        let mut app = app();
        set_cvar(app.world_mut(), "sg.volumetrics", "0", CvarSource::Runtime).unwrap();
        app.update();
        let scalability = app.world().resource::<RenderScalability>();
        assert_eq!(scalability.clouds.max_steps, 24);
        assert!(!scalability.clouds.shadows);
        assert_eq!(scalability.height_fog.max_steps, 12);
        // Gli altri gruppi non si toccano.
        assert_eq!(scalability.shadows, RenderScalability::default().shadows);
        assert_eq!(info(&app, "r.clouds.max_steps").source, CvarSource::Scalability);
    }

    #[test]
    fn overall_sets_every_group() {
        let mut app = app();
        set_cvar(app.world_mut(), "sg.overall", "Medium", CvarSource::Runtime).unwrap();
        app.update();
        for group in Group::ALL {
            let info = info(&app, group.cvar());
            assert_eq!((info.value.as_deref(), info.source), (Some("Medium"), CvarSource::Scalability), "{}", group.cvar());
        }
        let scalability = app.world().resource::<RenderScalability>();
        assert_eq!(scalability.clouds.max_steps, 48);
        assert_eq!(scalability.shadows.directional_map_size, 1024);
        assert_eq!(scalability.patina.max_quality, crate::patina::PatinaQuality::Medium);
        assert_eq!(app.world().resource::<PatinaSettings>().trace_distance_scale, 0.75);
    }

    #[test]
    fn values_set_by_hand_win() {
        let mut app = app();
        // Una r.* e un gruppo impostati a mano restano quando cambia sg.overall.
        set_cvar(app.world_mut(), "r.clouds.max_steps", "200", CvarSource::Runtime).unwrap();
        set_cvar(app.world_mut(), "sg.shadows", "High", CvarSource::User).unwrap();
        set_cvar(app.world_mut(), "sg.overall", "Low", CvarSource::Runtime).unwrap();
        app.update();
        let scalability = app.world().resource::<RenderScalability>();
        assert_eq!(scalability.clouds.max_steps, 200);
        assert!(!scalability.clouds.shadows);
        assert_eq!(scalability.shadows.directional_map_size, 2048);
        assert_eq!(info(&app, "sg.shadows").value.as_deref(), Some("High"));
        // Il valore del progetto torna a valere a Epic.
        set_cvar(app.world_mut(), "r.height_fog.max_steps", "100", CvarSource::Project).unwrap();
        assert_eq!(app.world().resource::<RenderScalability>().height_fog.max_steps, 12);
        set_cvar(app.world_mut(), "sg.overall", "Epic", CvarSource::Runtime).unwrap();
        app.update();
        assert_eq!(app.world().resource::<RenderScalability>().height_fog.max_steps, 100);
    }

    #[test]
    fn startup_values_apply_on_the_first_frame() {
        let mut app = App::new();
        app.add_plugins(oxide_cvar::CvarPlugin);
        oxide_cvar::preset_cvar(app.world_mut(), "sg.effects", "low", CvarSource::Project).unwrap();
        app.init_resource::<bevy::light::DirectionalLightShadowMap>().init_resource::<bevy::light::PointLightShadowMap>();
        crate::scalability::build(&mut app);
        app.update();
        assert!(!app.world().resource::<RenderScalability>().ssr.enabled);
    }

    #[test]
    fn systems_initialize_without_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(apply_groups).initialize(&mut world);
    }
}
