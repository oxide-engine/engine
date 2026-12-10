//! Impostazioni di rendering di una scena: post-processing, cielo e nebbia.
//!
//! [`RenderSettings`] è un componente di dati semplici, salvato nella scena e
//! modificabile dall'editor (pannello Render Settings, Details, control API):
//! - su una camera vale per quella camera;
//! - su un'entità senza camera (di solito chiamata "Render Settings") vale per
//!   tutte le camere 3D che non hanno le loro, come un volume di
//!   post-processing globale di Unreal.
//!
//! [`RenderSettingsPlugin`] lo traduce nei componenti di Bevy (`Tonemapping`,
//! `Exposure`/`AutoExposure`, `Bloom`, SSAO, TAA/SMAA/FXAA, `ColorGrading`,
//! `DistanceFog`, `VolumetricFog`, `AtmosphereSettings`) solo quando cambia.
//! Le camere senza impostazioni (né proprie né globali) restano come il gioco
//! le ha create. Tutto funziona con il percorso deferred, Facet e Patina.
//!
//! Il cielo fisico usa l'`Atmosphere` di Bevy: un'entità interna (pianeta)
//! creata qui, e come sole la `DirectionalLight` più intensa della scena, a cui
//! si aggiungono il disco (`SunDisk`) e, con la nebbia volumetrica, la
//! `VolumetricLight`. Le scatole di nebbia volumetrica sono entità con
//! `FogVolume`, salvate nella scena. La nebbia d'altezza volumetrica
//! ([`HeightFogSettings`]) è un pass di Oxide: [`crate::height_fog`].
//! Profondità di campo, motion blur, effetti di lente, riflessi in screen
//! space e contact shadows stanno in [`post`].

use bevy::anti_alias::fxaa::Fxaa;
use bevy::anti_alias::smaa::Smaa;
use bevy::anti_alias::taa::TemporalAntiAliasing;
use bevy::camera::{Exposure, Hdr};
use bevy::core_pipeline::prepass::DeferredPrepass;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::light::atmosphere::ScatteringMedium;
use bevy::light::{Atmosphere, AtmosphereEnvironmentMapLight, SunDisk, VolumetricFog, VolumetricLight};
use bevy::pbr::{AtmosphereSettings, DistanceFog, FogFalloff, ScreenSpaceAmbientOcclusion, ScreenSpaceAmbientOcclusionQualityLevel};
use bevy::post_process::auto_exposure::{AutoExposure, AutoExposurePlugin};
use bevy::post_process::bloom::{Bloom, BloomCompositeMode, BloomPrefilter};
use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_component::ExtractComponent;
use bevy::render::view::{ColorGrading, Msaa};

mod post;
pub use post::*;

/// Le entità create dal renderer per conto della scena (pianeta
/// dell'atmosfera): non sono del gioco, il runtime le nasconde all'editor e
/// non le salva. Sulle camere vale anche nel renderer: i visualizer del
/// viewport le saltano.
#[derive(Component, Clone, Default, ExtractComponent)]
#[extract_component_filter(With<Camera>)]
#[extract_app(RenderApp)]
pub struct RenderInternal;

/// Una camera interna che riprende la scena (bake delle probe): vede il
/// cielo fisico, la nebbia d'altezza e le nuvole delle impostazioni globali,
/// ma niente post-processing. Va insieme a [`RenderInternal`].
#[derive(Component, Clone, Default)]
pub struct SceneCapture;

#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct RenderSettings {
    pub tonemapping: Tonemapping,
    pub exposure: ExposureSettings,
    pub bloom: BloomSettings,
    pub ambient_occlusion: AmbientOcclusionSettings,
    pub anti_aliasing: AntiAliasing,
    pub color_grading: ColorGradingSettings,
    pub sky: SkySettings,
    pub fog: FogSettings,
    pub volumetric_fog: VolumetricFogSettings,
    /// Le scene salvate prima della nebbia d'altezza non la hanno.
    #[reflect(default)]
    pub height_fog: HeightFogSettings,
    /// Le scene salvate prima delle nuvole non le hanno.
    #[reflect(default)]
    pub clouds: CloudsSettings,
    pub global_illumination: GlobalIlluminationSettings,
    // Effetti di lente e di schermo (`post`): le scene salvate prima non li hanno.
    #[reflect(default)]
    pub depth_of_field: DepthOfFieldSettings,
    #[reflect(default)]
    pub motion_blur: MotionBlurSettings,
    #[reflect(default)]
    pub chromatic_aberration: ChromaticAberrationSettings,
    #[reflect(default)]
    pub vignette: VignetteSettings,
    #[reflect(default)]
    pub lens_distortion: LensDistortionSettings,
    #[reflect(default)]
    pub film_grain: FilmGrainSettings,
    /// Scenes saved before lens flares do not have it.
    #[reflect(default)]
    pub lens_flare: LensFlareSettings,
    #[reflect(default)]
    pub screen_space_reflections: ScreenSpaceReflectionsSettings,
    #[reflect(default)]
    pub contact_shadows: ContactShadowsSettings,
}

/// L'antialiasing di una camera al posto di quello delle [`RenderSettings`]:
/// la vista dell'editor sceglie il suo senza toccare la scena.
#[derive(Component, Clone, Copy, PartialEq, Debug)]
pub struct ViewAntiAliasing(pub AntiAliasing);

