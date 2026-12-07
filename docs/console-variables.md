# Console variables (`oxide_cvar`)

Una console variable è un valore del **motore o della macchina** con un nome
stabile, per esempio `r.patina.radiance_cache`. Si imposta da file, riga di
comando, console e control API. I dati della scena (`RenderSettings`, i
`system` di Tarsia) non sono console variables. Il piano e le fasi sono in
[console-variables-plan.md](console-variables-plan.md).

Stato: **fase 1**. Il crate `crates/oxide_cvar` c'è, con i test, ma nessun
sistema del motore registra ancora variabili. Riga di comando, file, control
API e console arrivano con le fasi successive.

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
| `Project` | sezione `[cvars]` di `oxide.toml` |
| `Scalability` | preset dei gruppi di qualità |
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
