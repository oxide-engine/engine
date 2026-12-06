# Patina

Patina è l'illuminazione globale dinamica di Oxide. Il piano è in
[patina-plan.md](patina-plan.md), la specifica in `C:\Users\paolo\realtime-gi-spec`.
Questa nota registra lo stato di ogni fase: cosa c'è, come è stato verificato,
le scelte fatte e le differenze dalla specifica.

## Stato finale

Tutte le fasi del piano sono fatte, alcune semplificate. Le differenze dalla
specifica sono nella sezione di ogni fase.

| Fase | Stato |
|---|---|
| F0 Fondamenta | fatta |
| F1 Distance field | fatta |
| F2 Scena proxy e surface cache | fatta (Sponza coperta al 98,8%) |
| F3 Luce della surface cache | fatta, semplificata |
| F4 Final gather e composite | fatta, semplificata |
| F5 Radiance cache | fatta |
| F6 Riflessioni | parziale |
| F7 Ray tracing hardware | fatta |
| F8 Scalabilità, irradiance field, volume per la nebbia | fatta, semplificata |

Flag per le prove, validi per ogni gioco con Patina:
- `--oxide-view <id>` e `--oxide-screenshot <png>`;
- `--oxide-timing`;
- `--oxide-patina-quality low|medium|high|epic`;
- `--oxide-patina-hardware-rt`;
- `--oxide-patina-no-radiance-cache`.

### Cosa manca

- **World cache** (cap. 06 §3): spenta di default nella specifica, non
  implementata. Il visualizer `world_cache` non è registrato.
- **Ombre della surface cache con le ray query**: le passate di lighting della
  cache tracciano ancora contro le distance field, anche in modalità hardware.
- **Hit lighting**: nessuna valutazione di materiali e luci agli hit; la luce
  viene sempre dalla surface cache. wgpu non ha pipeline di ray generation; il
  ripiego sarebbe la valutazione bindless dei materiali di Solari in compute.
- **Traslucidi di Bevy che leggono il volume**: il volume di F8 illumina solo
  la nebbia volumetrica. I materiali traslucidi restano con la luce ambiente di
  Bevy finché non si tocca il loro shader.
- Dalle singole fasi:
  - screen trace sul depth buffer, importance sampling, SH L2 e AO a corto
    raggio (F4);
  - riflessioni che leggono la radiance cache e denoiser completo (F6);
  - probe adattivi e supersampling della cache (F5);
  - rilocazione e test di occlusione dei probe dell'irradiance field (F8).
- Provato senza ray query (simulato sulla RTX 4080, vedi F7).

### Ombre quasi nere su Sponza (corretto)

Le zone in ombra ricevevano un terzo della luce giusta, misurata col path
tracer di Solari. Le cause, dalla più grave:

| Causa | Correzione |
|---|---|
| I decal trasparenti coprono quasi tutte le pareti; non scrivono il G-buffer, quindi la loro card è vuota e i raggi tornavano neri | I materiali traslucidi non entrano in distance field, card e copie RT |
| Gli hit del global SDF guardavano 24 oggetti per cella: il 55% tornava nero | Tutta la cella (128), con uno scarto a sfera e l'uscita al primo campione pieno |
| Il limite alle lucciole era fisso nelle unità della cache e tagliava del 90% il rimbalzo di una parete al sole | 40 volte il bianco della camera, mai meno di una superficie bianca in pieno sole |
| Una card per lato non basta a una mesh larga 30 m | Le mesh oltre 6 m si dividono in pezzi da 4 m, con card e distance field propri |
| Dietro un foglio aperto il distance field aveva un guscio fantasma di 4 voxel | Negativo solo se il punto è davvero racchiuso; il foglio è una lastra di un voxel |
| Due pareti a meno di un voxel si coprono a vicenda | Se l'oggetto colpito non ha il campione si cercano i vicini |
| I raggi degli screen probe non erano equi-area | Mappa equi-area |

| Sponza, 1600×900, release | Prima | Dopo |
|---|---|---|
| Copertura della surface cache, variante 1 / 2 / 3 | 11,5 / 30,6 / 11,5% | 98,8 / 98,7 / 98,8% |
| Ombre, media lineare (riferimento 0,0183) | 0,0089 (*) | 0,0193 |
| Irradianza indiretta, luminanza media della vista | 34,6 | 73,2 |
| GPU di Patina, variante 1 / 2 / 3 (Development: 1,8 / 1,8 / 1,8) | 1,3 ms (**) | 1,9 / 1,7 / 1,8 ms |
| Frame con Patina, variante 1 | 14–16 ms | 6,9 ms (limite dei 144 Hz) |

(*) Con i traslucidi già esclusi: all'inizio era più basso ancora.
(**) Solo gather, radiance cache e riflessioni: le altre passate non avevano un
timer. Le mediane di due giri differiscono di 0,1 ms al massimo. Low 0,8 ms,
Medium 1,5 ms, Epic 1,75 ms, con ray tracing hardware 1,5 ms.

Zone ancora sotto il riferimento: la volta e la parete di sinistra (0,5–0,6).

Immagini in [`patina/`](patina/): [prima](patina/sponza_lit_prima.jpg),
[dopo](patina/sponza_lit_dopo.jpg),
[path tracer](patina/sponza_riferimento_path_tracer.jpg) e
[Patina con le stesse luci](patina/sponza_patina_senza_cielo.jpg), overview
[prima](patina/sponza_overview_prima.jpg) e [dopo](patina/sponza_overview_dopo.jpg).

**Confronto col path tracer** (serve una GPU con ray query):
`--oxide-pathtrace-reference --oxide-no-ambient` contro `--oxide-no-ambient`, a
camera ferma e con `--oxide-screenshot-delay 100`. Il path tracer non conosce la
luce ambiente e le luci puntiformi.

