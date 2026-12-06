# Da fare

Cose decise o segnalate, non ancora cominciate.

## Rendering

- Facet non disegna i materiali a grafo trasparenti: restano mesh normali. I Masked e quelli con World Position Offset passano sempre dal raster hardware (manca un raster software per grafo); per il LOD dei cluster spostati conta la mesh ferma.
- Patina non è provata senza ray tracing.

## Altro

- Il codice Rust del gioco si ricompila e riparte, ma non si aggiorna a caldo.
