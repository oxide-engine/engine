# Text to Animation

Write what a character does and get the clip, on your own skeleton (issue #204). It is an [add-on](addons.md) of the editor, free, whose
sources are in a private repository of their own (`tools/text-to-animation`, an optional submodule): the engine only knows add-ons.
Everything runs on this computer. The model is NVIDIA Kimodo, with a text encoder based on Llama 3; it runs on any graphics card with
Vulkan.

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

## Numbers

An RTX 4080, clips of 4–5 seconds, the model already in memory:

| | Time | Memory |
|---|---|---|
| Graphics card and processor (as it comes) | 5–6.5 s | 1.5 GB of the card, 8 GB of the computer |
| All on the graphics card | 6 s | 10 GB of the card |

10 seconds of motion take about 9 s. The model loads in 8–12 s the first time and leaves the memory after 10 minutes without work (a setting).
The same model on CUDA takes 3.4 s where Vulkan takes 4.8 s, and gives the same motion: 0.03° of difference on average, 1.2° at most, less than
2 mm on the ground. The libraries of Vulkan are 54 MB, those of CUDA about 580; and it runs on AMD and Intel cards too, which nobody has tried yet.
