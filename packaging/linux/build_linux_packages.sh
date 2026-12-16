#!/usr/bin/env bash
# Linux release packaging for AuraArc: .deb, .rpm, .AppImage, .flatpak.
#
# Usage (WSL/Linux, from anywhere):
#   bash packaging/linux/build_linux_packages.sh [path-to-AuraArc-binary] [output-dir]
# Defaults: binary /root/aura-target/release/AuraArc or ./target/release/AuraArc;
# output ./release/. Tools: dpkg-deb, rpmbuild, flatpak-builder, appimagetool /
# linuxdeploy (searched in /root and PATH) — missing tool => that package is
# skipped with a warning, the rest still build.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
cd "$REPO_ROOT"

VERSION="$(grep -m1 '^version' Cargo.toml | sed 's/.*= *"//; s/"//')"
: "${VERSION:=0.3.1}"

# SKIP_PACKAGES="flatpak rpm" — не собирать перечисленные пакеты
# (нужно CI: flatpak-builder в раннере без dbus/systemd не ставит
# системный runtime — там flatpak собирают локально).
SKIP="${SKIP_PACKAGES:-}"
skip_pkg() { case " $SKIP " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }
OUT_DIR="${2:-$REPO_ROOT/release}"
mkdir -p "$OUT_DIR"

BIN="${1:-}"
if [ -z "$BIN" ]; then
  for cand in /root/aura-target/release/AuraArc ./target/release/AuraArc; do
    if [ -x "$cand" ]; then BIN="$cand"; break; fi
  done
fi
if [ -z "${BIN:-}" ] || [ ! -x "$BIN" ]; then
  echo "ERROR: AuraArc binary not found (pass its path as \$1)" >&2
  exit 1
fi
BIN="$(readlink -f "$BIN")"
ICON="$SCRIPT_DIR/auraarc.png"
DESKTOP="$SCRIPT_DIR/auraarc.desktop"
METAINFO="$SCRIPT_DIR/io.github.bytebudda.auraarc.metainfo.xml"
LICENSE_FILE="$REPO_ROOT/License.md"
echo "packaging: version=$VERSION binary=$BIN out=$OUT_DIR"

WORK="$(mktemp -d /tmp/aura_pack.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

make_rootfs() { # $1 = dest root
  local root="$1"
  mkdir -p "$root/usr/bin" \
           "$root/usr/share/applications" \
           "$root/usr/share/icons/hicolor/256x256/apps" \
           "$root/usr/share/metainfo" \
           "$root/usr/share/doc/auraarc"
  install -Dm755 "$BIN" "$root/usr/bin/auraarc"
  install -Dm644 "$DESKTOP" "$root/usr/share/applications/auraarc.desktop"
  install -Dm644 "$ICON" "$root/usr/share/icons/hicolor/256x256/apps/auraarc.png"
  install -Dm644 "$METAINFO" "$root/usr/share/metainfo/io.github.bytebudda.auraarc.metainfo.xml"
  [ -f "$LICENSE_FILE" ] && install -Dm644 "$LICENSE_FILE" "$root/usr/share/doc/auraarc/License.md"
}

FAILED=""

# ---------------------------------------------------------------- .deb
echo "== .deb =="
if ! skip_pkg deb && command -v dpkg-deb >/dev/null 2>&1; then
  DEBROOT="$WORK/debroot"; make_rootfs "$DEBROOT"
  mkdir -p "$DEBROOT/DEBIAN"
  DEPENDS="libwayland-client0, libxkbcommon0, libfontconfig1, libfreetype6, libc6, libgcc-s1"
  if command -v dpkg-shlibdeps >/dev/null 2>&1; then
    SHLIBS="$(cd "$DEBROOT" && dpkg-shlibdeps -O usr/bin/auraarc 2>/dev/null | sed 's/^shlibs:Depends=//')"
    [ -n "${SHLIBS:-}" ] && DEPENDS="$SHLIBS"
  fi
  {
    echo "Package: auraarc"
    echo "Version: $VERSION"
    echo "Section: utils"
    echo "Priority: optional"
    echo "Architecture: amd64"
    echo "Maintainer: Bytebudda"
    echo "Depends: $DEPENDS"
    echo "Description: Archive manager for .aura, 7z, zip, tar and more"
    echo " AuraArc is a fast archive manager built around the .aura format"
    echo " (HYBR codec, ML-KEM-768 encryption, deduplication)."
  } > "$DEBROOT/DEBIAN/control"
  OUT="$OUT_DIR/AuraArc-$VERSION-linux-x64.deb"
  if dpkg-deb --build --root-owner-group "$DEBROOT" "$OUT" >/dev/null 2>&1; then
    echo "ok: $OUT"; dpkg-deb --info "$OUT" | head -12
  else FAILED="$FAILED deb"; echo "FAILED deb" >&2; fi
