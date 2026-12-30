//! What is kept of the distance fields from one run to the next, in the folder that the games
//! of a user share (`OxideEngine/patina-cache`, [`Folder`]).
//!
//! - A field is saved when its mesh has been in the world for a while ([`STAYS`]). A mesh that a
//!   script, a brush or an editor makes again and again is replaced before that, and nobody
//!   would ever read its file.
//! - What is made in less time than it takes to read it is not saved at all.
//! - The folder has a ceiling (`r.patina.saved_fields_mib`): some time after the start, and again
//!   when much was written, the files that nobody read for longest go away. In the background,
//!   on a thread of its own.
//!
//! The folder is the one of the plugin: a world without it, as those of the tests, neither
//! reads nor writes anything.

use std::time::Duration;

use bevy::asset::AssetId;
use bevy::prelude::*;
use oxide_platform::background::{self, Pending};
use oxide_platform::time::Instant;

use super::core::made::Folder;
use super::settings::PatinaSettings;

/// How long a mesh is in the world before its field is worth a file.
const STAYS: Duration = Duration::from_secs(10);
/// The start of a game has enough to read from the disk.
const TIDY_AFTER: Duration = Duration::from_secs(20);
/// The folder is tidied again when this part of its ceiling was written since the last time.
const TIDY_AGAIN: u64 = 8;

/// A field that was made and is not saved yet.
pub(super) struct Unsaved {
    /// The number of the mesh in the folder.
    pub mesh: u64,
    /// What the file will hold.
    pub book: Vec<u8>,
}

struct Waiting {
    id: AssetId<Mesh>,
    since: Instant,
    field: Unsaved,
}

#[derive(Resource)]
pub(super) struct SavedFields {
    folder: Option<Folder>,
    /// In bytes. 0: nothing is read or written, and the folder is emptied.
    limit: u64,
    waiting: Vec<Waiting>,
    writing: Option<Pending<u64>>,
    tidying: Option<Pending<()>>,
    /// Since the last time the folder was tidied.
    written: u64,
    tidied_for: Option<u64>,
    started: Instant,
}

impl Default for SavedFields {
    fn default() -> Self {
        Self::within(None)
    }
}

impl SavedFields {
    fn within(folder: Option<Folder>) -> Self {
        Self { folder, limit: bytes(&PatinaSettings::default()), waiting: Vec::new(), writing: None, tidying: None, written: 0, tidied_for: None, started: Instant::now() }
    }

    /// Where the fields are looked for.
    pub(super) fn folder(&self) -> Option<Folder> {
        self.folder.clone().filter(|_| self.limit > 0)
    }

    pub(super) fn made(&mut self, id: AssetId<Mesh>, field: Unsaved) {
        self.waiting.push(Waiting { id, since: Instant::now(), field });
    }

    /// The mesh is not there any more.
    pub(super) fn gone(&mut self, id: AssetId<Mesh>) {
        self.waiting.retain(|waiting| waiting.id != id);
    }

    /// Those whose mesh has been there since `stays`.
    fn worth_a_file(&mut self, stays: Duration) -> Vec<Unsaved> {
        self.waiting.extract_if(.., |waiting| waiting.since.elapsed() >= stays).map(|waiting| waiting.field).collect()
    }

    fn wants_tidying(&self) -> bool {
        self.tidied_for != Some(self.limit) || self.written > self.limit / TIDY_AGAIN
    }
}

fn bytes(settings: &PatinaSettings) -> u64 {
    u64::from(settings.saved_fields_mib) << 20
}

pub(super) fn build(app: &mut App) {
    let folder = oxide_platform::folders::engine_cache("patina-cache").map(Folder);
    app.insert_resource(SavedFields::within(folder));
}

/// Writes what is worth a file, and tidies the folder.
pub(super) fn save(mut saved: ResMut<SavedFields>, settings: Option<Res<PatinaSettings>>) {
    let saved = &mut *saved;
    let Some(folder) = saved.folder.clone() else {
        saved.waiting.clear();
        return;
    };
    if let Some(settings) = settings {
        saved.limit = bytes(&settings);
    }
    if saved.limit == 0 {
        saved.waiting.clear();
    }
    if let Some(written) = saved.writing.as_mut().and_then(Pending::poll) {
        saved.written += written.unwrap_or(0);
        saved.writing = None;
    }
    if saved.tidying.as_mut().is_some_and(|tidying| tidying.poll().is_some()) {
        saved.tidying = None;
    }
    if saved.writing.is_none() && !saved.waiting.is_empty() {
        let fields = saved.worth_a_file(STAYS);
        if !fields.is_empty() {
            let folder = folder.clone();
            saved.writing = background::spawn("patina-save", move || write(&folder, fields)).ok();
        }
    }
    if saved.tidying.is_none() && saved.wants_tidying() && saved.started.elapsed() >= TIDY_AFTER {
        let limit = saved.limit;
        (saved.tidied_for, saved.written) = (Some(limit), 0);
        saved.tidying = background::spawn("patina-tidy", move || {
            let tidied = folder.tidy(limit);
            if tidied.files > 0 {
                info!(
                    "Patina: {} saved distance fields that were not used for a while are gone, {} of {} MiB left (r.patina.saved_fields_mib)",
                    tidied.files,
                    tidied.left >> 20,
                    tidied.before >> 20
                );
            }
        })
        .ok();
    }
}

