# Progetto e pipeline degli asset

Stato: decisioni della Fase 2. Il prototipo implementa i punti 1–6 e l'archivio del punto 7 (senza compressione per voce); i punti 8–9 sono il piano.

## 1. Progetto

```text
MioGioco/
  <Nome>.oxideprj   configurazione (TOML), in git; doppio clic lo apre nell'editor
  Content/          sorgenti + .oxassets (GUID e impostazioni), in git
  Source/           crate Rust del gioco (Fase 3)
  .oxide/           cache locale, mai in git
    index.db        indice degli asset (SQLite, rigenerabile)
    imported/       blob processati + manifest.json
  Build/            output di `oxide package`
```

```toml
[project]
name = "Sponza"
format = 1                    # versione del formato del file di progetto

[content]
dir = "Content"

[import]
max_texture_size = 2048       # le sorgenti restano a piena risoluzione

[package]
roots = ["main_sponza/NewSponza_Main_glTF_003.gltf"]
output = "Build"

[game]
start_level = "levels/main.scn.ron"   # il livello con cui parte il gioco fuori dall'editor
```

TOML perché è quello di Cargo: chi scrive il gameplay in Rust lo conosce già. Il file ha il nome del progetto e l'estensione `.oxideprj`, come il `.uproject` di Unreal: con un doppio clic Windows lo apre nell'editor (`oxide_editor.exe --project "<file>"`) e lo mostra con l'icona dei progetti (`docs/brand/gen_project_icon.py`). L'editor si registra per l'utente (`HKCU\Software\Classes`) al primo avvio, se nessun altro editor è registrato; Editor Preferences → Startup → *Project files* dice quale editor li apre e può prenderne il posto (`crates/oxide_editor/src/file_association.rs`). Windows 11 non lascia a un programma la scelta definitiva per un tipo di file: al primo doppio clic su un `.oxideprj` mostra la scelta dell'app, e basta scegliere **OxideEngine Editor** con **Sempre** (il nome e l'icona vengono da `HKCU\Software\Classes\Applications\oxide_editor.exe`). `oxide new` crea anche il `.gitignore` per `.oxide/` e `Build/`.

## 2. Asset identity, metadata and the index

Decided on 2026-12-08, replacing the per-file `.oxmeta` sidecars. Two layers:
the **truth** is text in git, everything **derived** is a local database.

**Registry: `Content/.oxassets`, in git.** One file for the whole project,
JSON Lines, one asset per line, sorted by path:

```text
{"path":"levels/club.scn.ron","guid":"57df0494-909b-4903-bc14-7a42c98e9da0"}
{"path":"textures/wood_n.png","guid":"…","texture":{"role":"normal","max_size":1024}}
{"path":"props/rock.glb","guid":"…","gltf":{"virtual_geometry":true}}
```

- Every asset of `Content` has a line: its GUID and only the import settings
  chosen by hand. No file next to each asset.
- The repository marks it `merge=union` (`.gitattributes`): two branches or
  worktrees that add assets merge without conflicts. Loading tolerates what
  a union merge can leave (the same path twice: the first line wins; the same
  GUID on two paths: the second gets a new one), and the next scan writes the
  file back clean. The file is written only when its text changes.
- Rename, move and duplicate in the editor update the registry: the asset
  keeps its GUID and settings (a duplicate gets a new GUID and the same
  settings). A deleted asset leaves the registry at the next scan.
- Moved outside the editor (Explorer, git): the scan finds a registry line
  whose file is gone and a new file with the **same BLAKE3 hash**, and gives
  the new path the old GUID. The editor then rewrites the quoted paths in the
  text assets that named the old path (levels, materials, scripts, UI…), as a
  rename in the editor does. A glTF's internal URIs are paths of the source
  format: a texture moved away from its glTF is reported as missing.
- Why not the GUID inside each file: Bevy scenes (`.scn.ron`) and the source
  formats (PNG, WAV, glTF) cannot hold it, and one uniform file is simpler
  than a header per format.

**Index: `.oxide/index.db`, never in git.** A SQLite database (bundled, with
FTS5), behind the `index` feature of `oxide_project`: the editor, the CLI,
import and packaging have it; the game never links it.

- `assets`: GUID, path, kind, size, date, BLAKE3 hash and the resolved
  record; `dependencies` (asset → target, indexed both ways).
- `search`: an FTS5 table (`unicode61`, no diacritics) with name, path and
  body. The body is the whole text of the engine's text formats (levels,
  materials, effects, UI, themes, string tables, animation graphs, mixers,
  terrains, Tarsia scripts, shaders) up to 2 MiB, the clip names of a glTF,
  nothing for binary files. Only assets whose hash changed are read again.