/// Chi decide se la camera usa Patina.
#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum GlobalIlluminationMode {
    /// Come l'ha creata il gioco; se ha Patina, la qualità sotto vale.
    #[default]
    Game,
    /// Niente Patina: la luce ambiente di Bevy.
    Off,
    /// Patina accesa con la qualità sotto.
    Patina,
}

/// Illuminazione globale (Patina) e i suoi livelli di scalabilità.
#[derive(Reflect, Clone, PartialEq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub struct GlobalIlluminationSettings {
    pub mode: GlobalIlluminationMode,
    pub quality: crate::patina::PatinaQuality,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            tonemapping: Tonemapping::TonyMcMapface,
            exposure: ExposureSettings::default(),
            bloom: BloomSettings::default(),
            ambient_occlusion: AmbientOcclusionSettings::default(),
            anti_aliasing: AntiAliasing::Smaa,
            color_grading: ColorGradingSettings::default(),
            sky: SkySettings::default(),
            fog: FogSettings::default(),
            volumetric_fog: VolumetricFogSettings::default(),
            height_fog: HeightFogSettings::default(),
            clouds: CloudsSettings::default(),
            global_illumination: GlobalIlluminationSettings::default(),
            depth_of_field: DepthOfFieldSettings::default(),
            motion_blur: MotionBlurSettings::default(),
            chromatic_aberration: ChromaticAberrationSettings::default(),
            vignette: VignetteSettings::default(),
            lens_distortion: LensDistortionSettings::default(),
            film_grain: FilmGrainSettings::default(),
            lens_flare: LensFlareSettings::default(),
            screen_space_reflections: ScreenSpaceReflectionsSettings::default(),
            contact_shadows: ContactShadowsSettings::default(),
        }
    }
}

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum ExposureMode {
    #[default]
    Manual,
    /// Adattamento automatico all'istogramma della luminanza (`AutoExposure`).
    Auto,
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct ExposureSettings {
    pub mode: ExposureMode,
    /// EV100 manuale (9,7 è il default di Bevy; 15 per il sole diretto).
    pub ev100: f32,
    /// Intervallo dell'esposizione automatica, in EV.
    pub auto_min_ev: f32,
    pub auto_max_ev: f32,
    /// Velocità di adattamento (EV al secondo) verso il chiaro e verso lo scuro.
    pub auto_speed_brighten: f32,
    pub auto_speed_darken: f32,
}

impl Default for ExposureSettings {
    fn default() -> Self {
        Self {
            mode: ExposureMode::Manual,
            ev100: Exposure::default().ev100,
            auto_min_ev: -8.0,
            auto_max_ev: 8.0,
            auto_speed_brighten: 3.0,
            auto_speed_darken: 1.0,
        }
    }
}

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum BloomMode {
    #[default]
    EnergyConserving,
    Additive,
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct BloomSettings {
    pub enabled: bool,
    pub intensity: f32,
    pub low_frequency_boost: f32,
    /// Soglia di luminanza sotto cui i pixel non contribuiscono (0 = tutti).
    pub threshold: f32,
    pub threshold_softness: f32,
    pub mode: BloomMode,
}

impl Default for BloomSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: Bloom::NATURAL.intensity,
            low_frequency_boost: Bloom::NATURAL.low_frequency_boost,
            threshold: 0.0,
            threshold_softness: 0.0,
            mode: BloomMode::EnergyConserving,
        }
    }
}

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum AmbientOcclusionQuality {
    Low,
    Medium,
    #[default]
    High,
    Ultra,
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct AmbientOcclusionSettings {
    pub enabled: bool,
    pub quality: AmbientOcclusionQuality,
    /// Distanza massima dei campioni, in metri.
    pub radius: f32,
    /// Spessore stimato degli oggetti, in metri.
    pub thickness: f32,
}

impl Default for AmbientOcclusionSettings {
    fn default() -> Self {
        let bevy = ScreenSpaceAmbientOcclusion::default();
        Self { enabled: false, quality: AmbientOcclusionQuality::High, radius: bevy.radius, thickness: bevy.constant_object_thickness }
    }
}

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum AntiAliasing {
    None,
    Fxaa,
    #[default]
    Smaa,
    /// Temporale: usa i motion vector (anche quelli di Facet).
    Taa,
}

/// Correzione colore, come `ColorGrading` di Bevy (che non si può salvare:
/// ha un `Range`). I valori di default non cambiano l'immagine.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct ColorGradingSettings {
    /// Esposizione in EV aggiunta dopo quella della camera.
    pub exposure: f32,
    /// Bilanciamento del bianco: caldo/freddo e verde/magenta.
    pub temperature: f32,
    pub tint: f32,
    /// Rotazione della tinta, in radianti.
    pub hue: f32,
    /// Saturazione dopo il tonemapping.
    pub post_saturation: f32,
    pub shadows: GradingSection,
    pub midtones: GradingSection,
    pub highlights: GradingSection,
}

