# Cores Deck changes

Built by `build.sh` into the release named [cores](https://github.com/czearing/deck/releases/tag/cores), where Deck downloads
them from. Every other core is libretro's own.

- `gw.patch` gives [Game & Watch](https://github.com/libretro/gw-libretro) save states, which it has none of. One only loads in the
  build that made it, so changing this ends the states people have.
- `bluemsx.patch` has the controller type the keys [MSX](https://github.com/libretro/blueMSX-libretro) games read, and hands Deck a
  cartridge's battery memory. It comes with C-BIOS, a free stand-in for the MSX's own software. It's under the GNU GPL v2, and so
  is the patch.
