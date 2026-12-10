# Animazione

L'animazione di Oxide sta nel crate `crates/oxide_animation`. `OxidePlugins` la
aggiunge da solo con la feature `animation` di `oxide_runtime`, attiva di
default; dal gioco si raggiunge come `oxide_runtime::animation`.

```rust
use oxide_runtime::animation::prelude::*;

commands.spawn((
    Name::new("Player"),
    CharacterController::default(),
    Animator::new("characters/mannequin/mannequin.oxanim"),
    Transform::from_xyz(0.0, 0.9, 0.0),
)).with_children(|p| {
    // Il modello glTF (un figlio qualsiasi con l'AnimationPlayer di Bevy).
    p.spawn((AssetInstance { path: "characters/mannequin/UAL1_Standard_RM.glb".into() }, Transform::from_xyz(0.0, -0.9, 0.0)));
});

fn drive(mut q: Query<(&mut Animator, &CharacterState)>) {
    for (mut animator, state) in &mut q {
        animator.set_float("speed", state.velocity.xz().length());
        animator.set_bool("grounded", state.grounded);
    }
}
```

## Manichino e clip

Servivano un manichino umanoide e animazioni vere, con una licenza che
permetta di metterli nei progetti e nel template. Le fonti, nell'ordine
richiesto:

| fonte | cosa c'è | uso |
|---|---|---|
| RGBMocap dell'utente (`N:\Projects\SurviveCanarias\Mocap\rgbmocap`, progetti in `S:\RGBMoCap\projects`) | 20 FBX di salita e discesa da un pick-up (Hilux), scheletro di Unreal (Manny: `pelvis`, `spine_01…05`, `neck_01…02`, 88 ossa), 30 fps, nessuna mesh | una clip, convertita in glTF (sola lettura sulla sorgente) e usata con il retarget come azione `car_exit` |
| export non-`.uasset` di SurviveCanarias | solo gli stessi FBX; le animazioni di Unreal sono `.uasset` | nessuno in più |
| **Quaternius, Universal Animation Library [Standard]** (itch.io, v3.0 del 16/6/2026) | manichino umanoide (8,5 k vertici, 65 ossa con nomi alla Unreal: `root`, `pelvis`, `spine_01…03`, `Head`, `clavicle_l`…) e 43 clip a 30 fps, in due versioni: con root motion (`_RM`) e senza | manichino e locomozione |

Licenze:

- **Universal Animation Library: CC0 1.0** (pubblico dominio, `License.txt`
  nel pacchetto, copiato come `LICENSE-UAL.txt` accanto al modello). Scaricata
  da <https://quaternius.itch.io/universal-animation-library> (pagina del
  pacchetto: <https://quaternius.com/packs/universalanimationlibrary.html>),
  file `Universal Animation Library[Standard].zip`, 15 MB, versione gratuita.
- **Clip nostre** (`Wave`, `Turn_L90`, `Turn_R90`): CC0 come la sorgente da cui
  sono derivate. Le genera `tools/animation/ual_clips.py` (Python, solo
  libreria standard) dal glb della UAL:
  - `Wave`: `Idle_Loop` con il braccio destro alzato che saluta;
  - `Turn_L90` / `Turn_R90`: i passi di `Walk_Loop` sul posto con l'osso
    radice che ruota di ±90°, per provare il root motion di rotazione.
- **Clip RGBMocap**: registrazione dell'utente (progetto SurviveCanarias),
  usata solo nel progetto di prova `AnimTest`, non nel repository.

Mancavano nella UAL gratuita il giro sul posto e il saluto: sono le clip
nostre sopra. Le altre richieste ci sono: `Idle_Loop`, `Walk_Loop`,
`Jog_Fwd_Loop`, `Sprint_Loop`, `Jump_Start`, `Jump_Loop`, `Jump_Land`,
`Punch_Jab`, `Sword_Attack`, `Roll`, `Hit_Chest` e altre 30.

Conversioni:

- FBX RGBMocap → glTF con Blender 5.1 in background
  (`import_scene.fbx` con `automatic_bone_orientation=False`, export GLB con
  campionamento forzato a 30 fps, solo scheletro). L'armatura ha scala 0,01
  (centimetri di Unreal): il retarget lavora in coordinate globali, quindi la
  scala non conta.
