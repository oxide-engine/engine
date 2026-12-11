# Facet: geometria virtualizzata

Facet disegna mesh di qualsiasi densità con un costo legato ai pixel a schermo, non ai triangoli. Ogni mesh è spezzata in cluster da al più 128 triangoli, organizzati in un DAG di livelli di dettaglio. Per ogni vista la GPU sceglie il taglio del DAG che proietta circa un pixel di errore, scarta ciò che è fuori vista o nascosto, rasterizza in un visibility buffer a 64 bit e scrive il G-buffer deferred di Bevy.

Codice in `crates/oxide_render/src/facet`:

| Parte | Dove | Bevy |
|---|---|---|
| Builder del DAG, gerarchia, formato a pagine, selezione e residenza di riferimento, controlli di conformità | `core/` | no |
| Asset `.facet`, sostituzione delle primitive glTF | `asset.rs` | sì |
| Render world: buffer, culling, raster, occlusione, materiali, ombre | `render.rs`, `material.rs` | sì |
| Modulo WESL della passata dei materiali e del raster per un materiale a grafo | `graph.rs` | no |
| Gruppi del raster dei materiali Masked a grafo | `shaders/bins.wesl` | sì |
| Streaming delle pagine (thread di I/O, prefetch) | `streaming.rs`, `readback.rs` | sì |
| Shader | `shaders/{cull,facet,hzb}.wesl` | |

`facet::core` non dipende da Bevy: lo usano l'import (`oxide_import`), la CLI e l'editor. Il plugin (`FacetPlugin`) sta dietro la feature `bevy` di `oxide_render` e lo aggiunge `OxidePlugins` con la feature `render` del runtime.

## Uso

1. In the glTF's line of the asset registry (`Content/.oxassets`, or Import
   Settings): `virtual_geometry`. Only for foliage exported from Fab (marked
   BLEND but cut out, with `COLOR_0` holding another engine shader data rather than a
   tint) also `alpha_blend_as_mask` and `ignore_vertex_colors`:

   ```text
   {"path":"foliage/fern.glb","guid":"…","gltf":{"virtual_geometry":true,"alpha_blend_as_mask":true,"ignore_vertex_colors":true}}
   ```

2. `oxide import` produce accanto al glTF `<glTF>.facet` (gerarchia, tabelle, pagine radice) e `<glTF>.facet_pages` (pagine di streaming). La griglia delle posizioni si regola per progetto con `[import] facet_position_precision` (passo `2^-n` m, default 14).
3. `oxide facet <glTF>` stampa i numeri di ogni primitiva e verifica tutte le pagine.
4. Il gioco non cambia: le primitive del glTF che hanno Facet vengono disegnate da Facet al posto della mesh normale, con il loro `StandardMaterial` o con il materiale a grafo che hanno nella scena.

**Scena di prova**: il progetto `C:\OxideProjects\FacetTest` ha `[game] dir` verso `games/facet_test`, quindi si apre dall'editor (`oxide editor launch --project C:\OxideProjects\FacetTest`) con i Megascans in sei file da sei copie. Lo stesso contenuto senza editor: `cargo run -p oxide_runtime --example facet_megascans --release -- --oxide-project C:/OxideProjects/FacetTest`.

