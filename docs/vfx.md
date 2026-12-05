# VFX: particelle GPU

## Scelta: sistema nostro in `oxide_render`, non `bevy_hanabi`

Valutato `bevy_hanabi` 0.20.0 (l'ultima, per Bevy 0.20) contro un sistema nostro in compute WESL.

| | `bevy_hanabi` 0.20 | Sistema nostro |
|---|---|---|
| Compatibilità con Bevy 0.20.1 | sì | sì (stesso codice del renderer) |
| Simulazione | GPU, molto ottimizzata (dispatch indiretti, batching, ordinamento) | GPU: una dispatch e un draw per emettitore |
| Moduli richiesti (spawn, forma, velocità, forze, colore e dimensione nel tempo, lifetime, flipbook, blend) | tutti, e molti di più | tutti, a parametri fissi |
| **Soft particles** | **no**: gli shader generati non leggono la profondità | sì, dalla depth del prepass (che contiene anche Facet) |
| Formato dell'effetto | grafo di espressioni (`EffectAsset`), RON verboso e legato alla versione | `.oxfx` RON a campi fissi, lo stesso che modifica l'editor |
| Modifiche dal vivo | cambiare struttura ricompila gli shader dell'effetto | solo uniform: niente ricompilazione |
| Deferred, Facet, Patina | fasi di Bevy (Transparent3d): funziona sopra la luce, niente aggancio a Patina | passata dopo il trasparente, profondità di Bevy e Facet; luce emessa come `PointLight`, che Patina legge |
| Manutenzione | ~45 000 righe esterne; ogni versione di Bevy aspetta la sua release | ~1 500 righe nostre, aggiornate insieme al renderer (Bevy è già fissato a `=0.20.1`) |

Il sistema nostro copre ciò che serve, aggiunge le soft particles e si integra con il resto del renderer senza strati di traduzione. `bevy_hanabi` resta l'alternativa se servissero effetti molto più ricchi: grafi di moduli arbitrari, ribbon/trail, collisioni con la profondità.

![Fuoco, fumo e scintille su una sfera Facet (`cargo run -p oxide_render --example vfx_demo`)](rendering/vfx-demo.png)

## Uso

- **L'editor degli effetti**: doppio click su un `.oxfx` nel Content Browser (vedi sotto).
- **Nella scena**: *Add › Particle Effect* (o *+ Particle Effect* nel pannello Particles) crea un effetto con la definizione nel componente; *Save as Asset* la scrive in `Content/effects/<nome>.oxfx` e collega l'effetto al file.
- **Nel codice**: `ParticleEffect { effect: "effects/fire.oxfx".into(), ..default() }` su un'entità con `Transform`.
- **Il template** di `oxide new` ha un falò (`Campfire`) con `effects/fire.oxfx` (fuoco additivo con luce), `effects/smoke.oxfx` (fumo trasparente con soft particles) ed `effects/sparks.oxfx` (scintille a raffica, allungate, con gravità).

## Il componente e l'asset

`ParticleEffect` (`crates/oxide_render/src/vfx/mod.rs`), salvato nella scena:
- `effect`: file `.oxfx` del Content; vuoto = effetto "inline";
- `playing`: se emette particelle nuove;
- `definition` (`EffectDef`): con un file è il suo specchio, inline è l'effetto stesso.

Un `.oxfx` è il RON di un `EffectDef`; i campi mancanti prendono il default. I campi sono quelli del pannello:

| Gruppo | Campi |
|---|---|
| Emissione | `capacity` (particelle vive al più), `spawn_rate` (al secondo), `burst_count` e `burst_interval` (0 = una raffica all'avvio) |
| Emettitore | `shape` (`Point`, `Sphere`, `Hemisphere`, `Cone`, `Box`), `shape_radius`, `cone_angle`, `box_size`, `direction` |
| Moto | `speed` (min, max), `lifetime` (min, max), `gravity`, `drag`, `turbulence`, `spin` (gradi al secondo, min e max) |
| Aspetto | `color_start`, `color_mid`, `color_end`, `color_mid_time`, `intensity` (HDR), `size_start`, `size_end`, `size_random`, `stretch` (allungamento lungo la velocità) |
| Texture | `texture` (Content; vuota = disco morbido), `flipbook_columns`, `flipbook_rows`, `flipbook_fps` (0 = fotogrammi lungo la vita) |
| Fusione | `blend` (`Additive`, `Alpha`), `soft_distance` (0 = niente soft particles) |
| Luce | `light`: `enabled`, `color`, `intensity` (lumen), `range`, `flicker`, `shadows` |

I `.oxfx` del Content sono asset di tipo *Effect* (filtro "Effects" nel Content Browser), copiati all'import.

**Modifiche dal vivo e file.**
- Un campo cambiato dall'editor (pannello Particles o `entity.set_field`) cambia subito l'effetto. Se l'effetto viene da un file, il gioco lo riscrive (`oxide_runtime::render::write_back_effects`) e aggiorna l'asset in memoria: gli altri effetti che usano lo stesso file cambiano insieme.
- Un file cambiato fuori dall'editor (hot reload) arriva con il reimport: la definizione dei componenti lo segue (`sync_from_files`). L'import e la ricarica dopo una scrittura del gioco trovano la stessa definizione e non cambiano nulla.

## Simulazione e disegno

(`crates/oxide_render/src/vfx/render.rs`, `particles.wesl`)
- **Buffer ad anello.** Ogni emettitore ha un buffer di `capacity` particelle (48 byte l'una). A ogni frame la CPU calcola quante ne nascono (spawn rate con accumulo, raffiche) e da quale cella; le nuove prendono le celle successive dell'anello. Se `capacity` è minore delle particelle vive a regime, le più vecchie vengono rimpiazzate prima del tempo: il test dei file del template lo controlla.
- **Simulazione.** Una dispatch compute per emettitore, una volta per frame (nella prima vista): nascita (forma, cono, velocità, vita, rotazione, scala casuali da un hash), poi gravità, turbolenza, attrito, età.
- **Disegno.** Dopo la passata trasparente di ogni vista 3D, un draw di `capacity` quad orientati alla camera (le morte collassano). Si disegna sopra la luce nel target HDR, con il test della profondità della scena (Bevy e Facet) e senza scriverla.
  - Colore e dimensione si interpolano lungo la vita; `stretch` allunga il quad lungo la velocità vista dalla camera.
  - Il flipbook sceglie la cella della texture.
- **Soft particles.** Nelle viste con depth prepass (tutte quelle deferred) la particella sfuma entro `soft_distance` dalla superficie dietro di lei, Facet compreso. Con MSAA le soft particles sono spente.
- **Tempo.** Il tempo reale: nell'editor le particelle si muovono anche con la simulazione in pausa, come l'anteprima di Unreal.
- **Luce emessa.** Una `PointLight` interna figlia dell'effetto (nascosta all'Outliner, non salvata), con un tremolio di tre sinusoidi. Patina la illumina come le altre luci.

## L'editor degli effetti

Un `.oxfx` si apre in un documento suo (`crates/oxide_editor/src/effect/`): l'anteprima a sinistra, i moduli a destra.

**Anteprima.** La rende il gioco fuori schermo (`oxide.vfx.preview`, `oxide_render::vfx::preview`) e arriva in memoria condivisa. Ogni documento ha il suo studio, su un render layer proprio e con un suo orologio: pausa, velocità e viewport non si toccano. Si orbita trascinando, si sposta con il tasto destro (o Maiusc), si ingrandisce con la rotella. Restart, Pause, Loop, velocità da 0,1× a 2×, griglia del pavimento, Reset View (inquadra le traiettorie dell'effetto) e il numero di particelle vive, contate sulla GPU.

**Moduli**, in ordine di vita della particella: Emission, Emitter Shape, Motion, Color over Life, Size over Life, Texture & Flipbook, Blending, Light. Sono una tabella in `modules.rs`: un campo nuovo è una riga, e un test controlla che ci siano tutti. I campi che non contano con i valori di adesso (il raggio di un punto) non si vedono. Gli slider sono campi con la barra, come in Unreal: si trascinano (la barra segue il mouse, Shift per il passo fine), un clic scrive il numero, e scrivendo si va oltre la fine della barra fino ai limiti del campo; lo Spread, in gradi, ha il quadrante. Le modifiche si vedono subito nell'anteprima; gli effetti della scena si aggiornano salvando. *Edit as Text* mostra il RON; un testo non valido non si può salvare dai moduli, e l'anteprima resta all'ultimo valido.

**I file.** L'editor non usa Bevy: legge e scrive `.oxfx` con `oxide_render::effect_model`, che ha gli stessi campi di `EffectDef` (lo controlla un test). Salvando dai moduli restano i commenti in testa al file, non quelli fra i campi.

### Moduli a pila, non un grafo

Il sistema ha parametri fissi: una particella fa sempre gli stessi passi, nello stesso ordine, e una modifica cambia solo degli uniform. Un grafo avrebbe un nodo per modulo e un solo modo di collegarli: più lavoro per chi lo usa, nessun effetto in più. Anche Niagara usa una pila, e tiene il grafo per scrivere i moduli.

Un grafo avrebbe senso con:
- moduli arbitrari, cioè uno shader di simulazione generato per effetto (come fa già `material_graph` per i materiali);
- attributi per particella scelti dall'utente, da leggere e scrivere fra moduli;
- eventi (nascita, morte, collisione) che fanno partire altri emettitori;
- più emettitori in un effetto, con ribbon e mesh oltre ai quad.

Il primo passo utile prima di un grafo sarebbero più emettitori nello stesso `.oxfx`: oggi il falò del template ne usa tre, in tre entità.

### Control API

Versione 20. Ogni metodo apre il documento se serve e, tranne `list` e `text`, risponde con lo stato: campi, modifiche non salvate, anteprima.

| Metodo | Parametri |
|---|---|
| `effect.list` | — |
| `effect.state`, `effect.undo`, `effect.redo`, `effect.save`, `effect.revert` | `{ "path" }` |
| `effect.set` | `{ "path", "field", "value" }`: un campo di `EffectDef`, per la luce `light.range` e simili |
| `effect.preview` | `{ "path", "restart"?, "paused"?, "speed"?, "looping"?, "floor"?, "yaw"?, "pitch"?, "distance"?, "reset"? }` |
| `effect.text` | `{ "path", "text"?, "edit"? }`: legge o sostituisce il RON; `edit` mostra il testo o i moduli |

## Gli effetti della scena

![Il falò del template nell'editor, con il pannello Particles](rendering/vfx-editor.png)

**Pannello Particles** (scheda accanto a Details):
- l'elenco degli effetti della scena (file o *inline*, ▶ se emettono): cliccando se ne sceglie uno, che diventa anche la selezione;
- sotto, l'inspector di `ParticleEffect`;
- *+ Particle Effect*, *⟲ Restart*, *Save as Asset*.

**Control API** (versione 6):

| Metodo | Parametri | Risposta |
|---|---|---|
| `vfx.list` | — | `[{ entity, name, effect, playing }]` |
| `vfx.restart` | `{ "entity" }` | |
| `vfx.save` | `{ "entity", "path"? }` | `{ path, file }` |
| `entity.create` | `{ "kind": "particle_effect" }` | |
| `panel.show` | `"particles"` | |

I valori si cambiano con `entity.set_field component=oxide_render::vfx::ParticleEffect path=.definition.<campo>`.

## Limiti

- Le particelle `Alpha` non sono ordinate per profondità: con molte sovrapposizioni dello stesso emettitore l'ordine può vedersi. Le `Additive` non hanno il problema.
- Particelle non illuminate: colore e intensità sono quelli dell'effetto.
- Si disegnano in tutte le viste 3D con un render layer in comune, compresi i bake delle probe.
- Niente collisioni, ribbon/trail o moduli arbitrari: per quelli vedi `bevy_hanabi` sopra.
- Un effetto appena salvato con *Save as Asset* finisce nella cache del progetto solo dopo l'import dell'editor: fino ad allora l'`AssetServer` scrive nel log `Path not found` e l'effetto usa la sua definizione, poi il file viene caricato.

## Misure da rifare

Le misure finora sono di build debug con la macchina carica (altre sessioni in compilazione): l'editor sul template passa da circa 48 a 14–25 FPS durante gli screenshot, lo stesso che succede senza particelle. Da rifare in release a macchina scarica: costo della simulazione e del disegno per 1 000, 10 000 e 100 000 particelle, additive e alpha, con e senza soft particles.
