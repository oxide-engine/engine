# Linguaggio di scripting: proposta di design

Stato: **proposta**, niente codice. "OxideScript" e l'estensione `.ox` sono nomi
provvisori. Le scelte che aspettano una decisione sono [in fondo](#decisioni-aperte).

## Perché

Oggi il gameplay si scrive in Rust. Dal salvataggio al gioco di nuovo attivo
passano **24–55 secondi** ([gameplay.md](gameplay.md#tempi-misurati)), quasi tutti
di compilazione. Provare dieci valori di un salto costa dieci minuti.

Il linguaggio serve a questo, in ordine di importanza:

1. **Meno di un secondo** dal salvataggio all'effetto, senza riavviare il gioco e
   senza perdere lo stato.
2. **Comportamenti nel tempo** scritti in fila ("aspetta, poi insegui finché lo
   vedi"), non sparsi fra timer, flag e macchine a stati.
3. **Multithreading senza pensarci**: chi scrive non vede lock né ordine dei sistemi.
4. **Errori prima di premere Play**: tipi statici, nessun `null`.
5. **Niente di nuovo nell'editor**: i componenti scritti in `.ox` compaiono in
   Details, si salvano nei livelli e si leggono dalla CLI come quelli in Rust.

Non sostituisce Rust. Fisica, rendering, navmesh e i sistemi con decine di
migliaia di entità restano in Rust; i due si chiamano a vicenda.

## Com'è

Il cacciatore della demo, oggi 175 righe di Rust più un behavior tree in RON
([hunter.rs](../games/gameplay_demo/src/hunter.rs)), diventa:

```
component Hunter
    ## Distanza a cui vede il giocatore.
    sight: float = 7.0 in 0..50
    chase_speed: float = 3.3
    patrol_speed: float = 2.2
    waypoints: [vec3]

    needs NavAgent

    on start
        loop
            race
                patrol()
                wait until can_see_player()
            chase()

    task patrol()
        loop
            for point in waypoints
                NavAgent.go_to(point, speed: patrol_speed)
                wait 0.8s

    task chase()
        while player := find(Player), can_see(player)
            NavAgent.speed = chase_speed
            NavAgent.destination = player.position
            last_seen = player.position
            wait frame
        NavAgent.go_to(last_seen, speed: chase_speed)
        wait 1.5s

    fn can_see(target: entity) -> bool
        distance(position, target.position) < sight
            and not raycast(position, target.position, ignore: [self, target])

    fn can_see_player() -> bool
        if player := find(Player)
            can_see(player)
        else
            false

    private last_seen: vec3
```

Cosa si vede nell'esempio:

| scelta | motivo |
|---|---|
| Blocchi per rientro, niente `;` né graffe | Si legge come GDScript, che chi fa gameplay conosce già |
| Un file descrive un **componente**: dati e comportamento | È l'unità dell'editor: si trascina su un'entità |
| `in 0..50` e `##` | Limiti e descrizione finiscono nel campo e nel tooltip di Details |
| `task`, `wait`, `race` | Il tempo fa parte del linguaggio, come in Verse |
| `if player := find(Player)` | Una ricerca può fallire, e non si può usare il risultato senza averlo controllato |
| `needs NavAgent` | Aggiungere `Hunter` aggiunge anche `NavAgent`; il compilatore sa che c'è sempre |

### Tipi

- Di base: `bool`, `int` (64 bit), `float` (32 bit, come Bevy), `string`, `vec2`,
  `vec3`, `quat`, `color`, `time` (`1.5s`), `entity`, `asset<Sound>`.
- Composti: `[T]`, `{K: V}`, `struct`, `enum` con dati. Sono **valori**: assegnarli
  li copia. Non esistono riferimenti condivisi, quindi niente garbage collector e
  niente scatti.
- `T?` è un valore che può mancare. Si apre con `if x := …` oppure `x or default`.
- I tipi delle variabili locali si deducono. Campi, parametri e ritorni si scrivono:
  sono ciò che leggono l'editor e gli altri file.

### Tempo e concorrenza

| costrutto | significato |
|---|---|
| `wait 1.5s`, `wait frame`, `wait until condizione` | sospende il task |
| `race` | parte tutto insieme; finisce col primo, gli altri si annullano |
| `sync` | parte tutto insieme; finisce quando hanno finito tutti |
| `spawn task()` | parte e va avanti da solo, fino alla morte dell'entità |
| `defer` | eseguito anche se il task viene annullato |

Un task appartiene alla sua entità: se l'entità sparisce, il task finisce. Con il
gioco in pausa il tempo dei `wait` si ferma.

### Eventi

```
event Damage(amount: float)

component Health
    current: float = 3.0

    on Damage(hit)
        current -= hit.amount
        if current <= 0.0
            despawn(self)
```

Da fuori: `send Damage(1.0) to guard`. Gli eventi del framework (`MatchStarted`,
collisioni, azioni di input) si ricevono allo stesso modo.

## Come si esegue

### Ogni componente diventa uno o più sistemi

Il compilatore sa quali componenti legge e scrive ogni blocco, quindi costruisce
sistemi Bevy con gli accessi dichiarati. Lo scheduler li fa girare in parallelo
con quelli in Rust, e le entità di uno stesso sistema si dividono fra i thread.

Perché due entità sullo stesso sistema non si disturbino:

- un'entità **scrive subito** solo i propri componenti;
- leggendo quelli di un'altra vede i valori di **inizio fase**. Il compilatore
  copia la colonna solo quando la stessa fase la legge da fuori e la scrive;
- per cambiare un'altra entità si manda un evento, consegnato a fine fase in
  ordine stabile. `guard.Health.current -= 1` è un errore che suggerisce `send`.

Il risultato non dipende dal numero di thread. Il prezzo è un ritardo di una fase
fra l'evento e il suo effetto.

### Bytecode prima, codice nativo poi

| | salvataggio → effetto | velocità attesa | quando |
|---|---|---|---|
| VM a registri, bytecode tipizzato | millisecondi | 20–50 volte più lenta di Rust | prima versione |
| JIT con Cranelift | decine di ms | 1,5–3 volte più lenta di Rust | se le misure lo chiedono |
| Cranelift in fase di package | — | come il JIT | con il JIT |

Velocità e tempi sono **stime da verificare** nella fase 1, non misure.

La VM basta per cominciare: un gioco tipico ha centinaia di entità con script, e il
lavoro pesante (raggi, percorsi, animazione) lo fa comunque Rust. Il bytecode
tipizzato non si butta: è l'ingresso di Cranelift.

### Ricarica a caldo

Al salvataggio l'editor compila i file cambiati e li manda al gioco:

- **funzioni**: sostituite al frame dopo;
- **campi**: quelli con lo stesso nome e tipo tengono il valore, i nuovi prendono
  il default, i tolti spariscono. Un `int` diventato `float` si converte;
- **task in corso**: riprendono dal `wait` in cui erano se la loro funzione non è
  cambiata; altrimenti ripartono da capo, con un avviso nell'Output Log;
- **errore di compilazione**: il gioco va avanti col codice vecchio.

Lo stato dei task è un dato come gli altri: entra nei salvataggi e passa
l'hot-restart di Rust. Un nemico salvato a metà di un'attesa riprende da lì.

### Limiti

Ogni chiamata dal motore ha un tetto di istruzioni: un `loop` senza `wait`
ferma quello script con un errore che indica la riga, non il gioco. Gli script non
aprono file né rete se non con funzioni esposte da Rust.

## Aggancio a Bevy

Verificato sul codice di Bevy 0.20.1:

| serve | c'è |
|---|---|
| Componenti definiti a runtime | `ComponentDescriptor::new_with_layout` |
| Sistemi con accessi decisi a runtime | `QueryParamBuilder`, `DynParamBuilder`, `build_any_system` |
| Leggere e scrivere per id | `FilteredEntityMut` |
| Togliere i sistemi vecchi | `Schedule::remove_systems_in_set` |
| Chiamare funzioni Rust | `bevy_reflect::func` |

Il punto scomodo: il registro dei tipi di `bevy_reflect` è indicizzato per
`TypeId`, e un componente nato a runtime non ne ha uno. Quindi **Details, i livelli
salvati e BRP non lo vedrebbero**: usano tutti quel registro. Due strade:

1. ogni componente `.ox` è un componente dinamico, e aggiungiamo i metodi BRP, il
   salvataggio e lo snapshot per quelli senza `TypeId`;
2. un solo componente Rust, `Scripts`, con dentro i valori di tutti gli script
   dell'entità. Funziona subito con tutto, ma i dati non sono in colonne e tutti
   gli script della stessa fase si escludono a vicenda.

Proposta: la **1**. La 2 costa meno all'inizio, ma toglie il multithreading, e
cambiare dopo vorrebbe dire riscrivere il runtime.

Le funzioni Rust si espongono con un attributo:

```rust
#[oxide_script]
/// La prima cosa colpita da `from` verso `to`.
fn raycast(physics: &PhysicsQuery, from: Vec3, to: Vec3, ignore: &[Entity]) -> Option<Hit> { /* … */ }
```

I parametri di sistema (`PhysicsQuery`) li mette il motore e contano negli accessi;
gli altri sono quelli che lo script vede. Il commento diventa la documentazione
nell'editor. I componenti Rust con `Reflect` si usano senza fare niente.

## Nell'editor

- **Nuovo asset "Script"** nel Content Browser; doppio click apre l'editor di testo.
- **Add Component** elenca i componenti `.ox` insieme a quelli Rust.
- Gli errori vanno nell'Output Log, cliccabili, con un suggerimento quando c'è.
- **Language server**: completamento, errori mentre si scrive, vai alla definizione,
  rinomina. Lo usano l'editor e VS Code.
- **Debugger**: punti di interruzione, valori, e l'elenco dei task in attesa di
  un'entità ("patrol, riga 22, ancora 0,4 s").
- **CLI**: `script.check`, `script.reload`, `script.tasks`, per gli agenti.
- **Profiler**: una riga per componente, col tempo speso.

## Perché non un linguaggio che c'è già

| | a favore | perché no |
|---|---|---|
| Luau / Lua (`mlua`) | Maturo, veloce, conosciuto | Garbage collector; tipi facoltativi; una VM per thread; i task non si salvano |
| Rhai | Rust puro, si integra in poche righe | Interprete lento, tipi dinamici, niente task |
| WebAssembly (`wasmtime`) | Isolato, quasi nativo, più linguaggi | È un formato, non un linguaggio; memoria separata, quindi copie a ogni accesso all'ECS |
| C# | Ottimi strumenti | Runtime .NET da distribuire, garbage collector, ponte costoso con l'ECS |
| Hotpatching di Rust | Nessun linguaggio nuovo | Oggi non funziona col nostro setup, e non copre i cambi ai campi |

Il costo di un linguaggio nostro è reale: compilatore, strumenti e documentazione da
mantenere, e nessuno lo conosce già. Si giustifica solo se i punti 1, 2 e 3
funzionano davvero insieme. La fase 1 serve a scoprirlo spendendo poco.

## Fasi

Ogni fase ha un criterio per andare avanti. Se la 1 fallisce si ripiega su Luau, e
restano utili l'aggancio a Bevy e le parti dell'editor.

| fase | cosa | si va avanti se |
|---|---|---|
| **1. Prova** | Parser, tipi, VM, un componente con `on update`, ricarica a caldo | meno di 1 s dal salvataggio all'effetto; 1000 entità semplici sotto 1 ms a frame |
| **2. Gameplay** | Task, eventi, funzioni Rust, componenti in Details e nei livelli | il cacciatore e le guardie della demo riscritti, coi loro test |
| **3. Strumenti** | Language server, errori cliccabili, debugger, CLI | si scrive un nemico nuovo senza aprire questa pagina |
| **4. Package** | Bytecode nei pak; Cranelift se le misure lo chiedono | il gioco distribuito gira senza sorgenti |

Crate previsti: `oxide_script` (compilatore e VM, senza Bevy, usato anche
dall'editor e dalla CLI) e `oxide_script_bevy` (aggancio all'ECS).

## Decisioni aperte

1. **Nome** del linguaggio ed estensione dei file.
2. **Rientri o graffe.** Proposta: rientri. Le graffe sono più familiari a chi viene
   da Rust e C#, e resistono meglio al copia e incolla.
3. **Parole chiave e nomi in inglese**, come l'interfaccia dell'editor. Proposta: sì.
4. **Behavior tree**: i task coprono gli stessi casi. Proposta: tenerli tutti e due,
   e poter chiamare un task come azione di un albero.
5. **Mod dei giocatori**: se servono, l'isolamento va progettato dalla fase 1.
