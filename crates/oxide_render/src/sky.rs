//! Il cielo come entità del livello ([`Sky`]), come l'attore di Ultra Dynamic
//! Sky in another engine: ora del giorno e meteo in un posto solo.
//!
//! - **Sun**: the hour, the day of the year and the latitude give where the sun
//!   is (declination and hour angle, a simple ephemeris); the sun of the scene
//!   (the brightest `DirectionalLight`) turns there, with `sun_illuminance` by
//!   day and off below the horizon. North is +X (forward), east +Y (right):
//!   `north` turns the path of the sun around the level, positive from +X
//!   towards +Y.
//! - **Tempo**: con `day_length_minutes` > 0 l'ora avanza col tempo del gioco
//!   (fermo quando il gioco è in pausa, quindi anche nell'editor fuori da Play).
//! - **Meteo**: un preset ([`Weather`]) decide copertura delle nuvole e nebbia
//!   in più; cambiare preset sfuma in `weather_transition` secondi.
//! - **Strato**: il cielo non scrive nelle [`RenderSettings`] della scena. Ne
//!   calcola uno strato ([`SkyLayer`]) che si mette sopra le impostazioni
//!   risolte di ogni camera ([`layered`]): cielo fisico acceso, nuvole e
//!   nebbia d'altezza col meteo; il resto (forma delle nuvole, colori,
//!   post-processing) resta quello delle Render Settings.
//! - **Esposizione**: con `auto_exposure` (acceso di default) l'esposizione
//!   segue il sole come farebbe un fotografo: da esterno di giorno, più aperta
//!   al tramonto e di notte, un po' più aperta col cielo coperto. Senza, vale
//!   quella delle Render Settings.

use std::borrow::Cow;

use bevy::light::DirectionalLight;
use bevy::prelude::*;

use crate::axes::{FORWARD, RIGHT, UP, look};
use crate::settings::{ExposureMode, RenderInternal, RenderSettings, SkyMode};

/// Il cielo del livello: ora del giorno, posizione del sole e meteo. Uno per
/// livello; se ce ne sono di più vale il primo.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct Sky {
    /// Ora del giorno, da 0 a 24 (14,5 = le due e mezza del pomeriggio).
    pub time_of_day: f32,
    /// Quanti minuti reali dura un giorno intero mentre si gioca (0 = l'ora
    /// resta ferma).
    pub day_length_minutes: f32,
    /// Latitudine del luogo, in gradi (positiva a nord): quanto sale il sole.
    pub latitude: f32,
    /// Giorno dell'anno, da 1 a 365: d'estate il sole sale di più.
    pub day_of_year: f32,
    /// Where north is, in degrees around the vertical axis: 0 = +X (forward),
    /// 90 = +Y (right).
    pub north: f32,
    /// Luce del sole alto nel cielo, in lux.
    pub sun_illuminance: f32,
    /// Il tempo che fa.
    pub weather: Weather,
    /// Quanti secondi servono per passare da un meteo all'altro.
    pub weather_transition: f32,
    /// L'esposizione segue il sole (giorno, tramonto, notte) invece di
    /// quella delle Render Settings.
    #[reflect(default = "default_true")]
    pub auto_exposure: bool,
}

fn default_true() -> bool {
    true
}

impl Default for Sky {
    fn default() -> Self {
        Self {
            time_of_day: 14.0,
            day_length_minutes: 0.0,
            // Le Canarie.
            latitude: 28.0,
            day_of_year: 172.0,
            north: 0.0,
            sun_illuminance: 100_000.0,
            weather: Weather::PartlyCloudy,
            weather_transition: 10.0,
            auto_exposure: true,
        }
    }
}

/// I preset del meteo.
#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum Weather {
    /// Sereno: niente nuvole.
    Clear,
    /// Qualche cumulo.
    #[default]
    PartlyCloudy,
    /// Nuvoloso: metà cielo coperto.
    Cloudy,
    /// Coperto: quasi tutto il cielo, luce piatta.
    Overcast,
    /// Nebbia bassa sotto un cielo nuvoloso.
    Foggy,
}

/// I valori che il meteo decide, quelli che sfumano da un preset all'altro.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct WeatherValues {
    /// Copertura delle nuvole (0 = sereno).
    pub cloud_coverage: f32,
    /// Densità della nebbia d'altezza in più rispetto alla scena.
    pub fog_density: f32,
}

