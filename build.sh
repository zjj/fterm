#!/bin/sh
set -eu
cd "$(dirname "$0")"
developer_dir=$(xcode-select -p)
export LIBCLANG_PATH="$developer_dir/Toolchains/XcodeDefault.xctoolchain/usr/lib"
exec cargo "$@"
