# Fisica

La fisica di Oxide sta nel crate `crates/oxide_physics`. Il motore sotto è
**Rapier** (`bevy_rapier3d` 0.37, `rapier3d` 0.36), scelto con il benchmark
qui sotto. Il gioco non usa tipi di Rapier. Usa i componenti, la `SystemParam`
e il character controller di `oxide_physics`. Così il motore si può cambiare
senza toccare i giochi né le scene salvate.

`OxidePlugins` aggiunge `OxidePhysicsPlugin` da solo grazie alla feature
`physics` di `oxide_runtime`, attiva di default. Un gioco senza fisica la
spegne con `default-features = false`.

## La scelta: Rapier o Avian

Su crates.io, a dicembre 2026, entrambi supportano Bevy 0.20:

| crate | versione | Bevy |
|---|---|---|
| `avian3d` | 0.8.0 (20/10/2026) | `^0.20` |
| `bevy_rapier3d` | 0.37.0 (10/10/2026) | `^0.20` (con `rapier3d` 0.36.1) |

Si è misurato con le feature parallele attive:

- Rapier: `parallel` e `simd8`. `simd-stable` non esiste più dalla 0.2x di
  Rapier: lo sostituisce `simd8`.
- Avian: `parallel`, che attiva `bevy/multi_threaded` e `parry3d/parallel`.

### Il benchmark

Il codice sta in `crates/oxide_physics/examples/` (`bench_rapier.rs`,
`bench_avian.rs` e la parte comune in `bench_common/`). I due binari
costruiscono le stesse scene con le stesse posizioni. Per ripetere tutto:

```powershell
pwsh crates/oxide_physics/bench.ps1 -Threads "1,4,16,32"
```

Oppure una misura sola:

```powershell
cargo run --release -p oxide_physics --example bench_rapier -- --scene pile --threads 4
```

Come funziona:

- **App**: `MinimalPlugins` senza finestra. Il tempo avanza di 1/60 s a ogni
  `update` e la fisica gira nello schedule fisso, quindi un `update` è un
  passo. Prima della misura ci sono 30 passi di riscaldamento.
- **Scena `pile`**: 4000 corpi dinamici (metà box, metà sfere) cadono in una
  vasca e si impilano, per 600 passi (10 s simulati). Si misura tutta la
  storia: caduta, urti, pila che si assesta.
- **Scena `queries`**: 20 000 collider statici (box e sfere) in una griglia 3D.
  A ogni passo ci sono 10 000 raycast, 2000 shape cast (sfera) e 2000 query di
  overlap (box). Le query sono divise in blocchi sul `ComputeTaskPool` con
  `par_chunk_map`, come può fare un gioco con `PhysicsQuery`. Entrambi i
  motori trovano gli stessi 14 819 contatti: le scene sono identiche.
- **Thread**: il pool di calcolo di Bevy riceve esattamente N thread, e anche
  il pool globale di rayon (lo usano Rapier e parry). Attenzione:
  `TaskPoolOptions::with_num_threads(n)` divide n fra i pool IO, async e
  compute, quindi non va bene per questa misura.
- **Core usati**: il tempo di CPU del processo diviso il tempo di parete. Dice
  quanti core hanno lavorato davvero. I thread di rayon girano a vuoto per un
  attimo prima di dormire, quindi il valore è un po' ottimista.
- **Ripetizioni**: ogni combinazione gira 2 volte e si tiene la più veloce,
  perché il rumore della macchina può solo rallentare. Lo script aspetta che
  non ci siano compilazioni in corso.

Macchina: AMD Ryzen 9 5950X (16 core, 32 thread), Windows 11, Rust 1.100.1,
profilo `release`.

### Risultati

`ms/passo` è la media su tutti i passi. `passi/s` è 1000 / media, cioè gli
"FPS" di una app che facesse solo fisica.