impl Weather {
    pub fn values(self) -> WeatherValues {
        let (cloud_coverage, fog_density) = match self {
            Self::Clear => (0.0, 0.0),
            Self::PartlyCloudy => (0.3, 0.0),
            Self::Cloudy => (0.55, 0.0),
            Self::Overcast => (0.92, 0.004),
            Self::Foggy => (0.6, 0.06),
        };
        WeatherValues { cloud_coverage, fog_density }
    }
}

impl WeatherValues {
    fn lerp(self, to: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            cloud_coverage: self.cloud_coverage + (to.cloud_coverage - self.cloud_coverage) * t,
            fog_density: self.fog_density + (to.fog_density - self.fog_density) * t,
        }
    }
}

/// Lo strato del cielo sopra le impostazioni di rendering, calcolato ogni
/// frame dall'entità [`Sky`]; `None` senza cielo nel livello.
#[derive(Resource, Default, Clone, Debug)]
pub struct SkyLayer(pub Option<SkyState>);

/// Quello che il cielo impone alle camere in questo momento.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SkyState {
    pub weather: WeatherValues,
    /// L'esposizione manuale che segue il sole (`None` = quella della scena).
    pub exposure_ev100: Option<f32>,
}

impl From<WeatherValues> for SkyState {
    fn from(weather: WeatherValues) -> Self {
        Self { weather, exposure_ev100: None }
    }
}

/// La transizione del meteo in corso.
#[derive(Default)]
pub(crate) struct Transition {
    from: Option<WeatherValues>,
    to: Option<Weather>,
    elapsed: f32,
    current: Option<WeatherValues>,
}

/// Lo strato che vale per una camera: nessuno per le viste Unlit e Wireframe
/// dell'editor, che spengono apposta nuvole, nebbia ed esposizione.
pub fn layer_for<'a>(layer: &'a SkyLayer, style: Option<&crate::view_style::ViewStyle>) -> &'a SkyLayer {
    static NONE: SkyLayer = SkyLayer(None);
    match style {
        Some(style) if *style != crate::view_style::ViewStyle::Lit => &NONE,
        _ => layer,
    }
}

/// Le impostazioni di una camera con sopra lo strato del cielo. Senza
/// impostazioni né cielo: `None` (la camera resta come l'ha creata il gioco).
pub fn layered<'a>(base: Option<&'a RenderSettings>, layer: &SkyLayer) -> Option<Cow<'a, RenderSettings>> {
    let Some(state) = layer.0 else { return base.map(Cow::Borrowed) };
    let weather = state.weather;
    let mut s = base.cloned().unwrap_or_default();
    if let Some(ev100) = state.exposure_ev100 {
        s.exposure.mode = ExposureMode::Manual;
        s.exposure.ev100 = ev100;
    }
    s.sky.mode = SkyMode::Atmosphere;
    s.clouds.enabled = weather.cloud_coverage > 0.01;
    s.clouds.coverage = weather.cloud_coverage;
    if weather.fog_density > 0.0001 {
        let base_density = if s.height_fog.enabled { s.height_fog.density } else { 0.0 };
        s.height_fog.enabled = true;
        s.height_fog.density = base_density + weather.fog_density;
    }
    Some(Cow::Owned(s))
}

/// Towards the sun, in the world: +Z up, north along +X turned by `north`
/// degrees, east on its right (+Y).
pub fn sun_direction(sky: &Sky) -> Vec3 {
    let latitude = sky.latitude.clamp(-90.0, 90.0).to_radians();
    // Declinazione del sole: −23,44° al solstizio d'inverno (21 dicembre).
    let declination = (-23.44f32).to_radians() * (std::f32::consts::TAU * (sky.day_of_year + 10.0) / 365.0).cos();
    // Angolo orario: 15° all'ora, zero a mezzogiorno.
    let hour_angle = ((sky.time_of_day.rem_euclid(24.0) - 12.0) * 15.0).to_radians();
    let sin_elevation = latitude.sin() * declination.sin() + latitude.cos() * declination.cos() * hour_angle.cos();
    let elevation = sin_elevation.clamp(-1.0, 1.0).asin();
    // The azimuth, from north towards east.
    let azimuth = (-hour_angle.sin()).atan2(declination.tan() * latitude.cos() - latitude.sin() * hour_angle.cos());
    let rotation = Quat::from_rotation_z(sky.north.to_radians());
    let north = rotation * FORWARD;
    let east = rotation * RIGHT;
    (north * elevation.cos() * azimuth.cos() + east * elevation.cos() * azimuth.sin() + UP * elevation.sin()).normalize()
}