impl Default for ColorGradingSettings {
    fn default() -> Self {
        Self {
            exposure: 0.0,
            temperature: 0.0,
            tint: 0.0,
            hue: 0.0,
            post_saturation: 1.0,
            shadows: GradingSection::default(),
            midtones: GradingSection::default(),
            highlights: GradingSection::default(),
        }
    }
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct GradingSection {
    pub saturation: f32,
    pub contrast: f32,
    pub gamma: f32,
    pub gain: f32,
    pub lift: f32,
}

impl Default for GradingSection {
    fn default() -> Self {
        Self { saturation: 1.0, contrast: 1.0, gamma: 1.0, gain: 1.0, lift: 0.0 }
    }
}

impl ColorGradingSettings {
    fn to_bevy(&self) -> ColorGrading {
        let section = |s: &GradingSection| bevy::render::view::ColorGradingSection {
            saturation: s.saturation,
            contrast: s.contrast,
            gamma: s.gamma,
            gain: s.gain,
            lift: s.lift,
        };
        let mut grading = ColorGrading {
            shadows: section(&self.shadows),
            midtones: section(&self.midtones),
            highlights: section(&self.highlights),
            ..default()
        };
        grading.global.exposure = self.exposure;
        grading.global.temperature = self.temperature;
        grading.global.tint = self.tint;
        grading.global.hue = self.hue;
        grading.global.post_saturation = self.post_saturation;
        grading
    }
}

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum SkyMode {
    /// Il colore di sfondo della camera.
    #[default]
    None,
    /// Cielo fisico (`Atmosphere` di Bevy) illuminato dal sole della scena.
    Atmosphere,
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct SkySettings {
    pub mode: SkyMode,
    /// Colore medio del suolo, per la diffusione multipla.
    pub ground_albedo: Color,
    /// Dimensione apparente del disco del sole, in gradi (0 = niente disco).
    pub sun_disk_degrees: f32,
    pub sun_disk_intensity: f32,
    /// Luce ambiente e riflessi dal cielo (mappa d'ambiente generata).
    pub environment_lighting: bool,
    pub environment_intensity: f32,
}

impl Default for SkySettings {
    fn default() -> Self {
        Self {
            mode: SkyMode::None,
            ground_albedo: Color::linear_rgb(0.3, 0.3, 0.3),
            sun_disk_degrees: 0.53,
            sun_disk_intensity: 1.0,
            environment_lighting: true,
            environment_intensity: 1.0,
        }
    }
}

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum FogFalloffMode {
    Linear,
    #[default]
    Exponential,
    ExponentialSquared,
    /// Estinzione e diffusione separate, dalla visibilità (alla Koschmieder).
    Atmospheric,
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct FogSettings {
    pub enabled: bool,
    pub color: Color,
    /// Colore della nebbia guardando verso il sole, e quanto è concentrato.
    pub sun_color: Color,
    pub sun_exponent: f32,
    pub falloff: FogFalloffMode,
    /// `Linear`: dove comincia e dove è piena, in metri.
    pub start: f32,
    pub end: f32,
    /// `Exponential` e `ExponentialSquared`.
    pub density: f32,
    /// `Atmospheric`: distanza a cui un oggetto si confonde col cielo, in metri.
    pub visibility: f32,
}

impl Default for FogSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            color: Color::srgb(0.6, 0.65, 0.72),
            sun_color: Color::srgb(1.0, 0.92, 0.75),
            sun_exponent: 8.0,
            falloff: FogFalloffMode::Exponential,
            start: 10.0,
            end: 200.0,
            density: 0.02,
            visibility: 300.0,
        }
    }
}

#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct VolumetricFogSettings {
    /// Nebbia volumetrica nelle entità con `FogVolume`, illuminata dal sole.
    pub enabled: bool,
    pub ambient_color: Color,
    pub ambient_intensity: f32,
    pub step_count: u32,
    pub jitter: f32,
}

impl Default for VolumetricFogSettings {
    fn default() -> Self {
        let bevy = VolumetricFog::default();
        Self {
            enabled: false,
            ambient_color: bevy.ambient_color,
            ambient_intensity: bevy.ambient_intensity,
            step_count: bevy.step_count,
            jitter: bevy.jitter,
        }
    }
}

/// Nebbia d'altezza volumetrica, come l'Exponential Height Fog di Unreal:
/// densa in basso, sempre più rada salendo, illuminata dal sole con le sue
/// ombre (i raggi di luce fra gli alberi) e dal cielo.
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct HeightFogSettings {
    pub enabled: bool,
    /// Densità alla quota di base: quanta luce si perde per metro.
    pub density: f32,
    /// Quota a cui la densità vale `density`, in metri.
    pub base_height: f32,
    /// Quanto in fretta la nebbia si dirada salendo (1/m): con 0,2 la densità
    /// si dimezza ogni 3,5 m.
    pub falloff: f32,
    /// Colore della nebbia (quanto diffonde la luce che riceve).
    pub color: Color,
    /// Luce del cielo sulla nebbia: colore e illuminamento in lux.
    pub ambient_color: Color,
    pub ambient_intensity: f32,
    /// Moltiplica la luce del sole nella nebbia.
    pub sun_intensity: f32,
    /// Moltiplica la luce delle luci puntiformi e spot nella nebbia (0 = spente).
    #[reflect(default = "one")]
    pub local_lights_intensity: f32,
    /// Quanto la luce prosegue in avanti (0 uniforme, verso 1 alone attorno al sole).
    pub anisotropy: f32,
    /// Samples along each ray near the camera, up to where the sun shadows
    /// end (past them the fog goes on analytically to the surface): more
    /// means less noise and more cost.
    pub steps: u32,
}

