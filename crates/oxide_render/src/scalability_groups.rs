//! Scalability groups `sg.*`: a level (Low, Medium, High, Ultra, or 0..3)
//! that writes several `r.*` together with the "scalability" source (see
//! `docs/console-variables.md`).
//!
//! - The level of each group picks a column of [`TABLE`].
//! - High is the defaults, what a game starts with: the group removes its values
//!   instead of writing them, so the default or the project's value applies again.
//! - `sg.overall` sets all the groups, always with the "scalability" source: a
//!   group set by hand (user file, command line, session) stays.
//! - An `r.*` set by hand wins over the group by the priority of the sources.

use bevy::prelude::*;
use oxide_cvar::{CvarAppExt, CvarHelp, CvarRegistry, CvarSource, reset_cvar, set_cvar};

/// The level of a group. High is the engine defaults ([`ScalabilityLevel::START`]).
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[reflect(Default, Clone)]
pub enum ScalabilityLevel {
    Low,
    Medium,
    #[default]
    High,
    Ultra,
}

impl ScalabilityLevel {
    /// What a game starts with. The groups write nothing at this level.
    pub const START: Self = Self::High;
    pub const ALL: [ScalabilityLevel; 4] = [Self::Low, Self::Medium, Self::High, Self::Ultra];

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Ultra => "Ultra",
        }
    }
}

/// The levels of the groups, registered as `sg.*`.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default, Clone)]
pub struct ScalabilityGroups {
    #[reflect(@CvarHelp("Sets every quality group at once: Low, Medium, High or Ultra (0-3). A game starts at High."))]
    pub overall: ScalabilityLevel,
    #[reflect(@CvarHelp("Geometry quality: how finely the models that use virtual geometry are drawn."))]
    pub geometry: ScalabilityLevel,
    #[reflect(@CvarHelp("Shadow quality: shadow map sizes and contact shadows."))]
    pub shadows: ScalabilityLevel,
    #[reflect(@CvarHelp("Effects quality: reflections, motion blur, ambient occlusion and the relief of the ground."))]
    pub effects: ScalabilityLevel,
    #[reflect(@CvarHelp("Volumetrics quality: clouds, cloud shadows and height fog."))]
    pub volumetrics: ScalabilityLevel,
    #[reflect(@CvarHelp("Global illumination quality: Patina detail and ray distance."))]
    pub gi: ScalabilityLevel,
    #[reflect(@CvarHelp("Texture quality: how much memory the textures of the models may take."))]
    pub textures: ScalabilityLevel,
    #[reflect(@CvarHelp("Water quality: wave detail, reflections, caustics, spray and wakes."))]
    pub water: ScalabilityLevel,
}

/// The groups that write variables (`sg.overall` writes the groups).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Geometry,
    Shadows,
    Effects,
    Volumetrics,
    Gi,
    Textures,
    Water,
}

impl Group {
    pub const ALL: [Group; 7] =
        [Self::Geometry, Self::Shadows, Self::Effects, Self::Volumetrics, Self::Gi, Self::Textures, Self::Water];

    pub fn cvar(self) -> &'static str {
        match self {
            Self::Geometry => "sg.geometry",
            Self::Shadows => "sg.shadows",
            Self::Effects => "sg.effects",
            Self::Volumetrics => "sg.volumetrics",
            Self::Gi => "sg.gi",
            Self::Textures => "sg.textures",
            Self::Water => "sg.water",
        }
    }

    fn level(self, groups: &ScalabilityGroups) -> ScalabilityLevel {
        match self {
            Self::Geometry => groups.geometry,
            Self::Shadows => groups.shadows,
            Self::Effects => groups.effects,
            Self::Volumetrics => groups.volumetrics,
            Self::Gi => groups.gi,
            Self::Textures => groups.textures,
            Self::Water => groups.water,
        }
    }
}

