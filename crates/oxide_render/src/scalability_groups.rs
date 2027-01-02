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
//!
//! A project can say its own values, and a level never makes what it chose worse:
//!
//! - what it says for a level ([`ProjectLevels`], `[scalability.ultra]`) is what that level
//!   gives, whatever the table says. It goes for any variable: those of the table follow
//!   their group, the others `sg.overall`;
//! - what it says for all of them (`[cvars]`) holds from High up. Below High the level can
//!   only make it lighter: the lighter of the two holds ([`gives`]).

use bevy::prelude::*;
use bevy::platform::collections::HashSet;
use oxide_cvar::{CvarAppExt, CvarHelp, CvarKind, CvarRegistry, CvarSource, CvarValue, reset_cvar, set_cvar};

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

/// What the project says of the variables at each level (`[scalability.low]` to
/// `[scalability.ultra]` of the project file), names and values. Given before the first frame.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct ProjectLevels(pub [Vec<(String, String)>; 4]);

impl ProjectLevels {
    fn is_empty(&self) -> bool {
        self.0.iter().all(Vec::is_empty)
    }

    fn at(&self, level: ScalabilityLevel, name: &str) -> Option<&str> {
        self.0[level as usize].iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
    }

    /// Those that no group has: they follow `sg.overall`.
    fn without_a_group(&self) -> HashSet<String> {
        let of_a_group = |name: &str| TABLE.iter().any(|(_, known, _)| *known == name) || name.starts_with("sg.");
        self.0.iter().flatten().map(|(name, _)| name.clone()).filter(|name| !of_a_group(name)).collect()
    }

    /// Takes away, and says, what no level can give.
    fn check(&mut self, registry: &CvarRegistry) {
        for (level, values) in ScalabilityLevel::ALL.iter().zip(&mut self.0) {
            values.retain(|(name, _)| {
                let known = registry.contains(name) && name != "sg.overall";
                if !known {
                    warn!("the project gives a value to {name} at the level {}: there is no such console variable", level.name());
                }
                known
            });
        }
    }
}

/// How fine a value of a variable is: the larger the finer. None for a text.
fn fineness(registry: &CvarRegistry, name: &str, value: &CvarValue) -> Option<f64> {
    let kind = registry.kind(name)?;
    let no_limit = registry.zero_is_no_limit(name);
    let rank = |value: &CvarValue| match value {
        CvarValue::Bool(on) => Some(f64::from(u8::from(*on))),
        CvarValue::Int(0) | CvarValue::Float(0.0) if no_limit => Some(f64::INFINITY),
        CvarValue::Int(value) => Some(*value as f64),
        CvarValue::Float(value) => Some(*value),
        CvarValue::Enum(variant) => match kind {
            CvarKind::Enum { variants } => variants.iter().position(|known| known == variant).map(|index| index as f64),
            _ => None,
        },
        CvarValue::String(_) => None,
    };
    // Of some less is finer: an error, the size of a texel.
    let falls = TABLE.iter().find(|(_, known, _)| *known == name).is_some_and(|(.., values)| {
        let of = |level: ScalabilityLevel| kind.parse(values[level as usize]).ok().and_then(|value| rank(&value));
        of(ScalabilityLevel::Low) > of(ScalabilityLevel::Ultra)
    });
    rank(value).map(|rank| if falls { -rank } else { rank })
}

/// What a level gives to a variable. None: nothing, and what the project says for every level
/// holds, or the default. `engine` is the value of the table, if there is one.
fn gives(registry: &CvarRegistry, levels: &ProjectLevels, name: &str, level: ScalabilityLevel, engine: Option<&str>) -> Option<String> {
    if let Some(value) = levels.at(level, name) {
        return Some(value.to_owned());
    }
    let engine = engine.filter(|_| level != ScalabilityLevel::START)?;
    let Some(chosen) = registry.value_from(name, CvarSource::Project) else { return Some(engine.to_owned()) };
    let kind = registry.kind(name)?;
    let lighter = fineness(registry, name, &kind.parse(engine).ok()?) < fineness(registry, name, chosen);
    (level < ScalabilityLevel::START && lighter).then(|| engine.to_owned())
}

pub(crate) fn build(app: &mut App) {
    app.register_type::<ScalabilityGroups>()
        .register_type::<ScalabilityLevel>()
        .register_cvars::<ScalabilityGroups>("sg")
        .add_systems(PreUpdate, apply_groups);
}

