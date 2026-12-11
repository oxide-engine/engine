# Profiler

Oxide misura il gioco a tre livelli:

1. il **pannello Profiler** dell'editor, sempre acceso quando il gioco gira
   nell'editor;
2. l'**overlay delle statistiche** nel viewport (come `stat unit` e
   `stat gpu` di Unreal);
3. **Tracy**, per vedere ogni sistema e ogni fase del frame su una linea del
   tempo.

I primi due non chiedono nulla al gioco: li fanno `oxide_runtime::profiler`
(CPU, storia, cattura, overlay) e `oxide_render::profiler` (GPU, fasi del
render, VRAM). Tracy richiede di ricompilare il gioco.

## Pannello Profiler

Si apre dal menu Window, dalla voce *Open Profiler* del menu **Stats** nella
toolbar del viewport o con `oxide editor panel.show panel=profiler`. Nel
layout predefinito è una scheda accanto al Content Browser.

Il pannello legge il gioco quattro volte al secondo, e solo mentre è visibile.

- **FPS e frame**: media sull'ultimo mezzo secondo (30 frame). Il grafico
  mostra gli ultimi frame:
  - una barra per frame, verde fino a 16,7 ms, gialla fino a 33,3, rossa oltre;
  - segno azzurro: CPU del gioco;
  - segno arancio: GPU.
- **CPU · game thread**: il tempo di ogni schedule del mondo principale
  (`First`, `PreUpdate`, `StateTransition`, `RunFixedMainLoop`, `Update`,
  `SpawnScene`, `PostUpdate`, `Last`), con media e massimo. Il frame meno la
  somma delle schedule è l'attesa (vsync, presentazione, extract del render).
- **CPU · render world**: le fasi del mondo di render, che gira in parallelo
  al gioco su un altro thread:
  - comandi di extract e viste;
  - queue;
  - prepare;
  - render graph (registrazione e invio dei comandi);
  - cleanup.
- **GPU · passes**: ogni passata con il suo tempo sulla GPU (timestamp query)
  e quello per registrarla sulla CPU, dalla più costosa.
  - Le passate di Bevy (ombre, opache, deferred, trasparenti,
    post-processing) sono già misurate.
  - Facet aggiunge `facet` (culling, raster, resolve, HZB) e `facet_shadows`.
  - Patina aggiunge `patina_radiance_cache`, `patina_final_gather`,
    `patina_reflections` e `patina_translucency_volume`.
  - VFX aggiunge `vfx_simulate`, `vfx_sort` (solo emitter Alpha) e `vfx_draw`.
  - Senza timestamp query sulla GPU resta solo il tempo di CPU.
- **Memory**:
  - RAM del processo (working set e privata);
  - VRAM allocata e riservata secondo l'allocatore di wgpu, divisa per gruppo
    in base all'etichetta delle allocazioni (Facet, Patina, VFX, mesh, ombre,
    texture e target, buffer);
  - texture caricate e la loro stima in byte.

  Se il backend non riporta le allocazioni, la VRAM è "non disponibile".
- **Counts**:
  - entità;
  - mesh;
  - mesh Facet e cluster disegnati da Facet nell'ultimo frame letto;
  - luci (e quante con ombre);
  - effetti di particelle;
  - camere del gioco.

Comandi in alto:

- **Pause / Resume** ferma l'aggiornamento: grafico e tabelle restano fermi per
  leggerli con calma.
- **Capture N frames** (120, 300 o 1000) registra i prossimi N frame, ognuno con
  tutti i tempi per schedule, fase e passata. Alla fine il pannello scrive
  media e frame peggiore.
- **Export CSV** scrive la cattura in `Saved/Profiling/capture-<data>.csv` del
  progetto: una riga per frame, una colonna per tempo in millisecondi
  (`frame_ms`, `game_cpu_ms`, `render_cpu_ms`, `gpu_ms`, poi `cpu:<schedule>` e
  `gpu:<passata>`). Il percorso finisce nell'Output Log.
