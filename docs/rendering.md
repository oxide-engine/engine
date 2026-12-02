# Rendering: impostazioni, cielo, nebbia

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

Note:
- Bloom, esposizione automatica e cielo fisico accendono l'HDR della camera; SSAO e TAA spengono l'MSAA (le camere deferred lo sono già).
- TAA usa i motion vector, anche quelli scritti da Facet.
- `ColorGrading` di Bevy non si può salvare (contiene un `Range`): `color_grading` ne è una copia con gli stessi campi. La temperatura è molto sensibile: ±0,1 è già un viraggio evidente.
- Tutto funziona con il percorso deferred, Facet e Patina.

### Cielo fisico

Con `sky.mode = Atmosphere`:
- il renderer crea un'entità interna "Atmosphere" (il pianeta, centro a −6360 km su Y, suolo a y = 0), nascosta all'editor e non salvata;
- il sole è la `DirectionalLight` più intensa della scena: riceve il disco (`SunDisk`) e, con la nebbia volumetrica, la `VolumetricLight`; se la luce cambia, il disco passa alla nuova;
- `environment_lighting` genera dalla atmosfera la luce ambiente e i riflessi.

Il cielo è fisico: con il sole in lux realistici (100 000 lux) serve un'esposizione da esterno (`ev100` ≈ 14–15) o quella automatica. Per ora solo l'atmosfera terrestre: quella marziana di Bevy vuole una texture di fase della polvere.

### Nebbia volumetrica

La nebbia volumetrica sta dentro le entità con `FogVolume` (componente di Bevy, salvato nella scena): la scatola è il `Transform` dell'entità (scala = dimensioni). `volumetric_fog.enabled` la accende sulla camera e dà la `VolumetricLight` al sole; una `VolumetricLight` messa dal gioco resta sua.

## Verifiche

Nell'editor (porta 17821, control API: `component.add`, `entity.set_field`, `editor.screenshot`):

| Prova | Risultato |
|---|---|
| Sandbox, cielo fisico | cielo e foschia all'orizzonte (`docs/rendering/sandbox-cielo.png`) |
| Sandbox, bloom + SSAO + TAA, color grading, nebbia esponenziale, esposizione automatica | ognuno cambia l'immagine come atteso |
| Sandbox, `FogVolume` 12×4×12 m + nebbia volumetrica | nebbia nella scatola, sole con `VolumetricLight` (`docs/rendering/sandbox-nebbia-volumetrica.png`) |
| Scena salvata e ricaricata | impostazioni e scatola di nebbia tornano; il pianeta interno non si salva |
| Sponza (Facet + Patina, gioco in release), impostazioni globali | post-processing, nebbia e cielo senza errori (`docs/rendering/sponza-impostazioni.png`) |

Nota: un primo tentativo mandava in panico Bevy (`atmosphere/environment.rs`): la sonda d'ambiente dell'atmosfera era sulla camera prima che il pianeta fosse estratto. Ora il pianeta si crea prima e i componenti dell'atmosfera vanno sulla camera dal frame dopo.