/// The values of each level: Low, Medium, High, Ultra. Low and Medium come
/// from the quality of the editor view (`editor_quality` in `oxide_runtime`);
/// High is the defaults (a test checks it).
pub const TABLE: &[(Group, &str, [&str; 4])] = &[
    (Group::Geometry, "r.facet.pixel_error", ["3", "2", "1.5", "1"]),
    (Group::Geometry, "r.displacement.max_triangles", ["2000000", "4000000", "8000000", "16000000"]),
    (Group::Geometry, "r.displacement.max_distance", ["8", "15", "25", "40"]),
    // (At Low the cascades cost no more, and take a few megabytes where the pages take some
    // hundreds.)
    (Group::Shadows, "r.shadows.virtual", ["0", "1", "1", "1"]),
    (Group::Shadows, "r.shadows.directional_map_size", ["512", "1024", "2048", "2048"]),
    (Group::Shadows, "r.shadows.point_map_size", ["256", "512", "512", "1024"]),
    (Group::Shadows, "r.shadows.soft_sun", ["0", "1", "1", "1"]),
    (Group::Shadows, "r.shadows.sun_cascades", ["3", "4", "6", "10"]),
    (Group::Shadows, "r.shadows.sun_distance", ["0.5", "0.75", "1", "1"]),
    (Group::Shadows, "r.shadows.plant_reach", ["20", "60", "150", "300"]),
    (Group::Shadows, "r.facet.shadow_error", ["4", "4", "4", "2.5"]),
    // Of the virtual shadow maps, where they are on. When a picture asks for more pages than
    // there are its texels get coarser by themselves: the pages are how many pixels a level
    // is sharp for, Ultra a screen of 2560 by 1440 without upscaling.
    (Group::Shadows, "r.shadows.virtual_resolution_bias", ["1", "0.5", "0", "0"]),
    (Group::Shadows, "r.shadows.virtual_pool_pages", ["1024", "1536", "2048", "4096"]),
    (Group::Shadows, "r.shadows.virtual_moving_pages", ["512", "768", "1024", "2048"]),
    (Group::Shadows, "r.shadows.virtual_pages_per_frame", ["512", "512", "512", "1024"]),
    (Group::Shadows, "r.shadows.virtual_moving_finest_texel", ["20", "10", "5", "5"]),
    (Group::Shadows, "r.shadows.virtual_moving_error", ["4", "4", "3", "2"]),
    (Group::Shadows, "r.contact_shadows.enabled", ["0", "1", "1", "1"]),
    (Group::Effects, "r.ssr.enabled", ["0", "1", "1", "1"]),
    (Group::Effects, "r.motion_blur.max_samples", ["1", "1", "16", "32"]),
    (Group::Effects, "r.ssao.max_quality", ["Low", "Low", "High", "Ultra"]),
    (Group::Effects, "r.terrain.displacement", ["0", "1", "1", "1"]),
    (Group::Effects, "r.terrain.displacement_distance", ["16", "32", "64", "64"]),
    (Group::Effects, "r.terrain.virtual_texture_size", ["512", "512", "1024", "1024"]),
    (Group::Textures, "r.terrain.virtual_texture_mib", ["64", "96", "160", "256"]),
    (Group::Effects, "r.terrain.virtual_texture_pages", ["12", "20", "32", "48"]),
    (Group::Effects, "r.weather.precipitation_density", ["0.35", "0.6", "1", "1"]),
    (Group::Effects, "r.weather.far_rain", ["0", "1", "1", "1"]),
    (Group::Volumetrics, "r.clouds.max_steps", ["24", "48", "128", "256"]),
    (Group::Volumetrics, "r.clouds.shadows", ["0", "1", "1", "1"]),
    (Group::Volumetrics, "r.clouds.max_distance", ["15000", "25000", "0", "0"]),
    (Group::Volumetrics, "r.height_fog.max_steps", ["12", "24", "64", "128"]),
    (Group::Gi, "r.patina.max_quality", ["Low", "Medium", "High", "Ultra"]),
    (Group::Gi, "r.patina.distance_field_mib", ["32", "64", "64", "128"]),
    (Group::Gi, "r.patina.trace_distance_scale", ["0.5", "0.75", "1", "1"]),
    (Group::Gi, "r.patina.character_shadows", ["0", "1", "1", "1"]),
    (Group::Textures, "r.streaming.pool_mib", ["512", "1024", "2048", "3072"]),
    (Group::Textures, "r.vt.pool_mib", ["96", "160", "256", "512"]),
    (Group::Water, "r.water.max_cascades", ["3", "4", "4", "4"]),
    (Group::Water, "r.water.screen_reflections", ["0", "1", "1", "1"]),
    (Group::Water, "r.water.traced_reflections", ["0", "0", "1", "1"]),
    (Group::Water, "r.water.caustics", ["0", "1", "1", "1"]),
    (Group::Water, "r.water.spray_density", ["0.25", "0.5", "1", "1"]),
    (Group::Water, "r.water.wakes", ["0", "1", "1", "1"]),
];

pub(crate) fn build(app: &mut App) {
    app.register_type::<ScalabilityGroups>()
        .register_type::<ScalabilityLevel>()
        .register_cvars::<ScalabilityGroups>("sg")
        .add_systems(PreUpdate, apply_groups);
}

