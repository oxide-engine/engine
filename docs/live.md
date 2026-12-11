# Live: visual, musica e palco

Stato: **fasi 1–6 fatte** (2026-12-08/09). Fase 1 (vedi
[Decisioni della fase 1](#decisioni-della-fase-1)): analisi audio, clock,
musica del gioco, `level.open`, MIDI/OSC con MIDI learn, patch Tarsia
eseguite, pannello Live e valori dal vivo nei Details. Fase 2: grafo delle
patch come vista del testo, patch per livello, destinazioni `Bus` e materiali
per GUID. Fase 3: palco virtuale (fixture DMX con Art-Net/sACN, proiettori,
schermi, laser simulati con sicurezza). Fase 4: uscite, warp e blend, Spout,
modalità spettacolo, registrazione. Fase 5: line-in e MIDI clock. Fase 6:
particelle a moduli e Gaussian splatting. Demo in `games/live_demo`. Resta la
fase 7 (hardware vero).

## Che cos'è

Il modulo Live porta in OxideEngine ciò che serve per visual dal vivo,
installazioni e spettacoli: scene 3D che reagiscono alla musica e a controller
esterni, e un palco virtuale dove luci, laser e proiezioni si compongono e si
provano prima di avere l'hardware.

È **un modulo dell'engine, non un fork né un prodotto a parte**: stesso
editor, stesso renderer (Facet, Patina, nebbia, nuvole, particelle), stesso
audio, stessa control API. Quello che migliora per i giochi migliora per gli
spettacoli e viceversa. Chi fa solo giochi non lo paga: sta dietro una feature
`live` e si attiva da un template di progetto.

## Decisioni

Prese con l'utente il 2026-12-06.

- **Modulo, non fork.** Un fork si staccherebbe al primo aggiornamento di Bevy.
- **Un engine con un modulo Live**, non due facce. Al massimo un preset di
  layout dell'editor per chi fa visual.
- **Le patch sono Tarsia, il grafo è una vista.** Il file è codice
  `.ox`; l'editor ne disegna e ne modifica il sottoinsieme dichiarativo come
  grafo a nodi. Niente formato a parte.
- **Nodi solo per i segnali, mai per la logica.** Il grafo mostra e modifica
  espressioni, segnali e mappature. `if`, `become`, `wait`, stati e
  funzioni si scrivono a testo. Resta valida la regola "niente visual
  scripting per il gameplay": il confine sta nel linguaggio, non in una
  promessa.
- **Il palco virtuale è un pilastro**, alla pari dei segnali: tutto ciò che
  esce verso hardware (luci, laser, proiettori) si simula nell'editor fin
  dall'inizio. L'uscita verso l'hardware vero arriva quando c'è chi la prova.
- **Primo tester esterno**: un artista visual, dopo le prove dell'utente.
- **Licenza**: non ancora decisa. Vincolo intanto: preferire dipendenze
  ridistribuibili (MIT/Apache/BSD); le proprietarie (SDK NDI) restano
  facoltative, dietro una feature.

## I quattro pezzi

```
 ingressi                  segnali (Tarsia)              destinazioni
 ─────────                 ────────────────              ────────────
 audio dei bus / line-in ─┐                           ┌─ campi dei componenti
 clock, transport, Link  ─┼─► signal ... = ...  ──────┼─ parametri dei materiali
 MIDI, OSC               ─┤   bind X <- segnale       ├─ campi delle particelle
 tastiera, mouse, gamepad┘                            └─ cvar, bus audio
                                                            │
                                   palco virtuale ◄─────────┤ fixture DMX, laser, proiettori
                                                            │
                                   uscite ◄─────────────────┘ schermi, Spout/NDI, Art-Net, DAC laser
```

### 1. Ingressi

**Analisi audio.** Un effetto di kira (trait `Effect`) messo su un bus del
mixer, o sull'ingresso dal vivo, calcola nel thread audio:

- livello RMS e di picco;
- bande (FFT, con bande configurabili: basse, medie, alte o N bande
  logaritmiche);
- colpi (onset) per banda;
- facoltativo: stima del tempo (BPM) dai colpi.

I valori escono a frequenza di controllo (una volta per frame) in un buffer
senza lock letto dal gioco. Serve anche ai giochi: musica che guida
l'ambiente, UI che pulsa.

**Ingresso dal vivo.** kira non registra: per line-in e microfono serve un
flusso di ingresso con `cpal`, che alimenta una traccia del mixer (per
ascoltarla) e l'analisi.

**Clock e transport.** Un orologio musicale nel processo del gioco: BPM,
battute, tempo in battiti, fase, play/stop. Sorgenti:

- interna (BPM impostato o stimato);
- MIDI clock in ingresso;
- Ableton Link (`rusty_link`): **rimandato**, Link è GPL o con licenza
  commerciale; si decide con la licenza dell'engine.

La quantizzazione ("al prossimo battito", "alla prossima battuta") si fa sul
clock. Il clock deve essere preciso al campione per sincronizzare l'audio
dell'engine; i segnali visivi lo leggono a frequenza di controllo.

**Controller.** MIDI (`midir`) e OSC (`rosc`, UDP) in ingresso, con
**MIDI learn**: si tocca una manopola e il binding si crea da solo. Mappatura
di note, CC, pitch bend; indirizzi OSC con pattern.

### 2. Segnali (Tarsia)

Una patch è codice Tarsia dichiarativo. La sintassi c'è già in Tarsia
([tarsia.md](tarsia.md), commit `2fcb3ea`): il parser riconosce `patch`,
`signal`, `bind` e `<-`, e un test (`multi_file_use_and_live_patch_check_cleanly`
in `crates/oxide_tarsia/tests/tarsia_core.rs`) controlla una patch come questa:

```rust
// Content/live/club.ox
patch Club {
    /// Cassa: banda bassa, attacco rapido e rilascio lento.
    @node(10, 20)
    signal kick = audio.bus("Music").band(Low).follow(attack: 5ms, release: 120ms)
    signal swell = lfo(sine, period: 4 beats).range(0.2, 1.0)
    signal knob = midi.cc(channel: 1, number: 21)

    bind Light("Stage Wash").intensity <- kick.range(0.0, 8000.0).smooth(20ms)
    bind RenderSettings.height_fog.density <- swell * knob
    bind ParticleEffect("Sparks").spawn_rate <- kick.onset().pulse(200ms) * 400.0
    bind Material("Screen").param("hue") <- clock.beats().fract()
}
```

Regole:

- `signal` dà un nome a un'espressione pura del tempo e degli ingressi.
- `bind destinazione <- espressione` collega un segnale a un campo.
- Le espressioni sono pure: operatori, funzioni di libreria (mappature, curve,
  filtri, smoothing, quantizzazione, generatori), nessun effetto collaterale.
- Una patch vive **a livello di mondo**, come un `system` di Tarsia (il
  checker la registra fra i sistemi): niente entità fittizie, si vede nelle
  World Settings, le destinazioni si indicano per nome. Può essere del
  livello o del gioco (vedi [Tra un livello e l'altro](#tra-un-livello-e-laltro)). Il ricaricamento a
  caldo è quello di Tarsia: sotto il secondo, senza perdere lo stato.
- Lo stato dei filtri (smoothing, follower) vive con quello del sistema,
  quindi è salvabile e ripetibile come il resto di Tarsia.
- Le funzioni della libreria si scrivono in Rust con `#[tarsia_fn]`
  (`oxide_tarsia_macros`), come i binding di `NavAgent` e `Physics`.

**Cosa c'è e cosa manca in Tarsia** (verificato il 2026-12-08):

| | Stato |
|---|---|
| `patch`, `signal` (con tipo facoltativo), `bind destinazione <- espressione`, attributo `@node(x, y)` | parser e AST fatti |
| Tipi: un `signal` diventa un campo della patch, leggibile dai `bind` | fatto |
| `audio`, `midi`, `osc`, `clock`, `music`, `level`, `lfo`, `Light("...")`, `Entity("...")`, `Material("...")`, `Cvar("...")` | nello schema (fase 1) |
| Purezza di `signal` e `bind` (niente `wait`, `send`, `spawn`, chiamate a task) | controllata (fase 1): errori T0280–T0282 |
| Cosa può stare in una patch | oggi qualsiasi membro (anche stati e task): la logica dentro una patch è ammessa, ma il grafo la mostra come blocco chiuso |
| Compilazione ed esecuzione | fatte (fase 1): segnali e bind a ogni frame (`oxide_tarsia::live`, `oxide_live`), stati e handler al tick fisso |

Libreria minima di partenza:

| Famiglia | Funzioni |
|---|---|
| Generatori | `lfo(shape, period)` (sine, triangle, saw, square, random), `noise`, `ramp`, `const` |
| Tempo | `clock.beats()`, `clock.bar()`, `clock.phase(division)`, `time()` |
| Struttura del brano | `track.section()`, `track.is(Drop)`, `track.progress()`, `track.beats_to_drop()`, `track.drop_ramp(beats)`, `track.on_drop()`, `track.on_section()`, `track.energy()` |
| Mappature | `range`, `clamp`, `curve(asset)`, `remap`, `quantize(step)`, `invert` |
| Filtri | `smooth(time)`, `follow(attack, release)`, `slew(rate)`, `hold`, `sample_and_hold(trigger)` |
| Eventi | `onset()`, `pulse(length)`, `toggle`, `counter`, `on_beat(division)` |
| Combinazioni | `mix(a, b, t)`, `max`, `min`, `select(index, ...)` |
| Ingressi | `audio.*`, `midi.*`, `osc.*`, `input.*` |

**Logica vera** (cambiare scena al ritornello, sequenze di cue) si scrive in
Tarsia normale, con stati, `when` e `wait`. Il grafo la mostra come un blocco
chiuso, non come nodi.

### Il grafo come vista

- L'editor apre un `.ox` che contiene una `patch` e ne disegna i `signal` e i
  `bind` come nodi e fili. Modificare il grafo riscrive il testo e
  viceversa.
- Funziona solo sul sottoinsieme dichiarativo: se una patch contiene altro,
  quella parte appare come un nodo di codice chiuso, modificabile solo a
  testo.
- La posizione dei nodi sta nell'attributo `@node(x, y)`, già nel
  linguaggio. Nodi senza posizione si dispongono da soli; spostare un nodo
  riscrive solo il suo attributo.
- Tarsia ha già un pannello che disegna dal vivo il grafo degli stati e il
  comando `oxide tarsia graph` (anche `--json`): il grafo delle patch segue
  la stessa strada, partendo dall'analisi in `crates/oxide_tarsia/src/ide.rs`.
- Commenti e formattazione si conservano: la riscrittura tocca solo le
  espressioni cambiate (modifiche sull'AST con gli span, non ristampa del
  file intero).
- Sui fili e sui nodi si vedono i valori dal vivo (oscilloscopio piccolo).
- La CLI e l'AI lavorano sul testo e non devono sapere niente dei nodi.

Il widget a nodi è quello del grafo dei materiali
(`crates/oxide_editor/src/material/canvas.rs`), che oggi dipende dai tipi del
materiale: va estratto in un componente generico (nodi, pin tipati, fili,
ricerca, commenti, zoom) usato sia dai materiali sia dalle patch.

### 3. Destinazioni

Un binding scrive in un campo indicato da un **percorso con tipo e range**,
lo stesso per tutto:

- campi dei componenti `Reflect` (già modificabili per percorso via BRP,
  `entity.set_field`);
- parametri dei materiali a grafo e delle loro istanze;
- campi delle particelle, per singola istanza (non per file `.oxfx`);
- campi dei componenti scritti in Tarsia: non sono tipi Rust, stanno nel
  `TarsiaRegistry` (colonne ECS dinamiche), già modificabili via
  `oxide.tarsia.set_field`;
- cvar ([console-variables.md](console-variables.md), crate `oxide_cvar`):
  Tarsia le legge già (`cvar.get*`) e le collega ai campi con `@cvar(...)`;
- volume, invii e parametri degli effetti dei bus audio.

Le scritture dei binding non sono modifiche alla scena: non sporcano il
livello, non entrano nell'undo e si fermano quando la patch si disattiva (il
campo torna al valore salvato). Nell'inspector un campo guidato da un segnale
si vede (icona e valore dal vivo).

### 4. Palco virtuale

Il palco è una scena normale con entità dedicate. Ogni dispositivo ha un
gemello virtuale che si vede nel viewport e un'uscita facoltativa verso
l'hardware. Le due cose ricevono gli stessi dati.

**Fixture luci (DMX).**

- Un `Fixture` è un'entità con luce spot (o wash, o barra LED), un profilo
  di canali (dimmer, pan, tilt, colore RGB/CMY, gobo, zoom, strobo) e un
  indirizzo (universo, canale).
- Riceve Art-Net/sACN (UDP) da una console esterna, oppure è guidato dai
  binding della patch. In uscita manda Art-Net/sACN.
- Il fascio si vede grazie alla nebbia d'altezza e volumetrica, già con
  ombre per luci puntiformi e spot.
- Profili: un formato nostro semplice, poi importazione di GDTF (standard
  aperto) se serve.
- Si prova tutto su un PC: console software gratuita (es. QLC+) che manda al
  gioco, o il gioco che manda a un monitor DMX.

**Laser.**

- Un `LaserProjector` riceve fotogrammi di punti (posizione, colore,
  blanking): da un file ILDA, da Tarsia (forme, testo, tracciati di mesh) o
  da una sorgente in rete.
- Nel palco disegna i fasci come linee volumetriche nella nebbia e i
  punti dove colpiscono le superfici.
- La simulazione tiene conto della velocità dei galvo (punti al secondo,
  angolo massimo) per avvisare quando un disegno non è riproducibile.
- L'uscita verso le schede DAC (Ether Dream, Helios) arriva dopo, con
  l'hardware per provarla.

**Sicurezza dei laser**, da progettare prima di qualsiasi uscita reale:

- zone vietate nello spazio di proiezione (il pubblico, le teste), che il
  software taglia comunque;
- limite di potenza per zona e per uscita;
- blanking garantito quando il disegno si ferma o rallenta (un punto fermo
  concentra tutta la potenza);
- arresto immediato da tasto e da control API;
- un "armato/disarmato" esplicito: all'avvio le uscite laser sono sempre
  disarmate.

**Proiettori e schermi.**

- Un `Projector` virtuale proietta una texture (una camera dell'engine, un
  video, un ingresso Spout/NDI) sulle mesh del palco, con la sua posizione,
  il suo cono e la sua luminosità. Serve a preparare il projection mapping
  fuori dalla sala.
- Uno `Screen` è una superficie che mostra una texture (LED wall, monitor).

### Uscite e modalità spettacolo

- **Più uscite**: una finestra per monitor (proiettori, LED wall), ognuna
  con una camera o una parte di un'immagine più grande.
- **Warp e blend**: correzione a griglia o a quattro angoli per uscita, e
  sfumatura dei bordi quando più proiettori si sovrappongono.
- **Spout** (Windows, libero) in uscita e in ingresso, per scambiare
  texture con altri programmi sulla stessa macchina senza copie dalla GPU.
- **NDI** dopo e facoltativo (SDK proprietario, feature a parte).
- **Modalità spettacolo**: il gioco gira a schermo intero sulle uscite,
  l'editor resta su un altro monitor (o è chiuso) e si controlla da patch,
  controller e control API. È già possibile perché editor e gioco sono
  processi separati.
- **Registrazione**: le uscite si possono registrare su file (anteprime per
  candidature e portfolio).

## Particelle e splatting

Due lavori grossi, da mettere in fila col rendering.

- **Particelle a moduli.** Oggi un `.oxfx` ha campi fissi. Il passo dopo è
  una pila di moduli (spawn, forze, attrattori, collisioni con la
  profondità, campi di vettori, emissione dalla superficie di una mesh,
  ribbon) con codegen WESL come per i materiali. I moduli si scelgono e si
  ordinano in un pannello; i parametri sono destinazioni dei binding. Un
  grafo per le particelle solo se la pila non basta, e comunque come vista,
  non come linguaggio a parte.
- **Gaussian splatting.** Import di file `.ply`/`.spz`, ordinamento sulla
  GPU, composizione con la profondità di Bevy e di Facet, luce di Patina
  facoltativa. Parametri (dimensione, opacità, deformazioni) modulabili.
  `bevy_gaussian_splatting` è il punto di partenza da valutare, come è stato
  fatto con `bevy_hanabi` per le particelle.

## Cosa chiedere ai lavori in coda

Il modulo Live ha priorità bassa, ma questi lavori già previsti devono
lasciare la porta aperta:

| Lavoro | Cosa serve al Live |
|---|---|
| Console variables | fatte (`oxide_cvar`, collegate a Tarsia). Resta un indirizzamento unico (percorso, tipo, range) valido per cvar, componenti Rust, componenti Tarsia e parametri dei materiali |
| Grafo dei materiali | estrarre il canvas a nodi in un componente generico; parametri modificabili dal vivo per istanza |
| Particelle | campi guidabili per singola istanza, senza riscrivere il `.oxfx` |
| Audio | effetto analizzatore sui bus (livello, bande, colpi) |
| Rendering | più finestre e più camere di uscita; un target condivisibile (Spout) previsto nella pipeline |
| Tarsia | sintassi fatta. Restano: namespace `audio`/`midi`/`osc`/`clock` e costruttori delle destinazioni nello schema, controllo di purezza di `signal`/`bind`, compilazione ed esecuzione delle patch, scelta tick fisso o frame |
| Control API | comandi per patch, clock e palco, così l'AI li pilota come il resto |

## Fasi

1. **Segnali e binding**: analisi audio sui bus, clock interno, MIDI e OSC
   in ingresso con MIDI learn; in Tarsia schema dei namespace, purezza ed
   esecuzione delle patch (senza grafo); valori dal vivo nell'inspector.
   Basta per una prima demo audio-reattiva.
2. **Grafo delle patch**: canvas generico, vista modificabile delle patch,
   oscilloscopi sui fili; patch scelte per livello, bus audio come
   destinazioni, nomi nel MIDI learn. Fatta: «Phase 2 decisions».
3. **Palco virtuale**: fixture DMX con Art-Net/sACN in ingresso e in uscita,
   proiettori e schermi virtuali, laser simulati (senza uscita reale).
   Fatta il 2026-12-08, vedi "Phase 3 decisions".
4. **Uscite**: più finestre, warp e blend, Spout, modalità spettacolo,
   registrazione. Fatta il 2026-12-08, vedi "Phase 4 decisions".
5. **Ingressi in più**: line-in, MIDI clock (Ableton Link dopo la licenza).
   Fatta il 2026-12-08: line-in e microfono sul bus "Line In", MIDI clock
   in ingresso completo e in uscita, vedi "Phase 5 decisions".
6. **Particelle a moduli** e **Gaussian splatting**. Fatta il 2026-12-09, vedi
   "Phase 6 decisions: modular particles" e "Phase 6 decisions: Gaussian
   splatting".
7. **Hardware vero**: DAC laser con la sicurezza completa, NDI, quando c'è
   chi li prova.

## Tra un livello e l'altro

Un set dal vivo cambia scena senza fermare la musica, e un gioco cambia
livello con la colonna sonora che continua. Oggi l'engine non ha un cambio
di livello a runtime (solo l'apertura dall'editor), e i `system` di Tarsia
vivono in `TarsiaRuntime`, una risorsa unica del gioco, anche se
[tarsia.md](tarsia.md) li descrive come "del livello". Va deciso adesso,
prima che le patch girino. Proposta:

- **Due portate**, come livello e partita in another engine:
  - **livello** (predefinita): la patch è salvata nel livello, parte quando
    il livello si carica e si ferma quando si scarica;
  - **gioco**: la patch è del progetto (dichiarata con un attributo, per
    esempio `@persistent`, o elencata nelle impostazioni del progetto),
    parte all'avvio e sopravvive ai cambi di livello.
- **Clock, transport e analisi audio sono sempre del gioco**: se il tempo
  ripartisse a ogni livello, la sincronizzazione al battito si romperebbe.
- **La musica non sta su un'entità del livello.** Un `AudioEmitter` muore
  col suo livello; per la musica serve un lettore del gioco (risorsa, non
  entità) sul bus Music, che le patch e i livelli comandano
  (`music.play`, `music.crossfade`, `music.queue` alla prossima battuta).
- **Le destinazioni si risolvono di nuovo a ogni livello.** Una patch del
  gioco che pilota `Light("Stage Wash")` trova la luce con quel nome (o
  quel GUID) nel livello nuovo; se non c'è, quel `bind` resta fermo senza
  errori e l'editor lo mostra spento. Così una patch è un "set" che si
  porta da una scena all'altra.
- **Cambio di livello quantizzato**: `level.open("club_2", at: next_bar)`,
  con dissolvenza facoltativa delle uscite, per cambiare scena a tempo.
- Lo stato dei filtri di una patch del gioco non si azzera al cambio di
  livello; quello di una patch del livello sì.

Il cambio di livello a runtime serve anche ai giochi: va progettato nel
runtime (`oxide_runtime`) per tutti, non solo per il Live.

## Decisioni sui segnali

Prese con l'utente il 2026-12-08.

- **Frame per i valori, tick per la logica.** `signal` e `bind` si valutano
  a ogni frame (un tick più lento del frame fa scalini sulla luce), con lo
  stato dei filtri fuori dal Time-Travel; stati, `when` e `wait` dentro una
  patch girano al tick fisso come il resto di Tarsia.
- **Destinazioni stabili**: si scrivono per nome ma dietro c'è un GUID,
  come per gli asset, così non si rompono se un'entità cambia nome. Servono
  forme stabili anche per materiali, cvar e bus audio.

- **Portata "gioco" con un attributo**: `@persistent patch Club { … }`.
  L'editor mostra un'icona sulle patch persistenti.
- **Cambio di livello a runtime, versione minima, dentro il lavoro Live**:
  `level.open` da Rust, Tarsia e control API; le patch del livello si
  fermano, quelle `@persistent`, il clock e la musica continuano.
  Transizioni elaborate e streaming dei livelli dopo.
- **Ableton Link rimandato** finché non c'è la licenza dell'engine: subito
  clock interno e MIDI clock.

## Decisioni della fase 1

Phase 1 was implemented on 2026-12-08 (branch `live-engine`). These are the
detailed decisions taken while building it; they can be revisited.

### Where things live

- **`oxide_audio`** (always there, games use it too): the audio analysis
  (`AudioAnalysis`), the musical clock (`MusicClock`) and the music
  player (`MusicPlayer`). BRP: `oxide.audio.analysis`, `oxide.audio.clock`,
  `oxide.audio.clock.tap`, `oxide.audio.music`, `oxide.audio.music.play`,
  `oxide.audio.music.stop`.
- **`oxide_runtime`** (always there): `level.open` (`level` module,
  `LevelRequests`, `oxide.level.open`, `oxide.level.current`) and the Tarsia
  natives of `audio`, `clock`, `music` and `level` for states and handlers.
- **`oxide_live`** (new crate, Bevy yes, GPUI no), behind the **`live`
  feature of `oxide_runtime`** (off by default, on in `games/live_demo`):
  MIDI and OSC input, MIDI learn, the runtime of the patches, the
  destinations, `oxide.live.*`.
- **`oxide_tarsia`**: `@persistent` on `patch`, the schema of the
  namespaces, the purity check and the compiler of signals and binds
  (`oxide_tarsia::live`, pure Rust, also used by the editor's checker).
- **`oxide_protocol::live`**: all the message types.
- `oxide_remote::CurrentLevel`: path and generation of the open level, the
  one thing every crate needs to know about levels.

### Audio analysis

- A kira effect on every bus, **before the fader** (visuals keep reacting
  when a bus is muted), copies the mono mix into a lock-free ring of 4096
  samples. The audio thread does no maths.
- Once a frame (`PreUpdate`, set `AudioAnalysisSystems`) the game takes the
  last 1024 samples of each bus (~21 ms at 48 kHz) and runs a Hann-windowed
  radix-2 FFT (our own, ~60 lines: no new dependency).
- Values per bus: RMS and peak; low 20–250 Hz, mid 250 Hz–4 kHz, high
  4–16 kHz; 16 logarithmic bands 30 Hz–16 kHz; onsets overall and per band.
  Everything is **normalised to 0..1 from decibels, −54..−6 dBFS**, so a
  patch never needs to know the mix level.
- Onsets: spectral flux on log magnitudes, adaptive threshold (mean × 1.3 +
  1.2 σ over ~1 s of frames), rising edge, at least 90 ms apart. Frame
  resolution (≈16 ms at 60 FPS) is enough for visuals.
- Tempo: histogram of the intervals between low-band onsets (up to 4
  neighbours, last 12 s), folded into **80–160 BPM**, 0.5 BPM bins, weighted
  mean around the peak; a confidence 0..1. It listens to the Music bus while
  it has signal, else to Master.
- Line-in (cpal) stays in phase 5, as planned.

### Clock

- One resource for the game, 120 BPM 4/4, **running from the start** (so
  `clock.*` and beat-synced LFOs work without setup).
- Sources: internal (hand, code, **tap tempo**: mean of up to 8 taps, a pause
  of 2 s starts again, the beat snaps to the tap), the **music player** (a
  track with a `bpm` drives the position from its playback position, read
  from kira, through loops: this is what keeps visuals on the beat), the
  **analysis** (`follow_analysis` or `source: analysis`: the tempo slides
  towards the estimate when the confidence is ≥ 0.35, and each kick pulls
  the nearest beat a quarter of the way), **MIDI clock** (24 PPQN; Start
  switches the source to MIDI clock, Stop stops the clock).
- Quantised starts compute the time to the beat on the clock and hand it to
  kira with `StartTime::Delayed`, so a "next bar" start is sub-frame accurate.

### Music player

- A resource on the **Music** bus: `play`, `crossfade` (= play with a fade),
  `queue` (`at: next_beat | next_bar | end`), `stop(fade)`. Looping by
  default. A new track replaces the queued one.
- Tracks are `AudioClip`s of the Content (streaming above 1 MiB, as before).
- An analysed track (see "Track analysis") gives the clock its tempo and
  bar 1: `MusicPlay.bpm` only overrides the tempo.
- In the editor, music started during Play stops at Stop (like emitters);
  music started from the control API while editing keeps playing.

### Patches

- **Scope**: `@persistent patch` = game scope (starts at load, survives
  `level.open`, filter state kept). A plain `patch` = level scope: in phase
  1 it runs in every level and **restarts** (filters and Tarsia state) at
  every level change. Since phase 2 a level can choose which level patches
  run in it (see "Phase 2 decisions").
- **Two compilations of the same `patch`**: states, handlers and `when`
  become a Tarsia `system` (`CompiledUnit::is_patch`) that runs at the fixed
  tick and sees the signals as fields; signals and binds become a
  `PatchProgram` (a small dataflow graph, serialisable, also stored in
  `.oxbc` for packaged games) evaluated **every frame in `Update`**.
- **Filter state** lives in `oxide_live` (`PatchState`), outside
  Time-Travel. On hot reload it is kept when the graph has the same shape,
  otherwise signals keep their last value by name.
- **Purity** (checker errors): `T0280` for anything with effects in a
  `signal`/`bind` (`music.*`, `level.*`, `cvar.set`, `log`, `spawn`, `ask`,
  statements, blocks with statements), `T0281` for what a signal cannot
  compute (Tarsia `fn`s, entity queries, texts, lists), `T0282` for an
  invalid bind destination, `T0283` (warning) for unknown patch attributes.
  Calling Tarsia `fn`s from signals is left for later.
- **Values**: a signal is a number, a `vec3` or a colour (4 components,
  **linear RGBA**). Numbers broadcast over vectors and colours; colours keep
  their alpha when multiplied by a number. Comparisons and logic give 0/1.
- **Library** (as in the table above, with these choices): `lfo(shape,
  period, phase)` takes the period **in beats of the clock when it is a
  number, in seconds when it is a duration** (`2s`) — `4 beats` is not
  lexed, `period: 4.0` means four beats. Outputs 0..1. `noise(speed, seed)`
  is smooth value noise; `ramp(period)` a saw. Mappings: `range`, `remap`,
  `clamp`, `quantize`, `invert`, `gate`, `pow`, `abs`, `fract`, `floor`,
  `sqrt`, `smoothstep`, `step`. Filters: `smooth(time)`, `follow(attack,
  release)`, `slew(rate)`, `hold(time)`, `sample_and_hold(trigger)`.
  Events: `onset(threshold)`, `pulse(length)` (1 falling to 0),
  `toggle()`, `counter()`, `on_beat(division)` / `clock.on_beat`.
  Combinations: `mix`/`lerp`, `max`, `min`, `select`. Colours: `rgb`, `hsv`,
  `color`. `curve(asset)` is not there yet.
- **Inputs**: `audio.bus("Music")` (RMS) `.band(Low)`, `.level()`,
  `.peak()`, `.spectrum(i)`, `.onset(band?)`, `.kick()`; also the flat
  forms `audio.band("Music", Low)`, `audio.spectrum("Music", i)`,
  `audio.bpm()`. `clock.beats/bar/beat/bpm/phase(division)/on_beat(division)`.
  `track.*` for the structure of the music (see "Track analysis").
  `midi.cc(channel, number)`, `midi.note(channel, note)`, `midi.bend(channel)`,
  `midi.control(name)`; `osc.get(address, index)`; `cvar.get(name)`;
  `time()`. Patch fields (`gain: float = 1.0`) are readable by signals and
  writable by states.
- Natives for states and handlers take **positional** arguments (the VM
  drops names): `music.play(path, fade, bpm)`, `music.crossfade(path,
  seconds, bpm)`, `music.queue(path, at, bpm)`, `music.stop(fade)`,
  `level.open(path, at)`, `audio.band(bus, band)`, `midi.cc(channel,
  number)`, … `Low`, `next_bar` and the other symbols reach them as text.

### Destinations

- Written by name, **resolved again every frame**: a patch follows the level
  that is open, a missing destination stays still and is shown as "not in
  this level".
- Forms: `Entity("name").Component.field.path`, `Light("name").intensity`
  (point, spot, directional — `intensity` is `illuminance` on directional
  lights), `ParticleEffect("name").module.param` (a parameter of a module
  of the effect, `spawn_rate` alone for the first one; `playing` is the
  field of the component; see phase 6), `Material("name").param("p")` (every entity whose graph
  material file or entity name is `name`; a per-entity parameter is added
  and removed again), `Entity("name").material.field` (the standard
  material of the mesh), `Entity("name").<TarsiaComponent>.field`,
  `Component.field` alone (the single entity with that component, e.g.
  `RenderSettings.height_fog.density`, the one without a camera first),
  `Cvar("name")`. Shortcuts on `Entity`: `scale`, `position`, `rotation`;
  `Transform.position` is accepted for `translation`. A `vec3` written to a
  rotation is Euler angles (Y, X, Z) in radians.
- **GUID behind the name**: when a name resolves outside Play in the editor,
  the entity gets a `LiveGuid` component (saved with the level) and the pair
  goes into `Content/live/destinations.ron`; a renamed entity is still found.
  Material GUIDs and audio buses as destinations came in phase 2.
- **Writes are not edits**: they bypass undo and the dirty flag, and happen
  only while the game plays (in the editor: **during Play**; while editing
  the patches are still evaluated, so the values show in the Live panel and
  in Details). The first write remembers the original value; when a bind
  stops writing (patch off, Stop, destination gone) the value goes back,
  standard material assets included. Cvars are written on the `runtime`
  layer and reset when the bind stops.

### Controllers

- `midir` 0.11 (MIT; 0.10 clashed with the `alsa-sys` of cpal) and `rosc`
  0.11 (MIT/Apache).
- MIDI ports are **not opened automatically** (`live.midi_autoconnect`,
  default false): on Windows an input belongs to one program at a time.
  "Connect MIDI" in the Live panel or `live.midi.connect all=true`.
- OSC listens on **UDP 9000 on 127.0.0.1** (`live.osc_port`; 0 = off;
  `live.osc_lan` listens on every interface, for phones and other machines,
  and may trigger the Windows firewall prompt).
- Values: CC and note velocity 0..1, pitch bend −1..1, OSC float/int/bool
  arguments as numbers. A note-off is 0.
- **MIDI learn**: `live.learn name=X`, the next CC, note-on, bend or OSC
  message becomes control `X` (`midi.control("X")`). Mappings are saved in
  `Content/live/controls.ron`. Editing by hand: `live.mapping`.

### Editor

- Control API 29: `live.*`, `music.*`, `level.open`, `level.current` (see
  `oxide editor help`). `level.open` during Play goes to the game; while
  editing it opens the level in the editor.
- **Live panel** (Window › Live, Shift+5, icon `live`): clock with beat
  dots, tap, start/stop, follow the music, ±1 BPM; level, bands and hit of
  every bus, spectrum of the Music bus, estimated tempo; music; patches with
  every signal and bind (value, swatch for colours, destination state,
  on/off); controllers, named controls, MIDI learn, last messages. While
  visible it reads `oxide.live.state` (with the stage and the DMX monitor,
  asked together so the game answers them in the same frame) back to back:
  one reading per game frame at best, ~90 a second in the editor's Play. In
  between, the clock, the beat meter and the music position move on by the
  time passed (at most 0.25 s ahead, `live_motion.rs`), drawn at every frame
  of the screen; the Track Timeline does the same for its playhead. Each
  frame of the editor window costs GPUI about 8 ms of CPU, so a visible Live
  panel or Track Timeline with the music running keeps about one core busy.
  Without the `live` feature it shows analysis, clock and music only.
- **Details**: a "Live Bindings" box on an entity driven by a patch, with
  the field, the value of this frame and the patch (green dot = writing),
  read back to back like the Live panel.

### Level change

- `level.open(path, at)` replaces the entities of the level between two
  frames (`Last`), like opening it in the editor; with `at: next_beat |
  next_bar` it waits for the clock. Resources (clock, music, analysis) and
  `@persistent` patches go on; level patches restart. In the editor, Stop
  brings back the level that was open at Play. Fades of the outputs and
  streaming are later.

## Phase 2 decisions

Taken while the user was away (2026-12-08), in the spirit of the decisions
above; anything here can be revisited.

### Node canvas

- `crates/oxide_editor/src/node_canvas.rs` is the generic canvas: an editor
  describes what it shows as a `Scene` (nodes with typed pins, wires,
  comments, decorations: colour swatch, thumbnail, code text, property
  rows, a live-value meter, a badge in the header) and gets back drawing,
  hit testing, camera (zoom, pan, framing) and the node search menu.
  Interaction stays in each editor, because each edits its own document.
- The material graph draws through it (`material/canvas.rs` builds the
  scene) and behaves as before: same geometry, colours, swatches,
  thumbnails, menu.

### The patch graph is a view of the text

- `oxide_tarsia::patch_graph` builds the graph from the AST with spans and
  applies graph edits (`GraphEdit`: move, set a value, connect, disconnect,
  add, remove, rename) as **span edits**: only the changed ranges are
  rewritten, comments and formatting stay. An edit that would add a parse
  error is refused. The same module serves the editor, the CLI
  (`oxide tarsia graph --json` now answers `{ states, patches }`,
  `oxide tarsia nodes`, `oxide tarsia edit`) and the control API.
- Nodes: `signal`, `field` and `bind` members; inputs (`audio.*`,
  `clock.*`, `midi.*`, `osc.get`, `cvar.get`, `time`), generators, math,
  mappings (`.range`, `.remap`…), filters (`.smooth`, `.follow`…), colours
  and operators. **Literal constants are pin values, not nodes.** An
  expression the library does not know is an opaque expression node.
  `state`, `on`, `fn` and `task` members are closed code nodes, dimmed and
  edited only as text (a double click opens the text at that line).
- Positions: **only members carry `@node(x, y)`**; the nodes of an
  expression are laid out to the left of their member, and moving one moves
  its member. Members without `@node` are laid out automatically (signals
  and fields on the left, binds on the right, code below). Code members
  cannot carry attributes in the parser, so they are always placed
  automatically.
- **Signals are the sharing mechanism**: connecting an expression to a
  second place extracts it into a new signal (`name1`, with `@node`); a new
  free-standing node becomes a new signal. Removing a signal writes the
  default where it was read in signals and binds (code that reads it is left
  for the checker to flag); removing an expression node bypasses it with
  its first wired input. Rename is token-level in the patch (code
  included), never touching `.field` or `name:`.
- A signal reads only the signals declared before it (checker and
  evaluation go in order). After a graph edit, signals that read a later
  one are moved into the place of another signal (stable topological
  order; only the signals that must move are rewritten); signals that would
  read each other are refused.
- Binds are identified by their index (`b:0`), signals and fields by name
  (`s:kick`), code by index (`c:0`), expression nodes by path
  (`s:kick/value/in`).
- **One text, three editors**: the Tarsia editor (text), the graph view and
  `live.graph.*` all change the draft of the file through
  `oxide_editor::patch_doc`. Graph edits have their own undo history per
  file (Ctrl+Z / Ctrl+Y in the graph, `live.graph.undo/redo`): an undo
  puts back the text before the edit only if the text has not been changed
  by hand since; typing clears it (the text editor has its own undo).
  Saving works as before (Ctrl+S, hot reload into the game).
- Opening: a `.ox` with a patch opens on its graph (double click in the
  Content Browser); Graph/Text in the toolbar or Ctrl+Shift+G switches.
  With several patches in a file, the toolbar picks one. The Live panel
  has a graph button next to each patch.
- Interaction as in the material graph: drag from a pin to connect, from a
  connected input to move its wire (dropped in the void it disconnects),
  Alt+click on a pin or wire to disconnect, right click or a wire dropped
  in the void for the node search (filtered to what fits there), Delete,
  F to frame, box select. The panel on the right edits the constants and
  properties of the selected node (Enter applies) and the name of a signal
  or field.

### Live values

- The editor compiles the patch itself with
  `compile_patch_with_spans` and maps each graph node to the program node
  of its expression (by span). The game answers
  `oxide.live.patch.values` with the value of every program node and the
  **shape** (a hash) of its program; values are shown only when the shapes
  match, i.e. the game runs the version of the text being viewed. After an
  edit, saving (hot reload) brings the values back.
- Every node shows its value in the header and a meter; every wire a small
  oscilloscope of the last ~3 s (48 samples at ~15 Hz, kept by the editor:
  the game sends only the current frame). Polled only while the graph is
  drawn.

### Patch scope per level

- A level chooses its level patches with the component
  `oxide_live::LevelPatches { patches }` on a "Live Settings" entity saved
  with the level. **Empty list or no entity = every level patch runs**
  (phase-1 behaviour). `@persistent` patches always run.
- A patch out of the level is treated like a switched-off one (no
  evaluation, no states, its destinations go back); when it comes back into
  the level it restarts. `PatchRow.in_level` and `LiveState.level_patches`
  report it.
- **There is no World Settings panel yet**, so the choice lives in the
  Live panel: a level icon next to each level patch (ticked = runs here),
  "All" to go back to every patch. It goes through
  `oxide.live.level_patches` (which spawns the entity when missing) and is
  recorded in the editor's undo (spawn or field write) and saved with the
  level. Control API: `live.level_patches patches=[…]`.

### Destinations

- `Bus("Music").volume_db`, `.muted` (0/1) and the parameters of the first
  effect of a kind: `.low_pass.cutoff_hz | resonance | mix`,
  `.high_pass.…`, `.reverb.feedback | damping | stereo_width | mix`
  (`lowpass`, `cutoff`, `width` are accepted too). Bus names ignore case.
  The write goes into the mixer configuration without marking it as an
  unsaved edit; the original value comes back when the bind stops. A bus
  without that effect is an error shown on the bind.
- Materials: `Material("…")` also accepts the asset GUID of the material
  file (from the asset registry, `Content/.oxassets`); when a name resolves by file, the GUID of the
  file is remembered in `destinations.ron` (`asset:<guid>`), so a renamed
  material file is still found.

### MIDI learn names

- The Live panel has a name field before "MIDI Learn" (Enter starts
  learning; empty = "Control N"), and every named control can be renamed
  (pencil, Enter) or forgotten (×). Renaming does not rewrite the patches
  that read the old name.

### Control API 30

- `live.graph` (graph JSON from the open text, with `dirty`, `view`,
  `can_undo`), `live.graph.add | connect | disconnect | set_value | move |
  remove | rename | undo | redo | view`, `live.level_patches`,
  `live.patch.values`.

### Known limits

- The graph shows one patch at a time; comments of the material graph
  (boxes) do not exist in patches.
- Live values need the game to run the same text: unsaved edits hide them
  until Ctrl+S.
- Rename of a MIDI control and rename of a signal do not follow each other
  (patches read controls by name).
## Phase 3 decisions

Phase 3, the virtual stage, was implemented on 2026-12-08 (branch
`claude/live-phase3-e2c51b`), in `oxide_live::stage` behind the same `live`
feature. Messages in `oxide_protocol::stage`; editor control methods
`live.stage`, `live.dmx`, `live.dmx.config`, `live.dmx.inject`,
`live.profiles`, `live.laser.arm`, `live.laser.stop`, `live.laser.frame`
(`CONTROL_VERSION` 30, `PROTOCOL_VERSION` 20).

### Devices and their parts

- Five components, all reflected and saved with the level: `Fixture`,
  `Projector`, `Screen`, `LaserProjector`, `LaserZone`. The Add menu creates
  them (`add.fixture`, `add.projector`, `add.screen`, `add.laser`,
  `add.laser_zone`, `entity.create kind=…`); Details edits them like any
  component (the image of a projector or screen has the asset picker).
- What you see of a device (the yoke and head of a moving light, its beam
  cone, the body of a projector, the laser beams) is **not saved**: the
  parts hang under a root entity marked `StageRoot` + `AssetPart`, made
  again when missing, removed when the device goes. The root is a separate
  top-level entity that copies the device's transform every frame
  (`PostUpdate`, before propagation): children of the device would be
  written into the level. A click on a part selects the device; the
  Outliner lists only the device, with its own icon.
- Values written by patches go to a `StageOverrides` component (not saved),
  never into the device's settings: Stop or a disabled bind removes them and
  the device is back to what is saved.

### Fixtures and DMX

- **Priority**: the fixture's own settings, then a console (only when
  `follow_dmx` is on and its universe arrived in the last 3 s), then the
  patch, attribute by attribute. The Live panel shows where each fixture's
  values come from.
- **Profiles**: our own RON format in `Content/live/fixtures/*.ron`
  (`name`, `kind` spot/wash/bar/dimmer, `channels` with names like
  `dimmer`, `pan`, `pan_fine`, `red`, `cyan`, `white`, `gobo`, `zoom`,
  `strobe`, `none` for unused, `cell_channels` × `cells` for LED bars, pan/tilt
  range in degrees, zoom range, gobo count). Five built-ins: Generic Dimmer,
  RGB Par, Moving Spot (CMY, 7 gobos), Moving Wash (RGBW), LED Bar 8. Files
  are read again every 3 s (hot reload); a broken file is reported and
  skipped. **GDTF is not imported**: its zip + XML + geometry is not cheap;
  the RON format covers what the simulation uses.
- **Art-Net and sACN**: own minimal parsers and writers (no extra crates),
  universes numbered from 1 everywhere (Art-Net universe 0 = 1, like most
  consoles show it). Inputs listen on 127.0.0.1 by default (`stage.dmx_lan`
  opens them to the network and makes sACN join its multicast groups); ports
  `stage.artnet_port` 6454 and `stage.sacn_port` 5568, `0` closes. When two
  sources send the same universe the last packet wins (no HTP/LTP merge).
- **Output** is off by default (`stage.dmx_output` off/artnet/sacn,
  `stage.dmx_output_address`, default 127.0.0.1; `multicast` for sACN). It
  sends what the fixtures do (whatever drives them), at most 44 packets a
  second per universe, only on change plus a 1 s keep-alive. Our own output
  arriving back on a loopback input is ignored.
- **Motion**: pan and tilt follow their target at most 300°/s with a soft
  start (a real head does not jump); strobe gates the dimmer.
- **Beams in haze**: a cheap additive cone per beam (8 meshes: open and 7
  gobo patterns), scaled by zoom and range, its brightness by dimmer,
  intensity, `beam` and `stage.haze`. A real spot light lights the stage;
  `volumetric` on a fixture also adds Bevy's volumetric light (shadow map
  per fixture, so off by default).

### Projectors and screens

- A projector draws the **back faces of its frustum** with an additive
  material (`projector.wesl`): every pixel reads the depth prepass, rebuilds
  the world position, projects it into the projector and adds the image as
  light (Lambert, inverse square normalised at `reference_distance`, soft
  edge). Rejected: spot light textures (Bevy uses only the red channel and
  needs an extra feature) and clustered decals (orthographic, no
  perspective throw).
- Limits, accepted for previsualisation: no occlusion from the projector's
  point of view (a surface behind another one is lit too), no surface
  albedo (the light is added, not multiplied), it needs the depth prepass
  (every 3D camera of the engine has it, Patina adds it).
- Sources: a built-in test card (to line up), an image of the Content, or a
  **camera of the level**: an internal `EditorOnly` camera renders it into a
  texture at the given resolution, follows it every frame and goes away when
  nobody uses it. **Video and Spout/NDI are not there**: there is no video
  decoder in the engine yet; they belong to phase 4 (outputs).
- A screen is an unlit quad with the texture in a thin frame. Unlit
  surfaces stay outside the camera's exposure: brightness 1 shows the
  picture as it is, like a monitor in a photo exposed for the room, and
  above 1 it blooms.
- The internal capture cameras are rendered in the frame they appear, so
  they are created with a bindable, single-sampled depth (the height fog
  and Facet sample it); a default `Camera3d` there stops the game with a
  validation error.

### Lasers

- Frames come from shapes and text drawn by the engine (circle, square,
  triangle, star, line, spiral, wave, beams, single-stroke text), from ILDA
  files (formats 0, 1, 2, 4, 5; frames played at `ilda_fps`; hot reload)
  or from the network: OSC `/laser/<name> x y r g b …` (on the Live OSC
  port) or `live.laser.frame`. Size, rotation, offset and power apply to
  every source; the colour only to shapes.
- **Galvos**: each axis is a first-order system with a bandwidth of about
  pps/12. Warnings (Live panel) when the frame redraws under 20 Hz
  (flicker), when the mean error is over 2.5 % of the field (corners
  rounded) or when the drawing goes past the scan angle (clipped).
- **Drawing**: up to 192 beams per laser and frame, each cast against the
  stage meshes (`MeshRayCast`, stage parts ignored), drawn as a thin strip in
  the haze, a faint sheet to the next beam of the path (what a fast scan
  looks like) and a hit spot where it lands.
- **Safety**, the same code the real outputs will use:
  - `LaserSafety` starts **disarmed** in every game, and every Play and
    Stop disarm it again. Only a person arms it (Live panel, `live.laser.arm
    armed=true`); a patch cannot.
  - Disarmed means nothing is drawn, not even in the simulation, so what
    you see is what would leave the projector.
  - **Emergency stop**: F12 in the editor (`live.laser_stop`, also in the
    Play menu and the Live panel), F12 or Pause in the game window,
    `live.laser.stop` from the control API. It latches until the next arm.
  - **Zones**: a `LaserZone` is a box (the unit cube of its transform).
    `Forbidden` cuts every beam whose segment from the projector to its hit
    point crosses it; `Limit` dims it to `max_power`. A beam stopped by a
    wall before the zone is not cut.
  - **Blanking**: the frame is blanked when its lit part fits in 1 % of the
    field (a still point concentrates the power), for a frame of the game
    longer than 0.1 s (a hitch), and when a network source has not sent for
    0.25 s.
- Real DAC output (Ether Dream, Helios) stays in phase 7.

### Editor

- Icons (VectorCraft, `docs/brand/icons/icons-stage.ps1`): fixture,
  projector, screen, laser, laser zone, laser stop, DMX.
- Gizmos outside Play: the frustum of every projector (full at the reference
  distance, the range when selected), the scan pyramid of every laser and,
  when selected, the frame it would draw, the zones (red forbidden, orange
  limit).
- Live panel: when the level has lasers, the **toolbar** shows their
  state (ARMED, STOPPED with the reason on hover, Disarmed), Arm/Disarm and
  the red emergency stop, so they are in view whatever the panel is
  scrolled to. Section **Stage**, right after the clock and before the long
  lists (audio, patches): every laser with source, state, points, redraw
  rate, power and its warnings, the fixtures with address, source, dimmer,
  colour, pan/tilt, projectors and screens. Section **DMX**, last because
  its monitor is the tallest part: ports, output (Off/Art-Net/sACN),
  network listening, packet counters and a **DMX monitor** (512 channels of
  a universe, input or output, fixtures' channels shaded with the name in
  the tooltip).
- Beams, hit points and screens are unlit and additive, outside the
  camera's exposure: 1 is display white. Beam strips are drawn at 3× the
  laser's `beam` (they bloom), sheets share 1.5× over the beams of the
  figure, so a 600-point figure does not wash the frame out.

## Phase 4 decisions

Phase 4, the outputs, was implemented on 2026-12-08 (branch
`claude/live-phase4-3c8bd3`), in `oxide_live::outputs` (with
`oxide_live::capture`, the camera renders shared with the projectors).
Messages in `oxide_protocol::outputs`; editor control methods
`live.outputs`, `live.outputs.add`, `.remove`, `.set`, `.open`,
`.calibrate`, `.warp`, `.undo`, `.record`, `.screenshot`, `live.spout.senders`,
`show.start`, `show.stop`, `show.launch`, `show.status`, `show.close`,
`show.brp`.

### Outputs belong to the project

- The outputs are saved in `Content/live/outputs.ron`, one file for the
  project, not per level. They describe the room (projectors, LED
  processors, monitors), which does not change when the show changes level:
  a level change keeps them open and in place. A level only decides what
  they see, through the camera names.
- The picture of an output is the **main camera** (the active game camera
  with the highest order), a **camera by name** (resolved in every level;
  when the open level has no camera with that name the output shows the
  main camera, so a set never goes black on a level change), a **test
  pattern** to line up projectors, or a **Spout** sender.
- **Canvas and region**: a camera is rendered at the output's canvas size
  (default 1920 × 1080) and the output shows a region of it (x, y, width,
  height in 0..1). Outputs with the same camera and canvas share one render
  (`CameraCaptures`, the same cache the projectors of phase 3 use), so two
  projectors side by side are one wide picture cut in two, with an overlap
  for the blend.
- The **game owns the file**: the panel and the control API send changes,
  the game applies them, writes the file half a second after the last
  change and keeps 100 undo steps. A drag of a number is one step. The file
  is read again when it changes on disk (checked every 2 s).
- Each output is a Bevy window with its own 2D camera (render layer
  24 + n, so nothing else of the game is drawn there, `EditorOnly`, no
  tonemapping or dithering: the picture arrives already graded by its
  camera) and one warp mesh.
- **Windows**: `off` (the picture is still made for Spout and recording),
  `fullscreen` (borderless on the whole monitor) or `window` (borderless at
  a rectangle of a monitor: two outputs tried side by side on one screen, a
  part of a LED processor's input). Monitors are chosen **by name, else by
  index, else the primary one**, so a setup survives a change of the order
  of the monitors and still opens when one is missing. A new output (and
  the demo) asks for neither: it goes on whichever monitor is the primary
  one on the computer the show runs on.
- The windows open with **Open Outputs** (panel, `live.outputs.open`) to
  set them up, and by themselves in show mode. An output window closed by
  hand stays closed until the outputs are opened again. When the game's
  main window closes the outputs close with it.

### Warp and blend

- One WESL pass per output (`output.wesl`, a `Material2d`): the warp is
  geometry, the blend and the brightness are in the fragment shader.
- **Warp**: the picture is first bent by a grid of control points (2 × 2
  is no grid, up to 33 × 33, smooth Catmull-Rom between the points) and
  then placed by the **four corners** with a perspective mapping
  (square-to-quad homography). Corners fix keystone, the grid follows
  curved or uneven surfaces. The mesh is a dense 65 × 65 lattice
  evaluated on the CPU when the warp changes, so the GPU cost is one quad
  worth of pixels.
- **Edge blend**: a width per side (fraction of the output's picture), a
  ramp shaped by `curve` (1 straight, 2 a smooth S) and corrected by the
  projector's `gamma` (`f^(1/gamma)` in light, applied in linear space), so
  two overlapping ramps add up to an even brightness on the wall.
- **Calibration** happens on the output itself: `Calibrate` shows handles
  (corners and grid points) on the output window, with the grid lines, an
  orange border and the blend zones tinted red. Drag a handle with the
  mouse, arrows nudge the selected one (Shift × 10), Tab picks the next,
  Ctrl+Z / Ctrl+Y undo and redo, Esc ends. The same numbers are in the
  Outputs panel, and `live.outputs.warp` moves a corner or a point from the
  control API. Show mode hides the handles and refuses calibration.

### Spout

- Spout 2 written in Rust on `windows` (D3D11, DXGI, shared memory), no
  Spout SDK and no DLL: the protocol is the documented one (sender list
  `SpoutSenderNames`, per-sender shared memory with the texture handle,
  `<name>_SpoutAccessMutex`, frame count semaphore), so any Spout 2 program
  (Resolume, TouchDesigner, OBS with the Spout plugin) sees and sends to
  OxideEngine. Spout is BSD-2: nothing to redistribute.
- **Not zero-copy.** Bevy 0.20 renders with wgpu on DX12; Spout shares a
  D3D11 texture through a legacy shared handle, which wgpu does not create
  and does not import. Sharing from DX12 would need D3D11On12 or a fence
  dance outside wgpu's control. The working path: the output's picture is
  read back from the GPU (`Readback`, one frame late), handed to a thread
  that copies it into a D3D11 shared texture (BGRA). Cost: about 8 MB per
  frame at 1080p through the CPU (a few ms of the thread's time, not of the
  game's frame), one or two frames of latency. Only outputs with a Spout
  name (or recording) pay it.
- Spout **in**: an output can show a sender (by name, or the active one);
  the receiver opens the shared texture on its own D3D11 device and copies
  it to a Bevy image each frame. The same path will feed projectors and
  screens (not done in this phase: their sources stay test card, image,
  camera).
- What is sent is the picture **before** warp and blend (what other
  programs want to mix), at the region's size.
- NDI stays out (proprietary SDK, phase 7).

### Show mode

- In the editor, **Start Show** (Play menu, Outputs panel, Alt+Shift+P,
  `show.start`) is Play plus show mode in the game: every enabled output
  opens fullscreen or at its rectangle on its monitor, without handles,
  with the cursor hidden over the outputs. The editor stays on its monitor
  as the console (viewport, Live and Outputs panels, control API). Stop
  ends both; the game also ends show mode by itself when Play stops.
- **Launch Without Editor** (`show.launch`) runs the built game on its own
  with `--oxide-show`, its own control port and the project, outside the
  editor's job object: closing the editor leaves the show running. While
  the editor is open, `show.status` tells whether it runs, `show.brp`
  forwards a call to it (patches, Live state, outputs) and `show.close`
  ends it, by its process only.
- Patches, controllers and the control API work as in Play. Lasers keep
  phase 3's safety: the game starts disarmed (also in show mode), F12 in
  the game window and in the editor stops them.

### Recording

- An output records to an **MP4 (H.264)** with Media Foundation's sink
  writer: the encoder of Windows, nothing to ship or license, the file
  plays everywhere. Rejected: an image sequence plus ffmpeg (huge files and
  a tool to install) and bundling an encoder.
- Files go to `<project>/Saved/Recordings/<output> <date time>.mp4`. Frames
  carry their real time, so a slow frame keeps the video in sync; the
  encoder runs on its own thread behind a short queue and drops frames it
  cannot keep up with (counted in the panel). Bitrate about 0.12 bits per
  pixel at 60 fps, 2 to 80 Mbit/s.
- What is recorded is the picture before warp and blend, at the region's
  size rounded to even numbers. No sound (the audio module is another
  phase); a recording ends with Stop Recording or when the game closes
  (it goes on across Play and Stop, and across level changes).

### Editor

- **Outputs panel** (Window › Outputs, Shift+6; under the viewport beside
  the Content Browser): toolbar (Open/Close Outputs, Add, Duplicate,
  Remove, Undo, Redo, Start/End Show, Launch Without Editor or Close
  Launched Show), the list of outputs with what each is doing (size and
  monitor, recording, Spout), and the selected output: name, brightness,
  window placement and monitor, position and size, source, canvas, region,
  warp (Calibrate, Reset Corners, Reset Grid, the four corners, grid size),
  edge blend, Spout name and recording.
- Icons (VectorCraft, `docs/brand/icons/icons-outputs.ps1`): outputs,
  show-mode, show-launch, record, warp, spout.
- `games/live_demo` has two outputs, Left and Right, side by side on the
  primary monitor: one 2304 × 720 canvas of the main camera cut in two 16:9
  halves with a 10 % overlap and its blend.

### Known limits

- Spout is a CPU copy (see above); Spout in feeds outputs only.
- Output windows are made of the game's own render: a camera rendered for
  an output uses the global render settings of the game, not the ones of
  the camera it follows.
- The handles are drawn on the output window: on a monitor nobody can see
  (a projector behind the audience), use the numbers in the panel.

## Phase 5 decisions

Phase 5, more inputs, was implemented on 2026-12-08 (branch
`claude/live-phase5-10a6ea`) while the user was away; anything here can be
revisited. Line-in in `oxide_audio::line_in` (games can use a microphone
too), MIDI clock in `oxide_audio::clock` and `oxide_live::controllers`,
MIDI clock out in `oxide_live::clock_out`.

### Line-in and microphone

- **cpal from kira**: the capture uses `kira::backend::cpal::cpal`, the
  same crate and version (0.18) kira plays through; no new dependency.
- **A bus of its own, "Line In"**: not part of the `.oxmixer` (an input is
  a property of the machine, not of the game's mix), created under Master
  while the input is on, removed when it is off. It has the analysis tap
  before its fader like every bus, so levels, bands, spectrum, onsets and
  the tempo estimate work unchanged: `audio.bus("Line In")` in a patch, the
  "Line In" row in the Live panel, `live.analysis`. No new Tarsia syntax:
  the bus name is the interface (the schema documents it).
- **Monitoring is the fader**: silent unless `a.line_in.monitor` is on, so a
  microphone near the speakers cannot howl by default. A loopback input is
  never monitored (it would play the output into itself), whatever the
  setting says.
- **Gain before the analysis**, −20..+40 dB: the analysis is normalised
  from −54..−6 dBFS, and a microphone at a few metres sits far below a mix.
- **Threads**: a supervisor thread owns the cpal stream; the cpal callback
  writes stereo frames into a lock-free ring (16384 frames, ~340 ms); a kira
  `Sound` on the Line In bus reads it at the mixer's rate. The audio threads
  take no locks and allocate nothing. The game frame never calls cpal.
- **Resampling**: linear interpolation, reading about 25 ms behind the
  newest input frame; the reader speeds up or slows down by at most 1 % to
  absorb the drift between two sound cards. After an underrun it stays
  silent until the input is 25 ms ahead again (it never loops the last
  frames), and it never plays frames of the device open before. Good enough for analysis and
  monitoring; it is not a recording path.
- **Devices** by name or part of it (`a.line_in.device`), the system
  default when empty (a default stream follows Windows when the default
  changes). Output devices are listed as `Loopback: <name>`: WASAPI
  loopback captures what that output plays (music from another program).
  A name that matches no input is looked for among the loopbacks
  (`device=Loopback`, `device=Speakers`); whether the device is a loopback,
  for the monitor, is decided by the device actually open. The default is
  opened as the device it is now (cpal's "follow the default" stream failed
  for good after a few device changes); the supervisor opens again when
  Windows changes the default.
- **Failure**: a missing device, a stream error, an unplugged device or a
  microphone that delivers nothing for 1.5 s turn into a status and a
  message in words (`NoDevice`, `Error`; "Snowball" is not connected, the
  microphone privacy setting of Windows, busy device), and the thread tries
  again every 2 s: a device that comes back is opened again by itself; a
  device chosen while waiting is opened at once. The game never stops. A
  buffer underrun or overrun (a glitch) is not a failure, and a loopback
  that sends nothing is just a silent computer (WASAPI sends no blocks
  while nothing plays). Devices with more than two channels give their
  first two.
- **Tempo from the line-in**: the estimated tempo listens to the Music bus
  while it has signal, then to the Line In, then to Master. `live.clock
  tempo_bus="Line In"` (the Live panel checkbox "Tempo from the line-in")
  forces a bus; empty goes back to automatic.

### Settings

- Console variables `a.line_in.enabled`, `a.line_in.device`,
  `a.line_in.gain_db`, `a.line_in.monitor`, registered by `oxide_audio`.
  The editor saves them on this machine (`Saved/cvars.toml`, out of git):
  device names mean nothing on another computer. A project can turn the
  input on for everyone in its `[cvars]` (live_demo does); the machine's
  choice wins.
- The input thread starts only when the input is turned on or its state is
  asked for (device list); a game that never uses it opens nothing.
- Control API: `live.line_in` (state: devices, device in use, status,
  message, rate, channels, input peak after the gain, clipping) and
  `live.line_in.set enabled= device= gain_db= monitor= save=` (cvars, saved
  unless `save=false`). Levels and bands are the "Line In" bus of
  `live.analysis`. Game BRP: `oxide.audio.line_in`.
- Live panel, section **Line In** (icon `line-in`), after the stage and
  before the audio list: on/off, status, input peak with a clip light,
  gain in 3 dB steps, monitor, tempo from the line-in, device buttons.

### MIDI clock in

- Verified through the code paths and unit tests only: this computer has
  no virtual MIDI port the engine can open (midir uses WinMM; the Windows
  MIDI Services loopback endpoints are not listed there and loopMIDI is not
  installed). The unit tests feed timed Start, pulses, Stop, Song Position
  and Continue through the same receive path the MIDI thread uses.
- Every MIDI message keeps the instant it arrived (`Inbox::push_at`), and
  the clock sees pulses at their own time, not at the frame that read them:
  before, all the pulses of a frame had the same time and the tempo
  measured the frame rate.
- **Start** goes to the first beat and makes MIDI clock the source; the
  first pulse after Start (or Continue) is the position itself, as the MIDI
  specification says. **Stop** keeps the position (the clock stops,
  pulses keep giving the tempo). **Continue** goes on from the song
  position. **Song Position Pointer** (sixteenths) moves the position.
  Pulses received while stopped measure the tempo but do not move.
- The Live panel shows the tempo of the incoming clock ("MIDI clock in: 120
  BPM"), and Start, Stop, Continue and Song Position in the last messages.

### MIDI clock out

- Decided to add it: a show often has a drum machine, a DAW or a lighting
  desk that must follow the visuals' clock. `live.midi_clock_out` names a
  MIDI output port (or part of it); empty is off. The Live panel lists the
  outputs next to "Clock out". Saved per machine like the line-in.
- A thread of its own opens the port and sends 24 pulses per beat from a
  snapshot of the clock the game writes every frame (tempo, position, the
  instant of the frame), so the pulses do not depend on the frame rate.
  Start when the clock starts from the first beat; otherwise Song Position
  and Continue on the next sixteenth, so the receivers' bars line up; Stop
  when the clock stops; a jump of the position (`MusicClock::jumps`) is
  Stop, Song Position, Continue. Tap tempo and the phase corrections of the
  analysis are not jumps.
- Pulses are sent only while the clock plays (some receivers start on any
  pulse).
- **Nothing is sent while the clock follows MIDI clock in**: the engine is
  the master or a follower, never both, and a port wired back to its own
  input would otherwise restart itself forever.
- A missing port or a send error is shown in the Live panel and the port
  is tried again every 3 s.
- Verified live that the port opens and the pulses go out without error
  (to the Microsoft GS Wavetable Synth, which ignores them); the bytes and
  their timing are verified by unit tests.
- Ableton Link stays out until the engine has a licence.

### Tested live

On 2026-12-08, in an editor started normally (splash, Project Browser,
live_demo), on a computer with a Blue Snowball microphone, a DualSense
headset and a Realtek output: the device list (two inputs, two loopbacks),
the default input opening by itself, the Snowball chosen by part of its
name, the meter and the Line In analysis moving with the room (+30 dB of
gain), a loopback of the output the music played on (levels, bands, and
the tempo found on the Line In: 120 BPM), a wrong device name ("not
connected", then another device chosen at once), the `Voice` patch of
live_demo answering the microphone in Play once the music stopped.

### Known limits

- The tempo estimate on a loopback wanders more than on the Music bus (the
  same track read 120 BPM, then 86 BPM at 12 % a minute later): the
  estimator is the phase 1 one, tuned on clean buses.
- The line-in is analysed at the mixer's rate after resampling; with the
  silent backend (no output device, 8 kHz) the high band has no content.
- One line-in per game. More inputs (several microphones, a multichannel
  card) would be more buses; not needed yet.
- The clock out follows the game's frame snapshots: a hitch longer than two
  beats skips pulses instead of sending a burst.

## Phase 6 decisions: modular particles

Phase 6, part A, was implemented on 2026-12-09 (branch
`claude/live-phase6-particles-f028e6`). The `.oxfx` is no longer a fixed
list of fields: it is an emitter (`capacity`) and a stack of modules chosen
and ordered in the Effect Editor, and the shader of an effect is generated
from its stack, as materials are generated from their graph. The details of
the format and of the editor are in `docs/vfx.md`.

### A stack of modules, a shader per stack

- **Four stages**, as in a particle editor: Emitter (CPU: spawn rate, bursts),
  Particle Spawn (GPU, at birth), Particle Update (GPU, every frame),
  Render. The order of a module counts inside its stage: two forces add up
  in their order, colour and size are evaluated before the renderers.
- **Twenty kinds.** The behaviour that was there became modules (Spawn
  Rate, Spawn Burst, Lifetime, Shape, Velocity, Rotation, Gravity, Drag,
  Turbulence, Color over Life, Size over Life, Sprite, Light); new ones are
  Mesh Surface, Attractor, Vortex, Vector Field, Collision (with the scene
  depth) and Ribbon. Each kind is a row of `effect_model/modules.rs`, read
  by the game, the editor, the control API and the bindings.
- **Codegen.** `effect_model::codegen::wesl` writes the shader of a stack
  (the kinds that are on, in order). The parameters are not in the code:
  each is a `vec4` slot of a uniform, so **a value changed live rewrites a
  few bytes and compiles nothing**; only adding, removing, moving or
  switching a module makes another shader, compiled in the background while
  the effect keeps the old one (`EffectShaders` keeps one per stack, so
  going back is free). A test compiles every kind, alone and all together,
  with naga.
- **No backward compatibility**: every `.oxfx` and scene of the repository
  was converted (fire, smoke and sparks of the template, the sparks of
  live_demo, the new-effect template, the club levels); old files do not
  load.
- **No particle graph** yet: a stack covers today's effects. When events,
  attributes or several emitters per effect are needed, a graph can write
  the same kind of shader.

### Bindings drive parameters without touching the effect

`ParticleEffect("Sparks").gravity.acceleration` names a parameter by module
id and name, as in the editor; a module alone is its first parameter, so
`ParticleEffect("Sparks").spawn_rate` (the club patch) still works.

- The value goes into **`ParticleOverrides`**, a component that is not
  saved, applied on top of the definition when the game extracts the
  emitters. The `.oxfx` is not rewritten (a binding that wrote
  `definition` of an effect from a file would have the game write the file
  back on every change), undo and the dirty flag do not see it, and the
  shader stays the same.
- When the bind stops the override goes away and the effect is the file
  again.
- Files (textures, meshes, vector fields) and `capacity` cannot follow a
  signal: the destination says why.

### Measures

GPU time of the particle passes, release build of
`cargo run -p oxide_render --release --example vfx_demo -- --measure [--stress]`
(1280×720, deferred, RTX 4080, average of frames 300–900, three runs each,
the old system built from 01db51e with the same scene). `--stress` is
100 000 additive particles alive (50 000 a second, sphere, turbulence,
gravity, drag).

| Scene | Before: simulate + draw | After: simulate + draw |
|---|---|---|
| Template campfire (fire, smoke, sparks) | 0.014 + 0.038 ms | 0.015 + 0.038 ms |
| Stress, 100 000 particles | 0.048 + 0.091 ms | 0.049 + 0.093 ms |

The generated shader costs the same as the fixed one within the noise
(about 2 %): it does only what the stack asks, but reads the values from a
uniform instead of constants. At steady state (frame 900) the campfire looks
the same before and after. Not measured: collisions, ribbons, vector
fields and mesh surfaces under load.

### Known limits

- Collisions use the depth of the biggest view that sees the emitter and
  has a depth prepass without MSAA: what that camera does not see does not
  collide. In the editor the viewport is that view. See `docs/vfx.md`.
- One Vector Field and one Mesh Surface per effect.
- Ribbons join particles in birth order; bursts are not split into strands.
- Changing the stack compiles a shader (a few hundred ms in debug builds):
  live, switch values, not modules.

## Phase 6 decisions: Gaussian splatting

Phase 6, part B, was implemented on 2026-12-09 (branch
`claude/live-phase6-splatting-dcb1c4`) while the user was away; anything
here can be revisited. Details, use and limits in `docs/splatting.md`.

- **Our own renderer, not `bevy_gaussian_splatting`**: the crate has no
  `.spz`, sorts each cloud on its own (clouds that cross blend wrong), needs
  a marker on every camera and knows nothing of Patina; the comparison is in
  `docs/splatting.md`. Ours lives in `oxide_render::splat`, next to the
  particles, and draws in every 3D camera: editor viewport, Play, outputs,
  projectors and thumbnails.
- **One import format**: `.ply` and `.spz` become `<file>.oxsplat` in the
  import (`oxide_import::splat`, cached by hash and settings like textures):
  32 bytes a splat plus 3–45 half floats of spherical harmonics, in Morton
  order. The game never parses a PLY. Settings per asset: up axis (Y down by
  default for `.ply`, as 3DGS training writes them) and SH bands kept.
- **One sort per view for every cloud**: projection per cloud, then a 16-bit
  counting sort of all the visible splats of the view, then one draw. A show
  with several clouds crossing each other blends right, and the cost grows
  with the visible splats, not with the number of clouds.
- **Depth**: drawn after Bevy's transparent pass with a depth test against
  Bevy's depth buffer, which Facet resolves into: meshes and Facet geometry
  hide the splats behind them, in forward and deferred. Splats do not write
  depth.
- **Patina**: `lighting` 0..1 mixes the captured colour with the colour lit
  by Patina's radiance cache, sampled along the thinnest axis of each splat.
  Off by default: a capture already has its light baked in.
- **Live destinations**: every field of `GaussianSplat` is a destination
  with the generic selector, `Entity("Flowers").GaussianSplat.size`,
  `.opacity`, `.tint`, `.intensity`, `.lighting`, `.deform.noise`,
  `.deform.explode`, `.deform.twist`, `.deform.dissolve`. No dedicated
  `Splat("…")` selector: the generic one reads as well and needs no Tarsia
  change.
- **Editor**: Content Browser kind with its filter, icon and thumbnail;
  *Add › Gaussian Splat*; drag and drop, *Add to Level*, `content.spawn`;
  Import Settings; Outliner icon; picking and the selection box use the bulk
  of the cloud (2nd–98th percentile of the centres), so floaters do not make
  it huge. Control API: `splat.list`, `content.settings axes=…
  max_sh_degree=…`, `entity.create kind=gaussian_splat`.

### Sample in live_demo

`games/live_demo/Content/splats/flowers.spz`: "3D gaussian model of a
bouquet of flowers" by Jean-Eudes Marvie (CC BY 4.0, attribution and changes
in `flowers.LICENSE.md` next to it), cut from 562 974 to the 100 000 most
visible Gaussians with one SH band, 2.2 MB. The level
`levels/garden.scn.ron` holds it as the entity "Flowers" and runs only the
`Garden` patch of `live/garden.ox`: size on the kick, `deform.explode` on
every hit, `deform.noise` with the hats, intensity with the mids, a tint that
drifts with the hue, one turn every 32 beats.

Tried in the editor on 2026-12-09: import on opening the project, thumbnail,
Splats filter, asset document with Import Settings (a change of SH bands
reimports and the level follows), *Add › Gaussian Splat*, `content.spawn`,
picking and the selection box, the level saved and opened again, Play with
the six binds active and the cloud moving with the music, the state back
after Stop. The profiler in the editor's Play showed project 0.03 ms, sort
0.35 ms and draw 0.66 ms; why the sort costs more there than in the example
was not looked into.

### GPU cost

Measured on 2026-12-09 with `cargo run -p oxide_render --release --example
splat_demo -- <file> --measure 1920x1080 [--distance 1.0]`: RTX 4080,
Vulkan, 1920×1080, the camera turning around the cloud, average of about
2300 frames of the profiler spans. "Framed": the bulk of the cloud fills
about half the height of the image; "close": it fills the screen.

| Cloud | Splats | SH | Project | Sort | Draw | Total |
|---|---|---|---|---|---|---|
| `splats/flowers.spz` (live_demo), framed | 100 000 | 1 | 0.02 ms | 0.14 ms | 0.48 ms | **0.64 ms** |
| same, close | 100 000 | 1 | 0.02 ms | 0.13 ms | 1.48 ms | **1.63 ms** |
| `flowers_1.ply` (full model), framed | 562 974 | 3 | 0.16 ms | 0.16 ms | 0.82 ms | **1.15 ms** |
| same, close | 562 974 | 3 | 0.15 ms | 0.16 ms | 2.52 ms | **2.83 ms** |

The sort costs about the same for any count (65 536 keys to clear and scan);
the draw is fill rate, so it grows with how much of the screen the cloud
covers and how many splats overlap there.

### Known limits

- Splats are not in the depth buffer: no shadows from or onto them, no SSAO
  or depth of field on them; height fog does not cover them.
- 16-bit depth keys: two splats within about 0.03 % of each other's depth
  can swap order.
- Patina lights splats only where the radiance cache has probes (near
  visible opaque surfaces).
- No SuperSplat compressed PLY and no `.splat` files.

## Track analysis

Effects follow the structure of the music (build-up, drop, break), not only
its beats. Every track is analysed **offline at import**, with classic DSP
and no machine learning (crate `oxide_beat`, about a second for a 3-minute
track):

| Step | How |
|---|---|
| Spectrum | STFT, 46 ms Hann window, 10 ms hop, 40 log bands; the window is centred a bit early so onsets are not late |
| Onset envelope | spectral flux of log magnitudes, minus a 1 s moving average, normalised |
| Tempo | autocorrelation of the envelope in 60–200 BPM, plus half of it at twice the lag (octave errors), times a log-normal prior at 120 BPM |
| Beat grid | dynamic programming beat tracking (Ellis 2007), then a straight grid fitted on the beats; a whole tempo within 0.05 BPM wins |
| Downbeats | per phase of the bar: kicks, changes of loudness and of the low band between 4-beat windows, chord changes (chroma) |
| Energy | loudness per beat, 0..1 over the loudest part of the track |
| Sections | per bar: "full" bars (loud and with the bass) in runs of 4+ are **drops**; the last 4/8/16 bars of the quiet part before a drop with the most rising tension (highs, noise, onsets) are the **build-up**; the start is the **intro** (split by a **break** where the bass leaves), the quiet middle a **break**, after the last drop the **outro** |

The result is `<track>.oxbeat` (RON) next to the track:

```ron
(version: 1, source_hash: "…", duration: 206.72,
 detected: (grid: (bpm: 128.0, first_beat: 0.153, downbeat: 2, beats_per_bar: 4),
            tempo_confidence: 1.0, downbeat_confidence: 0.31,
            energy: [ … one value per beat … ],
            sections: [(bar: 0, kind: Intro), (bar: 8, kind: Build), (bar: 16, kind: Drop), …]),
 manual: (sections: Some([ … ])))
```

- The import re-runs the analysis when the track changes (hash of its
  bytes) or the format version does; `oxide import --force` always. The
  **`manual` block survives**: tempo, first beat, downbeat and sections
  corrected by hand win over the detected ones.
- Bars count from the **first downbeat**; sections start on bars.
- `oxide track analyze|show|edit <track>` from a terminal; `track.analysis`,
  `track.analyze` and `track.edit` from the control API (the editor runs
  them on the files, then reimports).
- The **Track Timeline** panel of the editor draws the waveform with the
  beat and bar grid and the sections, like the deck of a DJ program:
  dragging a section marker (on bars) saves it in `manual`.

At runtime:

- The clip loader reads `<track>.oxbeat` with the track; the file is also
  an asset of its own, so a correction in the editor reaches the running
  game.
- The **music player** takes tempo, grid and downbeats from the analysis:
  started now, the clock jumps so that the track's first downbeat is bar 0
  (the lead-in is negative); queued on the next bar or beat, the audio starts
  its lead-in early so that the first downbeat lands on that bar. Each loop
  starts on a new bar. `MusicPlay.bpm` overrides only the tempo.
- `MusicStructure` (a resource, updated in `PreUpdate` after the clock) holds
  where the music is; Tarsia reads it as `track.*`, in signals and in states:

| Function | Value |
|---|---|
| `track.section()` | kind of the current section: Intro 0, Build 1, Drop 2, Break 3, Outro 4; −1 without an analysed track |
| `track.is(kind)` | 1 while the section is `Intro`, `Build`, `Drop`, `Break` or `Outro` |
| `track.section_index()` | index of the section in the track, from 0 |
| `track.progress()` | 0..1 through the section |
| `track.beats_to_next()`, `track.seconds_to_next()` | to the next section |
| `track.beats_to_drop()`, `track.seconds_to_drop()` | to the start of the next drop; 9999 when none comes |
| `track.drop_ramp(beats)` | 0 → 1 over the last `beats` (16 by default) before the next drop |
| `track.on_drop()`, `track.on_section()` | 1 on the frame a drop (a section) starts |
| `track.energy()` | loudness of the track around now, 0..1 |
| `track.beats()`, `track.bar()` | position from the first downbeat |
| `track.playing()` | 1 while an analysed track plays |

- `LevelMusic` (a component saved in the level: track, fade, looping,
  volume) starts its track when the level runs (in the editor, at Play),
  crossfading from what plays; the same track goes on.
- `oxide editor live.state` shows the structure in `music.current`.

In `games/live_demo`, `levels/night_away.scn.ron` and
`levels/prologue.scn.ron` are choreographed this way (`live/edm.ox`) on
"Dance the Night Away II" by JMHBM (Beat Mekanik) and "Electro Prologue" by
tcarisland, both CC BY 4.0 (`Content/audio/*.LICENSE.md`).

## Da decidere

- Licenza dell'engine (e quindi Ableton Link).
- Template di progetto "Live" (palco di esempio, una patch, un brano di
  prova) e preset di layout dell'editor.

## Fuori dallo scopo

- Nodi per la logica (if, cicli, stati): restano testo Tarsia.
- Un sequencer o una DAW dentro l'engine: il clock si sincronizza con quelli
  esterni.
- Controllo di macchine di scena (motori, effetti pirotecnici).
