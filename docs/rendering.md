# Rendering: impostazioni, effetti, cielo, ora del giorno, nebbia, decal, probe, materiali

Il resto del renderer di Oxide oltre a Facet (geometria) e Patina (illuminazione globale): post-processing, cielo, nebbia. Tutto passa da componenti di dati salvati nella scena e modificabili dall'editor; il codice è in `crates/oxide_render/src/settings.rs`.

## Impostazioni di rendering (`RenderSettings`)

Un componente con tutte le impostazioni di una vista:
- **su una camera** vale per quella camera;
- **su un'entità senza camera** (di solito "Render Settings") vale per tutte le camere 3D che non hanno le loro, come un volume di post-processing globale di Unreal;
- senza nessuna delle due, le camere restano come le ha create il gioco.

La camera dell'editor segue le impostazioni della camera del gioco (o le globali): il viewport mostra quello che vedrà il gioco.

| Gruppo | Campi | Diventa in Bevy |
|---|---|---|
| `tonemapping` | `TonyMcMapface` (default), `AgX`, `AcesFitted`, `BlenderFilmic`, … | `Tonemapping` |
| `exposure` | `mode` `Manual`/`Auto`, `ev100`, intervallo e velocità dell'automatica | `Exposure`, `AutoExposure` |
| `bloom` | `enabled`, `intensity`, `low_frequency_boost`, `threshold`, `threshold_softness`, `mode` | `Bloom` |
| `ambient_occlusion` | `enabled`, `quality`, `radius`, `thickness` | `ScreenSpaceAmbientOcclusion` |
| `anti_aliasing` | `None`, `Fxaa`, `Smaa` (default), `Taa` | `Fxaa`, `Smaa`, `TemporalAntiAliasing` |
| `color_grading` | esposizione, temperatura, tinta, hue, saturazione; saturazione, contrasto, gamma, gain e lift per ombre, toni medi e luci | `ColorGrading` |
| `sky` | `mode` `None`/`Atmosphere`, colore del suolo, disco del sole, luce ambiente dal cielo | `Atmosphere`, `AtmosphereSettings`, `AtmosphereEnvironmentMapLight`, `SunDisk` |
| `fog` | `enabled`, colore, colore verso il sole, `falloff` `Linear`/`Exponential`/`ExponentialSquared`/`Atmospheric`, `start`, `end`, `density`, `visibility` | `DistanceFog` |
| `volumetric_fog` | `enabled`, luce ambiente, passi, jitter | `VolumetricFog` sulla camera, `VolumetricLight` sul sole |
| `clouds` | `enabled`, `coverage`, `density`, `bottom_altitude`, `thickness`, colore, `sun_intensity`, `multiple_scattering`, `shadow_strength`, `ambient_color`, `ambient_intensity`, vento, `shape_size`, `detail_size`, `detail_strength`, `distance`, `steps` | pass di Oxide (`clouds.rs`); `VolumetricFog` sulla camera per la profondità |
| `height_fog` | `enabled`, `density`, `base_height`, `falloff`, colore, luce del cielo (colore e lux), `sun_intensity`, `local_lights_intensity`, `anisotropy`, `steps` | pass di Oxide (`height_fog.rs`); `VolumetricFog` sulla camera per la profondità |
| `depth_of_field` | `enabled`, `style` `Gaussian`/`Bokeh`, `focal_distance` (m), `aperture_f_stops`, `sensor_height_mm`, `max_blur` (px), `max_depth` (m) | `DepthOfField` |
| `motion_blur` | `enabled`, `shutter_angle` (0,5 = 180°), `samples` per lato | `MotionBlur` (aggiunge il prepass dei motion vector) |
| `chromatic_aberration` | `enabled`, `intensity` (frazione dello schermo), `max_samples` | `ChromaticAberration` |
| `vignette` | `enabled`, `intensity`, `radius`, `smoothness`, `roundness`, `center`, `edge_compensation`, `color` | `Vignette` |
| `lens_distortion` | `enabled`, `intensity` (+ barile, − cuscinetto), `scale`, `multiplier`, `center`, `edge_curvature` | `LensDistortion` |
| `film_grain` | `enabled`, `intensity`, `size` (px), `highlights` (quanta grana resta nelle luci) | pass di Oxide (`film_grain.rs`), dopo tonemapping e antialiasing |
| `lens_flare` | `enabled`, `intensity`, `glare` e `glare_size` (abbagliamento a raggi attorno al sole), `ghosts` e `ghost_count` (riflessi delle lenti, fino a 8), `halo`, `tint` | pass di Oxide (`lens_flare.rs`), in HDR dopo il bloom: la forza la dà la luminosità della scena attorno al sole sullo schermo, quindi un sole coperto da un muro o dalle nuvole non fa flare; spento nelle viste Unlit e Wireframe |
| `screen_space_reflections` | `enabled`, `thickness`, `steps`, `refine_steps`, `max_roughness` (riflesso pieno sotto), `fade_roughness` (niente oltre) | `ScreenSpaceReflections`, solo sulle camere deferred |
| `contact_shadows` | `enabled`, `length`, `thickness`, `steps` | `ContactShadows`, per le luci con `contact_shadows_enabled` |