Strade provate e lasciate, perché i numeri non si muovevano: più card per mesh
con una griglia di card (copertura dall'11,5 al 7,9%), più frame di attesa
prima della cattura, normali girate per mesh con i triangoli rovesciati.

**Costo CPU.** Il cull grid si costruisce in parallelo per slice (da 4,5 a 1 ms);
una ricattura non rifà la tabella delle card. Le ricatture periodiche costano
una vista intera: subito per le card del primo giro e per quelle col materiale
modificato, le altre una ogni 8 frame. Nei primi secondi dopo il caricamento,
mentre si catturano le card, il frame resta più lungo.

**Buio all'apertura.** La luce indiretta manca finché le card non sono catturate,
e su Sponza ci volevano 22–28 s. Ora le camere di cattura sono 16 invece di 4
quando la coda è lunga, e si parte dalle card grandi e vicine: 10–12 s in tutto,
e il grosso della luce subito.

| Luminanza media della vista Lit (a regime 41,2) | Prima | Dopo |
|---|---|---|
| 4 s dopo l'avvio | 11,5 | 29–31 |
| 8 s dopo l'avvio | 21,6 | 40 |

A regime restano 144 FPS (variante 1) e 114 FPS (candele). Provato e lasciato:
togliere a Bevy le cascate d'ombra delle camere di cattura, i tempi non cambiano.

**Progetto da template: ombre quasi nere con il cielo fisico.** Non era Patina:
succedeva anche con la GI spenta. Bevy prende le tabelle del cielo per la luce
ambientale dalla prima camera che ha l'atmosfera; mentre si modifica, quella del
gioco è spenta, le sue tabelle non si calcolano mai e l'ambiente restava nero per
tutte. Ora l'atmosfera va solo sulle camere accese
([`settings.rs`](../crates/oxide_render/src/settings.rs)).

| Colore di un'ombra a terra (sRGB), cielo Atmosphere | Prima | Dopo |
|---|---|---|
| GI spenta | 34 / 30 / 25 | 60 / 67 / 77 |
| Patina | 48 / 40 / 34 | 65 / 70 / 79 |

Il valore resta lo stesso dopo cambi di cielo, GI e bloom, Play, Eject e Stop.
[Immagine](patina/template_dopo.jpg). Limite: la luce del cielo fisico la aggiunge
Bevy senza occlusione, quindi Patina non la traccia e gli interni possono
sembrare piatti e azzurri.

## Uso

```rust
commands.spawn((Camera3d::default(), oxide_runtime::renderer::patina::Patina::default()));
```

- Il componente `Patina` richiede `Hdr`, `DepthPrepass`, `DeferredPrepass` e
  `MotionVectorPrepass`. Con `oxide_render` tutti i materiali opachi sono
  deferred e ogni camera 3D riceve il prepass deferred e `Msaa::Off`.
  `--oxide-forward` torna al forward, per confronto.
- La camera dell'editor riceve lo stesso `Patina` della camera del gioco.
- Impostazioni globali: la risorsa riflessa `PatinaSettings`. Per camera: i
  campi di `Patina`. Si cambiano dall'editor o via BRP.

## Visualizer

Menu "Visualize" nel toolbar del viewport, oppure:

```powershell
oxide editor viewport.view_modes --port <porta>
```

```powershell
oxide editor viewport.view_mode mode=patina.global_sdf --port <porta>
```

Senza editor: `--oxide-view <id>`, e `--oxide-screenshot <file.png>`
(`--oxide-screenshot-delay <s>`, `--oxide-exit-after-screenshot`) per gli
screenshot automatici.

| Id | Fase | Mostra |
|---|---|---|
| `patina.overview` | F0–F4 | Griglia 3×2: immagine finale, indiretta diffusa, screen probe, global SDF, card, scena di Patina |
| `patina.gbuffer.*` | F0 | Un canale del G-buffer: `base_color`, `normal`, `roughness`, `metallic`, `emissive`, `depth` |
| `patina.mesh_sdf` | F1 | Raggi della camera contro i soli distance field delle mesh, colore per oggetto |
| `patina.global_sdf` | F1 | Raggi della camera contro le clipmap del global SDF, colore per clipmap |
| `patina.sdf_cull_grid` | F1 | Oggetti per froxel del cull grid alla profondità visibile (heatmap 0–32) |
| `patina.card_placement` | F2 | Le card che contengono il punto visibile, colore per direzione, bordi in bianco |
| `patina.surface_cache.albedo` / `.normal` / `.emissive` / `.depth` | F2 | La scena proxy (raggi contro le mesh SDF) ombreggiata da un canale della surface cache |
| `patina.surface_cache.coverage` | F2 | Giallo: oggetto senza card; rosa: card presenti ma nessun campione valido (R09-33) |
| `patina.surface_cache.resolution` | F2 | Texel della card dominante, da 8 (blu) a 128 (rosso) |
| `patina.surface_cache.direct` / `.indirect` / `.final` | F3 | Luce diretta, radiosity e luce finale della cache sulla scena proxy |
| `patina.indirect_diffuse` | F4 | Irradianza indiretta del final gather, prima dell'albedo |
| `patina.screen_probes` | F4 | Posizioni dei probe: verdi i validi, rossi i non validi |
| `patina.screen_probe_radiance` | F4 | La radianza tracciata 8×8 di ogni probe, come atlas |
| `patina.radiance_cache` | F5 | Probe della radiance cache come sfere con la loro radianza filtrata; scena colorata per clipmap |
| `patina.radiance_cache.atlas` | F5 | L'atlas finale dei probe con il bordo; rosso scuro: allocati ma mai tracciati |
| `patina.translucency_volume` | F8 | La radianza media del froxel alla profondità visibile, con la griglia dei froxel |
| `patina.rt_compare` | F7 | Indiretta diffusa: metà sinistra tracciata con le distance field, metà destra con le ray query hardware |
| `patina.reflections` | F6 | Riflessioni tracciate, prima della BRDF speculare |
| `patina.reflection_rays` | F6 | Verde: pixel con raggi di riflessione; blu: speculare ruvida dal gather |
| `patina.compare` | F4 | Split screen: a sinistra senza la luce indiretta di Patina, a destra con |
| `patina.scene` | F3 | La scena come la vedono i raggi della GI: luce finale della cache sulle mesh SDF |
| `patina.surface_cache.atlas` | F2 | L'atlas fisico: a sinistra l'albedo, a destra la profondità salvata, griglia delle pagine |

I modi del G-buffer funzionano su ogni camera deferred; gli altri solo sulle
camere con `Patina` (l'etichetta lo dice se manca). L'editor mette `Patina`
sulla sua camera. Il pass gira prima di quello della UI, così le etichette
restano sopra.

Gli id sono nell'enum `oxide_protocol::visualization::Visualization`. Il gioco
dichiara quelli che sa disegnare (`oxide.view.modes`) e l'editor costruisce il
menu da quell'elenco.

## Banchi di prova

- `games/sponza` (progetto `N:\OxideProjects\Sponza`): Patina è sulla camera;
  `--no-patina` la toglie.
- `games/patina_test` (progetto `N:\OxideProjects\PatinaTest`): Cornell box,
  corridoio, pannello emissivo e 9 Megascans copiati da `A:\FabLibraryCache`
  (scogliere, rocce, container, vegetazione). `--bench` fa un giro di camera
  fisso; `--camera x,y,z,tx,ty,tz` sceglie l'inquadratura.

## F0 — Fondamenta (fatta)

Cosa c'è:
- **Crate `oxide_render`**:
  - feature `bevy` (default); il workspace lo dichiara con
    `default-features = false`, così `oxide_import` e la CLI possono usare i
    nuclei senza Bevy;
  - `patina::core` (senza Bevy): unità e costanti.
- **Visualizer**:
  - `visualize` è l'infrastruttura comune con Facet: registro dei modi e modo
    attivo;
  - `ViewMode::Visualize` nel protocollo (`PROTOCOL_VERSION` 5);
  - menu "Visualize" dell'editor;
  - `viewport.view_mode`/`viewport.view_modes` nella control API (`CONTROL_VERSION` 4).
- **Patina**: componente `Patina`, `PatinaSettings`, pre-esposizione fissa
  `2^-4` (R01-08).
- **Passata dei visualizer**: dopo il post-processing e prima dell'upscaling, così
  i colori di debug non passano dal tonemapping.

Verifica (2 dicembre 2026, RTX 4080, 1600×900, release):
- Screenshot di `patina.overview` su Sponza: i sei riquadri sono corretti.
- Sponza `--bench`, in ms medi per le varianti 1 / 2 / 3. La macchina compilava
  per altre sessioni, quindi i numeri sono rumorosi:

  | Configurazione | Var. 1 | Var. 2 | Var. 3 |
  |---|---|---|---|
  | Forward (`--no-patina --oxide-forward`) | 8,96 | 9,50 | 13,11 |
  | Deferred (`--no-patina`) | 8,82 | 9,48 | 10,99 |
  | Patina | 9,01 | 9,45 | 11,04 |

  Deferred e Patina vuota costano quanto il forward. Le candele vanno meglio in
  deferred: lo shading avviene una volta per pixel.
- Editor (porta di controllo propria) sul progetto PatinaTest:
  - `viewport.view_modes` elenca i 10 modi;
  - `viewport.view_mode mode=patina.global_sdf` cambia il viewport, e il
    pulsante del toolbar mostra "Global SDF ▾".

Scelte e problemi:
- Rendering deferred per tutte le camere: è la condizione per leggere il
  G-buffer (R01-02). Con `--oxide-forward` si torna al forward.
- **Problema trovato e corretto**: la camera dell'editor riceveva il prepass
  deferred con MSAA 4× ancora attivo, e il gioco si chiudeva per un errore di
  validazione wgpu. Ora `Msaa::Off` arriva insieme al prepass.
- **Limite noto**: l'etichetta UI con il nome del visualizer appare quando il
  gioco gira da solo, ma non sopra la camera dell'editor. Nell'editor il nome è
  sul pulsante del menu.

## F1 — Distance field (fatta)

Cosa c'è:
- **`patina::core::bvh`**: BVH di triangoli per le query di punto più vicino.
- **`patina::core::mesh_sdf`**: bake in formato a brick come nella specifica
  (§3.1):
  - brick 8³ da 8 bit, 7³ unici;
  - banda di 4 voxel, i brick fuori banda non si salvano;
  - indirezione piatta a 32 bit;
  - fino a 128 voxel per asse, 10 voxel/m di densità;
  - test contro il SDF analitico di un cubo.
- **`patina::sdf`**: bake in background (`AsyncComputeTaskPool`, rayon dentro)
  alla prima apparizione di una mesh con almeno una camera Patina. Cache su disco
  in `%LOCALAPPDATA%\OxideEngine\patina-cache`, con chiave FNV del contenuto.
- **`patina::sdf_gpu`**:
  - atlas 3D R8 di 512×512×256 texel (131 072 brick);
  - buffer di asset, indirezione e oggetti;
  - **global SDF**: 4 clipmap da 192³ (R16F), half-extent 25/50/100/200 m,
    composte sulla GPU dalle mesh SDF;
  - **cull grid** per vista: tile di 64 px e 22 slice logaritmiche fino a 40 m
    (R05-04).
- **Shader** `sdf_scene.wesl`: campionamento, sphere tracing delle mesh SDF
  (64 passi, R05-06) e del global SDF (256 passi per clipmap, R05-10).

Verifica:
- `cargo test -p oxide_render --no-default-features`: BVH contro forza bruta,
  SDF del cubo, serializzazione, limiti di risoluzione.
- Screenshot dei tre visualizer su `patina_test` e su Sponza: forme corrette.
  Il dettaglio delle mesh grandi di Sponza (fino a 36 m) è limitato da
  128 voxel per asse.
- Primo bake di Sponza (342 mesh): meno di 60 s in background. Dalla cache il
  caricamento è subito. Cache: 465 file, ~50 MB tra i due progetti.
- `patina_test --bench`: 5,25 ms senza Patina, 5,47 ms con. Il costo è la
  ricomposizione delle clipmap mentre la camera gira.

Differenze dalla specifica (da rivedere quando servono):
- **Un solo mip per mesh SDF**, il più dettagliato, l'unico che la specifica
  traccia. I mip grossolani per lo streaming verranno con Facet.
- **Segno** dalla normale del triangolo più vicino (pseudo-normale su
  spigoli/vertici), non dal conteggio di raggi sulle facce posteriori. Le mesh
  aperte e la vegetazione hanno segni rumorosi: si vede sulle piante dei
  Megascans.
- **Bake al primo uso**, non all'import: l'import non espone ancora l'identità
  delle mesh nel glTF processato.
- **Clipmap del global SDF dense, non a pagine**, ricomposte per intero:
  - quando la camera esce di 1/8 dell'estensione dal centro, o quando cambia
    un oggetto che la tocca (vecchi e nuovi bound);
  - una clipmap alla volta, in 8 fette lungo Z (una per frame); mentre si
    compone la clipmap non si traccia e i raggi passano alla successiva;
  - niente coverage né object grid: arriveranno con la surface cache (F2), che
    ne ha bisogno per l'ombreggiatura degli hit.
- **Cull grid costruito sulla CPU** proiettando le sfere degli oggetti, senza il
  test con la gerarchia di profondità (R05-05 SHOULD).
- **Griglia degli oggetti delle clipmap** sulla CPU, con il campionamento del
  SDF della mesh al centro della cella: un oggetto entra solo se la sua
  superficie è entro mezza diagonale della cella più la banda.
- **Oggetti in movimento**: una trasformazione che cambia ricompone le clipmap
  che toccano il vecchio o il nuovo bound. La specifica separa cache statiche e mobili; da fare se un gioco
  con molta fisica lo richiede.

### Sponza nell'editor (correzione)

Sponza aperta nell'editor scendeva a 2 FPS (frame da 500+ ms, fino al timeout
del BRP). Causa: ogni frame tutte le clipmap risultavano da ricomporre:
- l'ordine delle istanze cambiava tra un frame e l'altro (query ECS);
- ogni bake finito invalidava tutta la scena;
- una clipmap da 192³ con centinaia di oggetti per cella costava centinaia di
  ms.

Correzioni: istanze ordinate per entità, invalidazione solo delle clipmap
toccate, composizione in 8 fette, griglia potata con il SDF. Verifica
nell'editor (porta propria, Sponza): 70–90 FPS stabili per 2 minuti, 25 FPS
con la Overview (6 visualizer per frame). L'errore di validazione sulla
swapchain (`imageFormat-01778`, STORAGE) non si riproduce su questo branch.

### Sponza nell'editor con il gioco in debug (correzione)

L'editor compila il gioco in debug: Sponza si bloccava per minuti (un thread al
100%, editor e BRP fermi). Due cause:
- **Upload dei brick delle mesh SDF**: un `write_texture` per brick (512 byte),
  decine di migliaia nello stesso frame quando la libreria arriva dalla cache su
  disco. Con il validation layer di Vulkan delle build debug il frame durava
  minuti. Ora i brick consecutivi della stessa riga dell'atlas vanno in una sola
  copia, e al massimo 65 536 brick per frame.
