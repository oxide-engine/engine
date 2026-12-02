//! Interfaccia (in inglese): HUD in partita, menu principale, pausa con
//! salvataggio e rimappatura, schermata di fine partita, avvisi.
//!
//! I menu nascono entrando nello stato e spariscono uscendo (`DespawnOnExit`).
//! I bottoni si usano col mouse; con tastiera e gamepad valgono le azioni
//! `confirm` e `back` (vedi `input.rs`).

use bevy::picking::hover::Hovered;
use bevy::prelude::*;
use bevy::ui_widgets::{Activate, Button};
use oxide_runtime::gameplay::prelude::*;

use crate::game::{GameSet, Score};
use crate::input::QUICK_SLOT;

pub fn plugin(app: &mut App) {
    app.init_resource::<Toast>()
        .add_systems(Startup, spawn_hud)
        .add_systems(OnEnter(GameState::MainMenu), spawn_main_menu)
        .add_systems(OnEnter(GameState::Paused), spawn_pause_menu)
        .add_systems(OnEnter(GameState::MatchOver), spawn_match_over)
        .add_observer(press_button)
        .add_systems(
            Update,
            (update_hud, hover_buttons, update_rebind_labels, show_save_results, fade_toast).in_set(GameSet::Present),
        );
}

const ACCENT: Color = Color::srgb(1.0, 0.85, 0.3);
const PANEL: Color = Color::srgba(0.05, 0.06, 0.09, 0.82);
const BUTTON: Color = Color::srgb(0.18, 0.2, 0.27);
const BUTTON_HOVER: Color = Color::srgb(0.27, 0.3, 0.4);

#[derive(Component)]
struct ScoreText;

#[derive(Component)]
struct StatusText;

#[derive(Component)]
struct ToastText;

/// Avviso temporaneo in basso (salvataggi).
#[derive(Resource, Default)]
struct Toast {
    text: String,
    secs_left: f32,
}

