<p align="center">
  <h1 align="center">🗜️ AuraArc</h1>
  <p align="center">
    <strong>Быстрый архиватор на чистом Rust — собственный формат <code>.aura</code>, мощный SFX-конструктор и мультиформатный движок.</strong>
  </p>
  <p align="center">
    <a href="https://github.com/ByteBudda/auraarc/releases"><img src="https://img.shields.io/badge/Download-Releases-blue?style=for-the-badge" alt="Releases"></a>
    <a href="https://bytebudda.github.io/auraarc/"><img src="https://img.shields.io/badge/Website-bytebudda.github.io-green?style=for-the-badge" alt="Website"></a>
    <img src="https://img.shields.io/badge/Version-0.3.31-rc-orange?style=for-the-badge" alt="Version 0.3.31-rc">
    <img src="https://img.shields.io/badge/Rust-2021-red?style=for-the-badge&logo=rust" alt="Rust 2021">
  </p>
  <p align="center">
    <img src="https://img.shields.io/badge/Windows-x64-0078D6?style=flat-square&logo=windows" alt="Windows">
    <img src="https://img.shields.io/badge/Linux-deb%20·%20rpm%20·%20AppImage%20·%20Flatpak-FCC624?style=flat-square&logo=linux" alt="Linux">
    <img src="https://img.shields.io/badge/Android-APK-3DDC84?style=flat-square&logo=android" alt="Android">
  </p>
</p>

---

🌍 UI in 18 languages — English, Russian, Ukrainian, German, French, Spanish, Portuguese, Italian, Dutch, Polish, Turkish, Arabic, Hebrew, Indonesian, Vietnamese, Japanese, Korean, Chinese. The language is auto-selected from the system locale or chosen manually in Settings (also via AURAARC_LANG).

**AuraArc** — архиватор для **Windows**, **Linux** и **Android** с графическим интерфейсом на **GPUI Kit** (GPU-рендер, безрамочное окно с собственной шапкой) и **полностью собственным движком архивации на чистом Rust — без внешних DLL**.

В центре — собственный кодек **HYBR** и формат **`.aura`**: сплит-сжатие, rANS, дедупликация, постквантовое шифрование ML-KEM-768 и запечатанная целостность. Рядом — мультиформатный движок **aura-arc** для 7z/zip/tar и конструктор **SFX-установщиков** собственного формата `AArcSFX1` (полный — с графическим мастером, и лёгкий Lite — чисто CLI).

> 🌐 Сайт проекта: <https://bytebudda.github.io/auraarc/> · исходники страницы — в [`docs/`](docs/)

---

## 📥 Скачать