- **Clipmap vuote ma valide**: la composizione avanzava di una fetta anche
  quando il dispatch non partiva (pipeline o bind group non ancora pronti
  all'avvio). Le clipmap risultavano valide ma vuote, e l'indiretta restava nera
  per sempre (succedeva a volte anche in release nell'editor). Ora la fetta avanza
  solo dopo il dispatch. Per lo stesso motivo la radiance cache riparte da zero
  se l'update di un frame non parte.

Verifica: Sponza debug nell'editor (porta propria), 24–26 FPS, global SDF
composto, indiretta e visualizer corretti. Il primo frame dell'upload dura
0,3 s in debug.

## F2 — Scena proxy e surface cache (fatta, con limiti)

Cosa c'è:
- **`patina::core::cards`**: generazione delle card del cap. 02, tutti e quattro i passi:
  - griglia da 10 cm, al massimo 64 voxel per lato (32 sopra i 100 000 triangoli);
  - surfel con 32 raggi per colonna che attraversano tutte le intersezioni, e
    test emisferico dei surfel interni;
  - cluster esterni e interni greedy;
  - al massimo 12 card;
  - solo card esterne per i materiali a doppia faccia.
  - Test: un box chiuso dà le 6 card esterne, una stanza anche le interne.
- **`patina::core::atlas`**: allocatore a pagine da 128 con sub-allocazione per
  classe di dimensione, e risoluzione voluta della card (R03-07).
- **`patina::surface_cache`** (mondo principale): stato delle card per entità,
  risoluzione per distanza, allocazione, richieste in ordine di distanza,
  4 camere di cattura, ricattura periodica della card più vecchia (R03-20).
- **`patina::surface_cache_gpu`**: atlas da 2048² (albedo RGBA8, normale RGBA8,
  emissivo RGBA16F, profondità R32F) e copia del G-buffer della camera di
  cattura nel rettangolo della card.
- **Campionamento** `sample_surface_cache` (R03-21): card scelte con la normale,
  quattro texel bilineari pesati dalla coerenza di profondità.
- Bake di SDF e card su un **pool di thread proprio** (metà dei core), le mesh
  piccole per prime. Cache su disco anche per le card (`.pcard`).

**Come si cattura una card.** Una camera Bevy ortografica lungo l'asse della card,
con prepass deferred, disegna solo l'entità della card: questa riceve per qualche
frame un `RenderLayers` in più, quello della camera. Le luci restano sul layer 0,
quindi le camere di cattura non calcolano ombre. Il G-buffer della camera si copia
nell'atlas. Così la cattura usa i materiali di Bevy (texture, emissivo,
normal map) senza shader propri, e funzionerà anche con Facet, che rispetta i
`RenderLayers` per vista.

Problemi trovati e risolti strada facendo:
- **Screenshot di Bevy bloccati.** I bake giravano sull'`AsyncComputeTaskPool`,
  dove Bevy completa anche la lettura degli screenshot; ora hanno un pool
  proprio.
- **Più card della stessa entità nello stesso frame** si sovrascrivevano il
  layer di render; ora i layer si decidono una volta per frame, a partire dal
  layer originale.
- **Asse x della card**: deve essere `y × z` per coincidere con la "destra" della
  camera di cattura, altrimenti l'immagine viene specchiata.
- **Le prime catture uscivano vuote**: la vista di cattura disegna dopo un paio
  di frame (pipeline e fasi di render di Bevy). Ogni cattura ora aspetta 2 frame,
  e la ricattura periodica ripara le altre.
- **Hit delle mesh SDF grosse fuori dal box sottile delle card**: il bias del
  campionamento ora è almeno un voxel della mesh.

Verifica (screenshot su `patina_test`, camera `-1,4,10 → -6,1.5,-4`):
- `surface_cache.albedo`: scogliere, container, terreno, pareti della Cornell box
  (rosso, bianco, verde) e scatole interne sono campionati correttamente dalla
  cache. Restano rosa alcune parti della palma: la vegetazione a doppia faccia ha
  solo card esterne, come nella specifica.
- `surface_cache.atlas`: pagine con albedo e profondità coerenti.
- `overview` con i sei riquadri; `card_placement` con le card delle Cornell.
- Test del nucleo: 12, tutti passano.
- Sponza: 1860 card, 1319 catturate dopo 4 minuti (primo bake compreso), 85
  pagine su 256. La **copertura è scarsa**, vedi i limiti sotto.
- Costo: non misurabile in modo affidabile stanotte. Lo stesso bench varia da 7
  a 19 ms tra due esecuzioni, perché la macchina compila per altre sessioni.
  Servono i timestamp GPU per passata, da aggiungere.

Differenze e limiti (da rivedere):
- **Card al massimo di 128 texel** (una pagina), senza livelli oltre, page table
  virtuale né pagine ad alta risoluzione da feedback (R03-05/06, R03-12…14). Le
  mesh grandi hanno poco dettaglio nella cache.
- **Mesh accorpate** (Sponza: colonne e pareti in poche mesh): 12 card per mesh
  non vedono le superfici interne. Lumen ha lo stesso problema e lo risolve
  dividendo le mesh; per noi lo risolverà Facet, con istanze separate, o un
  passo d'import che divide le mesh grandi.
- **Niente resample** del lighting tra risoluzioni (R03-18/19): arriverà con F3.
- **Soglia di visibilità delle card a 4 texel**: la specifica non dà il default.
- Tempo di bake delle card: da secondi a minuti per le mesh da 100 000+ triangoli
  al primo avvio; poi dalla cache.

## F3 — Luce della surface cache (fatta, semplificata)

Cosa c'è (`patina::lighting`, shader `lighting.wesl`):
- **Atlas di luce** accanto a quelli dei materiali:
  - diretta: irradianza, RGBA16F;
  - indiretta: irradianza in rgb9e5 dentro un R32Uint, che si può leggere e
    scrivere nella stessa passata per l'accumulo;
  - finale: radianza, RGBA16F;
  - tutti con la pre-esposizione fissa `2^-4` (R04-01).
- **Luce diretta** per texel (R04-08…12):
  - luci direzionali, puntiformi e spot di Bevy, con le unità di Bevy (lux;
    lumen → candela) e la finestra del raggio d'azione;
  - ombre tracciate sul global SDF, origine spostata lungo normale e luce come
    R04-12, bias di un voxel della clipmap più fine. Nessuna shadow map
    (R04-11).
- **Radiosity** (R04-15…20):
  - un probe per blocco 4×4 texel, 16 raggi con distribuzione a coseno (uno
    per texel del blocco);
  - hit ombreggiati con la luce finale della cache del frame prima;
  - mancati: cielo, cioè `GlobalAmbientLight` come radianza;
  - limite d'intensità dei raggi;
  - accumulo temporale `1/(1+n)` con n ≤ 4 per tile.
- **Composizione** `(diretta + indiretta) · albedo/π + emissivo`, albedo
  limitato a 0,99, valori finiti (R04-21).
- **Hit del global SDF → surface cache.** La griglia di oggetti 16³ costruita per
  comporre ogni clipmap ora resta sulla GPU. A un hit si campionano gli oggetti
  della cella entro due voxel (come l'object grid della specifica, §5.5).
- **Lavoro ammortizzato**: 2048 tile (1/32 dell'atlas) per frame, a rotazione
  sulle tile delle card catturate. Rimbalzi multipli dal feedback della luce
  finale (R04-23).

Verifica (screenshot su `patina_test`):
- `surface_cache.direct`: ombre della Cornell box e del container sul terreno, la
  luce puntiforme dentro la Cornell, la scogliera illuminata dal sole.
- `surface_cache.indirect`: verde della parete destra sul terreno fuori dalla
  box, rosso all'interno, rimbalzo arancione della scogliera.
- `scene`: la scena proxy illuminata, come la vedono i raggi.

Differenze dalla specifica e limiti:
- **Un solo budget e rotazione semplice** invece dell'istogramma di priorità a 16
  bucket e dei due budget separati (R04-02…05).
- **Probe senza SH** (R04-19): ogni texel prende l'irradianza media del suo
  blocco 4×4, quindi si vedono blocchi; niente filtro spaziale tra probe
  (R04-18).
- **Ombre sul global SDF** (voxel da 26 cm): sulle superfici molto irregolari
  (scogliere) restano macchie a blocchi di auto-ombra. Le mesh SDF darebbero ombre
  più precise vicino alle superfici.
- **Niente tile shadow mask** né ottimizzazioni 2×2 (R04-10, R04-13); niente
  light function, IES né rect light.
- **Niente dithering** delle scritture a bassa precisione (R04-22).
- **Niente resample** della luce quando una card cambia risoluzione (R04-24):
  la card riparte da zero.

## F4 — Final gather e composite (fatta, semplificata)

Cosa c'è (`patina::gather`, shader `gather.wesl` e `composite.wesl`):
- **Probe**:
  - uno per tile di 16×16 pixel, con un jitter comune che cambia ogni frame
    su 8 posizioni (R07-01);
  - posizione e normale dal G-buffer;
  - niente probe adattivi (R07-02/03).
- **Raggi**:
  - 8×8 per probe su un ottaedro equi-area, con jitter per probe e frame;
  - le direzioni sotto la superficie si riflettono nell'emisfero;
  - catena di trace (R07-07): mesh SDF del froxel del probe (cull grid di F1)
    fino a 1,8 m, poi global SDF fino a 100 m, poi cielo;
  - radianza dagli hit con la luce finale della surface cache (F3);
  - limite d'intensità dei raggi.
- **SH L1 per probe** (R07-11, che chiede L2), interpolazione per pixel dei 4
  probe vicini con peso bilineare × peso di piano `exp2(-10000 (d/z)²)` (R07-04)
  e ripiego senza peso di piano.
- **Accumulo temporale** con i motion vector del prepass e rifiuto della storia
  quando la profondità cambia di più del 10% (R07-16), peso 0,1 del frame nuovo.
- **Composite** dopo il deferred lighting di Bevy e prima della passata opaca:
  somma additiva `irradianza × colore diffuso / π`, riportata dalla
  pre-esposizione fissa all'esposizione della vista; niente sui materiali unlit
  (R01-23).
- Le camere Patina ricevono `AmbientLight { brightness: 0 }`: la luce
  ambiente costante di Bevy si toglie, la sostituisce il gather (il cielo entra
  dai raggi).
- `--oxide-timing` (qualsiasi gioco con Patina) scrive i tempi GPU delle passate nel log.

Verifica su `patina_test`:
- `compare` e Lit contro `--no-patina`: con Patina le facce in ombra delle scatole
  della Cornell prendono il verde e il rosso delle pareti e la luce segue
  l'occlusione. Senza, l'ambiente costante di Bevy dà un grigio uniforme.
- `indirect_diffuse`: irradianza liscia con il colore delle pareti sulle scatole.
- GPU: final gather 0,15 ms a 1600×900 (RTX 4080, `--oxide-timing`). Non misurate le
  passate della surface cache e del global SDF: girano con encoder propri fuori
  dal grafo di Bevy.

Differenze e limiti:
- **Niente screen trace** sul depth buffer (R07-07, primo stadio): i dettagli
  sotto la risoluzione delle mesh SDF non fanno ombra.
- **Niente importance sampling** (R07-06), filtro spaziale tra probe (R07-10),
  speculare ruvida (R07-14) né AO a corto raggio (F4 del piano, R09-01…10).
- **SH L1 invece di L2.**
- Con il sole molto forte di `patina_test` la differenza nelle ombre profonde è
  piccola.

## F5 — Radiance cache (fatta)

Cosa c'è (`radiance_cache.rs`, `radiance_cache*.wesl`), istanza opaca degli
screen probe (cap. 06 §2):
- **Clipmap di probe**: 4 livelli da 48³ celle attorno alla camera, la prima
  con half-extent di 25 m (celle da 1,04 / 2,08 / 4,17 / 8,33 m). Ogni livello
  si aggancia alla sua cella, quindi i probe stanno sui multipli della cella e
  quelli dei livelli diversi coincidono.
- **Indirezione** di 4 × 48³ parole, ricostruita a ogni frame: si svuota, gli
  screen probe marcano gli otto probe che l'interpolazione leggerà (dissolvenza
  di una cella al bordo, dither 0), i probe del frame prima sopravvivono se sono
  ancora nella clipmap e marcati da meno di 8 frame, gli altri tornano nella
  free list.
- **Allocazione** dalla free list o dall'allocatore, fino a 8192 probe; oltre,
  il probe si perde come nella specifica.
- **Priorità**: istogramma di 16 bucket. I probe nuovi (bucket 0) si tracciano
  sempre; poi conta l'età della luce rispetto all'ultimo uso, divisa per
  livello + 1. Budget di 256 probe per frame × velocità di aggiornamento,
  massimo 1024.
- **Trace**: 16×16 raggi per probe sull'ottaedro equi-area, senza jitter, da
  `TMin = √3 · cella` fino alla distanza massima, contro il global SDF con la
  luce della surface cache; cielo sui mancati.
- **Filtro spaziale** con i sei vicini della stessa clipmap: peso d'angolo
  (soglia 0,2 rad, la distanza del vicino limitata alla nostra) e test di
  visibilità nei due sensi a 2 · TMin. **Accumulo temporale** con peso 0,25,
  azzerato per i probe nuovi.
- **Atlas finale** 2304×1152 RGBA16F, 18×18 texel per probe con il bordo
  ottaedrico, filtrabile.
- **Lookup** nel final gather: il raggio si ferma a `TMin + √3 · cella`
  (3,6 m nella prima clipmap); se non ha colpito nulla legge gli otto probe
  con pesi trilineari e correzione di parallasse su una sfera di 1,5 · TMin.
  Se nessun probe ha ancora dati, il raggio continua fino in fondo.
- **Reset** (R06-16): primo frame, cambio della pre-esposizione, alla
  riaccensione, e a ogni cambio globale della luce. Contano numero e colore
  delle luci, direzione delle direzionali e cielo, non la posizione delle luci
  locali. Il frame del reset ritraccia fino a 1024 probe.
- `PatinaSettings::radiance_cache` (default acceso), oppure
  `--oxide-patina-no-radiance-cache` per i confronti.

Verifica:
- `cargo test -p oxide_render`:
  - probe sui multipli della cella, coincidenti tra livelli;
  - clipmap ferme finché la camera resta nella cella;
  - la firma della luce cambia con colore, sole, cielo e numero di luci, non
    con una luce locale che si muove.
- Visualizer `radiance_cache` (sfere dei probe) e `radiance_cache.atlas`, su
  `patina_test`, Sponza e nell'editor: probe allocati attorno alle superfici
  visibili, circa un terzo dell'atlas usato.
- Sponza, 1600×900, RTX 4080, `--oxide-timing`:

  | | final gather | radiance cache | totale |
  |---|---|---|---|
  | senza cache | 1,25 ms | — | 1,25 ms |
  | con cache | 0,91 ms | 0,31 ms | 1,22 ms |

  I raggi lunghi del gather costano un quarto in meno e la cache li ripaga.
  `indirect_diffuse` con la cache è più pulita negli spazi grandi (loggiato
  superiore, pavimento). Il rumore ad alta frequenza scende dell'8%.
- Editor con Sponza: 75–85 FPS con la cache accesa.

Differenze e limiti:
- **Probe da 16×16 raggi** invece di 32×32 e un solo mip: un atlas a 32 con
  8192 probe sarebbe 4× più grande e il trace 4× più caro.
- **Costo uniforme**: niente probe a metà o doppia risoluzione per distanza
  (§2.3.4) né "force downsample".
- **Niente correzione `T²/…`** dell'intensità nella parallasse.
- **Niente probe adattivi**, cielo a parte (sky visibility) né istanze per
  la traslucenza e l'irradiance field.
- **Le riflessioni non leggono ancora la cache**: tracciano fino in fondo.
- La cache è per vista: due camere Patina hanno due cache.

## F7 — Ray tracing hardware (fatta)

Cosa c'è (`hardware_rt.rs`, `hardware_rt.wesl`):
- **Scena di Solari**: `bevy_solari::scene::RaytracingScenePlugin` (BLAS, TLAS,
  buffer bindless), feature `bevy_solari` di Bevy in `oxide_render`. La
  `SolariLightingPlugin` non c'è: la luce resta quella di Patina.
- **Copie RT delle mesh**: Solari vuole esattamente posizione, normale, UV e
  tangente con indici a 32 bit. Per ogni entità visibile con `Mesh3d` e
  `StandardMaterial` Patina crea un figlio interno (`PatinaInternal`, nascosto
  nell'editor) con `RaytracingMesh3d`:
  - la copia ha le posizioni vere; normali, UV e tangenti sono di riempimento;
  - c'è un solo materiale neutro;
  - fino a 4 milioni di vertici convertiti per frame, una copia per mesh
    sorgente.
  Solari non guarda la visibilità: il figlio perde la `RaytracingMesh3d` quando
  l'entità si nasconde (varianti di Sponza).
- **Ray query** nel final gather, nelle riflessioni e nel trace dei probe della
  radiance cache, al posto di mesh SDF e global SDF:
  - normale geometrica dal triangolo colpito, nessun culling;
  - luce dalla surface cache con gli oggetti della cella della clipmap più fine
    (come gli hit del global SDF).
- **Varianti delle pipeline** con `HARDWARE_RT`: il modulo `hardware_rt.wesl` si
  importa solo con `@if(HARDWARE_RT)`, quindi senza RT gli shader non contengono
  né ray query né binding array.
- **Una decisione per tutta la vista** (R01-04): `PatinaSettings::hardware_ray_tracing`
  (spento di default, `--oxide-patina-hardware-rt`). Serve anche che la GPU abbia
  le feature di Solari, che tutte le mesh visibili abbiano la copia, e che TLAS
  e pipeline siano pronte nel frame. Altrimenti si usano le distance field.
- `HardwareRtStatus` (main world → render world): supportato, richiesto, mesh
  pronte, mesh in attesa.

Verifica (RTX 4080, 1600×900):
- `cargo test -p oxide_render`:
  - la decisione: GPU senza feature o mesh in preparazione → distance field;
    `rt_compare` → metà destra;
  - la copia soddisfa la verifica di compatibilità di Solari (indici U16 → U32,
    attributi in ordine), le linee si scartano.
- `rt_compare` su `patina_test`, su Sponza e nell'editor (porta propria): le due
  metà sono coerenti.
- Su Sponza l'immagine RT è più pulita: niente macchie scure alla base delle
  colonne e sotto il loggiato. Le distance field delle mesh grandi (voxel fino a
  0,67 m) occludono troppo vicino al pavimento. Luminanza media dell'indiretta
  35 con SDF, 45 con RT.
- Sponza `--bench --oxide-timing`:

  | | gather | radiance cache | riflessioni | frame (var. 1 / 2 / 3) |
  |---|---|---|---|---|
  | distance field | 0,90 ms | 0,31 ms | 0,13 ms | 16,6 / 16,1 / 18,4 ms |
  | ray tracing | 0,60–0,72 ms | 0,33–0,41 ms | 0,11–0,13 ms | 16,7 / 16,4 / 20,1 ms |

  Le passate di Patina costano meno con le ray query. Nella variante 3 il frame
  costa 1,7 ms in più per la TLAS di 10 000 candele.

Problemi incontrati:
- Con le copie RT sulle entità stesse, quindi con i loro materiali, la
  variante 3 di Sponza si bloccava: CPU e GPU ferme, nessun frame. Le 10 000
  fiamme emissive diventano luci di Solari. Con i figli e il materiale neutro il
  blocco sparisce. La causa esatta dentro Solari non è isolata.

Differenze e limiti:
- **Niente hit lighting** né valutazione dei materiali agli hit: la luce viene
  dalla surface cache, quindi dove le card mancano (Sponza) gli hit sono neri
  come con le distance field.
- **World cache** (spenta di default nella specifica) non implementata; il
  visualizer `world_cache` non è registrato.
- **Ombre della surface cache** ancora con le distance field: le passate di
  lighting girano in encoder propri fuori dal grafo.
- **Far field** (§2.3.9) e trace delle istanze lontane non separati: la TLAS è
  una sola.
- Le copie RT duplicano i vertici in memoria GPU (48 byte per vertice, con
  normali, UV e tangenti di riempimento); non misurato.
- **Senza ray query** il plugin di Solari non si carica (avviso nel log), le
  varianti `HARDWARE_RT` non si creano e Patina resta sulle distance field,
  anche con `hardware_ray_tracing` acceso o in Epic; `rt_compare` scrive
  "hardware RT not supported by this GPU" nell'etichetta. Per provarlo su una
  GPU che le ha: `OXIDE_DISABLE_RAY_QUERY=1` nell'ambiente del gioco (o
  dell'editor, che lo passa al gioco) crea il device senza la feature.
  Provato su PatinaTest (RTX 4080 senza ray query, gioco Development): Cornell
  box con i rimbalzi colorati, riflessi sulla sfera e sulla lastra, 137 FPS
  nel viewport; in Epic con `hardware_ray_tracing` acceso nessun errore
  (`docs/patina/senza_ray_query.jpg`).

## F8 — Rifiniture (fatta, semplificata)

### Livelli di scalabilità (R01-29)

`Patina::quality` (`PatinaQuality`), per camera, e il gruppo
`global_illumination` delle `RenderSettings`:
- `mode`:
  - `Game` (default): lascia Patina come l'ha messa il gioco, ma ne imposta la
    qualità;
  - `Off`: toglie Patina dalla camera, e resta la luce di Bevy;
  - `Patina`: la mette, con la qualità scelta.
- `quality`:

  | Livello | Cosa fa | Patina su Sponza (ms GPU) |
  |---|---|---|
  | Low | gather a irradiance field, luce della cache a metà velocità | 0,47 |
  | Medium | screen probe senza mesh SDF, niente raggi di riflessione | 1,09 |
  | High (default) | screen probe con mesh SDF e riflessioni | 1,34 |
  | Epic | come High, più ray tracing hardware se c'è e il doppio dei probe della radiance cache | 1,08 (con RT) |

- `--oxide-patina-quality low|medium|high|epic` per le prove.
- Senza mesh SDF il global SDF parte a due voxel della clipmap più fine:
  partendo da zero colpiva la superficie stessa e Medium usciva quasi nero.
- La luce della surface cache è una sola per tutte le viste: rallenta solo se
  tutte le camere Patina sono Low.

### Gather a irradiance field (R09-18…21)

La qualità Low usa la radiance cache della vista come irradiance field:
- TMin 0;
- dopo il filtro, ogni probe tracciato salva SH L1 dell'irradianza e una
  validità: non è valido con più di un quarto dei raggi che colpiscono entro il
  5% di cella, cioè probe dentro la geometria;
- per pixel, gli otto probe attorno con pesi trilineari × peso di faccia
  posteriore (wrap al quadrato), poi lo stesso accumulo temporale del gather;
- niente raggi per screen probe: gli screen probe servono solo a marcare.

Differenze: niente rilocazione dei probe né test di occlusione (varianza delle
distanze); le zone sotto i portici prendono meno luce che con gli screen probe.

### Volume per traslucidi e nebbia (cap. 09 §4)

`translucency_volume.rs`:
- **Froxel**: 32 px, 26 slice esponenziali (`log2(d + 1) · 4`) fino a 80 m.
- **Raggi**: 9 per froxel, sull'ottaedro 3×3 con jitter di posizione (Halton)
  e di direzione. Global SDF fino alla consegna, poi radiance cache opaca (solo
  se gli otto probe ci sono quasi tutti: i froxel non marcano), poi il resto
  del raggio o il cielo.
- **Contenuto**: radianza media e banda 1 della luminanza, accumulo temporale
  0,9 riproiettato.
- **Quando gira**: solo sulle camere con `VolumetricFog` di Bevy e almeno un
  `FogVolume`, o con il visualizer `patina.translucency_volume`. Costo
  0,52 ms su `patina_test`.
- **Consumatore**: un pass additivo dopo la nebbia volumetrica di Bevy. Lungo il
  raggio del pixel, slice per slice, lo scattering dei `FogVolume` (densità ×
  scattering × colore, fase isotropa) diffonde la radianza del froxel, con
  l'estinzione per tratto.
- `patina_test --fog`: una scatola di nebbia sopra la scena, con la
  `VolumetricLight` sul sole.

Differenze:
- **I materiali traslucidi di Bevy non leggono il volume**: servirebbe toccare i
  loro shader. Restano con la luce ambiente di Bevy.
- Nessun filtro spaziale, nessuna radiance cache dedicata (§4.5), fase
  isotropa invece di Henyey-Greenstein.

## F6 — Riflessioni (parziale)

Cosa c'è (`reflections.wesl`, nel sistema del gather):
- **Raggi dedicati** sui pixel con roughness sotto 0,4
  (`gi.Reflections.MaxRoughnessToTrace`):
  - uno per blocco 2×2, con il pixel tracciato che ruota ogni frame (R08-05);
  - direzione da un campione GGX della normale, specchio esatto sotto 0,001
    (R08-06);
  - catena mesh SDF → global SDF → cielo con la luce della surface cache;
  - limite d'intensità.
- **Ricostruzione** a piena risoluzione dai raggi validi vicini e accumulo
  temporale con riproiezione (peso 0,25).
- **Composite speculare.** Le riflessioni sotto la roughness massima e la
  speculare ruvida sopra, approssimata con l'irradianza / π, si mescolano con
  la dissolvenza di 0,1 (R08-01). Il risultato si moltiplica per la BRDF
  ambientale approssimata di Karis, con F0 dalla reflectance e dal metallic
  del G-buffer (R08-23).
- `patina_test` ha ora un pavimento lucido e una sfera cromata.

Verifica:
- La sfera cromata riflette terreno, cielo e i bordi rosso/verde della Cornell.
  Senza Patina, e senza environment map, sarebbe nera fuori dai riflessi
  delle luci.
- `compare`: a sinistra le facce in ombra delle scatole sono nere, a destra
  hanno la luce indiretta.

- Il pavimento lucido riflette la parete rossa, le scatole e il verde della
  Cornell box, anche nell'immagine Lit.

**Problema trovato e risolto.** Il pavimento all'inizio rifletteva solo la luce
del terreno. Il terreno di 80 m ha una mesh SDF grossolana (voxel 0,67 m) e i
raggi, partiti 5 cm sopra, lo "colpivano" subito con il bias costante. Ora
l'espansione della superficie cresce con la distanza dall'origine (R05-06),
come chiede la specifica. Questo toglie le auto-intersezioni anche ai probe
del gather.

Differenze dalla specifica:
- niente resolve con i pesi BRDF dei vicini (R08-17);
- niente denoiser spaziale né clamp di vicinato in YCoCg (R08-19…22);
- niente riflessioni dell'acqua né dei traslucidi (R08-03);
- niente hit lighting (R08-13).

Problemi a parte, non di Patina:
- Nei Megascans l'import non produce le texture `_H` (altezza) che il glTF
  referenzia: "Path not found …_4K_H.ktx2".
