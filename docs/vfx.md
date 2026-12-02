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

- **Nell'editor**: *Add › Particle Effect* (o *+ Particle Effect* nel pannello Particles) crea un effetto con la definizione nel componente; *Save as Asset* la scrive in `Content/effects/<nome>.oxfx` e collega l'effetto al file.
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

## Nell'editor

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
- Si disegnano in tutte le viste 3D, compresi i bake delle probe; i `RenderLayers` non si applicano.
- Niente collisioni, ribbon/trail o moduli arbitrari: per quelli vedi `bevy_hanabi` sopra.
- Un effetto appena salvato con *Save as Asset* finisce nella cache del progetto solo dopo l'import dell'editor: fino ad allora l'`AssetServer` scrive nel log `Path not found` e l'effetto usa la sua definizione, poi il file viene caricato.

## Misure da rifare

Le misure finora sono di build debug con la macchina carica (altre sessioni in compilazione): l'editor sul template passa da circa 48 a 14–25 FPS durante gli screenshot, lo stesso che succede senza particelle. Da rifare in release a macchina scarica: costo della simulazione e del disegno per 1 000, 10 000 e 100 000 particelle, additive e alpha, con e senza soft particles.
