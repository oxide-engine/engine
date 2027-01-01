# Text to Animation

Write what a character does and get the clip, on your own skeleton (issue #204). It is an [add-on](addons.md) of the editor, free, whose
sources are in a private repository of their own (`tools/text-to-animation`, an optional submodule): the engine only knows add-ons.
Everything runs on this computer. The model is NVIDIA Kimodo, with a text encoder based on Llama 3; it runs on any graphics card with
Vulkan, and faster with CUDA on NVIDIA's.

## The first time

*Edit › Add-ons*, *Install ▾ › From a File…*, or `oxide addon install <zip>`. The panel then offers to download the model: 9.3 GB, once, after you
have read and accepted its two licences (only a person can). Who has it already points *Folder of the Model*, in the settings of the add-on, to it.

## In the editor

- **Tools › Text to Animation** opens the panel for a clip in one go. Words, duration, *Loop*, and the `.oxanim` that gets it. The clip goes in `Content/animations`.
- **Create › Text to Animation** in the Content Browser: a document, to try and choose.
  - *Segment* has the words, the duration, the direction and the **takes**: every *Generate* adds one, none is lost, and the one that is selected
    is used. *Takes* makes up to four at once. A **seed** that is fixed gives the same motion for the same words.
  - *Timeline* has up to 16 segments in a row, from 1 to 10 seconds. Each goes on from the one before, without a cut. A yellow edge says that
    the take was made for other words, or to go on from another take: *Generate All* makes again what is needed.
  - *Direction*: a **heading** (it turns that way within a second and keeps going) or a **point** where it has to be at the end. Both have a handle
    in the preview; a double click on the ground puts a point there. When a take does not get there the panel says by how much.
  - *Clip* has the character, the **loop** and what the clip is for. The loop finds the part that repeats best, says how well it closes, and closes
    it so that the last frame is the first. With *All of It* its edges can be dragged on the timeline.
  - *Create Animation…* writes a `.glb` in Content and adds it to the graph of the character, with the retarget on.

The takes are in the folder `<document>data` beside the document: keep it under version control with it. *Delete the Files of Deleted Takes*, in the
menu of *Clip*, empties it of what nothing uses.

Write in English, one action for each segment, starting from "a person": *a person walks forward, tired*.

## From the command line

```powershell
oxide editor command.run command=altercode.text_to_animation.generate prompt="a person walks forward, tired" loop=true character=hero/hero.oxanim wait=true
```

`segments` instead of `prompt` for several actions in a row, `[{ "prompt", "seconds"?, "seed"?, "direction"?: { "heading": 90 } | { "point": [ahead, right] } }]`.
`altercode.text_to_animation.batch` makes a list, `items`, each with the arguments of `generate`: one that fails says why and the others go on.
The answer has the clip, its length, how the loop closes and the seeds, to make it again.

## NVIDIA cards

CUDA goes by itself, and there is nothing to choose:

1. The add-on asks the driver which card there is. When CUDA can run on it, the panel offers its libraries: 0.7 GB, once, after NVIDIA's licence
   is accepted. *Not Now* takes the offer away for good; it stays in *Edit › Add-ons*, under *Large Files*.
2. From then on the model runs on CUDA. *Graphics Card With*, in the settings of the add-on, goes back to *Vulkan*.
3. If it does not start, runs out of memory or gives numbers that are not a motion, the same clip is made with Vulkan at once, and the panel says what CUDA
   said, with *Try CUDA Again*. A failure is remembered until the card, its driver or the add-on changes; one for lack of memory, only until the model leaves the memory.

The libraries have the kernels of GeForce GTX 10, RTX 20 and GTX 16, RTX 30 and RTX 40. On an RTX 50 the driver translates those of the RTX 40, the first time it is
used. Only an RTX 4080 was tried. CUDA is not in the package because it is ten times larger than all the rest, and nobody else needs it; the computer needs the
driver only, not the CUDA Toolkit. The answer of a command says in `device` what made the clip.

## Numbers

An RTX 4080, the model already in memory:

| | 4.5 s of motion | 10 s of motion | Memory |
|---|---|---|---|
| Vulkan, words on the processor (as it comes) | 5.1 s | 8 s | 2.5 GB of the card, 8 GB of the computer |
| Vulkan, all on the graphics card | 4.5 s | 8 s | 10 GB of the card |
| CUDA, words on the processor | 3.1 s | 4.5 s | 1.5 GB of the card, 8 GB of the computer |
| CUDA, all on the graphics card | 2.9 s | 4.5 s | 9.5 GB of the card |

The model loads in 8–12 s the first time and leaves the memory after 10 minutes without work (a setting). CUDA and Vulkan give the same motion: 0.02° of
difference on average, 0.3° at most, less than 5 mm on the ground. Nobody has tried AMD and Intel cards yet.

`ggml-cuda.dll` has only what the two models compute (`backend/patches/ggml`): 88 MB, where the whole one is 407 for fewer cards. The rest of the download is cuBLAS.
