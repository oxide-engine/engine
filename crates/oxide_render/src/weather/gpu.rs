//! `WeatherData`: the weather for the shaders.
//!
//! Bevy's global uniform has time and nothing else, and cannot be extended. The
//! weather values, the surface state and the wind with its gust live in one small
//! uniform buffer, written once per frame in the render world and bound by the passes
//! that read the weather (the surface pass, the far rain) and the materials with Weather
//! nodes.

use bevy::prelude::*;
use bevy::render::render_resource::{Buffer, BufferDescriptor, BufferUsages};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};

use super::{LevelWeather, ViewWeather};

/// Shoreline wetness written by the water system (`oxide_water`) for the
/// deferred surface pass (`weather/surface.wesl`), darkening and smoothing
/// beaches, rocks, banks and boat hulls in a band above the waterline.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct WaterWetness {
    /// Surface height plane: `z_water(x, y) = level + slope.x * x + slope.y * y`.
    pub slope: Vec2,
    pub level: f32,
    /// Height of the wet band above the waterline, metres (0 disables).
    pub band: f32,
}

/// `OxwData` in the shaders (`weather/types.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GpuWeatherData {
    /// rain, snow, dust, thunder.
    pub precipitation: [f32; 4],
    /// cloud coverage, fog, gusts, 1 when there is a Sky.
    pub sky: [f32; 4],
    /// wetness, puddles, snow cover, dust cover.
    pub surface: [f32; 4],
    /// The wind of this moment (m/s, x and y), the gust factor, the level's time in
    /// seconds (wrapped every hour, for precision).
    pub wind: [f32; 4],
    /// Shoreline wetness: slope x, slope y, level at origin, wet band height (m).
    pub shore_wet: [f32; 4],
}

impl GpuWeatherData {
    pub fn from_level(weather: &LevelWeather) -> Self {
        Self::from_level_and_water(weather, None)
    }

    pub fn from_level_and_water(weather: &LevelWeather, water: Option<&WaterWetness>) -> Self {
        let v = &weather.values;
        let s = &weather.surface;
        let shore_wet = water.map_or([0.0; 4], |w| [w.slope.x, w.slope.y, w.level, w.band.max(0.0)]);
        Self {
            precipitation: [v.rain, v.snow, v.dust, v.thunder],
            sky: [v.cloud_coverage, v.fog, v.gusts, f32::from(u8::from(weather.active))],
            surface: [s.wetness, s.puddles, s.snow_cover, s.dust_cover],
            wind: [weather.wind_now[0], weather.wind_now[1], weather.gust, (weather.time % 3600.0) as f32],
            shore_wet,
        }
    }

    /// Whether the surfaces look any different from dry and clean.
    pub fn touches_surfaces(&self) -> bool {
        self.shore_wet[3] > 0.002
            || (self.sky[3] > 0.5 && (self.surface.iter().any(|v| *v > 0.002) || self.precipitation[0] > 0.002))
    }
}

/// The buffer of the render world.
#[derive(Resource)]
pub struct WeatherDataGpu {
    pub buffer: Buffer,
    pub data: GpuWeatherData,
}

#[derive(Resource, Default)]
struct ExtractedWeather(GpuWeatherData);

pub(crate) fn build(app: &mut App) {
    app.init_resource::<WaterWetness>();
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<ExtractedWeather>()
        .add_systems(RenderStartup, init_buffer)
        .add_systems(ExtractSchedule, extract_weather)
        .add_systems(Render, write_buffer.in_set(RenderSystems::PrepareResources));
}

fn init_buffer(mut commands: Commands, device: Res<RenderDevice>) {
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("weather_data"),
        size: size_of::<GpuWeatherData>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    commands.insert_resource(WeatherDataGpu { buffer, data: GpuWeatherData::default() });
}

fn extract_weather(
    weather: Extract<Option<Res<ViewWeather>>>,
    water: Extract<Option<Res<WaterWetness>>>,
    mut extracted: ResMut<ExtractedWeather>,
) {
    extracted.0 = match weather.as_deref() {
        Some(w) => GpuWeatherData::from_level_and_water(w, water.as_deref()),
        None => {
            let mut data = GpuWeatherData::default();
            if let Some(w) = water.as_deref() {
                data.shore_wet = [w.slope.x, w.slope.y, w.level, w.band.max(0.0)];
            }
            data
        }
    };
}

fn write_buffer(extracted: Res<ExtractedWeather>, gpu: Option<ResMut<WeatherDataGpu>>, queue: Res<RenderQueue>) {
    let Some(mut gpu) = gpu else { return };
    gpu.data = extracted.0;
    queue.write_buffer(&gpu.buffer, 0, bytemuck::bytes_of(&gpu.data));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(init_buffer).initialize(&mut World::new());
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_weather).initialize(&mut world);
        IntoSystem::into_system(write_buffer).initialize(&mut World::new());
    }

    #[test]
    fn a_dry_level_does_not_touch_the_surfaces() {
        let mut level = LevelWeather { active: true, ..default() };
        assert!(!GpuWeatherData::from_level(&level).touches_surfaces());
        level.surface.wetness = 0.5;
        assert!(GpuWeatherData::from_level(&level).touches_surfaces());
        level.active = false;
        assert!(!GpuWeatherData::from_level(&level).touches_surfaces());
        let wet = WaterWetness { slope: Vec2::ZERO, level: 0.0, band: 0.45 };
        assert!(GpuWeatherData::from_level_and_water(&level, Some(&wet)).touches_surfaces());
        assert_eq!(size_of::<GpuWeatherData>(), 80);
    }
}
