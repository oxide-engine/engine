# Console variables: piano

Stato: piano concluso, fasi 1–6 fatte (2026-12-07); uso e API in
[console-variables.md](console-variables.md).

## Cosa sono e cosa non sono

Una console variable (cvar) è un valore del **motore o della macchina** con un
nome stabile (`r.patina.trace_distance_scale`), leggibile e modificabile da
riga di comando, da file, dalla control API e da una console nell'editor.

Non diventano cvar:

- `RenderSettings` e gli altri componenti della scena: sono contenuto, decisi
  dall'artista, salvati nel livello;
- le preferenze dell'editor (tema, lingua, layout): restano in
  `preferences.rs`;
- le impostazioni di import degli asset.

Diventano cvar: budget e qualità di Facet e Patina, interruttori di debug,
formati interni, risoluzione interna, backend audio, tutto ciò che oggi sta in
variabili d'ambiente (`PATINA_MESHES`, `OXIDE_AUDIO`) o richiede di
ricompilare.

## Architettura

### Dove vivono

Le cvar vivono nel **processo del gioco** (Bevy), dove stanno i sistemi che le
leggono. L'editor non ne tiene una copia: le chiede al gioco via BRP, come fa
già per i componenti.

Nuovo crate piccolo `crates/oxide_cvar` (dipende solo da `bevy_ecs`,
`bevy_reflect`, `bevy_app`), così `oxide_render`, `oxide_audio`,
`oxide_physics` possono registrare le proprie senza dipendere da
`oxide_runtime`.

### Dichiarazione: risorse riflesse

Niente macro nuove né variabili globali: una cvar è un **campo di una
`Resource` riflessa**, registrata con un prefisso.

```rust
// oxide_render/src/patina/settings.rs (esiste già con Reflect)
app.register_cvars::<PatinaSettings>("r.patina");
// → r.patina.trace_distance_scale, r.patina.radiance_cache, …
```

- Il nome è `prefisso.campo` in snake_case; le struct annidate aggiungono un
  livello (`r.patina.quality.probes`).
- La descrizione è un attributo esplicito, in inglese come la UI:
  `#[reflect(@CvarHelp("…"))]`. Niente commenti `///`: la feature
  `reflect_documentation` ricompilerebbe tutto Bevy in ogni build-dir (deciso
  il 2026-12-07; si può ripensare al prossimo aggiornamento di Bevy).