/// Brings the changed levels into the variables. It starts from High: at start nothing
/// is written until a group goes up or down.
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
                ScalabilityLevel::START => reset_cvar(world, group.cvar(), CvarSource::Scalability).map(|_| ()),
                level => set_cvar(world, group.cvar(), level.name(), CvarSource::Scalability).map(|_| ()),
            };
            if let Err(err) = result {
                warn!("sg.overall: {err}");
            }
        }
    }
    // The groups after `sg.overall`, which may have just changed them.
    let groups = world.resource::<ScalabilityGroups>().clone();
    for group in Group::ALL {
        let level = group.level(&groups);
        if level != group.level(&applied) {
            apply_group(world, group, level);
        }
    }
    *applied = groups;
}

/// Writes (or at High removes) the variables of a group.
fn apply_group(world: &mut World, group: Group, level: ScalabilityLevel) {
    for (_, name, values) in TABLE.iter().filter(|(owner, ..)| *owner == group) {
        // Patina's variables exist only with its plugin.
        if !world.resource::<CvarRegistry>().contains(name) {
            continue;
        }
        let result = match level {
            ScalabilityLevel::START => reset_cvar(world, name, CvarSource::Scalability).map(|_| ()),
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
        for name in ["sg.overall", "sg.geometry", "sg.shadows", "sg.effects", "sg.volumetrics", "sg.gi", "sg.textures"] {
            assert_eq!(info(&app, name).value.as_deref(), Some("High"), "{name}");
        }
    }

    /// Every variable of the table exists and accepts the values of every level
    /// without bringing them within the limits.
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

    /// High is the defaults, field by field.
    #[test]
    fn high_is_the_default() {
        let app = app();
        for (_, name, values) in TABLE {
            let info = info(&app, name);
            let high = info.kind.parse(values[ScalabilityLevel::START as usize]).unwrap().to_string();
            assert_eq!(high, info.default, "{name}");
        }
    }

    #[test]
    fn high_changes_nothing() {
        let mut app = app();
        let scalability = app.world().resource::<RenderScalability>().clone();
        let patina = app.world().resource::<PatinaSettings>().clone();
        set_cvar(app.world_mut(), "sg.overall", "Low", CvarSource::Runtime).unwrap();
        app.update();
        assert_ne!(*app.world().resource::<RenderScalability>(), scalability);
        set_cvar(app.world_mut(), "sg.overall", "High", CvarSource::Runtime).unwrap();
        app.update();
        assert_eq!(*app.world().resource::<RenderScalability>(), scalability);
        assert_eq!(app.world().resource::<PatinaSettings>().trace_distance_scale, patina.trace_distance_scale);
        for (_, name, _) in TABLE {
            assert_eq!(info(&app, name).source, CvarSource::Default, "{name}");
        }
    }

    /// Above the defaults too, and over the project's values, as below them.
    #[test]
    fn ultra_goes_above_the_defaults() {
        let mut app = app();
        set_cvar(app.world_mut(), "r.clouds.max_steps", "100", CvarSource::Project).unwrap();
        app.update();
        assert_eq!(app.world().resource::<RenderScalability>().clouds.max_steps, 100, "the project's value at the start");
        set_cvar(app.world_mut(), "sg.overall", "Ultra", CvarSource::Runtime).unwrap();
        app.update();
        let scalability = app.world().resource::<RenderScalability>();
        assert_eq!(scalability.clouds.max_steps, 256);
        assert_eq!(scalability.facet.pixel_error, 1.0);
        assert_eq!(scalability.patina.max_quality, crate::patina::PatinaQuality::Ultra);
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
        // The other groups are not touched.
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
        // An r.* and a group set by hand stay when sg.overall changes.
        set_cvar(app.world_mut(), "r.clouds.max_steps", "200", CvarSource::Runtime).unwrap();
        set_cvar(app.world_mut(), "sg.shadows", "Ultra", CvarSource::User).unwrap();
        set_cvar(app.world_mut(), "sg.overall", "Low", CvarSource::Runtime).unwrap();
        app.update();
        let scalability = app.world().resource::<RenderScalability>();
        assert_eq!(scalability.clouds.max_steps, 200);
        assert!(!scalability.clouds.shadows);
        assert_eq!(scalability.shadows.directional_map_size, 2048);
        assert_eq!(info(&app, "sg.shadows").value.as_deref(), Some("Ultra"));
        // The project's value applies again at High.
        set_cvar(app.world_mut(), "r.height_fog.max_steps", "100", CvarSource::Project).unwrap();
        assert_eq!(app.world().resource::<RenderScalability>().height_fog.max_steps, 12);
        set_cvar(app.world_mut(), "sg.overall", "High", CvarSource::Runtime).unwrap();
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
