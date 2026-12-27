//! Makes the distance fields of a level fit in their atlas.
//!
//! The atlas has a size (`r.patina.distance_field_mib`), and a level may want more: the
//! meshes that came last were left out, and with them went their indirect light and the
//! shadows they cast in it. Now the heaviest fields give up detail first: a field of twice
//! the voxel takes about a quarter of the bricks. The choice depends only on the meshes in
//! use, so detail comes back by itself when there is room for it.

use std::collections::BinaryHeap;
use std::sync::Arc;

use bevy::asset::{AssetId, AssetServer};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;

use super::core::mesh_sdf::MeshSdfSettings;
use super::scene::SdfSceneSnapshot;
use super::sdf::{MeshData, MeshSdfLibrary, bake_again};
use crate::facet::FacetMesh3d;
use crate::scalability::RenderScalability;

/// Voxels of 10, 20, 40 and 80 centimetres, for a mesh that is not small.
pub(super) const LEVELS: usize = 4;
/// Bricks of a megabyte: 512 texels of a byte.
const BRICKS_PER_MIB: u32 = 2048;
/// How many meshes a message names.
const NAMED: usize = 5;

/// Bricks that the atlas holds, and its layers of 64 × 64 bricks.
pub(super) fn capacity(scalability: Option<&RenderScalability>) -> (u32, u32) {
    let mib = scalability.map_or(64, |s| s.patina.distance_field_mib).clamp(16, 256);
    // 2 MiB a layer; the side of a volume texture has at most 2048 texels.
    let layers = mib.div_ceil(2);
    (layers * 2 * BRICKS_PER_MIB, layers)
}

pub(super) fn coarser(settings: MeshSdfSettings, level: u8) -> MeshSdfSettings {
    MeshSdfSettings {
        voxels_per_meter: settings.voxels_per_meter / (1 << level) as f32,
        max_voxels_per_axis: settings.max_voxels_per_axis >> level,
        ..settings
    }
}

/// The bricks of a mesh at each level: those that have been counted, and a guess for the
/// others (a third of the level before: the surface has a quarter of the bricks, its edges
/// a half).
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Bricks([Option<u32>; LEVELS]);

impl Bricks {
    pub(super) fn counted(&mut self, level: u8, bricks: u32) {
        self.0[level as usize] = Some(bricks);
    }

    fn at(&self, level: usize) -> u32 {
        match self.0[level] {
            Some(bricks) => bricks,
            None if level == 0 => 0,
            None => self.at(level - 1).div_ceil(3),
        }
    }
}

/// The level of each mesh so that all of them fit, if they can.
fn levels(meshes: &[Bricks], capacity: u32) -> Vec<u8> {
    let mut levels = vec![0u8; meshes.len()];
    let mut total: u64 = meshes.iter().map(|bricks| u64::from(bricks.at(0))).sum();
    let mut heaviest: BinaryHeap<(u32, usize)> = meshes.iter().enumerate().map(|(i, bricks)| (bricks.at(0), i)).collect();
    while total > u64::from(capacity) {
        let Some((bricks, mesh)) = heaviest.pop() else { break };
        // The next level that takes less: a small mesh has as many voxels at each.
        let Some(level) = (levels[mesh] as usize + 1..LEVELS).find(|&level| meshes[mesh].at(level) < bricks) else { continue };
        let lighter = meshes[mesh].at(level);
        total -= u64::from(bricks - lighter);
        levels[mesh] = level as u8;
        heaviest.push((lighter, mesh));
    }
    levels
}

