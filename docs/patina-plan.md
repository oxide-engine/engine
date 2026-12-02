# Patina: piano di implementazione

Patina è l'illuminazione globale dinamica e il sistema di riflessioni di OxideEngine. Calcola
l'interriflessione diffusa, la luce del cielo con occlusione, la luce degli emissivi e le
riflessioni speculari, senza bake e con un budget fisso per frame.

La specifica è in `C:\Users\paolo\realtime-gi-spec\`: README e capitoli 01–09, più il capitolo 10 con
tutti i requisiti numerati `Rnn-mm`. Questo piano dice in che ordine e in che forma la portiamo in
Oxide. Le formule, le costanti e i formati sono nella spec e qui non si ripetono.

## Decisioni prese

- Nome **Patina**. È un modulo di `crates/oxide_render` (`oxide_render::patina`), accanto a Facet
  (`oxide_render::facet`).
- Si accende **per camera**. Le camere senza il componente usano l'illuminazione standard di Bevy.
- **Budget**: ≤ 4 ms di GPU a 1600×900 su Sponza con la RTX 4080.
- **Ambito pieno**:
  - surface cache a card (cap. 02–04);
  - percorso **senza ray tracing hardware**, su distance field, che diventa la base comune;
  - ray tracing hardware (tramite la scena di `bevy_solari`) come acceleratore, più avanti.
- **Ordine**: si lavora in parallelo a Facet. Le fasi F0–F6 vanno su mesh normali; l'aggancio a Facet
  arriva quando Facet è pronto; poi F7–F8.
- **Shader** solo WGSL/WESL. **Commenti** in italiano.

## Architettura

### Moduli

| Modulo | Bevy | Contenuto |
|---|---|---|
| `patina::core` | no | Algoritmi CPU testabili senza GPU: generazione delle card (cap. 02), bake delle mesh SDF a brick (cap. 05 §3.1), allocatore di pagine e page table (cap. 03), istogramma delle priorità e budget (cap. 04 §3), generatore di direzioni (cap. 01 §1.2) |
| `patina` | sì (feature `bevy`, default) | Plugin, componenti, extract, risorse GPU persistenti, nodi di rendering, shader `.wesl` |
| `patina::debug` | sì | Viste di debug: scena proxy, copertura, atlas, probe |

`oxide_import` usa `patina::core` con `default-features = false`, come fa già per `facet::core`.

**Chi crea `oxide_render`**: la prima sessione che parte crea il crate, l'altra lo estende.

- Feature `bevy` di default.
- `bevy = "=0.20.1"` nel workspace, perché usiamo interni degli shader di Bevy.
- La regola del workspace su chi può dipendere da Bevy cita già `oxide_render`.
- **Attenzione**: il piano di Facet dà `oxide_render` per già presente e vuoto su `dev`. Al commit
  1da45ba non esiste ancora.

### Aggancio a Bevy

- **Componente sulla camera `Patina`** (riflesso):
  - richiede `Hdr`, `DepthPrepass`, `DeferredPrepass`, `MotionVectorPrepass` e `Msaa::Off`;
  - porta le impostazioni per vista (metodo di gather, qualità, distanze);
  - le impostazioni globali stanno nella risorsa riflessa `PatinaSettings`.
- **Tunable** chiamati come nella spec, con prefisso `patina.` al posto di `gi.`. Diventano campi
  riflessi, quindi si leggono e si cambiano dall'editor e da `oxide editor game.brp` senza codice nuovo.
- **Materiali**: Patina ha bisogno di tutto l'opaco nel G-buffer, quindi le scene con Patina usano
  `DefaultOpaqueRendererMethod::deferred()`. I materiali forward-only restano visibili ma non ricevono
  GI, come nella spec (R01-02: solo shading deferred).
- **Ordine nel frame**: nodi nel grafo `Core3d`, nell'ordine del cap. 01 §1.4.
  1. **Prima del prepass**: aggiornamento della scena.
     - Un task CPU su `AsyncComputeTaskPool` lanciato in `PostUpdate`: lettura del feedback,
       culling delle card, scelta delle pagine da catturare.
     - Lato GPU: resample, upload, cattura, dilatazione, copia negli atlas.
  2. **Prima della passata opaca**: lighting della surface cache.
  3. **Dopo il prepass deferred**: classificazione delle tile, final gather, radiance cache,
     riflessioni.
  4. **Dopo `deferred_lighting`**: composite additivo (`sceneColour + indirect`, R01-23).
     - Sulle camere con Patina, `GlobalAmbientLight` ed environment map diffusa vanno spente: la
       luce del cielo arriva dai raggi tracciati.
- **Niente async compute**: wgpu ha una sola coda. La macchina a stati a tre flag del cap. 01 §1.4
  si riduce al caso "nothing async": gather, riflessioni e composite in un'unica chiamata. Restano i
  nomi e i punti di aggancio, così un'eventuale seconda coda non cambia l'interfaccia.
- **Stato per vista**: una componente nel render world per entità camera, con le storie temporali.
  - Si azzera su:
    - cambio di risoluzione;
    - camera cut;
    - cambio di tunable (R07-17);
    - Play-In-Editor, hot restart e cambio di scena: un messaggio `PatinaReset` emesso da
      `oxide_runtime`.
  - Si libera quando il componente sparisce dalla camera (R01-25).
- **Formato del lighting**: `patina.LightingDataFormat`, con default 11:11:10 float (R01-08).
  - Se su DX12/Vulkan, con wgpu 30, `Rg11b10Ufloat` non è scrivibile come storage, il default diventa
    16F. Si verifica in F0.
  - **Pre-esposizione fissa** `2^-4` per tutta la luce in cache.

### Unità

La spec è in centimetri, Bevy in metri: tutte le distanze si dividono per 100. Esempi:

| Grandezza | Spec | Oxide |
|---|---|---|
| Surface bias | 5 | 0,05 m |
| Distanza di trace sulle mesh SDF | 180 | 1,8 m |
| Raggio del cull grid / card trace end | 4000 | 40 m |
| Half-extent della prima clipmap del global SDF | 2500 | 25 m |
| Bucket di distanza delle card | `log2(max(1, d − 1000))` | `log2(max(1, (d − 10) · 100))` |
| Max trace distance (post-process) | 20000 | 200 m |
| Raggio minimo degli oggetti nel cull | 30 | 0,3 m |

Le costanti stanno tutte in un solo file, `patina::core::units`, con un test che controlla la
conversione.

### Pipeline degli asset

Due passi di import per mesh, nel database di `oxide_project`, con cache per chiave come i KTX2. Le
opzioni si impostano nel sidecar `.oxmeta` (`[patina] cards`, `[patina] sdf_resolution_scale`).

1. **Card**: generazione delle card del cap. 02 (voxel da 10 cm, surfel, cluster, al massimo 12 card).
2. **Mesh SDF**: bake sparso a brick 8³, 3 mip, banda di 4 voxel (cap. 05 §3.1). Il bake usa un BVH
   CPU con query di distanza e segno da raggi, in parallelo con `rayon`.

Il gioco li carica come asset accanto alla mesh. Una mesh senza dati Patina non entra nella scena
proxy, e nella vista di copertura risulta "assente" (R09-33).

### Mesh di prova ad alto numero di poligoni

Oltre a Sponza, si usano i Megascans di `A:\FabLibraryCache\`: 107 glTF con i loro `.bin`, in
cartelle per GUID, ~42 GB.

- I file in `A:` **non si modificano**. Quelli che servono si copiano nel progetto di prova
  `N:\OxideProjects\PatinaTest` (`Content/Megascans/…`) e si importano con `oxide import`.
- Selezione iniziale, per coprire i casi della spec:
  - superfici e rocce grandi (`beach_cliff`, `rocky_sand`): card multiple, distance field di mesh
    grandi, contatto con il terreno;
  - vegetazione a maschera alfa e a doppia faccia (`desert_cotton`, il `.bin` più grande, ~46 MB;
    `cotton_grass`, `aloe_vera`): regola delle card per le mesh a doppia faccia (R02-06), trace con
    trasparenza dithered (R05-07), probe del foliage (R07-04);
  - oggetti piccoli e fitti: culling per raggio minimo (R05-05).
- Altri asset scaricati dalla rete con Chrome solo se manca un caso, chiedendo prima all'utente per
  ogni download.
- `games/patina_test` carica sia le scene sintetiche (Cornell box, corridoio, emissivi) sia una scena
  Megascans con scogliera, vegetazione e oggetti sparsi, con una camera a percorso fisso per il bench.

## Visualizer (obbligatori, uno o più per fase)

Sono modi di vista dell'editor che mostrano i buffer intermedi, sul modello delle visualizzazioni di
Lumen nel viewport di Unreal. Si possono scegliere:
- dal menu di vista del viewport, nella sezione "Patina";
- dalla control API, con `viewport.view_mode` `{ "mode": "patina.<nome>" }`;
- dal gioco, con il metodo BRP `oxide.view.set_mode`.

**Regola**: ogni fase F1–F7 si considera chiusa solo se i suoi visualizer funzionano dall'editor e
dalla control API. Non si lasciano in fondo.

**Infrastruttura (F0)**:
- `ViewMode` in `oxide_protocol` acquisisce una variante `Visualize(Visualization)`.
  `Visualization` è un enum `Copy` condiviso con Facet, con nomi serde stabili (`patina.surface_cache.albedo`,
  `facet.clusters`, …).
- `PROTOCOL_VERSION` va incrementato una volta sola, insieme a Facet.
- Il menu del viewport si costruisce dall'elenco che il gioco dichiara (`oxide.view.modes`), così un
  modo nuovo non richiede codice nell'editor.
- Lato render, un nodo di visualizzazione dopo il composite sostituisce l'immagine con il buffer scelto
  e una legenda (nome, scala, unità).
- Ci sono anche:
  - **Patina Overview**: griglia 3×2 con scena proxy, copertura, luce diretta, luce indiretta, gather
    e riflessioni, come la "Lumen Overview";
  - **split screen** per i confronti A/B: con/senza Patina, SDF/hardware RT.
- I testi della UI in inglese passano per l'i18n dell'editor.

| Fase | Visualizer (id `patina.*`) | Cosa mostra |
|---|---|---|
| F1 | `mesh_sdf` | Raggi primari contro le sole mesh SDF: normali e passi di sphere tracing (heatmap) |
| F1 | `global_sdf` | Raggi primari contro il global SDF: normali, clipmap colpita per colore, passi |
| F1 | `sdf_cull_grid` | Oggetti per cella del cull grid (heatmap) |
| F2 | `card_placement` | Le card di ogni mesh come riquadri colorati per direzione, sovrapposti alla scena |
| F2 | `surface_cache.albedo` / `.normal` / `.emissive` / `.depth` | La scena proxy (raggi primari tracciati) ombreggiata da un solo canale della cache (R09-32) |
| F2 | `surface_cache.coverage` | Rosa: hit senza campione valido; giallo: oggetto assente dalla cache (R09-33) |
| F2 | `surface_cache.resolution` | Livello di risoluzione della pagina campionata |
| F2 | `surface_cache.feedback` | Pagine usate di recente e pagine ad alta risoluzione richieste dal feedback |
| F2 | `surface_cache.atlas` | L'atlas fisico 2D in sovrimpressione, a scelta per canale |
| F3 | `surface_cache.direct` / `.indirect` / `.final` | Luce diretta, radiosity e luce finale della cache sulla scena proxy |
| F3 | `surface_cache.updates` | Heatmap delle pagine aggiornate questo frame, diretta e indiretta (budget) |
| F3 | `scene` | La "Lumen Scene": luce finale della cache, cioè quello che vedono i raggi |
| F4 | `screen_probes` | Posizioni dei probe uniformi e adattivi, colorati per tipo e validità |
| F4 | `screen_probe_radiance` | Radianza ottaedrica dei probe a griglia (atlas) |
| F4 | `trace_stage` | Quale tracer ha risolto il raggio: schermo, mesh SDF, global SDF, cache, cielo |
| F4 | `indirect_diffuse` | Solo la luce indiretta diffusa, prima del composite |
| F4 | `short_range_ao` | AO a corto raggio e bent normal |
| F4 | `screen_trace` | Esito degli screen trace: hit, incerto, mancato |
| F5 | `radiance_cache` | Sfere dei probe della radiance cache con la loro radianza, colore per clipmap |
| F5 | `radiance_cache.atlas` | L'atlas dei probe e l'occupazione dell'allocatore |
| F6 | `reflections` | Solo le riflessioni tracciate, prima del composite |
| F6 | `reflection_rays` | Pixel con raggi dedicati contro speculare ruvida del gather (soglia di roughness) |
| F6 | `reflections.denoiser` | Ingresso grezzo, dopo il resolve, dopo il temporale, dopo lo spaziale |
| F7 | `rt_compare` | Split screen SDF / hardware RT sulla stessa vista, più la differenza assoluta |
| F7 | `world_cache` | Celle della world cache colorate per livello, con la loro radianza |

## Fasi

Ogni fase finisce con un commit verificabile e una nota in `docs/patina.md`. Fa parte del "fatto" di
ogni fase anche questo: i visualizer della fase, elencati nella tabella sopra, funzionano dal menu e da
`viewport.view_mode`, e i loro screenshot su Sponza e sulla scena Megascans vanno nella nota. Dove serve un confronto
visivo, il banco di prova è Sponza (`games/sponza`, varianti 1–3, `--bench`) più una scena di test
nuova, `games/patina_test`: Cornell box, corridoio con luce indiretta, emissivo, oggetti in movimento.

### F0 — Fondamenta

- Crate `oxide_render`, se non lo ha già creato Facet.
- Plugin e componente `Patina`, `PatinaSettings`, stato per vista.
- Feature `render` in `OxidePlugins`.
- Camera deferred in Sponza e in `patina_test`.
- Pre-esposizione e formato del lighting; diagnostica GPU per passata (timestamp query di Bevy).
- Infrastruttura dei visualizer (vedi sopra): `ViewMode::Visualize`, elenco dei modi dichiarato dal
  gioco, menu "Patina" nel viewport, nodo di visualizzazione, Overview e split screen.
- Progetto di prova `N:\OxideProjects\PatinaTest` con i Megascans copiati da `A:` e importati.

**Fatto quando**:
- Sponza in deferred è uguale a prima a occhio;
- il bench registra il riferimento di FPS e ms, anche sulla scena Megascans;
- un visualizer di prova (le normali del G-buffer) si sceglie dal menu e con
  `viewport.view_mode`.

Requisiti: R01-01, R01-08, R01-09 (bind group con ripieghi neri o vuoti), R01-25.

### F1 — Distance field

- Bake delle mesh SDF all'import (con test sul core).
- Atlas di brick 3D `R8Unorm` e tabella di indirezione sulla GPU.
- Global SDF a clipmap composto sulla GPU dalle mesh SDF, con pagine sparse e mip grossolano;
  aggiornamento incrementale per le clipmap che scorrono.
- Cull grid a froxel.
- Tracer: mesh SDF, poi global SDF, poi cielo (cap. 05 §5).
- Vista di debug con normali e distanza dei raggi primari.

**Fatto quando**:
- la vista SDF di Sponza ha la forma giusta, senza buchi né fughe evidenti;
- il bake di Sponza con le candele finisce in tempi accettabili (da misurare: obiettivo < 2 min);
- il trace di debug sta sotto 1 ms.

Requisiti: R01-05, R01-10, R05-01…R05-11.

### F2 — Scena proxy e surface cache

**F2a, scena proxy (cap. 02)**:
- caricamento delle card;
- gruppi di primitive per istanza;
- culling a distanza;
- risoluzione per card;
- buffer GPU con indici stabili e upload dei soli elementi sporchi.

**F2b, surface cache (cap. 03)**:
- atlas a pagine da 128 (albedo, normale, emissivo, profondità);
- page table e allocatore;
- richieste prioritarie con budget di 300 catture;
- cattura ortografica con raster di mesh normali al LOD più basso;
- dilatazione, copia e resample;
- feedback dai raggi con readback asincrono;
- campionamento della cache a un hit.

**Fatto quando**:
- la vista della scena proxy mostra albedo ed emissivo campionati dalla cache;
- la vista di copertura è quasi tutta valida su Sponza;
- muovendo la camera la risoluzione delle pagine segue la distanza e il feedback;
- i test del core passano (allocatore, page table, priorità).

Requisiti: R02-01…R02-19 (heightfield esclusi), R03-01…R03-23, R01-11…R01-13, R01-26…R01-28.

### F3 — Lighting della surface cache (cap. 04)

- Contesto di aggiornamento: budget in tile, istogramma a 16 bucket, liste di pagine.
- Luce diretta per tile con al massimo 8 luci e ombre tracciate sugli SDF; niente shadow map (R04-11).
- Radiosity con probe su griglia, SH a due bande e accumulo temporale.
- Combine: `(direct + indirect) · albedo / π + emissive`.
- Rilevamento dei cambi globali di luce.

**Fatto quando**:
- nella vista della scena proxy la Cornell box mostra il color bleeding e un secondo rimbalzo che
  emerge in pochi frame;
- spegnendo il sole, la cache si aggiorna entro ~1 s;
- il costo è ≤ 0,8 ms.

Requisiti: R01-14…R01-17, R04-01…R04-24.

### F4 — Final gather a screen probe e composite

- Classificazione delle tile.
- Probe uniformi e adattivi.
- Raggi 8×8 per probe con importance sampling.
- Catena di trace: screen trace su HZB, poi mesh SDF, poi global SDF, poi cielo. La radiance cache
  arriva in F5.
- Filtro spaziale, SH, interpolazione per pixel, integrazione diffusa e speculare ruvida, accumulo
  temporale.
- AO a corto raggio, in versione screen-space.
- Composite nel G-buffer di Bevy con le quattro uscite (R01-23).

**Fatto quando**:
- Sponza con Patina mostra luce indiretta stabile, senza fireflies né ghosting evidenti, muovendo la
  camera;
- il confronto A/B con e senza Patina va in `docs/patina.md` con gli screenshot;
- l'intero percorso sta nei 4 ms (vedi la ripartizione sotto).

Requisiti: R01-06, R01-07, R01-20…R01-23, R05-12…R05-14, R07-01…R07-18, R09-01…R09-10.

### F5 — Radiance cache (cap. 06, prima parte)

- Clipmap di probe, indirezione, allocazione e free list.
- Tracciamento a budget, filtro, accumulo su 4 frame, lookup con riproiezione.
- I raggi del final gather si accorciano e la cache fa da passaggio di consegne.

**Fatto quando**:
- in Sponza c'è meno rumore negli spazi grandi e i raggi lunghi costano meno, a parità di qualità
  (misura prima e dopo);
- un cambio globale di luce invalida tutto (R06-16).

Requisiti: R06-01…R06-18.

### F6 — Riflessioni (cap. 08)

- Raggi GGX sotto la roughness 0,4, a risoluzione piena, 2×1 o 2×2.
- Catena di trace come in F4.
- Resolve, denoiser temporale e spaziale.
- Composite con la speculare ruvida del gather.
- Riflessioni dell'acqua e dei traslucidi del primo strato: solo se servono a un gioco, altrimenti
  dopo F8.

**Fatto quando**:
- pavimenti lucidi e metalli in `patina_test` e in Sponza riflettono la scena fuori schermo;
- la transizione verso la speculare ruvida non si vede;
- il costo sta nel budget.

Requisiti: R08-01…R08-12, R08-15…R08-23, R01-24.

### Aggancio a Facet (quando Facet è pronto)

Facet espone, come interfaccia stabile:

1. **Cattura delle card**:
   - una funzione che rasterizzi le mesh Facet in viste ortografiche multiple (una per pagina di
     card), in batch, al LOD più grossolano;
   - scrive nei target albedo, normale, emissivo e profondità della capture atlas.
   - È la via a visibility buffer con shading per materiale su tile 8×8 (R03-16). Lato Patina la
     cattura è dietro il trait `CardCaptureBackend`: in F2b lo implementano le mesh normali, poi Facet.
2. **Mesh di ripiego** per istanza (LOD grossolano, indicizzata): serve al bake delle mesh SDF e,
   in F7, alle BLAS.
3. **Id di istanza stabili** ed eventi di aggiunta, rimozione, trasformazione e invalidazione, per
   mantenere stabili gli indici dei buffer di Patina (R02-14).
4. **G-buffer**: Facet scrive nel G-buffer deferred di Bevy con depth prepass e motion vector. Il suo
   piano lo prevede già (M7).

**Fatto quando** la variante 3 di Sponza (candele) sotto Facet ha GI e copertura come le mesh normali.

### F7 — Ray tracing hardware

- Scena ray tracing di `bevy_solari` 0.20.1 (BLAS/TLAS, materiali e luci bindless), con trace a ray
  query al posto degli SDF quando `patina.HardwareRayTracing` = 1 e la GPU lo permette (R01-04).
- Una sola decisione per tutta la view family; le ombre della surface cache con ray query.
- World cache opzionale, spenta di default come nella spec. Si valuta di riusare quella di Solari.
- Niente hit lighting: wgpu non ha pipeline ray generation. Il ripiego è la valutazione bindless dei
  materiali in compute, solo se serve.

**Fatto quando** l'immagine è coerente con `patina.HardwareRayTracing` 0 e 1 su Sponza e la variante
hardware non costa di più.

Requisiti: R01-04, R01-18, R01-19, R05-15…R05-18, R05-22, R06-19…R06-29.

### F8 — Rifiniture

- Volume per traslucidi e nebbia volumetrica (cap. 09).
- Preset di scalabilità low/medium/high/epic (R01-29).
- Gather a irradiance field per la fascia bassa (R09-18…R09-21).

## Budget di 4 ms (obiettivo iniziale, da correggere con le misure)

| Passata | ms |
|---|---|
| Aggiornamento scena e cattura | 0,3 |
| Lighting della surface cache | 0,8 |
| Radiance cache | 0,3 |
| Final gather (probe, trace, filtri, integrazione, temporale) | 1,6 |
| AO a corto raggio e composite | 0,3 |
| Riflessioni (2×2 sulle superfici lucide, denoiser) | 0,7 |
| **Totale** | **4,0** |

Se si sfora, si toccano queste leve, in questo ordine:
1. update factor del lighting;
2. risoluzione delle riflessioni;
3. downsample delle screen probe da 16 a 32;
4. risoluzione della radiance cache.

## Verifica

- `cargo test -p oxide_render --no-default-features`: test del core (card, bake SDF, allocatore,
  istogramma, unità).
- `sponza.exe --bench` con e senza Patina: FPS e ms per passata, nella tabella di `docs/patina.md`.
- `games/patina_test`: screenshot di riferimento per scena, confrontati a occhio a ogni fase.
- Visualizer dall'editor via control API: `oxide editor`, con una porta di controllo propria per non
  disturbare altre sessioni, `viewport.view_mode` per ogni modo della fase, screenshot. I tunable si
  controllano via BRP.
- Scena Megascans di `games/patina_test` (progetto `N:\OxideProjects\PatinaTest`) con la camera a
  percorso fisso, nel bench accanto a Sponza.
- Senza RT: su questa macchina (RTX 4080) il percorso F0–F6 non usa ray query per costruzione. Si
  verifica anche facendo partire `patina_test` senza le feature RT di wgpu.

## Rischi

| Rischio | Mitigazione |
|---|---|
| Volume di lavoro (F2–F4 sono il grosso della spec) | Fasi piccole e verificabili; heightfield, far field, ReSTIR e hit lighting fuori ambito |
| Costo del bake SDF su mesh enormi (candele: 19,5 M triangoli) | Bake parallelo, cache per chiave, risoluzione dal sidecar; con Facet si cuoce la mesh di ripiego |
| Formati storage di wgpu 30 (11:11:10) | Ripiego a 16F con il tunable della spec |
| Niente async compute | Budget calcolato tutto sulla coda grafica |
| Interni di Bevy 0.20 (nodi `Core3d`, G-buffer deferred, prepass) | Si toccano solo i punti pubblici; si fissa `=0.20.1`; Facet usa gli stessi |
| Finestra figlia dell'editor e `STORAGE_BINDING` sulla texture principale | Il composite scrive con un render pass, non come storage |
| Solari sperimentale (F7) | F7 è un acceleratore: senza, Patina funziona già |
| Conflitti con Facet in `oxide_render` | Moduli separati; i file condivisi sono `lib.rs`, `Cargo.toml` e il plugin della camera: modifiche piccole e rebase frequenti su `dev` |

## Fuori ambito

- Gather ReSTIR
- Far field
- Heightfield e voxel per i capelli
- Hit lighting
- Traslucenza ray traced
- Ottimizzazioni stereo
- Multi-GPU
- Variante path traced
