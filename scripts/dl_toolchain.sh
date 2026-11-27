#!/usr/bin/env bash
# Установка кросс-тулчейна для сборки AuraArc (rust + llvm-mingw).
# База — /home/z/my-project/download/.toolchain: каталог download/ переживает
# перезапуски песочницы (в отличие от /home/z/my-project/.toolchain).
set -e
TC=/home/z/my-project/download/.toolchain
mkdir -p "$TC"
export RUSTUP_HOME="$TC/rustup"
export CARGO_HOME="$TC/cargo"
export PATH="$CARGO_HOME/bin:$TC/llvm-mingw/bin:$PATH"

# 1) Rust (stable + цель windows-gnu)
if [ ! -x "$CARGO_HOME/bin/cargo" ]; then
  echo "== rustup =="
  curl -sSfL https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu/rustup-init -o /tmp/rustup-init
  chmod +x /tmp/rustup-init
  /tmp/rustup-init -y --default-toolchain stable --profile minimal >/dev/null
  "$CARGO_HOME/bin/rustup" target add x86_64-pc-windows-gnu >/dev/null
fi

# 2) llvm-mingw (линкер и crt для windows-gnu)
if [ ! -x "$TC/llvm-mingw/bin/x86_64-w64-mingw32-gcc" ]; then
  echo "== llvm-mingw 20261117 =="
  curl -sSfL "https://github.com/mstorsjo/llvm-mingw/releases/download/20261117/llvm-mingw-20261117-ucrt-ubuntu-22.04-x86_64.tar.xz" -o /tmp/llvm-mingw.tar.xz
  # в архиве один верхний каталог llvm-mingw-<tag>-…: снимаем его
  mkdir -p "$TC/llvm-mingw"
  tar -xf /tmp/llvm-mingw.tar.xz -C "$TC/llvm-mingw" --strip-components=1
fi

# 3) Заглушки libgcc: линкер mingw просит -lgcc, в llvm-mingw её нет —
#    пустые архивы (с 5-го раунда сборка с ними проходит)
for lib in libgcc.a libgcc_s.a; do
  f="$TC/llvm-mingw/x86_64-w64-mingw32/lib/$lib"
  if [ ! -f "$f" ]; then
    "$TC/llvm-mingw/bin/llvm-ar" rcs "$f"
    echo "stub: $f"
  fi
done

echo "== готово =="
"$CARGO_HOME/bin/cargo" --version
"$TC/llvm-mingw/bin/x86_64-w64-mingw32-gcc" --version | head -1