- It is a cache: deleting it costs one hash of the content. A file with
  another layout (`PRAGMA user_version`) is rebuilt, never migrated.
- Search (`AssetDatabase::search`): every word of the query must match as a
  word prefix (`cam` finds `CameraShake` and `camera_rig`), ranked by BM25
  with the name weighing more than the path and the body; each hit carries
  the snippet and the byte ranges of the matching words. Query text is
  always quoted, never FTS syntax.
- In the editor: **Find in Project** (Window menu, Ctrl+Shift+F, or the
  button next to the Content Browser search). Click selects the asset in the
  Content Browser, double click opens it. Control API: `content.find`
  (`{ "text", "kinds"?, "limit"?, "show"? }`).

Things that belong to one user (favourites, recent assets, saved filters)
go in the user's settings, never in the registry.

## 3. Pipeline di import

```text
Content/ (sorgente)  ──scan──▶  index.db (GUID, hash, dipendenze, ricerca)
                     ──import─▶ .oxide/imported/<chiave>.<ext> + manifest.json
```

| Sorgente | Processato |
|---|---|
| glTF + `.bin` | glTF con URI immagini riscritti in `.ktx2`, luci a intensità 0 rimosse, `range` calcolato per le luci che non lo hanno; `.bin` identico |
| GLB | copiato così com'è (buffer e immagini incorporati: niente BCn per le texture interne, niente geometria virtuale) |
| `.oxanim` | copiato così com'è; dipende dai glTF che nomina (vedi [animation.md](animation.md)) |
| PNG / JPEG | KTX2, BC7 (colore/dati) o BC5 (normal), mip completi, supercompressione zstd |
| HDR / EXR | copiato (BC6H e cubemap: da fare) |
| FBX, USD | non supportati: si convertono a glTF fuori dall'engine (Blender) finché non serve davvero |

- La **chiave della cache** è l'hash di (hash sorgente, impostazioni effettive, versione dell'importer). Rinominare una sorgente non ricompila nulla; cambiare un'impostazione rifà solo gli asset toccati; cambiare `TEXTURE_PIPELINE_VERSION` rifà le texture. Il blob di un glTF è indirizzato dal JSON prodotto, quindi non ha bisogno di versione.
- **Luci senza `range`**: il glTF lo permette e Bevy usa 20 m. L'import scrive la distanza a cui l'illuminamento scende sotto 0,1 lux (`√(I/0,1)` con I in candele), così il clustering può scartarle.
- **Budget di luci puntiformi** (`[import] max_point_lights`, default 256 per glTF): oltre il budget l'import le accorpa in una griglia (cella da 0,5 m che raddoppia finché si sta nel budget). Ogni cella diventa una luce nel baricentro pesato, con intensità sommata e colore medio; i nodi rimasti vuoti escono dalla gerarchia, così non diventano entità.
- Il **ruolo di una texture** si deduce dai materiali glTF che la usano (base color → sRGB, alpha se il materiale è MASK/BLEND; normal → BC5; metallic-roughness/occlusion → lineare). Il registro degli asset può forzarlo.
- Si processano solo le texture **referenziate**: in Sponza 80 su 147, le altre sono mappe separate che il glTF non usa.
- Il **percorso logico** del processato è quello della sorgente (le texture cambiano estensione in `.ktx2`). Il gioco carica `main_sponza/NewSponza_Main_glTF_003.gltf#Scene0` e il manifest dice in quale blob si trova.
- L'import gira in parallelo (rayon) dentro `oxide_import`, che non linka Bevy. Lo usano sia la CLI sia l'editor.

## 4. Rapporto con l'AssetProcessor di Bevy 0.20

**Non usiamo l'`AssetProcessor` di Bevy come motore della pipeline. Usiamo i suoi pezzi.**

Perché no:
1. L'`AssetProcessor` gira dentro una `App` Bevy. Editor e CLI non linkano Bevy.
2. Identità per percorso: rinominare un file lo fa rielaborare e rompe i riferimenti. Noi abbiamo il GUID.
3. Processa ogni PNG da solo. Che sia una normal map lo sa solo il loader glTF, a tempo di caricamento (`is_srgb` passato via `load_builder().with_settings`). Con l'`AssetProcessor` le normal map verrebbero compresse come sRGB, a meno di scrivere a mano un `.meta` RON per ogni immagine.
4. L'output mantiene `foo.png` con dentro un KTX2 e un `.meta` che lo reindirizza. Il packaging avrebbe comunque bisogno di un suo indice.

