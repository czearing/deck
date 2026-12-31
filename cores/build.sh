#!/bin/bash
# Builds the cores Deck changes, and packs each as Deck downloads it: build.sh macos|windows
# What's packed beside a core, in a folder with its name, is what it uses as the console's own software.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
if [ "$1" = windows ]; then
  platform=win ext=dll cc=x86_64-w64-mingw32-gcc cxx=x86_64-w64-mingw32-g++
else
  # The old zlib in there takes fdopen away on a Mac, which newer Macs' headers don't build with.
  platform=osx ext=dylib cc="clang -Dfdopen=fdopen" cxx=clang++
fi

get() { # name, repository, commit
  rm -rf "$1" && mkdir "$1" && cd "$1"
  git init -q && git fetch -q --depth 1 "https://github.com/libretro/$2" "$3" && git checkout -q FETCH_HEAD
  git apply --ignore-whitespace "$here/$1.patch" # some of their sources end lines the Windows way
}

build() { # compiler flags
  make -j4 -f Makefile.libretro platform=$platform CC="$cc -w ${1:-}" CXX="$cxx -w"
}

mkdir -p out && out=$PWD/out

(
  get gw gw-libretro 864cffd1a73acfecc79c9e9daec9f45d71b44efd
  build "-include $PWD/src/gw_arena.h"
  zip -9q "$out/gw_libretro.$ext.zip" gw_libretro.$ext
)
(
  get bluemsx blueMSX-libretro 75de53a3c851e1e951f09add6b59314cdf06b46b
  build -Wno-incompatible-function-pointer-types
  mkdir -p bluemsx_libretro/Machines
  cp -R system/bluemsx/Databases bluemsx_libretro/
  cp -R system/bluemsx/Machines/*C-BIOS bluemsx_libretro/Machines/
  zip -9qr "$out/bluemsx_libretro.$ext.zip" bluemsx_libretro.$ext bluemsx_libretro
)
(
  get genesis_plus_gx Genesis-Plus-GX 5d0164bc3f6795c84bc1f0035554743d14604acc
  build
  zip -9q "$out/genesis_plus_gx_libretro.$ext.zip" genesis_plus_gx_libretro.$ext
)
(
  get vecx libretro-vecx 12140f798801cff7e4d132b4eb6f0483538ed243
  build
  zip -9q "$out/vecx_libretro.$ext.zip" vecx_libretro.$ext
)