- **Viewport stats Off / Unit / GPU**: l'overlay nel viewport.

Se il gioco è lento a rispondere, il pannello tiene l'ultimo stato e mostra
"Waiting for the game…". Un gioco compilato prima del profiler lo dice: basta
ricompilarlo (Restart).

## Overlay nel viewport

Il menu **Stats** nella toolbar del viewport, i bottoni del pannello o
`oxide editor profiler.overlay mode=unit|gpu|off`.

- **Unit**: frame (con FPS), CPU del gioco, CPU del render, GPU.
- **GPU**: le 14 passate più costose.

L'overlay è un nodo di `bevy_ui` in alto a destra, aggiornato quattro volte al
secondo. Non entra nella scena salvata e non compare nell'Outliner.

Fuori dall'editor: `--oxide-stat unit` (o `gpu`) all'avvio del gioco.

## Fuori dall'editor

Il profiler si accende da solo quando il gioco gira nell'editor. Un gioco
lanciato da solo lo accende con:

- `--oxide-profiler`: tempi, storia e cattura via BRP, senza overlay;
- `--oxide-stat unit|gpu`: anche l'overlay;
- `--oxide-timing`: anche i diagnostici nel log, una volta al secondo (era
  l'opzione di Patina, ora vale per tutte le passate).

## Control API

| Metodo | Parametri | Cosa fa |
|---|---|---|
| `profiler.snapshot` | | Tempi, memoria e conteggi (`ProfilerSnapshot`) |
| `profiler.history` | `since`? | I frame dopo `since` (fino a 1200) |
| `profiler.capture` | `frames`, `path`? | Cattura N frame, aspetta, scrive il CSV (senza `path` in `Saved/Profiling`) e risponde con medie e colonne |
| `profiler.overlay` | `mode` | `off`, `unit`, `gpu` |
| `game.tracy` | `enabled`? | Tracy acceso o spento (ricompila e riavvia il gioco) |

```powershell
oxide editor profiler.capture frames=300 --port 17801
```

Lato gioco gli stessi dati passano per BRP (`oxide.profiler.snapshot`,
`.history`, `.capture`, `.capture_result`, `.overlay`): i tipi stanno in
`oxide_protocol::profiler`.

## Tracy

[Tracy](https://github.com/wolfpld/tracy) mostra ogni sistema di Bevy, ogni
fase del render e i tempi dei frame su una linea del tempo, con le
statistiche per zona.

1. Accendilo:
   - in **Editor Preferences › Game › Enable Tracy**;
   - oppure con `oxide editor game.tracy enabled=true`.

   L'editor ricompila il gioco con la feature `oxide_runtime/tracy` (cioè
   `bevy/trace_tracy`) e lo riavvia; l'Output Log dice quando Tracy è attivo. La prima volta ricompila tutto Bevy con il
   tracing, come una configurazione nuova: circa 10 minuti e 25 GB nella
   build-dir.
2. Scarica il **profiler Tracy** per Windows dalle release di GitHub. La
   versione deve essere quella del client che Bevy usa: si legge in
   `tracy/common/TracyVersion.hpp` nel crate `tracy-client-sys` indicato da
   `Cargo.lock`. Il protocollo
   cambia fra versioni minori: con la versione sbagliata Tracy rifiuta la
   connessione.
3. Avvia `tracy-profiler.exe` e premi **Connect** su `127.0.0.1`. Il gioco
   trasmette dall'avvio. Il primo client che si collega riceve anche i
   dati dei secondi precedenti.

Un gioco fuori dall'editor si compila con Tracy così:

```powershell
cargo run -p gameplay_demo --profile development --features oxide_runtime/tracy
```

Note:

- Tracy aggiunge una zona per ogni sistema: il frame costa un po' di più.
  Per le misure assolute usa il pannello senza Tracy.
- Con Tracy il client tiene i dati in memoria finché nessuno si collega.
- `trace_tracy_memory` (allocazioni) non è attiva: rallenta molto.