else echo "skip deb (no dpkg-deb)"; fi

# ---------------------------------------------------------------- .rpm
echo "== .rpm =="
if ! skip_pkg rpm && command -v rpmbuild >/dev/null 2>&1; then
  TOP="$WORK/rpmbuild"
  mkdir -p "$TOP"/{SOURCES,SPECS,BUILD,RPMS,SRPMS}
  install -Dm755 "$BIN" "$TOP/SOURCES/auraarc"
  install -Dm644 "$DESKTOP" "$TOP/SOURCES/auraarc.desktop"
  install -Dm644 "$ICON" "$TOP/SOURCES/auraarc.png"
  install -Dm644 "$METAINFO" "$TOP/SOURCES/io.github.bytebudda.auraarc.metainfo.xml"
  [ -f "$LICENSE_FILE" ] && install -Dm644 "$LICENSE_FILE" "$TOP/SOURCES/License.md"
  cp "$SCRIPT_DIR/auraarc.spec" "$TOP/SPECS/"
  OUT="$OUT_DIR/AuraArc-$VERSION-linux-x64.rpm"
  if rpmbuild -bb --define "_topdir $TOP" --define "_aura_version $VERSION" "$TOP/SPECS/auraarc.spec" > "$WORK/rpm.log" 2>&1; then
    find "$TOP/RPMS" -name "*.rpm" -exec cp {} "$OUT" \; && echo "ok: $OUT"
  else FAILED="$FAILED rpm"; tail -20 "$WORK/rpm.log" >&2; fi
else echo "skip rpm (no rpmbuild)"; fi

# ---------------------------------------------------------------- .AppImage
echo "== .AppImage =="
APPIMAGETOOL=""
for cand in /root/appimagetool-x86_64.AppImage "$(command -v appimagetool || true)"; do
  [ -n "$cand" ] && [ -x "$cand" ] && APPIMAGETOOL="$cand" && break
done
LINUXDEPLOY=""
for cand in /root/linuxdeploy-x86_64.AppImage "$(command -v linuxdeploy || true)"; do
  [ -n "$cand" ] && [ -x "$cand" ] && LINUXDEPLOY="$cand" && break
