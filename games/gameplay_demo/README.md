# Gameplay Demo

Raccogli le 8 monete dell'arena senza farti toccare dai nemici rossi: pattugliano
avanti e indietro e ti inseguono se ti avvicini. Con tutte le monete vinci, se ti
prendono perdi; in entrambi i casi R (o A sul gamepad) fa ripartire la partita.

| Azione | Tastiera | Gamepad |
|---|---|---|
| Muoversi | WASD o frecce | levetta sinistra o croce |
| Nuova partita | R o Invio | A (South) o Start |

## Sviluppo

```powershell
cargo run -p gameplay_demo
```

```powershell
.\target\debug\oxide-dev.exe run games/gameplay_demo
```

Con `oxide-dev run` ogni salvataggio ricompila e riavvia il gioco: posizioni,
monete raccolte, punteggio e stato della partita restano (vedi `docs/gameplay.md`).

Nell'editor:

```powershell
.\target\debug\oxide.exe editor launch --game target\debug\gameplay_demo.exe
```

## Struttura

- `src/game.rs`: regole (movimento, collisioni con arena e pilastri, monete,
  nemici, vittoria e sconfitta), con i test che girano senza finestra
  (`cargo test -p gameplay_demo`).
- `src/level.rs`: entità del livello e camera che segue il giocatore.
- `src/input.rs`: tastiera, gamepad e input simulato.
- `src/ui.rs`: punteggio e messaggi.

Componenti (`Player`, `Coin`, `Enemy`, `Obstacle`, `Spinner`, `FollowCamera`) e
risorse (`Score`, `GamePhase`, `ScriptedInput`) sono `Reflect`: compaiono
nell'inspector dell'editor e si leggono e scrivono via BRP.

**Input simulato.** La risorsa `ScriptedInput` si somma a tastiera e gamepad, così
il gioco si pilota da fuori senza toccare la finestra:

```json
{"jsonrpc": "2.0", "id": 1, "method": "world.insert_resources",
 "params": {"resource": "gameplay_demo::game::ScriptedInput",
            "value": {"movement": [-1.0, 0.0], "restart": false}}}
```

## Packaging

La cartella è anche un progetto Oxide (`oxide.toml`, asset in `Content/`, per ora
vuota); i metadati dell'eseguibile stanno in `oxide-package.toml`.

```powershell
.\target\debug\oxide.exe package --project games/gameplay_demo --game games/gameplay_demo
```

Il risultato va in `Build/`. Il gioco distribuito non ha console e scrive il log in
`%LOCALAPPDATA%\Gameplay Demo\logs\game.log`.
