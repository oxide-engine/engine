# Terreno e foliage

Il terreno di Oxide sta nel crate `crates/oxide_terrain`. `OxidePlugins` lo
aggiunge da solo con la feature `terrain` di `oxide_runtime`, attiva di default;
dal gioco si raggiunge come `oxide_runtime::terrain`.

```rust
commands.spawn(Terrain::new("terrains/valley.oxterrain"));
```

L'esempio è `games/terrain_demo`: una valle di 512 m con prato, sentiero,
rocce, erba e pini, da percorrere a piedi. La crea `tools/valley.py` attraverso
l'editor aperto sulla demo, con le stesse chiamate che farebbe un utente
(heightmap importata, layer dipinti per pendenza e quota con `terrain.scatter` e
`terrain.stroke`, piante che crescono sul prato).

![La valle nell'editor](terrain/valle_editor.jpg)

## Stato (5 dicembre 2026)

Provato dal vivo, nell'editor con il gioco in profilo `dev`:

- creare un terreno dal pannello, da `terrain.create` e da **Add › Terrain**
  (comando `add.terrain`) in un livello nuovo; importare una heightmap R16
  (`terrain.create` con `heightmap`, la valle);
- Raise e Paint col mouse (4 dicembre); Lower, Smooth, Flatten, Noise e Ramp con
  `terrain.stroke`, che usa lo stesso codice del pennello; annulla e ripeti su
  tutti e sette;
- layer con un materiale a grafo (`stone.oxmat`) e con un'istanza
  (`stone_mossy.oxmatinst`), e layer con texture proprie (la valle);
- salvare il livello, chiudere l'editor e riaprire: terreno, layer e piante tornano;
- vegetazione: 217 000 piante nel progetto di prova, viste anche a camera bassa
  con l'orizzonte; `foliage.paint` dall'API;
- Play: un cubo cade e si ferma sul terreno alla quota giusta (21,81 m su terreno
  a 21,30); il giocatore della demo atterra sul fondovalle; la navmesh si genera
  sul terreno e lascia fuori i pendii ripidi;
- Frame Selected (F) inquadra tutto il terreno; luce indiretta di Patina sulla
  valle (il terreno entra nel global SDF).
- avvio normale (splash, Project Browser, apertura di Terrain Demo): l'editor
  compila il gioco in Development e mostra la valle;
- `cargo test --workspace`: 450 test, tutti verdi.

Misure in Development, valle della demo, 1600×900, RTX 4080, `terrain_demo --bench`
(giro dall'alto, circa 61 000 piante visibili):

| | frame medio | p99 |
|---|---|---|
| senza Patina (`--no-patina`) | 6,94 ms (limite dei 144 Hz: il vsync non si è spento) | 8,37 ms |
| con Patina | 8,87 ms | 12,91 ms |

GPU delle passate con timer, con Patina: Facet 0,43 ms, ombre di Facet 0,27 ms,
Patina 0,68 ms in tutto (final gather 0,32, radiance cache 0,18, luce della
surface cache 0,09). Patina aggiunge al frame al più 1,9 ms: dentro i 4 ms
dell'obiettivo. Le passate di Patina senza timer non sono nella somma.

Immagini in [`terrain/`](terrain/): [il prato della valle](terrain/valle_prato.jpg),
[con e senza Patina](terrain/valle_con_e_senza_patina.jpg) (sopra con),
[vegetazione a camera bassa](terrain/vegetazione_camera_bassa.jpg),
[pennelli](terrain/pennelli.jpg), [layer con un materiale a grafo](terrain/layer_materiale_a_grafo.jpg).

**Non provato:**
- gli altri pennelli e la vegetazione **col mouse**: il PC era sulla schermata
  di blocco e l'input non arrivava alle finestre;
- il pulsante "Import Heightmap…" del pannello (apre un dialogo di file); il
  menu Add cliccato col mouse (provato il comando che il menu esegue);
- il gioco pacchettizzato con un terreno.

**Difetti e limiti noti:**
- nell'editor, con la luce di default del sandbox e 217 000 piante, le ombre di
  Facet costano 8–20 ms di GPU, e 3,3 ms anche senza nessuna pianta che fa ombra
  (4 cascate, una traversata completa per cascata); nella demo, con le cascate
  fino a 200 m, 0,27 ms;
- l'annulla di una modifica al terreno non sopravvive al riavvio dell'editor o
  del gioco; riordinare i layer non sposta i pesi già dipinti;
- Patina non libera i dati delle mesh sostituite: una lunga sessione di
  scultura con la luce indiretta accesa usa sempre più memoria;
- Patina legge con `mesh.attribute()` ogni `Mesh3d` e va in panic su una mesh
  che esiste solo nel render world: il terreno lo evita, il difetto resta in
  `patina/sdf.rs`, `hardware_rt.rs`, `reference.rs`;
- il vento è fermo mentre si modifica; il terreno non si modifica durante il Play;
- cambiare Height Range stira le colline (come la scala Z di Unreal): lo dice
  il tooltip.

## Nell'editor

1. **Add › Terrain** mette un terreno nel livello e apre il pannello **Landscape**
   (anche con Maiusc+2, o aprendo un terreno dal Content Browser).
2. **Sculpt**: Raise, Lower, Smooth, Flatten, Noise, Ramp. Si trascina col tasto
   sinistro sul terreno; il cerchio mostra raggio e sfumatura. Mentre il mouse
   è sui valori del pennello (Size, Strength…) il cerchio si vede al centro del
   viewport, così si regola guardandolo (`preview_at_center` di `oxide.terrain.tool`).
   Dentro il cerchio un riempimento dice la forza: quasi trasparente con forza 0,
   più coprente con forza 1 (mai pieno, per leggere le linee), e nella sfumatura
   cala verso il bordo.
3. **Paint**: i layer di materiale, fino a 8. Ogni layer ha un materiale scelto
   col selettore degli asset (anche a grafo, `.oxmat` e `.oxmatinst`) oppure
   texture proprie.
4. **Foliage**: i tipi di pianta, il pennello che le mette e che le toglie.
5. **Manage**: dimensioni, quote, import di una heightmap.

| tasto | cosa fa |
|---|---|
| `[` `]` | raggio del pennello |
| Maiusc | inverte (Raise/Lower), toglie (layer e piante) |
| Esc | lascia lo strumento |
| Ctrl+Z, Ctrl+Y | annulla e ripete una pennellata |

Ogni pennellata è un passo della storia dell'editor. Il terreno si salva con il
livello. Durante il Play non si modifica.

## File

| file | contenuto |
|---|---|
| `nome.oxterrain` | RON: dimensioni, quote, layer, tipi di pianta (`TerrainDef` in `oxide_protocol::terrain`) |
| `nome.oxterraindata` | binario: altezze a 16 bit, pesi dei layer, piante dipinte |

Il secondo è il compagno del primo: il Content Browser li sposta, duplica e
cancella insieme, e il packaging li prende entrambi.

Heightmap: PNG a 8 o 16 bit, R16 e RAW a 16 bit. L'immagine si ricampiona sulla
griglia del terreno.

## Come funziona

- **Dati**: una griglia di campioni a 16 bit, divisa in chunk da 64 quadrati, al
  massimo 64 × 64 chunk. Le modifiche danno il rettangolo toccato, e tutto il
  resto (texture, collider, piante) aggiorna solo quello.
- **Disegno**: ogni chunk è una griglia condivisa, una per livello di dettaglio.
  Il vertex shader legge le quote da una texture. Il livello si sceglie dall'errore
  in pixel (`Terrain::lod_error`); i bordi seguono il vicino più rado, quindi non
  ci sono crepe. Il materiale è un `ExtendedMaterial` di `StandardMaterial`:
  deferred, ombre e motion vector sono quelli di Bevy.
- **Layer**: due texture di pesi. Al più 32 texture diverse per terreno. I
  materiali a grafo diventano funzioni dentro lo shader del terreno.
- **Collisioni**: un heightfield per chunk. Al caricamento si preparano su tutti i
  thread; durante una modifica si rifanno in un thread di lavoro. La navmesh li
  segue come ogni altro collider.
- **Foliage**: le piante dipinte si salvano; quelle che crescono da sole su un
  layer si calcolano vicino alla camera, sempre uguali. Le disegna Facet come
  istanze in blocco (`facet/bulk.rs`): nessuna entità per pianta.
- **Luce indiretta** (`gi.rs`): Patina ricava la scena da mesh normali, quindi
  ogni blocco di 4 × 4 chunk ha una mesh rada con lo stesso materiale, su un layer
  che le camere non disegnano. Si rifà 3 secondi dopo l'ultima modifica. La mesh è
  in unità da 32 m (l'entità ha scala 32): Patina decide voxel e card nelle unità
  della mesh, e in metri un blocco riempirebbe l'atlas dei distance field e
  chiederebbe migliaia di card.
- **Navmesh nel viewport**: i quadrilateri disegnati restano entro 15 cm dalle
  superfici; la navmesh vera è per celle, non per quadrilateri.

## Interrogare il terreno

`TerrainQuery` è un parametro dei sistemi, in coordinate del mondo: serve al
gameplay e alla generazione procedurale.

```rust
fn place_camps(ground: TerrainQuery) {
    let request = TerrainScatter { radius: 200.0, spacing: 25.0, slope: [0.0, 8.0], layer: "Grass".into(), ..default() };
    for point in ground.scatter(&request) { /* point.position, point.normal, point.slope() */ }
}
```

| funzione | risponde |
|---|---|
| `point(p)` | quota, normale, pendenza e layer sulla verticale di `p` |
| `distance(p)` | metri sopra il terreno, in verticale; negativi sotto |
| `layer(p, nome)` | quanto c'è di un layer |
| `area(centro, raggio)` | quote e pendenze minime, medie e massime, layer |
| `raycast(raggio, max)` | il primo punto colpito |
| `scatter(richiesta)` | punti a distanza minima, filtrati per pendenza, quota e layer |

I punti di `scatter` dipendono solo dal seme e dal posto: zone vicine combaciano,
quindi si può generare un pezzo di mondo alla volta.

## Control API e CLI

Le stesse operazioni del pannello, con la stessa storia dell'annulla. I parametri
li elenca `oxide editor help`.

| metodo | |
|---|---|
| `terrain.list`, `terrain.sample` | i terreni del livello; quota, normale, pendenza e layer in un punto, o sotto un'entità |
| `terrain.area`, `terrain.scatter` | com'è una zona; punti distribuiti con filtri |
| `terrain.create`, `terrain.set`, `terrain.import_heightmap` | terreno nuovo, dimensioni e quote, altezze da un'immagine |
| `terrain.layer` | cambia, aggiunge o toglie un layer |
| `terrain.tool` | lo strumento del mouse |
| `terrain.stroke`, `foliage.paint` | una pennellata lungo dei punti |
| `foliage.set` | cambia, aggiunge o toglie un tipo di pianta |

```powershell
oxide editor terrain.create size=512
```

```powershell
oxide editor terrain.stroke '{"tool":"raise","points":[[0,0],[40,10]],"radius":30,"strength":0.8}'
```
