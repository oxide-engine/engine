# Animazione

L'animazione di Oxide sta nel crate `crates/oxide_animation`. `OxidePlugins` la
aggiunge da solo con la feature `animation` di `oxide_runtime`, attiva di
default; dal gioco si raggiunge come `oxide_runtime::animation`.

```rust
use oxide_runtime::animation::prelude::*;

commands.spawn((
    Name::new("Player"),
    CharacterController::default(),
    Animator::new("characters/mannequin/mannequin.oxanim"),
    Transform::from_xyz(0.0, 0.9, 0.0),
)).with_children(|p| {
    // Il modello glTF (un figlio qualsiasi con l'AnimationPlayer di Bevy).
    p.spawn((AssetInstance { path: "characters/mannequin/UAL1_Standard_RM.glb".into() }, Transform::from_xyz(0.0, -0.9, 0.0)));
});

fn drive(mut q: Query<(&mut Animator, &CharacterState)>) {
    for (mut animator, state) in &mut q {
        animator.set_float("speed", state.velocity.xz().length());
        animator.set_bool("grounded", state.grounded);
    }
}
```

## Manichino e clip

Servivano un manichino umanoide e animazioni vere, con una licenza che
permetta di metterli nei progetti e nel template. Le fonti, nell'ordine
richiesto:

| fonte | cosa c'è | uso |
|---|---|---|
| RGBMocap dell'utente (`N:\Projects\SurviveCanarias\Mocap\rgbmocap`, progetti in `S:\RGBMoCap\projects`) | 20 FBX di salita e discesa da un pick-up (Hilux), scheletro di Unreal (Manny: `pelvis`, `spine_01…05`, `neck_01…02`, 88 ossa), 30 fps, nessuna mesh | una clip, convertita in glTF (sola lettura sulla sorgente) e usata con il retarget come azione `car_exit` |
| export non-`.uasset` di SurviveCanarias | solo gli stessi FBX; le animazioni di Unreal sono `.uasset` | nessuno in più |
| **Quaternius, Universal Animation Library [Standard]** (itch.io, v3.0 del 16/6/2026) | manichino umanoide (8,5 k vertici, 65 ossa con nomi alla Unreal: `root`, `pelvis`, `spine_01…03`, `Head`, `clavicle_l`…) e 43 clip a 30 fps, in due versioni: con root motion (`_RM`) e senza | manichino e locomozione |

Licenze:

- **Universal Animation Library: CC0 1.0** (pubblico dominio, `License.txt`
  nel pacchetto, copiato come `LICENSE-UAL.txt` accanto al modello). Scaricata
  da <https://quaternius.itch.io/universal-animation-library> (pagina del
  pacchetto: <https://quaternius.com/packs/universalanimationlibrary.html>),
  file `Universal Animation Library[Standard].zip`, 15 MB, versione gratuita.
- **Clip nostre** (`Wave`, `Turn_L90`, `Turn_R90`): CC0 come la sorgente da cui
  sono derivate. Le genera `tools/animation/ual_clips.py` (Python, solo
  libreria standard) dal glb della UAL:
  - `Wave`: `Idle_Loop` con il braccio destro alzato che saluta;
  - `Turn_L90` / `Turn_R90`: i passi di `Walk_Loop` sul posto con l'osso
    radice che ruota di ±90°, per provare il root motion di rotazione.
- **Clip RGBMocap**: registrazione dell'utente (progetto SurviveCanarias),
  usata solo nel progetto di prova `AnimTest`, non nel repository.

Mancavano nella UAL gratuita il giro sul posto e il saluto: sono le clip
nostre sopra. Le altre richieste ci sono: `Idle_Loop`, `Walk_Loop`,
`Jog_Fwd_Loop`, `Sprint_Loop`, `Jump_Start`, `Jump_Loop`, `Jump_Land`,
`Punch_Jab`, `Sword_Attack`, `Roll`, `Hit_Chest` e altre 30.

Conversioni:

- FBX RGBMocap → glTF con Blender 5.1 in background
  (`import_scene.fbx` con `automatic_bone_orientation=False`, export GLB con
  campionamento forzato a 30 fps, solo scheletro). L'armatura ha scala 0,01
  (centimetri di Unreal): il retarget lavora in coordinate globali, quindi la
  scala non conta.
- UAL: nessuna conversione, i glb sono già pronti. Il manichino guarda +Z
  (convenzione glTF), è in T-pose, alto ~1,8 m; il root motion sta sull'osso
  `root`, figlio del nodo `Armature`.

Dove stanno:

| progetto | contenuto |
|---|---|
| `N:\OxideProjects\AnimTest` | glb UAL originale (`UAL1_Standard_RM.glb`, 7,6 MB, 43 clip), `UAL1_Oxide_Extra.glb` (solo scheletro, le tre clip nostre), `mocap/rgbmocap_car_exit.glb` (286 KB), `mannequin.oxanim` |
| `games/gameplay_demo` | `Mannequin_Demo.glb` (2,6 MB): manichino con le clip della demo più le nostre (`ual_clips.py subset`) |
| `templates/game` | `Mannequin.glb` (2,2 MB): manichino con idle, walk, jog, salto e le nostre |

Tempi dei passi (contatto della punta del piede col suolo, calcolati dal glb):
walk 0,033 e 0,70 s su 1,333; jog 0,1 e 0,533 su 0,933; sprint 0,1 e 0,433 su
0,667. Velocità del root motion: walk 0,975 m/s, jog 5,26 m/s, sprint 8,25 m/s.
Usate come posizioni del blend space, i piedi non scivolano.
