# Gameplay Demo

Raccogli le 8 monete dell'arena in 150 secondi senza farti prendere dalle
guardie rosse (macchina a stati: pattuglia, inseguimento, ritorno) né dal
cacciatore viola, che gira l'arena sulla navmesh con un behavior tree e ti
insegue quando ti vede. Hai 3 vite; dopo una cattura rinasci al centro,
invulnerabile per 2,5 s. Usa tutto il gameplay framework di Oxide (vedi
`docs/gameplay-framework.md`); l'interfaccia è in inglese.

| Azione | Tastiera | Gamepad |
|---|---|---|
| Muoversi | WASD o frecce | levetta sinistra o croce |
| Saltare | Spazio (rimappabile dal menu di pausa) | A (South) |
| Pausa | Esc | Start |
| Nuova partita | R | Select |
| Conferma / indietro nei menu | Invio, Spazio / Esc | A / B |
| Salvataggio / caricamento rapido | F5 / F9 | |

## Sviluppo

```powershell
cargo run -p gameplay_demo
```

```powershell
.\target\debug\oxide-dev.exe run games/gameplay_demo
```

Con `oxide-dev run` ogni salvataggio ricompila e riavvia il gioco: posizioni,
monete raccolte, punteggio e stato della partita restano (vedi `docs/gameplay.md`).

Nell'editor (il percorso del gioco va dato assoluto: quello relativo l'editor non lo trova):

```powershell
.\target\debug\oxide.exe editor launch --game "$PWD\target\debug\gameplay_demo.exe"
```

## Struttura

- `src/game.rs`: regole (movimento e salto, monete, guardie, vite, nuova
  partita), con i test che girano senza finestra (`cargo test -p gameplay_demo`).
- `src/hunter.rs`: il cacciatore (navmesh, behavior tree, vista con raycast).
- `src/level.rs`: entità del livello e camera che segue il giocatore.
- `src/anim.rs`: il giocatore animato, il manichino della Universal Animation
  Library di Quaternius (CC0, `Content/characters/mannequin/Mannequin.glb`)
  con la macchina a stati `Content/characters/mannequin/player.oxanim`:
  idle/camminata/corsa/sprint dalla velocità del character controller,
  salto in tre fasi, colpo (layer additivo), morte, saluto alla vittoria,
  testa che segue la minaccia più vicina; i passi suonano dagli eventi delle
  clip (vedi `docs/animation.md`). Il modello si vede quando il gioco ha gli
  asset del progetto: nell'editor con `--project games/gameplay_demo`.
- `src/input.rs`: azioni e contesti di input.
- `src/ui.rs`: HUD e menu.
- `Content/ai/hunter.bt.ron`, `Content/ai/guard.fsm.ron`: l'AI in RON.

Componenti e risorse sono `Reflect`: compaiono nell'inspector dell'editor, si
salvano e si leggono e scrivono via BRP.

**Input simulato.** I metodi BRP del framework pilotano il gioco da fuori:

```json
{"jsonrpc": "2.0", "id": 1, "method": "oxide.gameplay.state", "params": {"command": "start"}}
{"jsonrpc": "2.0", "id": 2, "method": "oxide.input.inject", "params": {"action": "move", "value": [-1.0, 0.0]}}
```

Salvataggi e binding stanno in `%LOCALAPPDATA%\Gameplay Demo\` (`saves\`,
`input.ron`).

## Packaging

La cartella è anche un progetto Oxide (`Gameplay Demo.oxideprj`, asset in `Content/`, per ora
vuota); i metadati dell'eseguibile stanno in `oxide-package.toml`.

```powershell
.\target\debug\oxide.exe package --project games/gameplay_demo --game games/gameplay_demo
```

Il risultato va in `Build/`. Il gioco distribuito non ha console e scrive il log in
`%LOCALAPPDATA%\Gameplay Demo\logs\game.log`.
