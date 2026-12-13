# AuraFiles Android — Мобильный файл-менеджер на ядре Aura Codec (HYBR) и AuraArc Core

Полноценный нативный Android файл-менеджер и архиватор (**Kotlin + Jetpack Compose + Material 3 + Rust JNI**), собранный напрямую поверх исходных крейтов **Aura Codec (`aura-codec`)** и **AuraArc Core (`auraarc-core`)**.

---

## Архитектура

```
AuraFilesAndroid/
├── rust/                                 # Нативное Rust-ядро (cdylib libaura_mobile_jni.so)
│   ├── Cargo.toml
│   ├── vendor/aura-arc/                  # Мультиформатный движок (7z, zip, tar*, rar, cab, ar, lha)
│   └── crates/
│       ├── aura-codec/                   # Кодек HYBR (Split-LZ, BCJ2/BCJ2-RIP, rANS/tANS, FastCDC, Reed-Solomon FEC, Preflate)
│       ├── auraarc-core/                 # Ядро .aura (Argon2id/XChaCha20, ML-KEM-768, Vault, тома, append/tombstone/GC, BLAKE3)
│       └── aura-mobile-jni/              # Android JNI-мост + JSON-роутер + потоковый прогресс и отмена операций
│           └── src/
│               ├── lib.rs                # JNI-экспорты com.aura.files.nativecore.AuraNativeBridge + panic-guard
│               ├── bridge.rs             # Диспетчер команд (100% тестируемый без JVM)
│               ├── fs_ops.rs             # Быстрый файл-менеджер, категории, поиск, копирование/перенос, BLAKE3
│               ├── archive_ops.rs        # .aura + 7z/zip/tar/rar/cab/lha, сжатие, распаковка, BLAKE3 тест, append/GC/тома
│               ├── vault_ops.rs          # Постквантовое хранилище ML-KEM-768 (keystore.vault) + авто-подбор ключей по UID
│               ├── codec_ops.rs          # Прямой бенчмарк и диагностика HYBR Codec Lab
│               └── progress.rs           # Scoped ProgressSession + AtomicBool отмена операций
│
├── app/                                  # Android-приложение (Kotlin + Jetpack Compose)
│   └── src/main/java/com/aura/files/
│       ├── nativecore/                   # AuraNativeBridge (JNI), AuraModels, AuraRepository (Coroutines/Flow)
│       └── ui/
│           ├── theme/                    # Палитра AuraArc Material Indigo (Dark/Light из auraarc-ui/src/theme.rs)
│           ├── state/                    # AuraViewModel (управление вкладками, файлами, архивами, Vault, HYBR Lab)
│           ├── components/               # Карточки, бейджи, хлебные крошки, оверлей прогресса, диалоги
│           └── screens/
│               ├── HomeDashboardScreen.kt        # Память, категории, быстрые папки, найденные архивы, статус Vault
│               ├── FileBrowserScreen.kt          # Файл-менеджер, мультивыбор, буфер обмена, поиск, FileProvider
│               ├── ArchiveViewerScreen.kt        # Обзор .aura/7z/zip/tar/rar, BLAKE3 тест, правка .aura (rename/tombstone/GC)
│               ├── CompressScreen.kt             # Создание .aura (HYBR/Auto/Zstd/LZMA2, 0..22, FastCDC, тома, пароль/ML-KEM)
│               ├── VaultScreen.kt                # Менеджер ключей ML-KEM-768, привязки UID, сохранённые пароли
│               └── CodecLabAndSettingsScreen.kt  # Настройки темы и интерактивный бенчмарк HYBR Codec Lab
└── scripts/
    ├── build_rust_android.sh             # Сборка libaura_mobile_jni.so для arm64-v8a / armeabi-v7a / x86_64
    └── run_rust_tests.sh                 # Хост-тесты aura-mobile-jni и aura-codec
```

---

## Реализованные возможности

- **Мобильный файл-менеджер**:
  - Навигация по хранилищу с хлебными крошками, сортировкой (имя/размер/дата/тип), скрытыми файлами, поиском и категориями (Архивы, Документы, Фото, Видео, Аудио, APK, Код).
  - Полный набор операций: создание папок, переименование, копирование/перемещение с буфером обмена, удаление, шаринг и открытие системными приложениями через `FileProvider`.
  - Автоматическая маркировка архивов прямо в списке файлов: `HYBR .aura`, `XChaCha20`, `ML-KEM-768`.
  - Свойства файла с расчётом потоковой контрольной суммы **BLAKE3**.

- **Ядро AuraArc Core и кодек HYBR**:
  - **Чтение и распаковка**: `.aura` (HYBR), `7z`, `zip/jar`, `tar`, `tar.gz`, `tar.bz2`, `tar.xz`, `tar.zst`, `rar`, `cab`, `ar`, `lha`.
  - **Создание архивов**: `.aura` (приоритет: методы `HYBR`, `Авто`, `Zstd`, `LZMA2`, уровни `0..22`, дедупликация `FastCDC + BLAKE3`, многотомники `10 МиБ – 1 ГиБ`) и `7z`, `zip`, `tar`, `tar.gz`, `tar.bz2`, `tar.xz`, `tar.zst`.
  - **Правка `.aura` без перепаковки**: переименование записей, удаление через `tombstones`, дозапись файлов, атомарная сборка мусора (`GC`), склейка томов.
  - **Проверка целостности**: параллельная проверка `BLAKE3` всех чанков `.aura`.
  - **Живой прогресс и мгновенная отмена**: проброс `aura_arc::progress::ProgressSession` через JNI callback в Compose-оверлей.

- **Постквантовое хранилище ключей ML-KEM-768 (`keystore.vault`)**:
  - Шифрование `Argon2id + ChaCha20-Poly1305 AEAD` с правами `0600` и занулением секретов в памяти (`Zeroizing`).
  - Генерация пар **ML-KEM-768 (FIPS 203)**, импорт/экспорт `.pub` и `.key`, импорт публичного ключа получателя по Base64.
  - Автоматическая привязка архивов по 16-байтному **Archive UID** (перенос/переименование файла не ломает авто-разблокировку) и хранилище паролей.

- **HYBR Codec Lab**:
  - Прямой запуск `aura-codec` на любом файле устройства: эвристический детектор трансформов (`BCJ2`, `Delta`), анализ `FastCDC`-дедупликации, замер скорости encode/decode `HYBR` (L1–L9), побитовая сверка `BLAKE3` и тест восстановления `Reed-Solomon FEC (4+2)`.

---

## Сборка и тестирование

### 1. Запуск тестов Rust-ядра на хосте
```bash
./scripts/run_rust_tests.sh
```

### 2. Сборка нативных `.so` библиотек для Android
Установите Rust (1.85+), Android NDK (r26+) и `cargo-ndk`:
```bash
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
cargo install cargo-ndk
export ANDROID_NDK_HOME=/path/to/android-ndk

./scripts/build_rust_android.sh
```
Собранные библиотеки `libaura_mobile_jni.so` автоматически помещаются в:
`app/src/main/jniLibs/{arm64-v8a,armeabi-v7a,x86_64}/libaura_mobile_jni.so`.

### 3. Сборка Android APK
Откройте папку `AuraFilesAndroid` в **Android Studio (Ladybug / Meerkat+)** или соберите из командной строки:
```bash
./gradlew assembleDebug
# или с предварительной сборкой Rust JNI:
./gradlew buildRustJni assembleRelease
```