Cosa riusiamo:
- **Loader**: glTF e KTX2+zstd di Bevy leggono i nostri processati senza codice nostro (feature `3d` di Bevy: `ktx2` e `zstd_rust` sono già dentro).
- **`AssetSource`/`AssetReader`**: `oxide_runtime::assets::ProjectAssetsPlugin` registra un lettore che risolve i percorsi logici con il manifest. Lo stesso lettore leggerà il pacchetto.
- **`ctt`**: è il compressore del `CompressedImageSaver` di Bevy 0.20, alla stessa versione (0.5), con le stesse scelte (BC7/BC5, mip Lanczos3 e Triangle per le normal, KTX2 zstd).
- **Meshlet**: `MeshletMesh::from_mesh` e il formato `.meshlet_mesh` di `bevy_pbr` (vedi punto 9).

Se un passo di import richiede Bevy, lo esegue un processo worker che linka il runtime (`oxide_runtime`, binario `oxide_worker`): job JSON su stdin, risultati su stdout. Resta valida la regola che editor e CLI non linkano Bevy.

## 5. Compressione texture

- Desktop Windows: **BC7** per colore e dati (sRGB per il colore), **BC5** per le normal (Z ricostruita nello shader: `StandardMaterial` attiva `TWO_COMPONENT_NORMAL_MAP` da solo con un formato a 2 canali), **BC6H** per HDR (da fare). Niente Basis/UASTC: serve solo dove i formati GPU variano, e noi siamo solo Windows.
- Contenitore **KTX2 con zstd**, mip completi generati all'import. Il loader KTX2 di Bevy carica direttamente; nessun transcoding a runtime.
- `max_texture_size` nel progetto e `max_size` per texture. Per Sponza 2048: 80 texture 4K passano da ~1,7 GB di VRAM (BC7 4K con mip) a ~0,45 GB.
- Qualità `basic` di ctt di default; `oxide import --quality slow` per le build finali.

## 6. Grafo delle dipendenze

Nel database ogni record ha `dependencies: [GUID]`, risolte alla scansione: per i glTF buffer e immagini esterni; per le macchine a stati i glTF che nominano; per livelli, terreni, materiali, effetti e documenti della UI gli asset che nominano fra virgolette. Da qui:
- **Packaging**: `closure(roots)` = radici in `[package] roots` più tutto ciò da cui dipendono. In Sponza il glTF principale porta con sé 73 asset; le 67 texture inutilizzate restano fuori.
- **Hot reload**: `dependents(guid)` dice quali processati rifare quando cambia una sorgente (cambia un PNG → si rifà solo il suo KTX2; cambia il ruolo nel glTF → si rifanno le texture coinvolte). Il manifest nuovo elenca i percorsi logici cambiati e il gioco chiama `AssetServer::reload` su quelli.
- Riferimenti mancanti: restano nel record (`missing`) e l'import li segnala.

### Reference Viewer

Il grafo si vede nell'editor, come il Reference Viewer di Unreal (`crates/oxide_editor/src/references.rs` per l'indice, `panels/reference_viewer.rs` per il pannello):

![Reference Viewer su un materiale: a sinistra chi lo usa, a destra le texture che usa](asset-pipeline/reference-viewer.png)

