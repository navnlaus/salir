# salir: `make` fetches CEF (once) and builds; `make install` puts it in ~/.local.
#
#   make                 CEF, then salir, put together in dist/ (runs from there)
#   make DEBUG=1         the same with debug symbols: CEF's own (1.4 GB) and salir's
#   make examples        the example plugin and embed (dist/plugins, dist/salir-particles)
#   make run             the demo page, with the examples
#   make run-webgpu      a WebGPU page in a direct window (no compositing)
#   make install         ./install.sh (PREFIX=~/.local)
#   make clean           salir's build; `make distclean` CEF too
#
# CEF is Chromium as a library: its official prebuilt binaries (building Chromium
# takes hours and 100+ GB), checked against their SHA-1. 156: the first with shared
# textures working on NVIDIA (CEF #4238); 156.0.27 and later: closing a page's developer
# tools (a window of Chrome's own) no longer shuts Chrome down, every page's process with it,
# with salir driving CEF's loop (CEF #4353). Linux x86-64 only, so far.

CEF_VERSION  := 156.0.32+g3d1f4ab+chromium-156.0.8078.109
CEF_ARCHIVE  := cef_binary_$(CEF_VERSION)_linux64_minimal.tar.bz2
CEF_SHA1     := cd3658f1ab87a50ce1cb5fedbac5dc29b8d2b596
CEF_URL      := https://cef-builds.spotifycdn.com/$(subst +,%2B,$(CEF_ARCHIVE))

DEBUG  ?= 0
PREFIX ?= $(HOME)/.local
# CEF=system (the default, when it's installed; CEF=download: the one above): the distribution's CEF instead (Arch's `cef`, /usr/lib/cef, CEF_SYSTEM_DIR): its
# Chromium built with H.264 and AAC (proprietary codecs; Spotify's builds aren't), so pages play
# those themselves. 156.0.27 or later, as above. Copied as it is when installed (install.sh): a
# pacman upgrade of it doesn't touch a running salir.
CEF_SYSTEM_DIR ?= /usr/lib/cef
# (The system's, when there's one.)
CEF ?= $(if $(wildcard $(CEF_SYSTEM_DIR)/libcef.so),system,download)
ifeq ($(CEF),system)
  CEF_DIR := $(CEF_SYSTEM_DIR)
  PROFILE := release
else ifeq ($(DEBUG),1)
  CEF_DIR := cef/$(firstword $(subst +, ,$(CEF_VERSION)))-debug
  PROFILE := debuginfo
else
  CEF_DIR := cef/$(firstword $(subst +, ,$(CEF_VERSION)))
  PROFILE := release
endif
export SALIR_CEF_DIR := $(abspath $(CEF_DIR))
CARGO_OUT := target/$(PROFILE)

.PHONY: all cef build examples run run-webgpu install uninstall clean distclean
all: build

# CEF: downloaded once (cef/downloads), its runtime files only (Release/, Resources/);
# stripped of debug symbols unless DEBUG=1.
ifeq ($(CEF),system)
cef:
	@test -f $(CEF_DIR)/libcef.so || { echo "No CEF in $(CEF_DIR): pacman -S cef" >&2; exit 1; }
else
cef: $(CEF_DIR)/libcef.so
cef/downloads/$(CEF_ARCHIVE):
	mkdir -p cef/downloads
	curl -fL --progress-bar -o $@.part '$(CEF_URL)'
	echo '$(CEF_SHA1)  $@.part' | sha1sum -c --quiet
	mv $@.part $@
$(CEF_DIR)/libcef.so: cef/downloads/$(CEF_ARCHIVE)
	rm -rf $(CEF_DIR) $(CEF_DIR).part && mkdir -p $(CEF_DIR).part
	tar -xjf $< -C $(CEF_DIR).part --strip-components=2 --wildcards '*/Release/*' '*/Resources/*'
ifneq ($(DEBUG),1)
	strip --strip-unneeded $(CEF_DIR).part/*.so*
endif
	mv $(CEF_DIR).part $(CEF_DIR)
endif

# salir, and dist/: it with CEF's files beside it (linked: they're found beside the program).
build: cef
	cargo build --profile $(PROFILE) --bin salir
	mkdir -p dist
	find dist -maxdepth 1 -type l -delete
	for f in $(SALIR_CEF_DIR)/*; do ln -s "$$f" dist/; done
	cp $(CARGO_OUT)/salir dist/

examples: build
	mkdir -p dist/plugins
	$(CC) -O2 -Wall -shared -fPIC -Iinclude -o dist/plugins/libtriangle.so examples/triangle/triangle.c
	cargo build --profile $(PROFILE) --example particles
	cp $(CARGO_OUT)/examples/particles dist/salir-particles

run: examples
	dist/salir-particles --plugin triangle=dist/plugins/libtriangle.so examples/demo/index.html

run-webgpu: build
	dist/salir --direct examples/webgpu/index.html

install: build
	PREFIX='$(PREFIX)' ./install.sh

uninstall:
	PREFIX='$(PREFIX)' ./install.sh --uninstall

clean:
	cargo clean
	rm -rf dist

distclean: clean
	rm -rf cef
