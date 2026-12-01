# Credits

VKtory is a fork of **VIctory** (https://github.com/Marvisak/VIctory), a GPL-3.0 project by Marvis
that runs an Xbox Series title on a PC by porting its platform layer: a loader, high-level
implementations of the console's system libraries, a translator for the console's GPU shaders, and
a Direct3D 12 renderer. VKtory keeps VIctory's loader, HLE, formats and shader translator, and
replaces the renderer path with a direct Vulkan backend for Linux.

The VKtory history starts fresh; the work it is built on came from these people.

## VIctory and its community forks

- **Marvis**: author and maintainer of VIctory.
- **fxceless**: the most complete community fork of VIctory (renderer, ray tracing, texture and
  translator fixes, many of them ported here).
- **Duff**, and the authors of the D3D12-path forks this work studied and ported from: avatarmanz,
  Belobug, DexNom, Slaktarn700, Texbirds, trustno1-coder, myokex.

## Contributors to the code VKtory carries

Everyone with commits in the history this tree grew from (VIctory, its pull requests, and the forks
merged into it):

给伊莉雅补魔, Vyacheslav Venglovsky, Maraco91, Manuel Pérez, TG0000, marquezini, r4., quaternion, tedin7, ifBars, fuzeofficial, FIocker, Enzo Souza Duarte, 9hvn9yt2vk-netizen, Noname0202, Luiz Neves, LF2000 Builder, fever308, EatCodeSleep2, Tex, raffclar, jaschinski97-ops, BastienRdz, AnoHunted, 0xkn0wh3r3, Yaekai, Vanthys, spacede, Saitken91, Pedro Fortunato, nathanbzrr, Louis Faust, lameloball2813-ui, KoLolX3, Jeremy Goldberg, hophaver, Henrique Bueno, Exorion, BaggyALPHA, Andrea Casale, AlanQiang0418, ZazaJr24, warmooff-ops, Vax, Thomas Askharoun, SlopComp, slatefield, pgm1207, pes7, Omeya Sawant, oddiums, NuraadGit, Nostyxx, Nixitov, nino-exe, Mumogg, moe-miau, mgunes1311-lab, meower, Maledetto, Lyrnc, Luiz Otavio Mello de Campos, Luiz Gustavo Benicio Neves, LUIS LARIOS, lordon1a, LaunchDoesntCode, julio, itsRevela, ismailchaka1, imjustprism, heromike405-arch, HailLucifer666, Giuseppe Rainone, Fuzeofficial, fluffyflattershy-afk, F1reworks, Eduardo Bertozzi, DoubleD17, DocBlack89, divyeshganta, Diego, Devin, Deliu Alexandru-Darius, David Palacios, Dathinel, cxccxc, Codex, Carlos Sant'Anna, Calvix2k, bvtterbroot, broccolize, Bloxive, Aws, ashrafsdrop, artor410, alessiodeia, AgneyaK, Advait Palve, Abdellah K..

Contributions taken in through pull requests to VIctory after the fork point include work by
0xkn0wh3r3 (HLE async calls and task queues), Manuel Pérez (XAsync cleanup), F1reworks
(XTaskQueue ports), Mumogg (title memory range), Deliu Alexandru-Darius (cube-map denormals), and
fxceless (BC7 rotation in BCPack).

The exact form of the console's 64-lane compute programs on hosts of 32-lane waves (two console
lanes per host lane: the shader translator's `fold.rs`, its lowering and its GPU tests) is ported
from VIctory-NVIDIA (https://github.com/trustno1-coder/VIctory-NVIDIA), work by
aventureroestelar-source, with Peter Großmann's fix for the joins of folded lane masks.

## Prior art read

shadPS4, vkd3d-proton, dxil-spirv (MIT, used as the DXIL to SPIR-V step), DXVK, Wine/Proton, XCL
(read for how the same problems are solved elsewhere; no code copied).

Copyright notices in individual files are kept as their authors wrote them. VKtory is licensed
under the GNU General Public License v3.0 (see LICENSE).
