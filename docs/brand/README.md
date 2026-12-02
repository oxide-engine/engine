# Marchio OxideEngine

Monogramma **OE**: un disco color ruggine con un foro tondo (la O) e quattro feritoie che lasciano tre bracci (la E). Concept generato con Grok Imagine, ricostruito in vettoriale con VectorCraft e animato con EffectCraft (app ArtCraft). Tutto si rigenera dagli script: niente va ritoccato a mano.

## Colori e font

| Nome | Valore | Uso |
|---|---|---|
| Orange | `#DB4316` | il segno |
| Ink | `#1A1715` | testo su fondi chiari |
| Paper | `#F2EEEA` | testo su fondi scuri |
| Dark | `#121110` | fondo dell'icona e della splash |

Scritta "OxideEngine" in **Lato**: "Oxide" Bold, "Engine" Light (SIL Open Font License). Negli SVG è convertita in tracciati, quindi non serve il font installato.

## File

| Cartella | Contenuto |
|---|---|
| `mark/` | solo il segno, 512×512: `orange`, `black`, `white` senza fondo; `-on-dark` (quadrato scuro arrotondato), `-on-white`, `-on-black`. SVG, PNG e sorgente `.vectorcraft` |
| `icon/` | icona dell'app: `oxide.ico` (16–256 px), PNG 256 e 512 |
| `wordmark/` | segno con scritta: `horizontal`, `stacked` e `text` (solo scritta), nelle stesse varianti di colore e fondo; `orange` va su fondi chiari, `orange-light` su fondi scuri |
| `motion/` | `oxide-reveal.mp4/.webm` (apparizione del logo su nero, 4.5 s) e `oxide-reveal-end.png`; `splash-loop.mp4/.webm` (fondo animato della splash, loop perfetto di 4 s), `splash.png` (960×540) e `splash@2x.png` (1920×1080); progetti `.ecproj` per EffectCraft |
| `crates/oxide_editor/assets/brand/` | generati dagli stessi script: `oxide.ico` (icona dell'eseguibile dell'editor), `mark.png` (barra del titolo), i tre livelli della splash |
| `alternatives/hex/` | la prima proposta, il dado esagonale |

Video a 1920×1080, 60 fps.

## Splash dell'editor

La finestra è di **960×540** pixel logici. L'immagine contiene solo fondo, segno fantasma, bagliore, scie e logo con la scritta; versione, stato e barra del caricamento li disegna l'editor (`crates/oxide_editor/src/splash.rs`), così restano allineati a ogni scala dello schermo. L'editor compone i livelli `crates/oxide_editor/assets/brand/splash-*.png` e anima da sé bagliore e scie, con gli stessi numeri di `motion/splash.jsx`.

Misure in pixel logici della finestra (a 1920×1080 si raddoppiano):

| Elemento | Posizione e dimensione | Aspetto |
|---|---|---|
| Versione (`Version 0.1.0`) | x 228, linea di base y 310 | Lato Regular 20 px, `#8A817A`, opaco, spaziatura 0,04 em |
| Testo di stato (`Starting the game…`) | x 90, linea di base y 478 | Lato Regular 13 px, `#8A817A`, opaco |
| Binario della barra | x 90, y 489, 780 × 2, raggio 1 | `#2A2522`, opaco |
| Barra di avanzamento | come il binario, larga 780 × avanzamento | `#DB4316`, opaco, sopra il binario |
| Bagliore | tutta la finestra | opacità 10% ± 4%, sinusoide di periodo 4 s |

## Rigenerare

```powershell
.\docs\brand\build.ps1
```

```powershell
.\docs\brand\motion\build_motion.ps1
```

Servono VectorCraft ed EffectCraft installati in `C:\Program Files\`, e il font Lato. `common.ps1` contiene la geometria del segno e le misure della scritta; `gen_logo.ps1` e `gen_wordmark.ps1` producono i comandi per `vectorcraft-cli`; `motion/*.jsx` sono gli script delle animazioni per `effectcraft-cli`.
