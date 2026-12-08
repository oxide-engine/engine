# Live: visual, musica e palco

Stato: **design** (2026-12-06, rivisto il 2026-12-08). Del modulo esiste solo
la sintassi delle patch in Tarsia (`patch`/`signal`/`bind`/`@node`: parser e
controllo dei tipi, niente esecuzione); il resto non è cominciato. Priorità
bassa: per ora conta che i lavori già in coda preparino il terreno (vedi
[Cosa chiedere ai lavori in coda](#cosa-chiedere-ai-lavori-in-coda)).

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
| `audio`, `midi`, `osc`, `clock`, `lfo`, `Light("...")`, `Material("...")` | **mancano nello schema**: oggi il checker non li riconosce e non dà errori (tipo sconosciuto), quindi non aiuta neanche con completamento e controlli |
| Purezza di `signal` e `bind` (niente `wait`, `send`, `spawn`, chiamate a task) | **non controllata**: va aggiunta come errore del checker |
| Cosa può stare in una patch | oggi qualsiasi membro (anche stati e task): la logica dentro una patch è ammessa, ma il grafo la mostra come blocco chiuso |
| Compilazione in bytecode ed esecuzione | **mancano**: è il "runtime dei grafi Live" nei prossimi passi di Tarsia |

Libreria minima di partenza:

| Famiglia | Funzioni |
|---|---|
| Generatori | `lfo(shape, period)` (sine, triangle, saw, square, random), `noise`, `ramp`, `const` |
| Tempo | `clock.beats()`, `clock.bar()`, `clock.phase(division)`, `time()` |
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
   oscilloscopi sui fili.
3. **Palco virtuale**: fixture DMX con Art-Net/sACN in ingresso e in uscita,
   proiettori e schermi virtuali, laser simulati (senza uscita reale).
4. **Uscite**: più finestre, warp e blend, Spout, modalità spettacolo,
   registrazione.
5. **Ingressi in più**: line-in, MIDI clock (Ableton Link dopo la licenza).
6. **Particelle a moduli** e **Gaussian splatting**, in fila col rendering.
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

## Da decidere

- Licenza dell'engine (e quindi Ableton Link).
- Template di progetto "Live" (palco di esempio, una patch, un brano di
  prova) e preset di layout dell'editor.

## Fuori dallo scopo

- Nodi per la logica (if, cicli, stati): restano testo Tarsia.
- Un sequencer o una DAW dentro l'engine: il clock si sincronizza con quelli
  esterni.
- Controllo di macchine di scena (motori, effetti pirotecnici).
