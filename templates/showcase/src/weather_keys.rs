//! The weather at the press of a key, in the levels with a Sky.
//!
//! During Play the number keys change the weather with the Sky's transition, and
//! Backspace gives it back to the level. Gameplay code changes the weather this way,
//! through [`WeatherControl`]: nothing is saved in the level.

use bevy::prelude::*;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::renderer::sky::Sky;
use oxide_runtime::renderer::weather::WeatherControl;

/// The presets on the number keys, 1 to 0.
const PRESETS: [(KeyCode, &str); 10] = [
    (KeyCode::Digit1, "clear"),
    (KeyCode::Digit2, "partly_cloudy"),
    (KeyCode::Digit3, "overcast"),
    (KeyCode::Digit4, "foggy"),
    (KeyCode::Digit5, "light_rain"),
    (KeyCode::Digit6, "rain"),
    (KeyCode::Digit7, "thunderstorm"),
    (KeyCode::Digit8, "snow"),
    (KeyCode::Digit9, "blizzard"),
    (KeyCode::Digit0, "dust_storm"),
];

pub fn plugin(app: &mut App) {
    app.add_systems(Update, change_weather.in_set(GameplaySystems).run_if(game_running));
}

fn change_weather(keys: Res<ButtonInput<KeyCode>>, skies: Query<&Sky>, mut control: ResMut<WeatherControl>) {
    let Some(sky) = skies.iter().next() else { return };
    if let Some((_, preset)) = PRESETS.iter().find(|(key, _)| keys.just_pressed(*key)) {
        control.preset = Some((format!("engine://weather/{preset}"), sky.weather_transition));
    } else if keys.just_pressed(KeyCode::Backspace) {
        control.preset = None;
    }
}