fn write(folder: &Folder, fields: Vec<Unsaved>) -> u64 {
    let mut written = 0;
    for Unsaved { mesh, book } in fields {
        match folder.put(mesh, book) {
            Ok(bytes) => written += bytes,
            // The next one would not go either: the disk is full, or the folder is not ours.
            Err(error) => {
                debug!("patina: a distance field cannot be saved: {error}");
                break;
            }
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patina::core::made::{Book, Things};
    use bevy::asset::uuid::Uuid;

    fn field(mesh: u64) -> Unsaved {
        Unsaved { mesh, book: Book::write(&Things::from([((mesh, false), vec![7; 100])])).unwrap() }
    }

    #[test]
    fn only_the_meshes_that_stay_are_worth_a_file() {
        let mut saved = SavedFields::default();
        let id = |number: u128| AssetId::<Mesh>::from(Uuid::from_u128(number));
        for number in 0..3 {
            saved.made(id(number), field(number as u64));
        }
        assert!(saved.worth_a_file(STAYS).is_empty(), "they have just come");
        saved.gone(id(1));
        let stayed: Vec<u64> = saved.worth_a_file(Duration::ZERO).iter().map(|field| field.mesh).collect();
        assert_eq!(stayed, [0, 2]);
        assert!(saved.waiting.is_empty());
    }

    #[test]
    fn the_folder_is_tidied_at_the_start_and_when_much_was_written() {
        let mut saved = SavedFields { limit: 800, ..Default::default() };
        assert!(saved.wants_tidying());
        saved.tidied_for = Some(800);
        saved.written = 100;
        assert!(!saved.wants_tidying());
        saved.written = 101;
        assert!(saved.wants_tidying());
        (saved.written, saved.limit) = (0, 400);
        assert!(saved.wants_tidying(), "another ceiling");
    }

    #[test]
    fn a_world_without_the_folder_keeps_nothing() {
        let mut app = App::new();
        app.init_resource::<SavedFields>().add_systems(Update, save);
        assert!(app.world().resource::<SavedFields>().folder().is_none());
        app.world_mut().resource_mut::<SavedFields>().made(AssetId::default(), field(1));
        app.update();
        let saved = app.world().resource::<SavedFields>();
        assert!(saved.waiting.is_empty() && saved.writing.is_none() && saved.tidying.is_none());
    }

    #[test]
    fn what_stayed_is_written_and_a_ceiling_of_nothing_empties_the_folder() {
        let folder = Folder(std::env::temp_dir().join(format!("oxide-fields-saved-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&folder.0);
        let mut app = App::new();
        let long_ago = Instant::now().checked_sub(Duration::from_secs(60)).expect("the machine has been on for a minute");
        app.insert_resource(SavedFields { started: long_ago, ..SavedFields::within(Some(folder.clone())) });
        app.init_resource::<PatinaSettings>().add_systems(Update, save);
        app.world_mut().resource_mut::<SavedFields>().waiting.push(Waiting { id: AssetId::default(), since: long_ago, field: field(5) });
        let finish = |app: &mut App| {
            for _ in 0..1000 {
                app.update();
                let saved = app.world().resource::<SavedFields>();
                if saved.writing.is_none() && saved.tidying.is_none() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("it never ended");
        };
        finish(&mut app);
        assert_eq!(folder.get(5, &[(5, false)]).len(), 1);
        assert!(app.world().resource::<SavedFields>().written > 0);

        app.world_mut().resource_mut::<PatinaSettings>().saved_fields_mib = 0;
        finish(&mut app);
        assert!(app.world().resource::<SavedFields>().folder().is_none());
        assert!(folder.get(5, &[(5, false)]).is_empty());
        let _ = std::fs::remove_dir_all(&folder.0);
    }

    #[test]
    fn the_system_has_no_access_conflicts() {
        IntoSystem::into_system(save).initialize(&mut World::new());
    }
}
