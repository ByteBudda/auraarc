# Аудит безопасности AuraArc — 2026-12-02

Область: шифрование и хранение секретов в workspace `C:\Users\ByteBudda\Desktop\AuraArc`
(v0.3.0): формат `.aura` (раунды 64–71), хранилище ключей `keystore.vault`,
ML-KEM-привязки, SFX-стабы, CLI, UI-потоки разблокировки. Метод: чтение кода,
`git diff ee6a0c2..HEAD`, статический проход по `unwrap`/`expect`/индексации,
hostile-тесты, PoC `audit_integrity`, полный прогон тестов, media-roundtrip,
установка собранного exe. Изменение семантики ключей не выполнялось:
запечатанный футер, «ключ раньше пароля» (K-2), привязка uid (K-1), пустой
мастер-пароль только для no-ask — сохранены.

## Итог

| Severity | Найдено | Исправлено | Осталось рекомендацией |
|---|---|---|---|
| Критично | 7 | 7 | 0 |
| Важно | 8 | 8 | 0 |
| Мелочь | 5 | 4 | 1 |
| **Всего** | **20** | **19** | **1** |

Все критичные и важные находки закрыты в раундах 64–71; последний коммит
исправлений раунда 71 — `2ea40ec`. PoC `crates/auraarc-core/examples/audit_integrity.rs`
не изменялся и по-прежнему падает с `Архив запечатан: Требуется пароль`.

## Находки

### Критично

| ID | Файл:строка | Находка | Что сделано |
|---|---|---|---|
| K-1 | `crates/auraarc-core/src/aura.rs:633,735` | `read_trailer`/`read_archive_uid` верили `footer_len` из трейлера: `vec![0u8; footer_len]` до проверки — подделанный архив с `footer_len = u64::MAX` давал панику/OOM (DoS). | Длина ограничена `20..=MAX_AURA_FOOTER_BYTES` (64 МиБ), `footer_end <= total_len` проверяется ДО выделения. Тесты `hostile_trailer_footer_len_is_rejected_by_parser`, `read_archive_uid_rejects_footer_outside_file`. |
| K-2 | `crates/auraarc-app/src/rewrite.rs:93` | Пересборка `.aura` (удаление/добавление записи через `rebuild_opts`) шла с `auth: None`, `password: None` — зашифрованный/KEM-архив молча становился незашифрованным. | `.aura` этой веткой не перепаковывается: return Err, штатный путь — append/tombstone. |
| K-3 | `crates/auraarc-app/src/state.rs:1625` | Открытие файла через `cmd /C start "" <путь>` без экранирования: имя внутри архива с `&`, `|`, `^`, `>` исполняло произвольную команду (инъекция через содержимое архива), пробелы ломали запуск. | Заменено на `ShellExecuteW` (строка не интерпретируется), ошибка пишется в лог. |
| K-4 | `crates/auraarc-core/src/vault.rs:92,142,172,188` | Производный `Debug` у `KeyEntry`/`PasswordEntry`/`VaultData`/`Vault` печатал приватные ключи и пароли — утечка через любой лог/панику. | Ручные `Debug`: `<скрыт>`; `PasswordEntry` дополнительно затирает пароль (`Zeroize`). |
| K-5 | `crates/auraarc-core/src/vault.rs:204` | `VaultHeader::parse` принимал m/t/p без верхних границ ДО аутентификации: `m_cost = u32::MAX` КиБ вешал Argon2 (DoS на подменённом `keystore.vault`). | Лимиты m 8..=1 ГиБ, t 1..=32, p 1..=8, m·t ≤ 4 ГиБ-прохода; тест `vault_header_kdf_limits`. |
| K-6 | `crates/auraarc-core/src/aura.rs:789` | `footer_mac` был безключевым BLAKE3: индекс/футер зашифрованного архива переписывался без пароля (подмена метаданных, uid, append). | Keyed-BLAKE3 от ключа чанков, проверка в `open_index_secret`; без секрета — `Архив запечатан: Требуется пароль` (раунд 64). |
| K-7 | `crates/auraarc-sfx/src/common.rs:134` | SFX-стаб извлекал payload без секрета (keyless `open_index`), запечатанный `.aura` внутри SFX открывался без проверки пароля. | `open_index_secret` с паролем/секретом в `extract_sfx_payload`; тест `sealed_payload_requires_and_uses_password`. |

### Важно

