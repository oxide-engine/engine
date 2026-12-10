# UI di gioco

Il crate `crates/oxide_ui` disegna le interfacce dei giochi: menu, HUD, impostazioni, barre della vita sopra i nemici. Le interfacce sono **file del Content** (`.oxui`), non codice: si modificano col UI Editor dell'editor e il gioco le ricarica al volo.

`oxide_runtime` lo aggiunge da solo con la feature `ui`, attiva di default (richiede `gameplay`). Si raggiunge come `oxide_runtime::ui`:

```rust
use oxide_runtime::ui::prelude::*;

// Un HUD e un menu dal Content.
commands.spawn_hud("ui/hud.oxui");
commands.open_screen("ui/screens/main_menu.oxui");
```

## La scelta: bevy_ui e bevy_ui_widgets

Sono state valutate le strade possibili con Bevy 0.20 (dicembre 2026):

| candidato | stato | pro | contro |
|---|---|---|---|
| `bevy_ui` + `bevy_ui_widgets` (Bevy 0.20) | parte di Bevy | layout flex e griglia (taffy), testo con parley, picking, focus, widget senza stile: bottone, checkbox, slider, scroll area, scrollbar, schede, campo di testo, liste, menu, popover, dialog | widget "headless": lo stile e il resto li mettiamo noi |
| `bevy_feathers` (Bevy 0.20) | parte di Bevy, sperimentale | widget già stilati | pensato per gli strumenti (editor), tema fisso, scene `bsn!` ancora instabili |
| `bevy_egui` | crate esterno | immediato, tanti widget | immediate mode: niente file di layout, stile da programmatori, input separato da quello del gioco |
| `bevy_lunex`, `sickle_ui`, `bevy_cobweb_ui` | crate esterni | sickle e cobweb hanno file di layout | fermi a versioni vecchie di Bevy o con API che cambiano a ogni release |

**Scelta: `bevy_ui` + `bevy_ui_widgets`.**

- Sono di Bevy: la versione segue l'engine (`=0.20.1`), nessuna dipendenza da aggiornare a parte.
- Il layout di `bevy_ui` è CSS (flexbox e griglia): il formato `.oxui` lo descrive quasi uno a uno.
- I widget "headless" danno il comportamento giusto (trascinamento dello slider, click, scroll con la rotella, testo modificabile con IME e appunti) e lasciano a noi lo stile, che arriva dai temi.
- `bevy_ui` disegna nello stesso passaggio del gioco, sopra la scena 3D, ed è già multithread (layout, testo, estrazione).

Quello che manca a Bevy l'aggiunge `oxide_ui`: documenti e temi da file, binding ai dati, azioni, navigazione con le azioni di input, schermate impilate, localizzazione, scala per risoluzione, UI nel mondo, anteprima per l'editor.

## I file

| estensione | cosa | dove di solito |
|---|---|---|
| `.oxui` | un documento: albero di widget, stili, binding, azioni | `Content/ui/...` |
| `.oxtheme` | un tema: colori, font, misure, classi di stile | `Content/ui/theme.oxtheme` |
| `.oxloc` | le stringhe di una lingua | `Content/ui/locale/<lingua>.oxloc` |
| `.ttf`, `.otf` | font | `Content/ui/fonts/` |

Sono RON. L'import li copia così come sono; quando cambiano l'editor li reimporta e il gioco li ricarica (hot reload). Il modello è in `oxide_protocol::ui`, senza Bevy: lo usano sia il gioco sia l'editor.

Oxide incorpora nell'eseguibile il tema predefinito, i font Roboto (licenza OFL), le stringhe inglesi e italiane e le schermate standard. Valgono quando il Content non ha un file con lo stesso percorso: un gioco lanciato senza progetto funziona lo stesso, e un file del Content prende il posto della copia incorporata. Un gioco incorpora i suoi con `app.embed_ui_file("ui/hud.oxui", include_str!("../Content/ui/hud.oxui"))`.

### Documento `.oxui`