- **Si apre** dal Content Browser (destro su un asset, *Show References*), dall'Outliner (destro su un'entità, *Show References*: i suoi asset), da *Edit → Show References* (Alt+Shift+R: l'asset scelto nel Content Browser, altrimenti l'entità selezionata) e da *Window → Reference Viewer*.
- **Direzione**: il nodo scelto sta al centro; a sinistra chi lo usa, a destra quello che usa. Le frecce vanno sempre da chi usa a chi è usato. *Referencers* e *Dependencies* dicono quanti passi mostrare per lato; oltre 40 nodi per colonna gli altri si contano ("+N more").
- **Nodi**: oltre agli asset ci sono le entità del livello aperto (chieste al gioco con `oxide.level.assets`: modelli, materiali, effetti e lo script di un `TarsiaScript`), il codice del gioco (i `.rs` che nominano l'asset fra virgolette, anche in `include_str!("../Content/…")`) e le impostazioni del progetto (il livello di partenza). *Level* e *Code* li nascondono. Fra gli asset contano anche i `use` degli script Tarsia.
- **Mouse**: clic seleziona e illumina le frecce del nodo; doppio clic lo porta al centro (Indietro e Avanti nella barra); destro: *Show References*, *Open*, *Show in Content Browser*, *Select in Outliner*. Trascinare sposta la vista, la rotella la ingrandisce.
- L'indice si calcola in background all'apertura, quando cambia il database e con il pulsante di aggiornamento.
- **Control API** (versione 26): `references.show { path | entity, referencers?, dependencies?, level?, code? }` e `references.state` (nodi con colonna e riga, frecce, se sta ancora cercando).

## 7. Pacchetto del gioco distribuito (Fase 4)

**Un archivio unico `<gioco>.oxpak` accanto all'eseguibile.** Archivi aggiuntivi solo per patch e DLC, montati in ordine: l'ultimo vince.

```text
header   magic "OXPK", versione, offset e dimensione del TOC
blob...  ognuno allineato a 4 KiB
TOC      manifest: percorso logico → (offset, dimensione, compressione, hash)
```

- Accesso diretto: il file è mappato in memoria, il TOC sta in coda e si legge all'avvio. Allineamento a 4 KiB per letture non bufferizzate e, più avanti, DirectStorage.
- Compressione per voce: KTX2 è già zstd e si salva così com'è; glTF e `.bin` in **frame zstd da 256 KiB** con tabella dei frame, così una lettura parziale (streaming dei meshlet) decomprime solo i frame che servono.
- Il TOC è lo stesso `Manifest` di oggi con `blob` sostituito da un intervallo: il lettore del runtime cambia backend, non interfaccia.
- Archivio separato dall'eseguibile (non appeso all'`.exe`): si firma l'eseguibile una volta e si patchano i dati da soli.

**Implementato.**
- Formato: `oxide_project::pack` (`write_pack`, `PackReader`), usato sia da chi scrive sia dal runtime. Il TOC è JSON; le voci sono salvate senza compressione aggiuntiva (i KTX2 sono già zstd; i frame zstd per glTF e `.bin` arrivano con lo streaming).
- Divisione dei crate: `oxide_import` produce processati e manifest; `oxide_build` (Fase 4) compila il gioco e chiede gli asset al trait `AssetPackager`. Lo implementa `oxide_import::OxpakPackager`, così `oxide_build` non conosce il database:
  1. trova il progetto risalendo dalla cartella del gioco (`Source/<gioco>/`) fino al file `.oxideprj`;
  2. fa scan e import, così il manifest è aggiornato;
  3. prende `AssetDatabase::closure` delle radici di `[package] roots`, più il livello iniziale, e tiene le voci del manifest la cui `source` sta nella chiusura;
  4. scrive `<eseguibile>.oxpak` nella cartella di distribuzione, con il livello iniziale nel TOC.
