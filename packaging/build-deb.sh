#!/bin/sh
set -eu

project=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$project"

binary=$(realpath -m "${CARGO_TARGET_DIR:-target}/release/searchup")
if [ ! -x "$binary" ]; then
    printf '%s\n' 'Build the release binary first with:' >&2
    printf '%s\n' '  RUSTFLAGS="--remap-path-prefix=$HOME=~ --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo" cargo build --release --locked' >&2
    exit 1
fi

version=$(sed -n 's/^version = "\([0-9.]*\)"$/\1/p' Cargo.toml)
revision="${DEB_REVISION:-7}"
version="$version-$revision"
dpkg --validate-version "$version"
arch=$(dpkg --print-architecture)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
trap 'exit 1' HUP INT TERM
stage="$work/debian/searchup"
desktop="org.searchup.SearchUp.desktop"

install -Dm755 "$binary" "$stage/usr/bin/searchup"
strip --strip-unneeded "$stage/usr/bin/searchup"
install -Dm644 "packaging/$desktop" "$stage/usr/share/applications/$desktop"
install -Dm644 "packaging/${desktop%.desktop}.service" "$stage/usr/share/dbus-1/services/${desktop%.desktop}.service"
install -Dm644 packaging/completion/searchup.bash "$stage/usr/share/bash-completion/completions/searchup"
install -Dm644 packaging/completion/_searchup "$stage/usr/share/zsh/vendor-completions/_searchup"
install -Dm644 README.md "$stage/usr/share/doc/searchup/README.md"
install -Dm644 LICENSE "$stage/usr/share/doc/searchup/copyright"
mkdir -p "$stage/DEBIAN" "$work/debian" dist

cat > "$work/debian/control" <<'CONTROL'
Source: searchup
Maintainer: SearchUp Maintainers <okko627722-OK@users.noreply.github.com>
Section: utils
Priority: optional
Homepage: https://github.com/okko627722-OK/searchup

Package: searchup
Architecture: any
Description: Local-first desktop and terminal search launcher
CONTROL

shlibs=$(cd "$work" && dpkg-shlibdeps -O -xlibsqlite3-0 -e debian/searchup/usr/bin/searchup)
depends=$(printf '%s\n' "$shlibs" | sed -n 's/^shlibs:Depends=//p')
if [ -z "$depends" ]; then
    printf '%s\n' 'Could not determine the package runtime dependencies.' >&2
    exit 1
fi

installed_size=$(du -sk "$stage/usr" | cut -f1)
cat > "$stage/DEBIAN/control" <<CONTROL
Package: searchup
Version: $version
Architecture: $arch
Maintainer: SearchUp Maintainers <okko627722-OK@users.noreply.github.com>
Homepage: https://github.com/okko627722-OK/searchup
Section: utils
Priority: optional
Installed-Size: $installed_size
Depends: $depends, libsqlite3-0 (>= 3.34.0)
Recommends: libsecret-1-0, poppler-utils
Description: Local-first desktop and terminal search launcher
 SearchUp finds applications, local files, and document contents from
 a GTK4 keyboard launcher or interactive terminal UI. It includes
 optional web search and AI provider integrations.
CONTROL

(
    cd "$stage"
    find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums
)
artifact="dist/searchup_${version}_${arch}.deb"
dpkg-deb --root-owner-group --build "$stage" "$work/searchup.deb"
mv -- "$work/searchup.deb" "$artifact"
printf '%s\n' "$project/$artifact"
