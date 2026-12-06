# Da fare

Cose decise o segnalate, non ancora cominciate.

## Rendering

- Facet non disegna i materiali a grafo trasparenti: restano mesh normali. I Masked e quelli con World Position Offset passano sempre dal raster hardware (manca un raster software per grafo); per il LOD dei cluster spostati conta la mesh ferma.

- Nuvole volumetriche da tarare: il canale della forma dopo il rimappaggio sta fra 0,72 e 0,84 (test ignorato `clouds_noise::percentili`), quindi con `coverage` 0,45 il cielo è quasi tutto coperto. Va normalizzata la forma prima della soglia, poi riprovate le forme, il costo (con 64 campioni), e la luce controsole e al tramonto. Mancano le ombre delle nuvole a terra.
- Tooltip sopra il viewport: ora coprono il gioco (`ui::tooltip` con `occlude`, e i pulsanti di gpui-component della barra del viewport hanno il tooltip su un contenitore), ma non è provato col mouse. I tooltip interni di altri componenti di gpui-component (fuori da quella barra) restano sotto.

## Altro

- Il codice Rust del gioco si ricompila e riparte, ma non si aggiorna a caldo.