- **Livello iniziale** (`[game] start_level`): il gioco che gira da solo (distribuito, o lanciato fuori dall'editor) lo carica in `PostStartup` al posto di ciò che il suo codice ha creato in `Startup`, come succede aprendolo nell'editor. Dentro l'editor i livelli li apre l'editor. Il primo livello salvato nel Content diventa quello iniziale; si cambia dal Content Browser (click destro su un livello, **Set as Start Level**) o con `project.start_level`. Il riquadro del livello iniziale ha il segno di avvio; rinominarlo o eliminarlo aggiorna il file di progetto. Senza livello iniziale il packaging lo segnala. All'apertura del progetto, senza un livello recente, l'editor apre quello iniziale.
- Runtime: `ProjectAssetsPlugin::from_env` usa, nell'ordine, `--oxide-pack <file>`, `--oxide-project`, `OXIDE_PROJECT`, poi `<eseguibile>.oxpak` accanto all'exe. Il gioco distribuito quindi non ha bisogno di argomenti.
- CLI: `oxide pack` scrive solo l'archivio in `Build/`; `oxide package` fa il packaging completo della Fase 4 con questo packager.
- Editor: **File › Package Project…** mostra il passo e il tempo che manca. La stima parte dalla durata dell'ultimo pacchetto dello stesso progetto e configurazione (`.oxide/package-times.json`), ridotta alla parte che resta, e passa man mano a come sta andando quello in corso: con la compilazione già in cache si accorcia appena si arriva in fondo.

Sponza con le sole radici sala principale e tende: 84 voci, 549 MiB, scritto in 1,2 s; 70 asset esclusi (candele e texture non usate). Caricamento dall'archivio ≈ 1,0 s, uguale alla cartella dei processati. Il gioco `games/sponza` ha come radici tutte e tre le varianti.

## 8. L'editor e il database

L'editor è basato sul progetto, come Unreal. All'avvio mostra il **Project Browser**: progetti recenti (salvati nelle preferenze), **Open Project…** (si sceglie un `.oxideprj` o la sua cartella) e **New Project** (the same as `oxide new`: the template's cards with their preview, Blank selected, then name, location and Create Project; the game crate plus `<Name>.oxideprj` and `Content/` with the template's level, see [gameplay.md](gameplay.md)). Con `--project <cartella>` la finestra si salta; la CLI e gli agenti usano `oxide editor launch --project <cartella>` o i metodi `project.open`, `project.templates`, `project.browser` e `project.new`.

Aperto un progetto, l'editor compila il crate del gioco con `oxide_devloop` (cargo con diagnostica nell'Output Log) e lo lancia con `OXIDE_PROJECT=<cartella>`. Il crate è quello indicato in `[game] dir`, oppure la radice del progetto se ha un `Cargo.toml`, oppure l'unico crate in `Source/`. `OxidePlugins` vede `OXIDE_PROJECT` (o `--oxide-project`, `--oxide-pack`, l'archivio accanto all'eseguibile) e aggiunge da solo `ProjectAssetsPlugin`. Un gioco che carica da `assets/` e non riceve un progetto resta com'era. **Build › Compile** ricompila: il livello aperto resta utilizzabile e passa al codice nuovo solo se la compilazione riesce, con la scena com'era. **Build › Reload Level** riparte senza ricompilare.

L'editor linka `oxide_project` e `oxide_import` (nessuno dei due dipende da Bevy) e non chiede nulla al gioco per sapere che asset ci sono:

- **Scansione e import** girano su un thread di lavoro all'apertura del progetto, da **⟳ Import**, da **File › Import All Assets** e a ogni modifica in `Content/`. Un watcher (`notify`) aspetta 400 ms di calma prima di partire. Le richieste che arrivano durante un import si accodano in una sola.
- **Content Browser** (dockable panel, under the viewport):
  - the folder tree of `Content` and the assets, as thumbnails or as a list;
  - a search that, with some text, also looks in subfolders;
  - a filter by kind;
  - the thumbnail size: the slider at the bottom right, or Ctrl+mouse wheel over the assets, in steps from 48 to 224 px; below the smallest tiles comes the list view (name, type, folder in search results, size on disk). The size is a preference (`content_thumbnail_size`), and `content.view` reads and sets it.
- **Thumbnails** (Content Browser, asset picker and tooltips): 256 px PNGs in `.oxide/thumbnails/`, made without stopping the UI and kept from one session to the next:
  - textures: 2 to 4 editor worker threads; the name is the source's hash (with the size), so a changed source gets a new one and GPUI's image cache never shows the old one;
  - materiali, istanze, effetti e glTF li disegna il gioco (`oxide.thumbnail.render`, vedi sotto); il nome è l'hash dell'asset, delle sue impostazioni d'import e di tutto ciò che usa (texture, funzioni, il materiale padre), così cambiare una texture rifà le miniature dei materiali che la usano;
  - gli effetti hanno anche un'animazione di due secondi (24 fotogrammi in `<miniatura>.png.frames/`): parte quando il mouse è sul riquadro, nel Content Browser e nel picker, e si ferma quando esce;
  - funzioni di materiale, buffer, suoni e documenti hanno un'icona per tipo;
  - senza gioco collegato le miniature disegnate dal gioco aspettano, e arrivano appena il gioco è pronto.
