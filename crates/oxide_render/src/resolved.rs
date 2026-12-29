//! The rendering settings that apply to each camera, worked out once per frame.
//!
//! A camera's settings come from several places: its own [`RenderSettings`] or
//! the global ones of the level, then the level's sky ([`crate::sky`]) on top,
//! then what the zones want where the camera is (`docs/zones.md`,
//! [`oxide_zones`]). [`resolve`] does it in
//! one place and writes the result in [`ResolvedRenderSettings`] on the camera;
//! everything that draws (the Bevy components of [`crate::settings`], height
//! fog, clouds, film grain, lens flare) reads that component and nothing else.
//!
//! What does not belong to a camera (the lights Patina gathers, the probe
//! captures) reads [`LevelRenderSettings`]: the global settings with the sky,
//! without zones.

use bevy::prelude::*;
use oxide_zones::Zones;

use crate::patina::surface_cache::PatinaInternal;
use crate::settings::{RenderInternal, RenderSettings, SceneCapture, ViewAntiAliasing};
use crate::sky::{SkyLayer, SkyState};
use crate::view_style::ViewStyle;
use crate::weather::WeatherAt;

/// The settings of this camera for this frame. Without the component the camera
/// has no settings (neither its own nor global, and no sky in the level) and
/// stays as the game created it.
///
/// Computed, never saved: the scalability limits (`r.*`) are not in here, each
/// reader applies its own.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct ResolvedRenderSettings {
    pub settings: RenderSettings,
    /// What the level's sky imposes on this camera (`None` without a sky, and
    /// for the editor's Unlit and Wireframe views).
    pub sky: Option<SkyState>,
}

/// The settings of the level, for what is not seen from one camera: the
/// global [`RenderSettings`] with the sky on top. `None` without both.
#[derive(Resource, Default, Clone, Debug, PartialEq)]
pub struct LevelRenderSettings(pub Option<RenderSettings>);

/// How the overrides of a zone call the rendering settings:
/// `RenderSettings.height_fog.density`.
pub const ZONE_TARGET: &str = "RenderSettings";

/// The global settings: the first entity without a camera, in id order.
fn global<'a>(settings: &'a Query<(Entity, &RenderSettings), Without<Camera>>) -> Option<&'a RenderSettings> {
    settings.iter().min_by_key(|(entity, _)| *entity).map(|(_, s)| s)
}

/// The cameras that have settings: the game's and the editor's, and the probe
/// captures (sky, fog and clouds only). The other internal ones want the light
/// without anything on top.
type Cameras<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        Option<&'static RenderSettings>,
        Option<&'static ViewAntiAliasing>,
        Option<&'static ViewStyle>,
        Option<&'static GlobalTransform>,
        Option<&'static mut ResolvedRenderSettings>,
    ),
    (With<Camera3d>, Without<PatinaInternal>, Or<(Without<RenderInternal>, With<SceneCapture>)>),
>;

/// Works out the settings of every camera and of the level.
pub(crate) fn resolve(
    mut commands: Commands,
    settings: Query<(Entity, &RenderSettings), Without<Camera>>,
    mut cameras: Cameras,
    layer: Res<SkyLayer>,
    zones: Zones,
    weather: WeatherAt,
    mut level: ResMut<LevelRenderSettings>,
) {
    let global = global(&settings);
    let wanted = crate::sky::layered(global, &layer).map(|s| s.into_owned());
    if level.0 != wanted {
        level.0 = wanted;
    }
    for (camera, own, anti_aliasing, style, transform, current) in &mut cameras {
        let mut layer = crate::sky::layer_for(&layer, style).clone();
        // The sky of this camera: the weather of the zones where it is.
        if let (Some(state), Some(transform)) = (layer.0, transform)
            && !weather.is_uniform()
        {
            layer.0 = Some(state.with_weather(weather.resolve(transform.translation()).0));
        }
        let wanted = crate::sky::layered(own.or(global), &layer).map(|s| {
            let mut settings = s.into_owned();
            // The zones, where this camera is.
            if let Some(transform) = transform
                && !zones.is_empty()
            {
                zones.resolve(ZONE_TARGET, &mut settings, transform.translation());
            }
            // The antialiasing chosen for a view (the editor's viewport) wins.
            if let Some(view) = anti_aliasing {
                settings.anti_aliasing = view.0;
            }
            ResolvedRenderSettings { settings, sky: layer.0 }
        });
        match (wanted, current) {
            (Some(wanted), Some(mut current)) => {
                if *current != wanted {
                    *current = wanted;
                }
            }
            (Some(wanted), None) => {
                commands.entity(camera).insert(wanted);
            }
            (None, Some(_)) => {
                commands.entity(camera).remove::<ResolvedRenderSettings>();
            }
            (None, None) => {}
        }
    }
}

