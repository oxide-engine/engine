# Giro dell'editor da utente

Ultimo giro: 3 dicembre 2026, build di debug dell'editor, RTX 4080, Vulkan.

Progetti provati:

- **Tour Game**: un progetto nuovo creato dal Project Browser con il template Third Person.
- **Gameplay Demo**: `games/gameplay_demo`.
- **Sponza**: i contenuti di New Sponza con il gioco di `games/sponza`.

Come si è provato:

- **clic**: clic e tasti mandati alla finestra dell'editor, poi uno screenshot.
- **API**: i comandi del controllo dell'editor, gli stessi che usano i menu, con la verifica dell'effetto sulla scena.
- **test**: test automatico nel repository.

Esito: ✅ funziona, 🔧 era rotto ed è corretto, ⚠️ funziona con un limite, ➖ non provato.

## Progetti e avvio

| Voce | Esito | Come |
|---|---|---|
| Creare un progetto dal Project Browser e aprirlo | ✅ | clic |
| Aprire una cartella che non è un progetto | 🔧 il messaggio ora dice che non è un progetto Oxide | clic, testo nuovo non rivisto a schermo |
| "Remove from list" | ✅ | clic |
| Riavvio dell'editor: ultima scena, documenti e disposizione | 🔧 prima riapriva la scena di partenza | API e screenshot |
| Cambio di progetto con modifiche non salvate (Save, Don't Save, Cancel) | 🔧 | clic |
| Uscita con scena e documento modificati insieme | 🔧 | clic |

## Menu

| Voce | Esito | Come |
|---|---|---|
| File, Edit, Add, Window, Build, Help: voci, icone, scorciatoie, voci disattivate | ✅ | clic |
| Esc chiude il menu aperto | 🔧 | clic |
| Il menu copre il livello solo dov'è | 🔧 l'apertura oscurava il viewport per un istante | clic |
| Menu e sottomenu sopra il gioco, senza regioni nere: File, Add, Window, Visualize, Show, Stats, destro nell'Outliner, elenco delle schede | 🔧 il gioco si ritagliava a misura stimata | clic |
| Command Palette con un menu aperto | 🔧 il menu restava aperto | clic |
| Editor Preferences, Keyboard Shortcuts, About | ✅ | clic |
| Preferences: "Reset to Defaults" tiene progetti recenti e disposizione | 🔧 | clic |

## Livello

| Voce | Esito | Come |
|---|---|---|
| Ogni voce di Add: crea, annulla, ripeti, annulla | ✅ sui tre progetti | API |
| Duplica, copia, incolla, rinomina, modifica di un campo con annulla e ripeti | ✅ sui tre progetti | API |
| View mode e tutte le voci di Visualize | ✅ | API |
| Menu Show (collider, navmesh, griglia, gizmo) | ✅ | API |
| File > New Scene: luce e camera, con la domanda di salvataggio se serve | 🔧 mancava | clic |
| Frame Selected (F): dal viewport e dall'Outliner; non scrivendo in un campo, non durante il Play | 🔧 mancava | clic |
| Salvare la scena, modificarla, ricaricarla, confrontarla | 🔧 i glTF creati dal codice del gioco (Sponza) tornavano invisibili | API, screenshot, test |
| Play e Stop per cinque volte, la scena torna com'era | ✅ sui tre progetti | API |
| Eject e Possess, bordo e scritta che dicono che cosa si controlla | ✅ | API e screenshot |
| Un pannello sopra il viewport durante il Play | 🔧 il viewport diventava tutto verde o blu | screenshot |
| Il gioco si chiude di colpo: il livello riparte com'era | ✅ in 4 s, con avviso e selezione | processo chiuso per PID |
| L'editor si chiude di colpo: "Recover" alla riapertura | ✅ | processo chiuso per PID |
| I suoni finiscono allo Stop e ripartono al Play | 🔧 | API, test |
| Dopo Eject si ascolta ancora dalla camera del gioco | ✅ | API |

## Pannelli

| Voce | Esito | Come |
|---|---|---|
| I 12 pannelli: mostra, stacca, riaggancia, chiudi, riapri | ✅ | API |
| Output Log come cassetto e come pannello | ✅ | API |
| Output Log: selettore Editor / Package, nel pannello e nel cassetto | ✅ nuovo | clic |
| Output Log: una riga col nome del progetto a ogni apertura | ✅ nuovo | API e screenshot |
| Avvisi in basso a destra, sopra il gioco e sopra il cassetto; chiusura, campanellina, attività in corso | ✅ nuovo | clic |
| Avviso di compilazione fallita | ✅ nuovo | gioco con un errore, API |
| Avvisi di salvataggio e di import falliti | ➖ scritti, guasto non provocato | |
| Details: prima le cose da modificare, i dati calcolati in "Advanced" | 🔧 | screenshot |
| Campi numerici come another engine (`number_box.rs`), in Details, materiali, effetti, terreno: barra bianca con min e max, che parte dallo zero se l'intervallo va sotto e sopra; quadrante per gli angoli; larghi quanto il numero, i vettori vanno a capo se non c'è spazio; nomi leggibili ("Overlap Proportion") | ✅ nuovo (5 dicembre) | screenshot e test |
| Campi numerici: trascinare lungo la barra (la segue il mouse), clic per scrivere | ⚠️ conti coperti dai test, non trascinati a mano | test |
| Colori: campione grande a sinistra, canali R, G, B, A uno per riga | ✅ nuovo | screenshot |
| Proprietà a tabella (colonna dei nomi, linee fra le righe) in Details, materiali, istanze, effetti, terreno, Import Settings; titoli di sezione in grassetto | ✅ nuovo | screenshot |
| Font dell'interfaccia: Lato (predefinito) o Roboto, in Editor Preferences | ✅ nuovo | screenshot |
| Details (anche Lights e Render Settings): ricerca rapida su componenti e righe | ⚠️ filtro coperto dai test, casella vista; non scritto a mano | test e screenshot |
| Content Browser: più filtri per tipo insieme (Ctrl+clic) | ⚠️ filtri multipli provati via API, il Ctrl+clic non premuto a mano | API e screenshot |
| Landscape: con il mouse sui valori del pennello il cerchio si vede al centro del viewport (o sul primo terreno sotto il centro) | ⚠️ anteprima del gioco vista; il passaggio del mouse sul pannello non provato a mano | screenshot |
| Colonna dei nomi uguale in tutte le righe, trascinabile dal divisorio, ricordata nelle preferenze | ⚠️ allineamento visto; trascinamento non provato a mano | screenshot |

## Asset

| Voce | Esito | Come |
|---|---|---|
| Aprire e chiudere un asset di ogni tipo presente | ✅ sui tre progetti | API |
| Materiale: nuovo, modifica, salva, assegna a una mesh, annulla, ripeti | ✅ | clic e API |
| Create: ricerca, nome, cartella, materiale di partenza | ✅ nuovo | clic |
| Create: livello, materiale, istanza, funzione, effetto, macchina a stati, interfaccia, tema, testi; si aprono tutti | ✅ nuovo | API e screenshot |
| Destro su un asset: Rename aggiorna chi lo usa (il codice del gioco no: lo dice un avviso) | ✅ nuovo | clic |
| Destro su un asset: Duplicate; Delete con l'elenco di chi lo usa, nel Cestino con il file di accompagnamento | ✅ nuovo | clic |
| Destro su un asset: Open, Show in Explorer, Create Material Instance | ➖ voci viste, non premute | screenshot |
| Reference Viewer: asset, entità del livello, codice; colonne con la direzione, frecce, profondità, Level/Code (7 dicembre) | ✅ nuovo | API e screenshot |
| Reference Viewer col mouse: destro su asset ed entità, doppio clic, trascinamento, rotella, Indietro/Avanti | ⚠️ scritto, non provato a mano | |
| Outliner: lo script Tarsia di un'entità accanto al nome; il menu col destro senza le voci Add, con Show References | ✅ nuovo | API e screenshot |
| File di progetto `.oxideprj`: si apre dal file (`--project <file>`, la riga di comando dell'associazione), il gioco trova il progetto; Windows risolve comando e icona (`AssocQueryString`) | ✅ nuovo | API e registro |
| Doppio clic su un `.oxideprj` in Esplora risorse; Editor Preferences → Project files (*Use This Editor*) | ⚠️ non provati a mano | |
| Outliner: cartelle (crea, rinomina, annida, elimina con il contenuto che sale), annulla e ripeti, salvate nel livello, dopo il riavvio del gioco e Play/Stop (7 dicembre) | ✅ nuovo | API e screenshot |
| Outliner col mouse: menu delle cartelle, trascinamento su cartelle e nel vuoto, doppio clic e F2 per rinominare | ⚠️ non provati a mano | |
| Details: Script Settings di un'entità con uno script Tarsia (barra da `@range`, unità, tooltip dal `///`, pallino e reset sui valori cambiati); la modifica arriva allo script in esecuzione, annulla e reset al valore dello script (8 dicembre) | ✅ nuovo | API, Play e screenshot |
| Lens flare: abbagliamento e riflessi verso il sole, spariscono se un oggetto copre il sole; ombre delle nuvole anche nella nebbia d'altezza (8 dicembre) | ✅ nuovo | API e screenshot |
| Mentre il gioco si compila: avviso fisso (senza chiusura) con il logo che si costruisce a blocchetti, a serpentina dal basso, e la percentuale; sparisce da solo a compilazione finita (8 dicembre) | ✅ nuovo | API e screenshot |
| Istanza di un materiale | 🔧 senza un materiale selezionato il pulsante sembrava non fare nulla | clic |
| Anteprima di un'istanza riaperta | 🔧 mostrava l'asset di prima | screenshot |
| Particelle del livello nelle anteprime degli asset | 🔧 non compaiono più | screenshot |
| Testi del gioco (`.oxloc`): modifica, salva, aggiornamento nel gioco | 🔧 prima erano in sola lettura | clic |
| Animazioni: rinomina, salva, annulla | ✅ | clic |

## Distribuzione

| Voce | Esito | Come |
|---|---|---|
| Package Project (Shipping, zip) di un progetto nuovo | ✅ zip di 32 MB, circa 18 minuti la prima volta | API |
| Package: avviso con avanzamento, poi l'esito che resta finché non lo si chiude; log a parte con inizio e fine | ✅ nuovo, anche con un package fallito | clic e API |
| Il gioco distribuito si avvia da solo, con menu, personaggio, materiali ed effetti | ✅ | avviato dalla cartella del pacchetto |

## Limiti noti

- **I livelli salvati nell'editor non entrano nel gioco distribuito**: il gioco parte dalla scena creata dal suo codice. Manca la scelta della scena iniziale del progetto.
- **Non spiegato**: una volta su tre, con modifiche non salvate e l'avviso "Recover" in vista, il clic su un altro progetto nel Project Browser non ha mostrato la domanda di salvataggio, e da lì la finestra del browser non rispondeva più. Riprovato con la versione nuova, con clic simulati, per otto volte: non è più successo, ma la causa non è nota. Da ora la domanda si apre sul Project Browser e non sull'editor dietro, ce n'è una sola alla volta, e un errore nell'aprirla finisce nell'Output Log.
- Un glTF animato creato dal codice del gioco si salva come riferimento al file, e al caricamento torna intero. Se gli è stato attaccato qualcosa (una spada alla mano) si salvano i pezzi, e allora torna fermo.
- Due entità nello stesso punto sfarfallano: non è un difetto dell'editor.