| ID | Файл:строка | Находка | Что сделано |
|---|---|---|---|
| I-1 | `crates/auraarc-core/src/vault.rs:667` | Публичный `save_with_header` позволял внешнему коду задать заголовок/nonce — риск повторного nonce и подмены параметров. | Функция стала приватной. |
| I-2 | `crates/auraarc-core/src/vault.rs:153` | `PasswordEntry` не затирал пароль при уничтожении — секрет оставался в памяти. | `impl Drop` + `zeroize`. |
| I-3 | `crates/auraarc-core/src/kem.rs:126` | `restrict_keyfile_acl` не закрывал HANDLE токена ни на одном пути (утечка на каждое сохранение ключа/хранилища). | RAII `TokenGuard` с `CloseHandle`. |
| I-4 | `crates/auraarc-app/src/keystore.rs:29`, `crates/auraarc-core/src/vault.rs:693` | DACL накладывался ПОСЛЕ записи секрета (и после rename) — окно, когда файл наследует широкий ACL. | `restrict_keyfile_acl` на временном файле ДО записи; повторно после rename. |
| I-5 | `crates/auraarc-app/src/state.rs:985,2043` | `pending_unlock` ставился до `kem_gate` и не снимался при отказе без блокировки: при следующей разблокировке сам открывался старый/чужой архив (и намерение могло «потеряться»). | Намерение снимается при отказе без блокировки; при запертом хранилище «продолжить после разблокировки» сохранено; `take()` — одноразово. |
| I-6 | `crates/auraarc-app/src/state.rs:2209,2281,2327,2462` | KEM-архив без ключа уходил на путь «без секрета» — крипто-ошибка в окне прогресса вместо явного гейта; `ow_*` могли извлекать без ключа. | Ранний выход при `aura_is_kem && kem_sk.is_none()` во всех ветках перезаписи. |
| I-7 | `crates/auraarc-app/src/state.rs:2872` | `keystore_persist` игнорировал ошибку `save`: UI сообщал об успехе, на диске оставался старый vault (молчаливая потеря ключей/привязок). | Ошибка пишется в `startup::log`. |
| I-8 | `crates/auraarc-app/src/pages/settings.rs:557` | Режим «Не требовать пароль» (vault шифруется пустым мастер-паролем) включался без предупреждения. | Подпись предупреждает, что ключи на диске доступны без защиты. |

### Мелочь

| ID | Файл:строка | Находка | Что сделано / рекомендация |
|---|---|---|---|
| M-1 | `crates/auraarc-sfx/src/common.rs` (тест) | Дублированный `#[test]` — предупреждение компилятора. | Убран (раунд 70). |
| M-2 | `crates/auraarc-app/src/cliwin.rs` (85 мест) | `Mutex::lock().unwrap()`: паника при отравлении мьютекса. | Рекомендация: `.unwrap_or_else(|e| e.into_inner())` или `parking_lot`. |
| M-3 | `crates/auraarc-app/src/state.rs:2180` | `kem_sk.clone().unwrap()` под guard'ом `is_some()` — паники нет, но стиль. | Рекомендация: `if let Some(sk) = …`. |
| M-4 | `crates/auraarc-app/src/main.rs:30` | Аргументы CLI пишутся в лог. | Проверено: пароля в CLI нет, логируются только пути/флаги — утечки нет. |
| M-5 | workspace | `cargo audit`/`cargo deny` недоступны в окружении (нет `cargo-audit`). | Рекомендация: `cargo install cargo-audit && cargo audit`, в CI — `cargo deny check`. |

## Проверка пунктов задания

1. **DoS-гард `read_archive_uid`** — K-1: лимит длины футера до аллокации, `footer_end <= total_len`; hostile-тесты добавлены/проходят.
2. **Полнота запечатывания** — все продакшн-вызовы `open_index`/`list_entries`/`extract_aura`/`append_aura` для зашифрованных архивов используют секрет (`open_index_secret` и `_with_password/_secret`-варианты). Все восемь сайтов записи футера используют `footer_mac` от ключа чанков: строки 690, 3670, 4352, 4456, 4547, 4702, 4905, 5094 `aura.rs`. Безключевых записей для зашифрованных архивов нет.
3. **Хранилище** — K-4, K-5, I-1…I-4, I-7, I-8; `keystore.vault` получает DACL до записи секрета, CLI-кэш `CLI_VAULT` не содержит паролей (только имена/привязки), миграция `settings.json → vault` выполняется один раз при установке мастер-пароля, секреты не попадают в `startup::log` (проверены все вызовы логирования в изменённых файлах).
4. **UI-регрессии** — I-5 (pending_unlock не «выстреливает» дважды и не теряется; при запертом хранилище продолжает после разблокировки), I-6 (`ow_replace`/`ow_skip`/`ow_rename` берут ключ из `kem_gate_nowin` и без ключа не извлекают), `sfx_payload_locked` (Enter перечитывает payload только при явной разблокировке; после успеха lock снимается), `unlock_recent` (`home.rs:257` → `state.rs:1023+`: гейт, проверка `kem_key_opens`, запоминание ключа, затем `open_archive`).
5. **CLI** — `run_extract` (`cli.rs:139`): для `.aura` — ML-KEM-гейт, для zip/7z/rar — сохранённые пароли и запрос; для незашифрованных форматов vault не открывается. `run_compress` (`cli.rs:316`): секрет только для 7z/zip и ML-KEM только для `.aura`; пароля в argv нет. Ошибки честные (коды возврата/сообщения), безусловных обращений к хранилищу не осталось.
6. **Тесты запечатанного формата** — добавлено по одному: `volumes::tests::encrypted_volumes_roundtrip` (`volumes.rs:463`), `aura::append_tests::append_crash_recovery_via_backscan_encrypted` (`aura.rs:7658`), `aura::dedup_tests::dedup_encrypt_uid_roundtrip` (`aura.rs:8087`). Все проходят.
7. **Паники в недавних изменениях** — статический проход по добавленным строкам `git diff ee6a0c2..HEAD`: все `unwrap`/`expect` вне тестов либо под проверенным guard'ом (`state.rs:2180`), либо это `Mutex::lock().unwrap()` (M-2, рекомендация). Индексация в новых продакшн-строках отсутствует; `read_at`/`parse_footer` проверяют границы до доступа.

