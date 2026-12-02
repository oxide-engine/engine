# patina_test

Scena di prova di Patina (illuminazione globale): una Cornell box, un
corridoio illuminato solo di rimbalzo, un pannello emissivo e alcuni Megascans
(scogliere, rocce, un container, vegetazione) dal progetto
`N:\OxideProjects\PatinaTest`.

```powershell
cargo run --release -p patina_test -- --oxide-project N:\OxideProjects\PatinaTest
```

- `--no-patina`: senza Patina, per il confronto.
- `--bench`: percorso fisso della camera, stampa ms medi e p99.
- `--oxide-view <id>`: un visualizer (`patina.overview`, `patina.global_sdf`, …).
- `--oxide-screenshot <file.png>` (con `--oxide-screenshot-delay <s>` e
  `--oxide-exit-after-screenshot`): screenshot automatico.
- `--camera <x,y,z,tx,ty,tz>`: posizione e punto guardato della camera iniziale.

Controlli: WASD/QE, tasto destro + mouse per guardare, Shift veloce.

I Megascans sono copiati da `A:\FabLibraryCache` (che non si modifica) in
`Content/Megascans` del progetto e importati con `oxide import`.
