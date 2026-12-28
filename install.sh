#!/bin/sh
# Install or update openmodelicaup in DIR/bin, next to its launchers (DIR is
# ~/.local/share/OpenModelica, or what the settings say), then run it with the
# arguments, if any:
#
#   curl -fsSL https://github.com/OpenModelica/openmodelicaup/releases/latest/download/install.sh | sh -s -- update latest
#
# OPENMODELICAUP_DOWNLOAD replaces the URL of the release.
set -eu

url=${OPENMODELICAUP_DOWNLOAD:-https://github.com/OpenModelica/openmodelicaup/releases/latest/download}
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) name=openmodelicaup-x86_64-linux ;;
  Linux-aarch64 | Linux-arm64) name=openmodelicaup-aarch64-linux ;;
  FreeBSD-amd64) name=openmodelicaup-x86_64-freebsd ;;
  Darwin-*) name=openmodelicaup-macos-universal ;;
  *) echo "openmodelicaup: there is no build for $(uname -s) $(uname -m)" >&2; exit 1 ;;
esac

download() {
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "$2" "$1"
  else
    fetch -q -o "$2" "$1"
  fi
}

dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
download "$url/$name" "$dir/openmodelicaup"
download "$url/SHA256SUMS" "$dir/SHA256SUMS"
expected=$(awk -v name="$name" '$2 == name || $2 == "*" name { print $1 }' "$dir/SHA256SUMS")
if command -v sha256sum >/dev/null 2>&1; then
  actual=$(sha256sum "$dir/openmodelicaup")
else
  actual=$(shasum -a 256 "$dir/openmodelicaup")
fi
if [ -z "$expected" ] || [ "$expected" != "${actual%% *}" ]; then
  echo "openmodelicaup: $name does not match SHA256SUMS" >&2
  exit 1
fi
chmod +x "$dir/openmodelicaup"
"$dir/openmodelicaup" self install
if [ $# -gt 0 ]; then
  "$dir/openmodelicaup" "$@"
fi
