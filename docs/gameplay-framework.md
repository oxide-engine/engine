# Gameplay framework

Il crate `crates/oxide_gameplay` contiene i pezzi che quasi ogni gioco riscrive:

- azioni di input rimappabili;
- stati di gioco e regole della partita;
- salvataggi;
- navmesh e percorsi;
- behavior tree e macchine a stati.

`oxide_runtime` lo aggiunge da solo con la feature `gameplay`, attiva di default. La feature richiede `physics`, perché la navmesh nasce dai collider. Il crate si raggiunge come `oxide_runtime::gameplay`:

```rust
use oxide_runtime::gameplay::prelude::*;
```

Tutto lo stato del framework sta in componenti e risorse `Reflect`. Quindi:

- si vede e si modifica nell'inspector dell'editor;
- finisce nei salvataggi;
- sopravvive all'hot-restart di `oxide-dev`;
- si legge e si scrive via BRP.

Il gioco d'esempio è `games/gameplay_demo`. Usa ogni parte del framework; vedi l'ultima sezione.

## Le scelte: crate esistenti o nostri

Sono stati valutati i crate per Bevy 0.20 su crates.io (dicembre 2026).

| bisogno | candidati | stato per Bevy 0.20 | scelta |
|---|---|---|---|
| input | `bevy_enhanced_input` 0.27.2, `leafwing-input-manager` 0.22.0 | entrambi supportano Bevy `^0.20` | nostro |
| navmesh | `oxidized_navigation` 0.12, `vleue_navigator` 0.17 (+ `polyanya`), `bevy_landmass` 0.13 | `oxidized_navigation` è fermo a Bevy 0.15 e bevy_rapier 0.28; `vleue_navigator` genera la navmesh solo da collider Avian; `landmass` non genera navmesh | nostra |
| behavior tree | `bevy_behave` 0.5, `big-brain` 0.22 (utility AI), `beet` 0.0.9-rc | `bevy_behave` è a Bevy 0.18, `big-brain` a 0.15, `beet` è una release candidate | nostri |

### Input

I due crate di input funzionano. Perché non usarli:

- **I binding devono essere dati.** L'inspector li deve mostrare e modificare, un file RON li deve salvare, BRP li deve leggere.
  - `bevy_enhanced_input` modella contesti e binding come entità e componenti con osservatori. La serializzazione è una feature opzionale e rimappare vuol dire ricreare entità.
  - `leafwing-input-manager` serializza i binding con trait object (`dyn-clone`, `dyn-eq`, `serde_flexitos`). Funziona, ma non è `Reflect` e ogni lettura passa per dispatch dinamico.
- **Le API cambiano spesso.** `bevy_enhanced_input` è arrivato alla 0.27 in meno di due anni, con un cambio incompatibile quasi a ogni versione. Il gioco non vedrebbe mai i suoi tipi, come con Rapier nella fisica, ma il costo dell'adattamento resterebbe a noi.
- **Prestazioni.** Il lavoro per frame è un ciclo piatto sui binding: si legge l'hardware una volta e si sommano i valori. Con 200 azioni da 3 binding costa circa 25 µs a frame (misura sotto). Un crate esterno non può fare molto meglio di così; le nostre misure non coprono i due crate.

### Navmesh

Nessun crate genera una navmesh dai collider Rapier con Bevy 0.20, e scrivere l'estrazione della geometria serviva comunque. A quel punto è stata scritta anche la generazione: è la prima metà di Recast (heightfield, superfici calpestabili, erosione del raggio dell'agente) su una griglia regolare. Così:

- la navmesh capisce pendenze, gradini, più piani sovrapposti e mesh trimesh;
- la generazione è un calcolo per colonna, banale da parallelizzare;
- il percorso esce già accorciato in linea retta.

Il limite è la memoria: un nodo per superficie per cella. Un livello di 200 × 200 m con celle da 25 cm sono 640 000 colonne. Va bene fino a qualche centinaio di metri per lato. Oltre servono una gerarchia di regioni (HPA\*) o poligoni veri (`polyanya`); vedi "Cosa manca".

### Behavior tree e macchine a stati

L'unico crate di behavior tree vivo (`bevy_behave`) è fermo alla 0.18. Il modello nostro è piccolo, circa 450 righe con i test:

- alberi compilati in un vettore piatto in pre-ordine;
- memoria per nodo in un componente `Reflect`;
- azioni implementate come normali sistemi del gioco.

È esattamente quello che serve per l'inspector e per i file RON.

## Input

Il gioco non legge tasti: legge **azioni**.

```rust
app.add_input_context("gameplay", 0, true)
    .add_input_context("menu", 10, false)
    .add_input_action(
        ActionDef::new("move", ActionKind::Axis2D, "gameplay")
            .bind(InputSource::WASD)
            .bind(InputSource::LeftStick)
            .bind(Binding::key(KeyCode::ArrowUp).with_scale(Vec2::Y)),
    )
    .add_input_action(ActionDef::new("jump", ActionKind::Button, "gameplay").bind(KeyCode::Space).bind(GamepadButton::South));

fn read(actions: Res<ActionState>) {
    let movement = actions.axis2d("move");
    if actions.just_pressed("jump") { /* ... */ }
}
```

- **Tipi di azione.** `Button` (pressed, just_pressed, just_released, held_secs), `Axis1D` e `Axis2D`. Il valore è sempre un `Vec2`.
- **Sorgenti.** Tasto, bottone del mouse, bottone o asse del gamepad, coppia di tasti (asse 1D), quattro tasti (asse 2D), levette, croce, movimento e rotella del mouse.
  - `scale` orienta un tasto su un asse.
  - `dead_zone` vale per le levette, 0,15 di default.
- **Contesti.** Si leggono in ordine di priorità. Un ingresso usato da un contesto più prioritario non arriva a quelli sotto: il menu "mangia" Invio prima del gameplay.
  - Un'azione appena attivata, o liberata, con il tasto già premuto non scatta. Il tasto che apre il menu non preme anche il primo bottone.
- **Input simulato.** `InjectedInput` (`hold`, `release`, `tap`) si somma all'hardware e vale anche per i contesti spenti. Serve a test, BRP e agenti.
- **Rimappatura.** `Rebinding::start(azione, slot)` assegna il prossimo tasto o bottone premuto; Esc annulla. `InputMap::rebind` lo fa da codice.
- **Salvataggio.** Con la risorsa `BindingsFile` i binding salvati sostituiscono i default all'avvio. Ogni rimappatura li riscrive in RON, nel pool di IO, con scrittura atomica. `oxide_runtime` la imposta su `%LOCALAPPDATA%\<titolo>\input.ron`. Il file ha una versione e le azioni che non esistono più vengono ignorate.

L'aggiornamento è in `PreUpdate`, set `InputActionSystems`, dopo l'input di Bevy. Un sistema in `FixedUpdate` che legge `just_pressed` può perdere la pressione se in quel frame non c'è un passo fisso: conviene leggerla in `Update`.

## Stati di gioco e regole

- **`GameState`** (uno `States` di Bevy): `MainMenu`, `Playing`, `Paused`, `MatchOver`.
  - Lo stato calcolato `InMatch` vale per tutti gli stati tranne il menu.
  - `Paused` ferma il tempo virtuale, e con lui `FixedUpdate` e la fisica. Il framework lo rimette in moto solo se l'aveva fermato lui: la pausa dell'editor resta dell'editor.
- **`GameplaySystems`** è un set che gira solo in `Playing`, in `Update` e in `FixedUpdate`. Le regole del gioco vanno lì.
- **`GameMode`** (risorsa): sono le regole come dati.
  - `time_limit_secs` e `on_time_up` (esito allo scadere);
  - `score_to_win`;
  - `lives` e `respawn_delay_secs`;
  - `start_in_menu`.
- **`MatchState`** (risorsa): la partita in corso.
  - tempo, punti, vite rimaste, conto alla rovescia per rinascere;
  - esito e motivo;
  - lo stato di gioco, copiato qui perché si salvi e passi l'hot-restart.