```ron
(
    theme: "ui/theme.oxtheme",          // facoltativo: senza, il tema predefinito
    styles: { "big": (font_size: 40) }, // classi del documento
    on_open: [RefreshSaves],            // azioni quando la schermata si apre
    on_back: [Resume],                  // azioni del tasto indietro (Esc, B)
    root: (
        id: "pause",
        class: ["screen", "dim"],
        children: [(
            class: ["card"],
            children: [
                (kind: Text(text: "@pause.title"), class: ["title"]),
                (id: "resume", kind: Button(text: "@pause.resume"), on_click: [Resume], focus: true),
                (kind: Slider(min: 0, max: 1, step: 0.05), bind: [(path: "GameSettings.audio.music", write: true)]),
            ],
        )],
    ),
)
```

Un widget ha:

- `id`: nome per trovarlo (codice del gioco, `oxide.ui.click`, editor);
- `kind`: il tipo con i suoi parametri (tabella sotto);
- `class`: classi di stile, in ordine; prima di tutte vale la classe del tipo (`button`, `slider`...);
- `style`: stile in linea, vince sulle classi;
- `bind`: binding ai dati;
- `on_click`, `on_change`: azioni;
- `focus`: prende il focus quando la schermata si apre;
- `children`.

I testi che cominciano con `@` sono chiavi delle tabelle di stringhe (`"@menu.play"`); `@@` è una `@` letterale.

### Widget

| tipo | parametri | valore |
|---|---|---|
| `Panel` | — (flex o griglia dallo stile) | — |
| `Text` | `text` | il testo |
| `Image` | `image` (Content), `slice: [sx, dx, su, giù]` per il 9-slice | percorso dell'immagine |
| `Button` | `text` (anche vuoto: allora contano i figli) | — |
| `Toggle` | `text` | `bool` |
| `Slider` | `min`, `max`, `step` (0: continuo) | numero |
| `ProgressBar` | `min`, `max` | numero |
| `TextField` | `placeholder`, `max_length` | testo |
| `List` | `source` (lista nei dati: il primo figlio è il modello ripetuto), `scroll` | — |
| `Dropdown` | `options: [(value, text)]` o `source: "@languages" \| "@resolutions" \| "@quality" \| <percorso di una lista>` | `value` dell'opzione |
| `Tabs` | `tabs` (etichette; i figli sono le pagine) | indice della scheda |
| `Window` | `title`, `closable` (la X chiude la schermata), `draggable` | — |
| `KeyBinding` | `action`, `slot` | — (click: aspetta il nuovo tasto) |

Le immagini PNG e JPEG del Content l'import le converte in KTX2: `oxide_ui` carica da sola la versione importata.

### Stili e temi

Uno stile ha campi facoltativi; quelli assenti vengono dalle classi precedenti.

- **Layout**: `display` (`Flex`, `Grid`, `None`), `direction`, `wrap`, `justify`, `align`, `align_self`, `gap`, `width`/`height` (anche `min_`/`max_`), `padding`, `margin`, `border`, `position` (`Relative`, `Absolute`), `left`/`right`/`top`/`bottom`, `grow`, `shrink`, `basis`, `overflow` (`Visible`, `Clip`, `Scroll`, `ScrollX`), `z`.
- **Griglia**: `columns`/`rows` (`"1fr 2fr 120px auto"`, `"repeat(3, 1fr)"`), `column`/`row` (`"2"`, `"span 2"`, `"1 / 3"`).
- **Aspetto**: `background`, `border_color`, `radius` (1 o 4 valori), `outline` e `outline_width`, `color` (testo e tinta delle immagini), `font` (nome del tema o file), `font_size`, `text_align`, `accent` (riempimento di slider e barre, spunta dei toggle), `track` (binario).
- **Stati**: `hover`, `pressed`, `focus`, `disabled`, `checked` sono stili che si sovrappongono in quest'ordine.

Le misure sono testo come in CSS: `"12px"` (o `"12"`), `"50%"`, `"10vw"`, `"10vh"`, `"auto"`, `"$m"` (misura del tema). `padding`, `margin`, `border` e `gap` accettano più valori (`"8px 16px"`). I colori: `"#rgb"`, `"#rrggbb"`, `"#rrggbbaa"`, `"rgba(255, 200, 0, 0.5)"`, `"transparent"` o un nome del tema.

Un tema `.oxtheme`:

```ron
(
    colors: { "accent": "#ffd84d", "panel": "#0d0f16d9" },
    fonts: { "default": "ui/fonts/Roboto-Regular.ttf", "bold": "ui/fonts/Roboto-Bold.ttf" },
    sizes: { "m": 12, "radius": 6 },
    styles: {
        "button": (padding: "10px 18px", radius: "$radius", background: "surface", hover: (background: "surface_hover")),
        "title": (color: "accent", font: "bold", font_size: 44),
    },
)
```

