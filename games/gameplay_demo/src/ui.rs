//! Interfaccia minima: punteggio in alto a sinistra, messaggio di fine partita al centro.

use bevy::prelude::*;

use crate::game::{GamePhase, GameSet, Score};

pub fn plugin(app: &mut App) {
    app.add_systems(Startup, spawn_hud)
        .add_systems(Update, update_hud.in_set(GameSet::Present));
}

#[derive(Component)]
struct ScoreText;

#[derive(Component)]
struct MessageText;

fn spawn_hud(mut commands: Commands) {
    commands.spawn((
        Name::new("HUD Score"),
        ScoreText,
        Text::new(""),
        TextFont::from_font_size(28.0),
        TextColor(Color::srgb(1.0, 0.85, 0.3)),
        Node { position_type: PositionType::Absolute, top: px(16.0), left: px(20.0), ..default() },
    ));
    commands.spawn((
        Name::new("HUD Hint"),
        Text::new("WASD / frecce / levetta: muoviti    R / A: ricomincia"),
        TextFont::from_font_size(16.0),
        TextColor(Color::srgba(1.0, 1.0, 1.0, 0.6)),
        Node { position_type: PositionType::Absolute, bottom: px(14.0), left: px(20.0), ..default() },
    ));
    commands
        .spawn((
            Name::new("HUD Message"),
            Node {
                position_type: PositionType::Absolute,
                width: percent(100.0),
                height: percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
        ))
        .with_child((
            MessageText,
            Text::new(""),
            TextFont::from_font_size(48.0),
            TextColor(Color::WHITE),
            TextLayout::justify(Justify::Center),
        ));
}

fn update_hud(
    score: Res<Score>,
    phase: Res<GamePhase>,
    mut score_text: Query<&mut Text, (With<ScoreText>, Without<MessageText>)>,
    mut message: Query<(&mut Text, &mut TextColor), (With<MessageText>, Without<ScoreText>)>,
) {
    // Si aggiorna solo quando serve: dopo un hot-restart le risorse
    // ripristinate risultano cambiate e la UI si allinea da sola.
    if !score.is_changed() && !phase.is_changed() {
        return;
    }
    for mut text in &mut score_text {
        text.0 = format!("Monete raccolte: {} su {}", score.collected, score.total);
    }
    let (line, color) = match *phase {
        GamePhase::Playing => (String::new(), Color::WHITE),
        GamePhase::Won => ("Hai vinto!\nR o A per giocare ancora".to_owned(), Color::srgb(0.4, 1.0, 0.5)),
        GamePhase::Lost => ("Preso!\nR o A per riprovare".to_owned(), Color::srgb(1.0, 0.35, 0.35)),
    };
    for (mut text, mut text_color) in &mut message {
        text.0.clone_from(&line);
        text_color.0 = color;
    }
}