- UAL: nessuna conversione, i glb sono già pronti. Il manichino guarda +Z
  (convenzione glTF), è in T-pose, alto ~1,8 m; il root motion sta sull'osso
  `root`, figlio del nodo `Armature`.

Dove stanno:

| progetto | contenuto |
|---|---|
| `N:\OxideProjects\AnimTest` (il gioco dipende da `N:\Projects\OxideEngine\crates\oxide_runtime`: compila quando il checkout principale ha l'animazione) | glb UAL originale (`UAL1_Standard_RM.glb`, 7,6 MB, 43 clip), `UAL1_Oxide_Extra.glb` (solo scheletro, le tre clip nostre), `mocap/rgbmocap_car_exit.glb` (286 KB), `mannequin.oxanim` |
| `games/gameplay_demo` | `characters/mannequin/Mannequin.glb` (2,3 MB): manichino con idle, walk, jog, sprint, salto, colpo, morte e `Wave` (`ual_clips.py subset`) |
| `templates/third_person` | `characters/mannequin/Mannequin.glb` (2,3 MB, the same as `games/gameplay_demo`): the player and the strolling Mannequin, with `mannequin.oxanim` at full size |

Tempi dei passi (contatto della punta del piede col suolo, calcolati dal glb):
walk 0,033 e 0,70 s su 1,333; jog 0,1 e 0,533 su 0,933; sprint 0,1 e 0,433 su
0,667. Velocità del root motion: walk 0,975 m/s, jog 5,26 m/s, sprint 8,25 m/s.
Usate come posizioni del blend space, i piedi non scivolano.

## La scelta: sopra l'animazione di Bevy 0.20

Bevy 0.20 ha già:

- `AnimationClip` caricate dai glTF, con le curve indirizzate per
  `AnimationTargetId` (il percorso dei nomi dalla radice della scena): una
  clip vale su ogni scheletro con gli stessi nomi;
- `AnimationGraph` (asset) con nodi Clip, Blend e Add, pesi e maschere per
  gruppi di ossa (64 gruppi);
- `AnimationPlayer` con le animazioni attive (peso, tempo, velocità);
- la valutazione: campiona le curve e mescola **in parallelo per osso**
  (`animate_targets` con `par_iter_mut`), con valutatori per proprietà;
- `AnimationTransitions` (una dissolvenza fra due animazioni) ed eventi sulle
  clip, ma con funzioni nel codice.

Non ha: macchine a stati, blend space, layer con peso per entità, root
motion, IK, look-at, retarget, eventi come dati, ricarica a caldo di una
definizione.

**Scelta: si tiene la valutazione di Bevy e si costruisce sopra il resto.**
Riscrivere campionamento e miscela per osso non darebbe niente: è la parte
più costosa ed è già parallela e testata. Manca il controllo (chi pesa quanto
e a che tempo), e lo facciamo noi:

- il tempo di ogni clip lo tiene la nostra macchina a stati; Bevy riceve
  pesi e tempi già calcolati (`ActiveAnimation` in pausa con `seek_to`), così
  le clip dei blend space restano in fase e le dissolvenze sono nostre;
- un `.oxanim` diventa **un** `AnimationGraph` condiviso fra tutte le entità
  che lo usano; quello che cambia per entità sta nei pesi delle
  `ActiveAnimation`;
- root motion, IK e look-at lavorano sui `Transform` delle ossa dopo Bevy e
  prima della propagazione dei transform;
- le curve si leggono con `AnimationCurve::sample_clamped` (root motion,
  retarget, versioni additive) e le clip nuove si scrivono con
  `AnimatableCurve` + `UnevenSampleAutoCurve`.

### Il grafo compilato

```text
radice (Add)
├── posa (Blend)                    creato per primo: Bevy somma i figli in ordine
│   ├── clip dei layer Override     un nodo per (layer, stato, clip), maschera del layer
│   └── un nodo "anteprima" per clip
└── clip dei layer Additive         versione additiva della clip, maschera del layer
```

- **Layer Override con peso per entità.** Il peso di un nodo Blend di Bevy è
  del grafo (condiviso), non dell'entità. Per questo i layer Override stanno
  tutti sotto un solo Blend, che fa la media pesata normalizzata, e il peso
  di ogni clip è `peso nel layer × peso del layer × Π(1 − peso dei layer
  Override sopra)`. Sulle ossa fuori dalla maschera di un layer i suoi nodi
  non contribuiscono e la normalizzazione lascia intatta la posa sotto. È
  esatto con le maschere annidate (corpo, parte superiore, braccio: il caso
  normale); con maschere che si incrociano è un'approssimazione. Il primo
  layer non scende mai a peso zero (1e-4): Bevy salta i nodi a peso zero e le
  ossa fuori dalle maschere resterebbero ferme.
- **Additive.** La clip si converte al caricamento in differenza dalla posa
  di riferimento (`q · q_ref⁻¹`, `p − p_ref`; riferimento: il primo
  fotogramma, o `reference: Some((clip, secondo))`) e Bevy la somma con
  `slerp(I, Δ, peso) · base`.
- **Maschere.** Ogni layer con maschera ha un bit; le ossa fuori dalla
  maschera entrano nel gruppo di quel bit e il nodo del layer lo esclude.

## Il file `.oxanim`

RON, tipi in `oxide_protocol::animation` (li leggono anche editor e database
degli asset). Esempio completo:
`games/gameplay_demo/Content/characters/mannequin/player.oxanim`.

| campo | cosa |
|---|---|
| `model` | glTF del Content: scheletro di riferimento (maschere, retarget) e modello dell'anteprima |
| `root_bone` | osso del root motion (vuoto: niente) |
| `parameters` | `(name, default: Float(x) \| Bool(b) \| Trigger)` |
| `clips` | `(name, source: "file.glb#Animazione", looping, speed, root_motion, retarget, events: [(time, name, sound)])` |
| `layers` | `(name, mode: Override \| Additive, weight, weight_param, fade, mask, mask_exclude, reference, default_state, states, transitions)` |
| stato | `(name, motion: Clip("c") \| BlendSpace1D(param, points: [(x, "c")]) \| BlendSpace2D(x, y, points: [((x, y), "c")]), speed, speed_param)` |
| transizione | `(from: "Stato" \| "*", to, when: [(param, test: IsTrue \| IsFalse \| Greater(x) \| Less(x) \| Triggered)], exit_time: Some(0.9), duration)` |

Regole:

- le transizioni si valutano all'inizio di ogni aggiornamento, in ordine:
  scatta la prima con tutte le condizioni vere e, se c'è, il tempo d'uscita
  (frazione del ciclo dello stato) raggiunto; `"*"` vale da ogni altro stato,
  non durante una dissolvenza;
- un `Trigger` vale un aggiornamento: lo consuma la transizione che lo usa,
  altrimenti si spegne da solo;
- dissolvenze interrompibili: quando parte una transizione i pesi del
  momento degli stati attivi scendono insieme (`base × (1 − α)`) e il nuovo
  sale (`α`): un'interruzione parte dalla posa che si vede;
- blend space 1D: i due punti vicini, lineari; 2D: triangolazione di Delaunay
  e pesi baricentrici, fuori dall'inviluppo il punto più vicino sul bordo;
  le clip in loop dello stesso stato condividono la fase (i passi cadono
  insieme anche con durate diverse);
- la validazione (nomi di clip, stati e parametri, tipi dei test) avviene al
  caricamento: con errori resta la versione di prima, e gli errori arrivano
  all'editor (Output Log, pannello Animation, editor del grafo).

Il database degli asset riconosce i `.oxanim` (tipo `AnimGraph`, filtro
"Animation" del Content Browser), li copia all'import come gli altri file di
testo e ne ricava le dipendenze dai glTF che nominano: il pacchetto del gioco
porta con sé modello e clip. Dei glTF registra le animazioni (nome, durata,
canali) e il numero di ossa.

L'importer copiava solo `.gltf` + `.bin`: ora i `.glb` si copiano così come
sono (buffer e immagini incorporati; le texture incorporate non passano per
BCn). Senza, i personaggi scaricati in GLB non arrivavano al gioco.

## Runtime

```rust
Animator {
    graph: "characters/mannequin/player.oxanim".into(),
    params: vec![],                     // valori impostati dal gioco, per nome
    speed: 1.0,                         // moltiplica il tempo
    paused: false,
    root_motion: RootMotionMode::Apply, // o Ignore
}
animator.set_float("speed", 3.0);
animator.set_bool("grounded", true);
animator.trigger("jump");
```

- `Animator` va sull'entità del personaggio; il modello glTF (con
  l'`AnimationPlayer` che Bevy mette sulla radice dell'armatura) può essere
  lei stessa o un discendente. Il grafo si compila una volta e si condivide.
