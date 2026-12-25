# Phase 6 results: AI tools

Measured 25 December 2026 on a MacBook with an M1 and 16 GB, while other programs kept it busy. Made on the branch `phase-6`.

**The goal is met on the Mac:** every AI tool works with the network blocked once its model is there, and works on the processor alone. On Windows and Linux the code has only been checked by the compiler.

**To decide before a release:** the model behind subject masks was trained on pictures that may only be used for research and teaching. See [licences](#models-and-licences).

## What works

- **Models** are downloaded the first time a tool needs one, after asking. Each has a fixed version and is checked against a fingerprint. File > AI Models lists and deletes them. Photos never leave the computer.
- **Masks** for the subject, background, sky, people, single objects and distance. People can be narrowed down to face, skin, hair, clothes or extras such as glasses. Objects are clicked or boxed in.
- **AI masks in presets,** and copied to other photos, are worked out again for each photo.
- **Denoise** for RAW photos, before anything else happens to them. The result is kept, so later changes are quick.
- **Remove** fills the place of something you paint over.
- **Lens blur** with a choice of what is in focus, how much around it stays sharp, and how strongly lights shine.
- **Assisted culling** finds soft photos, closed eyes and repeats. It suggests, and you decide.

## Against the targets

| | Measured | Target |
|---|---|---|
| App without models, packed | **18 MB** (67 MB unpacked) | 60 MB |
| Exposure slider with lens blur, typical / slowest 5% | 5.3 / 7.3 ms | 16 ms |
| Lens blur slider | 4.6 / 6.0 ms | 16 ms |
| Denoise slider | **78 / 86 ms** | 16 ms |
| Memory with models at work | **1.2 to 2.0 GB** | 1.5 GB for editing 45 MP |

How long the tools take on a 24 MP photo, the first time:

| Tool | Time |
|---|---|
| Sky / people / distance / subject | 0.9 / 0.7 / 1.4 / 1.9 s |
| Object, first click / each further one | 3.0 / 0.2 s |
| Removing two things | 14 s |
| Denoise on the graphics chip / on the processor alone | 15 / 126 s |
| The same photo again | about 1 s, export included |
| Culling | 0.1 s a photo |

- **On an overloaded machine** the tools took two to eight times as long. The window stayed smooth.
- **Noise,** tried on photos with noise added: at ISO 3200 the signal-to-noise ratio rises from 32 to 43 dB, at 25600 from 20 to 34 dB.
- **Culling 447 photos** found 21 out of focus, 32 with closed eyes and 205 similar ones in 95 groups.

## Known gaps

**Not tried**

- **Real Windows and Linux machines.** ONNX Runtime, which runs the models, has no ready-made version for Macs with Intel chips. A build without the AI tools is possible there.

**Limits of the models**

- **Remove** leaves patches in dense, irregular places such as driftwood.
- **Sky** masks can leave a thin light rim around hair.
- **Clothes** can include a little bare leg.
- **Closed eyes:** looking down counts as closed. Behind sunglasses or in blurred faces it is a guess.
- **Denoise** does nothing for JPEGs and other finished pictures.

**Speed**

- **The Denoise slider** starts the photo's drawing from the beginning, so it is not as smooth as the others.
- **Batches with three or more kinds of AI masks** load models again for every photo, as only two tools are kept in memory.

## Models and licences

Nothing here is part of PhotoMagic. Users download the models from where their makers, or others, have put them.

| Tool | Model | Licence | Trained on |
|---|---|---|---|
| Denoise | [TreeNet](https://github.com/rymuelle/RawForge) | MIT | RawNIND |
| Subject | Those for people and objects, below, since Phase 7. Before, it was [IS-Net](https://github.com/xuebinqin/DIS) | | |
| Sky | [U²-Net for skies](https://github.com/xiongzhu666/Sky-Segmentation-and-Post-processing) | MIT | Not stated |
| People | [D-FINE nano](https://github.com/Peterande/D-FINE) and [MediaPipe](https://huggingface.co/FreeHugsForRobots/ps-skin-seg) | Apache-2.0 | COCO; not stated for MediaPipe |
| Objects | [SAM 2.1 tiny](https://github.com/facebookresearch/sam2) | Apache-2.0, trained models included | SA-V and others |
| Distance | [Depth Anything V2 Small](https://github.com/DepthAnything/Depth-Anything-V2) | Apache-2.0, for this size only | Several sets |
| Remove | [LaMa](https://github.com/advimman/lama) | Apache-2.0 | Places, which is offered for research |
| Culling | [YuNet](https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet) and [OCEC](https://github.com/PINTO0309/OCEC) | MIT | WIDER FACE, which is non-commercial; several sets for eyes |

- **Whether the terms of training data bind the finished model is disputed.** This is a list of what was found, not legal advice. Not every set was traced.
- **For personal use** none of this is in the way.
- **Every model is offered under the licence in the table,** by its makers or by someone who converted it. That was not so for IS-Net: only its code had a licence, and its training photos ([DIS5K](https://github.com/xuebinqin/DIS/blob/main/DIS5K-Dataset-Terms-of-Use.pdf)) are not for commercial use. So it was replaced in Phase 7.
- **What is left:** the photos behind the culling and Remove models are meant for research, and for skies and parts of people nobody says which ones were used.
- **Turned down** for their licence: RawNIND's own models (GPL-3.0), Nagi Denoise (non-commercial), and people models based on SegFormer (non-commercial).

## How it is built

- **`pm-ai`** holds everything that needs a model. Without its `runtime` feature the app builds and works as before.
- **Masks** come out of the models small and blurry. They are then fitted to the edges in the photo, on the graphics chip, for whatever is on screen.
- **Results are kept** in a folder of up to 5 GB, under a name made from the photo and the settings they depend on. The ones not used for longest go first.
- **Processor or graphics chip:** only denoising uses the chip. Its first piece is worked out both ways, and if the answers differ, the processor does the rest. `PHOTOMAGIC_NO_CHIP=1` leaves the chip out from the start.
- **Remove** borrows fine detail from similar places in the photo, as the model itself only sees a small picture.
- **The catalogue has a new format.** It is brought up to date when first opened. Older versions of PhotoMagic cannot open it afterwards.

## Trying it

```sh
cargo run --release -p pm-cli -- models download all
PHOTOMAGIC_TEST=models PHOTOMAGIC_MODELS=<folder with models> \
    target/release/photomagic --self-test <results> <folder of photos>
```

`culling` and `sharing` instead of `models` try culling on its own, and AI masks in presets, batches and exports.
