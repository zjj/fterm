.PHONY: build release test test-gui bundle dmg

build:
	sh build.sh build --locked

release:
	sh build.sh build --release --locked

test:
	sh build.sh test --locked --lib

test-gui:
	sh build.sh test --locked --test gui

bundle: release
	sh bundle.sh

dmg: release
	sh bundle.sh --dmg