| motore | scena | corpi | thread | ms/passo (media) | mediana | p95 | passi/s | query ms | core usati | note |
|---|---|---|---|---|---|---|---|---|---|---|
| avian | pile | 4000 | 1 | 44.656 | 45.154 | 56.983 | 22 | - | 0.97 | substeps 6 |
| avian | pile | 4000 | 4 | 26.655 | 27.040 | 34.944 | 38 | - | 2.19 | substeps 6 |
| avian | pile | 4000 | 16 | 21.478 | 21.349 | 28.139 | 47 | - | 3.29 | substeps 6 |
| avian | pile | 4000 | 32 | 21.842 | 21.586 | 28.756 | 46 | - | 3.79 | substeps 6 |
| **rapier** | pile | 4000 | 1 | **23.500** | 23.923 | 28.189 | 43 | - | 1.00 | solver iterations 4 |
| **rapier** | pile | 4000 | 4 | **8.042** | 8.170 | 9.856 | 124 | - | 3.01 | solver iterations 4 |
| **rapier** | pile | 4000 | 16 | **6.520** | 6.009 | 10.207 | 153 | - | 8.95 | solver iterations 4 |
| rapier | pile | 4000 | 32 | 7.399 | 7.207 | 9.398 | 135 | - | 16.64 | solver iterations 4 |
| avian | queries | 20000 | 1 | 23.690 | 23.607 | 28.562 | 42 | 22.109 | 0.95 | substeps 6 |
| avian | queries | 20000 | 4 | 6.022 | 5.973 | 6.619 | 166 | 4.848 | 3.26 | substeps 6 |
| avian | queries | 20000 | 16 | 2.816 | 2.794 | 3.154 | 355 | 1.762 | 7.49 | substeps 6 |
| avian | queries | 20000 | 32 | 2.575 | 2.558 | 2.899 | 388 | 1.520 | 7.75 | substeps 6 |
| rapier | queries | 20000 | 1 | 28.366 | 28.111 | 33.466 | 35 | 23.538 | 0.96 | solver iterations 4 |
| rapier | queries | 20000 | 4 | 10.139 | 9.954 | 11.560 | 99 | 5.549 | 2.61 | solver iterations 4 |
| rapier | queries | 20000 | 16 | 6.216 | 6.227 | 7.031 | 161 | 1.979 | 4.77 | solver iterations 4 |
| rapier | queries | 20000 | 32 | 5.968 | 5.930 | 6.653 | 168 | 1.695 | 4.65 | solver iterations 4 |

Prova di parità (`bench.ps1 -Engines avian -Scenes pile -Extra "--substeps 4"`): i default dei due motori sono diversi (Avian 6 sottopassi,
Rapier 4 iterazioni del solver). Con Avian a 4 sottopassi (`--substeps 4`) la
scena `pile` fa 46,8 ms a 1 thread e 22,8 ms a 16 thread. Non cambia niente: il
tempo di Avian non sta nel solver.

### Lettura dei numeri

- **Simulazione (pile)**: vince Rapier, di molto. È 1,9 volte più veloce a un
  thread e 3,3 volte a 16. Soprattutto scala: arriva a ~9 core utili, mentre
  Avian si ferma a ~3,5 e da 16 a 32 thread non guadagna più niente. Il p95 di
  Rapier a 16 thread (10 ms) sta sotto la media di Avian a qualunque numero di
  thread.
- **Query (queries)**: le query in sé costano uguale (22,1 contro 23,5 ms a un
  thread, 1,5 contro 1,7 ms a 32) e scalano uguale. Avian vince sul passo
  della scena: con 20 000 collider statici fermi, bevy_rapier spende 3-4 ms a
  passo a sincronizzare le entità (propagazione dei transform e controlli dei
  cambiamenti su tutte), Avian circa 1 ms.
- **SMT**: con Rapier 32 thread fanno peggio di 16 (7,4 contro 6,5 ms) e
  bruciano il doppio della CPU. Per questo `oxide_physics` dà al pool di rayon
  un thread per core fisico (vedi sotto).

### La scelta: Rapier

In un gioco il costo che fa saltare il frame è la simulazione: corpi che
cadono, si urtano, si impilano. Lì Rapier è 2-3 volte più veloce ed è l'unico
dei due che usa davvero una CPU da 16 core. Sulle query i due sono alla pari.
Lo svantaggio di Rapier è un costo fisso per collider statico nella
sincronizzazione ECS: circa 0,2 µs ciascuno a passo, cioè 3-4 ms con 20 000
collider separati. Pesa solo nei livelli fatti di decine di migliaia di
collider statici separati. Per la geometria di un livello conviene comunque un
collider trimesh unico (`Collider::TrimeshFromMesh`), e allora il costo
sparisce. Contro Avian restano due cose: l'integrazione con l'ECS è meno
naturale e i tipi sono di un crate esterno. `oxide_physics` copre entrambe.

## Multithreading

- **Rapier**: con la feature `parallel` il solver e la fase di collisione
  girano sul pool globale di rayon. `OxidePhysicsPlugin` lo configura con un
  thread per core fisico, stimato come metà dei processori logici dalle 8
  unità in su: 16 thread sul 5950X, la misura migliore. `RAYON_NUM_THREADS`
  sceglie a mano. `simd8` usa i vettori SIMD larghi nel solver.
- **Bevy**: `oxide_runtime` imposta `TaskPoolPlugin` con
  `oxide_physics::task_pool_options()`. IO e async compute prendono al più 2
  thread ciascuno, invece dei 4 di default, e il resto va al pool di calcolo.
  È quello che eseguono i sistemi in parallelo, i `par_iter` e le query
  divise con `par_chunk_map`. Sul 5950X sono 28 thread invece di 24. Con meno
  di 8 processori logici resta la ripartizione di Bevy.