/// What [`apply_groups`] did last.
#[derive(Default)]
pub struct Applied {
    groups: ScalabilityGroups,
    /// `None` before the first time.
    levels: Option<ProjectLevels>,
}

/// Brings the changed levels into the variables. It starts from High: at start nothing
/// is written until a group goes up or down, but for what the project says of High.
pub fn apply_groups(world: &mut World, mut applied: Local<Applied>) {
    let Some(groups) = world.get_resource::<ScalabilityGroups>().cloned() else {
        return;
    };
    let mut all = false;
    if applied.levels.is_none() {
        let mut levels = world.get_resource::<ProjectLevels>().cloned().unwrap_or_default();
        levels.check(world.resource::<CvarRegistry>());
        all = !levels.is_empty();
        applied.levels = Some(levels);
    }
    if groups == applied.groups && !all {
        return;
    }
    let Applied { groups: before, levels: Some(levels) } = &*applied else { return };
    if all || groups.overall != before.overall {
        for group in Group::ALL {
            write(world, levels, group.cvar(), groups.overall, Some(groups.overall.name()), "sg.overall");
        }
        for name in levels.without_a_group() {
            write(world, levels, &name, groups.overall, None, "sg.overall");
        }
    }
    // The groups after `sg.overall`, which may have just changed them.
    let groups = world.resource::<ScalabilityGroups>().clone();
    for group in Group::ALL {
        let level = group.level(&groups);
        if all || level != group.level(before) {
            for (_, name, values) in TABLE.iter().filter(|(owner, ..)| *owner == group) {
                // Patina's variables exist only with its plugin.
                if world.resource::<CvarRegistry>().contains(name) {
                    write(world, levels, name, level, Some(values[level as usize]), group.cvar());
                }
            }
        }
    }
    applied.groups = groups;
}

/// Writes (or takes away) what a level gives to a variable.
fn write(world: &mut World, levels: &ProjectLevels, name: &str, level: ScalabilityLevel, engine: Option<&str>, who: &str) {
    let result = match gives(world.resource::<CvarRegistry>(), levels, name, level, engine) {
        Some(value) => set_cvar(world, name, &value, CvarSource::Scalability).map(|_| ()),
        None => reset_cvar(world, name, CvarSource::Scalability).map(|_| ()),
    };
    if let Err(err) = result {
        warn!("{who}: {err}");
    }
}

