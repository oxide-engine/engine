# Terrain Demo

Una valle di 512 m modellata e dipinta con il pannello Landscape dell'editor,
con erba e pini, da percorrere a piedi: WASD, Maiusc per correre, Spazio per
saltare, tasto destro del mouse per guardarsi attorno.

```powershell
cargo run -p terrain_demo
```

- `--bench`: un giro della valle dall'alto, poi i tempi dei frame.
- Le piante (`Content/foliage/*.glb`) le genera `tools/plants.py`: sono CC0.

Come funziona il terreno: `docs/terrain.md`.