Note:
- Bloom, esposizione automatica e cielo fisico accendono l'HDR della camera; SSAO e TAA spengono l'MSAA (le camere deferred lo sono già).
- TAA usa i motion vector, anche quelli scritti da Facet.
- `ColorGrading` di Bevy non si può salvare (contiene un `Range`): `color_grading` ne è una copia con gli stessi campi. La temperatura è molto sensibile: ±0,1 è già un viraggio evidente.
- Tutto funziona con il percorso deferred, Facet e Patina.
- Gli effetti di lente e di schermo (`settings/post.rs`) sono spenti di default e le scene salvate prima li caricano spenti. I riflessi in screen space vogliono il G-buffer: sulle camere forward non si accendono (aggiungerli farebbe passare la camera al prepass deferred). Le contact shadows valgono solo per le luci che le chiedono (`contact_shadows_enabled`, nel pannello Lights).
- La vista dell'editor in Unlit e Wireframe spegne nebbie ed effetti di lente; con qualità degli effetti più bassa riduce i passi di height fog, SSR e motion blur, e in Low spegne SSR e contact shadows.
- **Scalabilità del gioco** (console variables `r.*`, `crates/oxide_render/src/scalability.rs`): limiti che valgono per tutte le camere e non cambiano mai l'aspetto scelto nella scena, solo il tetto del costo. A default non tolgono niente. Con i limiti della vista dell'editor vale sempre il più basso. Elenco e uso in [console-variables.md](console-variables.md).
  - Nuvole: `r.clouds.max_steps` (passi), `r.clouds.shadows` (0 = niente ombre a terra, il pass non gira).
  - Nebbia d'altezza: `r.height_fog.max_steps`.
  - Riflessi in screen space: `r.ssr.enabled`.
  - Contact shadows: `r.contact_shadows.enabled`.
  - Motion blur: `r.motion_blur.max_samples` (0 lo spegne).
  - SSAO: `r.ssao.max_quality` (`Low`, `Medium`, `High`, `Ultra`).
  - Ombre: `r.shadows.directional_map_size`, `r.shadows.point_map_size` (potenze di due; fanno da base anche ai livelli Medium e Low della vista dell'editor).
  - GI: `r.patina.*`.

### Cielo fisico

Con `sky.mode = Atmosphere`:
- il renderer crea un'entità interna "Atmosphere" (il pianeta, centro a −6360 km su Y, suolo a y = 0), nascosta all'editor e non salvata;
- il sole è la `DirectionalLight` più intensa della scena: riceve il disco (`SunDisk`) e, con la nebbia volumetrica, la `VolumetricLight`; se la luce cambia, il disco passa alla nuova;
- `environment_lighting` genera dalla atmosfera la luce ambiente e i riflessi.

Il cielo è fisico: con il sole in lux realistici (100 000 lux) serve un'esposizione da esterno (`ev100` ≈ 14–15) o quella automatica. Per ora solo l'atmosfera terrestre: quella marziana di Bevy vuole una texture di fase della polvere.

### Nebbia volumetrica

La nebbia volumetrica sta dentro le entità con `FogVolume` (componente di Bevy, salvato nella scena): la scatola è il `Transform` dell'entità (scala = dimensioni). `volumetric_fog.enabled` la accende sulla camera e dà la `VolumetricLight` al sole; una `VolumetricLight` messa dal gioco resta sua.

### Nebbia d'altezza

![Nebbia d'altezza controluce su FacetTest: le ombre del fogliame sulle scogliere e delle piante diventano raggi](rendering/nebbia-altezza.png)

`height_fog` è l'Exponential Height Fog di Unreal con la Volumetric Fog accesa: una nebbia ovunque, densa in basso e sempre più rada salendo, illuminata dal sole con le sue ombre. Fra alberi o colonne il sole disegna i raggi di luce. Non servono scatole.

- **Forma**: la densità a quota y è `density · exp(−falloff · (y − base_height))`. Sotto `base_height` cresce, al più di 8 volte. Con `falloff` 0,2 la densità si dimezza ogni 3,5 m; con 0,02 ogni 35 m.
- **Luce**: il sole (la prima `DirectionalLight`) con le cascate delle sue ombre, la fase di Henyey-Greenstein (`anisotropy`: 0 uniforme, verso 1 un alone attorno al sole) e l'attenuazione della nebbia fra il punto e il sole. Le luci puntiformi e spot entrano anche loro, con le loro ombre e la stessa fase: si leggono dai cluster di Bevy, quindi ogni punto guarda solo le luci vicine. `local_lights_intensity` le moltiplica (0 le toglie dalla nebbia). Il cielo è una luce uniforme di `ambient_intensity` lux, del colore `ambient_color`. `color` è quanto la nebbia diffonde.
- **Come si disegna**: un pass a schermo intero dopo la luce e prima del post-processing (`crates/oxide_render/src/height_fog.rs`). Ogni pixel segue il suo raggio fino alla superficie, o sul cielo finché esce dalla nebbia (oltre la quota a cui la densità è sotto e⁻¹⁶ di quella di base; un raggio orizzontale o verso il basso non ne esce mai, e all'orizzonte la nebbia copre tutto). Non c'è una distanza oltre cui la nebbia finisce: come l'Exponential Height Fog di Unreal, il terreno lontano e l'orizzonte sfumano senza bordo, anche visti dall'alto. Il raggio ha due parti:
  - la marcia, `steps` tratti fino a dove finiscono le cascate delle ombre del sole (`maximum_distance` della `CascadeShadowConfig`, fra 128 m e 2 km; 256 m senza un sole con le ombre): tre quarti nei primi 64 m, più fitti vicino alla camera, il resto fino in fondo. Qui stanno i coni delle spot, i raggi fra le ombre e le luci puntiformi. Il punto di partenza ha un rumore per pixel che cambia a ogni frame: con TAA sparisce, con SMAA resta una grana fine;
  - la coda, sei tratti che crescono in progressione geometrica da lì alla fine del raggio, senza le luci puntiformi e spot.

  Lo spessore ottico di ogni tratto è l'integrale esatto della densità, in forma chiusa (anche sotto la base, dove la crescita è limitata), quindi anche i tratti di chilometri sono giusti. La luce di un tratto si prende alla quota dove la densità vale la sua media, cioè dove sta la nebbia del tratto: guardando giù dall'alto, lo strato sul terreno prende la luce del sole che arriva fin lì.
- **Altro**: pensata per il percorso deferred, Facet e Patina, con o senza MSAA (provata dal vivo con Facet, il deferred e Patina su FacetTest e PatinaTest; con MSAA non ancora). La camera prende la `VolumetricFog` di Bevy, che rende leggibile la profondità; le scatole di `FogVolume` si vedono solo con `volumetric_fog.enabled`. Le impostazioni si risolvono per camera (proprie o globali) nell'estrazione: nessun componente in più sulle camere del gioco.
- **Costo**: circa 0,3 ms con 32 tratti in un viewport di 1330×610 (RTX 4080, FacetTest: 147 → 142 FPS). La coda fino alla superficie non costa di più: in `terrain_demo --bench` con la nebbia accesa (2000×1125, 32 tratti, RTX 4080, tre giri per versione) il pass vale 1,6–1,8 ms con la vecchia nebbia che finiva a 800 m e 1,3–2,0 ms con quella nuova, dentro il rumore delle frequenze della GPU; il frame resta fra 11,6 e 13,9 ms in entrambi i casi. Lo span `height_fog` del profiler misura il pass.
- **Limiti**: solo il primo sole; la luce delle luci puntiformi e spot non si attenua nella nebbia fra la luce e il punto (va bene finché la nebbia è leggera attorno alla luce); la luce del cielo non tiene conto dell'occlusione.

### Nuvole volumetriche

`clouds` sono le Volumetric Clouds di Unreal (`crates/oxide_render/src/clouds.rs`, `clouds.wesl`, rumore in `clouds_noise.rs`): uno strato fra `bottom_altitude` e `bottom_altitude + thickness`, sulle sfere concentriche alla Terra dell'atmosfera, quindi all'orizzonte scende come il cielo vero.
- **Forma**: una texture 3D 128³ che si ripete, generata sulla CPU in un thread la prima volta che una scena accende le nuvole (meno di un secondo); finché non c'è non si disegnano. Il canale della forma (Perlin-Worley eroso dal Worley) è equalizzato, quindi `coverage` è davvero la frazione di cielo nuvoloso (0,35 = cumuli sparsi). Una fetta larga dello stesso rumore fa da mappa del tempo, come in Ultra Dynamic Sky: dove è più nuvoloso i cumuli salgono fino in cima allo strato, altrove restano bassi e piatti, e la base cambia quota da nuvola a nuvola. `shape_size`, `detail_size`, `detail_strength` (i dettagli si vedono solo nella metà più vicina di `distance`); il vento (`wind_direction`, `wind_speed`) le sposta.
- **Luce**: il primo sole, passato per la trasmittanza dell'atmosfera di Bevy (le nuvole si scaldano al tramonto e si spengono sotto l'orizzonte), con l'ombra delle nuvole stesse (sei campioni verso il sole). Diffusione singola con la fase a due lobi (l'alone attorno al sole e i bordi dorati controsole), diffusione multipla come luce quasi uniforme che penetra di più (`multiple_scattering`: 0 le fa scure dentro). Il cielo è una luce del colore `ambient_color` per `ambient_intensity` in frazione del sole, più chiara in cima. Lontano (`distance`) sfumano nel cielo.
- **Come si disegna**: pass a schermo intero dopo la luce e prima della nebbia d'altezza, in una texture propria, sopra il cielo e la geometria più lontana delle nuvole. Nel vuoto il raggio fa passi doppi e guarda solo la forma; quando entra in una nuvola torna indietro di un passo e prosegue fitto con i dettagli. `steps` campioni al più, con un punto di partenza diverso a ogni frame.
- **Accumulo temporale**: il frame nuovo si mescola con la storia (90%) riproiettata per direzione (le nuvole sono a chilometri: conta dove guardava la camera, non dove stava), stretta fra minimo e massimo dei vicini nel frame nuovo perché non restino scie. I bordi sono lisci anche con SMAA o senza antialiasing (`cloud_resolve.wesl`).
- **Ombre a terra**: ogni frame una mappa d'ombra 512² di 20 km di lato attorno alla camera, vista dal sole con la stessa densità delle nuvole (`clouds.wesl::shadow_map`). Dopo la luce deferred (e il GI di Patina) un pass ricalcola dal G-buffer la luce del primo sole, con le sue ombre, come fa Bevy, e ne toglie la parte che le nuvole fermano: è la "light function" di Unreal (`cloud_shadows.wesl`). `shadow_strength` la regola (0 = niente ombre). Anche la nebbia d'altezza legge la stessa mappa: il sole che la illumina cala sotto le nuvole, e fra una nuvola e l'altra si vedono i raggi. Solo sulle camere deferred; le mesh forward non le prendono (vedi la roadmap). Il GI di Patina non legge la mappa: il sole che illumina le card cala della parte media coperta (`CloudsSettings::average_sun_transmittance`).
- **Probe**: il bake delle reflection probe vede il cielo fisico, la nebbia d'altezza e le nuvole delle impostazioni globali (camere `SceneCapture`), senza post-processing e senza ombre delle nuvole (il bake è forward).
- **Stato**: provate su FacetTest con il cielo fisico, di giorno e al tramonto, verso il sole e di spalle, con le ombre su un piano di 8 km e la camera che gira (niente scie), e con il bake di una probe (`docs/rendering/nuvole-giorno-tramonto.jpg`, `docs/rendering/nuvole-ombre-a-terra.jpg`). Costo: dentro il rumore della misura in un viewport di 1390×615 (RTX 4080, 7,0–7,3 ms a frame con e senza nuvole e ombre).

![Nuvole lisce con l'accumulo e le loro ombre sul terreno](rendering/nuvole-ombre-a-terra.jpg)

![Nuvole di giorno e al tramonto verso il sole](rendering/nuvole-giorno-tramonto.jpg)

## Cielo del livello (`Sky`)

L'entità **Sky** (menu *Add → Sky*, `entity.create kind=sky`) è l'attore di Ultra Dynamic Sky: ora del giorno e meteo in un posto solo (`crates/oxide_render/src/sky.rs`). Uno per livello; se ce ne sono di più vale il primo. Se la scena non ha una `DirectionalLight`, *Add → Sky* crea anche il "Sun".

- **Sole**: dall'ora (`time_of_day`, 0–24), dal giorno dell'anno (`day_of_year`) e dalla latitudine (`latitude`, le Canarie di default) si calcola dove sta il sole, con declinazione e angolo orario. La `DirectionalLight` più intensa si gira lì: `sun_illuminance` lux di giorno, sfuma a zero sotto l'orizzonte. `north` ruota il percorso del sole attorno al livello (0 = il nord verso −Z, il sole sorge a +X).
- **Tempo che scorre**: con `day_length_minutes` > 0 l'ora avanza col tempo del gioco (un giorno intero in quei minuti reali). Fuori da Play il gioco è in pausa e l'ora resta ferma.
- **Meteo**: `weather` sceglie un preset (Clear, Partly Cloudy, Cloudy, Overcast, Foggy) che decide la copertura delle nuvole e la nebbia d'altezza in più. Cambiando preset si passa dall'uno all'altro in `weather_transition` secondi (subito se il gioco è in pausa).
- **Strato sopra le Render Settings**: il cielo non scrive nelle `RenderSettings` della scena. Ne calcola uno strato (`SkyLayer`) che si applica alle impostazioni risolte di ogni camera, delle probe e di Patina: cielo fisico acceso, nuvole accese con la copertura del meteo, densità della nebbia d'altezza aumentata. Forma e colori delle nuvole, esposizione e post-processing restano quelli delle Render Settings. Togliere la Sky riporta la scena com'era.

## Decal (`Decal`)

Componente su un'entità dedicata (`crates/oxide_render/src/decals.rs`):
- `kind`:
  - `Forward` (default): un quad nel piano XZ dell'entità (1×1 m, scalato dal `Transform`) che proietta lungo Y. Si disegna dopo la luce sopra la profondità della scena, quindi vale anche sui pixel di Facet e con Patina. `depth_fade` è la distanza dal piano oltre la quale la superficie non lo prende più; il default è 0,5 m, contro gli 8 di Bevy, che lasciano il quad visibile anche nel vuoto.
  - `Clustered`: un cubo 1×1×1 che proietta lungo −Z, applicato nel materiale delle mesh di Bevy (forward e deferred). **Non arriva sui pixel di Facet**, che scrive il G-buffer da sé.
- `image`: percorso di una texture del Content (`decals/crepa.png` carica `decals/crepa.ktx2`, l'importata); vuota = solo colore. La texture deve essere importata, quindi usata da un materiale o non saltata dall'import.
- `color` moltiplica l'immagine; l'alpha regola l'opacità.

## Reflection probe (`ReflectionProbe`)

Un volume (cubo 1×1×1 scalato dal `Transform`): le superfici dentro prendono riflessi e luce ambiente dalla sua cubemap, filtrata sulla GPU da Bevy (`GeneratedEnvironmentMapLight`). Campi: `cubemap` (percorso `.ktx2` nel Content), `intensity` (cd/m²), `bake_resolution`.

**Bake** (`oxide.render.bake_probe {entity}`):
1. Sei camere HDR a 90° nella posizione della probe, senza tonemapping né impostazioni di rendering, rendono la scena per 30 frame, il tempo che Facet carichi le pagine e Patina aggiorni la luce.
2. Le immagini si leggono dalla GPU e si riproiettano in una cubemap RGBA16F. Ogni texel prende la direzione della tabella delle facce e la porta nel mondo come la campiona Bevy (Z negata, poi rotazione della probe).
3. La cubemap si salva come KTX2 non compresso in `Content/probes/<nome>.ktx2` e la probe la usa subito dalla memoria.
4. Dopo l'import (i `.ktx2` del Content si copiano così come sono) la probe la carica dal file.

`oxide.render.state` riporta l'ultimo bake (finito, errore).

I gizmo e la griglia dell'editor stanno sul render layer 31 (`oxide_remote::editor::EDITOR_RENDER_LAYER`), visto solo dalla camera dell'editor: il bake (e le camere del gioco) non li vedono. Limiti: niente parallasse né fusione fra probe oltre a ciò che fa Bevy.

## Materiali custom (`ShaderMaterial`)

Per i materiali disegnati come grafo di nodi (`.oxmat`, con parametri, istanze e anteprima nell'editor) vedi [material-graph.md](material-graph.md). `ShaderMaterial` resta per chi vuole scrivere lo shader a mano.

Uno shader WESL o WGSL del Content che estende `StandardMaterial` (`crates/oxide_render/src/materials.rs`).

- Il componente `ShaderMaterial` va su un'entità con `Mesh3d`. Contiene:
  - `shader`: percorso nel Content, per esempio `shaders/pulse.wesl`;
  - i parametri del materiale di base: colore, texture, metallic, roughness, emissive;
  - quattro `Vec4` liberi (`params0..3`) e una `texture` per lo shader.
- Diventa un `ExtendedMaterial<StandardMaterial, OxideShader>` al posto del `MeshMaterial3d<StandardMaterial>`. Tolto il componente, la mesh torna a uno `StandardMaterial` con gli stessi parametri di base.
- Lo shader sostituisce il fragment di `StandardMaterial` nella passata forward e nel G-buffer deferred. I prepass di sola profondità, normali e ombre restano quelli di base. Va scritto come il `pbr.wesl` di Bevy:
  1. `pbr_input_from_standard_material`;
  2. le modifiche;
  3. `deferred_output` nel ramo `@if(PREPASS_PIPELINE)`, altrimenti `apply_pbr_lighting` e `main_pass_post_lighting_processing`.
- I dati arrivano dalla libreria `oxide_render::shaders::material`: `oxide_material.params0..3`, `oxide_texture`, `oxide_sampler` e `time()`. `time()` serve perché nel prepass `mesh_view_bindings::globals` non esiste: lì `globals` sta in un altro binding.
- Lo shader si sceglie a runtime: la chiave della pipeline porta un indice in un registro degli shader, perché Bevy vuole una chiave `Copy`. Finché il file non è caricato si vede il materiale di base. Se non si carica, non compila o importa un modulo che non esiste (Bevy in quel caso ritenta per sempre senza errori e la mesh sparisce), la mesh prende un materiale d'errore magenta e l'errore va nell'Output Log; salvando di nuovo lo shader si riprova.
- **Hot reload**: i `.wesl` e `.wgsl` del Content sono asset di tipo `Shader`, copiati all'import (filtro "Shaders" nel Content Browser). Salvando il file con l'editor aperto, il watcher reimporta, il gioco ricarica l'asset e Bevy ricompila le pipeline.
- Facet usa solo `StandardMaterial`: su una mesh di Facet il componente lascia il materiale di base (avviso nel log).

The Third Person template (`oxide new --template third_person`) has the example `Content/shaders/pulse.wesl` (glowing stripes going up), used by the Cube of its level.

## Come una camera mostra la scena (`ViewStyle`)

`oxide_render::view_style::ViewStyle` è un componente della camera: `Lit`, `Unlit`, `Wireframe`. Vale solo per lei. I
bottoni del viewport lo mettono sulla camera dell'editor; un'altra vista (per esempio l'anteprima dei materiali) ha il suo:

```rust
commands.entity(preview_camera).insert(ViewStyle::Unlit);
```

- Unlit mostra colore base più emissione, letti dal G-buffer: i materiali trasparenti restano illuminati.
- Wireframe mostra i triangoli di tutto, Facet compreso.
- I visualizer (`ActiveVisualization`) saltano le camere con `RenderInternal`, quindi le anteprime.

`view_resolution::ViewResolution(0.5)` disegna la camera in meno pixel e ingrandisce l'immagine; picking e gizmo non cambiano.
`settings::ViewAntiAliasing` le dà un antialiasing suo. Li usa il menu della qualità del viewport (`viewport.quality`).

## Nell'editor

**Pannello Render Settings** (scheda accanto a Details):
- in alto si sceglie dove: *Scene* (l'entità "Render Settings" senza camera, per tutte le camere) o una camera del gioco (● = ha impostazioni sue);
- *+ Create Scene Settings* / *+ Override on This Camera* creano il componente;
- il corpo è l'inspector del componente `RenderSettings`: stesso editor di campi del Details, con annulla, salvato con la scena. I gruppi (Bloom, Height Fog, Depth Of Field…) sono categorie che si aprono e chiudono come in Unreal: nei componenti con almeno sei gruppi partono chiuse, e un punto blu accanto al nome dice che il gruppo è acceso (`enabled`). Con una ricerca le categorie si aprono da sole (`docs/rendering/editor-categorie.png`);
- in fondo: *+ Fog Volume*, *+ Reflection Probe*, *+ Decal*, e l'elenco delle probe con *Bake*.

**Pannello Lights**: tutte le luci (tipo, intensità in lux o lumen, colore, ombre, quale fa da sole del cielo); cliccando una luce la si seleziona e se ne modificano qui sotto `DirectionalLight`/`PointLight`/`SpotLight` e le cascate. *+ Directional*, *+ Point*, *+ Spot* le aggiungono.

Entrambi leggono `oxide.render.state` a intervalli. L'inspector "fissato" è il `DetailsPanel` in modalità `pinned`: un'entità e un filtro di componenti, letti da sé via BRP.

Menu **Add** e `entity.create`: anche `sky`, `render_settings`, `fog_volume`, `reflection_probe`, `decal`.

**Control API** (versione 5):

| Metodo | Parametri | Risposta |
|---|---|---|
| `render.state` | — | camere, impostazioni globali, luci, probe, decal, volumi di nebbia, ultimo bake |
| `render.ensure_settings` | `{ "camera"?: id }` | `{ "entity" }`: crea l'entità della scena o il componente sulla camera se mancano |
| `render.bake_probe` | `{ "entity": id }` | `{ "cubemap", "file" }` |
| `lights.list` | — | le luci |
| `panel.show` | `"render_settings"`, `"lights"` | |

I valori si cambiano con `entity.set_field` (es. `component=oxide_render::settings::RenderSettings path=.bloom.enabled value=true`).

## Verifiche

Nell'editor (porta 17821, control API: `component.add`, `entity.set_field`, `editor.screenshot`):

| Prova | Risultato |
|---|---|
| Sandbox, cielo fisico | cielo e foschia all'orizzonte (`docs/rendering/sandbox-cielo.png`) |
| Sandbox, bloom + SSAO + TAA, color grading, nebbia esponenziale, esposizione automatica | ognuno cambia l'immagine come atteso |
| Sandbox, `FogVolume` 12×4×12 m + nebbia volumetrica | nebbia nella scatola, sole con `VolumetricLight` (`docs/rendering/sandbox-nebbia-volumetrica.png`) |
| FacetTest (Facet, deferred), `height_fog` accesa dall'editor (`entity.set_field`), sole basso davanti alla camera | la nebbia cala con la quota; controluce le ombre di scogliere e piante tagliano la nebbia in raggi (`docs/rendering/nebbia-altezza.png`); spenta e riaccesa senza errori |
| FacetTest (Facet, deferred): profondità di campo (f/1.4 a 6 m), aberrazione cromatica, vignettatura, grana della pellicola | la scogliera vicina e le piante lontane sfocate, frange colorate sui bordi, grana più forte nel cielo scuro (`docs/rendering/effetti-lente.png`) |
| FacetTest: lastra metallica (roughness 0,05) con un cubo sopra, `screen_space_reflections` | il cubo si specchia netto nella lastra (`docs/rendering/riflessi-ssr.png`); le foglie sottili del cespuglio solo a punti, come capita agli SSR |
| FacetTest: `contact_shadows` con il sole che le chiede | ombre fini nelle fessure della scogliera di Facet |
| FacetTest: distorsione 0,4 con scala 1; 0,2 con scala 1,1 | a barile; con scala 1 i bordi si stirano, con 1,1 no (da qui il default) |
| FacetTest: motion blur, camera dell'editor spostata a ogni frame | le piante si allungano in orizzontale; spento, tornano nette |
| FacetTest di notte (sole a 3 lux, `ev100` 6), `height_fog` densa, una luce puntiforme e una spot con ombre puntata in basso | alone attorno alla luce puntiforme; il cono della spot nella nebbia con le piante in controluce, continuo anche contro il cielo (`docs/rendering/nebbia-luci-locali.png`); con `local_lights_intensity` 0 spariscono. Costo sotto il rumore della misura (116–119 FPS con le luci, 113–115 senza, CPU occupata da altre sessioni) |
| Scena salvata e ricaricata | impostazioni e scatola di nebbia tornano; il pianeta interno non si salva |
| Sponza (Facet + Patina, gioco in release), impostazioni globali | post-processing, nebbia e cielo senza errori (`docs/rendering/sponza-impostazioni.png`) |
| Sandbox: forward decal di solo colore; probe con bake | il decal sul pavimento; dopo il bake la luce ambiente del cubo cambia (`docs/rendering/sandbox-decal-probe.png`) |
| FacetTest (Megascans): bake di una probe da 256² | KTX2 da 3 MiB in `Content/probes`; facce continue lungo i bordi, cielo in alto e suolo in basso (`docs/rendering/probe-cubemap.png`); dopo l'import e il ricaricamento della scena Bevy genera la mappa filtrata dal file |
| Sponza: forward decal con una texture del Content | sul pavimento |
| `facet_demo --facet-deferred --decal` | il decal sulla sfera di Facet, tagliato dove non c'è superficie (`docs/rendering/decal-su-facet.png`) |
| Progetto nuovo dal template (`oxide new`), aperto nell'editor | il cubo con le strisce dello shader del Content, in deferred; salvando `pulse.wesl` con le strisce rosse cambia subito, senza riavviare il gioco (`docs/rendering/materiale-custom-hot-reload.png`) |
| Pannelli nell'editor (sandbox): `render.ensure_settings`, cielo e bloom via `entity.set_field`, `panel.show`, selezione del sole, `entity.create` di nebbia/probe/decal, scena salvata | il pannello mostra e modifica le impostazioni della scena, Lights elenca e modifica il sole; tutto finisce nella scena (`docs/rendering/editor-render-settings.png`, `docs/rendering/editor-lights.png`); FPS uguali con o senza i pannelli in vista (~145) |

Nota: un primo tentativo mandava in panico Bevy (`atmosphere/environment.rs`): la sonda d'ambiente dell'atmosfera era sulla camera prima che il pianeta fosse estratto. Ora il pianeta si crea prima e i componenti dell'atmosfera vanno sulla camera dal frame dopo.

## Misure da rifare a macchina scarica

Le prove sono state fatte con la CPU al 50–60% per altre sessioni: gli FPS valgono solo come confronti nello stesso momento. Da misurare: costo di bloom, SSAO, TAA, esposizione automatica, cielo fisico con la mappa d'ambiente, nebbia volumetrica, del bake delle probe e dei materiali custom.
