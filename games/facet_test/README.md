# facet_test

Test scene for Facet (virtualized geometry): the Megascans of the project
`N:\OxideProjects\FacetTest` in six files, with six copies each at increasing
distance so the LOD can be seen.

The project has `[game] dir` pointing to this folder, so it opens
from the editor (`oxide editor launch --project N:\OxideProjects\FacetTest`) and from
the command line:

```powershell
cargo run --release -p facet_test -- --oxide-project N:\OxideProjects\FacetTest
```

Facet options: `--facet-view clusters|lod_level|pages|…`, `--facet-stats`,
`--facet-off`. The same content without the editor is also in the example
`cargo run -p oxide_runtime --example facet_megascans --release -- --oxide-project N:/OxideProjects/FacetTest`.
