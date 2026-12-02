# Facet: geometria virtualizzata

Facet disegna mesh di qualsiasi densità con un costo legato ai pixel a schermo, non ai triangoli. Ogni mesh è spezzata in cluster da al più 128 triangoli, organizzati in un DAG di livelli di dettaglio. Per ogni vista la GPU sceglie il taglio del DAG che proietta circa un pixel di errore, scarta ciò che è fuori vista o nascosto, rasterizza in un visibility buffer a 64 bit e scrive il G-buffer deferred di Bevy.

Codice in `crates/oxide_render/src/facet`:

| Parte | Dove | Bevy |
|---|---|---|
| Builder del DAG, gerarchia, formato a pagine, selezione e residenza di riferimento, controlli di conformità | `core/` | no |
| Asset `.facet`, sostituzione delle primitive glTF | `asset.rs` | sì |
| Render world: buffer, culling, raster, occlusione, materiali, ombre | `render.rs`, `material.rs` | sì |
| Streaming delle pagine | `streaming.rs`, `readback.rs` | sì |
| Shader | `shaders/{cull,facet,hzb}.wesl` | |

`facet::core` non dipende da Bevy: lo usano l'import (`oxide_import`), la CLI e l'editor. Il plugin (`FacetPlugin`) sta dietro la feature `bevy` di `oxide_render` e lo aggiunge `OxidePlugins` con la feature `render` del runtime.

## Uso

1. Nel sidecar del glTF:

   ```toml
   [gltf]
   virtual_geometry = true
   ```

2. `oxide import` produce accanto al glTF `<glTF>.facet` (gerarchia, tabelle, pagine radice) e `<glTF>.facet_pages` (pagine di streaming). La griglia delle posizioni si regola per progetto con `[import] facet_position_precision` (passo `2^-n` m, default 14).
3. `oxide facet <glTF>` stampa i numeri di ogni primitiva e verifica tutte le pagine.
4. Il gioco non cambia: le primitive del glTF che hanno Facet vengono disegnate da Facet al posto della mesh normale, con il loro `StandardMaterial`.

Le primitive con `alphaMode` MASK o BLEND e quelle con colori per vertice non bianchi restano mesh normali, e l'import lo segnala.

## Come funziona

**Build** (`core::dag`, `core::hierarchy`)
- Cluster foglia da meshoptimizer: al più 128 triangoli e 255 vertici.
- A ogni livello i cluster si raggruppano (circa 16 per gruppo). Ogni gruppo si fonde e si semplifica a metà con bloccati i vertici condivisi con altri gruppi; posizioni e cuciture si confrontano per posizione. Poi si ridivide in cluster genitori.
- I genitori hanno errore = max(errore di semplificazione, errori dei figli) e una sfera che contiene quelle dei figli: gli errori sono monotoni salendo.
- I gruppi che non scendono passano a una semplificazione per raggruppamento di vertici; se anche quella non basta, restano radici.
- La gerarchia di culling è un albero a 4 figli per livello del DAG.

**Formato** (`core::format`, `core::encode`)
- Pagine da 128 KiB, uguali su disco e in GPU.
- Header di cluster da 128 byte.
- Posizioni a bit su una griglia unica per mesh, così i vertici bloccati decodificano agli stessi float.
- Normali ottaedriche, UV quantizzate per cluster, indici a 8 bit.
- Le pagine radice (con i cluster radice) sono sempre residenti.

**Selezione** (`core::cut`, `core::residency`, `cull.wesl`)
- Un cluster si disegna se il suo errore proiettato è al più un pixel e quello del genitore lo supera.
- Con le pagine parziali, un cluster i cui figli non sono disponibili fa da foglia di streaming.
- Un gruppo è disponibile se le pagine dei suoi figli sono residenti e lo sono i gruppi dei genitori: così il taglio resta singolo.

**Frame** (`render.rs`)
1. Culling, passata 1: istanze, gerarchia livello per livello, cluster. Si testano frustum, LOD e occlusione contro la piramide di profondità del frame precedente; i nascosti vanno in liste da ritestare.
2. Raster: software (compute, virgola fissa, regola top-left) per i cluster piccoli, hardware per gli altri, in un visibility buffer `R64Uint` con `atomicMax`.
3. Piramide dalla profondità attuale (Bevy + passata 1), poi passata 2 sui rimandati.
4. Viste deferred:
   - profondità e indice del materiale per pixel;
   - una passata per materiale ricostruisce gli attributi e scrive il G-buffer di Bevy;
   - luci e ombre le fa Bevy.

   Viste forward: ombreggiatura provvisoria.
