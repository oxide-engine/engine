# Tarsia: linguaggio di gameplay (`.ox`)

Stato: **Nucleo VM/Compiler, Multi-file, `system` Regista/Batch, `@cvar` su `TarsiaRegistry`, Binding nativi (`NavAgent`/`Physics`), `#[tarsia_fn]`, Colonne ECS dinamiche, AI di `gameplay_demo` in `.ox` (rimossi `hunter.bt.ron` e `guard.fsm.ron`), Packing `.ox` → `tarsia.oxbc` in `oxide_import`/`oxide package` e CLI completati su `dev`**. Prossimi passi: pannello Details UI sugli override `.ox` (lato `oxide_editor`), runtime dei grafi Live (`patch`/`signal`/`bind` dopo avvio modulo Live), debugger task sospesi, eventuale backend Cranelift e **(più avanti) integrazione VS Code / LSP esterno**.

Tarsia è il linguaggio di programmazione per il gameplay di OxideEngine, accanto a [Facet](facet.md) e [Patina](patina-plan.md). I file sorgente usano l'estensione `.ox`; il bytecode compilato negli archivi `.oxpak` usa `.oxbc`.

## Perché

Oggi il gameplay si scrive in Rust ([gameplay.md](gameplay.md)) più file separati `.bt.ron` e `.fsm.ron` ([gameplay-framework.md](gameplay-framework.md)). Dal salvataggio al gioco di nuovo attivo passano **24–55 secondi** di compilazione, e un singolo nemico come il cacciatore della demo ([hunter.rs](../games/gameplay_demo/src/hunter.rs)) è diviso fra struct Rust, stringhe nel `Blackboard` e albero RON.

Tarsia risolve insieme cinque problemi:

1. **Meno di un secondo dal salvataggio all'effetto**, senza riavviare il processo e senza perdere lo stato della partita.
2. **Tempo, stati e reattività nel linguaggio**: script, macchine a stati e behavior tree diventano un solo modello mentale; spariscono `.bt.ron`, `.fsm.ron` e `Blackboard` a stringhe, mentre l'editor disegna comunque il grafo leggendo l'AST e lo stato live.
3. **Multithreading e determinismo per costruzione**: chi scrive non vede lock, mutex né ordine dei sistemi; la simulazione gira su tick fisso ed è riproducibile a parità di input.
4. **Zero garbage collector e zero allocazioni heap per i task**: lo stato asincrono di ogni entità vive piatto nella sua colonna ECS, pronto per salvataggi istantanei e **Time-Travel debug** nell'editor.
5. **Isolamento fin dal giorno uno**: la VM è capability-based e con budget d'istruzioni per tick, pronta sia per agenti AI via CLI/BRP sia per mod dei giocatori.

Tarsia non sostituisce Rust: fisica, rendering, audio, navmesh e sistemi da decine di migliaia di entità pesanti restano in Rust; i due mondi si chiamano a vicenda.

---

## Panoramica del linguaggio

### 1. Componenti, stati e condizioni continue

Un `component` definisce insieme i dati (esposti in Details e salvati nei livelli) e il comportamento nel tempo di un'entità. I blocchi usano le graffe `{}` senza punto e virgola obbligatorio.

Il cacciatore della demo (175 righe di Rust + `hunter.bt.ron` + `Blackboard`) diventa:

```rust
// Content/scripts/hunter.ox
component Hunter requires NavAgent {
    /// Distanza massima a cui vede il giocatore.
    @range(0.0..50.0) @unit("m")
    sight: float = 7.0
    chase_speed: float = 3.3
    patrol_speed: float = 2.2
    waypoints: [vec3] = []

    private last_seen: vec3? = none

    initial state Patrol {
        when let player = visible_player() {
            become Chase(player)
        }

        loop {
            for point in waypoints {
                NavAgent.move_to(point, speed: patrol_speed)
                wait 0.8s
            } else {
                wait tick
            }
        }
    }

    state Chase(target: entity) {
        sustained can_see(target) {
            loop {
                last_seen = target.Transform.position
                NavAgent.follow(target, speed: chase_speed)
                wait tick
            }
        }

        if let pos = last_seen {
            become Investigate(pos)
        } else {
            become Patrol
        }
    }

    state Investigate(pos: vec3) {
        when let player = visible_player() {
            become Chase(player)
        }
        defer { last_seen = none }

        NavAgent.move_to(pos, speed: chase_speed)
        wait 1.5s
        become Patrol
    }

    fn visible_player() -> entity? {
        let player = find_single(Player)?
        if can_see(player) { player } else { none }
    }

    fn can_see(target: entity) -> bool {
        let eye = Transform.position + vec3(0.0, 0.3, 0.0)
        let goal = target.Transform.position + vec3(0.0, 0.3, 0.0)
        distance(eye, goal) <= sight
            && !Physics.raycast_any(eye, goal, ignore: [self, target])
    }
}
```