- **Root motion.** L'osso `root_bone` perde nella posa lo spostamento
  orizzontale e la rotazione intorno a Y (sempre: le clip restano sul
  posto). Le clip con `root_motion: true` del primo layer danno uno
  spostamento (dalla traccia dell'osso campionata a 60 Hz, con i giri
  completi dei loop) che, con `RootMotionMode::Apply`, va:
  - al `CharacterInput` del primo character controller dall'entità in su,
    come velocità mista a quella voluta dal gioco secondo il peso delle clip
    con root motion (durante una rotolata guida la clip, uscendo torna il
    gioco); la rotazione va al `Transform`;
  - altrimenti al `Transform` dell'entità.

  `AnimatorRuntime::root_velocity` dice la velocità applicata.
- **Eventi.** Gli `events` delle clip scattano quando il tempo li
  attraversa, dalla clip più pesante di ogni stato (nei blend space una sola:
  niente passi doppi) se lo stato è il corrente o pesa almeno metà. Arrivano
  come messaggio `AnimNotify { entity, name, clip, sound, position }` e come
  evento sull'entità (observer). Con `sound` il runtime suona la clip audio
  del Content nella posizione del personaggio (bus SFX).
- **Look-at** (`LookAt`): ossa con la loro parte di rotazione (per esempio
  `spine_03` 0,2, `neck_01` 0,3, `Head` 0,5), bersaglio entità o punto,
  angolo massimo rispetto al davanti del corpo, peso e inseguimento morbidi.
