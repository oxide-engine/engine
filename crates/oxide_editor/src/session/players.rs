//! Play with several players (`docs/multiplayer.md`).
//!
//! The viewport shows the first player, whose game hosts the match; the others are games
//! with windows of their own, started when Play begins and closed with it. How many play,
//! and how bad the network between them is, stays with the project on this machine.

use super::*;
use oxide_protocol::net::{MatchLaunch, NetSlow, methods as net};

/// The most that can play on one machine from the editor.
pub const MOST_PLAYERS: u32 = 8;

/// The game of a player who is not the one in the viewport.
pub struct OtherPlayer {
    pub number: u32,
    game: GameProcess,
    client: Arc<BrpClient>,
    output: Receiver<OutputLine>,
}

/// A kind of network to try the game on.
pub struct NetworkKind {
    pub id: &'static str,
    pub label: &'static str,
    pub slow: NetSlow,
}

const fn slow(delay_ms: f32, jitter_ms: f32, lost_percent: f32) -> NetSlow {
    NetSlow { delay_ms, jitter_ms, lost_percent }
}

pub const NETWORKS: [NetworkKind; 4] = [
    NetworkKind { id: "perfect", label: "Perfect Network", slow: slow(0., 0., 0.) },
    NetworkKind { id: "near", label: "Same Country (40 ms)", slow: slow(40., 5., 0.) },
    NetworkKind { id: "far", label: "Another Continent (150 ms)", slow: slow(150., 10., 1.) },
    NetworkKind { id: "bad", label: "Bad Network (200 ms, 5% lost)", slow: slow(200., 40., 5.) },
];

impl Session {
    pub fn play_players(&self) -> u32 {
        self.play_players.clamp(1, MOST_PLAYERS)
    }

    pub fn set_play_players(&mut self, players: u32, cx: &mut Context<Self>) {
        self.play_players = players.clamp(1, MOST_PLAYERS);
        self.remember_players(cx);
        cx.notify();
    }

    pub fn play_network(&self) -> NetSlow {
        self.play_network
    }

    /// At once, also during Play.
    pub fn set_play_network(&mut self, network: NetSlow, cx: &mut Context<Self>) {
        self.play_network = network;
        self.remember_players(cx);
        for other in &self.others {
            slow_down(other.client.clone(), network, cx);
        }
        cx.notify();
    }

    fn remember_players(&self, cx: &App) {
        if let Some(root) = ProjectState::global(cx).read(cx).root() {
            let (players, network) = (self.play_players, self.play_network);
            crate::local_state::LocalState::update(root, |state| {
                state.play_players = (players > 1).then_some(players);
                state.play_network = (network != NetSlow::default()).then_some([network.delay_ms, network.jitter_ms, network.lost_percent]);
            });
        }
    }

    /// With the project: how many played in it last time.
    pub(super) fn recall_players(&mut self, cx: &App) {
        let state = ProjectState::global(cx).read(cx).root().map(crate::local_state::LocalState::read).unwrap_or_default();
        self.play_players = state.play_players.unwrap_or(1);
        self.play_network = state.play_network.map_or_else(NetSlow::default, |[delay_ms, jitter_ms, lost_percent]| NetSlow { delay_ms, jitter_ms, lost_percent });
    }

    /// Starts the games of the players after the first, which join at `address`.
    pub(super) fn start_others(&mut self, address: String, cx: &mut Context<Self>) {
        self.others.clear();
        let Some(executable) = self.level.executable.clone() else { return };
        let project = ProjectState::global(cx).read(cx).root().map(PathBuf::from);
        let cvars: Vec<(String, String)> = self.cvar_overrides.iter().map(|(name, value)| (name.clone(), value.clone())).collect();
        for number in 2..=self.play_players() {
            let (sender, output) = mpsc::channel();
            let launch = oxide_protocol::LaunchArgs {
                into_match: Some(MatchLaunch::Join { address: address.clone() }),
                player: number,
                ..Default::default()
            };
            match GameProcess::spawn(&executable, project.as_deref(), &cvars, launch, sender) {
                Ok(game) => {
                    let client = Arc::new(BrpClient::new(game.brp_port));
                    if self.play_network != NetSlow::default() {
                        slow_down(client.clone(), self.play_network, cx);
                    }
                    self.others.push(OtherPlayer { number, game, client, output });
                }
                Err(err) => {
                    let text = trf("Player {number} could not be started: {error}", &[("number", &number), ("error", &format!("{err:#}"))]);
                    self.log.editor(Level::Error, text);
                }
            }
        }
        if !self.others.is_empty() {
            let text = trf("{count} players: the others have windows of their own", &[("count", &self.play_players())]);
            self.log.editor(Level::Info, text);
        }
        cx.notify();
    }

    pub(super) fn stop_others(&mut self) {
        self.others.clear();
    }

    /// The game of a player: 1 is the one in the viewport.
    pub fn client_of(&self, player: u32) -> Option<Arc<BrpClient>> {
        match player {
            0 | 1 => self.client(),
            _ => self.others.iter().find(|other| other.number == player).map(|other| other.client.clone()),
        }
    }

    /// What the other games write, and the ones that were closed by hand. True if something changed.
    pub(super) fn follow_others(&mut self) -> bool {
        let mut changed = false;
        for other in &self.others {
            while let Ok(line) = other.output.try_recv() {
                self.log.push_game_line(line.stream, &format!("[Player {}] {}", other.number, line.text));
                changed = true;
            }
        }
        let before = self.others.len();
        let mut closed = Vec::new();
        self.others.retain_mut(|other| match other.game.exit_status() {
            None => true,
            Some(status) => {
                closed.push((other.number, status.success(), status.code()));
                false
            }
        });
        for (number, well, code) in closed {
            if well {
                self.log.editor(Level::Info, trf("Player {number} closed its window", &[("number", &number)]));
            } else {
                let code = code.map_or_else(|| "?".to_owned(), |code| format!("{code:#x}"));
                self.log.editor(Level::Error, trf("The game of player {number} stopped (exit code {code}): its log says why", &[("number", &number), ("code", &code)]));
            }
        }
        changed || before != self.others.len()
    }

    pub fn other_players(&self) -> Vec<u32> {
        self.others.iter().map(|other| other.number).collect()
    }
}

/// Tells a game how bad its network is; it may still be starting.
fn slow_down(client: Arc<BrpClient>, network: NetSlow, cx: &App) {
    cx.background_executor()
        .spawn(async move {
            for _ in 0..240 {
                if client.call(net::NET_SLOW, serde_json::to_value(network).ok()).is_ok() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        })
        .detach();
}