- **Studio delle miniature** (`oxide_runtime::thumbnails`): l'editor manda una coda di lavori (chiave, tipo, asset, file da scrivere) e la ripete a intervalli finché non sono finiti; il gioco ne fa sei alla volta, ognuno in uno studio suo (render layer proprio, lontano dalla scena, smontato a lavoro finito; le due luci sono una coppia sola per tutti gli studi, perché Bevy illumina con dieci luci direzionali al massimo; i modelli entrano senza le luci che portano con sé, perché Bevy conta ogni luce puntiforme nel clustering della vista del livello, qualunque sia il suo render layer), e scrive i PNG su un thread a parte, solo nella cartella `thumbnails`:
  - **materiale**: una sfera con il materiale, la luce e la mappa d'ambiente dell'anteprima del Material Editor; un materiale con errori mostra il materiale d'errore;
  - **glTF**: la prima scena, inquadrata per intero di tre quarti (anche le parti in Facet);
  - **effetto**: un orologio suo fermo finché texture e shader sono pronti, poi l'effetto a regime (un effetto continuo parte già pieno, una raffica dall'inizio), poi 24 fotogrammi a 1/12 di secondo; la miniatura ferma è il fotogramma più pieno;
  - si rende al doppio della risoluzione e si riduce (bordi morbidi senza MSAA); un'immagine si prende quando c'è qualcosa oltre lo sfondo ed è uguale alla precedente (shader, texture e geometria arrivati), o dopo otto tentativi; un lavoro che non finisce in 40 secondi fallisce e non si richiede fino al prossimo cambiamento dell'asset.