Il tema del documento si sovrappone a quello predefinito (`crates/oxide_ui/builtin/ui/theme.oxtheme`): basta ridefinire ciò che cambia. Le parti interne dei widget hanno classi proprie (`dropdown_popup`, `dropdown_option`, `tab`, `tab_bar`, `window_title`, `window_close`, `window_body`, `toggle_box`, `toggle_mark`, `slider_track`, `slider_thumb`).

### Binding

```ron
bind: [
    (path: "GameSettings.audio.music", write: true),                    // valore, nei due sensi
    (to: Text, path: "MatchState.score", format: "@hud.score"),          // "Punti {}"
    (to: Text, path: "Score.collected", format: "Monete {} / {Score.total}"),
    (to: Visible, path: "MatchState.result", equals: "Won"),
    (to: Enabled, path: "MatchState.state", equals: "MainMenu", not: true),
    (to: Max, path: "self:Health.max"),
]
```

- **Percorsi.** `Tipo.campo` è una risorsa (nome breve o completo del tipo); `self:Tipo.campo` è un componente dell'entità della radice UI o del primo antenato che ce l'ha; `#Nome:Tipo.campo` è un componente dell'entità con quel `Name`; `item.campo` è l'elemento di una lista. I campi seguono i percorsi di reflection di Bevy (`.0`, `[2]`). Il tipo deve essere registrato (`register_type`) con `#[reflect(Resource)]` o `#[reflect(Component)]`.
- **Destinazioni** (`to`): `Value` (predefinita), `Text`, `Visible`, `Enabled`, `Max`, `Image`, `Background`, `Color`. Più binding `Visible` (o `Enabled`) sullo stesso widget valgono insieme.
- **Valori.** Numeri, `bool`, `String`, enum senza dati (per nome della variante), `Option` di questi, liste (la lunghezza). La scrittura converte nel tipo del campo: un dropdown scrive `"Epic"` in un enum `Quality`.
- **Testo.** `format` ha `{}` (il valore), `{:.1}` (decimali), `{:date}` (secondi Unix in data UTC), `{:time}` (secondi in `m:ss`), `{Altro.percorso}`; può essere una `@chiave`.
- **Costo.** Si rilegge solo se il componente è cambiato (tick di modifica di Bevy); i testi con altri percorsi si rileggono a ogni frame.

### Azioni

| azione | effetto |
|---|---|
| `StartMatch`, `Pause`, `Resume`, `TogglePause`, `ToMenu` | messaggi `GameFlow` del gameplay framework |
| `Save(slot)`, `Load(slot)`, `SaveNew`, `Delete(slot)`, `RefreshSaves` | salvataggi (`SaveRequest`) |
| `Open(documento)`, `Close` | schermate impilate |
| `Set(path, value)`, `Toggle(path)` | scrive nei dati |
| `Rebind(action, slot)`, `ResetBindings`, `Tap(action)` | input: rimappatura, binding predefiniti, azione simulata |
| `SetLanguage(lingua)`, `SaveSettings` | impostazioni |
| `Event(nome)` | `UiEvent` per il codice del gioco (messaggio e observer) |
| `Quit` | `AppExit` |

Nei parametri `{item.campo}` è il campo dell'elemento della lista.

```rust
app.add_observer(|event: On<UiEvent>, mut shop: ResMut<Shop>| {
    if event.name == "buy" { shop.buy(&event.id); }
});
```

## Schermate e focus

- `UiRoot` è un componente di dati: un documento in scena, con `layer` (ordine di disegno) e `visible`. Si salva nelle scene; l'editor lo mette con Add > UI Root.
- Una radice con `UiScreen` è una schermata: riceve il focus e il tasto indietro. `Open` ne apre un'altra sopra e nasconde quella sotto; `Close` torna indietro e ridà il focus.
- La schermata attiva è quella visibile, non coperta, con widget attivabili e strato più alto.
- L'albero dei nodi è un'entità a parte (`UiTree`) che si rifà da capo quando cambiano documento, tema o lunghezza di una lista generata; il focus torna sul widget con lo stesso indirizzo. Le altre modifiche (valori, testi, stati) toccano solo i componenti interessati.

