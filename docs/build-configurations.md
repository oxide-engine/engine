# Configurazioni di build del gioco

Come in Unreal, l'editor compila il gioco in una di tre configurazioni:

| Configurazione | Profilo cargo | Quando |
|---|---|---|
| Debug | `dev` | il nostro codice a opt-level 1, tutte le verifiche (debug-assertions, overflow): per inseguire un bug |
| **Development** (predefinita) | `development` | ottimizzata (opt-level 2 per i crate del workspace, 3 per le dipendenze e `oxide_render`), build incrementale, solo le tabelle delle righe come debug, niente debug-assertions: il gioco gira a velocità vera nel viewport e si ricompila ancora in fretta |
| Release | `release` | il gioco com'è in distribuzione (il packaging usa `dist`, vedi Cargo.toml) |

Si sceglie in **Editor Preferences › Game › Game build configuration** o dalla CLI
(`oxide editor game.build_config config=development`); cambiarla ricompila e
riavvia il gioco. Un progetto può fissarla in `oxide.toml`:

```toml
[game]
profile = "development"   # debug | development | release
```

La configurazione del gioco che gira si vede nella barra di stato
("Game: running · editing · Development"). Con `--game <exe>` la decide chi ha
compilato l'eseguibile, e la barra non la mostra.

Il profilo `development` sta nel `Cargo.toml` dell'engine e in quello del
template dei progetti. Un progetto creato prima non lo ha: l'editor lo compila in
Debug e lo scrive nell'Output Log (basta copiare il blocco `[profile.development]`
dal template).

Ogni profilo è una cartella di build a parte (`target/development`, più la sua
parte nella build-dir su S:): la prima build Development ricompila Bevy da zero
(circa 10 minuti, circa 25 GB).

## Misure: Sponza

2 dicembre 2026, RTX 4080 + Ryzen 9 5950X, `sponza --bench` (misura i primi
secondi dopo il caricamento di ogni variante) e, nell'editor, `viewport.stats`
ogni 3 s per 18 s. Sulla macchina giravano altre compilazioni: le misure
cambiano parecchio fra un giro e l'altro, il confronto vale fra configurazioni
misurate una dopo l'altra.

| | Sponza | con le tende | 10k candele |
|---|---|---|---|
| Debug, fuori dall'editor | 7–19 FPS | 6–18 FPS | 5–14 FPS |
| Debug, `--oxide-forward` | 12 FPS | 13 FPS | 11 FPS |
| **Development**, fuori dall'editor | **48–57 FPS** | **49–56 FPS** | **46–50 FPS** |
| Debug, nell'editor | 19–22 FPS | | |
| **Development**, nell'editor | **31–69 FPS** | | |

- Development è circa 3 volte più veloce di Debug, e nell'editor va come fuori:
  l'editor (finestra riagganciata, polling del BRP, gizmo) non costa frame che si vedano.
- Il rendering forward non è più veloce del deferred.
- Release fuori dall'editor non è stata misurata: la sua build (altri ~25 GB su
  S:) non ci stava.
