# Cores Deck changes

The exact build of every core Novel also plays games on is in `pinned.txt`, and `pin.sh` keeps those builds in the release named
[cores](https://github.com/czearing/deck/releases/tag/cores) under their own hashes. Places only go both ways while the two are built
from the same source, so change one only together with Novel's, after trying places both ways.

The ones below are built by `build.sh` with Deck's own changes. Every other core is libretro's own.

- `gw.patch` gives [Game & Watch](https://github.com/libretro/gw-libretro) save states, which it has none of. They hold names
  and never addresses, so one loads in every build, and Novel's has the same patch.
- `bluemsx.patch` has the controller type the keys [MSX](https://github.com/libretro/blueMSX-libretro) games read, and hands Deck a
  cartridge's battery memory. It comes with C-BIOS, a free stand-in for the MSX's own software. It's under the GNU GPL v2, and so
  is the patch.
- `genesis_plus_gx.patch` redraws every tile when a place loads, as Game Gear pictures came back blank, and lays places out
  the same in 32-bit builds, which Novel's is. It's under the core's own non-commercial license.
- `vecx.patch` stops [Vectrex](https://github.com/libretro/libretro-vecx) places being written past their end, and makes them the
  same size everywhere. It's under the GNU GPL v3, as the core is.
- `parallel_n64` is the build of [ParaLLEl N64](https://github.com/EmulatorJS/parallel-n64) browsers play on, unchanged, so places
  go both ways. It's under the GNU GPL v2.
