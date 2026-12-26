# Showcase generators

They write the content of the Showcase template (`templates/showcase`):

```powershell
python tools/showcase/make_rock.py templates/showcase/Content/models/rock.glb 7
python tools/showcase/make_levels.py templates/showcase
```

- `make_rock.py`: a procedural boulder, 330,000 triangles at 7 subdivisions
  (glTF axes, +Y up; the import turns it Z up). The template's
  `Content/.oxassets` turns Virtual Geometry on for it.
- `make_levels.py`: `levels/patina.scn.ron`, `levels/facet.scn.ron` and the
  three materials of the Patina level. X forward, Y right, Z up
  (`docs/axes.md`). With `patrol` as second argument it writes only
  `levels/patrol.scn.ron`: the other two were changed in the editor since, and
  writing them again loses those changes.

Both need Python with NumPy. Change the generators, not the files they write,
and run them again; then check the levels in the editor (a project made with
`oxide new --template showcase`).