## Tastiera e gamepad

La navigazione usa le azioni di input del gameplay framework, nel contesto `ui` (priorità 30, rimappabile come le altre):

| azione | default |
|---|---|
| `ui_navigate` | frecce, croce, levetta sinistra (con ripetizione) |
| `ui_confirm` | Invio, Spazio, A |
| `ui_back` | Esc, B |
| `ui_next_tab` / `ui_prev_tab` | PagGiù / PagSu, RB / LB |

- Il contesto è acceso solo con una schermata aperta e quando non si scrive in un campo né si rimappa un tasto. Con la priorità alta Invio ed Esc non arrivano anche al gioco.
- Su e giù spostano il focus al widget più vicino in quella direzione; destra e sinistra cambiano il valore di slider e dropdown, altrimenti spostano il focus.
- Il focus è di `oxide_ui` (`UiFocus`), non `InputFocus` di Bevy, così i widget di `bevy_ui_widgets` non reagiscono due volte. `InputFocus` serve solo mentre si scrive.
- L'anello del focus si vede dopo un input di tastiera o gamepad; un click col mouse lo nasconde.

## Scala, risoluzione, DPI

`UiScaling` (risorsa): i documenti si scrivono per 1920 × 1080 e la UI segue la finestra (`Fit`: il minore fra i due rapporti), indipendentemente dai DPI. Altri modi: `MatchHeight`, `MatchWidth`, `None` (pixel logici, solo DPI). Il giocatore la moltiplica con `GameSettings.video.ui_scale`.

## UI nel mondo