Готовые сборки лежат на странице [**Releases**](https://github.com/ByteBudda/auraarc/releases):

| Платформа | Файлы |
|---|---|
| **Windows x64** | `AuraArc-0.3.1-windows-x64.exe` — приложение · `auraarc-sfx-0.3.1.exe` — заглушка полного SFX · `auraarc-sfx-lite-0.3.1.exe` — Lite-заглушка |
| **Linux x64** | `AuraArc-0.3.1-linux-x64.deb` · `AuraArc-0.3.1-linux-x64.rpm` · `AuraArc-0.3.1-linux-x86_64.AppImage` · `AuraArc-0.3.1-linux-x86_64.flatpak` |
| **Android** | `AuraFiles-0.3.1-android-universal.apk` (arm64-v8a / armeabi-v7a / x86_64) |

<details>
<summary><strong>Windows:</strong> куда класть заглушки SFX</summary>

Готовые файлы ставятся в `%LOCALAPPDATA%\AuraArc\`. Рядом с `AuraArc.exe` должны лежать заглушки SFX:

- `auraarc-sfx.exe` — заглушка полного установщика;
- `auraarc-sfx-lite.exe` — отдельная лёгкая заглушка Lite SFX только для распаковки.

</details>

---

## ✨ Возможности

### Форматы и движки

| | |
|---|---|
| **`.aura` (HYBR)** | собственный кодек: Split-LZ + фильтры BCJ2/дельта, rANS-энтропия, FastCDC-чанкинг, дедупликация по BLAKE3, Reed-Solomon FEC, предкомпрессия PNG (preflate). Уровни **0–22** (9 профилей HYBR; уровень 9 — оптимальный DP-парсинг) |
| **Чтение** | `.aura`, **7z, zip/jar/war/ear, tar, tar.gz, tar.bz2, tar.xz, tar.zstd, rar, cab, cpio, ar/a/lib, lha/lzh** |
| **Создание** | **`.aura` (приоритет)**, 7z, zip, tar, tar.gz, tar.bz2, tar.xz, tar.zstd *(Rar — проприетарный формат; Lha/Cpio движок не пишет)* |

- **Многотомные `.aura`**: разбивка на `data-1.aura, data-2.aura…`; извлечение из любого тома, обзор и проверка — без предварительной сборки. Есть и зашифрованные многотомники.
- **SFX всегда через HYBR**: payload — только собственный `.aura` (в том числе запечатанный/зашифрованный), включая многотомные и внешние payload'ы.

### Безопасность

- 🔐 **Шифрование `.aura`**: пароль (Argon2id + XChaCha20) **или ML-KEM-768** — постквантовый обмен ключами.
- 🧷 **Привязка по содержимому (uid)**: перенос и переименование файла не рвут привязку к ключу; чужой ключ/пароль открыть архив не даст.
- 🛡️ **Запечатанность**: футер зашифрованного архива подписан keyed-MAC (BLAKE3 от ключа чанков) — подмена индекса/uid обнаруживается сразу («Архив запечатан»).
- 🗄️ **Менеджер ключей**: зашифрованное хранилище `keystore.vault` — ML-KEM-пары с привязками «архив → ключ», сохранённые пароли архивов, мастер-пароль (Argon2id). Plaintext-копий ключей на диске нет.
- ✏️ **Правка зашифрованных архивов**: удаление записей (tombstone-дозапись) и добавление файлов — под тем же секретом; извлечение заблокированных архивов после разблокировки продолжается с того же места.

### Интерфейс и работа с архивами

- 🗂️ **Обзор архива**: хлебные крошки, поиск по всему архиву, категории (все/папки/документы/медиа/архивы) со счётчиками, таблица с размером/сжатием/датой, мультивыбор (клик, Ctrl+клик, Shift+клик), вход в папку двойным кликом.
- 📦 **Создание архива**: файлы **и папки**, формат чипами (`.aura` первым), уровень слайдером по шкале формата, метод HYBR/Авто/zstd/LZMA2, пароль или ML-KEM-ключ, дедупликация, тома — фоновое сжатие с прогрессом и ETA.
- 🖱️ **Контекстное меню Проводника**: «Сжать в архив…» с диалогом формата и уровня, «Извлечь…» — в одноимённую папку рядом (стиль 7-Zip), «Извлечь здесь».
- ♻️ **Извлечение**: подтверждение перезаписи с бэкапами `.bak`, извлечение выбранных записей; отмена удаляет только созданные файлы (снапшот назначения); конфликты KEM-архивов считаются в фоне.
- ✅ **Целостность**: тест BLAKE3-хешей всех чанков и восстановление после обрыва записи (backscan по журналу томов).
- 🔄 **Переименование записей** на всех форматах, наблюдатель внешних изменений архива.
- 🌗 **Настройки**: тёмная/светлая тема (включая Win32-окна и диалоги), формат/уровень по умолчанию, каталог сохранения, ассоциации расширений (HKCU; иконки + пункт контекстного меню `.aura`, 7z, zip, tar, cab, cpio, lha…), недавние архивы с признаком «нужна разблокировка».
- 🎯 **Drag-and-drop**: один архив в окно — открыть; файлы/папки — в источники создания; drag-out из обзора — копирование записей в Проводник.
- 🌍 **Интерфейс RU/EN** (автовыбор по локали системы или `AURAARC_LANG`).

### SFX-установщики

Собственный формат-обёртка (`AArcSFX1`: трейлер + конфиг + CRC32) с графическим мастером установки:

- 📀 **Многотомные и внешние payload'ы**, размер тома настраивается; вшитый первый том + внешние остальные — из коробки.
- 🏷️ Ярлыки на рабочий стол и в меню «Пуск», вопрос перед установкой, каталог установки, автозапуск, права администратора, тихая установка (`/S`).
- 📊 Окно прогресса: проценты, текущий файл, **реальная отмена** (прерывает извлечение и убирает созданные файлы), лицензия с прокруткой.
- ⚡ **Lite SFX** — отдельная лёгкая заглушка (`auraarc-sfx-lite.exe`, ~1 МБ) только для распаковки, чистый CLI без графического интерфейса; если её нет, сборка завершается понятной ошибкой, не подменяя Lite полным модулем.
- ✏️ Правка payload готового SFX под тем же секретом; список содержимого готового `.aura` с переходом «Настроить».

### Android

Отдельный проект **`Android/AuraFilesAndroid`** (Kotlin UI + Rust-ядро через JNI): просмотр и работа с архивами на Android (`arm64-v8a`, `armeabi-v7a`, `x86_64`), minSdk 26.

---

## 💻 CLI

```bash
# Сжатие
AuraArc.exe --compress <файлы> [--fmt=aura|7z|zip|tar...] [--level=0..22] [--vol=<МиБ>]

# Извлечение
AuraArc.exe --extract <архив> [каталог]

# Открыть архив в интерфейсе
AuraArc.exe путь\к\архиву
```

Сохранённые пароли и ML-KEM-ключи берутся из хранилища ключей.

---

## 🔨 Сборка из исходников

### Windows (рекомендуется — MSVC, в разы меньше размер)

```powershell
# приложение + заглушки (нужен Visual Studio BuildTools с VC++ x64):
cargo +stable-x86_64-pc-windows-msvc build -p auraarc-app --release --target x86_64-pc-windows-msvc
cargo +stable-x86_64-pc-windows-msvc build -p auraarc-sfx --profile sfxfull --target x86_64-pc-windows-msvc
cargo +stable-x86_64-pc-windows-msvc build -p auraarc-sfx-lite --profile sfxlite --target x86_64-pc-windows-msvc
```

> ⚠️ Не собирайте SFX обычным `--release` — нужен профиль **`sfxfull`**, иначе заглушка будет примерно вдвое больше. Запасная кросс-сборка без MSVC SDK — `--target x86_64-pc-windows-gnu` (линкер llvm-mingw; см. `.cargo/config.toml` и `scripts/dl_toolchain.sh`). Ресурсы для MSVC выводятся в `.res` (объединение с манифестом GPUI), для GNU — COFF-объект `.o`; `windres` ищется в `PATH` и в `%USERPROFILE%\.toolchain\llvm-mingw\bin` (переопределение — `LLVM_MINGW` / `WINDRES`).

Примечания к профилю release (корневой `Cargo.toml`):

- зависимости — с `opt-level = 1` (на машинах с малой RAM оптимизация гигантского крейта `windows-0.62` при высших уровнях упирается в OOM);
- `debug-assertions = true` включает рантайм-компиляцию HLSL-шейдеров gpui-pre через `d3dcompiler_47.dll` (без fxc.exe из Windows SDK);
- движок `aura-arc` — в `opt-level = 2`.

### Linux

```bash
cargo build --release -p auraarc-app          # бинарь AuraArc
bash packaging/linux/build_linux_packages.sh  # .deb / .rpm / AppImage / .flatpak → release/linux/
```

### Android

```bash
cd Android/AuraFilesAndroid
./scripts/build_rust_android.sh   # Rust .so для трёх ABI (cargo-ndk, API 26+)
./gradlew assembleRelease         # release APK
```

Подпись релиза берётся из локального gitignored `keystore.properties` (как и сам `*.keystore`, `local.properties` и собранные `.so` не хранятся в git). Подробности — в [`Android/AuraFilesAndroid/README.md`](Android/AuraFilesAndroid/README.md).

---

## 🏗️ Структура проекта

```
crates/
├── aura-codec      кодек HYBR: Split-LZ + BCJ2 + rANS, FastCDC, дедуп,
│                   preflate/PNG-precomp, Reed-Solomon FEC, бенчмарк hybrbench
├── auraarc-core    ядро: формат .aura (append/tombstone/многотомность),
│                   шифрование Argon2id/XChaCha20/ML-KEM, запечатанный футер,
│                   обёртка мультиформатного движка, SFX (формат AArcSFX1,
│                   трейлер, CRC32, сборка установщика), хранилище ключей
├── auraarc-ui      тема «тёмное/светлое стекло», виджеты, форматирование,
│                   i18n (RU/EN), единый список форматов и шкалы уровней
├── auraarc-app     приложение GPUI: страницы (Главная, Обзор, Создать, SFX,
│                   Настройки, Менеджер ключей), диалоги, фоновая работа с
│                   оверлеем прогресса, Windows-окна операций, ассоциации
├── auraarc-sfx     общий код и графическая заглушка полного установщика
└── auraarc-sfx-lite лёгкая CLI-заглушка Lite SFX только для распаковки

vendor/aura-arc     собственный мультиформатный движок (чистый Rust; zip/sevenz/lzma внутри)
Android/            Android-приложение AuraFiles (Kotlin + Rust JNI)
packaging/linux/    desktop-файл, AppStream-metainfo, RPM-spec, Flatpak-манифест,
                    мастер-скрипт сборки .deb/.rpm/.AppImage/.flatpak
docs/               сайт проекта (GitHub Pages)
```

- `SECURITY_AUDIT_2026-12-02.md` — отчёт аудита безопасности (все находки закрыты).

---

## 📄 Лицензия

Исходный код распространяется по **AuraArc Strict Source-Available License** — см. [`License.md`](License.md). Код предоставляется исключительно для ознакомления и аудита.

<p align="center"><sub>Сделано с ❤️ и 🦀 на Rust · AuraArc © 2026 Bytebudda</sub></p>