impl Default for HeightFogSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            density: 0.02,
            base_height: 0.0,
            falloff: 0.2,
            color: Color::srgb(0.85, 0.88, 0.92),
            ambient_color: Color::srgb(0.55, 0.65, 0.8),
            ambient_intensity: 4000.0,
            sun_intensity: 1.0,
            local_lights_intensity: 1.0,
            anisotropy: 0.2,
            steps: 32,
        }
    }
}

/// Nuvole volumetriche, come le Volumetric Clouds di Unreal: uno strato fra
/// due quote che segue la curvatura della Terra, illuminato dal sole e dal
/// cielo, mosso dal vento (pass di Oxide, `clouds.rs`).
#[derive(Reflect, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct CloudsSettings {
    pub enabled: bool,
    /// Quanto cielo coprono (0 sereno, 1 coperto).
    pub coverage: f32,
    /// Quanto sono dense: quanta luce si perde per metro dentro una nuvola.
    pub density: f32,
    /// Quota della base delle nuvole, in metri.
    pub bottom_altitude: f32,
    /// Spessore dello strato, in metri.
    pub thickness: f32,
    /// Colore delle nuvole (quanto diffondono la luce).
    pub color: Color,
    /// Moltiplica la luce del sole nelle nuvole.
    pub sun_intensity: f32,
    /// Quanta luce del sole rimbalza dentro le nuvole: le schiarisce di lato e
    /// sotto (0 = solo diffusione singola, scure).
    #[reflect(default = "multiple_scattering")]
    pub multiple_scattering: f32,
    /// Quanto le nuvole oscurano il sole a terra (0 = niente ombre). Solo
    /// sulle camere deferred.
    #[reflect(default = "one")]
    pub shadow_strength: f32,
    /// Luce del cielo sulle nuvole: colore e intensità in frazione del sole.
    #[reflect(default = "sky_blue")]
    pub ambient_color: Color,
    pub ambient_intensity: f32,
    /// Direzione del vento sul piano (X, Z) e velocità in m/s.
    pub wind_direction: Vec2,
    pub wind_speed: f32,
    /// Grandezza delle forme grandi, in metri (quanto è largo un motivo del rumore).
    pub shape_size: f32,
    /// Grandezza dei dettagli sui bordi, in metri.
    pub detail_size: f32,
    /// Quanto i dettagli erodono i bordi (0..1).
    pub detail_strength: f32,
    /// Fin dove si vedono, in metri dalla camera.
    pub distance: f32,
    /// Campioni lungo ogni raggio: più sono, meno rumore e più costo.
    pub steps: u32,
}

impl CloudsSettings {
    /// La frazione media della luce del sole che passa le nuvole, per chi non
    /// legge la mappa d'ombra (il GI di Patina): il cielo coperto per
    /// `coverage`, con nuvole tanto più opache quanto più dense e spesse.
    pub fn average_sun_transmittance(&self) -> f32 {
        if !self.enabled {
            return 1.0;
        }
        // Un raggio attraversa in media un terzo dello spessore a densità piena.
        let opacity = 1.0 - (-self.density.max(0.0) * self.thickness.max(0.0) / 3.0).exp();
        1.0 - self.coverage.clamp(0.0, 1.0) * opacity * self.shadow_strength.clamp(0.0, 1.0)
    }
}

impl Default for CloudsSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            coverage: 0.35,
            density: 0.03,
            bottom_altitude: 1500.0,
            thickness: 2000.0,
            color: Color::WHITE,
            sun_intensity: 1.0,
            multiple_scattering: 0.6,
            shadow_strength: 1.0,
            ambient_color: sky_blue(),
            ambient_intensity: 0.12,
            wind_direction: Vec2::new(1.0, 0.0),
            wind_speed: 10.0,
            shape_size: 8000.0,
            detail_size: 600.0,
            detail_strength: 0.35,
            distance: 40_000.0,
            steps: 64,
        }
    }
}

fn multiple_scattering() -> f32 {
    0.6
}

fn sky_blue() -> Color {
    Color::srgb(0.62, 0.74, 0.95)
}

fn one() -> f32 {
    1.0
}

/// Le impostazioni già tradotte su una camera (per non rifarlo a ogni frame).
/// Stato interno, in una risorsa e non in componenti: l'editor mostrerebbe
/// componenti non leggibili via BRP.
#[derive(Resource, Default)]
struct Managed {
    /// Impostazioni già tradotte per camera, e se il cielo fisico (quando c'è) era pronto.
    applied: bevy::platform::collections::HashMap<Entity, (RenderSettings, bool)>,
    /// Le camere che disegnano il cielo fisico.
    sky_cameras: Vec<Entity>,
    /// La luce a cui si è dato il disco del sole.
    sun: Option<Entity>,
    /// La luce a cui si è data la `VolumetricLight`.
    volumetric_light: Option<Entity>,
}

/// Il mezzo dell'atmosfera terrestre (Marte vorrebbe una texture di fase
/// della polvere: per ora solo la Terra).
#[derive(Resource)]
struct Media {
    earth: Handle<ScatteringMedium>,
}