- **Verifica**: la colonna "core usati" sopra. Con Rapier a 16 thread lavorano
  ~9 core; le query parallele su `PhysicsQuery` ne usano ~5-8.

## API in breve

```rust
use bevy::prelude::*;
use oxide_runtime::physics::*; // oppure oxide_physics::*

fn setup(mut commands: Commands) {
    // Statico: pavimenti, muri.
    commands.spawn((
        RigidBody::Static,
        Collider::Cuboid { size: Vec3::new(20.0, 0.2, 20.0) },
        Transform::from_xyz(0.0, -0.1, 0.0),
    ));
    // Dinamico, con massa, materiale e velocità leggibile/scrivibile.
    commands.spawn((
        RigidBody::Dynamic,
        Collider::Sphere { radius: 0.4 },
        Mass(4.0),
        PhysicsMaterial { friction: 0.4, restitution: 0.4 },
        Damping { linear: 0.1, angular: 0.1, gravity_scale: 1.0 },
        Velocity::default(),
        Transform::from_xyz(0.0, 3.0, 0.0),
    ));
    // Sensore: non blocca, manda TriggerEntered/TriggerExited.
    commands.spawn((
        RigidBody::Static,
        Collider::Cuboid { size: Vec3::splat(2.0) },
        Sensor,
        CollisionLayers::new(0b10, u32::MAX),
        Transform::default(),
    ));
}
```

### Componenti

I componenti sono `Reflect`: compaiono nell'inspector e si salvano nelle scene.