Costrutti temporali e di stato:

| Costrutto | Semantica |
|---|---|
| `initial state Nome` / `state Nome(params)` | Stati mutua-esclusivi del componente o del sistema; l'editor li disegna come grafo e mostra quello attivo |
| `become AltroStato(...)` | Salto divergente (non ritorna mai alla riga successiva): annulla i task attivi dello stato corrente, esegue i suoi `defer` in ordine inverso ed entra nel nuovo stato |
| `when condizione { ... }` | Guardia continua rivalutata a ogni tick fisso prima di avanzare il corpo dello stato; appena vera scatta il blocco (tipicamente un `become`) |
| `sustained condizione { ... }` | Esegue il corpo finché `condizione` resta vera a ogni tick; appena diventa falsa interrompe il corpo, esegue eventuali `defer` interni e prosegue alla riga successiva |
| `wait 1.5s`, `wait tick`, `wait until cond`, `wait forever` | Sospende il task corrente sul tempo virtuale di gioco (fermo in pausa) |
| `race { ... }` | Avvia tutti i rami insieme; termina appena il primo finisce e annulla gli altri |
| `sync { ... }` | Avvia tutti i rami insieme; termina quando tutti hanno finito |
| `defer { ... }` | Garantito in uscita dal blocco sia per completamento normale sia per cancellazione/`become`/morte dell'entità |

### 2. Eventi (`send`), richieste (`ask`) e interfacce

Niente ereditarietà OOP (`extends`). Il polimorfismo tra entità diverse passa per `requires` e per `interface` leggere che raggruppano `event` (fire-and-forget) e `request` (con risposta):

```rust
// Content/scripts/collectable.ox
pub interface Collectable {
    request Claim(by: entity) -> int
}

pub event Damage(amount: float, by: entity?)

component Coin implements Collectable {
    points: int = 1
    private claimed: bool = false

    on Claim(by) -> int {
        if claimed { return 0 }
        claimed = true
        despawn(self)
        points
    }
}
```

Dentro un task o un handler di `Player`:

```rust
on CollisionStarted(other) {
    // Se due giocatori toccano la stessa moneta nello stesso tick, 'ask' sospende
    // di 1 fase e fa decidere a 'Coin' un solo vincitore in ordine deterministico.
    if let gained = ask Claim(self) from other, gained > 0 {
        score += gained
    }
}
```

### 3. Sistemi (`system`): Registi di livello e Batch ECS

Un `system` non è attaccato a un'entità: vive a livello di mondo/scena (visibile nelle *World Settings* dell'editor e serializzato nei salvataggi come risorsa), evitando entità vuote fittizie tipo `_GameManager`. Copre due ruoli:

#### Sistema Regista (regole di partita e flussi globali nel tempo)

```rust
// Content/scripts/waves.ox
use enemies.HunterPrefab

system WaveDirector {
    @range(1s..60s)
    rest_time: Duration = 8s
    enemies_per_wave: int = 3
    private current_wave: int = 0

    initial state Idle {
        on MatchStarted {
            current_wave = 0
            become Preparing
        }
    }

    state Preparing {
        wait rest_time
        current_wave += 1
        let total = enemies_per_wave * current_wave

        for sp in entities(with: EnemySpawnPoint).shuffled().cycled().take(total) {
            spawn HunterPrefab { Transform.position: sp.Transform.position }
            wait 0.25s
        }
        become Fighting
    }

    state Fighting {
        when count(Hunter) == 0 {
            send WaveCleared(current_wave)
            become Preparing
        }
    }
}
```

#### Sistema Batch (iterazione parallela sulle colonne ECS)

