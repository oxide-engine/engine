//! Light settings that glTF cannot carry, read from the light's `extras`.
//!
//! KHR_lights_punctual has colour, intensity, range and cone, but no shadows:
//! Bevy spawns every glTF light with shadows off. The Blender add-on
//! (OxideEngine Link) writes them into the `extras` of the light definition,
//! which Bevy copies onto the light's entity as `GltfExtras`:
//!
//! ```json
//! "extras": { "oxide": { "shadows": true, "radius": 0.1 } }
//! ```
//!
//! - `shadows`: the light casts shadows (Blender's light › Shadow).
//! - `radius`: metres, the size of the source for soft shadows and highlights
//!   (Blender's Radius; a sun's Angle is not read).
//!
//! The contract is in `docs/blender.md`, "Lights".

use bevy::gltf::GltfExtras;
use bevy::prelude::*;
use serde::Deserialize;

#[derive(Deserialize, Default, Debug, PartialEq)]
struct Extras {
    #[serde(default)]
    oxide: Option<LightExtras>,
}

#[derive(Deserialize, Default, Debug, PartialEq)]
struct LightExtras {
    shadows: Option<bool>,
    radius: Option<f32>,
}

fn read(extras: &GltfExtras) -> Option<LightExtras> {
    serde_json::from_str::<Extras>(&extras.value).ok()?.oxide
}

/// Applies `extras.oxide` to the glTF lights as they are spawned.
fn apply_light_extras(
    mut lights: Query<
        (&GltfExtras, Option<&mut PointLight>, Option<&mut SpotLight>, Option<&mut DirectionalLight>),
        Added<GltfExtras>,
    >,
) {
    for (extras, point, spot, directional) in &mut lights {
        let Some(settings) = read(extras) else { continue };
        let radius = settings.radius.filter(|r| r.is_finite() && *r >= 0.0);
        if let Some(mut light) = point {
            if let Some(shadows) = settings.shadows {
                light.shadow_maps_enabled = shadows;
            }
            if let Some(radius) = radius {
                light.radius = radius;
            }
        } else if let Some(mut light) = spot {
            if let Some(shadows) = settings.shadows {
                light.shadow_maps_enabled = shadows;
            }
            if let Some(radius) = radius {
                light.radius = radius;
            }
        } else if let Some(mut light) = directional {
            if let Some(shadows) = settings.shadows {
                light.shadow_maps_enabled = shadows;
            }
        }
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.add_systems(PreUpdate, apply_light_extras);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_has_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(apply_light_extras).initialize(&mut world);
    }

    #[test]
    fn extras_turn_on_shadows_and_set_the_radius() {
        let mut app = App::new();
        app.add_systems(Update, apply_light_extras);
        let extras = |value: &str| GltfExtras { value: value.to_owned() };
        let point = app.world_mut().spawn((PointLight::default(), extras(r#"{"oxide":{"shadows":true,"radius":0.25}}"#))).id();
        let spot = app.world_mut().spawn((SpotLight::default(), extras(r#"{"oxide":{"shadows":false}}"#))).id();
        let sun = app.world_mut().spawn((DirectionalLight::default(), extras(r#"{"oxide":{"shadows":true}}"#))).id();
        let other = app.world_mut().spawn((PointLight::default(), extras(r#"{"blender_prop":1}"#))).id();
        app.update();
        let world = app.world();
        let point = world.get::<PointLight>(point).unwrap();
        assert!(point.shadow_maps_enabled);
        assert_eq!(point.radius, 0.25);
        assert!(!world.get::<SpotLight>(spot).unwrap().shadow_maps_enabled);
        assert!(world.get::<DirectionalLight>(sun).unwrap().shadow_maps_enabled);
        let other = world.get::<PointLight>(other).unwrap();
        assert!(!other.shadow_maps_enabled && other.radius == PointLight::default().radius);
    }
}