/// Chooses the level of the meshes in use, and has those that change made again.
#[allow(clippy::type_complexity)]
pub(super) fn fit(
    mut library: ResMut<MeshSdfLibrary>,
    snapshot: Res<SdfSceneSnapshot>,
    scalability: Option<Res<RenderScalability>>,
    meshes: Res<Assets<Mesh>>,
    assets: Option<Res<AssetServer>>,
    names: Query<(Entity, &Name)>,
    shapes: Query<Entity, Or<(With<Mesh3d>, With<FacetMesh3d>)>>,
    mut seen: Local<(u64, u32)>,
    mut told: Local<Told>,
) {
    let (capacity, _) = capacity(scalability.as_deref());
    if *seen == (snapshot.library_revision, capacity) || !snapshot.active {
        return;
    }
    *seen = (snapshot.library_revision, capacity);
    let mut ids: Vec<AssetId<Mesh>> = snapshot.meshes.iter().map(|(id, _)| *id).collect();
    ids.sort_unstable();
    let bricks: Vec<Bricks> = ids.iter().map(|id| library.bricks(*id)).collect();
    let levels = levels(&bricks, capacity);
    let mut waiting = false;
    for (id, level) in ids.iter().zip(&levels) {
        waiting |= bake_again(&mut library, *id, *level, &meshes);
    }
    // While meshes come and are made again there is nothing certain to say.
    if waiting || library.pending() > 0 {
        return;
    }
    let mut now: Vec<(u32, AssetId<Mesh>, u8)> = ids
        .iter()
        .filter_map(|id| library.get(*id).map(|data| (data.bricks(), *id, data.level)))
        .collect();
    now.sort_unstable_by(|a, b| b.cmp(a));
    let name = |id: AssetId<Mesh>| {
        let users = || snapshot.instances().filter(move |instance| instance.mesh == id).map(|instance| instance.entity);
        let named = users().find_map(|user| shapes.get(user).ok().and_then(|user| names.get(user).ok()).map(|(_, name)| name.to_string()));
        named.or_else(|| assets.as_ref()?.get_path(id).map(|path| path.to_string())).unwrap_or_else(|| "a mesh without a name".to_owned())
    };
    let list = |some: &[(u32, AssetId<Mesh>, u8)]| {
        let mut text: Vec<String> = some.iter().take(NAMED).map(|(bricks, id, _)| format!("{} ({bricks} bricks)", name(*id))).collect();
        if some.len() > NAMED {
            text.push(format!("{} more", some.len() - NAMED));
        }
        text.join(", ")
    };
    let out = left_out(&now, capacity);
    let coarse: Vec<_> = now.iter().filter(|(_, _, level)| *level > 0).copied().collect();
    let news = Told { out: out.iter().map(|(_, id, _)| *id).collect(), coarse: coarse.iter().map(|(_, id, _)| *id).collect() };
    if news == *told {
        return;
    }
    let mib = capacity / BRICKS_PER_MIB;
    if !out.is_empty() && news.out != told.out {
        warn!(
            "Patina: the distance fields of the level do not fit in {mib} MiB (r.patina.distance_field_mib) even at their coarsest: \
             {} meshes get no indirect light: {}. The largest that are there: {}",
            out.len(),
            list(&out),
            list(&now.iter().filter(|mesh| !news.out.contains(&mesh.1)).copied().collect::<Vec<_>>()),
        );
    } else if !coarse.is_empty() {
        info!(
            "Patina: {} of {} distance fields are coarser, to fit in {mib} MiB (r.patina.distance_field_mib): {}",
            coarse.len(),
            now.len(),
            list(&coarse)
        );
    }
    *told = news;
}

/// What the log said last.
#[derive(Default, PartialEq)]
pub(super) struct Told {
    out: HashSet<AssetId<Mesh>>,
    coarse: HashSet<AssetId<Mesh>>,
}

/// Those that find no room, taken from the lightest up. `now` goes from the heaviest down.
fn left_out(now: &[(u32, AssetId<Mesh>, u8)], capacity: u32) -> Vec<(u32, AssetId<Mesh>, u8)> {
    let mut left = capacity;
    let mut fit = now.iter().rev().take_while(|(bricks, ..)| {
        let room = left.checked_sub(*bricks);
        left = room.unwrap_or(0);
        room.is_some()
    });
    let count = fit.by_ref().count();
    now[..now.len() - count].to_vec()
}

/// The meshes in the order in which the atlas takes them: the lightest first, so that the
/// fewest are left out.
pub(super) fn lightest_first(meshes: &mut [(AssetId<Mesh>, Arc<MeshData>)]) {
    let bricks: HashMap<AssetId<Mesh>, u32> = meshes.iter().map(|(id, data)| (*id, data.bricks())).collect();
    meshes.sort_unstable_by_key(|(id, _)| (bricks[id], *id));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counted(bricks: [u32; LEVELS]) -> Bricks {
        Bricks(bricks.map(Some))
    }

    #[test]
    fn a_level_that_fits_keeps_its_detail() {
        assert_eq!(levels(&[counted([400, 100, 30, 9]), counted([600, 150, 40, 12])], 1000), [0, 0]);
    }

    #[test]
    fn the_heaviest_give_up_detail_first() {
        let meshes = [counted([100, 30, 9, 3]), counted([5000, 1300, 340, 90]), counted([900, 240, 60, 20])];
        assert_eq!(levels(&meshes, 2500), [0, 1, 0]);
        assert_eq!(levels(&meshes, 1500), [0, 2, 0]);
        assert_eq!(levels(&meshes, 700), [0, 2, 1]);
        assert_eq!(levels(&meshes, 0), [3, 3, 3], "as coarse as they can be");
    }

    #[test]
    fn a_mesh_that_gets_no_lighter_is_left_as_it_is() {
        assert_eq!(levels(&[counted([500, 500, 500, 500]), counted([300, 80, 20, 5])], 600), [0, 1]);
    }

    #[test]
    fn a_level_not_counted_yet_is_guessed() {
        let mut bricks = Bricks::default();
        bricks.counted(0, 900);
        assert_eq!((bricks.at(1), bricks.at(2)), (300, 100));
        bricks.counted(1, 240);
        assert_eq!(bricks.at(2), 80);
    }

    #[test]
    fn the_atlas_follows_the_option() {
        assert_eq!(capacity(None), (131_072, 32));
        let mut scalability = RenderScalability::default();
        scalability.patina.distance_field_mib = 128;
        assert_eq!(capacity(Some(&scalability)), (262_144, 64));
    }

    #[test]
    fn the_system_initializes() {
        IntoSystem::into_system(fit).initialize(&mut World::new());
    }
}
