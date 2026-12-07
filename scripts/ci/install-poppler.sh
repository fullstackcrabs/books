#!/usr/bin/env bash
set -euo pipefail

version=24.02.0
sha256=19187a3fdd05f33e7d604c4799c183de5ca0118640c88b370ddcf3136343222e
workdir=$(mktemp -d)
trap 'rm -rf "$workdir"' EXIT

sudo apt-get update
sudo apt-get install -y -qq \
    cmake \
    build-essential \
    pkg-config \
    libfreetype6-dev \
    libfontconfig1-dev \
    libjpeg-dev \
    libopenjp2-7-dev \
    libpng-dev \
    zlib1g-dev

cd "$workdir"
curl -L --fail --silent --show-error "https://poppler.freedesktop.org/poppler-${version}.tar.xz" -o "poppler-${version}.tar.xz"
echo "${sha256}  poppler-${version}.tar.xz" | sha256sum -c -
tar -xJf "poppler-${version}.tar.xz"
cmake -S "poppler-${version}" -B build \
    -DCMAKE_BUILD_TYPE=Release \
    -DBUILD_SHARED_LIBS=ON \
    -DENABLE_UTILS=ON \
    -DENABLE_BOOST=OFF \
    -DENABLE_CPP=OFF \
    -DENABLE_GLIB=OFF \
    -DENABLE_GOBJECT_INTROSPECTION=OFF \
    -DENABLE_GPGME=OFF \
    -DENABLE_GTK_DOC=OFF \
    -DENABLE_LCMS=OFF \
    -DENABLE_LIBCURL=OFF \
    -DENABLE_LIBOPENJPEG=openjpeg2 \
    -DENABLE_LIBTIFF=OFF \
    -DENABLE_NSS3=OFF \
    -DENABLE_QT5=OFF \
    -DENABLE_QT6=OFF \
    -DENABLE_UNSTABLE_API_ABI_HEADERS=OFF \
    -DENABLE_ZLIB_UNCOMPRESS=OFF \
    -DBUILD_CPP_TESTS=OFF \
    -DBUILD_GTK_TESTS=OFF \
    -DBUILD_MANUAL_TESTS=OFF \
    -DBUILD_QT5_TESTS=OFF \
    -DBUILD_QT6_TESTS=OFF
cmake --build build --parallel "$(nproc)"
sudo cmake --install build --prefix /usr/local
sudo ldconfig

for tool in pdfinfo pdftotext pdftoppm; do
    version_output=$("${tool}" -v 2>&1)
    printf '%s\n' "$version_output" | sed -n '1p'
    grep -q "version ${version}" <<<"$version_output"
done
text_help=$(pdftotext -h 2>&1)
ppm_help=$(pdftoppm -h 2>&1)
grep -q -- '-tsv' <<<"$text_help"
grep -q -- '-cropbox' <<<"$ppm_help"
grep -q -- '-scale-to' <<<"$ppm_help"