- **Visualizzatore dei glTF**: il documento di un glTF senza animazioni (doppio click nel Content Browser) mostra il modello da solo, reso dal gioco in uno studio suo (`oxide.model.preview`, immagine in memoria condivisa come l'anteprima degli effetti). Trascinare col sinistro gira intorno al modello, col destro, col centrale o con Shift lo sposta, la rotella avvicina, un doppio click o **Reset View** torna alla vista intera; **Floor** mostra il pavimento sotto il modello, con le ombre. In basso: dimensioni in metri, mesh, triangoli e materiali. Dopo un reimport il modello si ricarica. I glTF con animazioni si aprono nell'editor delle animazioni, che ha la sua anteprima.
- **Provato dal vivo** (copia di MaterialTest, editor pilotato dalla control API): miniature di quattro materiali e istanze (cristallo, fogliame con la maschera, lava, lava blu), dei tre effetti (24 fotogrammi diversi fra loro) e dei due glTF; il documento del glTF con modello, pavimento, ombra e numeri; l'istanza di materiale con l'anteprima e la miniatura del padre nel picker. **Non provati**: l'animazione al passaggio del mouse e il picker aperto (la control API non muove il mouse).
- **Import Settings** (pannello agganciabile, accanto a Details) mostra le impostazioni dell'asset selezionato:
  - per una texture: ruolo (Auto, cioè quello dedotto dai materiali, poi Color/BC7 sRGB, Color+Alpha, Normal/BC5, Linear/BC7) e lato massimo;
  - per un glTF: accorpamento delle luci puntiformi (sì/no) e il loro budget, con il risultato dell'ultimo import;
  - per il progetto (`[import]` del file di progetto): qualità BCn, lato massimo, budget delle luci.

  Le impostazioni dell'asset vanno nella sua riga di `Content/.oxassets` (`texture`, `gltf`). Ogni modifica reimporta, e **Reimport** rifà i processati di quell'asset anche se la cache è valida (cancella i suoi blob prima dell'import).
- **Hot reload**: dopo ogni import l'editor confronta il manifest con quello di prima (`oxide_import::import::changed_paths`). Se un processato è cambiato manda al gioco `oxide.asset.reload` con i percorsi logici. Il gioco rilegge `manifest.json`, chiama `AssetServer::reload` per quelli che aveva caricato, e Bevy rigenera le istanze delle scene modificate. L'Output Log segna il file cambiato su disco, l'import e gli asset ricaricati.
- **Asset nella scena**: un glTF trascinato dal Content Browser nel viewport diventa un'entità con `AssetInstance { path }`, un componente di soli dati come `Shape` (`oxide.asset.spawn`):
  - l'istanza va dove il raggio dalla camera dell'editor tocca la scena, o sul piano a quota 0;
  - un sistema le aggiunge il `WorldAssetRoot` della prima scena del glTF;
  - i nodi creati dalla scena sono marcati `AssetPart`: l'Outliner non li mostra, le scene non li salvano e un click su uno di loro seleziona l'istanza;
  - per questo l'istanza si salva nelle scene, si copia, si duplica, torna con Stop dopo il Play e si annulla come ogni altra entità (lo spawn registra un `Spawned` con il gruppo serializzato).

Il gioco non è mai il proprietario del database: legge solo il manifest. La CLI espone lo stesso database con `oxide assets --json` e `oxide deps <percorso>`, la control API dell'editor con `content.list`, `content.search`, `content.find`, `content.info`, `content.settings`, `content.import`, `content.reimport` e `content.spawn`.

## 9. Geometria virtualizzata (Facet)

Un **passo di import per glTF**, attivato nel registro degli asset con `"gltf":{"virtual_geometry":true}` (Import Settings o `content.settings`). Non serve un worker Bevy: il builder (`oxide_render::facet::core`) non dipende da Bevy e gira dentro `oxide_import`.

1. Si leggono le primitive triangolari dal glTF e dai suoi `.bin`: `POSITION`, `NORMAL`, `TEXCOORD_0`, `COLOR_0` e indici. Senza normali se ne calcolano di lisce. Le primitive con materiali `BLEND` restano mesh normali, salvo `[gltf] alpha_blend_as_mask = true` (fogliame Fab, ritagliato ma marcato `BLEND`): allora entrano come alpha mask. `ignore_vertex_colors = true` scarta `COLOR_0` (lo stesso fogliame lo usa per dati dello shader di Unreal).
2. Per ogni primitiva si costruiscono il DAG di cluster, la gerarchia e le pagine, su una griglia di posizioni unica per progetto (`[import] facet_position_precision`), così mesh adiacenti non hanno crepe.
3. Escono due blob, indirizzati per (sorgente, buffer, precisione, versione della pipeline):
   - `<glTF>.facet`: gerarchia, tabelle e pagine radice, caricato dall'`AssetServer`;
   - `<glTF>.facet_pages`: pagine di streaming.
4. Il runtime sa dal manifest quali glTF hanno Facet. Le loro primitive le disegna Facet al posto della mesh normale, con lo stesso materiale.

Le candele di Sponza: 19,5 M triangoli convertiti in 30 s, `.facet` 5,6 MiB + `.facet_pages` 502 MiB. Dettagli, opzioni e verifiche in [facet.md](facet.md).

Le pagine di streaming si leggono a intervalli dal blob o dalla voce dell'`.oxpak` (`PackReader::read_range`), su thread di I/O e con prefetch; i frame zstd indipendenti nel pacchetto restano il piano per comprimerle.

## Caso di prova: Intel New Sponza

Sorgenti: glTF di `main_sponza`, `pkg_a_curtains`, `pkg_d_10k_candles` (Y-up, metri, generati da Babylon per 3ds Max e da Blender).

| Aspetto | Stato | Decisione |
|---|---|---|
| Assi e scala | glTF Y-up, metri (atrio ~36×36 m) | niente da fare |
| Normali e tangenti | presenti su tutte le 405 primitive | niente da fare |
| Texture | 72 + 8 PNG 4096², ORM già impacchettate (`Roughness…Metalness`: G roughness, B metallic) | KTX2 BC7/BC5 a 2048 nell'import |
| Alpha | nessuna foglia; un decal BLEND; le tende sono opache | ruolo ColorAlpha solo per MASK/BLEND |
| Vetri | `glass` e `lamp_glass` esportati opachi e neri: trasmissione persa | override di materiale (da fare), non Blender |
| Luci | 24 luci con intensità 0 (unità perse dall'esportatore) | rimosse all'import; la luce la mette la scena |
| `COLOR_0` | su 59 primitive, sempre bianco: 16 B/vertice inutili | da togliere all'import (da fare) |
| Draw call | 405 primitive, ogni mesh usata una volta | accettabile; batching non necessario ora |
| Candele | una sola mesh da 19,5 M triangoli in 3 primitive (~1 950 per candela) + 10 000 luci puntiformi da 1 cd senza `range` | geometria non istanziata; luci accorpate all'import (sotto) |

**Blender non serve.** Per main e tende tutti i problemi trovati si risolvono nella pipeline, che vale per ogni asset futuro.

**Le candele, misurate.** Con le 10 000 luci originali: 5 FPS con il range di default di Bevy (20 m), 7–9 FPS con il range calcolato. Ci sono comunque centinaia di luci per cluster.

- **Luci: accorpate nella pipeline.** Con il budget di 256 l'import le riduce a 75, con celle da 4 m: la variante con le candele passa a ~75 FPS. L'energia luminosa resta la stessa e nello stesso posto; si perde il tremolio delle singole fiammelle, che a 1 cd l'una con l'esposizione da luce solare non si vede. Per una scena da notte la strada giusta resta campionare le fiammelle emissive (Solari/ReSTIR, Fase 5).
- **Geometria: non istanziata.** Le draw call sono già 3, il minimo possibile: istanziare non le ridurrebbe e lascerebbe identico il costo per vertice. Risparmierebbe solo memoria (618 MiB di buffer) e richiederebbe di spezzare la mesh fusa riconoscendo le parti uguali. Senza luci, le candele fanno ~109 FPS contro ~220 di Sponza base: il costo sono i 19,5 M triangoli di oggetti piccoli, cioè serve LOD. Quello arriva con i meshlet (§9), che fanno anche da istanziazione.

### Il gioco Sponza

`games/sponza` carica le tre varianti dallo stesso progetto e le cambia a runtime: tasti 1/2/3, oppure la risorsa riflessa `sponza::ActiveVariant` via BRP (dall'editor con `oxide editor game.brp method=world.mutate_resources …`). Una parte si carica la prima volta che serve e poi resta in memoria: tornare a una variante già vista è solo un cambio di visibilità. Lo stesso eseguibile trova gli asset con `--oxide-project`, `OXIDE_PROJECT` (anche fissato alla compilazione, per quando lo lancia l'editor) o `OxideSponza.oxpak` accanto a sé.

Misure (`sponza.exe --bench`, release, 1600×900, senza vsync; macchina condivisa con altre build, ripetute due volte):

| Variante | Caricamento la prima volta | FPS medi | p99 |
|---|---|---|---|
| 1 Sponza | 0,85–1,65 s | 210–240 (114–118 con 13 build in parallelo) | 4,9–6,2 ms |
| 2 + tende (sopra la 1 già caricata) | 0,18–0,39 s | 214–223 | 5,5–5,9 ms |
| 3 + candele (sopra la 1 già caricata) | 1,1–2,7 s | 74–77 | 17,6 ms |
| di nuovo 1 (parti già in memoria) | 0,00 s | 198–202 | 5,9–6,2 ms |

Distribuzione: `oxide package --project N:\OxideProjects\Sponza --game games/sponza --no-zip` produce `OxideSponza.exe` (63,7 MiB) e `OxideSponza.oxpak` (86 voci, 1,17 GiB, tutte e tre le varianti; 68 asset esclusi) in 5,5 min di build `dist`. Spostata in una cartella temporanea e lanciata senza argomenti, carica dall'archivio con gli stessi tempi: 0,8 s la variante 1, 0,2 s le tende, 1,0–1,3 s le candele; 200–208 FPS la variante 1. In una prima passata le varianti 1 e 2 erano fisse a 60 FPS: un limite esterno alla finestra, sparito ripetendo la misura.

Dopo essere passati dalle candele la variante 1 perde ~10–15% anche se le candele sono nascoste. Le luci nascoste non entrano nel clustering di Bevy, quindi resta da capire cosa costi: memoria residente o preparazione delle mesh nascoste. È da indagare.

### Numeri misurati

Ryzen 9 5950X, RTX 4080, Vulkan, build release, finestra 1600×900, senza vsync.

| Misura | Valore |
|---|---|
| Prima scansione (154 file, 3,6 GB di hash BLAKE3) | 1,7 s |
| Scansione successiva (niente cambiato) | 0,1 s |
| Import completo: 80 texture 4K → KTX2 2048 BC7/BC5 con mip, 3 glTF, buffer | 9,4–9,8 s |
| Import con cache valida | 0,1 s |
| Texture processate (80) | 345 MiB su disco, contro 2,1 GiB di PNG sorgente |
| Processati totali (con i `.bin`, di cui 618 MiB delle candele) | 1,19 GiB |
| Caricamento Sponza dalla richiesta, processato | 1,3–1,5 s |
| Caricamento Sponza dalla richiesta, PNG sorgente (`--raw`) | 9,9–10,2 s |
| Avvio del renderer (Vulkan) prima delle richieste | ~2–3 s |
| FPS Sponza (3,7 M triangoli, 405 primitive, sole con ombre a cascata, SMAA) | 120–125 |
| FPS Sponza + tende | 111 |
| FPS Sponza + tende + candele, senza luci glTF (≈25 M triangoli) | 98 |
| FPS Sponza + tende + candele con le 10 000 luci | 5 (range 20 m) / 7–9 (range calcolato) |

Gli FPS di Sponza processata e non processata sono uguali (~120): a questa risoluzione il collo di bottiglia non è la banda delle texture. La differenza dei processati sta nel caricamento (7× più veloce) e nella VRAM (texture BC7 a 2048 con mip ≈ 0,45 GB, contro ≈ 5 GB per gli stessi PNG 4K caricati da Bevy in RGBA8, per di più senza mip).
