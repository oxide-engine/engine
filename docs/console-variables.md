# Console variables (`oxide_cvar`)

Una console variable è un valore del **motore o della macchina** con un nome
stabile, per esempio `r.patina.radiance_cache`. Si imposta da file, riga di
comando, console e control API. I dati della scena (`RenderSettings`, i
`system` di Tarsia) non sono console variables. Il piano e le fasi sono in
[console-variables-plan.md](console-variables-plan.md).

Stato: **fase 6, piano concluso**. Il gioco ha il registro, legge file e riga di comando, e
risponde via BRP e control API. Registra la scalabilità del rendering (`r.*`),
la GI di Patina (`r.patina.*`) e Tarsia (`tarsia.*`). Nell'editor ci sono la
riga di console in fondo all'Output Log e il pannello Console Variables; i
livelli di qualità `sg.*` impostano insieme le `r.*`; la stessa console esegue
i comandi (`stat fps`, `screenshot`, `help`).

## Elenco

Scalabilità del rendering (`RenderScalability`, `oxide_render::scalability`).
Sono tetti: abbassano il costo, non cambiano l'aspetto scelto nelle
`RenderSettings` della scena, e a default non tolgono niente. Con i limiti di
qualità della vista dell'editor vale sempre il più basso.

| Nome | Default | Cosa limita |
|---|---|---|
| `r.clouds.max_steps` | 256 | passi delle nuvole volumetriche (8–256) |
| `r.clouds.shadows` | 1 | ombre delle nuvole a terra; 0 non fa girare il pass |
| `r.clouds.max_distance` | 0 | distanza massima delle nuvole in metri, 0 senza limite (con pochi passi evita le bande all'orizzonte) |
| `r.height_fog.max_steps` | 128 | passi della nebbia d'altezza (4–128) |
| `r.ssr.enabled` | 1 | 0 spegne i riflessi in screen space su tutte le camere |
| `r.contact_shadows.enabled` | 1 | 0 spegne le contact shadows |
| `r.motion_blur.max_samples` | 32 | campioni per lato del motion blur; 0 lo spegne |
| `r.ssao.max_quality` | `Ultra` | qualità più alta dell'SSAO (`Low`, `Medium`, `High`, `Ultra`) |
| `r.shadows.directional_map_size` | 2048 | lato della shadow map delle luci direzionali, arrotondato a una potenza di due |
| `r.shadows.point_map_size` | 1024 | lato della shadow map di luci puntiformi e spot, potenza di due |
| `r.patina.max_quality` | `Epic` | qualità più alta della GI di Patina (`Low`, `Medium`, `High`, `Epic`) |

Le dimensioni delle shadow map si danno con queste variabili, non inserendo
`DirectionalLightShadowMap` o `PointLightShadowMap` nel gioco: il sistema
delle variabili le riscrive quando cambiano.

GI di Patina (`PatinaSettings`): `r.patina.cached_lighting_pre_exposure_ev`,
`r.patina.hardware_ray_tracing`, `r.patina.lighting_data_format`,
`r.patina.radiance_cache`, `r.patina.trace_distance_scale`.

Tarsia: `tarsia.instruction_budget`, `tarsia.time_travel`,
`tarsia.time_travel_ticks` (vedi [tarsia.md](tarsia.md)).

L'elenco completo e aggiornato del gioco che gira: `oxide editor cvar.list`.

## Livelli di qualità (`sg.*`)

Gruppi di scalabilità come in another engine (`oxide_render::scalability_groups`).
Ogni gruppo ha un livello `Low`, `Medium`, `High`, `Epic` (anche `0`–`3`) e
scrive le sue `r.*` con sorgente "scalabilità" (nel pannello: Quality).

| Gruppo | Variabili |
|---|---|
| `sg.overall` | imposta tutti i gruppi qui sotto |
| `sg.shadows` | `r.shadows.*`, `r.contact_shadows.enabled` |
| `sg.effects` | `r.ssr.enabled`, `r.motion_blur.max_samples`, `r.ssao.max_quality` |
| `sg.volumetrics` | `r.clouds.*`, `r.height_fog.max_steps` |
| `sg.gi` | `r.patina.max_quality`, `r.patina.trace_distance_scale` |

I valori di ogni livello (tabella `TABLE` nel codice). Low e Medium vengono
dalla qualità della vista dell'editor; Epic sono i default, quindi a Epic non
cambia niente (lo verifica un test, variabile per variabile).

| Variabile | Low | Medium | High | Epic |
|---|---|---|---|---|
| `r.shadows.directional_map_size` | 512 | 1024 | 2048 | 2048 |
| `r.shadows.point_map_size` | 256 | 512 | 512 | 1024 |
| `r.contact_shadows.enabled` | 0 | 1 | 1 | 1 |
| `r.ssr.enabled` | 0 | 1 | 1 | 1 |
| `r.motion_blur.max_samples` | 1 | 1 | 16 | 32 |
| `r.ssao.max_quality` | Low | Low | High | Ultra |
| `r.clouds.max_steps` | 24 | 48 | 128 | 256 |
| `r.clouds.shadows` | 0 | 1 | 1 | 1 |
| `r.clouds.max_distance` | 15000 | 25000 | 0 | 0 |
| `r.height_fog.max_steps` | 12 | 24 | 64 | 128 |
| `r.patina.max_quality` | Low | Medium | High | Epic |
| `r.patina.trace_distance_scale` | 0.5 | 0.75 | 1 | 1 |

Come si combinano:

- a Epic un gruppo non scrive i suoi valori ma li toglie: valgono di nuovo il
  default o il valore del progetto;
- sotto Epic il gruppo vince su `[cvars]` del progetto, ma una `r.*` impostata
  in `Saved/cvars.toml`, con `--set` o in sessione vince sul gruppo;
- `sg.overall` imposta i gruppi con la stessa sorgente: un gruppo impostato a
  mano (per esempio `sg.shadows High` mentre `sg.overall` è `Low`) resta.

Per esempio, nel progetto: `"sg.overall" = "Medium"` in `[cvars]`; per un
giocatore: `--set sg.volumetrics=Low`.

Le altre variabili di Patina non sono livelli di qualità e restano fuori dai
gruppi: `r.patina.radiance_cache` (spenta costa di più),
`r.patina.lighting_data_format` (il default è già il formato più leggero),
`r.patina.cached_lighting_pre_exposure_ev` (esposizione, non qualità),
`r.patina.hardware_ray_tracing` (scelta della GPU; a qualità Epic Patina usa
già il ray tracing hardware se c'è).

## Variabili DEV

Le variabili con il flag `DEV` sono rifiutate nelle build Shipping (profilo
`dist`, che il packaging passa al gioco come `OXIDE_PROFILE`) e permesse in
tutte le altre, comprese le Development. Non c'è un'opzione di avvio per
riaccenderle.

## Usarle

### Nell'editor

**Riga di console** in fondo all'Output Log (vista Editor):

- `r.clouds.max_steps` stampa valore e da dove viene;
- `r.clouds.max_steps 32` lo imposta per la sessione;
- `r.clouds.max_steps ?` stampa l'aiuto (tipo, limiti, valore di default);
- un comando (`stat fps`, `screenshot`, `help`) lo esegue il gioco: vedi
  [Comandi](#comandi);
- mentre si scrive, un menu propone comandi e variabili insieme, segnati
  Command o Variable, con il valore (o gli argomenti) e l'aiuto breve: frecce
  su e giù per scegliere, Tab per completare, Esc per chiuderlo;
- senza menu aperto, le frecce scorrono la cronologia dei comandi;
- gli errori sono in rosso e scritti come frasi
  (`Unknown command or variable: r.foo`).

**Pannello Console Variables** (Window > Console Variables):

![Pannello Console Variables](console-variables/panel.png)

- una riga per variabile, raggruppate per prefisso, con ricerca per nome o
  descrizione; in cima il gruppo Scalability con i livelli `sg.*`;
- il valore si cambia nella riga: casella per i sì/no, pulsanti per le
  scelte, campo per numeri e testo (Invio o clic fuori conferma, Esc annulla);
- la colonna "Set by" dice chi ha deciso il valore: Default, Project, Quality,
  User, Command line, Session; l'aiuto è nel tooltip del nome;
- "Save to Project" scrive un valore di sessione in `Saved/cvars.toml`,
  Reset lo toglie (con il file, se era salvato); "Save Session Values to
  Project" li salva tutti;
- "Restart needed" segna i valori che valgono dal prossimo avvio del gioco;
- il pannello si aggiorna da solo quando i valori cambiano altrove (console,
  control API, CLI).

I valori di sessione restano dopo `game.restart`: l'editor li ripassa al gioco
come `--set` a ogni avvio.

### Control API e CLI

Dall'editor (control API, quindi anche dalla CLI):

```powershell
oxide editor cvar.list prefix=r.patina
oxide editor cvar.get name=r.patina.radiance_cache
oxide editor cvar.set name=r.patina.radiance_cache value=0
oxide editor cvar.set name=r.patina.trace_distance_scale value=0.5 save=true
oxide editor cvar.reset name=r.patina.trace_distance_scale save=true
```

- `cvar.list` restituisce `cvars` (una `CvarInfo` per variabile) e `text`,
  l'elenco leggibile.
- `cvar.set` senza `save` vale per la sessione dell'editor: l'editor la
  ripassa al gioco come `--set` a ogni avvio, quindi resta dopo
  `game.restart`. Con `save` va in `Saved/cvars.toml` e resta per sempre su
  questa macchina.
- `cvar.reset` toglie i valori della sessione (runtime e riga di comando);
  con `save` anche quello di `Saved/cvars.toml`.

All'avvio dell'editor: `oxide_editor --set r.patina.radiance_cache=0` (anche
ripetuto) passa il valore al gioco a ogni suo avvio.

Il gioco da solo: `mio_gioco.exe --set r.patina.radiance_cache=0`.

Nel progetto, il file `.oxideprj`:

```toml
[cvars]
"r.patina.trace_distance_scale" = 0.75

[cvars.r.patina]
radiance_cache = true
```

`Saved/cvars.toml` ha lo stesso formato senza la sezione `[cvars]`; il
`.gitignore` dei progetti nuovi lo esclude. Un file rotto, un nome sconosciuto
o un valore sbagliato finiscono nel log del gioco: l'avvio non si ferma mai.

BRP del gioco (`oxide_protocol::cvar::methods`): `oxide.cvar.list`,
`oxide.cvar.get`, `oxide.cvar.set`, `oxide.cvar.reset`, con gli stessi
parametri della control API.

## Nomi

Minuscoli, con i punti, i campi in snake_case. Prefissi: `r.` rendering, `p.`
fisica, `a.` audio, `ui.` interfaccia, `tarsia.` linguaggio, `sg.` gruppi di
qualità. I nomi si confrontano senza distinguere maiuscole e minuscole.

## Dichiarare variabili

Ogni campo di una `Resource` riflessa diventa una variabile `prefisso.campo`;
le struct annidate aggiungono un livello.

```rust
use oxide_cvar::{CvarAppExt, CvarFlags, CvarHelp, CvarRange, CvarSkip};

#[derive(Resource, Reflect, Clone)]
#[reflect(Resource)]
pub struct PatinaSettings {
    #[reflect(@CvarRange::new(0.0, 4.0), @CvarHelp("Scales every trace distance."))]
    pub trace_distance_scale: f32,
    #[reflect(@CvarFlags::RESTART)]
    pub hardware_ray_tracing: bool,
    #[reflect(@CvarSkip)]
    pub internal: u32,
    pub quality: PatinaQuality, // → r.patina.quality.*
}

app.add_plugins(oxide_cvar::CvarPlugin)
    .register_cvars::<PatinaSettings>("r.patina");
```

`register_cvars` inizializza la risorsa se manca. Il default di ogni variabile
è il valore che la risorsa ha al momento della registrazione.

| Tipo del campo | Testo accettato |
|---|---|
| `bool` | `0 1 true false on off yes no` |
| interi (`i8`…`u64`, `isize`, `usize`) | numero dentro i limiti del tipo |
| `f32`, `f64` | numero finito |
| enum con sole varianti senza dati | nome della variante |
| `String` | il testo così com'è |

Gli altri tipi (vettori, liste, `Duration`…) per ora non diventano variabili.

Attributi per campo (quelli di un campo struct valgono anche per i suoi campi):

| Attributo | Effetto |
|---|---|
| `@CvarHelp("…")` | testo di aiuto, **in inglese** come la UI dell'editor |
| `@CvarRange::new(min, max)` | i numeri fuori dai limiti vengono portati al limite, con un avviso |
| `@CvarFlags::DEV` | solo sviluppo: rifiutata se `CvarRegistry::allow_dev` è spento (gioco pacchettizzato) |
| `@CvarFlags::READ_ONLY` | non si imposta da nessuna sorgente |
| `@CvarFlags::RESTART` | dopo l'avvio il valore si salva ma vale al prossimo avvio |
| `@CvarFlags::GAMEPLAY` | dopo l'avvio un cambio vale dall'inizio del prossimo tick fisso (`FixedFirst`) |
| `@CvarSkip` | il campo non diventa una variabile |

Più flag insieme: `@CvarFlags::DEV.with(CvarFlags::RESTART)`.

## Sorgenti e priorità

Ogni variabile tiene un valore per sorgente; vale quello della sorgente più
alta che ne ha uno.

| `CvarSource` | Da dove |
|---|---|
| `Default` | il valore della risorsa alla registrazione |
| `Project` | sezione `[cvars]` del file di progetto |
| `Scalability` | gruppi di qualità `sg.*` |
| `User` | `Saved/cvars.toml` (locale, escluso da git) |
| `CommandLine` | `--set nome=valore` |
| `Runtime` | console, control API, BRP |

Un valore impostato da una sorgente più bassa resta in attesa
(`CvarApplied::Overridden`) e torna a valere quando le sorgenti sopra vengono
tolte con `reset_cvar`.

## API

Tutte le funzioni lavorano sul `World`. L'API pubblica è volutamente piccola.

| Funzione | Cosa fa |
|---|---|
| `set_cvar(world, name, text, source)` | imposta da testo; restituisce `CvarSetReport` (valore scritto, se è stato portato nei limiti, `applied`: `Now`, `NextFixedTick`, `NextRestart`, `Overridden(source)`) |
| `reset_cvar(world, name, source)` | toglie il valore di una sorgente |
| `cvar_info(world, name)` | `CvarInfo`: valore attuale letto dal `World`, default, sorgente che decide, aiuto, tipo, flag, limiti, attesa di riavvio |
| `list_cvars(world, prefix)` | le `CvarInfo` il cui nome comincia con `prefix`, in ordine alfabetico |
| `format_cvar_list(&list)` | elenco leggibile, una riga per variabile: nome, valore, sorgente (`*` se aspetta un riavvio), aiuto |
| `preset_cvar(world, name, text, source)` | valore di avvio anche per una variabile non ancora registrata; i nomi mai registrati finiscono nel log alla fine di `PostStartup` |
| `parse_set_args(args)` | le coppie di `--set nome=valore` e `--set=nome=valore` |

`CvarInfo`, `CvarSetReport` e `CvarKind` sono `Serialize`: sono il formato
della control API e del BRP che arriveranno.

Errori (`CvarError`, testo in inglese perché va all'utente): nome sconosciuto
con fino a cinque suggerimenti, sola lettura, solo sviluppo, valore non valido
(con i valori ammessi), sorgente `Default`.

### Notifica di cambio

Quando il registro scrive un nuovo valore effettivo nel `World` invia il
messaggio Bevy `CvarChanged { name, value, source }` (con `CvarPlugin`). Non
scatta se il valore non cambia, né se il codice modifica la risorsa da sé.
Anche il change detection della risorsa scatta solo quando il valore cambia
davvero.

### Altri registri

Il registro non sa dove sta il valore: ogni variabile ha un `CvarAccess`
(`read` e `write` di un `CvarValue` nel `World`). Le risorse riflesse usano la
loro implementazione; un altro registro (per esempio quello di Tarsia, i cui
tipi non hanno `TypeId`) può registrare le sue variabili con
`register_cvar(world, CvarDesc { name, help, kind, flags, range }, Box::new(access))`.

## Comandi

I comandi sono azioni, non valori: stanno in un registro a parte
(`CommandRegistry` in `oxide_cvar`) ma si scrivono nella stessa riga di
console. Il gioco esegue la riga intera con `run_console_line`: un comando,
`help`, oppure una variabile (`nome`, `nome valore`, `nome ?`).

| Comando | Cosa fa |
|---|---|
| `help` | elenca i comandi |
| `help <nome>` | l'aiuto di un comando o di una variabile |
| `stat fps` | FPS e tempo del frame in alto a destra nel gioco |
| `stat unit` | frame, CPU del gioco, CPU del render e GPU (se la GPU ha le timestamp query) |
| `stat gpu` | le passate GPU più costose |
| `stat none` | toglie le statistiche |
| `screenshot [file]` | salva un'immagine del gioco in `Saved/Screenshots` del progetto (senza nome: `screenshot-AAAA-MM-GG-hhmmss.png`, ora UTC) |
| `cvars [prefisso]` | elenco testuale delle variabili |
| `quit` | chiude il gioco avviato da solo; nell'editor risponde che serve fermare Play o chiudere l'editor |

`stat unit` e `stat gpu` leggono il profiler: nell'editor è sempre acceso, un
gioco avviato da solo lo accende con `--oxide-profiler`. `stat fps` non ne ha
bisogno. Un gioco pacchettizzato salva gli screenshot nella sua cartella dei
dati utente (`%LOCALAPPDATA%\<titolo>\Saved\Screenshots`).

Dall'editor la riga arriva al gioco con il metodo BRP `oxide.command.run`
(`{ "line" }` → `{ "text" }`); `oxide.command.list` dà i comandi per il
completamento. Dalla control API, e quindi dalla CLI:

```powershell
oxide editor console.run "line=stat fps"
oxide editor console.run "line=screenshot prova"
oxide editor console.run line=help
```

È `console.run` e non `command.run`: quello esegue i comandi dell'editor (la
command palette).

### Registrare un comando

```rust
use oxide_cvar::CommandAppExt;

app.add_console_command("spawn_wave", "<count>", "Spawns a wave of enemies.", |world, args| {
    let count: u32 = args.first().and_then(|a| a.parse().ok()).ok_or("Give the number of enemies")?;
    // ... usa il World ...
    Ok(format!("Spawned {count} enemies"))
});
```

- il nome è minuscolo, senza spazi; gli argomenti arrivano già divisi (le
  virgolette tengono insieme gli spazi: `screenshot "la mia foto"`);
- `usage` descrive gli argomenti per `help`, `help` è una frase in inglese;
- il testo restituito va nell'Output Log, un `Err` diventa una riga rossa;
- lo stesso nome registrato due volte: vince l'ultimo, con un avviso.

Senza `App` (per esempio dal registro di Tarsia, che Antigravity potrà
collegare): `oxide_cvar::register_command(world, name, usage, help, |world,
args| ...)`. `list_commands(world)` e `run_console_line(world, line)`
completano l'API.