/// Quanto del sole resta acceso: pieno sopra l'orizzonte, spento poco sotto
/// (l'atmosfera già lo arrossa e lo scurisce al tramonto).
pub fn sun_visibility(direction: Vec3) -> f32 {
    let t = ((direction.z + 0.02) / 0.06).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// L'esposizione (EV100) per il sole in `direction`: 14,5 col sole alto a
/// 100 000 lux (la regola del "sunny 16"), 11 sull'orizzonte, 5 a notte
/// fonda; un sole più debole o le nuvole aprono un po'.
pub fn daylight_ev100(direction: Vec3, sun_illuminance: f32, cloud_coverage: f32) -> f32 {
    const CURVE: [(f32, f32); 5] = [(-12.0, 5.0), (-6.0, 8.0), (0.0, 11.0), (15.0, 14.0), (35.0, 14.5)];
    let elevation = direction.z.clamp(-1.0, 1.0).asin().to_degrees();
    let mut ev = CURVE[0].1;
    for pair in CURVE.windows(2) {
        let ((a, ev_a), (b, ev_b)) = (pair[0], pair[1]);
        if elevation >= a {
            ev = if elevation >= b { ev_b } else { ev_a + (ev_b - ev_a) * (elevation - a) / (b - a) };
        }
    }
    ev + (sun_illuminance.max(1.0) / 100_000.0).log2() - cloud_coverage.clamp(0.0, 1.0)
}

pub struct SkyPlugin;

impl Plugin for SkyPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Sky>()
            .init_resource::<SkyLayer>()
            .add_systems(PostUpdate, (advance_time, update_sky).chain().before(TransformSystems::Propagate));
    }
}

/// Con un giorno di durata finita, l'ora avanza col tempo del gioco.
fn advance_time(time: Res<Time<Virtual>>, mut skies: Query<&mut Sky>) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    for mut sky in &mut skies {
        if sky.day_length_minutes > 0.0 {
            let hours = dt / (sky.day_length_minutes * 60.0) * 24.0;
            sky.time_of_day = (sky.time_of_day + hours).rem_euclid(24.0);
        }
    }
}

