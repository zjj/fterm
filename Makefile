.PHONY: build release test test-gui check-native bundle dmg signed-dmg tar.gz

build:
	sh build.sh build --locked

release:
	sh build.sh build --release --locked

test:
	sh build.sh test --locked --lib

test-gui:
	sh build.sh test --locked --test gui

check-native: build test
	tmux -V
	sh build.sh test --locked --test gui -- --isolated-tmux
	sh build.sh bench --locked --bench render

bundle: release
	sh bundle.sh

dmg: release
	sh bundle.sh --dmg

signed-dmg: release
	sh bundle.sh --signed-dmg

tar.gz: release
	sh bundle.sh --tar.gz
