# Da fare

Cose decise o segnalate, non ancora cominciate.

## Rendering

- Facet non disegna i materiali a grafo trasparenti: restano mesh normali. I Masked e quelli con World Position Offset passano sempre dal raster hardware (manca un raster software per grafo); per il LOD dei cluster spostati conta la mesh ferma.

- Nuvole volumetriche: le ombre a terra valgono solo sulle camere deferred (le mesh forward e il bake delle probe non le prendono); nel GI di Patina sono una media, non una mappa. Per le mesh forward la strada è il `DirectionalLightTexture` di Bevy (un "cookie" sul sole, valido per tutti i materiali), ma richiede le feature `pbr_light_textures` e i clustered decal (ricompilazione di Bevy per tutti, binding array sulla GPU) e una scala sul transform del sole che va provata con le cascate delle ombre: rimandato al prossimo aggiornamento di Bevy. Le texture di Ultra Dynamic Sky (il volume delle formazioni, il profilo per quota) sono compresse con Oodle nei `.uasset`: per usarle vanno esportate da another engine aprendo another project.
- Nebbia d'altezza: oltre `distance` (800 m di default) la nebbia finisce di colpo; vista dall'alto, sul terreno lontano disegna un arco. Va estesa fino alla superficie con lo spessore ottico analitico, come fa another engine.
- Tooltip sopra il viewport: ora coprono il gioco (`ui::tooltip` con `occlude`, e i pulsanti di gpui-component della barra del viewport hanno il tooltip su un contenitore), ma non è provato col mouse. I tooltip interni di altri componenti di gpui-component (fuori da quella barra) restano sotto.

## Altro

- Il codice Rust del gioco si ricompila e riparte, ma non si aggiorna a caldo.
