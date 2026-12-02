# facet_test

Scena di prova di Facet (geometria virtualizzata): i Megascans del progetto
`C:\OxideProjects\FacetTest` in sei file, con sei copie ciascuno a distanza
crescente perché si veda il LOD.

Il progetto ha `[game] dir` verso questa cartella, quindi si apre
dall'editor (`oxide editor launch --project C:\OxideProjects\FacetTest`) e da
riga di comando:

```powershell
cargo run --release -p facet_test -- --oxide-project C:\OxideProjects\FacetTest
```

Opzioni di Facet: `--facet-view clusters|lod_level|pages|…`, `--facet-stats`,
`--facet-off`. Lo stesso contenuto senza editor è anche nell'esempio
`cargo run -p oxide_runtime --example facet_megascans --release -- --oxide-project C:/OxideProjects/FacetTest`.