pub struct RenderSettingsPlugin;

impl Plugin for RenderSettingsPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<AutoExposurePlugin>() {
            app.add_plugins(AutoExposurePlugin);
        }
        crate::scalability::build(app);
        app.register_type::<RenderSettings>()
            .register_type::<GlobalIlluminationSettings>()
            .register_type::<GlobalIlluminationMode>()
            .init_resource::<Managed>()
            .add_systems(Startup, create_media)
            .add_observer(forget_view_anti_aliasing)
            // Prima il pianeta, poi le camere: la sonda d'ambiente dell'atmosfera
            // senza l'atmosfera già estratta manda in panico Bevy.
            .add_systems(
                PostUpdate,
                (apply_to_scene, apply_to_cameras, apply_to_captures, default_anti_aliasing)
                    .chain()
                    .after(crate::sky::update_sky)
                    .before(TransformSystems::Propagate),
            );
    }
}

/// Le camere [`SceneCapture`] appena create prendono cielo e profondità
/// leggibile (per nebbia d'altezza e nuvole) dalle impostazioni globali.
fn apply_to_captures(
    mut commands: Commands,
    settings: Query<(Entity, &RenderSettings), Without<Camera>>,
    planets: Query<(), (With<Atmosphere>, With<RenderInternal>)>,
    captures: Query<Entity, Added<SceneCapture>>,
    layer: Res<crate::sky::SkyLayer>,
) {
    let Some(s) = crate::sky::layered(global_settings(&settings), &layer) else { return };
    for camera in &captures {
        let mut camera = commands.entity(camera);
        if s.height_fog.enabled || s.clouds.enabled {
            let v = &s.volumetric_fog;
            camera.insert(VolumetricFog {
                ambient_color: v.ambient_color,
                ambient_intensity: v.ambient_intensity,
                step_count: v.step_count.max(1),
                jitter: v.jitter,
            });
        }
        if s.sky.mode == SkyMode::Atmosphere && !planets.is_empty() {
            camera.insert(AtmosphereSettings::default());
        }
    }
}

/// Antialiasing di base per le camere 3D senza [`RenderSettings`] (né proprie
/// né globali). Le camere deferred (Patina, Facet) hanno l'MSAA spento: senza
/// questo i giochi che non mettono le impostazioni nella scena (Sponza, il
/// template) non avrebbero alcun antialiasing. SMAA è il default anche di
/// `RenderSettings`; un antialiasing messo dal gioco stesso viene rispettato.
fn default_anti_aliasing(
    mut commands: Commands,
    settings: Query<(), (With<RenderSettings>, Without<Camera>)>,
    cameras: Query<
        (Entity, Option<&Msaa>, Has<Fxaa>, Has<Smaa>, Has<TemporalAntiAliasing>, Option<Ref<ViewAntiAliasing>>),
        (With<Camera3d>, Without<RenderSettings>, Without<RenderInternal>, Without<crate::patina::surface_cache::PatinaInternal>),
    >,
) {
    if !settings.is_empty() {
        return;
    }
    for (camera, msaa, fxaa, smaa, taa, own) in &cameras {
        if let Some(own) = own {
            if own.is_changed() {
                set_anti_aliasing(&mut commands.entity(camera), own.0);
            }
            continue;
        }
        let msaa_off = msaa.is_none_or(|msaa| *msaa == Msaa::Off);
        if msaa_off && !fxaa && !smaa && !taa {
            commands.entity(camera).insert(Smaa::default());
        }
    }
}

/// Tolta la scelta della vista, l'antialiasing torna quello della scena.
fn forget_view_anti_aliasing(removed: On<Remove<ViewAntiAliasing>>, mut commands: Commands, mut managed: ResMut<Managed>) {
    managed.applied.remove(&removed.entity);
    if let Ok(mut camera) = commands.get_entity(removed.entity) {
        camera.remove::<(Fxaa, Smaa, TemporalAntiAliasing)>();
    }
}

fn set_anti_aliasing(camera: &mut EntityCommands, wanted: AntiAliasing) {
    camera.remove::<(Fxaa, Smaa, TemporalAntiAliasing)>();
    match wanted {
        AntiAliasing::None => {}
        AntiAliasing::Fxaa => {
            camera.insert(Fxaa::default());
        }
        AntiAliasing::Smaa => {
            camera.insert(Smaa::default());
        }
        AntiAliasing::Taa => {
            camera.insert(TemporalAntiAliasing::default());
        }
    }
}

fn create_media(mut commands: Commands, mut media: ResMut<Assets<ScatteringMedium>>) {
    commands.insert_resource(Media { earth: media.add(ScatteringMedium::default()) });
}

/// Le impostazioni globali: la prima entità senza camera, in ordine di id.
fn global_settings<'a>(settings: &'a Query<(Entity, &RenderSettings), Without<Camera>>) -> Option<&'a RenderSettings> {
    settings.iter().min_by_key(|(entity, _)| *entity).map(|(_, s)| s)
}

