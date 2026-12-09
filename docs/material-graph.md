# Materiali a grafo

Un materiale si disegna come un grafo di nodi, come in Unreal o Godot: l'editor lo salva in un file `.oxmat`, il gioco lo compila in uno shader WESL e lo aggancia alle passate di `StandardMaterial`. Il grafo esiste solo per i materiali: il gameplay resta codice.

| File | Che cos'è |
|---|---|
| `.oxmat` | un materiale: nodi, collegamenti, commenti, impostazioni |
| `.oxmatfn` | una funzione di materiale: un sotto-grafo riusabile con ingressi e uscite |
| `.oxmatinst` | un'istanza: un genitore (`.oxmat` o un'altra istanza) più i parametri che cambiano |

Sono tutti RON, versionabili e leggibili. Il codice sta in `crates/oxide_render/src/material_graph`:

| Parte | File | Bevy |
|---|---|---|
| Tipi dei pin, valori, conversioni | `core/types.rs` | no |
| Modello e formato, versione, migrazione | `core/graph.rs` | no |
| Libreria dei nodi | `core/nodes.rs`, `core/wgsl_lib.rs` | no |
| Validazione e generazione del codice | `core/codegen.rs`, `core/wesl.rs` | no |
| Istanze | `core/instance.rs` | no |
| Texture usate da un grafo (per l'import) | `core/usage.rs` | no |
| Esempi del template | `core/examples.rs` | no |
| Asset, componente `GraphMaterial`, materiale di Bevy | `runtime.rs` | sì |
| Anteprima per l'editor | `preview.rs` | sì |

`core` non dipende da Bevy: lo usano il gioco, l'import, la CLI e l'editor.

## Usarlo

1. Nel Content Browser: **Create** apre la scelta di che cosa creare: un materiale, una funzione o un'istanza, con nome e cartella; poi si apre il suo documento (una scheda accanto alla scena). Per un'istanza basta anche il tasto destro sul materiale, **Create Material Instance**.
2. Nel grafo: click destro (o Tab) apre la ricerca dei nodi; si tira un filo da un pin a un altro; lasciandolo nel vuoto la ricerca mostra solo i nodi compatibili con quel tipo e collega quello scelto.
3. Il materiale si assegna a una mesh trascinandolo dal Content Browser sul viewport (sulla mesh sotto il cursore) o sulla riga **Material** del pannello Details, oppure con **Apply to Selection** dalla barra del documento.
4. **Save** (Ctrl+S) scrive il file: l'import lo copia e il gioco lo ricarica a caldo. Con **Live** acceso le mesh della scena seguono le modifiche anche prima di salvare.

Dal codice del gioco:

```rust
use oxide_runtime::renderer::material_graph::GraphMaterial;

commands.spawn((Name::new("Rock"), Shape::Sphere { radius: 0.5 }, GraphMaterial::new("materials/stone.oxmat")));

// Un parametro cambiato a runtime, solo per questa entità:
fn glow(mut materials: Query<&mut GraphMaterial>) {
    for mut material in &mut materials {
        material.set("Intensity", Vec4::splat(12.0));
    }
}
```

`GraphMaterial` è un componente di dati e si salva nella scena: `material` è il percorso nel Content di un `.oxmat` o di un `.oxmatinst`; `parameters` e `textures` sono gli override per quella sola entità (sopra quelli dell'istanza). Tolto il componente, la mesh torna a uno `StandardMaterial` di default.

## Il formato

```ron
(
    version: 1,
    kind: Material,
    settings: (blend: Opaque, shading: Lit, two_sided: false, opacity_mask_threshold: 0.333, max_wpo_displacement: 0.5),
    nodes: [
        (id: 1, kind: "material_output", pos: (0.0, 0.0), inputs: {"roughness": Float(0.8)}),
        (id: 2, kind: "color_parameter", pos: (-300.0, 20.0), props: {"name": Text("Tint"), "default": Color((0.2, 0.4, 0.6, 1.0))}),
    ],
    links: [(from: (node: 2, pin: "rgb"), to: (node: 1, pin: "base_color"))],
    comments: [(id: 3, title: "Base", pos: (-340.0, -20.0), size: (300.0, 200.0), color: (0.25, 0.35, 0.5))],
    next_id: 4,
)
```

- **Nodi**: `kind` è il nome nella libreria; `props` le proprietà (nome del parametro, maschera, modalità); `inputs` i valori dei pin non collegati, quando diversi dal default; `note` un testo sopra il nodo.
- **Collegamenti**: da un'uscita a un ingresso. Un ingresso ha un solo collegamento.
- **Commenti**: riquadri con un titolo; trascinando il titolo si muovono i nodi che contengono.
- **Parametri esposti**: li dichiarano i nodi parametro. Due nodi con lo stesso nome sono lo stesso parametro (devono avere lo stesso tipo).
- **Versione**: `version` è quella del formato. Un file più nuovo dell'editor viene rifiutato con un messaggio; uno più vecchio viene portato alla versione corrente da `graph::migrate`, che rinomina nodi e pin secondo due tabelle (`RENAMED_KINDS`, `RENAMED_PINS`). Oggi il formato è alla 1 e le tabelle sono vuote: quando un nodo cambia nome si alza `FORMAT_VERSION` e si aggiunge una riga. I campi nuovi con un default non richiedono una versione nuova.

### Tipi e conversioni

Tipi dei pin: `Float`, `Vector 2`, `Vector 3`, `Vector 4`, `Color` (RGBA lineare), `Bool`, `Texture 2D`, `Sampler`.

| Da → a | Che cosa succede |
|---|---|
| scalare → vettore o colore | ripetuto su tutte le componenti |
| vettore → vettore più corto, o scalare | le prime componenti (uno swizzle implicito) |
| `Vector 3` → `Vector 4` / `Color` | alpha 1 |
| `Vector 4` ↔ `Color` | lo stesso valore |
| `Bool` ↔ numero | 1 o 0; vero sopra 0,5 |
| `Vector 2` → `Vector 3` o più | **errore**: serve un nodo Append |
| texture, sampler | solo verso pin dello stesso tipo |

Molti nodi matematici hanno pin *dinamici*: lavorano nel tipo più largo fra i loro ingressi (uno scalare sommato a un `Vector 3` dà un `Vector 3`).

### Validazione

`core::validate` controlla tutto il grafo, anche i nodi non collegati all'uscita, e riporta ogni problema **sul nodo (e sul pin) che lo causa**:

- cicli: l'errore compare su tutti i nodi del ciclo;
- tipi incompatibili, sul nodo che riceve;
- pin obbligatori non collegati;
- collegamenti verso nodi o pin che non esistono più;
- parametri con lo stesso nome e tipi diversi;
- nodi che usano dati per pixel (Screen Position, Scene Depth, Triplanar, Parallax, Normal From Height) nel ramo di World Position Offset, che gira nel vertex shader;
- Material Output mancante o doppio; ingressi e uscite di funzione in un materiale, e viceversa;
- troppe texture (8) o troppi parametri (64).

L'editor rifiuta già alla fonte i collegamenti che creerebbero un ciclo o un tipo incompatibile, dicendo perché.

## Generazione del codice

`core::compile` parte dai pin di Material Output e risale i collegamenti:

- **Codice morto**: un nodo entra nello shader solo se qualcuno ne legge un'uscita. I nodi non collegati non costano nulla, nemmeno i loro parametri e le loro texture.
- **Switch statici**: Static Switch Parameter valuta un solo ramo; l'altro non entra nello shader. Un'istanza che lo cambia ha una variante sua.
- **Funzioni di materiale**: si espandono sul posto. Gli errori dentro una funzione compaiono sul nodo che la chiama.
- **Tre funzioni**: `oxmat_surface` (tutte le proprietà della superficie), `oxmat_opacity` (solo opacità o maschera, per il prepass di profondità e le ombre) e `oxmat_wpo` (World Position Offset, nel vertex).
- **Cache**: lo shader è identificato dall'hash del WESL. I default dei parametri stanno nell'uniform, non nel codice: due materiali che differiscono solo per i valori, e tutte le istanze di un materiale, usano lo stesso `Shader` e la stessa pipeline. Cambiare un valore riscrive l'uniform e basta.
- **Errori**: quelli del grafo arrivano con il nodo. Se il WESL generato non compila in Bevy (non dovrebbe succedere: ogni nodo è provato con naga), il gioco se ne accorge dalla pipeline, mostra il materiale d'errore magenta e riporta il messaggio del compilatore nel log e nel pannello Problems.

Il WESL di un materiale si può leggere con `oxide material wesl <file>` (`--body` per il solo WGSL del grafo).

### Aggancio a Bevy

Il materiale è un `ExtendedMaterial<StandardMaterial, GraphShader>`. Il modulo generato sostituisce lo shader di `StandardMaterial` in ogni passata:

| Passata | Che cosa fa lo shader del grafo |
|---|---|
| forward | riempie il `PbrInput`, poi luce e post-processing di Bevy |
| G-buffer deferred | `deferred_output`: da lì in poi valgono la luce deferred e **Patina** |
| prepass di normali e motion vector | normale del grafo, motion vector |
| profondità e **ombre** | scarta i pixel sotto la maschera (materiali Masked) |
| vertex di tutte le passate | solo con World Position Offset: il vertex di Bevy più lo spostamento |

Quindi valgono le impostazioni di rendering (`RenderSettings`), il percorso deferred, le ombre e il TAA. Con World Position Offset i motion vector seguono l'oggetto ma non l'animazione dello spostamento (la posizione del frame precedente riceve lo stesso offset).

Blend, shading e due facce diventano i campi del materiale di base: `Opaque`, `Masked` (`AlphaMode::Mask` con la soglia), `Translucent` (`Blend`), `Additive` (`Add`); `Unlit`; `double_sided` senza culling.

Binding del gruppo dei materiali: uniform dei parametri (110, 64 slot `vec4`), otto texture (111–118) e due sampler condivisi (120 ripetuto, 122 bloccato al bordo). I sampler sono due e non uno per texture per restare sotto il limite di sampler per stadio, che `StandardMaterial` e la vista occupano già in buona parte.

## Istanze

```ron
(version: 1, parent: "materials/stone.oxmat", overrides: {"Tint": Color((0.5, 0.72, 0.38, 1.0)), "Roughness": Float(0.95)})
```

Un'istanza usa lo shader del genitore e cambia solo uniform e texture. Il genitore può essere un'altra istanza: vince l'override più vicino. L'editor delle istanze elenca i parametri del grafo in cima alla catena, ognuno con la spunta **override**; senza spunta si vede il valore ereditato. Gli switch statici (⚑) danno all'istanza una variante propria dello shader.

## Libreria dei nodi

100 nodi. L'elenco completo, con pin e proprietà, lo dà `oxide material nodes` (`--json` per gli agenti, `--markdown` per questa tabella).

### Constants

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Constant | `constant` |  | out | A scalar value. |
| Constant 2 | `constant2` |  | out | A two-component vector. |
| Constant 3 | `constant3` |  | out | A three-component vector. |
| Constant 4 | `constant4` |  | out | A four-component vector. |
| Color | `color` |  | rgba, rgb, a | A constant color (linear RGBA). |
| Bool | `bool_constant` |  | out | A constant true/false. |
| Texture Object | `texture_object` |  | texture | A texture of the Content, to feed samplers and material functions. |
| Sampler | `sampler` |  | sampler | How a texture is read outside 0..1: repeated or clamped to the edge. |

### Parameters

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Scalar Parameter | `scalar_parameter` |  | out | An exposed scalar: material instances can override it and the game can change it at runtime. |
| Vector 2 Parameter | `vector2_parameter` |  | out | An exposed two-component vector. |
| Vector 3 Parameter | `vector3_parameter` |  | out | An exposed three-component vector. |
| Vector Parameter | `vector_parameter` |  | out | An exposed four-component vector. |
| Color Parameter | `color_parameter` |  | rgba, rgb, a | An exposed color (linear RGBA). |
| Bool Parameter | `bool_parameter` |  | out | An exposed true/false that can change at runtime (both branches stay in the shader). |
| Texture Parameter | `texture_parameter` |  | texture | An exposed texture: connect it to a Texture Sample. |
| Static Switch Parameter | `static_switch_parameter` | true, false | out | Chooses one of two branches when the shader is compiled: the other one costs nothing. Instances that flip it get their own shader. |

### Math

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Add | `add` | a, b | out | A + B. |
| Subtract | `subtract` | a, b | out | A − B. |
| Multiply | `multiply` | a, b | out | A × B. |
| Divide | `divide` | a, b | out | A ÷ B. |
| Lerp | `lerp` | a, b, alpha | out | Linear interpolation: A at Alpha 0, B at Alpha 1. |
| Clamp | `clamp` | value, min, max | out | Limits Value between Min and Max. |
| Saturate | `saturate` | value | out | Clamps between 0 and 1. |
| Power | `power` | base, exponent | out | Base raised to Exponent (the base is clamped to zero). |
| Abs | `abs` | value | out | Absolute value. |
| Sign | `sign` | value | out | −1, 0 or 1. |
| Floor | `floor` | value | out | Rounds down. |
| Ceil | `ceil` | value | out | Rounds up. |
| Round | `round` | value | out | Rounds to the nearest integer. |
| Frac | `frac` | value | out | The fractional part. |
| Square Root | `sqrt` | value | out | Square root (negative values give 0). |
| Exp | `exp` | value | out | e raised to Value. |
| Log | `log` | value | out | Natural logarithm. |
| Sine | `sine` | value | out | Sine (radians). |
| Cosine | `cosine` | value | out | Cosine (radians). |
| Tan | `tangent_fn` | value | out | Tangent (radians). |
| Negate | `negate` | value | out | −Value. |
| One Minus | `one_minus` | value | out | 1 − Value. |
| Min | `min` | a, b | out | The smaller of A and B. |
| Max | `max` | a, b | out | The larger of A and B. |
| Modulo | `modulo` | a, b | out | The remainder of A ÷ B (always positive for a positive B). |
| Step | `step` | edge, value | out | 0 below Edge, 1 from Edge up. |
| Smooth Step | `smoothstep` | min, max, value | out | A smooth 0..1 ramp between Min and Max. |
| Remap | `remap` | value, in_min, in_max, out_min, out_max | out | Maps Value from one range to another. |
| Dot | `dot` | a, b | out | Dot product. |
| Cross | `cross` | a, b | out | Cross product. |
| Normalize | `normalize` | value | out | The vector with length 1. |
| Length | `length` | value | out | The length of the vector. |
| Distance | `distance` | a, b | out | The distance between two points. |
| Reflect | `reflect` | direction, normal | out | Reflects Direction around Normal. |
| Desaturate | `desaturate` | color, amount | out | Fades a color towards its luminance. |

### Vector

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Split | `split` | value | x, y, z, w | The components of a vector (missing ones are 0). |
| Combine | `combine` | x, y, z, w | xyzw, xyz, xy | Builds a vector from scalars. |
| Swizzle | `swizzle` | value | out | Reorders or repeats components: the mask is up to four of x y z w (or r g b a). |
| Append | `append` | a, b | out | Joins two values into a wider vector (A's components, then B's). |
| Component Mask | `component_mask` | value | out | Keeps only the chosen channels. |

### Coordinates

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Texture Coordinate | `tex_coord` | tiling, offset | uv | The UVs of the mesh, with tiling and offset. |
| World Position | `world_position` |  | out | The position of the surface in the world. |
| Object Position | `object_position` |  | out | The origin of the mesh in the world. |
| Local Position | `local_position` |  | out | The position of the surface in the space of the mesh. |
| View Position | `view_position` |  | out | The position of the surface in the space of the camera. |
| Camera Position | `camera_position` |  | out | The position of the camera in the world. |
| Camera Vector | `camera_vector` |  | out | The direction from the surface to the camera. |
| Vertex Normal | `vertex_normal` |  | out | The normal of the mesh in the world (before normal mapping). |
| Vertex Tangent | `vertex_tangent` |  | out | The tangent of the mesh in the world (zero when the mesh has none). |
| Vertex Color | `vertex_color` |  | rgba, rgb, r, g, b, a | The color painted on the vertices (white when the mesh has none). |
| Screen Position | `screen_position` |  | uv, pixel | Where the pixel is on screen: 0..1 UVs and pixel coordinates. |
| Pixel Depth | `pixel_depth` |  | out | The distance of the surface from the camera plane, in meters. |
| Scene Depth | `scene_depth` |  | out | The depth of the opaque scene behind the pixel, in meters (translucent materials; needs the depth prepass). |
| Depth Fade | `depth_fade` | distance | out | 0 where the surface touches the opaque scene, 1 at Distance from it: soft edges for water and glass. |
| Transform Vector | `transform_vector` | value | out | Moves a direction from one space to another. |

### Texture

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Texture Sample | `texture_sample` | texture, uv, sampler | rgba, rgb, r, g, b, a | Reads a texture at the given UVs. |
| Normal Map | `normal_map` | texture, uv, strength | normal | Reads a normal map and gives the tangent-space normal for Material Output. |
| Triplanar | `triplanar` | texture, position, normal, scale, sharpness | rgba, rgb, r, a | Projects a texture along the three world axes: no UVs needed. |
| Triplanar Normal | `triplanar_normal` | texture, position, normal, scale, sharpness, strength | normal | A normal map projected along the three world axes, as a tangent-space normal. |
| Panner | `panner` | uv, speed, time | uv | Scrolls UVs over time. |
| Rotator | `rotator` | uv, center, speed, time | uv | Rotates UVs around a center over time (Speed in radians per second). |
| Flipbook | `flipbook` | uv, columns, rows, fps, time | uv | The UVs of one frame of a sprite sheet, advancing over time. |
| Parallax | `parallax` | uv, height, scale | uv | Shifts UVs along the view by a height (0..1) to fake depth: one step, cheap. |

### Time

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Time | `time` | scale | out | Seconds since the game started, times Scale. |
| Sine Time | `sine_time` | speed | out | A 0..1 wave over time: Speed in cycles per second. |

### Noise

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Value Noise | `noise_value` | position, scale | out | Blocky smooth noise, 0..1. |
| Gradient Noise | `noise_gradient` | position, scale | out | Perlin-style noise, 0..1. |
| Voronoi | `noise_voronoi` | position, scale | distance, cell | Cellular noise: distance to the nearest point and a random value per cell. |
| FBM Noise | `noise_fbm` | position, scale, lacunarity, gain | out | Several octaves of gradient noise summed, 0..1: clouds, lava, rock. |

### Surface

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Fresnel | `fresnel` | exponent, base, normal | out | Grows towards grazing angles: rims, glass, water. |
| Blend Normals | `blend_normals` | a, b | normal | Combines two tangent-space normals (detail over base). |
| Normal Strength | `normal_strength` | normal, strength | normal | Makes a tangent-space normal flatter or stronger. |
| Normal From Height | `normal_from_height` | height, strength | normal | A tangent-space normal from a height value (from noise or a texture). Strength is the height of the bumps in meters: start small (0.05). |
| Simple Wind | `simple_wind` | position, direction, strength, speed, frequency, mask, time | offset | A swaying offset for World Position Offset: grass and leaves. |

### Logic

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Compare | `compare` | a, b | out | Compares two scalars. |
| Select | `select` | condition, true, false | out | True when Condition holds, otherwise False (both sides are evaluated). |
| And | `and` | a, b | out | True when both are true. |
| Or | `or` | a, b | out | True when at least one is true. |
| Not | `not` | value | out | Inverts a bool. |

### Functions

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Function Input | `function_input` |  | out | An input of the material function. Unconnected callers get the default. |
| Function Output | `function_output` | value |  | An output of the material function. |
| Material Function | `function_call` |  |  | Calls a material function (.oxmatfn): its inputs and outputs become the pins of this node. |

### Utility

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Reroute | `reroute` | in | out | A pass-through point to tidy up wires. |

### Material Output

| Pin | Tipo | Senza collegamento | Note |
|---|---|---|---|
| Base Color | Vector 3 | 0,8 | |
| Metallic | Float | 0 | |
| Roughness | Float | 0,5 | |
| Specular | Float | 0,5 | la riflettanza di Bevy |
| Emissive | Vector 3 | 0 | |
| Normal | Vector 3 | normale della mesh | in spazio tangente; senza tangenti nella mesh la base si ricava dalle derivate |
| Ambient Occlusion | Float | 1 | |
| Opacity | Float | 1 | Translucent e Additive |
| Opacity Mask | Float | 1 | Masked: sotto la soglia il pixel si scarta |
| World Position Offset | Vector 3 | 0 | nel vertex shader, in metri |

Impostazioni (nel pannello Details con nessun nodo selezionato, o su Material Output): Blend Mode, Shading (Lit / Unlit), Two Sided, Mask Threshold, e Max WPO Displacement quando World Position Offset è collegato. Con Unlit si vede Emissive (più Base Color, se collegato).

**Max WPO Displacement** (`max_wpo_displacement`, metri, 0,5 di default) è di quanto lo spostamento può allontanare un vertice dalla sua posizione. Facet allarga di tanto i limiti dei cluster nel culling: con un valore troppo basso le parti spostate fuori dai limiti spariscono ai bordi dello schermo o dietro un occluder, con uno troppo alto si disegnano cluster che non servono.

## L'editor

Il documento di un materiale ha il grafo al centro, **Preview** e **Details** a sinistra, **Parameters / Nodes / Problems** a destra.

| Gesto | Effetto |
|---|---|
| click destro, Tab | ricerca dei nodi nel punto del cursore |
| trascinare da un pin | un filo; su un pin lo collega, nel vuoto apre la ricerca filtrata per tipo |
| trascinare un ingresso già collegato | stacca il filo per portarlo altrove |
| Alt+click su un pin o un filo | lo scollega |
| doppio click su un filo | aggiunge un reroute |
| trascinare nel vuoto | rettangolo di selezione (Ctrl o Shift aggiunge) |
| destro o centrale trascinando, rotella | sposta la vista, zoom sul cursore |
| Ctrl trascinando un nodo | senza aggancio alla griglia |
| doppio click su una funzione | apre la funzione |
| F, C, P | inquadra la selezione, commento intorno alla selezione, anteprime dei nodi |
| Ctrl+Z/Y, Ctrl+C/V/D, Canc, Ctrl+A, Ctrl+S | annulla/ripeti, copia/incolla/duplica, elimina, seleziona tutto, salva |

Le scorciatoie proprie del grafo (Tab, F, C, P) sono comandi della categoria *Material Graph* in Editor Preferences › Shortcuts e si possono cambiare; le altre sono quelle dell'editor, che con il grafo a fuoco agiscono sul grafo.

- **Pin**: colorati per tipo (verde scalare, azzurro `Vector 2`, giallo `Vector 3`, arancio `Vector 4`, rosa colore, rosso bool, viola texture, grigio sampler); pieni se collegati. Accanto a un ingresso non collegato si legge il valore che vale.
- **Errori**: i nodi con un errore hanno il bordo rosso e una ✕; il messaggio è nel Details del nodo e nell'elenco Problems, da cui un click porta al nodo.
- **Anteprima del materiale**: sfera, cubo, piano o cilindro; si orbita trascinando, la rotella avvicina, Reset View torna alla vista di partenza. Lit e Unlit sono suoi, indipendenti dalla vista del viewport; in Unlit i pixel sono esattamente i colori del materiale. La rende il gioco in uno studio a parte (due luci, un cielo a gradiente, fondale a scacchi per le trasparenze), quindi mostra lo shader vero. Senza gioco collegato non c'è.
- **Colori**: Color, Constant 3, Constant 4 e Color Parameter mostrano il colore in un campione grande nel nodo. Un click (nel nodo, nei dettagli o in un'istanza) apre il color picker; trascinando, nodo, anteprima e scena seguono in tempo reale senza ricompilare lo shader, con un solo passo di annulla per gesto.
  - I valori del grafo sono **lineari**, 0–1. Il campione è lo stesso colore a schermo (sRGB), cioè ciò che si vede sull'oggetto senza luce.
  - Oltre 1 un colore è una luce: serve per Emissive. Il campione lo mostra com'è a schermo, con accanto quanto è più luminoso del bianco (×4); il picker ha Intensity. Base Color si ferma a 1.
  - Un colore scritto in 0–255 (255, 0, 0) si riconosce: i dettagli propongono Convert, e il picker lo legge già come #FF0000.
- **Node Preview**: un interruttore nella barra (o P), uguale per tutti i grafi e ricordato. Acceso, ogni nodo mostra la sua prima uscita come colore senza luce (non le costanti, che sarebbero un quadrato uniforme). È uno shader solo per tutti i nodi (al più 64).
- **Documento**: la scheda mostra ● con modifiche non salvate; **Save** e **Revert** nella barra; chiudendo si chiede se salvare. Staccare il documento in una finestra non perde il lavoro in corso.

## Facet

I materiali **opachi e Masked, anche con World Position Offset,** si disegnano in Facet: la primitiva resta geometria virtualizzata e prende il materiale a grafo, come un `StandardMaterial`.

- **Shader**: ogni grafo compatibile ha un secondo modulo, per la passata dei materiali di Facet (`crates/oxide_render/src/facet/graph.rs`, anche lui in cache per hash). È `facet.wesl` più le funzioni del grafo e un fragment, `graph_fragment`, che riempie `OxIn` dagli attributi ricostruiti dal visibility buffer e scrive il G-buffer come fa la passata standard. Una pipeline per shader (con le quattro varianti di normale e motion vector); uniform dei parametri, texture e sampler sono un bind group per materiale nel gruppo 1, agli stessi binding (110–122). Cambiare un valore riscrive l'uniform e basta.
- **Derivate**: i nodi che campionano texture (mip) e quelli con `dpdx`/`dpdy` (Normal From Height, Parallax, la base tangente) usano le derivate del quad di 2×2 pixel. Nel visibility buffer i quattro pixel possono essere di triangoli diversi, o di nessuno: il quad valuta il grafo una volta per triangolo di quel materiale che contiene. Tutti e quattro ricostruiscono quel triangolo nel proprio punto (fuori dal triangolo, sul suo piano) e ognuno tiene il risultato del suo. È ciò che fa il raster con i pixel di aiuto, con lo stesso costo: un quad toccato da tre triangoli si ombreggia tre volte.
- **Che cosa vede il grafo**:
  - UV 0, anche come UV 1 (Facet salva un solo set);
  - colore per vertice;
  - tangente del triangolo, calcolata dalle UV (Facet non ha tangenti per vertice);
  - Time (lo stesso tempo di Bevy);
  - Scene Depth, che vale la profondità del pixel stesso come nel G-buffer deferred.

  Lit o Unlit e la nebbia vengono dal materiale.
- **Masked**: la maschera decide quali pixel entrano nel visibility buffer, quindi si valuta nel raster, come il programmable raster di Nanite. Il raster comune salta i cluster dei grafi Masked; dopo il culling di ogni passata un piccolo compute (`facet/shaders/bins.wesl`) li raggruppa per materiale e ogni gruppo si disegna con la pipeline del suo grafo: `graph_raster_vertex` ricostruisce i vertici, `graph_raster_fragment` riempie `OxIn` dagli attributi interpolati e scarta sotto la soglia (`oxmat_opacity`, cioè solo i nodi che portano a Opacity Mask). Le shadow map fanno lo stesso con `graph_shadow_fragment`. Poi la passata dei materiali è quella degli opachi. Questi cluster vanno sempre al raster hardware, anche quando sono piccoli: le derivate sono quelle vere del raster, ma il fogliame fitto costa di più che con il raster software. La soglia sta nel modulo (ogni soglia è un modulo suo). Al più 63 materiali Masked a grafo per frame; gli altri si disegnano senza maschera (avviso nel log).
- **World Position Offset**: anche lo spostamento si valuta nel raster, con gli stessi gruppi per grafo dei Masked (un grafo con World Position Offset va sempre nel suo gruppo, Masked o no). `graph_raster_vertex` sposta ogni vertice con `oxmat_wpo` (normale, UV, colore e Time come nel vertex di Bevy) e le ombre lo seguono. La passata dei materiali ricostruisce i triangoli con i vertici spostati, quindi posizione, normale geometrica e derivate sono quelle della superficie spostata. Il culling allarga i limiti dei cluster di **Max WPO Displacement** (nei bit 16–30 dei `flags` dell'istanza, in centimetri, diviso per la scala di ciascun asse). L'errore del LOD resta quello della mesh ferma. Un grafo con lo spostamento ma senza il suo gruppo (pipeline non pronte, oltre 63 gruppi) si disegna con il materiale di default e senza spostamento, perché la passata dei materiali non combacerebbe con il raster comune.
- **Mentre compila**: per i pochi frame in cui la pipeline compila, lo slot si disegna con il materiale di default, e un Masked senza maschera finché non sono pronte anche le pipeline del raster. Se lo shader non compila in Facet, resta così e il log lo dice.

Una primitiva glTF con un materiale a grafo aspetta che il grafo sia compilato prima di entrare in Facet. Un grafo con errori prende il materiale d'errore, che Facet disegna. `material.assign` (control API) vale anche per le primitive di Facet.

![Roccia triplanare sulle scogliere e lava sugli aloe, tutti in Facet (FacetTest)](material-graph/facet-roccia-lava.png)

![Le scogliere di FacetTest in Facet con un fogliame Masked (maschera procedurale, soglia 0,4): fori e ombre dal grafo](material-graph/facet-maschera.png)

![Lo stesso fogliame con il vento (World Position Offset) in Facet: fori, bordi e ombre si muovono](material-graph/facet-wpo.png)

Restano fuori da Facet:

- **Translucent e Additive**: Facet non disegna trasparenze.

In questo caso:

- una primitiva glTF resta la mesh del glTF;
- se il materiale viene assegnato a una primitiva già in Facet, per esempio dall'editor, la primitiva esce da Facet e si disegna con la sua **mesh di ripiego**, meno dettagliata, perché Facet ha tolto la mesh originale dalla memoria. Ricaricando la scena torna la mesh del glTF.

In tutti e due i casi il log lo dice.

## Control API e CLI

**CLI** (senza editor né gioco):

```powershell
oxide material new Content/materials/metal.oxmat
```

```powershell
oxide material check Content/materials/metal.oxmat --json
```

| Comando | Che cosa fa |
|---|---|
| `oxide material new <file>` | un `.oxmat` o `.oxmatfn` vuoto; un `.oxmatinst` con `--parent <percorso>` |
| `oxide material check <file> [--json]` | valida e compila: errori per nodo, parametri, texture, hash dello shader; esce con 1 se ci sono errori |
| `oxide material wesl <file> [--body]` | stampa lo shader generato |
| `oxide material nodes [--json\|--markdown]` | la libreria dei nodi |
| `oxide material examples <Content> [--force]` | scrive gli esempi |

**Control API dell'editor** (versione 13; `oxide editor <metodo> …`):

| Metodo | Parametri | |
|---|---|---|
| `material.new` | `kind`: `material` \| `function` \| `instance`, `folder`?, `parent`? | crea l'asset e apre il documento |
| `material.list` | — | gli editor aperti |
| `material.node_types` | — | la libreria dei nodi |
| `material.state` | `path` | il grafo: nodi con pin e valori, collegamenti, parametri, impostazioni, errori |
| `material.add_node` | `path`, `kind`, `x`?, `y`?, `props`?, `function`? | → `{ node }` |
| `material.remove` | `path`, `nodes` | |
| `material.connect` | `path`, `from: [nodo, pin]`, `to: [nodo, pin]` | errore se i tipi non vanno o nasce un ciclo |
| `material.disconnect` | `path`, `node`, `pin`, `output`? | |
| `material.set` | `path`, `node`, `prop` \| `input` \| `pos`, `value` | |
| `material.preview` | `path`, `mesh`?, `unlit`?, `yaw`?, `pitch`?, `distance`?, `reset`?, `node_previews`? | la vista dell'anteprima; riporta anche `latency_ms`, quanto ci ha messo l'immagine a seguire l'ultimo gesto |
| `material.settings` | `path`, `blend`?, `shading`?, `two_sided`?, `mask_threshold`?, `max_wpo_displacement`? | |
| `material.undo`, `material.redo`, `material.save`, `material.revert` | `path` | |
| `material.instance_state`, `material.instance_set` | `path`, `parent`?, `name`?, `value`? | `value: null` toglie l'override |
| `material.assign` | `entity`, `material` | sulla mesh, con annulla; vuoto lo toglie |

Ogni modifica passa dal documento dell'editor: annulla, validazione, anteprima e versione dal vivo valgono come per il mouse.

**BRP del gioco** (protocollo 11): `oxide.material.status`, `oxide.material.set_live`, `oxide.material.preview`, `oxide.material.assign` (vedi `crates/oxide_protocol/src/material.rs`).

## Import

`.oxmat`, `.oxmatfn` e `.oxmatinst` si copiano così come sono. Le texture usate da un grafo vengono importate anche se nessun glTF le usa, con il ruolo dedotto da come sono lette: **Normal Map** (BC5) se le legge un nodo Normal Map o Triplanar Normal, **Color + Alpha** (BC7 sRGB) altrimenti. Per dati lineari (roughness, maschere) il ruolo si sceglie in Import Settings.

## Esempi

Nel template Third Person (`oxide new --template third_person`) e in `oxide material examples`, cartella `Content/materials`:

| File | Che cosa mostra |
|---|---|
| `stone.oxmat` | albedo e normal map triplanari, senza UV |
| `lava.oxmat` | rumore frattale che scorre nel tempo, emissivo animato |
| `water.oxmat` | trasparente: onde da due rumori, fresnel, bordi morbidi con Depth Fade |
| `foliage.oxmat` | masked a due facce, vento con World Position Offset, switch statico per la maschera da texture |
| `crystal.oxmat` | usa la funzione `functions/rim_glow.oxmatfn` |
| `stone_mossy.oxmatinst`, `lava_blue.oxmatinst` | istanze |

Gli esempi sono costruiti da codice (`core/examples.rs`); un test controlla che i file del template siano quelli generati e che compilino. Le due texture della roccia vengono da `docs/material-graph/gen_textures.py`.

![Gli esempi nella scena del sandbox: pietra triplanare sul pavimento, lava, la sua istanza blu, il cristallo, il masso muschiato (istanza della pietra), l'acqua e una foglia](material-graph/esempi-scena.png)

![Le anteprime renderizzate dal gioco: pietra, lava, acqua, fogliame, cristallo, masso muschiato](material-graph/esempi-anteprima.png)

![L'editor a nodi con il fogliame: maschera procedurale e switch statico, colore, vento con World Position Offset](material-graph/editor-fogliame.png)

![L'editor di un'istanza: override spuntati, valori ereditati in grigio](material-graph/editor-istanza.png)

Altre catture: `material-graph/editor-lava.png` (grafo grande inquadrato), `material-graph/editor-funzione.png` (la funzione Rim Glow).

## Limiti

- Facet non disegna i materiali a grafo trasparenti (vedi sopra); i Masked e quelli con World Position Offset passano tutti dal raster hardware, e per il LOD conta la mesh ferma.
- Due soli sampler (ripetuto e bloccato al bordo): il filtro è sempre lineare con mip.
- Otto texture e 64 parametri per materiale.
- I motion vector non seguono l'animazione di World Position Offset.
- Scene Depth e Depth Fade vogliono il prepass di profondità (c'è sempre nel percorso deferred).
- Normal From Height e la base tangente senza tangenti usano le derivate a schermo: su rumore ad alta frequenza la normale è a blocchi di 2×2 pixel, quindi conviene tenere bassa la forza (è l'altezza dei rilievi in metri).
- L'anteprima la rende il gioco: senza gioco collegato l'editor mostra il grafo ma non le immagini.

## Verifiche

Editor sulla porta 17841, gioco `sandbox` (debug), progetto di prova creato con `oxide new --no-game` e `oxide material examples`, RTX 4080 / Vulkan.

| Prova | Risultato |
|---|---|
| Ogni uscita di ogni nodo compilata e validata da naga (fragment e, dove ammesso, World Position Offset) | `cargo test -p oxide_render --no-default-features --lib material_graph` |
| Gli esempi assegnati alle mesh della scena | tutti `ready`, nessun errore di shader; deferred con ombre (`esempi-scena.png`) |
| Anteprima offscreen di materiali e istanze (sfera, cubo, piano) | `esempi-anteprima.png` |
| Miniature dei nodi della lava | griglia di 6 celle: rumore, soglia, normale da altezza, i lerp |
| Hot reload: esempi riscritti con l'editor aperto | lo shader della lava cambia in ~1 s, senza riavviare il gioco |
| Primo WESL del fogliame | non compilava (import del vertex dopo le dichiarazioni): errore riportato con materiale magenta; corretto, ora c'è un test |
| Documento: doppio click / `document.open` su `.oxmat` e `.oxmatinst` | scheda "Graph" nella barra dei documenti; ● con modifiche non salvate; Save / Revert |
| `material.new`, `add_node`, `connect`, `set`, `remove`, `undo`, `redo`, `save` | il documento si apre a import finito; i collegamenti sbagliati sono rifiutati con il motivo (tipo, ciclo, pin inesistente) |
| `material.instance_set` su un'istanza nuova della lava | override salvato, anteprima aggiornata, file scritto |
| Un'anteprima smontata nello stesso frame in cui Bevy accodava componenti sulla sua camera | panic del gioco (`PbrDeferredLightingDepthId` su entità sparita): corretto rimandando la despawn al frame dopo |
| Facet: roccia (texture triplanari) sulle sei scogliere e lava (rumore animato, Normal From Height) sugli aloe di una copia di FacetTest, con `material.assign` | le primitive restano in Facet (nessuna `Mesh3d`), nessun avviso; texture e normali senza puntini sui bordi dei triangoli da vicino (`facet-roccia-lava.png`) |
| Facet: il fogliame (Masked con World Position Offset) sulle sei scogliere di una copia di FacetTest, `material.assign` dall'editor con la simulazione in corso | le primitive restano in Facet; fori, ombre e bordi si muovono col vento (due screenshot a 0,4 s: 11 000 pixel diversi sulle scogliere, nessuno fuori), la passata dei materiali combacia col raster spostato (`facet-wpo.png`). Prima della correzione il bind group del grafo era solo del fragment e la pipeline delle ombre falliva la validazione |
| Facet: il fogliame senza World Position Offset (Masked, maschera procedurale) sulle sei scogliere di una copia di FacetTest | le primitive restano in Facet, nessun avviso; le scogliere sono ritagliate dalla maschera e le ombre hanno gli stessi fori, anche sulle scogliere lontane (`facet-maschera.png`) |
| Facet: Mask Threshold da 0,4 a 0,8 dal documento | modulo nuovo, fori più grandi nella vista e nelle ombre |
| Facet: parametri della lava cambiati nel documento | l'aloe in Facet e il terreno (mesh normale) cambiano insieme, senza ricompilare |
| `material.assign` su una primitiva di Facet | prima rifiutato ("the entity has no mesh"): corretto |

Non provato dal vivo: interazione con il mouse sul canvas (trascinamenti, menu contestuale, rettangolo di selezione: coperti dai test di `layout` e `document`, non da un utente), copia/incolla fra due documenti, trascinamento di un materiale dal Content Browser sul viewport e sul Details (il codice c'è, ma il trascinamento non si pilota dalla control API), una primitiva glTF che nasce già con un `GraphMaterial` (l'editor non salva i materiali assegnati ai pezzi di un glTF, quindi la si ottiene solo dal codice del gioco: l'attesa del grafo prima di entrare in Facet è provata solo dal codice), Patina con questi materiali oltre al percorso deferred di base, la conferma alla chiusura di un documento modificato (i pulsanti del dialogo nativo non si premono dalla control API).