```rust
// Content/scripts/hazards.ox
use combat.{Damage, Damageable}

component Spinner { speed: Angle = 180deg }
component LavaZone { dps: float = 25.0, radius: float = 4.0 }

system WorldHazards {
    on tick(dt: Duration) {
        // Muta solo l'entità corrente -> compilato in par_iter_mut su tutti i core
        for e in entities with mut Transform, Spinner {
            e.Transform.rotate_y(e.Spinner.speed * dt.seconds())
        }

        // Clausola 'within' -> abbassata automaticamente a query sul BVH spaziale
        for lava in entities with Transform, LavaZone {
            for target in entities with Damageable within lava.LavaZone.radius of lava.Transform.position {
                send Damage(lava.LavaZone.dps * dt.seconds(), by: lava) to target
            }
        }
    }
}
```

### 4. Le quattro forme intelligenti di `for`

Non esiste una keyword separata `foreach`: `for` copre quattro casi ottimizzati dal compilatore:

1. **Collezioni e adattatori inline con `else`:**
   `for x in list { ... } else { ... }` supporta catene senza allocazioni (`.enumerate()`, `.cycled()`, `.take(n)`, `.shuffled()`, `.filter(...)`). Il ramo `else` gira solo se la sequenza era vuota.
2. **Query ECS tipizzate e spaziali:**
   `for e in entities with mut A, B without C within r of pos { ... }` raffina il tipo di `e` a `entity<A, B>` (accesso diretto alle colonne contigue senza `?`), usa il BVH per `within` (evitando scansioni $O(N \times M)$) e parallelizza in automatico nei `system` quando le scritture sono locali a `e`. Quando non serve l'ID dell'entità si può destrutturare per tipo: `for (mut tf: Transform, spin: Spinner) in entities { ... }`.
3. **Interpolazione nel tempo (`over`):**
   ```rust
   for t in over(1.2s, ease: cubic_in_out) {
       Transform.position = lerp(closed_pos, open_pos, t)
   }
   ```
   Sospende di un tick a ogni passo e garantisce `t == 1.0` esatto all'ultimo giro.
4. **Concorrenza strutturata sulle collezioni (`sync for` / `race for`):**
   ```rust
   sync for door in arena_doors (max: 8) {
       open_heavy_door(door)
   }
   ```
   `sync for` avvia tutti gli elementi insieme e attende l'ultimo; `race for` attende il primo e annulla gli altri. Il limite costante `max: N` mantiene la memoria del task piatta e senza heap.

### 5. Moduli, funzioni condivise e `task ... requires`

Ogni file `.ox` sotto `Content/scripts/` è un modulo (es. `Content/scripts/ai/vision.ox` → `ai.vision`). Tutto è privato al file salvo `pub`; si importa con `use`. Ci sono tre livelli di riuso:

1. **Funzioni pure (`pub fn`):** matematica e logica sui soli argomenti; le `fn` sincrone possono essere ricorsive.
2. **Funzioni con lettura implicita del mondo (`pub fn`):** possono leggere componenti in snapshot e risorse di query (`Physics.raycast_any(...)`, `target.Transform?.position`) senza passare handle del mondo tra i parametri. Il compilatore deduce l'insieme di componenti letti e lo propaga ai sistemi chiamanti.
3. **Funzioni e task contestuali (`pub fn` / `pub task ... requires ...`):** agiscono su `self` richiedendo uno o più componenti:
   ```rust
   // Content/scripts/ai/patrol.ox
   pub task follow_waypoints(points: [vec3], speed: float, pause: Duration)
       requires NavAgent
   {
       for point in points {
           NavAgent.move_to(point, speed: speed)
           wait pause
       } else {
           wait forever
       }
   }
   ```
   Qualsiasi `component` che dichiari `requires NavAgent` può chiamare `follow_waypoints(...)`; il compilatore verifica il vincolo a compile-time e incorpora lo stato del task direttamente nella struct piatta del componente chiamante.

### 6. Creazione di entità (`spawn`)

Si può istanziare sia un Prefab dell'editor con override tipizzati, sia un insieme di componenti al volo verificando i `requires` a compile-time:

```rust
let rocket = spawn RocketPrefab {
    Transform.position: muzzle_pos,
    Projectile.owner: self,
}

let spark = spawn {
    Transform(position: hit_pos),
    Lifetime(0.4s),
}
```

---

## Tipi e memoria