done
if ! skip_pkg appimage && { [ -n "$APPIMAGETOOL" ] || [ -n "$LINUXDEPLOY" ]; }; then
  APPDIR="$WORK/AppDir"
  make_rootfs "$APPDIR"
  install -Dm644 "$DESKTOP" "$APPDIR/auraarc.desktop"
  install -Dm644 "$ICON" "$APPDIR/auraarc.png"
  ln -sf auraarc.png "$APPDIR/.DirIcon"
  # Актуальный appimagetool не генерирует AppRun сам (старый — генерировал):
  ln -sf usr/bin/auraarc "$APPDIR/AppRun"
  OUT="$OUT_DIR/AuraArc-$VERSION-linux-x86_64.AppImage"
  (cd "$WORK" && APPIMAGE_EXTRACT_AND_RUN=1 bash -c '
    if [ -n "'"$LINUXDEPLOY"'" ]; then
      "'"$LINUXDEPLOY"'" --appdir "'"$APPDIR"'" --executable "'"$APPDIR"'/usr/bin/auraarc" \
        --desktop-file "'"$APPDIR"'/auraarc.desktop" --icon-file "'"$APPDIR"'/auraarc.png" \
        --output appimage
    fi
    if [ ! -f "$APPDIR"/../*.AppImage ] && compgen -G "'"$WORK"'/*.AppImage" >/dev/null; then :; fi
  ' > "$WORK/appimage.log" 2>&1) || true
  GEN="$(ls -t "$WORK"/*.AppImage 2>/dev/null | head -1)"
  if [ -z "${GEN:-}" ] && [ -n "$APPIMAGETOOL" ]; then
    APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGETOOL" "$APPDIR" "AuraArc-$VERSION-linux-x86_64.AppImage" >> "$WORK/appimage.log" 2>&1 \
      && GEN="$(ls -t ./*.AppImage AuraArc-$VERSION-linux-x86_64.AppImage 2>/dev/null | head -1)"
    [ -f "AuraArc-$VERSION-linux-x86_64.AppImage" ] && GEN="AuraArc-$VERSION-linux-x86_64.AppImage"
  fi
  if [ -n "${GEN:-}" ] && [ -f "$GEN" ]; then cp "$GEN" "$OUT" && chmod +x "$OUT" && echo "ok: $OUT";
  else FAILED="$FAILED appimage"; tail -25 "$WORK/appimage.log" >&2; fi
else echo "skip AppImage (no appimagetool/linuxdeploy)"; fi

# ---------------------------------------------------------------- .flatpak
echo "== .flatpak =="
if ! skip_pkg flatpak && command -v flatpak-builder >/dev/null 2>&1; then
  STAGE_SRC="$SCRIPT_DIR/flatpak-src"
  rm -rf "$STAGE_SRC"; mkdir -p "$STAGE_SRC"
  install -Dm755 "$BIN" "$STAGE_SRC/auraarc"
  sed 's/^Icon=.*/Icon=io.github.bytebudda.auraarc/' "$DESKTOP" > "$STAGE_SRC/auraarc.desktop"
  install -Dm644 "$ICON" "$STAGE_SRC/auraarc.png"
  install -Dm644 "$METAINFO" "$STAGE_SRC/io.github.bytebudda.auraarc.metainfo.xml"
  OUT="$OUT_DIR/AuraArc-$VERSION-linux-x86_64.flatpak"
  # flatpak-builder --install-deps-from installs into the *system* installation:
  # make sure the system remote + runtime/sdk are there (user installs don't count).
  flatpak remote-add --if-not-exists --system flathub https://dl.flathub.org/repo/flathub.flatpakrepo >/dev/null 2>&1 || true
  flatpak install --system -y flathub org.freedesktop.Platform//25.08 org.freedesktop.Sdk//25.08 >/dev/null 2>&1 || true
  # --state-dir must be on the same filesystem as the build dir (hardlinks);
  # mktemp WORK is all under /tmp, so keep state there too.
  if flatpak-builder --force-clean --state-dir="$WORK/fpb-state" --install-deps-from=flathub "$WORK/flatpak-build" "$SCRIPT_DIR/io.github.bytebudda.auraarc.yml" > "$WORK/flatpak.log" 2>&1 \
     && flatpak-builder --force-clean --state-dir="$WORK/fpb-state" --repo="$WORK/repo" "$WORK/flatpak-build" "$SCRIPT_DIR/io.github.bytebudda.auraarc.yml" >> "$WORK/flatpak.log" 2>&1 \
     && flatpak build-bundle "$WORK/repo" "$OUT" io.github.bytebudda.auraarc >> "$WORK/flatpak.log" 2>&1; then
    echo "ok: $OUT"
  else FAILED="$FAILED flatpak"; tail -25 "$WORK/flatpak.log" >&2; fi
  rm -rf "$STAGE_SRC"
else echo "skip flatpak (no flatpak-builder)"; fi

echo "== done =="
ls -lh "$OUT_DIR"
if [ -n "$FAILED" ]; then echo "FAILED PACKAGES:$FAILED" >&2; echo "::error::FAILED_PACKAGES:$FAILED"; exit 2; fi
echo "PACKAGING_OK"