/// Le camere interne (bake delle probe, cattura delle card) restano fuori:
/// vogliono la luce senza post-processing.
type CameraQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        Option<&'static RenderSettings>,
        Option<&'static Msaa>,
        &'static Camera,
        Option<&'static ViewAntiAliasing>,
        Option<&'static crate::view_style::ViewStyle>,
    ),
    (With<Camera3d>, Without<RenderInternal>, Without<crate::patina::surface_cache::PatinaInternal>),
>;

/// Le impostazioni che valgono per ogni camera 3D: le sue o le globali, con
/// sopra lo strato del cielo del livello ([`crate::sky::layered`]).
fn resolved<'a>(
    settings: &'a Query<(Entity, &RenderSettings), Without<Camera>>,
    cameras: &'a CameraQuery,
    layer: &'a crate::sky::SkyLayer,
) -> impl Iterator<Item = (Entity, Option<RenderSettings>, Option<&'a Msaa>, &'a Camera)> {
    let global = global_settings(settings);
    cameras.iter().map(move |(camera, own, msaa, view, anti_aliasing, style)| {
        let settings = crate::sky::layered(own.or(global), crate::sky::layer_for(layer, style)).map(|s| s.into_owned()).map(|mut settings| {
            if let Some(view) = anti_aliasing {
                settings.anti_aliasing = view.0;
            }
            settings
        });
        (camera, settings, msaa, view)
    })
}

fn apply_to_cameras(
    mut commands: Commands,
    settings: Query<(Entity, &RenderSettings), Without<Camera>>,
    cameras: CameraQuery,
    planets: Query<(), (With<Atmosphere>, With<RenderInternal>)>,
    deferred: Query<(), With<DeferredPrepass>>,
    scalability: Option<Res<crate::scalability::RenderScalability>>,
    layer: Res<crate::sky::SkyLayer>,
    exposures: Query<&Exposure>,
    mut managed: ResMut<Managed>,
) {
    let planet_ready = !planets.is_empty();
    let mut seen = Vec::new();
    let mut sky_cameras = Vec::new();
    for (camera, mut wanted, msaa, view) in resolved(&settings, &cameras, &layer) {
        seen.push(camera);
        // I limiti di `r.*` entrano nello stato confrontato: cambiarli
        // fa riapplicare.
        if let (Some(wanted), Some(scalability)) = (wanted.as_mut(), scalability.as_deref()) {
            scalability.limit_camera(wanted);
        }
        // L'atmosfera solo sulle camere accese. Bevy prende le tabelle del cielo
        // per la luce ambientale dalla prima camera che ne ha: quelle di una
        // camera spenta (quella del gioco, mentre si modifica) non si calcolano
        // mai, e le ombre di tutte le altre restavano nere.
        let sky_ready = planet_ready && view.is_active;
        match wanted {
            None => {
                if managed.applied.remove(&camera).is_some() {
                    clear(&mut commands.entity(camera));
                }
            }
            Some(wanted) => {
                // Accendere o spegnere una camera senza cielo fisico non la tocca.
                // Nuvole e nebbia d'altezza si leggono a ogni frame nell'estrazione:
                // qui conta solo se sono accese, così il meteo che sfuma non fa
                // riapplicare tutta la camera a ogni frame.
                let mut key = wanted.clone();
                key.clouds = CloudsSettings { enabled: key.clouds.enabled, ..default() };
                key.height_fog = HeightFogSettings { enabled: key.height_fog.enabled, ..default() };
                // Lo stesso per l'esposizione manuale, che col cielo segue il
                // sole: cambia solo il componente `Exposure`.
                if key.exposure.mode == ExposureMode::Manual {
                    key.exposure.ev100 = 0.0;
                }
                let state = (key, sky_ready || wanted.sky.mode != SkyMode::Atmosphere);
                if managed.applied.get(&camera) != Some(&state) {
                    apply(&mut commands.entity(camera), &wanted, msaa, sky_ready, deferred.contains(camera));
                    managed.applied.insert(camera, state);
                } else if wanted.exposure.mode == ExposureMode::Manual
                    && exposures.get(camera).is_ok_and(|exposure| (exposure.ev100 - wanted.exposure.ev100).abs() > 1e-4)
                {
                    commands.entity(camera).insert(Exposure { ev100: wanted.exposure.ev100 });
                }
                if sky_ready && wanted.sky.mode == SkyMode::Atmosphere {
                    sky_cameras.push(camera);
                    // Se una camera ha smesso di disegnare il cielo, le altre
                    // potrebbero usare ancora le sue tabelle, ormai ferme:
                    // rimettere il componente le fa scegliere di nuovo.
                    let lost = managed.sky_cameras.iter().any(|old| !is_sky_camera(*old, &settings, &cameras, &layer));
                    if lost && wanted.sky.environment_lighting {
                        commands.entity(camera).insert(environment_light(&wanted));
                    }
                }
            }
        }
    }
    managed.applied.retain(|camera, _| seen.contains(camera));
    managed.sky_cameras = sky_cameras;
}

/// La camera è accesa e usa il cielo fisico.
fn is_sky_camera(
    camera: Entity,
    settings: &Query<(Entity, &RenderSettings), Without<Camera>>,
    cameras: &CameraQuery,
    layer: &crate::sky::SkyLayer,
) -> bool {
    cameras.get(camera).is_ok_and(|(_, own, _, view, _, style)| {
        view.is_active
            && crate::sky::layered(own.or(global_settings(settings)), crate::sky::layer_for(layer, style)).is_some_and(|s| s.sky.mode == SkyMode::Atmosphere)
    })
}