- **Scalari e matematici:** `bool`, `int` (64 bit), `float` (32 bit, allineato a Bevy/`glam`), `string`, `vec2`, `vec3`, `vec4`, `quat`, `color`.
- **Unità dedicate:** `Duration` (`1.5s`, `200ms`, `tick`) e `Angle` (`90deg`, `0.5rad`). Distanze e velocità restano `float` / `vec3` compatibili 1:1 con `glam`, con `@unit("m")` / `@range(...)` come metadati per l'Inspector.
- **Riferimenti ECS e asset:** `entity`, `entity<A, B>` (raffinato), `asset<T>`, `prefab<T>`.
- **Assenza di `null`:** `T?` rappresenta un valore opzionale (`none` quando assente). Si estrae con `if let x = expr`, `let x = expr else { return }`, `expr?` o `expr ?? default`.
- **Composti per valore (zero GC):** `struct`, `enum` con dati, liste `[T]` e mappe `{K: V}` hanno **semantica di valore**: assegnarli non crea mai alias mutabili condivisi. Internamente liste, mappe e stringhe usano *small-buffer optimization* + *Copy-on-Write* (`Arc`), quindi copiarle costa $O(1)$ e non possono mai formare cicli (gli `entity` sono ID numerici con generazione, non puntatori).
- **Task non ricorsivi:** i `task` asincroni non possono chiamare sé stessi né formare cicli di chiamate asincrone (verificato sul grafo delle chiamate dal compilatore). Di conseguenza la dimensione massima dello stack asincrono di ogni `component` e `system` è una **costante nota a compile-time**: zero allocazioni sullo heap durante il gameplay.

---

## Modello d'esecuzione e aggancio a Bevy

### Orologio fisso e isolamento per fase

Tutto il codice Tarsia gira di default in `FixedUpdate` (es. 60 Hz) dentro `GameplaySystems`, con **input bufferizzato** dal motore (`just_pressed` non va mai perso tra un frame di rendering e un passo fisso). Per il solo smoothing visivo o di camera esiste `on frame(alpha: float)` in `Update`, che può mutare solo componenti marcati visuali/locali.

Ogni passo fisso è diviso in fasi deterministiche:

1. **Avanzamento stati e task (parallelo):**
   - un componente scrive **subito** solo i propri campi e i componenti `requires` della propria entità (se non letti da altri nello stesso gruppo; altrimenti le colonne lette da fuori espongono lo snapshot d'inizio fase);
   - tutte le letture su altre entità vedono lo **snapshot coerente d'inizio fase**;
   - `send`, `ask`, `spawn` e `despawn` scrivono in code thread-local senza contesa, timbrate con `(mittente, numero_progressivo)`.
2. **Consegna deterministica:**
   - le code thread-local vengono fuse e ordinate per `(mittente, numero_progressivo)`: l'esito è identico con 1 o 32 thread;
   - si applicano `spawn`/`despawn`, si eseguono gli handler `on Evento` e `on Request -> R`, e si depositano le risposte nei frame sospesi su `ask`, pronti per il tick successivo.

### Integrazione con Bevy 0.20.1

| Esigenza | Meccanismo in Bevy 0.20.1 |
|---|---|
| Componenti definiti da `.ox` a runtime | `ComponentDescriptor::new_with_layout` (campi dati + struct piatta di stato task) |
| Sistemi con accessi calcolati dal compilatore `.ox` | `QueryParamBuilder`, `DynParamBuilder`, `build_any_system` |
| Lettura/scrittura colonne per `ComponentId` | `FilteredEntityMut` / puntatori di colonna tipizzati dal descrittore `.ox` |
| Sostituzione dei sistemi in hot-reload | `Schedule::remove_systems_in_set` |
| Componenti Rust visibili a `.ox` | Automatico per ogni componente registrato con `Reflect` |
| Funzioni Rust esposte a `.ox` | Macro `#[tarsia_fn]`: i parametri ECS (`&PhysicsQuery`, `&CurrentNavMesh`) vengono iniettati dal motore e contati negli accessi del sistema |

Poiché i componenti creati con `ComponentDescriptor::new_with_layout` non hanno un `TypeId` Rust, `oxide_tarsia` mantiene un **`TarsiaRegistry`** parallelo al `TypeRegistry` di `bevy_reflect`: salvataggi JSON, snapshot di hot-restart, serializzazione livelli `.scn.ron` e metodi BRP per l'editor interrogano entrambi i registri in modo trasparente.

### Bytecode prima, Cranelift poi

| Backend | Salvataggio → effetto | Velocità stimata | Quando |
|---|---|---|---|
| VM a registri su bytecode tipizzato (`.oxbc`) | pochi ms | 15–40× più lenta di Rust nativo | Fase 1 |
| Cranelift JIT (in dev) / AOT (in `oxide-package`) | decine di ms | 1,5–3× più lenta di Rust nativo | Fase 4 (se le misure lo richiedono) |

Il bytecode `.oxbc` è già tipizzato e pensato per essere abbassato 1:1 all'IR di Cranelift senza riscrivere il front-end.

---

## Ricarica a caldo, Time-Travel e Sandbox

### Ricarica a caldo (< 1 s)

Al salvataggio di un `.ox`, l'editor (o `oxide-dev`) ricompila i moduli toccati e invia il delta via BRP:

- **Errore di compilazione:** diagnostica cliccabile nell'Output Log; il gioco continua a girare col codice precedente.
- **Campi del componente:** i campi con stesso nome e tipo mantengono il valore; `int` ↔ `float` si convertono; i campi nuovi prendono il default; i rimossi vengono scartati migrando la colonna in blocco.
- **Stati e task in corso:** ogni punto di sospensione (`wait`, `ask`, `over`) ha un ID strutturale stabile nello `state`. Se la firma dello stato attivo e i tipi delle variabili vive in quel `wait` combaciano, il task riprende da lì col codice nuovo; altrimenti la VM esegue i blocchi `defer` dello stato corrente e **riavvia pulito solo quello `state`** (senza azzerare i campi del componente), segnalandolo nell'Output Log.

### Time-Travel debug nell'editor

Poiché lo stato dei componenti `.ox` (inclusi i frame asincroni sospesi) è una sequenza piatta di byte priva di puntatori heap esterni, in modalità sviluppo il runtime può mantenere un **ring-buffer** degli ultimi $N$ tick fissi (es. 600 tick = 10 secondi a 60 Hz, pochi megabyte per centinaia di entità). Mettendo in pausa nell'editor, uno slider permette di scorrere indietro tick per tick vedendo nel viewport e nel grafo di Tarsia quale `state`, quale riga e quali valori di variabili hanno portato a una transizione.

### Isolamento e Mod

- Ogni invocazione di tick per entità ha un **contatore di istruzioni** massimo configurabile: un `loop {}` senza `wait` interrompe solo il componente colpevole riportando file e riga, senza bloccare il gioco né l'editor.
- La VM non espone syscall, filesystem, rete né puntatori raw: uno script può fare solo ciò che gli concedono le funzioni registrate nel suo profilo di capability (gioco base vs mod di terze parti).

---

## Architettura dei crate e strumenti

In accordo con le regole del workspace (`oxide_editor` non linka mai Bevy; vedi `Cargo.toml`), il crate `crates/oxide_tarsia` segue la stessa divisione di `oxide_render`:

| Modulo / Feature | Dipende da Bevy | Contenuto | Chi lo usa |
|---|---|---|---|
| `oxide_tarsia` (`default-features = false`) | **no** | Lexer, parser, AST, type-checker, inferenza accessi, compilatore `.oxbc`, estrattore del grafo stati, VM pura, Language Server (LSP) | `oxide_editor`, `oxide_cli`, `oxide_import`, `oxide_build` |
| `oxide_tarsia` (`features = ["bevy"]`) | **sì** | `TarsiaPlugin`, `TarsiaRegistry`, costruttore dinamico dei sistemi e colonne ECS, code `send`/`ask`, hot-reload, ring-buffer Time-Travel, handler BRP | `oxide_runtime` |

### Editor, CLI e BRP

- **Content Browser & Inspector:** creazione asset `.ox`; i componenti e i `system` compaiono in *Add Component* e *World Settings* con slider, unità (`@unit`) e tooltip dai doc-comment `///`.
- **Pannello Tarsia Graph:** disegna in automatico gli `state`, le guardie `when` e i blocchi `sustained` del file `.ox` selezionato, evidenziando dal vivo lo stato attivo e il tempo rimanente nei `wait` dell'entità ispezionata (sostituendo i vecchi pannelli BT/FSM quando la migrazione è completa).
- **LSP integrato:** diagnostica mentre si scrive, completamento di componenti/campi/eventi (anche quelli Rust `Reflect`), go-to-definition, rename.
- **CLI e BRP per agenti:**
  - `oxide tarsia check [--json]` — compila e valida tutti gli `.ox` del progetto in pochi millisecondi;
  - `oxide.tarsia.reload`, `oxide.tarsia.inspect`, `oxide.tarsia.rewind` via BRP.
- **Profiler:** tempo CPU per componente e per `system` `.ox`.

---

## Fasi

Ogni fase ha un criterio misurabile per passare alla successiva:

| Fase | Contenuto | Stato / Criterio |
|---|---|---|
| **1. Nucleo e prova di velocità** | `oxide_tarsia` core (parser, tipi, compilatore `.oxbc` binario `to_oxbc_bytes`/`from_oxbc_bytes`, VM a registri con budget istruzioni) + aggancio Bevy (`TarsiaScript`, `Transform`, snapshot isolati, ricarica a caldo) | **Superato su benchmark locale**: `bench_tarsia --release` registra `compile+check` in **317 us** (budget target < 200 ms) e **1.000 entità attive in 0.798 ms/tick** (media su 100 tick, target < 1 ms/tick) |
| **2. Tempo, stati e framework** | **Implementati**: `state`/`become`/`when`/`sustained`, `task`/`wait`/`race`/`sync`/`defer`, `over`, `fn`/`task` calls, `if let`/`let ... else`/`?`/`??`, `for` spaziali (`within`), `send`/`ask`/`spawn`/`despawn` deterministici, `TarsiaProject` multi-file con `use`, esecuzione `system` (Regista/Batch + Time-Travel), `TarsiaRegistry`, colonne ECS dinamiche (`ComponentDescriptor::new_with_layout`) + `TarsiaScript.overrides` salvabili nelle scene, binding runtime `NavAgent` (`move_to`/`follow`) e `Physics.raycast_any`, macro `#[tarsia_fn]` (`oxide_tarsia_macros`), integrazione `oxide_cvar` completa (`tarsia.*`, `cvar.get*` con esclusione `DEV` e `@cvar(...)` bidirezionale su `TarsiaRegistry`), anteprima sintassi Live (`patch`/`signal`/`bind`/`@node`) e **AI di `gameplay_demo` riscritta in [`hunter.ox`](../games/gameplay_demo/Content/ai/hunter.ox) e [`guard.ox`](../games/gameplay_demo/Content/ai/guard.ox)** (rimossi sia `hunter.bt.ron` sia `guard.fsm.ron`). **Da completare**: UI Details dedicata per gli override `.ox` (lato editor), esecuzione runtime dei grafi Live (`docs/live.md`), eventuale spostamento di monete/regole di `gameplay_demo` | 8/8 test core (`tarsia_core.rs`) + 7/7 test Bevy (`tarsia_bevy.rs`) + 15/15 test `gameplay_demo` verdi |
| **3. Strumenti e Time-Travel** | **Implementati**: analisi IDE/LSP nell'editor interno (con go-to-definition cross-file `tarsia://asset/...`), pannello grafo live degli stati, ring-buffer Time-Travel (`rewind` via `oxide.tarsia.rewind` e pulsante `Rewind -1s`), `oxide.tarsia.inspect`, `oxide.tarsia.set_field`, CLI `oxide tarsia check\|graph\|pack`. **Da fare più avanti**: integrazione VS Code / binario LSP esterno, pannello debugger task sospesi | Testato end-to-end su CLI (`check`, `graph`, `pack`) e suite `oxide_tarsia` |
| **4. Package e codice nativo** | **Implementati**: packing `.ox` → `.oxbc` via `oxide tarsia pack` **e** compilazione automatica `.ox` → `tarsia.oxbc` dentro `oxide_import` / `OxpakPackager` (`oxide package`) senza includere sorgenti `.ox` in `dist`, con caricamento runtime da `.oxpak`. **Da completare**: eventuale backend Cranelift JIT/AOT se richiesto da scene dense | 9/9 test `oxide_import` verdi (incluso `packager_compila_ox_in_oxbc_senza_sorgenti`) |
