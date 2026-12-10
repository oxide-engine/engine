# flowers.spz: source and licence

"3D gaussian model of a bouquet of flowers" by Jean-Eudes Marvie
(https://jmarvie.com), licensed under CC BY 4.0
(https://creativecommons.org/licenses/by/4.0/).

Source: `flowers_1.ply` in
https://developer.download.nvidia.com/ProGraphics/nvpro-samples/flowers_1.zip
(listed among the datasets of NVIDIA's vk_gaussian_splatting sample,
https://nvpro-samples.github.io/vk_gaussian_splatting/datasets/), downloaded
on 2026-12-09.

Changes: reduced from 562 974 to the 100 000 Gaussians that cover the most
(opacity × area of the two largest axes), spherical harmonics cut to the
first band, turned from the training axes (Y down) to Y up, and written as
SPZ version 3. The full model was used to measure the GPU cost
(`docs/live.md`, "Phase 6 decisions: Gaussian splatting").