/// Cosa fa un bottone.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
enum MenuAction {
    Play,
    Continue,
    Resume,
    Save,
    Load,
    Rebind(&'static str),
    MainMenu,
    PlayAgain,
}

/// Il testo di un bottone di rimappatura (si aggiorna con i binding).
#[derive(Component)]
struct RebindLabel(&'static str);

fn spawn_hud(mut commands: Commands) {
    commands.spawn((
        Name::new("HUD Score"),
        ScoreText,
        Text::new(""),
        TextFont::from_font_size(28.0),
        TextColor(ACCENT),
        Node { position_type: PositionType::Absolute, top: px(16.0), left: px(20.0), ..default() },
    ));
    commands.spawn((
        Name::new("HUD Status"),
        StatusText,
        Text::new(""),
        TextFont::from_font_size(22.0),
        TextColor(Color::WHITE),
        Node { position_type: PositionType::Absolute, top: px(18.0), right: px(20.0), ..default() },
    ));
    commands.spawn((
        Name::new("HUD Hint"),
        Text::new("WASD / stick: move    Space / A: jump    Esc / Start: pause    F5 / F9: quick save / load"),
        TextFont::from_font_size(15.0),
        TextColor(Color::srgba(1.0, 1.0, 1.0, 0.55)),
        Node { position_type: PositionType::Absolute, bottom: px(14.0), left: px(20.0), ..default() },
    ));
    commands.spawn((
        Name::new("HUD Toast"),
        ToastText,
        Text::new(""),
        TextFont::from_font_size(18.0),
        TextColor(ACCENT),
        Node { position_type: PositionType::Absolute, bottom: px(40.0), right: px(20.0), ..default() },
    ));
}

fn update_hud(
    score: Res<Score>,
    mode: Res<GameMode>,
    matches: Res<MatchState>,
    state: Res<State<GameState>>,
    mut score_text: Query<&mut Text, (With<ScoreText>, Without<StatusText>)>,
    mut status_text: Query<&mut Text, (With<StatusText>, Without<ScoreText>)>,
) {
    let in_match = *state.get() != GameState::MainMenu;
    for mut text in &mut score_text {
        let line = if in_match { format!("Coins {} / {}", score.collected, score.total) } else { String::new() };
        if text.0 != line {
            text.0 = line;
        }
    }
    for mut text in &mut status_text {
        let mut line = String::new();
        if in_match {
            line = format!("Lives {}", matches.lives_left);
            if let Some(left) = matches.time_left(&mode) {
                line += &format!("    Time {}:{:02}", left as u32 / 60, left as u32 % 60);
            }
            if matches.respawn_in.is_some() {
                line = format!("Caught!    {line}");
            }
        }
        if text.0 != line {
            text.0 = line;
        }
    }
}

/// Un pannello centrato che sparisce uscendo dallo stato. Restituisce il
/// riquadro interno, dove vanno titolo e bottoni.
fn panel(commands: &mut Commands, state: GameState, name: &str) -> Entity {
    let root = commands
        .spawn((
            Name::new(name.to_owned()),
            DespawnOnExit(state),
            Node {
                position_type: PositionType::Absolute,
                width: percent(100.0),
                height: percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
        ))
        .id();
    commands
        .spawn((
            ChildOf(root),
            Node {
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                row_gap: px(10.0),
                padding: UiRect::all(px(28.0)),
                min_width: px(360.0),
                border_radius: BorderRadius::all(px(10.0)),
                ..default()
            },
            BackgroundColor(PANEL),
        ))
        .id()
}

fn title(text: impl Into<String>, size: f32, color: Color) -> impl Bundle {
    (Text::new(text), TextFont::from_font_size(size), TextColor(color), TextLayout::justify(Justify::Center))
}

fn button(action: MenuAction, label: impl Into<String>) -> impl Bundle {
    (
        Button,
        Hovered::default(),
        action,
        Node {
            width: px(300.0),
            padding: UiRect::axes(px(16.0), px(10.0)),
            justify_content: JustifyContent::Center,
            border_radius: BorderRadius::all(px(6.0)),
            ..default()
        },
        BackgroundColor(BUTTON),
        children![(Text::new(label), TextFont::from_font_size(20.0), TextColor(Color::WHITE))],
    )
}

fn spawn_main_menu(mut commands: Commands, status: Res<SaveStatus>, mut saves: MessageWriter<SaveRequest>) {
    saves.write(SaveRequest::RefreshSlots);
    let has_quick = status.slots.iter().any(|s| s.slot == QUICK_SLOT);
    let root = panel(&mut commands, GameState::MainMenu, "Main Menu");
    commands.entity(root).with_children(|menu| {
        menu.spawn(title("GAMEPLAY DEMO", 44.0, ACCENT));
        menu.spawn(title(
            "Collect every coin. Avoid the red guards\nand the purple hunter.",
            18.0,
            Color::srgba(1.0, 1.0, 1.0, 0.75),
        ));
        menu.spawn(button(MenuAction::Play, "Play  [Enter]"));
        menu.spawn(button(MenuAction::Continue, if has_quick { "Continue (quick save)" } else { "Continue (no save yet)" }));
    });
}

fn spawn_pause_menu(mut commands: Commands, map: Res<InputMap>) {
    let root = panel(&mut commands, GameState::Paused, "Pause Menu");
    let jump = rebind_text(&map, "jump", false);
    commands.entity(root).with_children(|menu| {
        menu.spawn(title("PAUSED", 40.0, ACCENT));
        menu.spawn(button(MenuAction::Resume, "Resume  [Esc]"));
        menu.spawn(button(MenuAction::Save, "Save  [F5]"));
        menu.spawn(button(MenuAction::Load, "Load  [F9]"));
        menu.spawn(button(MenuAction::Rebind("jump"), jump)).insert(RebindLabel("jump"));
        menu.spawn(button(MenuAction::MainMenu, "Main menu"));
    });
}

fn spawn_match_over(mut commands: Commands, matches: Res<MatchState>) {
    let won = matches.result == Some(MatchResult::Won);
    let (headline, color) = if won {
        ("You win!".to_owned(), Color::srgb(0.4, 1.0, 0.5))
    } else {
        let why = if matches.reason == "time up" { "Time's up!" } else { "Caught!" };
        (why.to_owned(), Color::srgb(1.0, 0.35, 0.35))
    };
    let root = panel(&mut commands, GameState::MatchOver, "Match Over");
    let time = format!("Time {:.0} s    Score {}", matches.elapsed_secs, matches.score);
    commands.entity(root).with_children(|menu| {
        menu.spawn(title(headline, 44.0, color));
        menu.spawn(title(time, 18.0, Color::srgba(1.0, 1.0, 1.0, 0.75)));
        menu.spawn(button(MenuAction::PlayAgain, "Play again  [Enter]"));
        menu.spawn(button(MenuAction::MainMenu, "Main menu  [Esc]"));
    });
}

fn rebind_text(map: &InputMap, action: &str, listening: bool) -> String {
    if listening {
        return format!("{}: press a key...", capitalize(action));
    }
    let key = map
        .action(action)
        .and_then(|a| a.bindings.first())
        .map_or_else(|| "unbound".to_owned(), |b| b.source.label());
    format!("{}: {key}  (click to change)", capitalize(action))
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().collect::<String>() + chars.as_str())
}

fn hover_buttons(mut buttons: Query<(&Hovered, &mut BackgroundColor), (Changed<Hovered>, With<MenuAction>)>) {
    for (hovered, mut background) in &mut buttons {
        background.0 = if hovered.get() { BUTTON_HOVER } else { BUTTON };
    }
}

/// Un bottone è stato premuto (mouse, o Invio/Spazio con il focus).
fn press_button(
    activate: On<Activate>,
    actions: Query<&MenuAction>,
    mut flow: MessageWriter<GameFlow>,
    mut saves: MessageWriter<SaveRequest>,
    mut rebinding: ResMut<Rebinding>,
) {
    let Ok(action) = actions.get(activate.entity) else {
        return;
    };
    match action {
        MenuAction::Play | MenuAction::PlayAgain => {
            flow.write(GameFlow::StartMatch);
        }
        MenuAction::Continue | MenuAction::Load => {
            saves.write(SaveRequest::load(QUICK_SLOT));
        }
        MenuAction::Resume => {
            flow.write(GameFlow::Resume);
        }
        MenuAction::Save => {
            saves.write(SaveRequest::Save { slot: QUICK_SLOT.into(), label: "Pause menu".into() });
        }
        MenuAction::Rebind(name) => rebinding.start(*name, 0),
        MenuAction::MainMenu => {
            flow.write(GameFlow::ToMenu);
        }
    }
}

fn update_rebind_labels(
    map: Res<InputMap>,
    rebinding: Res<Rebinding>,
    labels: Query<(&RebindLabel, &Children)>,
    mut texts: Query<&mut Text>,
) {
    if !map.is_changed() && !rebinding.is_changed() {
        return;
    }
    for (label, children) in &labels {
        let listening = rebinding.target.as_ref().is_some_and(|t| t.action == label.0);
        let line = rebind_text(&map, label.0, listening);
        for child in children.iter() {
            if let Ok(mut text) = texts.get_mut(child) {
                text.0.clone_from(&line);
            }
        }
    }
}

fn show_save_results(mut toast: ResMut<Toast>, mut saved: MessageReader<SaveFinished>, mut loaded: MessageReader<LoadFinished>) {
    for message in saved.read() {
        toast.text = match &message.result {
            Ok(_) => format!("Saved \"{}\"", message.slot),
            Err(err) => format!("Save failed: {err}"),
        };
        toast.secs_left = 2.5;
    }
    for message in loaded.read() {
        toast.text = match &message.result {
            Ok(_) => format!("Loaded \"{}\"", message.slot),
            Err(_) => format!("No save \"{}\" to load", message.slot),
        };
        toast.secs_left = 2.5;
    }
}

fn fade_toast(time: Res<Time<Real>>, mut toast: ResMut<Toast>, mut texts: Query<&mut Text, With<ToastText>>) {
    toast.secs_left = (toast.secs_left - time.delta_secs()).max(0.0);
    let line = if toast.secs_left > 0.0 { toast.text.clone() } else { String::new() };
    for mut text in &mut texts {
        if text.0 != line {
            text.0.clone_from(&line);
        }
    }
}