/// What in the settings decides *which* effects a camera has, without the
/// numbers that only tune them: switches, choices and counts, in field order.
///
/// Two settings with the same structure differ only in values (an intensity, a
/// colour, a distance), and going from one to the other never needs an effect
/// taken off a camera or put on it. So a zone or the weather can fade a value
/// on every frame without rebuilding the camera, which would also throw away
/// the history of the temporal effects.
pub(crate) fn structure(settings: &RenderSettings) -> Vec<u8> {
    let mut key = Vec::with_capacity(256);
    write_structure(settings.as_partial_reflect(), &mut key);
    key
}

fn write_structure(value: &dyn PartialReflect, key: &mut Vec<u8>) {
    use bevy::reflect::ReflectRef;
    match value.reflect_ref() {
        ReflectRef::Struct(s) => {
            // Colours and vectors are structs of numbers: nothing is written.
            for (_, field) in s.iter_fields() {
                write_structure(field, key);
            }
        }
        ReflectRef::TupleStruct(s) => {
            for field in s.iter_fields() {
                write_structure(field, key);
            }
        }
        ReflectRef::Tuple(t) => {
            for field in t.iter_fields() {
                write_structure(field, key);
            }
        }
        ReflectRef::Enum(e) => {
            // A colour is an enum of colour spaces: which one is not structure.
            if value.try_downcast_ref::<Color>().is_none() {
                key.extend_from_slice(&(e.variant_index() as u32).to_le_bytes());
                for field in e.iter_fields() {
                    write_structure(field.value(), key);
                }
            }
        }
        ReflectRef::List(l) => {
            key.extend_from_slice(&(l.len() as u32).to_le_bytes());
            for item in l.iter() {
                write_structure(item, key);
            }
        }
        ReflectRef::Array(a) => {
            for item in a.iter() {
                write_structure(item, key);
            }
        }
        _ => {
            if value.try_downcast_ref::<f32>().is_some() || value.try_downcast_ref::<f64>().is_some() {
                return;
            }
            if let Some(b) = value.try_downcast_ref::<bool>() {
                key.push(*b as u8);
            } else {
                // Counts, names, handles: anything that is not a plain number
                // is taken whole, to be on the safe side.
                key.extend_from_slice(format!("{value:?}").as_bytes());
                key.push(0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{ExposureMode, SkyMode};

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<SkyLayer>().init_resource::<LevelRenderSettings>().add_systems(Update, resolve);
        app
    }

    fn resolved(app: &App, camera: Entity) -> Option<&ResolvedRenderSettings> {
        app.world().get::<ResolvedRenderSettings>(camera)
    }

    #[test]
    fn resolve_has_compatible_access() {
        let mut world = World::new();
        let mut system = IntoSystem::into_system(resolve);
        system.initialize(&mut world);
    }

    #[test]
    fn a_camera_takes_its_own_settings_or_the_global_ones() {
        let mut app = app();
        let mut global = RenderSettings::default();
        global.bloom.enabled = true;
        let mut own = RenderSettings::default();
        own.vignette.enabled = true;
        let plain = app.world_mut().spawn(Camera3d::default()).id();
        let with_own = app.world_mut().spawn((Camera3d::default(), own.clone())).id();
        app.update();
        assert!(resolved(&app, plain).is_none(), "no settings anywhere: the camera is left alone");
        assert_eq!(resolved(&app, with_own).unwrap().settings, own);
        assert_eq!(app.world().resource::<LevelRenderSettings>().0, None);

        let scene = app.world_mut().spawn(global.clone()).id();
        app.update();
        assert_eq!(resolved(&app, plain).unwrap().settings, global);
        assert_eq!(resolved(&app, with_own).unwrap().settings, own);
        assert_eq!(app.world().resource::<LevelRenderSettings>().0, Some(global));

        app.world_mut().despawn(scene);
        app.update();
        assert!(resolved(&app, plain).is_none());
    }

    #[test]
    fn the_sky_is_on_top_except_for_unlit_views() {
        let mut app = app();
        app.world_mut().spawn(RenderSettings::default());
        let lit = app.world_mut().spawn(Camera3d::default()).id();
        let unlit = app.world_mut().spawn((Camera3d::default(), ViewStyle::Unlit)).id();
        app.world_mut().resource_mut::<SkyLayer>().0 = Some(SkyState { exposure_ev100: Some(13.0), ..oxide_weather_core::engine_preset("overcast").unwrap().values(0.0).into() });
        app.update();
        let seen = resolved(&app, lit).unwrap();
        assert_eq!(seen.settings.sky.mode, SkyMode::Atmosphere);
        assert!(seen.settings.clouds.enabled);
        assert_eq!((seen.settings.exposure.mode, seen.settings.exposure.ev100), (ExposureMode::Manual, 13.0 - crate::settings::daylight_opening(seen.settings.tonemapping)));
        assert!(seen.sky.is_some());
        let seen = resolved(&app, unlit).unwrap();
        assert!(!seen.settings.clouds.enabled && seen.sky.is_none());
        assert!(app.world().resource::<LevelRenderSettings>().0.as_ref().unwrap().clouds.enabled);
    }

    #[test]
    fn the_antialiasing_of_a_view_wins() {
        let mut app = app();
        app.world_mut().spawn(RenderSettings::default());
        let camera = app.world_mut().spawn((Camera3d::default(), ViewAntiAliasing(crate::settings::AntiAliasing::Taa))).id();
        app.update();
        assert_eq!(resolved(&app, camera).unwrap().settings.anti_aliasing, crate::settings::AntiAliasing::Taa);
    }

    #[test]
    fn internal_cameras_have_no_settings_but_captures_do() {
        let mut app = app();
        app.world_mut().spawn(RenderSettings::default());
        let internal = app.world_mut().spawn((Camera3d::default(), RenderInternal)).id();
        let capture = app.world_mut().spawn((Camera3d::default(), RenderInternal, SceneCapture)).id();
        app.update();
        assert!(resolved(&app, internal).is_none());
        assert!(resolved(&app, capture).is_some());
    }

    #[test]
    fn nothing_is_written_when_nothing_changes() {
        let mut app = app();
        app.world_mut().spawn(RenderSettings::default());
        let camera = app.world_mut().spawn(Camera3d::default()).id();
        app.update();
        app.update();
        let tick = app.world().entity(camera).get_ref::<ResolvedRenderSettings>().unwrap();
        assert!(!tick.is_changed());
    }

    #[test]
    fn a_zone_changes_the_settings_of_the_cameras_inside_it() {
        use oxide_zones::{Zone, ZoneOverride, ZoneSphere, ZoneValue};
        let mut app = app();
        let mut scene = RenderSettings::default();
        scene.height_fog.density = 0.01;
        app.world_mut().spawn(scene.clone());
        let at = |x: f32| GlobalTransform::from(Transform::from_xyz(x, 0.0, 0.0));
        let inside = app.world_mut().spawn((Camera3d::default(), at(100.0))).id();
        let halfway = app.world_mut().spawn((Camera3d::default(), at(105.0))).id();
        let outside = app.world_mut().spawn((Camera3d::default(), at(0.0))).id();
        app.world_mut().spawn((
            ZoneSphere { radius: 10.0, ..default() },
            Zone { strength: 1.0, overrides: vec![ZoneOverride::new("RenderSettings.height_fog.density", ZoneValue::Number(0.05))] },
            at(100.0),
        ));
        app.update();
        assert_eq!(resolved(&app, inside).unwrap().settings.height_fog.density, 0.05);
        assert!((resolved(&app, halfway).unwrap().settings.height_fog.density - 0.03).abs() < 1e-6);
        assert_eq!(resolved(&app, outside).unwrap().settings, scene);
        // The zone fades a number: the effects on the camera are the same.
        assert_eq!(structure(&resolved(&app, inside).unwrap().settings), structure(&scene));
        assert_eq!(app.world().resource::<LevelRenderSettings>().0, Some(scene), "the level's settings have no zones");
    }

    #[test]
    fn values_do_not_change_the_structure() {
        let base = RenderSettings::default();
        let mut tuned = base.clone();
        tuned.bloom.intensity += 0.3;
        tuned.exposure.ev100 += 2.0;
        tuned.fog.color = Color::linear_rgb(0.1, 0.2, 0.3);
        tuned.height_fog.density *= 3.0;
        tuned.vignette.intensity += 0.1;
        tuned.sky.sun_disk_degrees += 1.0;
        assert_ne!(base, tuned);
        assert_eq!(structure(&base), structure(&tuned));
    }

    #[test]
    fn switches_choices_and_counts_change_the_structure() {
        let base = RenderSettings::default();
        let key = structure(&base);
        let changes: [fn(&mut RenderSettings); 7] = [
            |s| s.bloom.enabled = !s.bloom.enabled,
            |s| s.exposure.mode = ExposureMode::Auto,
            |s| s.sky.mode = SkyMode::Atmosphere,
            |s| s.anti_aliasing = crate::settings::AntiAliasing::Taa,
            |s| s.volumetric_fog.step_count += 1,
            |s| s.motion_blur.samples += 1,
            |s| s.sky.environment_lighting = !s.sky.environment_lighting,
        ];
        for (index, change) in changes.iter().enumerate() {
            let mut changed = base.clone();
            change(&mut changed);
            assert_ne!(structure(&changed), key, "change {index}");
        }
    }
}