/// The level of global illumination a player picked in the settings of the game, in the place of
/// the one `sg.overall` gives; None takes it back. The project has its say as with any level: what
/// `[scalability.ultra]` has for `sg.gi` is what Ultra gives, and what `[cvars]` has is not gone
/// beyond.
pub fn pick_global_illumination(world: &mut World, picked: Option<ScalabilityLevel>) {
    let overall = world.get_resource::<ScalabilityGroups>().map(|groups| groups.overall).unwrap_or_default();
    let levels = world.get_resource::<ProjectLevels>().cloned().unwrap_or_default();
    let level = picked.unwrap_or(overall);
    write(world, &levels, Group::Gi.cvar(), level, Some(level.name()), "graphics quality");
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

    /// Every variable goes one way from Low to Ultra, and the other way for none: what is
    /// lighter than what a project chose is told from that.
    #[test]
    fn a_level_is_never_coarser_than_the_one_below() {
        let app = app();
        let registry = app.world().resource::<CvarRegistry>();
        for (_, name, values) in TABLE {
            let kind = registry.kind(name).unwrap();
            let fine: Vec<f64> = values.iter().map(|value| fineness(registry, name, &kind.parse(value).unwrap()).unwrap()).collect();
            assert!(fine.is_sorted() && fine[0] < fine[3], "{name}: {fine:?}");
        }
    }

    /// Of the variables of the table that can be 0, for these it is the least they can be, or off.
    /// Of any other it has to be said that it is no limit ([`oxide_cvar::CvarZeroIsNoLimit`]): a
    /// level would take it for lighter than its own value, and leave it.
    #[test]
    fn what_zero_means_is_known() {
        let least = [
            "r.shadows.virtual_resolution_bias",
            "r.shadows.virtual_moving_pages",
            "r.shadows.virtual_moving_finest_texel",
            "r.motion_blur.max_samples",
            "r.weather.precipitation_density",
            "r.patina.trace_distance_scale",
            "r.patina.character_shadows",
            "r.water.spray_density",
        ];
        let app = app();
        let registry = app.world().resource::<CvarRegistry>();
        for (_, name, _) in TABLE {
            let number = matches!(registry.kind(name).unwrap(), CvarKind::Int { .. } | CvarKind::Float { .. });
            let can_be_zero = number && registry.range(name).is_none_or(|range| range.min <= 0.0);
            assert_eq!(can_be_zero, least.contains(name) || registry.zero_is_no_limit(name), "{name}");
            assert!(!(least.contains(name) && registry.zero_is_no_limit(name)), "{name}");
        }
    }

    /// What the project chose for every level is not made worse, nor better behind its back; a
    /// player who picks less gets less.
    #[test]
    fn a_level_makes_what_the_project_chose_lighter_and_never_worse() {
        // Finer than the engine at every level; lighter than it at most; off.
        let project = [("r.shadows.virtual_moving_error", "1"), ("r.clouds.max_steps", "40"), ("r.clouds.max_distance", "20000"), ("r.water.wakes", "0"), ("sg.gi", "Medium"), ("r.shadows.plant_reach", "0"), ("r.displacement.max_distance", "0")];
        for (level, expected) in [
            ("Low", ["4", "24", "15000", "0", "Low", "20", "8"]),
            ("Medium", ["4", "40", "20000", "0", "Medium", "60", "15"]),
            ("High", ["1", "40", "20000", "0", "Medium", "0", "0"]),
            ("Ultra", ["1", "40", "20000", "0", "Medium", "0", "0"]),
        ] {
            let mut app = app();
            for (name, value) in project {
                set_cvar(app.world_mut(), name, value, CvarSource::Project).unwrap();
            }
            set_cvar(app.world_mut(), "sg.overall", level, CvarSource::Runtime).unwrap();
            app.update();
            for ((name, _), expected) in project.iter().zip(expected) {
                assert_eq!(info(&app, name).value.as_deref(), Some(expected), "{name} at {level}");
            }
            // What it does not name is the engine's.
            let pool = ["1024", "1536", "2048", "4096"][ScalabilityLevel::ALL.iter().position(|known| known.name() == level).unwrap()];
            assert_eq!(info(&app, "r.shadows.virtual_pool_pages").value.as_deref(), Some(pool), "{level}");
        }
    }

    #[test]
    fn a_project_says_what_each_level_gives() {
        let mut app = app();
        let say = |values: &[(&str, &str)]| values.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect::<Vec<_>>();
        app.insert_resource(ProjectLevels([
            say(&[("r.shadows.virtual_moving_error", "3"), ("r.screen_percentage", "50")]),
            vec![],
            say(&[("r.clouds.max_steps", "90"), ("r.nothing", "1")]),
            say(&[("r.shadows.virtual_moving_error", "1.5"), ("sg.water", "High")]),
        ]));
        set_cvar(app.world_mut(), "r.shadows.virtual_moving_error", "1", CvarSource::Project).unwrap();
        let mut at = |level: &str| {
            set_cvar(app.world_mut(), "sg.overall", level, CvarSource::Runtime).unwrap();
            app.update();
            ["r.shadows.virtual_moving_error", "r.clouds.max_steps", "r.screen_percentage", "sg.water"].map(|name| info(&app, name).value.unwrap())
        };
        // At High from the first frame, though no group has changed.
        assert_eq!(at("High"), ["1", "90", "0", "High"]);
        assert_eq!(at("Low"), ["3", "24", "50", "Low"]);
        assert_eq!(at("Medium"), ["4", "48", "0", "Medium"]);
        assert_eq!(at("Ultra"), ["1.5", "256", "0", "High"]);
        assert_eq!(at("High"), ["1", "90", "0", "High"]);
        // Those of a group follow it, and the player has the last word.
        set_cvar(app.world_mut(), "sg.shadows", "Ultra", CvarSource::Runtime).unwrap();
        app.update();
        assert_eq!(info(&app, "r.shadows.virtual_moving_error").value.as_deref(), Some("1.5"));
        set_cvar(app.world_mut(), "r.shadows.virtual_moving_error", "2", CvarSource::User).unwrap();
        assert_eq!(info(&app, "r.shadows.virtual_moving_error").value.as_deref(), Some("2"));
    }

    /// Above the defaults too, where the project says nothing.
    #[test]
    fn ultra_goes_above_the_defaults() {
        let mut app = app();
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
        // The project's value applies again at High: at Low the level is lighter.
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
