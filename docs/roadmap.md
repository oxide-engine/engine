# Da fare

Cose decise o segnalate, non ancora cominciate.

## String table

Oggi una string table (`.oxloc`) è un elenco di testi per una lingua, senza
controlli. Da aggiungere:

- **Riferimenti**: per ogni testo, dove si usa (documenti UI, codice del gioco,
  livelli), con un click per arrivarci. Rinominare una chiave aggiorna chi la usa.
- **Mancanti**: chiavi usate ma non scritte, e testi non ancora tradotti in una lingua.
- **Inutilizzate**: chiavi che nessuno usa più, da togliere insieme.
- Un editor a tabella: una riga per chiave, una colonna per lingua, filtro sui
  mancanti, esportazione e importazione per i traduttori.

## Packaging

- Stima del tempo dai package precedenti dello stesso progetto, non solo da come
  sta andando quello in corso.
- I livelli salvati nell'editor non entrano nel gioco distribuito.

## Rendering

- Facet non disegna i materiali a grafo.
- Patina non è provata senza ray tracing.

## Animazione

- I piedi non si appoggiano alle pendenze.
- Un modello con scheletro creato dal codice del gioco resta senza animazione
  dopo aver ricaricato una scena salvata.

## Altro

- Il codice Rust del gioco si ricompila e riparte, ma non si aggiorna a caldo.
- Chiudere l'editor mentre il gioco carica il livello può richiedere più di 10 s,
  invece di 1. Causa non trovata: fermare il gioco prima di chiudere le finestre
  non basta.