- **IK a due ossa** (`TwoBoneIk`): catene radice-mezzo-punta verso un'entità
  o un punto, con polo (verso del gomito o del ginocchio) e peso; soluzione
  analitica (teorema del coseno), lunghezze conservate, bersagli fuori
  portata raggiunti in linea retta.
- **Piedi sul suolo** (`FootIk`): i piedi si appoggiano su pendii e gradini
  con i raycast della fisica, il bacino scende per il piede più basso. Vedi
  sotto.
- **Retarget** (`retarget: true` sulla clip): ossa riconosciute dal nome
  (Unreal, Mixamo, Rigify, Unity), catene di lunghezza diversa accoppiate in
  proporzione, assi del corpo allineati, direzioni di riposo degli arti
  corrette (A-pose contro T-pose), bacino scalato con le altezze e spostamento
  orizzontale passato all'osso radice (root motion anche per le clip che non
  lo hanno). Si calcola al caricamento, a 30 campioni al secondo.
- **Ricarica a caldo.** Il `.oxanim` è un asset dell'`AssetServer`: salvato
  dall'editor (o da un altro programma, con il watcher dell'editor), il gioco
  lo rilegge, ricompila e ricollega le entità ripartendo dagli stati con lo
  stesso nome; i parametri restano. Anche un glTF reimportato ricompila i
  grafi che lo usano.
- **Scene e hot-restart.** `Animator`, `LookAt`, `TwoBoneIk` e `FootIk` sono
  `Reflect`: stanno nelle scene, nell'inspector e negli snapshot
  dell'hot-restart. Lo stato interno (`AnimatorRuntime`) si ricostruisce.

### Piedi sul suolo

