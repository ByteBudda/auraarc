#!/usr/bin/env bash
# Сборка дистрибутива AuraArc: обновляет exe в bin/ и собирает download/AuraArc.zip.
# Запуск после cargo build: bash /home/z/my-project/AuraArc/scripts/make_zip.sh
set -e
ROOT=/home/z/my-project/AuraArc
cd "$ROOT"
cp -f target/x86_64-pc-windows-gnu/release/AuraArc.exe bin/AuraArc.exe
cp -f target/x86_64-pc-windows-gnu/release/auraarc-sfx.exe bin/auraarc-sfx.exe
cp -f target/x86_64-pc-windows-gnu/release/auraarc-sfx-lite.exe bin/auraarc-sfx-lite.exe
cd /home/z/my-project
rm -f download/AuraArc.zip
zip -r -q download/AuraArc.zip AuraArc -x 'AuraArc/target/*' 'AuraArc/.toolchain/*'
unzip -t download/AuraArc.zip >/dev/null
echo "ZIP OK: $(du -h download/AuraArc.zip | cut -f1), файлов: $(unzip -l download/AuraArc.zip | tail -1 | awk '{print $2}')"