| componente | cosa fa |
|---|---|
| `RigidBody` | `Dynamic`, `Static` o `Kinematic`. Un corpo cinematico si muove con il `Transform`. |
| `Collider` | `Cuboid { size }`, `Sphere { radius }`, `Capsule { radius, height }`, `Cylinder { radius, height }` (asse Y, misure complete), `ConvexFromMesh` e `TrimeshFromMesh` (dalla `Mesh3d` dell'entità). La scala del `Transform` si applica. |
| `PhysicsMaterial` | `friction`, `restitution`. |
| `Mass(kg)` | Massa del collider. Senza, la massa viene dal volume. |
| `Damping` | `linear`, `angular`, `gravity_scale`. |
| `Sensor` | Trigger: non blocca. Gli eventi arrivano come messaggi `TriggerEntered { sensor, other }` e `TriggerExited`. |
| `CollisionLayers` | `memberships` e `filters` a 32 bit. Due collider si toccano se ciascuno appartiene a un layer filtrato dall'altro. |
| `Velocity` | `linear`, `angular`. Riporta la velocità dopo ogni passo; scritta dal gioco vale dal passo dopo. |

Il passo di fisica è il set `PhysicsSystems` in `FixedUpdate`. Il gameplay a
passo fisso che muove corpi va `.before(PhysicsSystems)`, chi legge i risultati
`.after(PhysicsSystems)`. Le impostazioni globali stanno nella risorsa
`PhysicsSettings`: `gravity`, `solver_iterations`, `debug_draw`.

### Interrogazioni

`PhysicsQuery` è una `SystemParam` di sola lettura e si può usare da più
thread:

```rust
fn aim(query: PhysicsQuery, player: Single<(Entity, &Transform), With<Player>>) {
    let (me, at) = *player;
    let filter = QueryFilter::excluding([me]);
    if let Some(hit) = query.raycast(at.translation, at.forward(), 50.0, &filter) {
        info!("colpito {:?} a {} m", hit.entity, hit.distance);
    }
    let _ = query.shape_cast(&Collider::Sphere { radius: 0.3 }, at.translation, Quat::IDENTITY, Dir3::NEG_Y, 2.0, &filter);
    let _ = query.overlap(&Collider::Sphere { radius: 3.0 }, at.translation, Quat::IDENTITY, &filter);
}
```

Metodi: `raycast`, `raycast_all`, `shape_cast`, `overlap` e `point`.
`QueryFilter` ha `layers`, `exclude` ed `exclude_sensors`.

### Character controller

```rust
commands.spawn((
    CharacterController { max_slope_degrees: 45.0, step_height: 0.3, ..default() },
    Collider::Capsule { radius: 0.4, height: 1.8 }, // facoltativo: è il default
    Transform::from_xyz(0.0, 0.9, 0.0),
));

fn drive(mut q: Query<(&mut CharacterInput, &CharacterState)>) {
    for (mut input, state) in &mut q {
        input.velocity = Vec3::new(3.0, 0.0, 0.0); // orizzontale, m/s
        if state.grounded { input.jump_speed = 6.0; }
    }
}
```

È un controller cinematico (move-and-slide). Sale le pendenze fino a
`max_slope_degrees` e oltre scivola. Sale i gradini fino a `step_height`.
Resta agganciato al suolo in discesa entro `snap_distance`. Applica gravità
e salto. Spinge i corpi dinamici con una "massa" `push_mass` (80 kg di
default). `CharacterState` dice se è a terra, la normale del suolo e la
velocità effettiva. Sotto c'è il `KinematicCharacterController` di Rapier.
I personaggi non sono interpolati: con l'interpolazione attiva nell'app
completa (dopo `App::finish`) il controller perdeva circa il 40% dello
spostamento (6 m/s diventavano ~3,7). Trovato e misurato dal gameplay
framework; la causa esatta fra bevy_rapier e l'interpolazione resta da capire.

### Passo fisso e interpolazione

La fisica gira nel `FixedUpdate` di Bevy, 64 Hz di default. Il passo di Rapier
segue `Time<Fixed>` anche se il gioco lo cambia. I corpi dinamici e cinematici
hanno l'interpolazione di `bevy_transform_interpolation` fra gli ultimi due
passi, quindi il rendering a frequenza libera è fluido. Un `Transform`
cambiato in `Update` è un teletrasporto: non viene interpolato. Vale anche per
i personaggi: il controller riparte dalla posizione nuova invece di riportarli
dov'erano (nuova partita, rinascita, caricamento di un salvataggio).

Attenzione nei test: `App::update` da solo non chiama `App::finish`, e
l'interpolazione si completa lì. Per riprodurre il gioco vero, chiamare
`app.finish(); app.cleanup();` prima del primo `update`.

### Scene e hot-restart

Si salvano solo i nostri componenti. I componenti interni del motore (type path
in `oxide_physics::ENGINE_TYPE_PREFIXES`: `bevy_rapier3d::`, `rapier3d::`,
`parry3d::`, `bevy_transform_interpolation::`) restano fuori dalle scene e
dallo snapshot dell'hot-restart, perché si ricostruiscono dai nostri.

## Editor

- **Pausa**: l'editor ferma il tempo virtuale (`oxide.simulation.set`), quindi
  `FixedUpdate` e la fisica non girano. È ferma anche all'avvio nell'editor,
  finché non si preme Play.
- **Debug draw**: disegna nel viewport i contorni dei collider (con i gizmo di
  Bevy). Metodo BRP:

  | metodo | parametri | risposta |
  |---|---|---|
  | `oxide.physics.debug_draw` | `{"enabled": bool}`, oppure nessun parametro per invertirlo | `{"enabled": bool}`, lo stato attuale |

  La costante è `oxide_protocol::methods::PHYSICS_DEBUG_DRAW` e i parametri
  sono in `oxide_protocol::PhysicsDebugDraw`. In un gioco senza fisica il
  metodo non esiste: BRP risponde "method not found". Il pulsante e il comando
  di controllo nell'editor li aggiunge la sessione dell'editor. Intanto si
  chiama così:

  ```powershell
  oxide editor game.brp '{"method": "oxide.physics.debug_draw", "params": {"enabled": true}}'
  ```

  Passa per il metodo di controllo `game.brp`, la chiamata BRP grezza al
  gioco.

  Limite noto: Rapier crea i suoi collider nel primo passo fisso. Un gioco
  avviato dall'editor parte in pausa, quindi fino al primo Play il debug draw
  non ha niente da disegnare. Dopo, anche in pausa, mostra lo stato
  dell'ultimo passo.
- **Inspector**: tutti i componenti sopra, più `PhysicsSettings` (risorsa) e lo
  stato del character controller. Si vedono anche i componenti di Rapier: sono
  dettagli interni, da non modificare.

## Prova: `games/gameplay_demo`

Nel gioco demo il personaggio usa `CharacterController`. Pavimento, muri,
pilastri, un gradino da 25 cm e una rampa da 15° sono collider statici. Tre
casse e una palla sono dinamiche: si spingono camminandoci contro e tornano al
loro posto a ogni nuova partita (`Pushable`). I nemici seguono ancora le loro
regole semplici. I test del gioco girano con la fisica vera (`MinimalPlugins`
più `OxidePhysicsPlugin`) e coprono anche il gradino e la spinta di una cassa.

Verifica nell'editor (porta di controllo propria, `oxide editor launch --game
target/debug/gameplay_demo.exe`):

- `entity.components` su "Crate 1" mostra i nostri `RigidBody`, `Collider`,
  `Mass` e `PhysicsMaterial` accanto ai componenti tradotti di Rapier. In
  pausa `ReadMassProperties` resta a zero: nessun passo di fisica.
- `oxide.physics.debug_draw` risponde `{"enabled": true}`. Dopo Play i
  contorni dei collider compaiono nel viewport (`editor.screenshot
  window=viewport`).
- Con `ScriptedInput` il personaggio cammina verso la cassa e la spinge da
  (2, 2) a (2,9, 3,0), restando a terra (y = 0,51, cioè l'offset di 1 cm).