fn environment_light(s: &RenderSettings) -> AtmosphereEnvironmentMapLight {
    AtmosphereEnvironmentMapLight { intensity: s.sky.environment_intensity, ..default() }
}

/// Toglie tutto ciò che [`apply`] può aggiungere (Hdr, Msaa e i prepass restano).
fn clear(camera: &mut EntityCommands) {
    camera.remove::<(Bloom, AutoExposure, ScreenSpaceAmbientOcclusion, Fxaa, Smaa, TemporalAntiAliasing)>();
    camera.remove::<(DistanceFog, VolumetricFog, AtmosphereSettings, AtmosphereEnvironmentMapLight)>();
    camera.insert((Tonemapping::default(), Exposure::default(), ColorGrading::default()));
    post::clear(camera);
}

fn apply(camera: &mut EntityCommands, s: &RenderSettings, msaa: Option<&Msaa>, sky_ready: bool, deferred: bool) {
    clear(camera);
    post::apply(camera, s, deferred);
    let atmosphere = s.sky.mode == SkyMode::Atmosphere;
    let needs_hdr = s.bloom.enabled || s.exposure.mode == ExposureMode::Auto || atmosphere;
    if needs_hdr {
        camera.insert(Hdr);
    }
    // SSAO e TAA vogliono la camera senza MSAA (le deferred lo sono già).
    let needs_no_msaa = s.ambient_occlusion.enabled || s.anti_aliasing == AntiAliasing::Taa;
    if needs_no_msaa && msaa.is_none_or(|m| *m != Msaa::Off) {
        camera.insert(Msaa::Off);
    }
    camera.insert((s.tonemapping, s.color_grading.to_bevy(), Exposure { ev100: s.exposure.ev100 }));
    let quality = s.global_illumination.quality;
    match s.global_illumination.mode {
        GlobalIlluminationMode::Game => {
            camera.entry::<crate::patina::Patina>().and_modify(move |mut patina| patina.quality = quality);
        }
        GlobalIlluminationMode::Off => {
            camera.remove::<crate::patina::Patina>();
        }
        GlobalIlluminationMode::Patina => {
            camera.entry::<crate::patina::Patina>().and_modify(move |mut patina| patina.quality = quality).or_insert(
                crate::patina::Patina { quality, ..default() },
            );
        }
    }
    if s.exposure.mode == ExposureMode::Auto {
        let (min, max) = (s.exposure.auto_min_ev.min(s.exposure.auto_max_ev), s.exposure.auto_max_ev.max(s.exposure.auto_min_ev));
        camera.insert(AutoExposure {
            range: min..=max,
            speed_brighten: s.exposure.auto_speed_brighten,
            speed_darken: s.exposure.auto_speed_darken,
            ..default()
        });
    }
    if s.bloom.enabled {
        camera.insert(Bloom {
            intensity: s.bloom.intensity,
            low_frequency_boost: s.bloom.low_frequency_boost,
            prefilter: BloomPrefilter { threshold: s.bloom.threshold, threshold_softness: s.bloom.threshold_softness },
            composite_mode: match s.bloom.mode {
                BloomMode::EnergyConserving => BloomCompositeMode::EnergyConserving,
                BloomMode::Additive => BloomCompositeMode::Additive,
            },
            ..Bloom::NATURAL
        });
    }
    if s.ambient_occlusion.enabled {
        camera.insert(ScreenSpaceAmbientOcclusion {
            quality_level: match s.ambient_occlusion.quality {
                AmbientOcclusionQuality::Low => ScreenSpaceAmbientOcclusionQualityLevel::Low,
                AmbientOcclusionQuality::Medium => ScreenSpaceAmbientOcclusionQualityLevel::Medium,
                AmbientOcclusionQuality::High => ScreenSpaceAmbientOcclusionQualityLevel::High,
                AmbientOcclusionQuality::Ultra => ScreenSpaceAmbientOcclusionQualityLevel::Ultra,
            },
            radius: s.ambient_occlusion.radius.max(1e-3),
            constant_object_thickness: s.ambient_occlusion.thickness.max(1e-3),
        });
    }
    set_anti_aliasing(camera, s.anti_aliasing);
    if s.fog.enabled {
        let f = &s.fog;
        camera.insert(DistanceFog {
            color: f.color,
            directional_light_color: f.sun_color,
            directional_light_exponent: f.sun_exponent,
            falloff: match f.falloff {
                FogFalloffMode::Linear => FogFalloff::Linear { start: f.start, end: f.end.max(f.start + 1e-3) },
                FogFalloffMode::Exponential => FogFalloff::Exponential { density: f.density.max(0.0) },
                FogFalloffMode::ExponentialSquared => FogFalloff::ExponentialSquared { density: f.density.max(0.0) },
                FogFalloffMode::Atmospheric => FogFalloff::from_visibility_color(f.visibility.max(1e-3), f.color),
            },
        });
    }
    // Nebbia d'altezza e nuvole vogliono la profondità leggibile, che Bevy dà alle
    // camere con `VolumetricFog`; le scatole di nebbia restano spente se la
    // nebbia volumetrica non è accesa (senza `FogVolume` Bevy non disegna).
    if s.volumetric_fog.enabled || s.height_fog.enabled || s.clouds.enabled {
        let v = &s.volumetric_fog;
        camera.insert(VolumetricFog {
            ambient_color: v.ambient_color,
            ambient_intensity: v.ambient_intensity,
            step_count: v.step_count.max(1),
            jitter: v.jitter,
        });
    }
    if atmosphere && sky_ready {
        camera.insert(AtmosphereSettings::default());
        if s.sky.environment_lighting {
            camera.insert(environment_light(s));
        }
    }
}