- Le opzioni per campo sono attributi personalizzati di reflect:
  - `#[reflect(@CvarRange(0.0..=4.0))]` limiti, con clamp e avviso;
  - `#[reflect(@CvarFlags::DEV)]` solo sviluppo: rifiutata nel gioco
    pacchettizzato (configurazione `shipping`);
  - `#[reflect(@CvarFlags::READ_ONLY)]` solo lettura (statistiche, capacità
    della GPU);
  - `#[reflect(@CvarFlags::RESTART)]` letta solo all'avvio: si può impostare,
    ma vale al prossimo avvio (e l'editor lo dice);
  - `#[reflect(@CvarFlags::GAMEPLAY)]` tocca la simulazione: dopo l'avvio un
    cambio vale dall'inizio del prossimo tick fisso;
  - `#[reflect(@CvarSkip)]` esclude un campo.
- I valori si scrivono attraverso `ReflectResource`: cambia la risorsa, scatta
  il change detection, `ExtractResource` la porta nel render world. I sistemi
  esistenti non cambiano.

### Valori e priorità (chi vince)

Ogni cvar ricorda **da dove viene** il suo valore, come il "set by" di Unreal.
Una sorgente non può scavalcare una di priorità più alta.

| Priorità | Sorgente | Dove |
|---|---|---|
| 1 (bassa) | default | `Default` della risorsa |
| 2 | progetto | sezione `[cvars]` del file di progetto (`.oxideprj`) |
| 3 | scalabilità | preset dei gruppi di qualità (fase 5) |
| 4 | utente | `Saved/cvars.toml`, locale alla macchina, escluso da git (`.gitignore` di `oxide new`) |
| 5 | riga di comando | `--set r.patina.radiance_cache=0` (anche ripetuto) |
| 6 (alta) | runtime | console, control API, BRP |

`cvar.reset` riporta una variabile al valore della sorgente sotto quella
runtime.

### Conversione dei valori

Da testo a valore via reflect, con gli stessi tipi di oggi: `bool`
(`0/1/true/false/on/off`), interi, float, enum per nome della variante (senza
distinzione di maiuscole), `String`. Un valore non valido non cambia nulla e
restituisce un errore che elenca i valori ammessi.

## Interfacce

1. **BRP nel gioco**: `oxide/cvar.list` (con filtro per prefisso, valore,
   default, sorgente, descrizione, flag), `oxide/cvar.get`, `oxide/cvar.set`,
   `oxide/cvar.reset`.
2. **Control API dell'editor**: `cvar.list`, `cvar.get`, `cvar.set`,
   `cvar.reset`, che inoltrano al gioco. Dalla CLI funziona subito con la
   forma esistente:
   `oxide editor cvar.set name=r.patina.radiance_cache value=0`.
   Si alza `CONTROL_VERSION` e si aggiorna `editor.help`.
3. **Avvio del gioco**: `LaunchArgs` impara `--set nome=valore`. Le variabili
   impostate a runtime dall'editor sopravvivono a `game.restart` e al hot
   restart: l'editor le ripassa all'avvio come riga di comando.
4. **Console nell'editor** (UI in inglese con i18n): riga di comando in fondo
   al drawer dell'Output Log, autocompletamento sui nomi, descrizione e
   valore corrente nel suggerimento, cronologia, `?` dopo un nome per l'aiuto.
   Un pannello "Console Variables" con ricerca, valori modificati evidenziati e
   reset, per chi non vuole scrivere.

## Cosa si migra

- `PatinaSettings` e `PatinaQuality` → `r.patina.*` (i commenti citano già i
  nomi Unreal corrispondenti, `gi.TraceDistanceScale` ecc.: restano nella
  descrizione).
- Budget e streaming di Facet → `r.facet.*`.
- `PATINA_MESHES` → `r.patina.debug_meshes` (flag `DEV`).
- `OXIDE_AUDIO` → `audio.backend` (flag `RESTART`).
- Risoluzione interna di `view_resolution` → `r.screen_percentage`.
- Le variabili d'ambiente restano lette per un po' come sorgente "riga di
  comando", con un avviso nel log.

## Fasi

Ogni fase si chiude con build e test verdi; i sistemi Bevy nuovi hanno il loro
test di `initialize`.

1. **Nucleo** (`oxide_cvar`): registro, `register_cvars`, attributi,
   conversione dei valori, sorgenti e priorità. Test unitari su nomi,
   conversioni, clamp, priorità, reset.
2. **Interfacce**: metodi BRP, metodi della control API, `--set` in
   `LaunchArgs`, `[cvars]` nel file di progetto, `Saved/cvars.toml`. Prova dal vivo
   con la CLI su un editor con porta propria.
3. **Migrazione**: Patina, Facet, audio, risoluzione interna, variabili
   d'ambiente. Documentazione in `docs/console-variables.md` con la lista
   generata da `cvar.list`.
4. **Console nell'editor**: riga nell'Output Log e pannello Console Variables.
   Prova con splash e Project Browser.
5. **Scalabilità**: gruppi `sg.shadows`, `sg.effects`, `sg.volumetrics`,
   `sg.gi` e `sg.overall` con livelli Low/Medium/High/Epic che impostano le
   `r.*` con priorità "scalabilità"; Epic sono i default. Fuori da `sg.gi`:
   `r.patina.radiance_cache`, `lighting_data_format`,
   `cached_lighting_pre_exposure_ev`, `hardware_ray_tracing` (non sono livelli
   di qualità). Nel pannello, gruppo Scalability in cima.
6. **Comandi**: registro separato in `oxide_cvar` (`add_console_command`,
   `register_command`, `run_console_line`), stessa riga di console con
   completamento misto e `help`; nel gioco `stat fps|unit|gpu|none`,
   `screenshot`, `cvars`, `quit`; BRP `oxide.command.run`/`list`, control API
   `console.run`. `recompile_shaders` resta da fare quando servirà.

## Nomi

Prefissi alla Unreal, tutto minuscolo con i punti e i campi in snake_case:
`r.` rendering, `p.` fisica, `a.` audio, `ui.` interfaccia, `tarsia.`
linguaggio, `sg.` gruppi di qualità.

## Tarsia

- I `system` di Tarsia (World Settings) sono contenuto della scena, come
  `RenderSettings`: non diventano console variables.
- Il registro lavora con `CvarAccess` (leggi/scrivi per nome da testo), non
  solo con la reflection di Rust: il `TarsiaRegistry`, i cui tipi non hanno
  `TypeId`, potrà fornire la sua implementazione (per esempio con
  `@cvar("game.waves.rest_time")` nei `.ox`).
- Le variabili che toccano il gameplay hanno `GAMEPLAY`: valgono dall'inizio
  del prossimo tick fisso e vanno registrate nel ring-buffer del Time-Travel.
- Capability: gli script del gioco base leggono le console variables con una
  `#[tarsia_fn]`; le mod al massimo una lista consentita (`sg.*`). Le `DEV`
  restano escluse dagli script.
- Candidate: `tarsia.instruction_budget`, `tarsia.time_travel`,
  `tarsia.time_travel_ticks`. Decide chi sviluppa Tarsia.

## Prima delle `r.*` vere

Va deciso con la sessione che coordina il rendering se le `RenderSettings`
(componente per scena o camera) diventano console variables o restano
componenti con le console variables come override globale. Proposta: console
variables per qualità e scalabilità (passi, risoluzioni, debug), `RenderSettings`
per l'aspetto della scena.

## Decisioni (prima domande aperte)

- **Variabili `DEV` nel gioco pacchettizzato**: rifiutate nelle build
  Shipping, permesse nelle Development. Nessuna opzione di avvio.
- **Comandi** (`stat fps`, `recompile_shaders`, `screenshot`): stessa console,
  registro separato; fatto nella fase 6.