`UiWorldAnchor` sulla stessa entità di `UiRoot` mette la UI sopra un punto del mondo (la posizione dell'entità o del primo antenato con `GlobalTransform`, più `offset`): barre della vita, nomi, prompt. La UI segue il punto sullo schermo (solo `UiTransform`, senza rifare il layout), sparisce dietro la camera o oltre `max_distance` e rimpicciolisce con la distanza. I binding `self:` leggono i componenti del nemico.

```rust
commands.entity(enemy).with_child((UiRoot::new("ui/health_bar.oxui").with_layer(layers::WORLD), UiWorldAnchor::default()));
```

## Localizzazione

- Una tabella per lingua: `ui/locale/en.oxloc`, `ui/locale/it.oxloc` (`language`, `name`, `strings`). Si caricano tutte quelle nella cartella (`UiConfig::locale_dir`).
- La lingua è `GameSettings.language`; cambiarla aggiorna subito tutti i testi.
- Una chiave assente si cerca in inglese, poi si mostra la sua ultima parte leggibile (`action.quick_save` → `Quick save`).
- Le tabelle del gioco hanno la precedenza su quelle incorporate, chiave per chiave: basta scrivere le proprie chiavi e quelle standard che si vogliono cambiare.

### Editor delle string table

Aprire un `.oxloc` apre la tabella di tutta la cartella: una riga per chiave, una colonna per lingua (la lingua di riserva, `en`, per prima). Aprire un'altra lingua della stessa cartella porta allo stesso documento.

- **Celle**: un click per scrivere, Invio o click fuori per confermare, Esc per annullare, Tab e Maiusc+Tab per passare alla cella accanto. Il testo standard di Oxide (menu, impostazioni) si vede in grigio-azzurro finché non lo si cambia; la freccia che compare sulla cella toglie la traduzione del progetto. Matita e cestino sulla chiave la rinominano o la tolgono da tutte le lingue.
- **Mancanti**: le chiavi usate ma non scritte e i testi non tradotti, con quello che il gioco mostrerebbe al loro posto (la lingua di riserva o la chiave).
- **Inutilizzate**: le chiavi del progetto che nessuno usa; "Remove Unused" le toglie tutte insieme. Le chiavi standard di Oxide non contano.
- **Riferimenti**: il pannello a destra elenca dove si usa la chiave selezionata: documenti UI, livelli, script Tarsia, animazioni, effetti, e il codice Rust del gioco (`src`). Un click apre l'asset, o il file del codice in VS Code alla riga giusta. Una chiave costruita dal codice (`format!("@action.{name}")`) rende usate tutte quelle che cominciano così.
- **Rinomina**: al salvataggio cambiano anche i file che la usano; quelli aperti con modifiche non salvate si saltano, con un avviso.
- **Traduttori**: "Export…" scrive un CSV in UTF-8 (`key,en (English),it (Italiano)`) che Excel apre con gli accenti giusti; "Import…" lo rilegge, anche salvato da Excel con il punto e virgola. Le traduzioni importate restano da salvare.
- Annulla, ripeti, salva e torna al file come negli altri documenti; il salvataggio scrive solo le lingue cambiate e tiene i commenti in cima ai file.

Control API (`strings.*`): `state` e `view` (filtro, ricerca, selezione), `set`, `add_key`, `rename`, `remove` (anche `unused: true`), `add_language`, `references`, `export`, `import`, `undo`, `redo`, `save`, `revert`; `strings.list` le tabelle aperte. Il percorso è quello di un qualsiasi `.oxloc` della cartella.

## Impostazioni del giocatore

`GameSettings` (risorsa `Reflect`): lingua, video (risoluzione, schermo intero, vsync, qualità, scala della UI) e audio (volumi da 0 a 1 di Master, Music, SFX, Voice, UI).

- Si salva in `%LOCALAPPDATA%\<titolo>\settings.ron` con l'azione `SaveSettings`, nel pool di IO; si rilegge all'avvio.
- Lingua, finestra e scala le applica `oxide_ui`. Dentro l'editor la finestra è il viewport: risoluzione e schermo intero non si toccano.
- I volumi vanno ai bus del mixer (`AudioMixer::user_volumes`): si moltiplicano al volume di progetto del bus, che resta nel `.oxmixer`.
- La qualità va a Patina (`RenderSettings.global_illumination.quality` e componenti `Patina`), tranne nell'editor fuori dal Play, dove vale quella della scena.
- I binding dei tasti li salva il gameplay framework (`input.ron`).

## Schermate standard

Incorporate in Oxide e copiate nel Content dal template Third Person:

| documento | contenuto |
|---|---|
| `ui/screens/main_menu.oxui` | Gioca, Continua (salvataggi), Impostazioni, Esci |
| `ui/screens/pause.oxui` | Riprendi, Salva/Carica, Impostazioni, Menu principale |
| `ui/screens/settings.oxui` | schede Video, Audio, Comandi (rimappatura), Lingua |
| `ui/screens/save_load.oxui` | slot con carica, sovrascrivi, elimina, nuovo |
| `ui/screens/match_over.oxui` | vittoria/sconfitta, punti, tempo, di nuovo |
| `ui/screens/hud.oxui` | punti, vite, tempo |

Con la risorsa `StandardScreens` si aprono da sole: menu principale in `GameState::MainMenu`, pausa in `Paused`, fine partita in `MatchOver`, HUD per tutta la partita. Ogni campo si può cambiare o togliere (`None`).

## Prestazioni

- Lo stile si riapplica solo ai widget il cui stato cambia (hover, focus...).
- I binding saltano la lettura se il dato non è cambiato.
- La costruzione degli alberi è rara (apertura, hot reload, liste che cambiano lunghezza).
- La UI nel mondo muove solo `UiTransform`: niente layout per frame.
- Layout, testo e disegno sono quelli di `bevy_ui`, già paralleli.

## UI Editor

Doppio click su un `.oxui` nel Content Browser: si apre un documento (scheda in alto, come gli altri editor di asset) con tre pannelli.

- **Hierarchy**: l'albero dei widget (icona, `id`, tipo, testo). *+ Add* aggiunge un widget del tipo scelto dentro quello selezionato se è un contenitore (`Panel`, `List`, `Tabs`, `Window`), altrimenti subito dopo; *Remove*, *↑*/*↓* lo riordinano fra i fratelli; *Undo*/*Redo* sono del documento.
- **UI Preview**: il gioco dal vivo, con il documento in anteprima sopra tutto (le altre radici UI si nascondono). Lingua dell'anteprima (quella del gioco o una delle tabelle), risoluzione simulata (1280×720 … 3840×2160, 21:9, 16:10, verticale: la UI si impagina come a quella risoluzione, in un riquadro con le proporzioni giuste), *Pick*: un click sul gioco seleziona il widget sotto il cursore. Il widget selezionato ha un riquadro azzurro.
- **Widget**: le proprietà del widget selezionato: `id`, tipo (menu), parametri del tipo, classi, `focus`, binding e azioni (in RON, come nel file), tutti i campi dello stile in linea e gli stili degli stati; in fondo quelle del documento (`theme`, `on_open`, `on_back`, `styles`).

Ogni modifica va subito all'anteprima del gioco e diventa la bozza del documento, come negli altri editor di asset: ● nella scheda, *Save* e *Revert* nella Hierarchy, conferma alla chiusura con modifiche non salvate. Al salvataggio il watcher del progetto reimporta il file e il gioco ricarica anche le altre radici che usano quel documento (per esempio l'HUD in partita). Il file si riscrive in RON ordinato: i commenti del file non restano. Un file con errori di sintassi si apre in sola lettura con l'errore in vista; gli errori di stile (misure, colori, classi che mancano) li riporta il gioco nel log.