5. Piramide per il frame dopo. Lettura dei contatori e delle richieste di streaming, senza bloccare.

Ombre: per ogni vista luce, culling con il frustum della luce e il LOD della camera, poi raster di sola profondità nella shadow map.

Streaming:
- Pool di slot da 128 KiB.
- La traversata chiede le pagine mancanti e timbra quelle usate.
- La CPU legge dal `.facet_pages` (a intervalli) le pagine più urgenti, genitori prima, e libera con LRU.
- Tabella delle pagine e disponibilità dei gruppi si ricalcolano a ogni cambiamento.

## Opzioni da riga di comando

| Opzione | Effetto |
|---|---|
| `--facet-view <nome>` | vista di debug: `triangles`, `clusters`, `instances`, `vis_buffer`, `groups`, `lod_level`, `raster_mode`, `overdraw`, `occlusion_pass`, `pages` (anche la risorsa riflessa `FacetDebugView`, via BRP) |
| `--facet-stats` | contatori GPU e streaming nel log ogni 2 s |
| `--facet-pool-mib <n>` | pool delle pagine di streaming (default 256) |
| `--facet-deferred` | rende deferred le camere 3D (G-buffer e luce di Bevy) |
| `--facet-off` | mesh normali anche dove c'è Facet, per confrontare |
| `--facet-fallback` | mesh di ripiego al posto delle originali (vista "Evaluate") |
| `--facet-cpu-cut` | taglio scelto dalla CPU invece che dalla GPU |
| `--facet-raster sw\|hw` | solo raster software o solo hardware |
| `--facet-no-occlusion` | occlusione spenta |
| `--facet-screenshot <png>` | salva la finestra dopo `--facet-screenshot-delay` s (default 10) ed esce |

## Verifiche

**Test senza GPU** (`cargo test -p oxide_render --no-default-features`), quelli della spec:
- invarianti di monotonia;
- taglio singolo su viste diverse;
- nessuna crepa su una sfera chiusa con cuciture, a soglia uniforme e variabile;
- gerarchia uguale alla forza bruta;
- isole separate;
- determinismo;
- formato andata e ritorno;
- residenza parziale casuale senza crepe né sovrapposizioni;
- convergenza dello streaming;
- pool minimo.

**A schermo** (screenshot in `docs/facet/`):

| Prova | Risultato |
|---|---|
| Taglio GPU contro taglio CPU (`facet_demo`) | immagini identiche |
| Raster solo software contro solo hardware | 11 pixel diversi su 1,44 M, tutti sotto soglia |
| Occlusione accesa contro spenta | 0 pixel diversi; 9 istanze dietro un muro scartate |
| Streaming dalle sole radici | converge all'immagine tutta residente |
| Pool da 1 MiB | più grossolano ma completo |
| Sponza, 10k candele (19,5 M triangoli) | 186 FPS contro 80 delle mesh normali, stessa camera deferred; 0,61% dei pixel con differenza oltre 90 |
| Sponza, residenza | 405 pagine residenti su 4392 (50 MiB su 502) |
| 6 Megascans (2,5 M triangoli, progetto `N:/OxideProjects/FacetTest`) | import in 1,6 s; 3,6% dei pixel con differenza oltre 60 dalle mesh normali |

## Limiti e prossimi passi

- Materiali: solo opachi, niente alpha mask né colori per vertice (quelle primitive restano mesh normali); niente motion vector né normal prepass per i pixel di Facet (TAA, SSAO).
- Streaming: le pagine si leggono a intervalli da disco o `.oxpak` (lettore del runtime, `FacetPageSource`) nel thread di render, al più 128 pagine per frame; mancano la lettura asincrona e il prefetch. Le mesh originali delle primitive sostituite vengono liberate: su Sponza con le candele Facet usa 1,6 GB di working set contro 2,0 delle mesh normali.
- Ombre: LOD della camera principale, nessuna occlusione, solo raster hardware.
- Viste di debug: registrate nel framework comune dei visualizer (`facet.<nome>`): menu Visualize dell'editor, `viewport.view_mode`, `--oxide-view facet.clusters`. `--facet-view` resta per Facet usato senza il runtime.
- Compressione delle pagine su disco (zstd per pagina), compute shade binning, mesh shader.