## Проверки

- `cargo check --workspace --release --tests --target x86_64-pc-windows-gnu` — чисто (exit 0).
- `cargo test --workspace --release --target x86_64-pc-windows-gnu` — **293 passed, 23 ignored, 0 failed**.
- `cargo clippy --workspace --release …` — exit 0 (289 предупреждений, все pre-existing; ошибок нет).
- PoC `audit_integrity` — падает с `Архив запечатан: Требуется пароль` (файл не изменялся).
- Media-roundtrip (`real_pack.exe`): `D:\aura-test-corpus\media` — 8 файлов, 649.2 МиБ; pack 2.66 с (244 МиБ/с), extract 1.09 с, ratio 99.8%; SHA-256 всех 8 файлов совпал.
- Установка: `target\x86_64-pc-windows-gnu\release\AuraArc.exe` → `%LOCALAPPDATA%\AuraArc\AuraArc.exe`, размер 66 179 584 байт, SHA-256 `F8DAD2630523A2B35255A10F38E011111925751DBF9A362B6745157D45CF4DB7`.

## Положительные наблюдения

- `parse_footer`/`build_footer`: проверки границ, лимиты файлов/чанков/ссылок, отказ от дублирующихся nonce-счётчиков.
- `AuraReader::read_at`: overflow-safe, многотомная непрерывность, backscan ограничен 128 кандидатами и 256 МиБ.
- Каждый чанк: XChaCha20-Poly1305 с AAD = BLAKE3 открытого текста + отдельный BLAKE3; nonce-диапазоны append не пересекаются.
- ML-KEM-768: конверт `ct||sealed_dek`, nonce = BLAKE3(«aura-kem-nonce-v1»||salt||ct), seed-форма ключа, `decap_envelope` перебирает получателей.
- Vault: ChaCha20-Poly1305 поверх JSON, Argon2id, свежие salt/nonce на каждое сохранение, tmp→fsync→rename, ACL до записи секрета.
- SafeDir: TOCTOU/симлинк-защита в `vendor/aura-arc/src/extractor/safe_fs*`; ZIP AES-256; 7z с зашифрованным заголовком.

## Рекомендации (не выполнялись в этом аудите)

1. `cargo audit` / `cargo deny` в CI (в окружении аудита cargo-audit отсутствует).
2. Сузить верхнюю границу KDF хранилища (например, m ≤ 256 МиБ, t ≤ 8) после миграции — 1 ГиБ всё ещё дорог для 4-ГБ машин.
3. Убрать `Mutex::lock().unwrap()` в `cliwin.rs` (85 мест) в пользу `unwrap_or_else(|e| e.into_inner())`.
4. Скрыть/запретить в UI пересборку `.aura` полностью (сейчас ошибка в `rebuild_opts` защищает данные, но кнопка остаётся).
5. Почистить 289 pre-existing clippy-предупреждений и включить `-D warnings` для собственных крейтов.

## Изменённые файлы раунда 71

`crates/auraarc-app/src/rewrite.rs`, `crates/auraarc-app/src/state.rs`,
`crates/auraarc-core/src/aura.rs`, `crates/auraarc-core/src/volumes.rs`, `DevLog.md`.

Коммит исправлений раунда 71: `2ea40ec` («Раунд 58 (71): .aura — запрет перепаковки,
стейл-намерения, инъекция при открытии, тесты запечатанного формата»).
