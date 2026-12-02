# VFX: particelle GPU

## Scelta: sistema nostro in `oxide_render`, non `bevy_hanabi`

Valutato `bevy_hanabi` 0.20.0 (l'ultima, per Bevy 0.20) contro un sistema nostro in compute WESL.

| | `bevy_hanabi` 0.20 | Sistema nostro |
|---|---|---|
| Compatibilità con Bevy 0.20.1 | sì | sì (stesso codice del renderer) |
| Simulazione | GPU, molto ottimizzata (dispatch indiretti, batching, ordinamento) | GPU: una dispatch e un draw per emettitore |
| Moduli richiesti (spawn, forma, velocità, forze, colore e dimensione nel tempo, lifetime, flipbook, blend) | tutti, e molti di più | tutti, a parametri fissi |
| **Soft particles** | **no**: gli shader generati non leggono la profondità | sì, dalla depth del prepass (che contiene anche Facet) |
| Formato dell'effetto | grafo di espressioni (`EffectAsset`), RON verboso e legato alla versione | `.oxfx` RON a campi fissi, lo stesso che modifica l'editor |
| Modifiche dal vivo | cambiare struttura ricompila gli shader dell'effetto | solo uniform: niente ricompilazione |
| Deferred, Facet, Patina | fasi di Bevy (Transparent3d): funziona sopra la luce, niente aggancio a Patina | passata dopo il trasparente, profondità di Bevy e Facet; luce emessa come `PointLight`, che Patina legge |
| Manutenzione | ~45 000 righe esterne; ogni versione di Bevy aspetta la sua release | ~1 500 righe nostre, aggiornate insieme al renderer (Bevy è già fissato a `=0.20.1`) |

Il sistema nostro copre ciò che serve, aggiunge le soft particles e si integra con il resto del renderer senza strati di traduzione. `bevy_hanabi` resta l'alternativa se servissero effetti molto più ricchi: grafi di moduli arbitrari, ribbon/trail, collisioni con la profondità.

## Come funziona

Vedi le sezioni sotto, aggiornate a ogni punto.
