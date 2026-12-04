# Terreno e foliage

Il terreno di Oxide sta nel crate `crates/oxide_terrain`. `OxidePlugins` lo
aggiunge da solo con la feature `terrain` di `oxide_runtime`, attiva di default;
dal gioco si raggiunge come `oxide_runtime::terrain`.

```rust
commands.spawn(Terrain::new("terrains/valley.oxterrain"));
```

L'esempio è `games/terrain_demo`.

> **Stato (4 dicembre 2026).** Provati dal vivo: creare un terreno, Raise e la
> pittura dei layer col mouse, annulla, erba che cresce da sola, salvare e
> riaprire, collisioni e navmesh. Da fare: gli altri pennelli, la vegetazione
> dipinta col mouse, l'importazione di una heightmap, i materiali a grafo sui
> layer, la luce indiretta, le misure di velocità e i test di tutto il workspace.
> All'esempio manca `Content/terrains/valley.oxterrain`.
>
> Difetti noti: parte dei fili d'erba è nera; Frame Selected non inquadra il
> terreno; nel pannello Landscape la barra di scorrimento copre il bordo destro;
> la navmesh finisce con un bordo dritto, da capire.

## Nell'editor

1. **Add › Terrain** mette un terreno nel livello e apre il pannello **Landscape**
   (anche con Maiusc+2, o aprendo un terreno dal Content Browser).
2. **Sculpt**: Raise, Lower, Smooth, Flatten, Noise, Ramp. Si trascina col tasto
   sinistro sul terreno; il cerchio mostra raggio e sfumatura.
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
  che le camere non disegnano. Si rifà 3 secondi dopo l'ultima modifica.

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