- **Comandi.** Il messaggio `GameFlow` porta `StartMatch`, `Pause`, `Resume`, `TogglePause`, `ToMenu`, `End { result, reason }`, `PlayerDied` e `AddScore(n)`.
- **Eventi** (observer): `MatchStarted { match_index }`, per rimettere a posto il livello, e `MatchEnded { result, reason }`.
- **Giocatore.** Nasce sul `PlayerStart` con `order` più basso.
  - Con una risorsa `PlayerSpawner` il framework lo crea, gli aggiunge `PlayerPawn` e `MatchScoped`, e lo distrugge alla morte.
  - Senza spawner, le entità `PlayerPawn` già nel livello vengono riportate al punto di partenza. È il caso della demo: così il personaggio ha un nome stabile per salvataggi e hot-restart.
- **`MatchScoped`.** Le entità con questo componente si distruggono a ogni nuova partita e tornando al menu.

## Salvataggi

```rust
commands.spawn((Name::new("Chest 7"), Saveable::default(), Health(80.0)));

saves.write(SaveRequest::save("quick"));
saves.write(SaveRequest::load("quick"));
```

- **Cosa si salva.**
  - Le entità con `Saveable`, identificate da `Saveable::id` o, se vuoto, dal `Name`.
  - Di ciascuna, i componenti accettati da `SavePolicy`: di default quelli del gioco (type path fuori dall'engine), più `Transform`, `Visibility` e lo stato del framework (`MatchState`, `Blackboard`, `BehaviorTreeRunner`, `StateMachine`, `NavAgent`).
  - Le risorse con lo stesso criterio.
- **Caricamento.**
  - Un'entità che non c'è più viene ricreata.
  - Con `SaveSettings::despawn_missing` si distruggono le entità `Saveable` assenti dal file.
  - Un `MatchState` caricato riporta anche lo stato di gioco: si riprende in pausa se si era salvato dalla pausa.
- **Formato.** JSON con un'intestazione: formato `oxide-save`, `format_version`, `data_version` del gioco, slot, data ed etichetta.
  - Un file con dati più vecchi passa per le `SaveMigrations` del gioco (`add(da_versione, |file| ...)`), applicate in fila.
  - Uno più nuovo viene rifiutato.
- **Thread.** La cattura dei valori `Reflect` è sul thread principale, perché serve il mondo, e costa poco. Codifica JSON, scrittura atomica (file temporaneo e rinomina), lettura, decodifica e migrazioni girano nel pool di IO. L'applicazione al mondo torna sul thread principale.
- **Esito.** Arriva in due forme:
  - messaggi e observer `SaveFinished` e `LoadFinished`;
  - la risorsa `SaveStatus`, con le operazioni in corso, gli slot su disco e l'ultimo messaggio.
- **Dove.** `oxide_runtime` mette gli slot in `%LOCALAPPDATA%\<titolo>\saves\<slot>.json`.

## Navmesh e percorsi

- **Sorgente.** I collider di `oxide_physics` statici o senza `RigidBody`. Restano fuori i corpi dinamici e cinematici, i sensori, i personaggi e le entità con `NavMeshIgnore`.
  - Forme supportate: scatole (anche ruotate), sfere, capsule, cilindri e mesh (`ConvexFromMesh`, `TrimeshFromMesh`, presi come triangoli).
- **`NavMeshSettings`:**
  - `cell_size` (0,25 m);
  - `agent_radius` (0,4);
  - `agent_height` (1,6);
  - `step_height` (0,3);
  - `max_slope_degrees` (40);
  - limiti automatici o fissi;
  - `auto_rebuild`;
  - `debug_draw`.
- **Generazione.** È descritta in `nav/build.rs`. Il gioco non fa niente:
  1. la geometria si copia sul thread principale;
  2. il calcolo gira nel pool asincrono, e le righe di colonne in parallelo sul pool di calcolo;
  3. si rigenera da sola quando cambia un collider statico, dopo 0,25 s di calma, così trascinare un muro nell'editor non genera a ogni frame;
  4. il messaggio `RebuildNavMesh` la forza;
  5. finché la nuova non è pronta vale la vecchia.
- **`CurrentNavMesh`** è la navmesh attuale (`Arc`, immutabile). `NavMeshStatus` ne riassume lo stato per inspector e BRP.
- **Percorsi.** `mesh.find_path(da, a)` si chiama da qualunque thread. Fa un A\* a 8 direzioni sulle superfici e poi accorcia in linea retta dove la navmesh lo permette. Due punti in regioni diverse si rifiutano subito.
- **Agenti.** `NavAgent { speed, destination, arrive_distance, repath_secs, face_movement, height_offset }`.
  - I percorsi si calcolano in parallelo (`par_iter_mut`) quando cambia la destinazione o la navmesh.
  - Se l'entità ha un character controller, l'agente scrive la velocità nel suo `CharacterInput`, e la fisica fa il resto. Altrimenti sposta il `Transform`.
  - `NavPath` mostra punti, stato (`Following`, `Arrived`, `Unreachable`) e velocità voluta.

## Behavior tree e macchine a stati

```ron
// Content/ai/hunter.bt.ron
Selector([
    Sequence([ Check((key: "player_visible", test: IsTrue)), Action("chase") ]),
    Sequence([ Check((key: "last_seen", test: Exists)), Action("investigate"), Wait(1.5) ]),
    Sequence([ Action("next_waypoint"), Action("move_to_waypoint"), Wait(0.8) ]),
])
```

```rust
app.add_behavior_tree(BehaviorTree::from_ron("hunter", include_str!("../Content/ai/hunter.bt.ron"))?);
commands.spawn((BehaviorTreeRunner::new("hunter"), /* ... */));

fn chase(mut q: Query<(&mut BehaviorTreeRunner, &mut NavAgent)>, player: Single<&Transform, With<Player>>) {
    for (runner, mut agent) in &mut q {
        if runner.is_running("chase") {
            agent.destination = Some(player.translation);
        }
    }
}
```

### Nodi

| nodo | cosa fa |
|---|---|
| `Sequence` | Ricorda il figlio in corso; le condizioni (`Check`) prima di lui si rivalutano a ogni tick, e una che diventa falsa interrompe il ramo. |
| `Selector` | Reattivo: riparte dal primo figlio e interrompe i rami meno importanti in corso. |
| `Invert`, `Succeed`, `Repeat { count, child }`, `Cooldown { secs, child }` | Decoratori. |
| `Check((key, test))` | Verifica sul blackboard. `test`: `IsTrue`, `IsFalse`, `Greater(x)`, `Less(x)`, `Equals(v)`, `Exists`, `Missing`. |
| `Action("nome")` | La implementa il gioco. Resta `Running` finché un sistema non chiama `succeed()` o `fail()`; se il ramo viene interrotto, `is_running` torna falso. |
| `Wait(s)`, `Set(key, value)` | Attesa; scrittura sul blackboard. |

### Macchine a stati

Le macchine a stati (`StateMachineDef`, da codice o da RON) hanno stati con transizioni in ordine. Una transizione scatta quando tutte le sue condizioni `when` sono vere e lo stato dura almeno `after_secs`.

- Uno stato può nominare un behavior tree: entrando, il `BehaviorTreeRunner` dell'entità passa a quell'albero.
- Lo stato corrente finisce nel blackboard alla chiave `"state"`.
- `StateChanged` è un messaggio.
- Le definizioni si validano al caricamento: un errore di battitura nel nome di uno stato è un errore, non un blocco silenzioso.

### Aggiornamento e inspector

Alberi e macchine si aggiornano in `AiSystems` (in `Update`, prima di `GameplaySystems`), un agente per task (`par_iter_mut`). Con il tempo in pausa non avanzano.

Nell'inspector:

- `BehaviorTreeRunner` mostra albero, azione in corso, esito di ogni nodo all'ultimo tick e memorie;
- `StateMachine` mostra stato corrente, precedente e tempo nello stato;
- `Blackboard` mostra i fatti.

## Multithreading

| lavoro | dove gira |
|---|---|
| generazione della navmesh | pool asincrono; colonne divise sul pool di calcolo (`par_chunk_map`) |
| percorsi degli agenti | `par_iter_mut` sul pool di calcolo |
| behavior tree e macchine a stati | `par_iter_mut`, un agente per task |
| salvataggi e binding | codifica, I/O, decodifica e migrazioni nel pool di IO |
| input | thread principale (pochi µs) |

## Misure

Si ripetono con:

```powershell
cargo run --release -p oxide_gameplay --example bench_gameplay -- <thread>
```

I livelli sono casuali ma ripetibili: un pavimento e N ostacoli (scatole ruotate e cilindri) con celle da 25 cm. Ogni livello fa 1000 percorsi fra punti casuali. Macchina: Ryzen 9 5950X, profilo `release`.

| livello | griglia | superfici calpestabili | generazione, 1 thread | generazione, 16 thread | un percorso (serie) | 1000 percorsi, 1 thread | 1000 percorsi, 16 thread |
|---|---|---|---|---|---|---|---|
| 20 × 20 m, 20 ostacoli | 80 × 80 | 4 327 | 2,5 ms | 1,8 ms | 48 µs | 25 ms | 4,3 ms |
| 100 × 100 m, 400 ostacoli | 400 × 400 | 122 216 | 346 ms | 76 ms | 1,2 ms | 584 ms | 97 ms |
| 200 × 200 m, 1500 ostacoli | 800 × 800 | 500 239 | 4,46 s | 0,80 s | 4,4 ms | 2,24 s | 355 ms |

- **Generazione.** Scala bene: 5,6 volte da 1 a 16 thread sul livello grande. Gira nel pool asincrono, quindi anche 0,8 s non fermano il gioco: finché la nuova non è pronta vale la navmesh vecchia.
- **Percorsi.** Le ricerche in parallelo scalano 6 volte. L'A\* usa memoria di lavoro per thread, riusata fra le ricerche, e la colonna di ogni nodo è precalcolata. Le due cose insieme l'hanno reso 2,6 volte più veloce della prima versione, che usava una `HashMap` (11,5 ms per percorso sul livello grande). Un percorso che attraversa un livello da 200 m costa ancora qualche millisecondo: per mappe così grandi serve una gerarchia (vedi "Cosa manca").
- **Input.** 200 azioni con 3 binding ciascuna costano circa 25 µs a frame. Un gioco vero ne ha una ventina: pochi microsecondi.

Nella demo (arena di 20 × 20 m, 11 collider statici) la navmesh ha 88 × 88 celle e 5354 superfici calpestabili in 5 regioni: il pavimento e le cime dei quattro pilastri. Nella build di sviluppo si genera in 1,9 ms. Un percorso da un angolo all'altro passa per la rampa e costa 0,5 ms in debug (`oxide.nav.path` dal vivo).

## BRP

Le costanti sono in `oxide_protocol::gameplay::methods` e i parametri nello stesso modulo. Nei giochi senza la feature `gameplay` i metodi non esistono.

| metodo | parametri | risposta |
|---|---|---|
| `oxide.gameplay.state` | `{"command": "start" \| "pause" \| "resume" \| "toggle_pause" \| "menu"}` facoltativo | `state`, `mode`, `match`, `time_left` |
| `oxide.gameplay.save` | `{"slot": "quick", "label": "..."}` | `{"queued": true}` (l'esito in `oxide.gameplay.saves`) |
| `oxide.gameplay.load` | `{"slot": "quick"}` | `{"queued": true}` |
| `oxide.gameplay.saves` | nessuno | `directory`, `pending`, `last_message`, `slots` |
| `oxide.input.actions` | nessuno | contesti, azioni con binding (anche come testo), valori correnti, rimappatura in ascolto |
| `oxide.input.rebind` | `{"action", "slot", "source": {"Key": "KeyJ"}}` oppure `{"action", "slot", "listen": true}` | etichetta del binding |
| `oxide.input.inject` | `{"action", "value": [x, y] \| null, "tap": bool}` | azioni tenute |
| `oxide.nav.debug_draw` | `{"enabled": bool}`, oppure nessun parametro per invertire | `{"enabled": bool}` |
| `oxide.nav.info` | `{"polygons": bool}` facoltativo | stato, impostazioni e, se chiesti, i quadrilateri `[[x, y, z]; 4]` per disegnarla nell'editor |
| `oxide.nav.path` | `{"from": [x, y, z], "to": [x, y, z]}` | `found`, `points`, `length`, `micros` |
| `oxide.nav.rebuild` | nessuno | `{"queued": true}` |
| `oxide.ai.agents` | nessuno | entità con albero o macchina: nome, albero, azione, stato |
| `oxide.ai.inspect` | `{"entity": <bit dell'Entity>}` | albero con l'esito di ogni nodo (indice, profondità, etichetta), azione in corso, macchina a stati, blackboard |
| `oxide.ai.define` | `{"kind": "behavior_tree" \| "state_machine", "name", "ron"}` | registra o sostituisce la definizione; gli agenti di quell'albero ripartono da capo |

Il pannello dell'editor che usa questi metodi lo farà la sessione dell'editor. Intanto si chiamano con `game.brp`:

```powershell
oxide editor game.brp '{"method": "oxide.ai.inspect", "params": {"entity": 4294967339}}' --port 17803
```

## Player controllers

`oxide_gameplay::character` (in the prelude) has the controllers of another engine's
First Person and Third Person templates, as components set up in the level:

| Component | On | What it does |
|---|---|---|
| `FirstPersonController` | the player (adds a `CharacterController` capsule) | WASD walk (`walk_speed`), Shift run (`run_speed`), Space jump (`jump_speed`), relative to where the camera looks |
| `FirstPersonCamera` | a camera | sits at the player's eyes (`eye_height` of the controller), turns with the mouse (`sensitivity`, `max_pitch_degrees`) |
| `ThirdPersonController` | the player | the same keys relative to the camera; turns towards where it walks (`turn_rate`) |
| `ThirdPersonCamera` | a camera | orbits the player with the mouse (`yaw_degrees`, `pitch_degrees` and limits), zooms with the wheel (`distance`, `min_distance`, `max_distance`) |

They run in `GameplaySystems` (only in `GameState::Playing`: a game without a
main menu sets `GameMode { start_in_menu: false, .. }`) and, in the editor,
only during Play, so the level does not change while it is edited. While they
play they capture the mouse; Shift+F1 frees it in the editor, Esc in a game
running on its own (a click captures it again). Animation stays in the game:
the Third Person template's `src/player.rs` sets the Mannequin's `speed`,
`grounded` and `jump` from `CharacterState`. The First Person, Third Person
and Landscape templates use them ([gameplay.md](gameplay.md)).

## La demo: `games/gameplay_demo`

| cosa | dove |
|---|---|
| input | azioni `move`, `jump`, `pause`, `restart`, `confirm`, `back`, `quick_save`, `quick_load` in tre contesti (`gameplay`, `menu`, `system`); il salto si rimappa dal menu di pausa (`input.rs`) |
| stati | menu principale, partita *Coin Rush* (150 s, 3 vite, rinascita invulnerabile per 2,5 s), pausa, fine partita; UI in inglese (`ui.rs`) |
| salvataggi | F5 / F9 e menu di pausa; *Continue* nel menu principale |
| macchina a stati | le guardie rosse, `Content/ai/guard.fsm.ron`: Patrol → Chase → Return |
| navmesh + behavior tree | il cacciatore viola (`hunter.rs`, `Content/ai/hunter.bt.ron`): gira gli angoli dell'arena sulla navmesh; se ti vede (raggio della fisica, i pilastri lo nascondono) ti insegue, se ti perde va a controllare dove ti ha visto |

I test della demo usano l'app completa (`App::finish`) con fisica e framework veri. Coprono:

- movimento e salto;
- vittoria e nuova partita;
- vite e rinascita;
- macchina a stati delle guardie;
- il cacciatore che aggira un muro sulla navmesh, che vede e cattura, che non vede dietro un pilastro.

## Cosa manca

- **Navmesh grandi.** Per livelli oltre qualche centinaio di metri per lato servono una gerarchia di regioni o poligoni veri con `polyanya`. Servono anche la rigenerazione a tile (oggi si rigenera tutto) e gli ostacoli dinamici (casse) come costi invece che come parte della geometria.
- **Più giocatori locali.** Oggi l'input somma tutti i gamepad in un unico giocatore.
- **Debug draw nell'editor.** Il disegno della navmesh è nel gioco (gizmo). Un disegno nel pannello dell'editor può usare `oxide.nav.info` con `polygons: true`.
- **Behavior tree.** Mancano il nodo `Parallel` e i sottoalberi per nome. Le definizioni RON si caricano con `include_str!` o da file; un `AssetLoader` con ricarica a caldo è un passo successivo.
