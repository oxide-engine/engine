//! The Add entries of the viewport's right-click menu: everything a level is made
//! of, by family. A click puts the object where the menu
//! was opened; an entry dragged out of the menu puts it where it is dropped.

use crate::i18n::{tr, tr_dyn, trf};
use crate::icons;
use crate::panels::content_browser::{self, DraggedAsset, DraggedObject};
use crate::session::Session;
use gpui::{App, Context, ParentElement as _, SharedString, Window, div, prelude::*, px};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use oxide_protocol::editing::EntityKind;
use std::rc::Rc;

/// The families: name, icon, entries.
const FAMILIES: &[(&str, &str, &[EntityKind])] = &[
    (
        "Shapes",
        "shape-cube",
        &[
            EntityKind::Cube,
            EntityKind::Sphere,
            EntityKind::Plane,
            EntityKind::Cylinder,
            EntityKind::Capsule,
            EntityKind::PhysicsCube,
            EntityKind::PhysicsSphere,
        ],
    ),
    (
        "Player and Cameras",
        "player-start",
        &[EntityKind::PlayerStart, EntityKind::ThirdPersonPlayer, EntityKind::FirstPersonPlayer, EntityKind::Camera, EntityKind::CameraRail],
    ),
    ("Lights", "light-point", &[EntityKind::DirectionalLight, EntityKind::PointLight, EntityKind::SpotLight]),
    (
        "Environment",
        "terrain",
        &[
            EntityKind::Sky,
            EntityKind::Terrain,
            EntityKind::RenderSettings,
            EntityKind::FogVolume,
            EntityKind::ReflectionProbe,
            EntityKind::ZoneSphere,
            EntityKind::ZoneRegion,
            EntityKind::Decal,
            EntityKind::GroundDecal,
            EntityKind::LandscapePath,
            EntityKind::Procedural,
        ],
    ),
    (
        "Water",
        "water-ocean",
        &[EntityKind::Ocean, EntityKind::Lake, EntityKind::River, EntityKind::FlowDomain, EntityKind::FlowSource, EntityKind::FlowDrain],
    ),
    ("Effects, Sound and UI", "particles", &[EntityKind::ParticleEffect, EntityKind::AudioEmitter, EntityKind::GaussianSplat, EntityKind::UiRoot]),
    ("Stage", "fixture", &[EntityKind::Fixture, EntityKind::Projector, EntityKind::Screen, EntityKind::Laser, EntityKind::LaserZone]),
];

/// Closes the menu when one of its entries starts to be dragged.
pub type Close = Rc<dyn Fn(&mut Window, &mut App)>;

fn kind_icon(kind: EntityKind) -> &'static str {
    crate::workspace::command_icon(&format!("add.{}", kind.key())).unwrap_or("create")
}

/// An entry that can be clicked, or dragged into the level.
fn entry<T: 'static>(icon: &str, label: SharedString, tip: SharedString, dragged: T, start: fn(&T, &mut App) -> gpui::Entity<content_browser::DragPreview>, close: Close) -> PopupMenuItem
where
    T: Clone,
{
    let text = label.clone();
    PopupMenuItem::element(move |_, _| {
        let close = close.clone();
        div()
            .id(text.clone())
            .flex_1()
            .min_w(px(150.))
            .child(text.clone())
            .tooltip(crate::ui::tooltip(tip.clone()))
            .on_drag(dragged.clone(), move |dragged: &T, _, window, cx| {
                let close = close.clone();
                window.defer(cx, move |window, cx| close(window, cx));
                start(dragged, cx)
            })
    })
    .accessibility_label(label)
    .icon(icons::component(icon))
}

fn object(kind: EntityKind, at: [f32; 2], close: &Close) -> PopupMenuItem {
    let label = tr(kind.label());
    let dragged = DraggedObject { kind, label: label.clone() };
    entry(kind_icon(kind), label, tr("Click to put it here, or drag it into the level"), dragged, |dragged, cx| content_browser::start_object_drag(dragged, cx), close.clone())
        .on_click(move |_, _, cx| Session::global(cx).update(cx, |session, cx| session.create_entity(kind, None, Some(at), cx)))
}

/// Adds the entries to `menu`; `at` is where the click was in the viewport, from 0 to 1.
pub fn entries(mut menu: PopupMenu, at: [f32; 2], close: Close, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
    menu = menu.item(object(EntityKind::Empty, at, &close));
    for (name, icon, kinds) in FAMILIES {
        let close = close.clone();
        menu = menu.submenu_with_icon(Some(icons::component(icon)), tr(name), window, cx, move |menu, _, _| {
            kinds.iter().fold(menu, |menu, kind| menu.item(object(*kind, at, &close)))
        });
    }
    let actors: Vec<_> = Session::global(cx).read(cx).actors.iter().filter(|entry| entry.error.is_none()).cloned().collect();
    if actors.is_empty() {
        return menu;
    }
    menu.submenu_with_icon(Some(icons::component("actor")), tr("Actors"), window, cx, move |menu, _, _| {
        let mut menu = menu.scrollable(true).max_h(px(480.));
        let mut category = None;
        for actor in &actors {
            if category.as_ref() != Some(&actor.category) {
                if !actor.category.is_empty() {
                    menu = menu.label(tr_dyn(&actor.category));
                }
                category = Some(actor.category.clone());
            }
            let label: SharedString = actor.label.clone().into();
            let how = tr("Click to put it here, or drag it into the level");
            let tip = if actor.description.is_empty() { how } else { trf("{what}\n{how}", &[("what", &tr_dyn(&actor.description)), ("how", &how)]).into() };
            let dragged = DraggedAsset { path: actor.actor.clone(), kind: oxide_project::AssetKind::Actor, label: label.clone() };
            let path = actor.actor.clone();
            menu = menu.item(
                entry(icons::actor_icon(&actor.icon), label, tip, dragged, |dragged, cx| content_browser::start_asset_drag(dragged, None, cx), close.clone()).on_click(
                    move |_, _, cx| {
                        let path = path.clone();
                        Session::global(cx).update(cx, |session, cx| session.spawn_asset(path, Some(at), None, cx));
                    },
                ),
            );
        }
        menu
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new kind of object must be found here too. Level Settings is made by its panel.
    #[test]
    fn everything_that_can_be_added_is_in_the_menu() {
        for kind in EntityKind::ALL {
            let times = FAMILIES.iter().flat_map(|(_, _, kinds)| *kinds).filter(|listed| **listed == kind).count();
            let wanted = usize::from(!matches!(kind, EntityKind::Empty | EntityKind::LevelSettings | EntityKind::LargeWorld));
            assert_eq!(times, wanted, "{kind:?}");
        }
        for (name, icon, _) in FAMILIES {
            assert!(icons::exists(icon), "{name}: {icon}");
        }
    }
}