/// Pianeta dell'atmosfera e sole: dalle impostazioni della prima camera che
/// usa il cielo fisico.
fn apply_to_scene(
    mut commands: Commands,
    settings: Query<(Entity, &RenderSettings), Without<Camera>>,
    cameras: CameraQuery,
    media: Option<Res<Media>>,
    mut planets: Query<(Entity, &mut Atmosphere), With<RenderInternal>>,
    lights: Query<(Entity, &DirectionalLight, Option<&SunDisk>, Has<VolumetricLight>)>,
    layer: Res<crate::sky::SkyLayer>,
    mut managed: ResMut<Managed>,
) {
    let Some(media) = media else { return };
    let wanted: Vec<RenderSettings> = resolved(&settings, &cameras, &layer).filter_map(|(_, s, _, _)| s).collect();
    let sky = wanted.iter().find(|s| s.sky.mode == SkyMode::Atmosphere);
    let volumetric = wanted.iter().any(|s| s.volumetric_fog.enabled);

    // Il pianeta.
    match sky {
        Some(s) => {
            let ground = s.sky.ground_albedo.to_linear();
            let mut wanted = Atmosphere::earth(media.earth.clone());
            wanted.ground_albedo = Vec3::new(ground.red, ground.green, ground.blue);
            match planets.iter_mut().next() {
                Some((_, mut planet)) => {
                    if planet.ground_albedo != wanted.ground_albedo {
                        planet.ground_albedo = wanted.ground_albedo;
                    }
                }
                None => {
                    // Il centro del pianeta sotto l'origine, alla quota del suolo
                    // (y = 0). Bevy lo farebbe da solo col `GlobalTransform` di
                    // default, ma la propagazione del `Transform` lo annullerebbe.
                    let center = Transform::from_xyz(0.0, -wanted.inner_radius, 0.0);
                    commands.spawn((Name::new("Atmosphere"), RenderInternal, wanted, center));
                }
            }
        }
        None => {
            for (entity, _) in &planets {
                commands.entity(entity).despawn();
            }
        }
    }

    // Il sole: la luce direzionale più intensa.
    let sun = lights.iter().max_by(|a, b| a.1.illuminance.total_cmp(&b.1.illuminance)).map(|l| l.0);
    let disk_on = sky.and(sun);
    if managed.sun.is_some() && managed.sun != disk_on {
        if let Some(old) = managed.sun.take()
            && let Ok(mut e) = commands.get_entity(old)
        {
            e.remove::<SunDisk>();
        }
    }
    if let (Some(s), Some(sun)) = (sky, disk_on) {
        let wanted = SunDisk { angular_size: s.sky.sun_disk_degrees.max(0.0).to_radians(), intensity: s.sky.sun_disk_intensity };
        let current = lights.get(sun).ok().and_then(|l| l.2);
        if current.is_none_or(|d| d.angular_size != wanted.angular_size || d.intensity != wanted.intensity) {
            commands.entity(sun).insert(wanted);
        }
        managed.sun = Some(sun);
    }
    // La luce volumetrica: solo quella aggiunta da qui si toglie.
    let volumetric_on = sun.filter(|_| volumetric);
    if managed.volumetric_light != volumetric_on {
        if let Some(old) = managed.volumetric_light.take()
            && let Ok(mut e) = commands.get_entity(old)
        {
            e.remove::<VolumetricLight>();
        }
        // Se il gioco gliel'ha già data, non è nostra e resta.
        if let Some(light) = volumetric_on
            && lights.get(light).is_ok_and(|l| !l.3)
        {
            commands.entity(light).insert(VolumetricLight);
            managed.volumetric_light = Some(light);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_e_uguaglianza() {
        let a = RenderSettings::default();
        let mut b = a.clone();
        assert_eq!(a, b);
        b.bloom.enabled = true;
        assert_ne!(a, b);
    }

    #[test]
    fn la_cattura_della_scena_ha_accessi_compatibili() {
        let mut world = World::new();
        let mut system = IntoSystem::into_system(apply_to_captures);
        system.initialize(&mut world);
    }

    #[test]
    fn le_nuvole_tolgono_al_sole_la_parte_coperta() {
        let mut clouds = CloudsSettings::default();
        assert_eq!(clouds.average_sun_transmittance(), 1.0, "spente non tolgono niente");
        clouds.enabled = true;
        // Cumuli densi e spessi: il sole cala circa della copertura.
        let t = clouds.average_sun_transmittance();
        assert!((t - (1.0 - clouds.coverage)).abs() < 0.02, "{t}");
        clouds.shadow_strength = 0.0;
        assert_eq!(clouds.average_sun_transmittance(), 1.0);
    }
}