/// Il sole e lo strato del meteo dal cielo del livello.
#[allow(clippy::type_complexity)]
pub(crate) fn update_sky(
    time: Res<Time<Virtual>>,
    skies: Query<(Entity, &Sky)>,
    mut lights: Query<(Entity, &mut DirectionalLight, &mut Transform), Without<RenderInternal>>,
    mut layer: ResMut<SkyLayer>,
    mut transition: Local<Transition>,
    mut sun: Local<Option<Entity>>,
) {
    let Some((_, sky)) = skies.iter().min_by_key(|(entity, _)| *entity) else {
        if layer.0.is_some() {
            layer.0 = None;
        }
        *transition = Transition::default();
        *sun = None;
        return;
    };

    // Il meteo: dal valore di adesso al preset nuovo. Fermo il gioco (editor
    // fuori da Play) il cambio è immediato.
    if transition.to != Some(sky.weather) {
        transition.from = transition.current;
        transition.to = Some(sky.weather);
        transition.elapsed = 0.0;
    }
    transition.elapsed += time.delta_secs();
    let target = sky.weather.values();
    let instant = time.is_paused() || sky.weather_transition <= 0.0;
    let current = match transition.from {
        Some(from) if !instant => from.lerp(target, transition.elapsed / sky.weather_transition),
        _ => target,
    };
    transition.current = Some(current);
    let direction = sun_direction(sky);
    let state = SkyState {
        weather: current,
        exposure_ev100: sky.auto_exposure.then(|| daylight_ev100(direction, sky.sun_illuminance, current.cloud_coverage)),
    };
    if layer.0 != Some(state) {
        layer.0 = Some(state);
    }

    // Il sole: quello già scelto, o la luce direzionale più intensa.
    if sun.is_none_or(|entity| lights.get(entity).is_err()) {
        *sun = lights.iter().max_by(|a, b| a.1.illuminance.total_cmp(&b.1.illuminance)).map(|(entity, ..)| entity);
    }
    let Some(entity) = *sun else { return };
    let Ok((_, mut light, mut transform)) = lights.get_mut(entity) else { return };
    // The light looks away from the sun, downwards.
    let rotation = look(-direction);
    if transform.rotation.angle_between(rotation) > 1e-5 {
        transform.rotation = rotation;
    }
    let illuminance = sky.sun_illuminance.max(0.0) * sun_visibility(direction);
    if (light.illuminance - illuminance).abs() > 1e-3 {
        light.illuminance = illuminance;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::axes::DOWN;

    #[test]
    fn at_noon_in_summer_in_the_canaries_the_sun_is_high_in_the_south() {
        let sky = Sky { time_of_day: 12.0, day_of_year: 172.0, latitude: 28.0, ..default() };
        let d = sun_direction(&sky);
        // 90° − 28° + 23.44° ≈ 85° high, towards the south (−X).
        assert!((d.z.asin().to_degrees() - 85.4).abs() < 0.5, "{d}");
        assert!(d.x <= 1e-3, "{d}");
    }

    #[test]
    fn the_sun_rises_in_the_east_and_sets_in_the_west() {
        let morning = sun_direction(&Sky { time_of_day: 7.0, ..default() });
        let evening = sun_direction(&Sky { time_of_day: 17.0, ..default() });
        assert!(morning.y > 0.5 && evening.y < -0.5, "{morning} {evening}");
        let night = sun_direction(&Sky { time_of_day: 0.0, ..default() });
        assert!(night.z < 0.0);
        assert_eq!(sun_visibility(night), 0.0);
        assert_eq!(sun_visibility(UP), 1.0);
    }

    #[test]
    fn north_turns_the_path_of_the_sun() {
        let sky = Sky { time_of_day: 7.0, ..default() };
        let turned = Sky { north: 90.0, ..sky.clone() };
        let a = sun_direction(&sky);
        let b = sun_direction(&turned);
        assert!((a.z - b.z).abs() < 1e-5);
        // North on the right: what rose on the right now rises behind.
        assert!(b.distance(Vec3::new(-a.y, a.x, a.z)) < 1e-4, "{a} {b}");
    }

    #[test]
    fn lo_strato_accende_cielo_nuvole_e_nebbia_senza_toccare_il_resto() {
        let mut base = RenderSettings::default();
        base.clouds.bottom_altitude = 2222.0;
        base.bloom.enabled = true;
        let layer = SkyLayer(Some(Weather::Foggy.values().into()));
        let s = layered(Some(&base), &layer).unwrap();
        assert_eq!(s.sky.mode, SkyMode::Atmosphere);
        assert!(s.clouds.enabled && s.height_fog.enabled);
        assert_eq!(s.clouds.bottom_altitude, 2222.0);
        assert!(s.bloom.enabled);
        // Sereno: niente nuvole; senza cielo le impostazioni passano come sono.
        let clear = layered(Some(&base), &SkyLayer(Some(Weather::Clear.values().into()))).unwrap();
        assert!(!clear.clouds.enabled && !clear.height_fog.enabled);
        assert!(matches!(layered(Some(&base), &SkyLayer(None)), Some(Cow::Borrowed(_))));
        assert!(layered(None, &SkyLayer(None)).is_none());
        assert!(layered(None, &layer).is_some(), "the sky alone is enough");
        assert_eq!(s.exposure, base.exposure, "without automatic exposure the scene's exposure stays");
        let auto = SkyLayer(Some(SkyState { weather: Weather::Clear.values(), exposure_ev100: Some(14.0) }));
        let s = layered(Some(&base), &auto).unwrap();
        assert_eq!((s.exposure.mode, s.exposure.ev100), (ExposureMode::Manual, 14.0));
    }

    #[test]
    fn l_esposizione_segue_il_sole() {
        let noon = daylight_ev100(UP, 100_000.0, 0.0);
        let sunset = daylight_ev100(Vec3::new(1.0, 0.0, 0.0), 100_000.0, 0.0);
        let night = daylight_ev100(DOWN, 100_000.0, 0.0);
        assert!((noon - 14.5).abs() < 1e-4 && (sunset - 11.0).abs() < 1e-4 && (night - 5.0).abs() < 1e-4);
        assert!(daylight_ev100(UP, 50_000.0, 0.0) < noon);
        assert!(daylight_ev100(UP, 100_000.0, 1.0) < noon);
    }

    #[test]
    fn i_sistemi_hanno_accessi_compatibili() {
        let mut world = World::new();
        let mut system = IntoSystem::into_system(update_sky);
        system.initialize(&mut world);
        let mut world = World::new();
        let mut system = IntoSystem::into_system(advance_time);
        system.initialize(&mut world);
    }
}