Le clip sono fatte su un pavimento piano: il piano dell'origine del modello
(il genitore dell'osso radice). `FootIk` misura, sotto ogni piede animato,
quanto il suolo vero sta sopra o sotto quel piano, con un raggio verticale
della fisica che parte `ray_above` sopra il piede e scende fino a
`ray_below` sotto il piano. Poi:

- il piede si sposta di quel dislivello e tiene la sua altezza dal suolo:
  un piede alzato nel passo resta alzato, quindi non serve sapere quando un
  piede è in appoggio, e su un piano non cambia niente;
- il bacino scende del dislivello del piede più basso, fino a
  `max_pelvis_drop`, e non sale mai (sui gradini in salita lo alza già il
  character controller); un piede non sale più di `max_foot_raise`;
- coscia e ginocchio si risolvono con l'IK a due ossa, con il ginocchio dalla
  parte dove la posa lo piega già (o verso `forward` a gamba tesa);
- il piede si gira verso la normale del suolo, entro `max_foot_angle`;
- dislivelli, normali e peso si smorzano in `smoothing` secondi; in aria
  (il primo `CharacterState` dall'entità in su non è `grounded`) il peso va
  a zero.

I raggi ignorano l'entità animata, i suoi antenati (la capsula) e i sensori;
`ground_layers` limita il suolo a certi layer. Le ossa di default sono quelle
del manichino (`pelvis`, `thigh_l`/`calf_l`/`foot_l`, `_r`); `FootIk::mixamo()`
ha quelle di Mixamo. Il sistema gira dopo il root motion e prima di
`TwoBoneIk`, così le mani partono dalla posa con i piedi già appoggiati. È
nel crate solo con la feature `physics` (attiva di default).

```rust
commands.spawn((Animator::new("characters/mannequin/player.oxanim"), FootIk { max_pelvis_drop: 0.3, ..default() }, /* capsula, controller */));
```

### Ordine nel frame e thread

In `PostUpdate`:

| set | sistemi | thread |
|---|---|---|
| `AnimationControlSystems::Drive` (prima di `AnimationSystems`) | richieste dei grafi, caricamento e compilazione, collegamento ai modelli | principale |
| | macchine a stati, blend space, tempi, eventi, root motion | `par_iter_mut`, un'entità per task |
| | pesi e tempi negli `AnimationPlayer` | `par_iter_mut` |
| `AnimationSystems` di Bevy | campionamento e miscela | parallelo per osso |
| `AnimationControlSystems::Post` (prima della propagazione) | root motion tolto dalle ossa | `par_iter_mut` |
| | root motion applicato | principale (scrive controller e transform) |
| | piedi sul suolo (raycast compresi) | `par_iter_mut` |
| | IK e look-at | `par_iter_mut` (ogni scheletro è di una sola entità) |
| | eventi | principale |

## BRP

Costanti e tipi in `oxide_protocol::animation` (`PROTOCOL_VERSION` 10, control API 10).

| metodo | parametri | risposta |
|---|---|---|
| `oxide.animation.list` | — | entità animate: nome, grafo, stato corrente per layer, errore |
| `oxide.animation.inspect` | `{entity}` | `AnimatorState`: parametri, layer (stato, tempo, peso, stati in uscita, clip con peso e tempo), ultimi eventi, velocità del root motion |
| `oxide.animation.set_param` | `{entity, name, value}` | |
| `oxide.animation.graph` | `{path}` (`.oxanim` o glTF) | definizione, errori, clip (durata, loop, root motion e distanza, retarget, eventi), ossa del modello |
| `oxide.animation.save_graph` | `{path, graph}` | scrive il RON nel Content e lo ricarica subito |
| `oxide.animation.preview.open` | `{graph}` o `{model}`, `size?` | apre lo studio dell'anteprima (`size` in pixel) |
| `oxide.animation.preview.set` | `clip?, playing?, looping?, time?, speed?, params?, orbit?, in_place?, restart?, size?, show?, bone?` | `show`: `mesh`, `skeleton`, `bone_names`, `root_motion`; `bone`: l'osso evidenziato |
| `oxide.animation.preview.frame` | — | dove leggere l'ultima immagine, tempo e durata, stato |
| `oxide.animation.preview.close` | — | |

**Anteprima.** Lo studio sta sotto il livello (y = −5000), sul render layer 29
che vede solo la sua camera: modello, pavimento, una luce direzionale e una
puntiforme. La camera rende su un'immagine (`RenderTarget::Image`) grande
quanto il pannello in pixel fisici, il readback della GPU la riporta sulla CPU
(al massimo 30 volte al secondo) e passa all'editor in memoria condivisa, senza
compressione (`oxide_protocol::shared_image`). Se l'editor smette di chiederla
la camera si spegne. Le ossa le disegna il gioco con i gizmo (`bone_view.rs`),
quindi stanno nello stesso frame della mesh. Lo studio è `EditorOnly` e le parti del modello sono
`AssetPart`: niente Outliner, niente scene salvate. Anima con il tempo reale:
funziona anche con la simulazione in pausa. Il runtime tiene la camera fuori
da impostazioni di rendering, cielo e GI della scena.

## Editor

**Editor delle animazioni.** Doppio click su un `.oxanim`, o su un glTF che
contiene clip, nel Content Browser: si apre un documento (scheda in alto,
come gli altri editor di asset) con quattro pannelli suoi più Details.

- **Preview**: il modello animato, reso dal gioco nello studio
  dell'anteprima e mostrato come immagine. Trascinando con il tasto sinistro
  si gira intorno al personaggio, la rotella avvicina. Sotto, la timeline:
  Play/Pause, Restart, Loop, la barra del tempo (trascinandola si va a un
  istante e l'anteprima si ferma), il tempo e la clip in corso; più sotto lo
  stato corrente di ogni layer. Il menu **Show** accende mesh, scheletro
  (sempre sopra la mesh), nomi delle ossa e percorso del root motion.
- **Skeleton** (scheda accanto a Clips): l'albero delle ossa; l'osso scelto si
  evidenzia nell'anteprima. Per le entità della scena c'è **Show › Skeletons**
  nel viewport.
- **Clips**: le clip con durata e note (loop, root motion con i metri
  percorsi in un ciclo, retarget, numero di eventi). Un click suona una clip
  da sola; "State Machine" torna alla macchina a stati. Per un glTF, "+ Create
  State Machine" scrive accanto un `.oxanim` con una clip per stato.
- **State Machine**: niente editor a nodi (decisione dell'utente): i
  parametri con i loro controlli dal vivo (slider per i `Float`, con la scala
  presa dai blend space; interruttore per i `Bool`; "Fire" per i `Trigger`),
  i layer con il peso, lo stato corrente evidenziato e quelli in uscita, la
  tabella degli stati e quella delle transizioni, e l'inspector dell'elemento
  scelto: velocità dello stato; loop, root motion e velocità delle sue clip;
  durata della dissolvenza e tempo d'uscita delle transizioni. Le modifiche
  sono la bozza del documento, come per shader ed effetti: ● sulla scheda,
  Save / Revert, domanda alla chiusura. Save scrive il RON nel Content (i
  commenti del file non restano), il Content lo reimporta e il gioco lo
  ricarica subito.

Il layout di questi documenti resta quello di default (non si ricorda per
tipo, per non portare i pannelli dell'animazione sui glTF senza clip).

**Pannello Animation** (scheda accanto a Details, Window › Animation):
l'entità selezionata se ha un `Animator`, altrimenti l'elenco delle entità
animate (un click la seleziona). Mostra grafo (Open apre l'editor), stato,
root motion, parametri modificabili dal vivo, layer con stato corrente, stati
in uscita e clip con peso e tempo, ultimi eventi. L'Outliner ha un'icona
per le entità animate.

**Control API** (`CONTROL_VERSION` 10), per la CLI e gli agenti:

| metodo | parametri |
|---|---|
| `animation.list` | — |
| `animation.inspect` | `{entity}` |
| `animation.set_param` | `{entity, name, value}` |
| `animation.graph` | `{path}` |
| `animation.save_graph` | `{path, graph}` |
| `animation.open` | `{path}`: apre l'editor delle animazioni |
| `animation.preview` | `clip?, playing?, looping?, time?, speed?, params?, orbit?, in_place?, restart?`: comanda l'anteprima e risponde con il suo stato (senza immagine) |
| `panel.show` | `"animation"` |

```powershell
oxide editor animation.open path=characters/mannequin/player.oxanim --port 17831
```

```powershell
oxide editor animation.preview '{"clip": "jog", "time": 0.3}' --port 17831
```

## Verifiche

Test (`cargo test -p oxide_animation`, 15): blend space 1D e 2D (Delaunay,
punti allineati, fuori dall'inviluppo), fase condivisa dei blend space,
trigger consumati e spenti, tempo d'uscita, dissolvenze, pesi dei layer
annidati, eventi attraversati con il giro del loop, anteprima di una clip,
traccia del root motion con i giri, yaw tolto dalla posa, IK a due ossa
(bersaglio raggiunto, lunghezze conservate, polo, bersaglio fuori portata),
ruoli umanoidi dai nomi, retarget di un braccio alzato da A-pose a T-pose con
catene di lunghezza diversa e bacino scalato sull'osso radice, e una prova
con l'app di Bevy (scheletro come quello del loader glTF, grafo compilato,
sistemi veri): posa dell'idle, camminata con root motion tolto dall'osso e
applicato all'entità (0,8 m in 0,8 s a 1 m/s), un passo dall'evento, layer
mascherato solo sulla testa. In più: formato e validazione dei `.oxanim`
(`oxide_protocol`), animazioni dei glTF nel database (`oxide_project`),
template con il manichino (`oxide_devloop`).

Dal vivo nell'editor (porta di controllo propria):

| prova | risultato |
|---|---|
| AnimTest: quattro manichini con lo stesso `.oxanim` | grafo pronto (14 clip, 3 layer, retarget compreso), `animation.list` con lo stato di ognuno; il Greeter saluta (layer del braccio), il Reacher porta la mano sulla sfera (IK), il Mocap esegue la clip RGBMocap convertita, il Player guarda il Greeter (`docs/animation/animtest-mocap-ik-lookat.png`) |
| Gameplay Demo in Play con `oxide.input.inject` | il manichino corre: `speed` 6, `rate` 1,21, clip sprint, eventi `footstep` che fanno suonare i passi (`docs/animation/demo-giocatore-corsa.png`) |
| Pannello Animation con il giocatore selezionato | grafo, stato, parametri modificabili, layer con lo stato corrente evidenziato e le clip con peso e tempo (`docs/animation/editor-pannello-animation.png`) |
| Editor delle animazioni su `player.oxanim` | anteprima resa dal gioco (allora 640×400 in JPEG), clip, parametri dal vivo (speed 3 → blend walk/jog), layer, stati e transizioni (`docs/animation/editor-state-machine.png`) |
| Gameplay Demo in Play, giocatore fermo sulla rampa da 15° (`FootIk` spento e acceso con `world.mutate_components`) | spento il piede a monte entra nella rampa; acceso tutti e due i piedi appoggiati, ginocchio a monte piegato, bacino più basso (`docs/animation/piedi-rampa.png`) |
| Stesso, sul bordo del gradino da 25 cm con un piede fuori | spento il piede fuori resta sospeso; acceso arriva al pavimento, il bacino scende e il ginocchio sul gradino si piega (`docs/animation/piedi-gradino.png`) |
| Corsa su per la rampa con `oxide.input.inject` | piedi che seguono il pendio, niente tremolii né gambe girate |

Trovato e corretto dal vivo: la texture dell'anteprima non aveva
`COPY_SRC`, e la validazione di wgpu chiudeva il gioco alla prima immagine.

Non provato a mano: le modifiche dell'inspector con il mouse (● e Save
passano dalle bozze dei documenti, stessa via di shader ed effetti), lo
scrub con il mouse, l'orbita trascinando sull'anteprima, "Create State
Machine" su un glTF.

## Cosa manca

- Sincronizzazione fra layer e gruppi di sincronia espliciti (oggi la fase è
  condivisa solo dentro un blend space).
- Curve di animazione (valori float sulle clip) e morph target.
- Compressione delle clip: oggi le curve sono quelle del glTF (o ricampionate
  a 30 Hz per retarget e additive).
- Editor: i blend space si creano e si modificano nel file (stati, transizioni,
  condizioni e parametri si gestiscono dal pannello State Machine).