Nella scena: *Add > UI Root* crea un'entità con `UiRoot` (il documento si sceglie nei Details); trascinare un `.oxui` dal Content Browser nel viewport crea la radice già col documento. Nell'editor, fuori dal Play, si vedono solo le radici messe nella scena e l'anteprima: menu e HUD aperti dal codice del gioco compaiono in Play.

### Control API

| metodo | parametri |
|---|---|
| `ui.open` | `{"path"}`: apre il UI Editor; risponde con l'albero |
| `ui.new` | `{"path"}`: crea un documento minimo nel Content |
| `ui.tree` | `{"path"}`: widget (indirizzo, profondità, id, tipo, classi), selezione, errori, opzioni dell'anteprima |
| `ui.select` | `{"path", "widget": "0/1" \| "id"}` |
| `ui.add` | `{"path", "kind", "parent"?, "index"?, "id"?}` |
| `ui.remove` | `{"path", "widget" \| "id"}` |
| `ui.move` | `{"path", "widget", "delta"}` o `{"path", "widget", "parent", "index"}` |
| `ui.set` / `ui.get` | `{"path", "widget"?, "field", "value"?}`: campi `id`, `kind`, `kind.<parametro>`, `class`, `focus`, `style.<campo>`, `bind`, `on_click`, `on_change`; senza `widget` quelli del documento |
| `ui.undo` / `ui.redo` | `{"path"}` |
| `ui.save` / `ui.revert` | `{"path"}`: scrive la bozza nel Content / la butta |
| `ui.preview` | `{"path", "language"?, "resolution"?: [w, h] \| null, "select_mode"?}` |

```powershell
oxide editor ui.open '{"path": "ui/hud.oxui"}' --port 17832
oxide editor ui.set '{"path": "ui/hud.oxui", "id": "coins", "field": "style.font_size", "value": 34}' --port 17832
```

## BRP

Costanti in `oxide_protocol::ui::methods`.

| metodo | parametri | risposta |
|---|---|---|
| `oxide.ui.roots` | — | radici (documento, strato, schermata, coperta, attiva, errori), lingua, scala, focus |
| `oxide.ui.tree` | `{"root"?: bit, "path"?: documento}` | widget con indirizzo, id, tipo, rettangolo, valore, focus |
| `oxide.ui.preview` | `{"path", "document"?, "language"?, "resolution"?: [w, h], "selected"?, "solo"?, "select_mode"?}` | anteprima del UI Editor; `{"path": null}` la toglie |
| `oxide.ui.pick` | `{"x", "y"}` (pixel fisici) | il widget dell'anteprima sotto il punto |
| `oxide.ui.poll` | — | anteprima attiva, widget cliccato, errore |
| `oxide.ui.language` | `{"language"?}` | lingua corrente e disponibili |
| `oxide.ui.open` / `oxide.ui.close` | `{"path"}` / — | apre/chiude schermate |
| `oxide.ui.click` | `{"id"}` o `{"root", "widget"}` | attiva un widget |
| `oxide.ui.navigate` | `{"input": "up" \| "down" \| "left" \| "right" \| "confirm" \| "back" \| "next_tab" \| "previous_tab"}` | focus |
| `oxide.ui.settings` | — | `GameSettings` |

## Test

`cargo test -p oxide_ui` comprende un'app Bevy vera senza finestra di sistema (`tests/ui_app.rs`): costruzione dei documenti, binding nei due sensi, liste generate, dropdown su enum, schermate impilate e indietro, navigazione, cambio di lingua, hot reload ed errori di sintassi.
