#!/bin/bash
# Builds the cores Deck changes, and packs each as Deck downloads it: build.sh macos|windows
# What's packed beside a core, in a folder with its name, is what it uses as the console's own software.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
if [ "$1" = windows ]; then
  platform=win ext=dll gl=-lopengl32 cc=x86_64-w64-mingw32-gcc cxx=x86_64-w64-mingw32-g++
else
  # The old zlib in there takes fdopen away on a Mac, which newer Macs' headers don't build with.
  platform=osx ext=dylib gl="-framework OpenGL" cc="clang -Dfdopen=fdopen" cxx=clang++
fi

get() { # name, repository, commit
  rm -rf "$1" && mkdir "$1" && cd "$1"
  git init -q && git fetch -q --depth 1 "https://github.com/$2" "$3" && git checkout -q FETCH_HEAD
  # Some of their sources end lines the Windows way.
  if [ -f "$here/$1.patch" ]; then git apply --ignore-whitespace "$here/$1.patch"; fi
}

build() { # makefile, compiler flags, then anything for make
  make -j4 -f "$1" platform=$platform CC="$cc -w ${2:-}" CXX="$cxx -w" "${@:3}"
}

mkdir -p out && out=$PWD/out

(
  get gw libretro/gw-libretro 864cffd1a73acfecc79c9e9daec9f45d71b44efd
  build Makefile.libretro "-include $PWD/src/gw_arena.h"
  zip -9q "$out/gw_libretro.$ext.zip" gw_libretro.$ext
)
(
  get bluemsx libretro/blueMSX-libretro 75de53a3c851e1e951f09add6b59314cdf06b46b
  build Makefile.libretro -Wno-incompatible-function-pointer-types
  mkdir -p bluemsx_libretro/Machines
  cp -R system/bluemsx/Databases bluemsx_libretro/
  cp -R system/bluemsx/Machines/*C-BIOS bluemsx_libretro/Machines/
  zip -9qr "$out/bluemsx_libretro.$ext.zip" bluemsx_libretro.$ext bluemsx_libretro
)
(
  get genesis_plus_gx libretro/Genesis-Plus-GX 5d0164bc3f6795c84bc1f0035554743d14604acc
  build Makefile.libretro
  zip -9q "$out/genesis_plus_gx_libretro.$ext.zip" genesis_plus_gx_libretro.$ext
)
(
  get vecx libretro/libretro-vecx 12140f798801cff7e4d132b4eb6f0483538ed243
  build Makefile.libretro
  zip -9q "$out/vecx_libretro.$ext.zip" vecx_libretro.$ext
)
(
  # The very one browsers play it on. It counts on numbers wrapping around, which C doesn't promise, and its own makefile leaves
  # OpenGL out on a Mac.
  get parallel_n64 EmulatorJS/parallel-n64 56f4daf8ec9b00d51d7db88e3c34c381294dbde0
  build Makefile -fwrapv HAVE_OPENGL=1 GL_LIB="$gl"
  zip -9q "$out/parallel_n64_libretro.$ext.zip" parallel_n64_libretro.$ext
)
