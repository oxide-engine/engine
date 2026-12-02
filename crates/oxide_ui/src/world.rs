//! Scala della UI (DPI e risoluzione) e UI agganciata a entità del mondo.

use bevy::prelude::*;
use bevy::transform::TransformSystems;
use bevy::window::PrimaryWindow;

use crate::root::{UiRoot, UiRootState};
use crate::settings::GameSettings;

/// Come la UI segue la risoluzione.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Reflect)]
pub enum ScaleMode {
    /// Pixel logici: la UI segue solo i DPI del sistema.
    None,
    /// Segue l'altezza della finestra rispetto a `reference`.
    MatchHeight,
    /// Segue la larghezza.
    MatchWidth,
    /// Il minore dei due rapporti: tutto quello progettato per `reference` ci sta.
    #[default]
    Fit,
}

/// Scala della UI: i documenti si scrivono per una risoluzione di
/// riferimento (1920 × 1080) e si ingrandiscono o rimpiccioliscono con la
/// finestra, indipendentemente dai DPI. Il giocatore la moltiplica con
/// `GameSettings.video.ui_scale`.
#[derive(Resource, Clone, Debug, Reflect)]
#[reflect(Resource)]
pub struct UiScaling {
    pub mode: ScaleMode,
    pub reference: Vec2,
    pub min: f32,
    pub max: f32,
    /// Finestra simulata (anteprima dell'editor): `(dimensione simulata,
    /// riquadro reale in pixel fisici)`. La scala vale come se la finestra
    /// avesse la dimensione simulata.
    #[reflect(ignore)]
    pub simulate: Option<(Vec2, Vec2)>,
}

impl Default for UiScaling {
    fn default() -> Self {
        Self { mode: ScaleMode::Fit, reference: Vec2::new(1920.0, 1080.0), min: 0.25, max: 4.0, simulate: None }
    }
}

impl UiScaling {
    /// Pixel fisici per unità di layout con una finestra di `size` pixel fisici.
    pub fn physical_scale(&self, size: Vec2, dpi: f32) -> f32 {
        let ratio = size / self.reference.max(Vec2::ONE);
        let scale = match self.mode {
            ScaleMode::None => dpi,
            ScaleMode::MatchHeight => ratio.y,
            ScaleMode::MatchWidth => ratio.x,
            ScaleMode::Fit => ratio.x.min(ratio.y),
        };
        scale.clamp(self.min, self.max)
    }
}

/// Mette la UI di una radice sopra un punto del mondo (barre della vita, nomi).
/// Va sulla stessa entità di [`UiRoot`]; la posizione è quella dell'entità
/// (o del suo antenato con `GlobalTransform`) più `offset`.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default, Clone)]
pub struct UiWorldAnchor {
    pub offset: Vec3,
    /// Oltre questa distanza dalla camera la UI sparisce (0: sempre visibile).
    pub max_distance: f32,
    /// Rimpicciolisce con la distanza: scala 1 a `reference_distance`.
    pub scale_with_distance: bool,
    pub reference_distance: f32,
}

impl Default for UiWorldAnchor {
    fn default() -> Self {
        Self { offset: Vec3::Y * 2.0, max_distance: 40.0, scale_with_distance: true, reference_distance: 8.0 }
    }
}

/// Radici nascoste perché il loro punto è fuori vista.
#[derive(Component, Default)]
pub struct UiOffscreen(pub bool);

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<UiWorldAnchor>()
        .register_type::<UiScaling>()
        .init_resource::<UiScaling>()
        .add_systems(PostUpdate, update_scale.in_set(crate::UiSystems::Sync))
        .add_systems(
            PostUpdate,
            place_anchored
                .after(TransformSystems::Propagate)
                .after(crate::UiSystems::Sync)
                .before(bevy::ui::UiSystems::Prepare),
        );
}

fn update_scale(
    scaling: Res<UiScaling>,
    settings: Res<GameSettings>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut ui_scale: ResMut<UiScale>,
) {
    let Ok(window) = windows.single() else { return };
    let dpi = window.scale_factor();
    let physical = Vec2::new(window.physical_width() as f32, window.physical_height() as f32);
    let user = settings.video.ui_scale.clamp(0.5, 2.0);
    let physical_scale = match scaling.simulate {
        // Il riquadro reale mostra la finestra simulata rimpicciolita.
        Some((simulated, frame)) => scaling.physical_scale(simulated, dpi) * (frame.y / simulated.y.max(1.0)),
        None => scaling.physical_scale(physical, dpi),
    };
    let scale = physical_scale * user / dpi.max(0.01);
    if (ui_scale.0 - scale).abs() > 1e-4 {
        ui_scale.0 = scale;
    }
}

/// Le radici agganciate seguono il loro punto sullo schermo.
fn place_anchored(
    roots: Query<(Entity, &UiRoot, &UiWorldAnchor, &UiRootState)>,
    transforms: Query<&GlobalTransform>,
    parents: Query<&ChildOf>,
    cameras: Query<(&Camera, &GlobalTransform), With<Camera3d>>,
    mut trees: Query<(&mut UiTransform, &ComputedNode)>,
    mut offscreen: Query<&mut UiOffscreen>,
    scale: Res<UiScale>,
    mut commands: Commands,
) {
    let camera = cameras.iter().filter(|(c, _)| c.is_active).max_by_key(|(c, _)| c.order);
    for (entity, _root, anchor, state) in &roots {
        let Some(tree) = state.tree else { continue };
        let position = std::iter::once(entity)
            .chain(parents.iter_ancestors(entity))
            .find_map(|e| transforms.get(e).ok())
            .map(|t| t.translation() + anchor.offset);
        let screen = camera.zip(position).and_then(|((camera, camera_transform), position)| {
            let distance = camera_transform.translation().distance(position);
            if anchor.max_distance > 0.0 && distance > anchor.max_distance {
                return None;
            }
            camera.world_to_viewport(camera_transform, position).ok().map(|p| (p, distance))
        });
        let hidden = screen.is_none();
        match offscreen.get_mut(entity) {
            Ok(mut flag) => {
                if flag.0 != hidden {
                    flag.0 = hidden;
                }
            }
            Err(_) => {
                commands.entity(entity).insert(UiOffscreen(hidden));
            }
        }
        let Some((point, distance)) = screen else { continue };
        let Ok((mut transform, computed)) = trees.get_mut(tree) else { continue };
        let size = computed.size * computed.inverse_scale_factor;
        let s = scale.0.max(0.01);
        let factor = if anchor.scale_with_distance { (anchor.reference_distance / distance.max(0.01)).clamp(0.25, 2.0) } else { 1.0 };
        // In basso al centro sul punto.
        let x = point.x / s - size.x * 0.5;
        let y = point.y / s - size.y;
        let translation = Val2::px(x, y);
        if transform.translation != translation {
            transform.translation = translation;
        }
        let scale_vec = Vec2::splat(factor);
        if transform.scale != scale_vec {
            transform.scale = scale_vec;
        }
    }
}