![FacetTest nell'editor](rendering/facet-test-editor.png)

Materiali:
- opachi e `MASK` (alpha mask, anche nelle ombre) sono di Facet;
- `BLEND` resta una mesh normale, e l'import lo segnala, a meno di `alpha_blend_as_mask = true`: allora la primitiva entra in Facet e si disegna come alpha mask a 0,5. Facet non disegna trasparenze (perché: «Trasparenze» più sotto);
- i colori per vertice (`COLOR_0`) moltiplicano il colore base, come in Bevy; se sono tutti bianchi non si salvano; `ignore_vertex_colors = true` li scarta (vale per le primitive di Facet, non per le mesh normali con `--facet-off`);
- i materiali a grafo opachi e Masked, anche con World Position Offset, sono di Facet; i trasparenti restano mesh normali (dettagli in `docs/material-graph.md`, «Facet»);
- senza `NORMAL` l'import calcola normali lisce pesate per area. Bevy le farebbe piatte duplicando i vertici, ma per Facet ogni lato diventerebbe una cucitura e la semplificazione si bloccherebbe.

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
- Colori per vertice facoltativi, RGBA8 lineare (`color_offset` nell'header, 0 se assenti).
- Le pagine radice (con i cluster radice) sono sempre residenti.

**Selezione** (`core::cut`, `core::residency`, `cull.wesl`)
- Un cluster si disegna se il suo errore proiettato è al più un pixel e quello del genitore lo supera.
- Con le pagine parziali, un cluster i cui figli non sono disponibili fa da foglia di streaming.
- Un gruppo è disponibile se le pagine dei suoi figli sono residenti e lo sono i gruppi dei genitori: così il taglio resta singolo.

**Frame** (`render.rs`)
1. Culling, passata 1: istanze, gerarchia livello per livello, cluster. Si testano frustum, LOD e occlusione contro la piramide di profondità del frame precedente; i nascosti vanno in liste da ritestare.
2. Raster: software (compute, virgola fissa, regola top-left) per i cluster piccoli, hardware per gli altri, in un visibility buffer `R64Uint` con `atomicMax`. Con l'alpha mask il raster scarta i pixel sotto soglia: legge per slot di materiale soglia, alpha e trasformazione delle UV, e la texture del colore da una binding array di 256 texture (gruppo 1 del raster: nel gruppo 0 c'è l'uniform della vista a offset dinamico, che con una binding array non può stare). I cluster dei materiali Masked a grafo li salta: dopo il culling `bins.wesl` li raggruppa per materiale e ogni gruppo passa dal raster hardware con la pipeline del suo grafo, che valuta la maschera (`docs/material-graph.md`, «Facet»).
3. Piramide dalla profondità attuale (Bevy + passata 1), poi passata 2 sui rimandati.
4. Viste deferred:
   - profondità e indice del materiale per pixel;
   - una passata per materiale ricostruisce gli attributi e scrive il G-buffer di Bevy; un materiale a grafo ha la sua pipeline, e ogni quad 2×2 valuta il grafo una volta per triangolo perché le derivate a schermo restino giuste;
   - se la vista ha `NormalPrepass` e `MotionVectorPrepass`, la stessa passata scrive normale e motion vector (convenzioni di Bevy: clip senza jitter, vista e trasformazioni del frame precedente), per TAA, SSAO e gli altri effetti che li leggono;
   - luci e ombre le fa Bevy.

   Viste forward: ombreggiatura provvisoria.
5. Piramide per il frame dopo. Lettura dei contatori e delle richieste di streaming, senza bloccare.

Ombre: ogni vista luce (cascata direzionale, faccia del cubo di una luce puntiforme, spot) sceglie il suo taglio. L'errore si proietta due volte: con la proiezione della vista luce, in texel della sua shadow map (per una cascata ortografica la scala è `0,5 · P[1][1] · lato`, texel per metro, uguale in tutta la cascata; per le luci prospettiche quella di una camera con la loro apertura), e con la camera principale, in pixel; vale il minore dei due. Così una cascata lontana, con texel grandi, prende cluster grossolani anche per gli oggetti vicini alla camera, e nessuna vista luce va più fine di quanto serva alla camera (le cascate vicine hanno più texel per metro dei pixel dello schermo: con il solo errore in texel le ombre costavano 15 volte i triangoli di prima). Il minimo di due errori monotoni è monotono: il taglio resta unico. La soglia in texel è mezzo texel (`--facet-shadow-texel-error`): con un texel intero le ombre del fogliame nella seconda cascata si assottigliavano. Errore sotto il normal bias delle ombre di Bevy (1,8 texel di default): niente acne in più. Culling con i lati del frustum della luce (senza il piano vicino: chi sta dietro proietta comunque), nessuna occlusione. Raster hardware di sola profondità nella shadow map, con il test dell'alpha mask e i gruppi dei materiali Masked a grafo. Con `--facet-shadow-raster auto` i cluster piccoli (raggio sotto 32 texel, tutti davanti al piano vicino) vanno invece al raster software, che scrive la profondità con `atomicMax` in una texture R32 grande come la shadow map più grande; una passata a schermo intero la copia nella shadow map (test GreaterEqual, profondità limitata a [0, 1] come quella non ritagliata delle cascate) e azzera la texture per la vista luce successiva. Misurato, è più lento del solo hardware (Sponza 2,28 contro 2,15 ms, Megascans da lontano 1,30 contro 1,18 ms: la copia a schermo intero costa più di quanto risparmia), quindi non è il default; stessa immagine (0,008% dei pixel oltre 8). Le cascate sono viste della camera (`ViewLightEntities`); le facce delle luci puntiformi e le spot sono viste radice condivise dalle camere, e Facet ci disegna le istanze della prima camera con il suo LOD (`shared_shadow_pass`). Le viste luce chiedono le pagine di streaming che servono al loro taglio (senza prefetch); la distanza di scomparsa delle istanze in blocco resta quella dalla camera.

Streaming:
- Pool di slot da 128 KiB.
- La traversata chiede le pagine mancanti e timbra quelle usate.
- La CPU sceglie le più urgenti con le loro dipendenze, riserva gli slot (libera con LRU) e le legge dal `.facet_pages` a intervalli su due thread di I/O: il render non aspetta il disco. Al più 512 pagine in lettura e 128 installazioni per frame.
- Una pagina letta si installa solo quando i suoi genitori sono residenti, anche se le letture finiscono in ordine sparso.
- Prefetch: gli slot con errore proiettato fra 0,5 e 1 pixel (servirebbero con la camera fino a due volte più vicina) si attraversano solo per chiedere le loro pagine, con priorità negativa. La CPU le serve dopo tutte le altre, solo con slot liberi, e non libera mai pagine per loro; il prefetch non timbra l'uso, quindi le sue pagine sono le prime a lasciare il posto.
- Tabella delle pagine e disponibilità dei gruppi si ricalcolano a ogni cambiamento.

## Opzioni da riga di comando

| Opzione | Effetto |
|---|---|
| `--facet-view <nome>` | vista di debug: `triangles`, `clusters`, `instances`, `vis_buffer`, `groups`, `lod_level`, `raster_mode`, `overdraw`, `occlusion_pass`, `pages` (anche la risorsa riflessa `FacetDebugView`, via BRP) |
| `--facet-stats` | contatori GPU e streaming nel log ogni 2 s: pool, richieste, letture in corso, prefetch, frame peggiore dello streaming, pagine mancate in totale |
| `--facet-pool-mib <n>` | pool delle pagine di streaming (default 256) |
| `--facet-deferred` | rende deferred le camere 3D (G-buffer e luce di Bevy) |
| `--facet-off` | mesh normali anche dove c'è Facet, per confrontare |
| `--facet-fallback` | mesh di ripiego al posto delle originali (vista "Evaluate") |
| `--facet-cpu-cut` | taglio scelto dalla CPU invece che dalla GPU |
| `--facet-raster sw\|hw` | solo raster software o solo hardware |
| `--facet-no-occlusion` | occlusione spenta |
| `--facet-shadow-camera-lod` | ombre con il LOD della camera principale invece di quello della vista luce (com'era prima), per confrontare |
| `--facet-shadow-raster auto\|sw\|hw` | ombre: raster software per i cluster piccoli, solo software (dove possibile), solo hardware (default) |
| `--facet-shadow-texel-error <n>` | errore massimo delle ombre in texel della shadow map (default 0,5) |
| `--facet-no-prefetch` | prefetch delle pagine spento |
| `--facet-sync-streaming` | letture delle pagine nel thread del render (confronto) |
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
- convergenza dello streaming, anche con le letture su thread (e genitori sempre residenti prima dei figli);
- pool minimo;
- il prefetch non libera pagine;
- colori per vertice andata e ritorno; normali lisce.

**Esempi di verifica** (`crates/oxide_render/examples`):
- `facet_motion`: legge indietro le texture del prepass e confronta una sfera Facet con una mesh di Bevy che si muovono uguali;
- `facet_alpha [--bevy] [--opaque]`: pannelli con texture a fori, colori per vertice e ombre, come Facet o come mesh di Bevy;
- `facet_demo --facet-deferred --taa`: TAA di Bevy sopra Facet.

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
| 6 Megascans (2,5 M triangoli, progetto `C:/OxideProjects/FacetTest`) | import in 1,6 s; 3,6% dei pixel con differenza oltre 60 dalle mesh normali |
| Motion vector (`facet_motion`) | stesso motion vector della mesh di Bevy entro lo 0,04%; sfera ferma 6·10⁻⁸; normali medie speculari |
| TAA sopra Facet (`facet_demo --facet-deferred --taa`) | nessun errore, bordi antialiasati |
| Alpha mask e colori per vertice (`facet_alpha`, Facet contro Bevy) | 0,007% di pixel diversi (punti sui bordi dei fori); i pannelli lontani passano dal raster software |
| Fogliame Megascans (5 piante `BLEND` con `alpha_blend_as_mask` e `ignore_vertex_colors`) | 6 glTF su 6 in Facet, ritaglio e ombre, colori delle texture (`docs/facet/megascans-vegetazione.png`) |
| Streaming asincrono, Sponza candele | frame peggiore dello streaming durante il caricamento: 124 ms sincrono, 3 ms con i thread di I/O; immagine finale uguale (0,03% di pixel) |
| Prefetch, Sponza candele | 603 pagine residenti contro 476 senza; stessa immagine |
| Prefetch, Megascans con camera in avvicinamento (`facet_megascans --dolly`) | pagine mancate 181 contro 498 senza (−64%); immagine finale identica |
| Ombre con il LOD della vista luce, Megascans vicino (`facet_megascans --facet-deferred`, contro `--facet-shadow-camera-lod`) | 4 cascate: 3,49 M triangoli contro 4,12 M (−15%; la terza e la quarta 1,02 e 0,73 M contro 1,17 e 1,17 M); 0,056% dei pixel con differenza oltre 8 (fra due esecuzioni uguali 0,011%); tempo GPU delle ombre 1,94 contro 2,09 ms in un giro, nel rumore della macchina carica (in altri giri 1,4–2,0 contro 1,3–2,2 ms) |
| Stesso confronto, Megascans da lontano (`--far`) | 2,54 M triangoli contro 2,71 M; 0,008% dei pixel oltre 8; con il raster software per i cluster piccoli 1,28 e 1,33 ms, solo hardware 1,18 e 1,19 ms, prima 1,18 e 1,23 ms |
| Stesso confronto, Sponza candele (`sponza --variant 3 --no-patina`, due giri alternati) | 4 cascate: 1,92 M triangoli contro 4,26 M (−55%); 2,14 e 2,17 ms contro 2,80 e 2,81 ms di GPU per le ombre di Facet (−23%; con il raster software 2,31 e 2,28 ms); 0,019% dei pixel oltre 8, fra due esecuzioni uguali 0,015% |
| Soglia delle ombre a un texel (`--facet-shadow-texel-error 1`) | 2,87 M triangoli, ma le ombre delle palme nella seconda cascata si assottigliano (0,56% dei pixel oltre 8): default a mezzo texel |
| Luce puntiforme (`facet_megascans --point-light`) | prima Facet non disegnava nelle shadow map delle luci puntiformi e spot (nessuna ombra delle rocce); ora 6 facce, 1,18 M triangoli in tutto, ombra della roccia come con `--facet-off` (anche nel forward); la diagnostica `render/facet_shadows_shared` registra una faccia per frame, 0,16–0,48 ms |

## Trasparenze

I materiali `BLEND` restano mesh normali di Bevy: deciso il 2026-12-11 dopo aver letto il renderer. Non è un «non ancora», è un «non conviene così com'è»:

- **Facet non ha un'ombreggiatura forward.** I suoi materiali scrivono il G-buffer (impacchettato a mano in `material_fragment`) e la luce la fa la passata deferred di Bevy; le viste forward hanno solo un'ombreggiatura provvisoria. Un trasparente si illumina nel suo draw, con luci, ombre, probe e nebbia: servirebbe una seconda copia del fragment di `StandardMaterial` sul layout di vista delle mesh di Bevy, con le sue decine di shader def per vista, da tenere allineata a ogni aggiornamento di Bevy. Il vetro con `specular_transmission` va poi in un'altra fase ancora (`Transmissive3d`).
- **L'ordine dei cluster cambierebbe a ogni frame.** Bevy ordina le mesh trasparenti dalla più lontana e dentro una mesh disegna i triangoli nell'ordine degli indici: sbagliato da certe angolazioni, ma stabile. Il culling di Facet scrive i cluster con contatori atomici, in un ordine diverso a ogni frame: dove una pianta o un vetro si sovrappone a sé stesso i pixel lampeggerebbero. Servirebbe un ordinamento dei cluster per istanza sulla GPU, a ogni frame, prima del raster.
- **Il guadagno è piccolo.** Le geometrie davvero trasparenti (vetri, liquidi, effetti) hanno pochi triangoli; i grandi asset Fab marcati `BLEND` sono fogliame ritagliato, che `alpha_blend_as_mask` porta già in Facet con LOD, streaming e ombre. Anche virtual geometry in another engine non disegna i materiali traslucidi.
- TAA e Patina non sarebbero il problema: i trasparenti di Bevy non scrivono motion vector né G-buffer, e Patina non li illumina (il suo volume dei traslucidi lo legge solo la nebbia); Facet farebbe lo stesso.

Se servisse davvero (un asset trasparente denso, per esempio un lampadario di vetro scansionato), la strada pulita è: culling e LOD come per le ombre, con l'occlusione solo contro la piramide degli opachi; i cluster raggruppati per istanza come fa `bins.wesl` per i materiali; un fragment forward costruito sulla pipeline che dà `MeshPipeline::specialize` di Bevy, per averne le shader def; un elemento `Transparent3d` per istanza con la sua distanza, come Bevy; e i cluster dell'istanza ordinati prima del raster.

## Stato

Fatto: core della spec (§3–9), materiali nel G-buffer deferred (anche quelli a grafo opachi e Masked), ombre, mesh di ripiego, motion vector e normal prepass, alpha mask, colori per vertice, streaming asincrono con prefetch, viste di debug nel framework dei visualizer.

## Limiti e prossimi passi

- Materiali: niente trasparenze (`BLEND` resta una mesh normale o diventa alpha mask; vedi «Trasparenze»). Dei materiali a grafo gli opachi e i Masked, anche con World Position Offset; Masked e World Position Offset vanno sempre al raster hardware, e il culling allarga i cluster spostati di Max WPO Displacement. Il `COLOR_0` del fogliame Fab sono dati dello shader (vento, maschere; media ≈ 0,3, alpha fino a 0), non una tinta: senza `ignore_vertex_colors` Facet lo moltiplica come Bevy e le foglie escono scure e bucate. Al più 256 texture con alpha mask distinte per frame; le altre usano solo l'alpha del colore base.
- Motion vector e normal prepass solo nel percorso deferred: nel forward provvisorio Facet non scrive il prepass. Con TAA il culling usa la vista senza jitter e il raster quella con jitter: una differenza di frazioni di pixel, che con la piramide di profondità potrebbe dare rari errori di occlusione sui bordi (non visti nelle prove, non misurati).
- Il modo di confronto `--facet-raster sw` scarta i triangoli più larghi di 128 px (un piano piatto semplificato ne ha): in automatico quei cluster vanno all'hardware.
- Streaming: le pagine si leggono a intervalli da disco o `.oxpak` (lettore del runtime, `FacetPageSource`) su thread di I/O; le scritture nel pool (`write_buffer`) restano nel thread del render, al più 128 per frame. Le mesh originali delle primitive sostituite vengono liberate: su Sponza con le candele Facet usa 1,6 GB di working set contro 2,0 delle mesh normali.
- Ombre: nessuna occlusione (la piramide andrebbe costruita per ogni vista luce, e le shadow map di Bevy si ripuliscono a ogni frame: non c'è una profondità del frame prima da riusare). Le viste delle luci puntiformi e spot usano le istanze e il LOD della prima camera con Facet: con più camere, un oggetto fuori da quella e dentro un'altra non proietta l'ombra di quella luce.

## Misure da rifare a macchina scarica

Le misure di FPS di queste fasi sono state prese con la CPU occupata da altre sessioni (compilazioni, il test di Patina; il 2 dicembre al 50% di carico anche durante le prove dello streaming), quindi valgono solo come confronti nello stesso momento. Da rifare con la macchina libera:

| Misura | Comando | Valore preso sotto carico |
|---|---|---|
| Sponza candele, Facet contro mesh normali, senza Patina | `sponza --variant 3 --no-patina` e `--facet-off` | 186 contro 80 FPS (preso prima di Patina, macchina scarica: da confermare) |
| Sponza candele con Patina | `sponza --variant 3` e `--facet-off` | 54 contro 60 FPS |
| Sponza candele forward | `sponza --variant 3 --oxide-forward` | 35 FPS |
| Screenshot con `--facet-off` | `sponza --variant 3 --facet-off --facet-screenshot …` | una volta è uscito nero: ripetere e vedere se è un problema di tempi |
| Costo del prefetch (traversata in più) e dello streaming asincrono a regime | `--facet-stats`, con e senza `--facet-no-prefetch` | non misurato in FPS |
| Costo del test alpha nel raster e delle uscite in più del prepass | `facet_alpha`, `facet_motion` | non misurato |
| Tempi della GPU per passata | serve un profilo (timestamp query o Nsight) | mai misurati |
- Viste di debug: registrate nel framework comune dei visualizer (`facet.<nome>`): menu Visualize dell'editor, `viewport.view_mode`, `--oxide-view facet.clusters`. `--facet-view` resta per Facet usato senza il runtime.
- Compressione delle pagine su disco (zstd per pagina, rimandata), compute shade binning, mesh shader.
