# Patina

Patina è l'illuminazione globale dinamica di Oxide. Il piano è in
[patina-plan.md](patina-plan.md), la specifica in `C:\Users\paolo\realtime-gi-spec`.
Questa nota registra lo stato di ogni fase: cosa c'è, come è stato verificato,
le scelte fatte e le differenze dalla specifica.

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

Menu "Visualize ▾" nel toolbar del viewport, oppure:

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
| `patina.overview` | F0 | Griglia 3×2: immagine finale, base color, normali, roughness, emissivo, profondità |
| `patina.gbuffer.*` | F0 | Un canale del G-buffer: `base_color`, `normal`, `roughness`, `metallic`, `emissive`, `depth` |
| `patina.mesh_sdf` | F1 | Raggi della camera contro i soli distance field delle mesh, colore per oggetto |
| `patina.global_sdf` | F1 | Raggi della camera contro le clipmap del global SDF, colore per clipmap |
| `patina.sdf_cull_grid` | F1 | Oggetti per froxel del cull grid alla profondità visibile (heatmap 0–32) |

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
  - quando la camera esce di 1/8 dell'estensione dal centro, o quando la scena
    cambia;
  - una clipmap per frame, la più vecchia;
  - niente coverage né object grid: arriveranno con la surface cache (F2), che
    ne ha bisogno per l'ombreggiatura degli hit.
- **Cull grid costruito sulla CPU** proiettando le sfere degli oggetti, senza il
  test con la gerarchia di profondità né il campionamento del SDF al centro
  della cella (R05-05 SHOULD).
- **Oggetti in movimento**: qualsiasi trasformazione che cambia ricompone tutte
  le clipmap. La specifica separa cache statiche e mobili; da fare se un gioco
  con molta fisica lo richiede.

Problemi a parte, non di Patina:
- Nei Megascans l'import non produce le texture `_H` (altezza) che il glTF
  referenzia: "Path not found …_4K_H.ktx2".
