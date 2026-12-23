//! Формат AuraArc `.aura` (этап 2): собственный контейнер, заточенный под
//! SSD и многоядерные CPU.
//!
//! Устройство файла:
//!   [чанки данных][индекс (футер)][трейлер 96 Б]
//!
//! - Данные режутся на независимые solid-чанки до 32 МБ, каждый сжимается
//!   Zstd (long distance matching) отдельно → распаковка и упаковка
//!   распараллеливаются по ядрам, а извлечение одиночного файла из конца
//!   огромного архива читает только нужные чанки (миллисекунды).
//! - Каждый чанк защищён BLAKE3-хешем распакованных данных (гигабайты
//!   в секунду, проверка целостности мгновенна).
//! - Индекс (имена, размеры, даты, ссылки на чанки) пишется единым
//!   бинарным блоком в конец → открытие архива за O(1) через трейлер.
//!
//! Плановые расширения (этапы 3–5): шифрование XChaCha20-Poly1305,
//! append-only обновление, Reed-Solomon FEC. Поля версии/флагов в
//! трейлере уже под них зарезервированы.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use aura_arc::extractor::SafeDir;
use aura_arc::progress::{report_progress, report_progress_partial, ProgressReporter};

use crate::archives::safe_rel;
use crate::extract_cache::FifoChunkCache;
use crate::extract_order::{ExtractChunkPermit, OrderedExtractChunks};
use crate::LockRecover as _;

/// Магия трейлера в конце файла.
pub const MAGIC: &[u8; 8] = b"AURAARC1";
/// Магия бинарного индекса (футера).
const MAGIC_INDEX: &[u8; 8] = b"AURAFIDX";
/// Current footer/trailer version; v4 stores per-chunk nonce counters.
/// v5 (Раунд 58 (32)): TLV-секции в конце футера — tombstones и
/// зарезервированный под ML-KEM crypto-envelope; фундамент бесшовного
/// изменения архива без перепаковки.
/// v6 (Аудит 2026-12-13, В-2): футер ЗАШИФРОВАННОГО архива шифруется
/// (XChaCha20-Poly1305, ключ — blake3::derive_key от ключа чанков):
/// имена/размеры/mtime/хеши чанков не читаются без секрета. Конверт
/// ML-KEM (секция kind=2) остаётся открытым хвостом blob'а — из него
/// получается DEK, которым расшифровывается тело. Незашифрованные
/// архивы по-прежнему пишутся как v5 (совместимость со старыми версиями).
const VERSION: u32 = 6;
/// Версия записи незашифрованного архива (читается любой версией приложения).
const FOOTER_VERSION_PLAIN: u32 = 5;
/// Версия записи зашифрованного архива (футер шифруется).
const FOOTER_VERSION_ENCRYPTED: u32 = 6;
/// Минимальная поддерживаемая версия футера (v4 — до секций).
const MIN_SUPPORTED_VERSION: u32 = 4;
/// Оверхед v6-blob'а футера: env_len(8) + nonce(24) + AEAD-tag(16).
const FOOTER_V6_OVERHEAD: usize = 8 + 24 + 16;
/// AAD шифрования футера v6.
const FOOTER_V6_AAD: &[u8] = b"aura-footer-v6";
/// Доменное разделение ключа футера от ключа чанков (blake3::derive_key).
const FOOTER_V6_KEY_CONTEXT: &str = "AuraArc .aura footer v6";

/// Секция футера «удалённые записи»: имена, которые не читаются/не
/// извлекаются и не возвращаются в list. Имена — как в индексе ('/'-
/// разделитель, каталог с хвостовым '/'). Payload: u32 count +
/// (u16 len + имя)*. Перезаписывается при каждом append (слияние).
pub const FOOTER_SEC_TOMBSTONES: u8 = 1;
/// Секция футера «криптоконверт» — РЕЗЕРВ под ML-KEM (post-quantum):
/// инкапсулированные секреты/публичные ключи получателей. Текущий код
/// не интерпретирует payload, но хранит и переносит его при append,
/// поэтому будущая версия формата не сломает append старых архивов.
pub const FOOTER_SEC_CRYPTO_ENVELOPE: u8 = 2;
/// Секция футера «uid архива» (Раунд 58 (50)): 16 случайных байт —
/// идентификатор архива (набора томов), не зависящий от пути/имени
/// файла. Привязка «архив → ключ» по uid переживает перенос и
/// переименование. Payload — ровно 16 байт.
pub const FOOTER_SEC_ARCHIVE_UID: u8 = 3;
/// Аудит 2026-12-13 (В-3): случайный префикс nonce-пространства, генерируемый
/// при КАЖДОМ append и хранящийся в зашифрованном/MAC-защищённом футере.
/// При внешней обрезке файла + backscan следующий append получает другой
/// префикс, поэтому счётчики чанков не могут пересечься с отрезанными
/// (раньше они могли: nonce_start = file_len + chunk_count, а файл укорачивается).
/// Payload: u64 LE. parse_footer не интерпретирует Unknown секции, но
/// carry-список переносит их при append — мы заменяем старую секцию новой.
pub const FOOTER_SEC_NONCE_PREFIX: u8 = 4;
/// Раунд 66: detached CMS-подпись (PKCS#7/RFC 5652, DER) каноничного
/// plaintext-футера БЕЗ этой секции (см. `sign_aura`). Payload — DER
/// ContentInfo signedData, данные не вложены. Любая перестройка футера
/// (append, удаление, gc, смена uid) недействит подпись: мутирующие пути
/// секцию отбрасывают, а не переносят.
pub const FOOTER_SEC_SIGNATURE: u8 = 5;
/// Лимит числа секций футера и буфер на один payload.
const MAX_AURA_SECTIONS: usize = 64;
const MAX_AURA_SECTION_BYTES: usize = 8 * 1024 * 1024;
const MAX_AURA_TOMBSTONES: usize = 100_000;
/// Размер трейлера (магия 8 + ver 4 + flags 4 + offsets 3×8 + hash 32 + total 8 = 96... выравниваем до 96).
const TRAILER_SIZE: usize = 96;
/// Целевой объём solid-чанка (оригинальные байты).
const CHUNK_TARGET: usize = 32 * 1024 * 1024;
/// Раунд 58 (20): хвост предыдущего чанка для сквозного окна (ROADMAP 11.5).
/// Правило v1: история у чанков с НЕЧЁТНЫМ seq — каждый шов покрыт ровно
/// одним чанком, цепочка декода ≤ 1 (чанк с историей ссылается только на
/// чанк без истории), параллельность экстракции почти сохранена.
const HISTORY_TAIL: usize = 16 * 1024 * 1024;
/// XChaCha20-Poly1305 tag appended to each encrypted compressed chunk.
const AEAD_TAG_BYTES: u64 = 16;
/// Parser budgets for untrusted .aura footers and their in-memory indexes.
const MAX_AURA_FOOTER_BYTES: usize = 64 * 1024 * 1024;
const MAX_AURA_FILES: usize = 100_000;
/// Bound buffered DirEntry values across all active DFS frames.
const MAX_AURA_PENDING_DIR_ENTRIES: usize = 100_000;
const MAX_AURA_CHUNKS: usize = 500_000;
const MAX_AURA_REFS: usize = 1_000_000;
const MAX_AURA_NAME_BYTES: usize = 16 * 1024 * 1024;
/// Bound recovery scanning and aggregate footer bytes retried after a broken tail.
const MAX_BACKSCAN_CANDIDATES: usize = 128;
const MAX_BACKSCAN_FOOTER_BYTES: usize = 256 * 1024 * 1024;
/// Максимум чанков/паков, сжатых одновременно (ограничение памяти;
/// ~100 МиБ на воркер: сырой чанк + трансформ + сжатое).
const MAX_INFLIGHT: usize = 12;
/// Максимум воркеров распаковки. Реальное число одновременно удерживаемых
/// чанков ниже дополнительно ограничено MAX_EXTRACT_WINDOW.
const MAX_INFLIGHT_EXTRACT: usize = 16;
/// Окно незаписанных/декодируемых чанков: в полном HYBR extract один чанк
/// может держать несколько буферов по ~32 МиБ, поэтому не раздуваем reorder queue.
const MAX_EXTRACT_WINDOW: usize = 4;

/// Credits are held from the first input byte of a chunk/pack until its
/// ordered disk write (including per-chunk FEC) is complete. Bounded job and
/// result channels alone are insufficient: the writer can drain results into
/// an unbounded reorder map while waiting for an earlier slow chunk.
fn new_in_flight_window(
    capacity: usize,
) -> (
    std::sync::mpsc::SyncSender<()>,
    std::sync::mpsc::Receiver<()>,
) {
    let capacity = capacity.max(1);
    let (release, available) = std::sync::mpsc::sync_channel(capacity);
    for _ in 0..capacity {
        // Приёмник ещё жив (локальная переменная) и буфер ровно на capacity:
        // send не может заблокироваться или отказать на этом этапе.
        let _ = release.send(());
    }
    (release, available)
}

/// Acquire a credit without becoming permanently stuck if the writer or a
/// worker failed. The reader owns the receiver, the ordered writer returns
/// credits only after persisting the corresponding sequence number.
fn acquire_in_flight(
    available: &std::sync::mpsc::Receiver<()>,
    failed: &std::sync::atomic::AtomicBool,
) -> Result<(), String> {
    let reporter = ProgressReporter::capture();
    loop {
        if reporter.is_cancelled() {
            failed.store(true, std::sync::atomic::Ordering::SeqCst);
            return Err("Операция отменена".into());
        }
        if failed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("Упаковка остановлена".into());
        }
        match available.recv_timeout(std::time::Duration::from_millis(25)) {
            Ok(()) => {
                if reporter.is_cancelled() {
                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                    return Err("Операция отменена".into());
                }
                if failed.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err("Упаковка остановлена".into());
                }
                return Ok(());
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err("Поток записи остановлен".into());
            }
        }
    }
}

/// Insert one completed result and synchronously drain every newly-contiguous
/// sequence. `write` must finish writing all bytes before returning; this is
/// also where the pipeline returns the corresponding in-flight credits.
fn push_ordered_result<T>(
    pending: &mut std::collections::BTreeMap<usize, T>,
    next: &mut usize,
    seq: usize,
    value: T,
    mut write: impl FnMut(usize, T) -> Result<(), String>,
) -> Result<usize, String> {
    if seq < *next || pending.contains_key(&seq) {
        return Err(format!("Повторный или устаревший номер чанка: {seq}"));
    }
    pending.insert(seq, value);
    let mut written = 0usize;
    while let Some(value) = pending.remove(next) {
        let seq = *next;
        write(seq, value)?;
        *next = next
            .checked_add(1)
            .ok_or_else(|| "Переполнение номера чанка".to_string())?;
        written += 1;
    }
    Ok(written)
}

const AURA_INDEX_STAGE: &str = "Сборка индекса";
const AURA_SAVE_STAGE: &str = "Сохранение архива";
const AURA_SYNC_STAGE: &str = "Синхронизация с диском";
const AURA_FINALIZE_STAGE: &str = "Завершение";
const WRITE_PROGRESS_CHUNK: usize = 1024 * 1024;
const READ_PROGRESS_CHUNK: u64 = 1024 * 1024;

struct SaveProgress {
    reporter: ProgressReporter,
    enabled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    bytes: std::sync::Arc<std::sync::atomic::AtomicU64>,
    file: String,
    last_reported: u64,
    last_report_at: std::time::Instant,
}

impl SaveProgress {
    fn new(
        reporter: ProgressReporter,
        enabled: std::sync::Arc<std::sync::atomic::AtomicBool>,
        bytes: std::sync::Arc<std::sync::atomic::AtomicU64>,
        file: String,
    ) -> Self {
        Self {
            reporter,
            enabled,
            bytes,
            file,
            last_reported: 0,
            last_report_at: std::time::Instant::now(),
        }
    }

    fn update(&mut self, bytes_written: u64) {
        self.bytes
            .store(bytes_written, std::sync::atomic::Ordering::Relaxed);
        if !self.enabled.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        if bytes_written.saturating_sub(self.last_reported) >= WRITE_PROGRESS_CHUNK as u64
            || self.last_report_at.elapsed() >= std::time::Duration::from_millis(100)
        {
            self.reporter
                .report_partial(&self.file, AURA_SAVE_STAGE, None, bytes_written);
            self.last_reported = bytes_written;
            self.last_report_at = std::time::Instant::now();
        }
    }
}

fn profiled_write_all<W: std::io::Write + ?Sized>(
    writer: &mut W,
    bytes: &[u8],
) -> std::io::Result<()> {
    writer.write_all(bytes)
}

fn profiled_write_with_progress<W: std::io::Write + ?Sized>(
    writer: &mut W,
    bytes: &[u8],
    file_pos: &mut u64,
    progress_base: u64,
    progress: &mut SaveProgress,
) -> std::io::Result<()> {
    for part in bytes.chunks(WRITE_PROGRESS_CHUNK) {
        writer.write_all(part)?;
        *file_pos = (*file_pos).saturating_add(part.len() as u64);
        progress.update(file_pos.saturating_sub(progress_base));
    }
    Ok(())
}

fn mapped_progress(done: u64, source_size: u64, display_size: u64) -> u64 {
    if source_size == 0 {
        return 0;
    }
    let done = done.min(source_size) as u128;
    ((done * display_size as u128) / source_size as u128).min(display_size as u128) as u64
}

fn profiled_read_exact<R: std::io::Read + ?Sized>(
    reader: &mut R,
    bytes: &mut [u8],
) -> std::io::Result<()> {
    reader.read_exact(bytes)
}

/// Раунд 58: FlushFileBuffers (sync_all) в конце упаковки выталкивал на диск
/// ВЕСЬ готовый архив (на SSD ≈0.5–1 с на ГиБ, на HDD/с антивирусом — кратно
/// больше) — пользователь видел это как «долго пишет файл на диск после
/// сжатия». По умолчанию синхронизация отключена: ОС записывает кэш в фоне,
/// как 7-Zip; данные корректны, риск только при сбое питания сразу после
/// завершения (rename может показать файл без выталкивания на носитель).
/// AURA_SYNC=1 возвращает строгую долговечность.
fn should_sync_archive() -> bool {
    static SYNC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SYNC.get_or_init(|| {
        std::env::var("AURA_SYNC")
            .map(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(false)
    })
}

fn archive_sync_all(file: &File) -> std::io::Result<()> {
    if should_sync_archive() {
        return file.sync_all();
    }
    Ok(())
}

fn profiled_fec_encode(data: &[u8]) -> Result<Vec<u8>, String> {
    fec_encode_chunk(data)
}

// ---------------------------------------------------------------------
// Индекс
// ---------------------------------------------------------------------

/// Ссылка файла на диапазон внутри чанка.
#[derive(Debug, Clone)]
pub struct ChunkRef {
    pub chunk: u32,
    pub offset: u64,
    pub len: u32,
}

/// Запись файла в индексе.
#[derive(Debug, Clone)]
pub struct AuraFileRef {
    pub name: String,
    pub is_dir: bool,
    /// Этап 7: содержимое — precomp-PNG блоб (IDAT перепакован).
    pub precomp_png: bool,
    pub size: u64,
    pub mtime_ft: Option<u64>,
    pub refs: Vec<ChunkRef>,
}

/// Информация о чанке.
#[derive(Debug, Clone)]
pub struct AuraChunkInfo {
    pub comp_len: u64,
    pub orig_len: u32,
    /// BLAKE3 распакованных данных.
    pub hash: [u8; 32],
    /// Явное смещение в файле (v2, этап 4); 0 при упаковке — заполнится позже.
    pub offset: u64,
    /// Смещение FEC-блока чанка (этап 5); 0 — FEC-блока нет.
    pub fec_offset: u64,
    /// Кодек сжатия (v3): CODEC_ZSTD / CODEC_LZMA2; 0 для v1/v2.
    pub codec: u8,
    /// v4 nonce counter; None means legacy chunk-index derivation (v1-v3).
    pub nonce_index: Option<u64>,
}

/// Секция футера .aura (v5): тип + payload как есть.
#[derive(Clone, Debug)]
pub struct FooterSection {
    pub kind: u8,
    pub payload: Vec<u8>,
}

/// Открытый индекс .aura-архива.
#[derive(Debug, Clone)]
pub struct AuraIndex {
    pub files: Vec<AuraFileRef>,
    pub chunks: Vec<AuraChunkInfo>,
    /// Явные смещения чанков в файле (v2). Пусто для v1 — там смещения
    /// вычисляются накопительно от data_offset (этап 4: append-only).
    pub chunk_offsets: Vec<u64>,
    /// Флаги трейлера, из которого прочитан индекс.
    pub flags: u32,
    /// Смещение начала данных (0 в незашифрованных, 64 в зашифрованных).
    pub data_offset: u64,
    pub total_orig: u64,
    /// Параметры шифрования (этап 3): Some — архив зашифрован.
    pub crypto: Option<CryptoParams>,
    /// Имена, помеченные удалёнными (секция tombstones, Раунд 58 (32)):
    /// записи с такими именами вычеркнуты из files; список сохраняется
    /// для слияния при следующих append (до повторного добавления имени).
    pub tombstones: Vec<String>,
    /// Прочие секции футера (crypto-envelope под ML-KEM и будущие):
    /// хранятся без интерпретации и переносятся при append как есть.
    pub sections: Vec<FooterSection>,
    /// Payload секции crypto-envelope (kind 2) — используется при
    /// декапсуляции DEK; в sections остаётся копия для переноса при append.
    pub kem_envelope: Option<Vec<u8>>,
    /// Раунд 58 (64): производный ключ чанков (заполняется open_index
    /// для зашифрованного архива, когда секрет передан) — чтобы MAC
    /// футера и извлечение не выводили ключ дважды (Argon2 — дорого).
    /// Только рантайм: в файл не пишется.
    pub crypto_key: Option<AuraKey>,
    /// Аудит 2026-12-13 (В-3): индекс восстановлен по РЕЗЕРВНОМУ трейлеру
    /// (backscan) — хвостовой трейлер отсутствовал/повреждён (обрыв
    /// append ИЛИ внешняя обрезка файла). Вызывающий UI обязан показать
    /// это пользователю, а не молчаливый успех: отрезанная внешняя
    /// обрезка неотличима от crash-recovery. Только рантайм.
    pub recovered_trailer: bool,
    /// Версия футера (из заголовка открытого футера): нужна prepare_append,
    /// который копирует футер байт-в-байт и обязан записать трейлер той же
    /// версии (v5-plain при копировании v5, v6-blob при копировании v6).
    pub footer_version: u32,
}

impl AuraIndex {
    /// (байт без сжатия, число файлов) — как `list_totals`.
    pub fn totals(&self) -> (u64, u64) {
        let bytes = self
            .files
            .iter()
            .filter(|f| !f.is_dir)
            .map(|f| f.size)
            .sum();
        let files = self.files.iter().filter(|f| !f.is_dir).count() as u64;
        (bytes, files)
    }
}

// ---------------------------------------------------------------------
// Кодирование индекса и трейлера
// ---------------------------------------------------------------------

fn put_u16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn put_u32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn put_u64(v: &mut Vec<u8>, x: u64) {
    v.extend_from_slice(&x.to_le_bytes());
}

// Контракт вызывающих (parse_footer и др.): границы проверены ДО чтения
// (need!/checked_add) — срезы ниже фиксированной длины по построению.
fn read_u16(b: &[u8], p: &mut usize) -> u16 {
    let mut buf = [0u8; 2];
    buf.copy_from_slice(&b[*p..*p + 2]);
    *p += 2;
    u16::from_le_bytes(buf)
}
fn read_u32(b: &[u8], p: &mut usize) -> u32 {
    let mut buf = [0u8; 4];
    buf.copy_from_slice(&b[*p..*p + 4]);
    *p += 4;
    u32::from_le_bytes(buf)
}
fn read_u64(b: &[u8], p: &mut usize) -> u64 {
    let mut buf = [0u8; 8];
    buf.copy_from_slice(&b[*p..*p + 8]);
    *p += 8;
    u64::from_le_bytes(buf)
}

fn total_original_size(files: &[AuraFileRef]) -> Result<u64, String> {
    files
        .iter()
        .filter(|file| !file.is_dir)
        .try_fold(0u64, |total, file| {
            total
                .checked_add(file.size)
                .ok_or_else(|| "Размер файлов .aura переполнен".to_string())
        })
}

fn build_footer(
    files: &[AuraFileRef],
    chunks: &[AuraChunkInfo],
    tombstones: &[String],
    carried: &[FooterSection],
    version: u32,
) -> Result<(Vec<u8>, Vec<(usize, usize)>), String> {
    if files.len() > MAX_AURA_FILES || chunks.len() > MAX_AURA_CHUNKS {
        return Err("Индекс .aura превышает лимит записей".into());
    }
    if tombstones.len() > MAX_AURA_TOMBSTONES || carried.len() > MAX_AURA_SECTIONS {
        return Err("Индекс .aura превышает лимит секций".into());
    }
    let total_orig = total_original_size(files)?;
    // Раунд 58 (32): секции v5 — tombstones (перезаписывается) + переносимые
    // (crypto-envelope под ML-KEM и будущие). Каркас размера: u8 kind +
    // u32 len + payload на секцию.
    // tombstones-каркас: 5 (kind+len) + 4 (счётчик) — только если есть
    let mut sections_bytes: usize = if tombstones.is_empty() { 0 } else { 5 + 4 };
    for t in tombstones {
        sections_bytes = sections_bytes
            .checked_add(2)
            .and_then(|len| len.checked_add(t.len()))
            .ok_or("Размер секций футера переполнен")?;
    }
    for s in carried {
        sections_bytes = sections_bytes
            .checked_add(5)
            .and_then(|len| len.checked_add(s.payload.len()))
            .ok_or("Размер секций футера переполнен")?;
    }

    let mut footer_len = 32usize; // header + chunk_count + total_orig
    let mut name_bytes = 0usize;
    let mut ref_count = 0usize;
    for file in files {
        if file.is_dir && (file.size != 0 || file.precomp_png || !file.refs.is_empty()) {
            return Err("Некорректная запись каталога в индексе .aura".into());
        }
        if file.precomp_png && (file.size == 0 || file.size > crate::png::PRECOMP_MAX) {
            return Err("Некорректный размер precomp-PNG в индексе .aura".into());
        }
        let name_len = file.name.len();
        if name_len == 0 || name_len > u16::MAX as usize {
            return Err("Имя записи .aura превышает форматный лимит".into());
        }
        name_bytes = name_bytes
            .checked_add(name_len)
            .filter(|&len| len <= MAX_AURA_NAME_BYTES)
            .ok_or("Имена записей .aura превышают лимит")?;
        ref_count = ref_count
            .checked_add(file.refs.len())
            .filter(|&count| count <= MAX_AURA_REFS)
            .ok_or("Ссылки индекса .aura превышают лимит")?;
        let refs_bytes = file
            .refs
            .len()
            .checked_mul(16)
            .ok_or("Размер ссылок индекса .aura переполнен")?;
        let mut referenced_len = 0u64;
        for reference in &file.refs {
            let chunk = chunks
                .get(reference.chunk as usize)
                .ok_or("Ссылка файла .aura указывает за таблицу чанков")?;
            if reference.len == 0
                || reference
                    .offset
                    .checked_add(u64::from(reference.len))
                    .is_none_or(|end| end > u64::from(chunk.orig_len))
            {
                return Err("Ссылка файла .aura выходит за границы чанка".into());
            }
            referenced_len = referenced_len
                .checked_add(u64::from(reference.len))
                .ok_or("Размер ссылок файла .aura переполнен")?;
        }
        if !file.precomp_png && referenced_len != file.size {
            return Err("Размер файла .aura не совпадает с суммой ссылок".into());
        }
        footer_len = footer_len
            .checked_add(23)
            .and_then(|len| len.checked_add(name_len))
            .and_then(|len| len.checked_add(refs_bytes))
            .filter(|&len| len <= MAX_AURA_FOOTER_BYTES)
            .ok_or("Футер .aura превышает лимит")?;
    }
    let chunk_bytes = chunks
        .len()
        .checked_mul(69)
        .ok_or("Размер таблицы чанков .aura переполнен")?;
    // Аудит 2026-12-13 (В-2): v6-blob больше plaintext на FOOTER_V6_OVERHEAD —
    // plaintext обязан оставлять запас, чтобы читатель не отверг свой футер
    // по лимиту MAX_AURA_FOOTER_BYTES.
    let plain_limit =
        MAX_AURA_FOOTER_BYTES.saturating_sub(if version >= FOOTER_VERSION_ENCRYPTED {
            FOOTER_V6_OVERHEAD
        } else {
            0
        });
    footer_len = footer_len
        .checked_add(chunk_bytes)
        .and_then(|len| len.checked_add(sections_bytes))
        .filter(|&len| len <= plain_limit)
        .ok_or("Футер .aura превышает лимит")?;

    let mut f = Vec::new();
    f.try_reserve_exact(footer_len)
        .map_err(|_| "Не удалось выделить футер .aura")?;
    f.extend_from_slice(MAGIC_INDEX);
    put_u32(&mut f, version);
    put_u64(&mut f, files.len() as u64);
    for file in files {
        let name = file.name.as_bytes();
        put_u16(&mut f, name.len() as u16);
        f.extend_from_slice(name);
        put_u64(&mut f, file.mtime_ft.unwrap_or(0));
        // бит 0 — каталог, бит 1 — precomp-PNG (этап 7)
        put_u8(
            &mut f,
            u8::from(file.is_dir) | ((u8::from(file.precomp_png)) << 1),
        );
        put_u64(&mut f, file.size);
        put_u32(&mut f, file.refs.len() as u32);
        for r in &file.refs {
            put_u32(&mut f, r.chunk);
            put_u64(&mut f, r.offset);
            put_u32(&mut f, r.len);
        }
    }
    put_u32(&mut f, chunks.len() as u32);
    for (chunk_index, c) in chunks.iter().enumerate() {
        put_u64(&mut f, c.comp_len);
        put_u32(&mut f, c.orig_len);
        f.extend_from_slice(&c.hash);
        // v2: explicit chunk and FEC offsets.
        put_u64(&mut f, c.offset);
        put_u64(&mut f, c.fec_offset);
        // v3: codec; v4: per-chunk nonce counter (legacy chunks use index).
        put_u8(&mut f, c.codec);
        put_u64(&mut f, c.nonce_index.unwrap_or(chunk_index as u64));
    }
    put_u64(&mut f, total_orig);
    // --- секции v5 (после total_orig): tombstones + переносимые как есть
    if !tombstones.is_empty() {
        let mut payload = Vec::new();
        put_u32(&mut payload, tombstones.len() as u32);
        for t in tombstones {
            put_u16(&mut payload, t.len() as u16);
            payload.extend_from_slice(t.as_bytes());
        }
        put_u8(&mut f, FOOTER_SEC_TOMBSTONES);
        put_u32(&mut f, payload.len() as u32);
        f.extend_from_slice(&payload);
    }
    // Диапазоны секций, которые v6-финализатор выносит открытым хвостом
    // blob'а: конверт ML-KEM (kind=2, нужен для декапсуляции DEK до
    // расшифровки) и uid архива (kind=3, подсказка привязки без пароля).
    let mut plain_ranges: Vec<(usize, usize)> = Vec::new();
    for s in carried {
        let start = f.len();
        put_u8(&mut f, s.kind);
        put_u32(&mut f, s.payload.len() as u32);
        f.extend_from_slice(&s.payload);
        if s.kind == FOOTER_SEC_CRYPTO_ENVELOPE || s.kind == FOOTER_SEC_ARCHIVE_UID {
            plain_ranges.push((start, f.len()));
        }
    }
    if f.len() != footer_len {
        return Err("Внутренняя ошибка размера футера .aura".into());
    }
    Ok((f, plain_ranges))
}

fn put_u8(v: &mut Vec<u8>, x: u8) {
    v.push(x);
}

/// Трейлер: 96 байт в самом конце файла.
fn build_trailer(
    footer_len: u64,
    footer_offset: u64,
    total_orig: u64,
    footer_hash: &[u8; 32],
    flags: u32,
    version: u32,
) -> Result<[u8; 96], String> {
    let data_end = footer_offset
        .checked_add(footer_len)
        .ok_or("Размер .aura переполнен при записи трейлера")?;
    let mut t = [0u8; TRAILER_SIZE];
    t[..8].copy_from_slice(MAGIC);
    t[8..12].copy_from_slice(&version.to_le_bytes());
    t[12..16].copy_from_slice(&flags.to_le_bytes());
    t[16..24].copy_from_slice(&footer_offset.to_le_bytes());
    t[24..32].copy_from_slice(&footer_len.to_le_bytes());
    t[32..40].copy_from_slice(&total_orig.to_le_bytes());
    t[40..72].copy_from_slice(footer_hash);
    t[72..80].copy_from_slice(&data_end.to_le_bytes()); // data_end
    Ok(t)
}

/// Прочитать трейлер из хвоста файла. None — это не .aura.
/// Возвращает (footer_offset, footer_len, total_orig, blake3 футера, flags).
pub fn read_trailer(bytes: &[u8]) -> Option<(u64, u64, u64, [u8; 32], u32)> {
    let n = bytes.len();
    if n < TRAILER_SIZE {
        return None;
    }
    let t = &bytes[n - TRAILER_SIZE..];
    if &t[..8] != MAGIC {
        return None;
    }
    let ver = u32::from_le_bytes(t[8..12].try_into().ok()?);
    if ver < FOOTER_VERSION_PLAIN || ver > VERSION {
        // Раунд 58 (26): легаси .aura v1/v2/v3 срезаны. v5 — plaintext-
        // футер, v6 — зашифрованный футер зашифрованных архивов.
        return None;
    }
    let flags = u32::from_le_bytes(t[12..16].try_into().ok()?);
    if flags & !(FLAG_HAS_RAW_CHUNKS | FLAG_ENCRYPTED | FLAG_HAS_FEC | FLAG_HAS_DEDUP) != 0 {
        // Неизвестные флаги означают формат, который мы не распакуем.
        return None;
    }
    let footer_offset = u64::from_le_bytes(t[16..24].try_into().ok()?);
    let footer_len = u64::from_le_bytes(t[24..32].try_into().ok()?);
    let data_end = u64::from_le_bytes(t[72..80].try_into().ok()?);
    if footer_offset.checked_add(footer_len)? != data_end {
        return None;
    }
    // Раунд 58 (69): злонамеренный трейлер не заставляет резервировать
    // произвольный объём — длина футера обязана быть в лимитах ещё до
    // любого чтения/выделения (иначе u64::MAX → паника/OOM).
    if !(20..=MAX_AURA_FOOTER_BYTES as u64).contains(&footer_len) {
        return None;
    }
    let total_orig = u64::from_le_bytes(t[32..40].try_into().ok()?);
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&t[40..72]);
    Some((footer_offset, footer_len, total_orig, hash, flags))
}

/// Прочитать трейлер с диска.
pub fn read_trailer_file(path: &Path) -> Option<(u64, u64, u64, [u8; 32], u32)> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len < TRAILER_SIZE as u64 {
        return None;
    }
    f.seek(SeekFrom::End(-(TRAILER_SIZE as i64))).ok()?;
    let mut buf = vec![0u8; TRAILER_SIZE];
    f.read_exact(&mut buf).ok()?;
    read_trailer(&buf)
}

/// Раунд 58 (64): режим защиты по 64-байтному заголовку шифрования
/// (футер запечатан, трейлер режима не несёт). None — не зашифрован.
pub fn read_crypto_mode(path: &Path) -> Option<CryptoMode> {
    let mut r = crate::volumes::AuraReader::open(path).ok()?;
    let mut hdr = [0u8; 64];
    r.read_at(0, &mut hdr).ok()?;
    CryptoParams::parse(&hdr).map(|p| p.mode)
}

/// Раунд 58 (50): записать uid архива (16 байт) в футер .aura.
/// Существующая секция uid заменяется (идемпотентно), остальные секции
/// (tombstones, crypto-envelope) переносятся как есть.
///
/// Запись — APPEND в конец файла (последнего тома для многотомника),
/// НЕ перезапись футера на месте: прежние футер+трейлер остаются целы,
/// новый трейлер — в самом хвосте. Обрыв/питание посреди записи
/// оставляет хвост невалидным, и `open_index` находит предыдущий
/// трейлер обратным сканом (backscan) — архив читается как до записи
/// uid. При ошибке записи в живом процессе файл обрезается обратно
/// до исходного EOF. Для многотомника прежняя реализация искала
/// локальный файл по ГЛОБАЛЬНОМУ смещению футера (писала не туда);
/// теперь смещение нового футера — глобальный EOF объединённого
/// представления, а запись идёт в физический хвост последнего тома.
pub fn set_archive_uid(
    path: &Path,
    uid: [u8; 16],
    secret: Option<&AuraSecret>,
) -> Result<(), String> {
    let (index, _old_footer_offset, _old_footer_len) = open_index_secret(path, secret)?;
    let mut sections: Vec<FooterSection> = index
        .sections
        .iter()
        // Раунд 66: смена uid меняет футер — подпись недействительна, не переносим.
        .filter(|s| s.kind != FOOTER_SEC_ARCHIVE_UID && s.kind != FOOTER_SEC_SIGNATURE)
        .cloned()
        .collect();
    sections.push(FooterSection {
        kind: FOOTER_SEC_ARCHIVE_UID,
        payload: uid.to_vec(),
    });
    let uid_key = index.crypto_key.as_ref();
    let (footer_plain, env_range) = build_footer(
        &index.files,
        &index.chunks,
        &index.tombstones,
        &sections,
        footer_write_version(uid_key),
    )?;
    let footer = finalize_footer(&footer_plain, &env_range, uid_key)?;
    append_footer_blob(path, &index, &footer)
}

/// Раунд 66: дописать готовый финализированный футер в хвост архива
/// (новый футер поверх старого трейлера; при ошибке записи — откат
/// обрезкой к прежнему EOF). Выделено из `set_archive_uid` для переиспользования
/// в `sign_aura`.
fn append_footer_blob(path: &Path, index: &AuraIndex, footer: &[u8]) -> Result<(), String> {
    let uid_key = index.crypto_key.as_ref();
    let hash: [u8; 32] = footer_mac(footer, uid_key);

    // Куда дописываем и какое глобальное смещение у нового футера:
    // - обычный файл: локальный EOF;
    // - настоящий многотомник: хвост ПОСЛЕДНЕГО тома, глобальный EOF =
    //   суммарная длина всех томов;
    // - самостоятельный архив с именем вида `x-2.aura` (трейлер целиком
    //   внутри этого файла): локальный EOF, как у обычного файла.
    let target = crate::volumes::resolve_archive_file(path)?;
    let local_eof = std::fs::metadata(&target)
        .map_err(|e| format!("Не удалось прочитать .aura для записи футера: {e}"))?
        .len();
    let global_eof = if crate::volumes::parse_volume_name(&target).is_some() {
        let standalone = read_trailer_file(&target)
            .is_some_and(|tr| tr.0.checked_add(tr.1).is_some_and(|end| end <= local_eof));
        if standalone {
            local_eof
        } else {
            let (vols, _) = crate::volumes::find_volumes(&target)?;
            if !vols.last().is_some_and(|(p, _)| p == &target) {
                return Err("футер: целевой файл не является последним томом".into());
            }
            vols.iter().map(|(_, l)| *l).sum()
        }
    } else {
        local_eof
    };
    let trailer = build_trailer(
        footer.len() as u64,
        global_eof,
        index.total_orig,
        &hash,
        index.flags,
        footer_write_version(uid_key),
    )?;

    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&target)
        .map_err(|e| format!("Не удалось открыть .aura для записи футера: {e}"))?;
    let appended = (|| -> Result<(), String> {
        f.seek(SeekFrom::End(0))
            .map_err(|e| format!("seek конца .aura: {e}"))?;
        f.write_all(footer)
            .map_err(|e| format!("запись футера .aura: {e}"))?;
        f.write_all(&trailer)
            .map_err(|e| format!("запись трейлера .aura: {e}"))?;
        f.sync_all().map_err(|e| format!("sync .aura: {e}"))
    })();
    if let Err(e) = appended {
        // Живой откат: обрезать всё дописанное — прежний трейлер снова
        // в хвосте файла байт-в-байт.
        let _ = f.set_len(local_eof);
        let _ = f.sync_all();
        return Err(e);
    }
    Ok(())
}

/// Раунд 66: подписать футер архива — detached CMS (секция kind=5) поверх
/// каноничных plaintext-байтов футера без секции подписи. Подпись делается
/// по plaintext ДО v6-шифрования футера, поэтому работает одинаково для
/// открытых и зашифрованных архивов (секрет нужен только чтобы прочитать
/// индекс и переписать футер). Переподпись заменяет прежнюю. Любое
/// последующее изменение футера (append/удаление/gc/смена uid) подпись
/// отбрасывает — она не переносится на новый футер.
pub fn sign_aura<S: crate::signer::Signer>(
    path: &Path,
    secret: Option<&AuraSecret>,
    signer: &S,
    alg: crate::signer::SignAlg,
) -> Result<(), String> {
    let (index, _old_footer_offset, _old_footer_len) = open_index_secret(path, secret)?;
    let key = index.crypto_key.as_ref();
    let mut sections: Vec<FooterSection> = index
        .sections
        .iter()
        .filter(|s| s.kind != FOOTER_SEC_SIGNATURE)
        .cloned()
        .collect();
    let (canonical, _) = build_footer(
        &index.files,
        &index.chunks,
        &index.tombstones,
        &sections,
        footer_write_version(key),
    )?;
    let cms = crate::signer::sign_detached_cms(signer, alg, &canonical)
        .map_err(|e| format!("Подпись футера .aura: {e}"))?;
    sections.push(FooterSection {
        kind: FOOTER_SEC_SIGNATURE,
        payload: cms,
    });
    let (footer_plain, env_range) = build_footer(
        &index.files,
        &index.chunks,
        &index.tombstones,
        &sections,
        footer_write_version(key),
    )?;
    let footer = finalize_footer(&footer_plain, &env_range, key)?;
    append_footer_blob(path, &index, &footer)
}

/// Раунд 66: проверить подпись футера. `Ok(None)` — подписи нет (архив не
/// подписан); `Ok(Some(cert_der))` — подпись валидна, возвращён DER
/// сертификата подписанта из CMS; `Err` — подпись есть, но не сходится
/// (подменён футер/подпись, чужой сертификат) либо не поддерживается
/// программно (ГОСТ — нужна верификация токеном `C_Verify`).
/// Цепочка доверия и сроки сертификата здесь НЕ проверяются.
pub fn verify_aura_signature(
    path: &Path,
    secret: Option<&AuraSecret>,
) -> Result<Option<Vec<u8>>, String> {
    let (index, _old_footer_offset, _old_footer_len) = open_index_secret(path, secret)?;
    let mut sigs = index
        .sections
        .iter()
        .filter(|s| s.kind == FOOTER_SEC_SIGNATURE);
    let Some(sig) = sigs.next() else {
        return Ok(None);
    };
    if sigs.next().is_some() {
        return Err("Подпись .aura: несколько секций подписи".into());
    }
    let key = index.crypto_key.as_ref();
    let sections: Vec<FooterSection> = index
        .sections
        .iter()
        .filter(|s| s.kind != FOOTER_SEC_SIGNATURE)
        .cloned()
        .collect();
    let (canonical, _) = build_footer(
        &index.files,
        &index.chunks,
        &index.tombstones,
        &sections,
        footer_write_version(key),
    )?;
    let cert = crate::signer::verify_detached_cms(&sig.payload, &canonical)
        .map_err(|e| format!("Проверка подписи .aura: {e}"))?;
    Ok(Some(cert))
}

/// Раунд 58 (50): прочитать uid архива (hex, 32 символа) из футера.
/// None — секции нет (старый архив) или payload не 16 байт.
/// Раунд 58 (64): читается БЕЗ проверки MAC — uid нужен ДО того, как
/// найден ключ (kem_secret_for ищет привязку по uid). Это только
/// подсказка для поиска привязки: подделка uid не даёт доступа —
/// реальную проверку ключа делает kem_key_opens (запечатанное чтение).
pub fn read_archive_uid(path: &Path) -> Option<String> {
    let arc_path = crate::volumes::resolve_archive_file(path).ok()?;
    let (footer_offset, footer_len, total_orig, _, flags) = read_trailer_file(&arc_path)?;
    // Раунд 58 (69): границы проверяются ДО выделения буфера: трейлер
    // может объявить футер в 16 ЭБ или за концом файла. Для многотомника
    // total_len() — суммарная длина, смещения в трейлере глобальные.
    let mut r = crate::volumes::AuraReader::open(&arc_path).ok()?;
    let total_len = r.total_len().ok()?;
    let footer_len = usize::try_from(footer_len).ok()?;
    let footer_end = footer_offset.checked_add(footer_len as u64)?;
    if !(20..=MAX_AURA_FOOTER_BYTES).contains(&footer_len) || footer_end > total_len {
        return None;
    }
    let mut footer = vec![0u8; footer_len];
    r.read_at(footer_offset, &mut footer).ok()?;
    // Аудит 2026-12-13 (В-2): v6 — тело футера зашифровано, но секция uid
    // (kind=3) остаётся открытым хвостом blob'а: подсказка привязки
    // по-прежнему читается без секрета (как и раньше, без проверки MAC).
    if trailer_version_at_tail(&arc_path) >= FOOTER_VERSION_ENCRYPTED {
        if footer.len() < FOOTER_V6_OVERHEAD {
            return None;
        }
        let tail_len = usize::try_from(u64::from_le_bytes(footer[0..8].try_into().ok()?)).ok()?;
        if tail_len > footer.len().saturating_sub(8 + 24 + 16) {
            return None;
        }
        let tail = &footer[footer.len() - tail_len..];
        let mut p = 0usize;
        while p + 5 <= tail.len() {
            let kind = tail[p];
            let len = u32::from_le_bytes(tail[p + 1..p + 5].try_into().ok()?) as usize;
            let Some(end) = p.checked_add(5).and_then(|s| s.checked_add(len)) else {
                return None;
            };
            if end > tail.len() {
                return None;
            }
            if kind == FOOTER_SEC_ARCHIVE_UID {
                let payload = &tail[p + 5..end];
                if payload.len() != 16 {
                    return None;
                }
                return Some(crate::vault::hex_bytes(payload));
            }
            p = end;
        }
        return None;
    }
    let index = parse_footer(&footer, total_orig, flags).ok()?;
    let s = index
        .sections
        .iter()
        .find(|s| s.kind == FOOTER_SEC_ARCHIVE_UID)?;
    if s.payload.len() != 16 {
        return None;
    }
    Some(crate::vault::hex_bytes(&s.payload))
}

/// Раунд 58 (52), аудит K-1: проверить, что ML-KEM-ключ ДЕЙСТВИТЕЛЬНО
/// открывает архив — декапсуляция конверта без расшифровки данных.
/// Перед записью привязки «архив → ключ» привязку нельзя верить
/// активному ключу: неверная привязка делает архив навсегда нераспаков
/// -ым из приложения (ключ привязки «побеждает» правильный).
pub fn kem_key_opens(path: &Path, sk: &crate::kem::MlKemSecretKey) -> bool {
    // Раунд 58 (64): запечатанное чтение — ключ и проверяет MAC футера
    let Ok((index, _, _)) = open_index_secret(path, Some(&AuraSecret::MlKem(sk.clone()))) else {
        return false;
    };
    let Some(p) = index.crypto else {
        return false;
    };
    if p.mode != CryptoMode::MlKem768 {
        return false;
    }
    let Some(env) = index.kem_envelope.as_ref() else {
        return false;
    };
    crate::kem::decap_envelope(sk, &p.salt, env).is_ok()
}

/// Раунд 58 (64): MAC футера. Без шифрования — безключевой BLAKE3
/// (целостность от случайной порчи). Зашифрованный архив — keyed BLAKE3
/// под ключом чанков: подмена футера (ссылок записей) без секрета
/// невозможна, пересчитать MAC нельзя (уязвимость из PoC
/// audit_integrity закрыта). Футер зашифрованного архива читается
/// ТОЛЬКО с секретом — архив запечатан.
fn footer_mac(footer: &[u8], key: Option<&AuraKey>) -> [u8; 32] {
    match key {
        Some(k) => {
            let key32: &[u8; 32] = k;
            let mut h = blake3::Hasher::new_keyed(key32);
            h.update(footer);
            h.finalize().into()
        }
        None => blake3::hash(footer).into(),
    }
}

/// Версия футера для НОВОЙ записи: зашифрованный архив — v6 (футер
/// шифруется), незашифрованный — v5 (старые версии приложения читают).
fn footer_write_version(key: Option<&AuraKey>) -> u32 {
    if key.is_some() {
        FOOTER_VERSION_ENCRYPTED
    } else {
        FOOTER_VERSION_PLAIN
    }
}

/// Ключ шифрования футера v6 — доменно отделён от ключа чанков.
fn footer_key_v6(chunk_key: &AuraKey) -> [u8; 32] {
    let key32: &[u8; 32] = chunk_key;
    blake3::derive_key(FOOTER_V6_KEY_CONTEXT, key32)
}

/// Аудит 2026-12-13 (В-2): финализировать собранный plaintext-футер перед
/// записью. Без ключа — как есть (v5). С ключом (v6): тело футера без
/// открытых секций (конверт ML-KEM kind=2 + uid kind=3, `plain_ranges`)
/// шифруется XChaCha20-Poly1305 под ключом, выведенным из ключа чанков;
/// открытые секции остаются хвостом: `[tail_len u64 LE][nonce 24][ct][tail]`.
/// MAC считается вызывающим по ГОТОВОМУ blob'у (encrypt-then-MAC).
fn finalize_footer(
    plain: &[u8],
    plain_ranges: &[(usize, usize)],
    key: Option<&AuraKey>,
) -> Result<Vec<u8>, String> {
    let Some(key) = key else {
        return Ok(plain.to_vec());
    };
    // Диапазоны возрастают и не пересекаются (порядок сборки build_footer);
    // всё вне их — шифруемое тело, сами диапазоны — открытый хвост.
    let mut body = Vec::with_capacity(plain.len());
    let mut tail: Vec<u8> = Vec::new();
    let mut cursor = 0usize;
    for &(start, end) in plain_ranges {
        if start < cursor || end > plain.len() || start > end {
            return Err("Внутренняя ошибка диапазонов секций футера".into());
        }
        body.extend_from_slice(&plain[cursor..start]);
        tail.extend_from_slice(&plain[start..end]);
        cursor = end;
    }
    body.extend_from_slice(&plain[cursor..]);
    let mut nonce = [0u8; 24];
    getrandom::getrandom(&mut nonce).map_err(|e| format!("getrandom (footer nonce): {e}"))?;
    let fkey = footer_key_v6(key);
    let ct = aead_seal(&fkey, &nonce, FOOTER_V6_AAD, &body)
        .map_err(|e| format!("шифрование футера .aura: {e}"))?;
    let mut out = Vec::with_capacity(FOOTER_V6_OVERHEAD + body.len() + tail.len());
    out.extend_from_slice(&(tail.len() as u64).to_le_bytes());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out.extend_from_slice(&tail);
    Ok(out)
}

/// Открыть индекс .aura. O(1): трейлер + футер, без сканирования данных.
/// Возвращает также (footer_offset, footer_len) ПРИНЯТОГО трейлера
/// (из хвоста файла или из backscan): append копирует этот footer/trailer
/// перед новыми данными и сохраняет crash-tail для уникальности nonce.
pub fn open_index(path: &Path) -> Result<(AuraIndex, u64, u64), String> {
    open_index_secret(path, None)
}

/// Раунд 58 (64): открыть индекс с секретом. Для зашифрованного архива
/// секрет ОБЯЗАТЕЛЕН (футер запечатан keyed-MAC: без секрета не читается).
pub fn open_index_secret(
    path: &Path,
    secret: Option<&AuraSecret>,
) -> Result<(AuraIndex, u64, u64), String> {
    // многотомник: трейлер/футер — в конце ПОСЛЕДНЕГО тома
    let arc_path = crate::volumes::resolve_archive_file(path)?;
    let Some(trailer) = read_trailer_file(&arc_path) else {
        // трейлера в хвосте нет (обрыв append) — сразу обратный скан
        return open_index_backscan(&arc_path, secret);
    };
    let trailer_version = trailer_version_at_tail(&arc_path);
    match open_index_trailer(path, trailer, trailer_version, secret) {
        Ok(index) => Ok((index, trailer.0, trailer.1)),
        Err(first_err) => {
            // этап 4: обрыв append оставляет после конца архива мусор
            // (частично дописанные чанки) — резервный трейлер находим
            // обратным сканом по хвосту файла
            match open_index_backscan(&arc_path, secret) {
                Ok((index, fo, fl)) => Ok((index, fo, fl)),
                Err(_) => Err(first_err),
            }
        }
    }
}

/// Версия трейлера в хвосте физического файла (последнего тома).
/// read_trailer_file уже подтвердил валидность — здесь только поле ver;
/// при нечитаемом хвосте — plain (backscan найдёт настоящий кандидат сам).
fn trailer_version_at_tail(path: &Path) -> u32 {
    use std::io::{Read as _, Seek, SeekFrom};
    let Ok(mut f) = File::open(path) else {
        return FOOTER_VERSION_PLAIN;
    };
    let Ok(len) = f.metadata().map(|m| m.len()) else {
        return FOOTER_VERSION_PLAIN;
    };
    if len < TRAILER_SIZE as u64 || f.seek(SeekFrom::End(-(TRAILER_SIZE as i64))).is_err() {
        return FOOTER_VERSION_PLAIN;
    }
    let mut t = [0u8; TRAILER_SIZE];
    if f.read_exact(&mut t).is_err() {
        return FOOTER_VERSION_PLAIN;
    }
    let ver = u32::from_le_bytes(t[8..12].try_into().unwrap_or([0; 4]));
    if (FOOTER_VERSION_PLAIN..=VERSION).contains(&ver) {
        ver
    } else {
        FOOTER_VERSION_PLAIN
    }
}

/// Аудит 2026-12-13 (В-2): открыть зашифрованный футер v6. Blob:
/// `[env_len u64 LE][nonce 24][ct][env_section]`. Ключ чанков добывается
/// ДО разбора футера: парольный режим — Argon2 напрямую; ML-KEM — декапсуляция
/// из открытого конверта в хвосте. MAC — по всему blob'у (как писал
/// финализатор). Тело расшифровывается под доменно отделённым ключом;
/// конверт приклеивается обратно в конец plaintext'а для parse_footer.
fn open_encrypted_v6_footer(
    blob: &[u8],
    params: &CryptoParams,
    secret: Option<&AuraSecret>,
    total_orig: u64,
    trailer_flags: u32,
    footer_hash: &[u8; 32],
) -> Result<AuraIndex, String> {
    const DAMAGED: &str = "Повреждённый или подменённый индекс .aura (контрольная сумма)";
    if blob.len() < FOOTER_V6_OVERHEAD {
        return Err(DAMAGED.into());
    }
    let env_len = usize::try_from(u64::from_le_bytes(
        blob[0..8].try_into().map_err(|_| DAMAGED.to_string())?,
    ))
    .map_err(|_| DAMAGED.to_string())?;
    if env_len > blob.len().saturating_sub(8 + 24 + 16) {
        return Err(DAMAGED.into());
    }
    let ct_end = blob.len() - env_len;
    let nonce: &[u8; 24] = blob[8..32].try_into().map_err(|_| DAMAGED.to_string())?;
    // Открытый хвост — TLV-секции подряд: конверт ML-KEM (kind=2) и uid
    // (kind=3) в любом порядке. Ищем конверт сканом с проверкой границ.
    let tail = &blob[ct_end..];
    let envelope_payload: Option<&[u8]> = {
        let mut p = 0usize;
        let mut found = None;
        while p + 5 <= tail.len() {
            let kind = tail[p];
            let len = u32::from_le_bytes(tail[p + 1..p + 5].try_into().unwrap_or([0; 4])) as usize;
            let Some(end) = p.checked_add(5).and_then(|s| s.checked_add(len)) else {
                break;
            };
            if end > tail.len() {
                break;
            }
            if kind == FOOTER_SEC_CRYPTO_ENVELOPE {
                found = Some(&tail[p + 5..end]);
                break;
            }
            p = end;
        }
        found
    };
    // Ключ чанков до разбора футера (ошибки — как в chunk_crypto_ctx:
    // «Архив запечатан: …» — неверный секрет неотличим от отсутствия).
    let key: AuraKey = match params.mode {
        CryptoMode::Argon2 => {
            let pw = password_of(
                secret
                    .ok_or("Требуется пароль")
                    .map_err(|e| format!("Архив запечатан: {e}"))?,
            )
            .map_err(|e| format!("Архив запечатан: {e}"))?;
            derive_key(pw, params).map_err(|e| format!("Архив запечатан: {e}"))?
        }
        CryptoMode::MlKem768 => {
            let sk = kem_of(
                secret
                    .ok_or("Требуется ML-KEM-ключ")
                    .map_err(|e| format!("Архив запечатан: {e}"))?,
            )
            .map_err(|e| format!("Архив запечатан: {e}"))?;
            let Some(payload) = envelope_payload else {
                return Err("Архив запечатан: В архиве нет конверта ML-KEM".into());
            };
            crate::kem::decap_envelope(sk, &params.salt, payload)
                .map_err(|e| format!("Архив запечатан: {e}"))?
        }
    };
    if !bool::from(subtle::ConstantTimeEq::ct_eq(
        &footer_mac(blob, Some(&key))[..],
        &footer_hash[..],
    )) {
        return Err(DAMAGED.into());
    }
    let fkey = footer_key_v6(&key);
    let body = aead_open(&fkey, nonce, FOOTER_V6_AAD, &blob[32..ct_end])?;
    let mut plain = body;
    plain.extend_from_slice(tail);
    let mut index = parse_footer(&plain, total_orig, trailer_flags)?;
    index.flags = trailer_flags;
    index.crypto = Some(params.clone());
    index.data_offset = CRYPTO_HDR_SIZE;
    index.crypto_key = Some(key);
    Ok(index)
}

/// Открыть индекс по конкретному (footer_offset, footer_len, total_orig,
/// hash, flags) — из последнего трейлера или из резервной копии (backscan).
fn open_index_trailer(
    path: &Path,
    (footer_offset, footer_len, total_orig, footer_hash, trailer_flags): (
        u64,
        u64,
        u64,
        [u8; 32],
        u32,
    ),
    trailer_version: u32,
    secret: Option<&AuraSecret>,
) -> Result<AuraIndex, String> {
    // checked_add: переполнение u64 не обходит проверку; footер обязан
    // целиком лежать в файле и иметь ненулевую длину (для многотомника
    // смещения глобальные — читаем через AuraReader)
    let mut r = crate::volumes::AuraReader::open(path)?;
    let file_len = r.total_len()?;
    let footer_end = footer_offset.checked_add(footer_len);
    if footer_end.is_none_or(|end| end > file_len)
        || footer_len == 0
        || footer_len > MAX_AURA_FOOTER_BYTES as u64
    {
        return Err("Повреждённый индекс .aura (выходит за файл или превышает лимит)".into());
    }
    let footer_len = usize::try_from(footer_len)
        .map_err(|_| "Повреждённый индекс .aura (размер футера вне адресного пространства)")?;
    let mut footer = Vec::new();
    footer
        .try_reserve_exact(footer_len)
        .map_err(|_| "Не удалось выделить футер .aura")?;
    footer.resize(footer_len, 0);
    r.read_at(footer_offset, &mut footer)?;
    // Раунд 58 (64): зашифрованный архив — keyed-MAC футера под ключом
    // чанков: подмена футера без секрета невозможна (PoC
    // audit_integrity закрыт). Незашифрованный — безключевой BLAKE3
    // ДО разбора (порченый футер даёт честную ошибку контрольной
    // суммы, а не ошибки парсера).
    // Аудит 2026-12-13 (В-1): режим шифрования определяется НЕ флагом
    // трейлера (он не аутентифицирован — снятие флага было downgrade-ом
    // зашифрованного архива в «обычный»), а криптомагикой заголовка в
    // начале файла. Флаг и заголовок обязаны совпадать — иначе fail-closed.
    let mut hdr = [0u8; 64];
    r.read_at(0, &mut hdr)?;
    let hdr_params = CryptoParams::parse(&hdr);
    let flag_encrypted = trailer_flags & FLAG_ENCRYPTED != 0;
    let crypto = match (flag_encrypted, &hdr_params) {
        (true, Some(p)) => Some(p.clone()),
        (false, None) => {
            if secret.is_some() {
                return Err("Архив не зашифрован — пароль/ключ не применяются".into());
            }
            None
        }
        (true, None) => {
            return Err("Повреждённый индекс .aura (заголовок шифрования)".into());
        }
        (false, Some(_)) => {
            return Err(
                "Повреждённый индекс .aura (заголовок шифрования без флага в трейлере)".into(),
            );
        }
    };
    // Аудит 2026-12-13 (В-2): v6 — футер зашифрован; ключ добывается до
    // разбора, MAC — по blob'у, тело расшифровывается (см. helper выше).
    if let Some(params) = &crypto {
        if trailer_version >= FOOTER_VERSION_ENCRYPTED {
            return open_encrypted_v6_footer(
                &footer,
                params,
                secret,
                total_orig,
                trailer_flags,
                &footer_hash,
            );
        }
    }
    let (mac_key, index) = match &crypto {
        Some(params) => {
            // ключ чанков нужен ДО проверки MAC: конверт ML-KEM — секция
            // футера, разбор футера panic-safe (предпроверка длин)
            let mut index = parse_footer(&footer, total_orig, trailer_flags)?;
            index.flags = trailer_flags;
            index.crypto = Some(params.clone());
            index.data_offset = CRYPTO_HDR_SIZE;
            let ctx =
                chunk_crypto_ctx(&index, secret).map_err(|e| format!("Архив запечатан: {e}"))?;
            let Some((key, _base)) = ctx else {
                return Err("Повреждённый индекс .aura (шифрование)".into());
            };
            index.crypto_key = Some(key.clone());
            (Some(key), index)
        }
        None => {
            if !bool::from(subtle::ConstantTimeEq::ct_eq(
                &footer_mac(&footer, None)[..],
                &footer_hash[..],
            )) {
                return Err("Повреждённый или подменённый индекс .aura (контрольная сумма)".into());
            }
            let mut index = parse_footer(&footer, total_orig, trailer_flags)?;
            index.flags = trailer_flags;
            (None, index)
        }
    };

    if crypto.is_some()
        && !bool::from(subtle::ConstantTimeEq::ct_eq(
            &footer_mac(&footer, mac_key.as_ref())[..],
            &footer_hash[..],
        ))
    {
        return Err("Повреждённый или подменённый индекс .aura (контрольная сумма)".into());
    }
    Ok(index)
}

/// Обратный скан хвоста файла в поисках валидного трейлера (этап 4:
/// восстановление после обрыва append). Ищем магию трейлера по всему
/// хвосту (обрыв мог случиться на произвольной длине чанка); валидность
/// кандидата подтверждается hash-ем футера.
fn open_index_backscan(
    path: &Path,
    secret: Option<&AuraSecret>,
) -> Result<(AuraIndex, u64, u64), String> {
    const TAIL_MAX: u64 = 128 * 1024 * 1024;
    const SCAN_BYTES: usize = 1024 * 1024;
    let file_len = std::fs::metadata(path)
        .map(|m| m.len())
        .map_err(|e| e.to_string())?;
    if file_len < TRAILER_SIZE as u64 {
        return Err("Не найден трейлер .aura".into());
    }

    // Читаем хвост окнами, а не единой 128-МиБ аллокацией. Проверяются только
    // границы полных трейлеров; 95 байт следующего окна нужны для стыка.
    let tail_start = file_len.saturating_sub(TAIL_MAX);
    let last_start = file_len - TRAILER_SIZE as u64;
    let max_scan_len = SCAN_BYTES + TRAILER_SIZE - 1;
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(max_scan_len)
        .map_err(|_| "Не удалось выделить буфер обратного сканирования .aura")?;
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    use std::io::{Read, Seek, SeekFrom};
    let mut candidate_end = last_start + 1;
    let mut attempts = 0usize;
    let mut footer_budget = MAX_BACKSCAN_FOOTER_BYTES as u64;

    while candidate_end > tail_start {
        let candidate_start = candidate_end
            .saturating_sub(SCAN_BYTES as u64)
            .max(tail_start);
        let candidate_count = usize::try_from(candidate_end - candidate_start)
            .map_err(|_| "Размер окна обратного сканирования вне адресного пространства")?;
        let read_end = (candidate_end - 1)
            .checked_add(TRAILER_SIZE as u64)
            .ok_or("Граница обратного сканирования переполнена")?;
        let read_len = usize::try_from(read_end - candidate_start)
            .map_err(|_| "Размер окна обратного сканирования вне адресного пространства")?;
        buffer.resize(read_len, 0);
        f.seek(SeekFrom::Start(candidate_start))
            .map_err(|e| e.to_string())?;
        f.read_exact(&mut buffer).map_err(|e| e.to_string())?;

        for local in (0..candidate_count).rev() {
            if &buffer[local..local + MAGIC.len()] != MAGIC {
                continue;
            }
            let t = &buffer[local..local + TRAILER_SIZE];
            let Some((fo, fl, tot, hash, flags)) = read_trailer(t) else {
                continue;
            };
            let trailer_pos = candidate_start + local as u64;
            let footer_end = fo.checked_add(fl);
            if fl < 20
                || fl > MAX_AURA_FOOTER_BYTES as u64
                || footer_end.is_none_or(|end| end > trailer_pos)
                || fl > footer_budget
            {
                continue;
            }
            if attempts >= MAX_BACKSCAN_CANDIDATES {
                return Err("Превышен лимит кандидатов трейлера .aura".into());
            }
            attempts += 1;
            footer_budget -= fl;
            let cand_version = u32::from_le_bytes(t[8..12].try_into().unwrap_or([0; 4]));
            if let Ok(mut idx) =
                open_index_trailer(path, (fo, fl, tot, hash, flags), cand_version, secret)
            {
                // Аудит 2026-12-13 (В-3): диагностика восстановления —
                // UI показывает предупреждение (обрезка хвоста не должна
                // выглядеть как обычный успех).
                idx.recovered_trailer = true;
                // (fo, fl) — принятый трейлер; append сохранит tail и
                // запишет этот индекс новой резервной копией.
                return Ok((idx, fo, fl));
            }
        }
        candidate_end = candidate_start;
    }
    Err("Не найден трейлер .aura".into())
}

fn decode_index_name(bytes: &[u8]) -> Result<String, String> {
    if let Ok(valid) = std::str::from_utf8(bytes) {
        let mut name = String::new();
        name.try_reserve_exact(valid.len())
            .map_err(|_| "Не удалось выделить имя файла .aura")?;
        name.push_str(valid);
        return Ok(name);
    }
    let max_len = bytes
        .len()
        .checked_mul(3)
        .ok_or("Имя записи .aura переполнено")?;
    let mut name = String::new();
    name.try_reserve_exact(max_len)
        .map_err(|_| "Не удалось выделить имя файла .aura")?;
    let mut remaining = bytes;
    while !remaining.is_empty() {
        match std::str::from_utf8(remaining) {
            Ok(valid) => {
                name.push_str(valid);
                break;
            }
            Err(error) => {
                let valid_len = error.valid_up_to();
                let valid = std::str::from_utf8(&remaining[..valid_len])
                    .map_err(|_| "Повреждённое UTF-8-имя .aura")?;
                name.push_str(valid);
                if let Some(invalid_len) = error.error_len() {
                    name.push('\u{fffd}');
                    remaining = &remaining[valid_len + invalid_len.max(1)..];
                } else {
                    name.push('\u{fffd}');
                    break;
                }
            }
        }
    }
    Ok(name)
}

fn parse_footer(footer: &[u8], total_orig: u64, flags: u32) -> Result<AuraIndex, String> {
    let mut p = 0usize;
    if footer.len() > MAX_AURA_FOOTER_BYTES {
        return Err("Футер .aura превышает лимит".into());
    }
    if footer.len() < 20 || &footer[..8] != MAGIC_INDEX {
        return Err("Повреждённый индекс .aura".into());
    }
    p += 8;
    // --- чтение с контролем границ: read_* паникуют на обрезанном футере,
    // поэтому любые счётчики проверяются до выделения, срезы — до чтения.
    macro_rules! need {
        ($n:expr) => {
            if p.checked_add($n).is_none_or(|end| end > footer.len()) {
                return Err("Повреждённый индекс .aura".into());
            }
        };
    }
    need!(4);
    let ver = read_u32(footer, &mut p);
    if !(MIN_SUPPORTED_VERSION..=VERSION).contains(&ver) {
        // Раунд 58 (26): легаси .aura v1/v2/v3 срезаны; v4 — без секций.
        return Err(format!("Неподдерживаемая версия .aura: {ver}"));
    }
    need!(8);
    let file_count_u64 = read_u64(footer, &mut p);
    let file_count = usize::try_from(file_count_u64)
        .map_err(|_| "Число файлов .aura вне адресного пространства")?;
    if file_count > MAX_AURA_FILES || file_count > footer.len() / 23 {
        return Err("Число файлов .aura превышает лимит".into());
    }
    let mut files = Vec::new();
    files
        .try_reserve_exact(file_count)
        .map_err(|_| "Не удалось выделить индекс файлов .aura")?;
    let mut name_bytes_total = 0usize;
    let mut ref_count_total = 0usize;
    for _ in 0..file_count {
        need!(2);
        let nlen = read_u16(footer, &mut p) as usize;
        need!(nlen + 8 + 1 + 8 + 4);
        name_bytes_total = name_bytes_total
            .checked_add(nlen)
            .filter(|&len| len <= MAX_AURA_NAME_BYTES)
            .ok_or("Имена файлов .aura превышают лимит")?;
        let name = decode_index_name(&footer[p..p + nlen])?;
        if name.is_empty() {
            return Err("Повреждённый индекс .aura (пустое имя)".into());
        }
        p += nlen;
        let mtime = read_u64(footer, &mut p);
        let entry_flags = read_u8(footer, &mut p);
        if entry_flags & !0b11 != 0 {
            return Err("Повреждённый индекс .aura (флаги записи)".into());
        }
        let is_dir = entry_flags & 1 != 0;
        let precomp_png = entry_flags & 2 != 0;
        let size = read_u64(footer, &mut p);
        if precomp_png && (is_dir || size == 0 || size > crate::png::PRECOMP_MAX) {
            return Err("Повреждённый индекс .aura (precomp-PNG размер)".into());
        }
        let rcount = usize::try_from(read_u32(footer, &mut p))
            .map_err(|_| "Число ссылок .aura вне адресного пространства")?;
        if is_dir && (size != 0 || rcount != 0) {
            return Err("Повреждённый индекс .aura (данные каталога)".into());
        }
        ref_count_total = ref_count_total
            .checked_add(rcount)
            .filter(|&count| count <= MAX_AURA_REFS)
            .ok_or("Число ссылок .aura превышает лимит")?;
        let refs_bytes = rcount
            .checked_mul(16)
            .ok_or("Размер ссылок .aura переполнен")?;
        need!(refs_bytes);
        let mut refs = Vec::new();
        refs.try_reserve_exact(rcount)
            .map_err(|_| "Не удалось выделить ссылки .aura")?;
        for _ in 0..rcount {
            let chunk = read_u32(footer, &mut p);
            let offset = read_u64(footer, &mut p);
            let len = read_u32(footer, &mut p);
            if len == 0 {
                return Err("Повреждённый индекс .aura (пустая ссылка)".into());
            }
            refs.push(ChunkRef { chunk, offset, len });
        }
        if !precomp_png {
            let referenced_len = refs
                .iter()
                .try_fold(0u64, |total, reference| {
                    total.checked_add(u64::from(reference.len))
                })
                .ok_or("Размер ссылок файла .aura переполнен")?;
            if referenced_len != size {
                return Err("Повреждённый индекс .aura (размер файла и ссылки)".into());
            }
        }
        files.push(AuraFileRef {
            name,
            is_dir,
            precomp_png,
            size,
            mtime_ft: (mtime != 0).then_some(mtime),
            refs,
        });
    }
    need!(4);
    let chunk_count = usize::try_from(read_u32(footer, &mut p))
        .map_err(|_| "Число чанков .aura вне адресного пространства")?;
    if chunk_count > MAX_AURA_CHUNKS {
        return Err("Число чанков .aura превышает лимит".into());
    }
    let has_explicit_offsets = true;
    let chunk_record_bytes = 69usize;
    if chunk_count > footer.len().saturating_sub(p) / chunk_record_bytes {
        return Err("Число чанков .aura превышает размер футера".into());
    }
    let mut chunks = Vec::new();
    chunks
        .try_reserve_exact(chunk_count)
        .map_err(|_| "Не удалось выделить индекс чанков .aura")?;
    let mut chunk_offsets: Vec<u64> = Vec::new();
    chunk_offsets
        .try_reserve_exact(chunk_count)
        .map_err(|_| "Не удалось выделить смещения чанков .aura")?;
    let mut nonce_indices = Vec::new();
    if flags & FLAG_ENCRYPTED != 0 {
        nonce_indices
            .try_reserve_exact(chunk_count)
            .map_err(|_| "Не удалось выделить таблицу nonce .aura")?;
    }
    for _ in 0..chunk_count {
        need!(8 + 4 + 32);
        let comp_len = read_u64(footer, &mut p);
        let orig_len = read_u32(footer, &mut p);
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&footer[p..p + 32]);
        p += 32;
        let offset = {
            need!(8);
            read_u64(footer, &mut p)
        };
        chunk_offsets.push(offset);
        let fec_offset = {
            need!(8);
            read_u64(footer, &mut p)
        };
        let codec = {
            need!(1);
            read_u8(footer, &mut p)
        };
        if !packed_codec_is_supported(codec) {
            return Err("Повреждённый индекс .aura (неподдерживаемый кодек/фильтр)".into());
        }
        let nonce_index = {
            need!(8);
            let nonce_index = read_u64(footer, &mut p);
            if flags & FLAG_ENCRYPTED != 0 {
                nonce_indices.push(nonce_index);
            }
            Some(nonce_index)
        };
        let max_orig_len = (if flags & FLAG_HAS_DEDUP != 0 {
            MAX_DEDUP_CHUNK
        } else {
            CHUNK_TARGET
        }) as u64;
        let max_comp_len = (orig_len as u64)
            .checked_add(if flags & FLAG_ENCRYPTED != 0 {
                AEAD_TAG_BYTES
            } else {
                0
            })
            .ok_or("Повреждённый индекс .aura (размер чанка)")?;
        if orig_len == 0
            || orig_len as u64 > max_orig_len
            || comp_len == 0
            || comp_len > max_comp_len
        {
            return Err("Повреждённый индекс .aura (размер чанка)".into());
        }
        chunks.push(AuraChunkInfo {
            comp_len,
            orig_len,
            hash,
            offset,
            fec_offset,
            codec,
            nonce_index,
        });
    }
    nonce_indices.sort_unstable();
    if nonce_indices.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("Повреждённый индекс .aura (повтор nonce)".into());
    }
    need!(8);
    let footer_total_orig = read_u64(footer, &mut p);
    if footer_total_orig != total_orig {
        return Err("Повреждённый индекс .aura (длина/общий размер футера)".into());
    }
    // --- v5: TLV-секции в конце футера (u8 kind, u32 len, payload).
    // Tombstones (kind 1) интерпретируются здесь; остальные (в т.ч.
    // crypto-envelope под ML-KEM) хранятся как есть и переносятся при append.
    let mut tombstones: Vec<String> = Vec::new();
    let mut sections: Vec<FooterSection> = Vec::new();
    while p < footer.len() {
        if sections.len() >= MAX_AURA_SECTIONS {
            return Err("Слишком много секций футера .aura".into());
        }
        need!(5);
        let kind = read_u8(footer, &mut p);
        let slen = usize::try_from(read_u32(footer, &mut p))
            .map_err(|_| "Слишком большая секция футера .aura")?;
        if slen > MAX_AURA_SECTION_BYTES {
            return Err("Слишком большая секция футера .aura".into());
        }
        need!(slen);
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(slen)
            .map_err(|_| "Не удалось выделить секцию футера .aura")?;
        payload.extend_from_slice(&footer[p..p + slen]);
        p += slen;
        if kind == FOOTER_SEC_TOMBSTONES {
            // u32 count + (u16 len + имя)*; имена — как в индексе
            if payload.len() < 4 {
                return Err("Повреждённая секция tombstones .aura".into());
            }
            let cnt = usize::try_from(u32::from_le_bytes(
                payload[..4]
                    .try_into()
                    .map_err(|_| "Повреждённая секция tombstones .aura")?,
            ))
            .map_err(|_| "Слишком много tombstones .aura")?;
            if cnt > MAX_AURA_TOMBSTONES {
                return Err("Слишком много tombstones .aura".into());
            }
            let mut q = 4usize;
            let mut name_bytes = 0usize;
            for _ in 0..cnt {
                if q.checked_add(2).is_none_or(|end| end > payload.len()) {
                    return Err("Повреждённая секция tombstones .aura".into());
                }
                let nl = u16::from_le_bytes(
                    payload[q..q + 2]
                        .try_into()
                        .map_err(|_| "Повреждённая секция tombstones .aura")?,
                ) as usize;
                q += 2;
                if q.checked_add(nl).is_none_or(|end| end > payload.len()) {
                    return Err("Повреждённая секция tombstones .aura".into());
                }
                let name = decode_index_name(&payload[q..q + nl])?;
                q += nl;
                if name.is_empty() {
                    return Err("Повреждённая секция tombstones .aura (пустое имя)".into());
                }
                name_bytes = name_bytes
                    .checked_add(nl)
                    .filter(|&len| len <= MAX_AURA_NAME_BYTES)
                    .ok_or("Имена tombstones .aura превышают лимит")?;
                tombstones.push(name);
            }
            if q != payload.len() {
                return Err("Повреждённая секция tombstones .aura (хвост)".into());
            }
        } else {
            if kind == FOOTER_SEC_CRYPTO_ENVELOPE {
                // первичная валидация конверта: записи фиксированной длины
                envelope_first_entry(&payload)?;
            }
            sections.push(FooterSection { kind, payload });
        }
    }
    let kem_envelope = sections
        .iter()
        .find(|s| s.kind == FOOTER_SEC_CRYPTO_ENVELOPE)
        .map(|s| s.payload.clone());
    tombstones.sort_unstable();
    tombstones.dedup();
    // Применение tombstones: записи с такими именами вычеркиваются из
    // индекса — list/extract/totals их уже не видят (чанки остаются,
    // дедуп против них продолжает работать). Сумма sizes проверена ДО
    // вычеркивания, поэтому трейлер остаётся согласован с футером.
    if !tombstones.is_empty() {
        let set: std::collections::HashSet<&String> = tombstones.iter().collect();
        files.retain(|f| !set.contains(&f.name));
    }
    // --- валидация ссылок: ChunkRef не должен выходить за чанк (иначе
    // извлечение паникует на срезах или тихо пишет чужие байты);
    // все сложения — checked, переполнение u64 не обходит валидацию
    let mut prev_chunk: u32 = 0;
    let mut first = true;
    // этап 6: дедуп — ссылки на чанк-стор в произвольном порядке
    let monotonic = flags & FLAG_HAS_DEDUP == 0;
    for f in &files {
        for r in &f.refs {
            let Some(c) = chunks.get(r.chunk as usize) else {
                return Err("Повреждённый индекс .aura (ссылка на чанк)".into());
            };
            // ссылки монотонны по всему архиву (чанки заполняются в порядке
            // файлов) — иначе потребитель пишет данные из неверного чанка
            if monotonic {
                if first {
                    first = false;
                } else if r.chunk < prev_chunk {
                    return Err("Повреждённый индекс .aura (порядок чанков)".into());
                }
                prev_chunk = r.chunk;
            }
            if r.offset
                .checked_add(r.len as u64)
                .is_none_or(|hi| hi > c.orig_len as u64)
            {
                return Err("Повреждённый индекс .aura (границы записи)".into());
            }
        }
    }
    // --- сумма размеров файлов должна совпадать с трейлером (без overflow)
    let sum = files
        .iter()
        .filter(|f| !f.is_dir)
        .try_fold(0u64, |acc, f| acc.checked_add(f.size));
    if sum != Some(total_orig) {
        return Err("Повреждённый индекс .aura (размеры)".into());
    }
    Ok(AuraIndex {
        files,
        chunks,
        tombstones,
        sections,
        kem_envelope,
        // v1: смещения вычисляются накопительно (prepare_chunks); v2: явные
        chunk_offsets: if has_explicit_offsets {
            chunk_offsets
        } else {
            Vec::new()
        },
        flags: 0,
        data_offset: 0,
        total_orig,
        crypto: None,
        crypto_key: None,
        recovered_trailer: false,
        footer_version: ver,
    })
}

fn read_u8(b: &[u8], p: &mut usize) -> u8 {
    let v = b[*p];
    *p += 1;
    v
}

// ---------------------------------------------------------------------
// Сжатие
// ---------------------------------------------------------------------

fn zstd_level(user_level: u32) -> i32 {
    // 1..22 — уровень zstd напрямую (20–22 = ultra; окно задаётся явно,
    // по размеру чанка — это заменяет флаг --ultra); 0 — чанки без сжатия
    user_level.clamp(1, 22) as i32
}

// --- мультикодек (v3): zstd + LZMA2, лучший на чанк ----------------

/// Метод сжатия архива: Авто (best-of zstd+LZMA2 на чанк) / только zstd /
/// только LZMA2 (для не-.aura форматов игнорируется).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CompressMethod {
    /// Собственный кодек HYBR (aura-codec): Split-LZ, BCJ2, уровни 1–9
    /// (пользовательские 1..=22 мапятся линейно). Движок .aura по умолчанию.
    #[default]
    Hybr,
    /// Best-of: каждый чанк сжимается zstd и LZMA2, берётся меньший.
    Auto,
    /// Только zstd (быстро).
    Zstd,
    /// Только LZMA2 (максимальный ratio, медленно).
    Lzma2,
}

impl CompressMethod {
    pub fn from_label(s: &str) -> Option<Self> {
        match s {
            "hybr" | "aura" => Some(Self::Hybr),
            "auto" => Some(Self::Auto),
            "zstd" => Some(Self::Zstd),
            "lzma2" => Some(Self::Lzma2),
            _ => None,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Hybr => "hybr",
            Self::Auto => "auto",
            Self::Zstd => "zstd",
            Self::Lzma2 => "lzma2",
        }
    }
}

/// Кодек чанка: zstd.
pub const CODEC_ZSTD: u8 = 0;
/// Кодек чанка: LZMA2 (lzma-rust2, сырой поток LZMA2 без xz-контейнера).
pub const CODEC_LZMA2: u8 = 1;
/// Кодек чанка: HYBR (собственный кодек aura-codec: контейнер блока
/// HYBR v2 с Split-LZ/BCJ2/rANS и внутренним BLAKE3; этап 07).
pub const CODEC_HYBR: u8 = 2;

/// Фильтр чанка (старшие биты codec-байта футера): нет.
pub const FILTER_NONE: u8 = 0;
/// Фильтр чанка: BCJ x86 — call/jmp (E8/E9) переводятся из относительных
/// адресов в абсолютные до сжатия (типичный выигрыш на exe/dll — 5–15%).
pub const FILTER_BCJ_X86: u8 = 1;
/// Фильтры чанка (S3-2): дельта со сдвигом 1..4 байта на сэмпл —
/// несжатый PCM/WAV: старший байт сэмпла меняется медленно, дельта
/// делает его почти константным (типичный выигрыш на аудио — 20–40%).
pub const FILTER_DELTA1: u8 = 2;
pub const FILTER_DELTA2: u8 = 3;
pub const FILTER_DELTA3: u8 = 4;
pub const FILTER_DELTA4: u8 = 5;

fn delta_filter_id(stride: usize) -> u8 {
    FILTER_DELTA1 + (stride as u8 - 1)
}

/// codec-байт чанка: младший нибл — кодек, старший — фильтр.
fn pack_codec(codec: u8, filter: u8) -> u8 {
    (filter << 4) | (codec & 0x0F)
}
fn codec_of(packed: u8) -> u8 {
    packed & 0x0F
}
fn filter_of(packed: u8) -> u8 {
    packed >> 4
}

fn packed_codec_is_supported(packed: u8) -> bool {
    matches!(codec_of(packed), CODEC_ZSTD | CODEC_LZMA2 | CODEC_HYBR)
        && matches!(
            filter_of(packed),
            FILTER_NONE | FILTER_BCJ_X86 | FILTER_DELTA1..=FILTER_DELTA4
        )
}

/// Конфиг кодеков для упаковки: zstd-уровень, словарь LZMA2 и метод.
#[derive(Debug, Clone, Copy)]
struct CodecCfg {
    zstd: Option<i32>,
    /// Some(dict) — LZMA2 участвует в выборе кодека.
    lzma_dict: Option<u32>,
    /// Верхняя граница окна zstd (dedup-чанки ≤ 4 МиБ — 23; solid ≤ 32 МиБ — 27).
    wlog_max: u32,
    method: CompressMethod,
    /// Уровень HYBR 1..=9 (None — уровень 0 или не HYBR).
    hybr_level: Option<u32>,
}

/// Конфиг кодеков по пользовательскому уровню и методу.
/// 1–6 — чистый zstd (быстро); 7+ — LZMA2 участвует (по методу);
/// 12+ — словарь LZMA2 64 МиБ (BT4 ≈ 11× словаря на поток).
fn codec_cfg_for(level: u32, method: CompressMethod) -> CodecCfg {
    let zstd = if level == 0 {
        None
    } else {
        match method {
            CompressMethod::Lzma2 => None,
            _ => Some(zstd_level(level)),
        }
    };
    let lzma_dict = match method {
        CompressMethod::Zstd => None,
        _ => lzma2_dict_for(level),
    };
    // пользовательский уровень .aura 1..=22 → профиль HYBR 1..=9.
    // Раунд 58 (26): явная таблица вместо формулы — калибровка уровней
    // отдельная от интерпретации индекса (user_level_to_hybr).
    let hybr_level = user_level_to_hybr(level);
    CodecCfg {
        zstd,
        lzma_dict,
        wlog_max: 27,
        method,
        hybr_level,
    }
}

/// Раунд 58 (26): пользовательский уровень .aura 1..=22 → профиль HYBR.
/// Явная таблица (вместо формулы `((level-1)*8/21+1)`); совпадает с прежним
/// распределением: L1–L4 → 1, L5–L8 → 2, L9–L12 → 3, L13–L16 → 4,
/// L17 → 5, L18 → 6, L19 → 7, L20 → 8, L21–L22 → 9.
pub fn user_level_to_hybr(level: u32) -> Option<u32> {
    if level == 0 {
        return None;
    }
    const HYBR_LEVEL_TABLE: [u32; 22] = [
        1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 6, 7, 8, 9, 9,
    ];
    Some(HYBR_LEVEL_TABLE[(level as usize - 1).min(21)])
}

/// Словарь LZMA2 по пользовательскому уровню.
fn lzma2_dict_for(level: u32) -> Option<u32> {
    match level {
        0..=6 => None,
        7..=11 => Some(32 * 1024 * 1024),
        12..=u32::MAX => Some(64 * 1024 * 1024),
    }
}

/// LZMA2-сжатие блоба (single-threaded, BT4, nice_len 273 — стиль xz -9e).
/// None — кодер не смог (маловероятно).
fn lzma2_compress(data: &[u8], dict_size: u32) -> Option<Vec<u8>> {
    use lzma_rust2::{EncodeMode, Lzma2Options, Lzma2Writer, LzmaOptions, MfType};
    use std::io::Write as _;
    let opt = LzmaOptions::new(
        dict_size,
        3, // lc
        0, // lp
        2, // pb
        EncodeMode::Normal,
        LzmaOptions::NICE_LEN_MAX,
        MfType::Bt4,
        0,
    );
    let opts = Lzma2Options {
        lzma_options: opt,
        chunk_size: None,
    };
    let mut w = Lzma2Writer::new(Vec::with_capacity(data.len() / 4 + 64), opts);
    w.write_all(data).ok()?;
    w.finish().ok()
}

/// LZMA2-распаковка блоба.
fn lzma2_decompress(comp: &[u8], orig_len: usize) -> Result<Vec<u8>, String> {
    use lzma_rust2::Lzma2Reader;
    use std::io::Read as _;
    // словарь декодера — только предел выделения; размер выдачи ограничен
    // ожидаемым orig_len, чтобы crafted LZMA2-поток не раздувал память.
    let r = Lzma2Reader::new(std::io::Cursor::new(comp), 64 * 1024 * 1024, None);
    let cap = orig_len
        .checked_add(1)
        .ok_or("lzma2: размер вывода переполнен")?;
    let cap = u64::try_from(cap).map_err(|_| "lzma2: размер вывода вне формата")?;
    let mut limited = r.take(cap);
    let mut out = Vec::new();
    out.try_reserve_exact(orig_len)
        .map_err(|_| "lzma2: не удалось выделить выходной буфер")?;
    limited
        .read_to_end(&mut out)
        .map_err(|e| format!("lzma2: {e}"))?;
    Ok(out)
}

/// Сжатие чанка всеми кодеками конфига, возвращает (сжатое, кодек).
/// Решение о raw — как раньше: кодек не дал 97% → сырые данные.
fn compress_chunk_codec(data: &[u8], cfg: &CodecCfg) -> Result<(Vec<u8>, u8), String> {
    // HYBR — собственный движок: BCJ2 и stride-delta уже входят в block.rs.
    // Не запускаем второй внешний delta-probe/полный HYBR-проход поверх него.
    if cfg.method == CompressMethod::Hybr {
        return compress_chunk_plain(data, cfg);
    }
    // возвращает (сжатое, упакованный codec-байт с фильтром)
    let (mut best, mut best_codec) = compress_chunk_plain(data, cfg)?;
    let mut best_filter = FILTER_NONE;
    // S3: BCJ-проба — только на «кодоподобных» чанках (много E8/E9).
    if std::env::var_os("AURA_NO_BCJ").is_none() && code_like(data) {
        if let Some(filtered) = bcj_x86_encode(data) {
            if filtered.as_slice() != data {
                if let Ok((c2, k2)) = compress_chunk_plain(&filtered, cfg) {
                    if c2.len() < best.len() {
                        best = c2;
                        best_codec = k2;
                        best_filter = FILTER_BCJ_X86;
                    }
                }
            }
        }
    }
    // S3-2: delta-проба — на PCM-подобных чанках (несжатый WAV).
    if let Some(stride) = best_delta_stride(data) {
        let filtered = delta_encode(data, stride);
        if let Ok((c2, k2)) = compress_chunk_plain(&filtered, cfg) {
            if c2.len() < best.len() {
                best = c2;
                best_codec = k2;
                best_filter = delta_filter_id(stride);
            }
        }
    }
    // BCJ- и delta-чанк всегда сжаты (comp < orig), raw с фильтром не бывает
    Ok((best, pack_codec(best_codec, best_filter)))
}

/// Эвристика «в чанке есть машинный код x86»: доля E8/E9 ≥ 0.5%.
fn code_like(data: &[u8]) -> bool {
    if data.len() < 4096 {
        return false;
    }
    let n = data.iter().filter(|&&b| b == 0xE8 || b == 0xE9).count();
    n * 200 >= data.len()
}

/// BCJ x86: относительные адреса call/jmp → абсолютные (обратим).
fn bcj_x86_encode(data: &[u8]) -> Option<Vec<u8>> {
    use lzma_rust2::filter::bcj::BcjWriter;
    use std::io::Write as _;
    let mut w = BcjWriter::new_x86(Vec::with_capacity(data.len()), 0);
    w.write_all(data).ok()?;
    w.finish().ok()
}

/// BCJ x86: обратное преобразование (абсолютные → относительные).
fn bcj_x86_decode(data: Vec<u8>) -> Result<Vec<u8>, String> {
    use lzma_rust2::filter::bcj::BcjReader;
    use std::io::Read as _;
    let cap = data.len();
    let mut r = BcjReader::new_x86(std::io::Cursor::new(data), 0);
    let mut out = Vec::with_capacity(cap);
    r.read_to_end(&mut out).map_err(|e| format!("bcj: {e}"))?;
    Ok(out)
}

/// Дельта-фильтр (прямой): out[i] = data[i] - data[i - stride] (u8, с
/// заворачиванием; первые `stride` байт копируются как есть).
fn delta_encode(data: &[u8], stride: usize) -> Vec<u8> {
    let mut out = data.to_vec();
    for i in stride..out.len() {
        out[i] = out[i].wrapping_sub(data[i - stride]);
    }
    out
}

/// Дельта-фильтр (обратный): восстановление накопительной суммой.
fn delta_decode(data: Vec<u8>, stride: usize) -> Vec<u8> {
    let mut out = data;
    for i in stride..out.len() {
        out[i] = out[i].wrapping_add(out[i - stride]);
    }
    out
}

/// Энтропия Шеннона по байтам сэмпла (бит/байт).
fn byte_entropy(sample: &[u8]) -> f64 {
    if sample.is_empty() {
        return 0.0;
    }
    let mut hist = [0u64; 256];
    for &b in sample {
        hist[b as usize] += 1;
    }
    let n = sample.len() as f64;
    let mut e = 0.0;
    for &h in &hist {
        if h > 0 {
            let p = h as f64 / n;
            e -= p * p.log2();
        }
    }
    e
}

/// Эвристика «в чанке несжатый PCM»: сравниваем энтропию сэмпла и его
/// дельта-версий; PCM (высокая энтропия, стабильные старшие байты)
/// заметно выигрывает от дельты, текст/код — нет.
/// Возвращает лучший stride, если выгода ≥ DELTA_ENTROPY_GAIN бит/байт.
const DELTA_SAMPLE_CAP: usize = 1024 * 1024;
const DELTA_ENTROPY_GAIN: f64 = 0.35;
fn best_delta_stride(data: &[u8]) -> Option<usize> {
    if data.len() < 256 * 1024 {
        return None;
    }
    let sample = &data[..data.len().min(DELTA_SAMPLE_CAP)];
    let raw = byte_entropy(sample);
    // PCM — высокоэнтропийные данные; низкоэнтропийные (текст, XML)
    // и так жмутся хорошо, дельта им не нужна
    if raw < 6.5 {
        return None;
    }
    let mut best: Option<(usize, f64)> = None;
    for stride in 1..=4usize {
        // энтропия считаем по выровненному сэмплу (кратно stride)
        let aligned = sample.len() - sample.len() % stride;
        let e = byte_entropy(&delta_encode(&sample[..aligned], stride));
        if raw - e >= DELTA_ENTROPY_GAIN && best.is_none_or(|(_, be)| e < be) {
            best = Some((stride, e));
        }
    }
    best.map(|(s, _)| s)
}

/// Сжатие чанка без BCJ-пробы (базовая цепочка кодеков).
fn compress_chunk_plain(data: &[u8], cfg: &CodecCfg) -> Result<(Vec<u8>, u8), String> {
    // HYBR: собственный кодек (aura-codec). Контейнер HYBR несёт
    // собственный BLAKE3 — чанк-хэш футера остаётся на исходных данных.
    // Сжатия нет (гейт не прошёл / уровень 0) — сырой чанк (кодек-маркер
    // CODEC_ZSTD игнорируется распаковкой по comp_len == orig_len).
    if cfg.method == CompressMethod::Hybr {
        if let Some(l) = cfg.hybr_level {
            if let Some(h) = aura_codec::block::compress_block_hybr_if_smaller(data, l)? {
                return Ok((h, CODEC_HYBR));
            }
        }
        return Ok((data.to_vec(), CODEC_ZSTD));
    }
    // только LZMA2: сырой fallback, если LZMA2 не дал 97%
    if cfg.method == CompressMethod::Lzma2 {
        if let Some(dict) = cfg.lzma_dict {
            if let Some(lz) = lzma2_compress(data, dict) {
                if lz.len() < data.len() * 97 / 100 {
                    return Ok((lz, CODEC_LZMA2));
                }
            }
        }
        return Ok((data.to_vec(), CODEC_ZSTD));
    }
    // Lzma2-only path: try LZMA2 compression directly
    if cfg.method == CompressMethod::Lzma2 {
        if let Some(dict) = cfg.lzma_dict {
            if let Some(lz) = lzma2_compress(data, dict) {
                if lz.len() < data.len() * 97 / 100 {
                    return Ok((lz, CODEC_LZMA2));
                }
            }
        }
        return Ok((data.to_vec(), CODEC_ZSTD));
    }
    let Some(l) = cfg.zstd else {
        return Ok((data.to_vec(), CODEC_ZSTD));
    };
    let mut enc =
        zstd::bulk::Compressor::with_dictionary(l, &[]).map_err(|e| format!("zstd: {e}"))?;
    let wlog = ((data.len().max(1) as u64)
        .next_power_of_two()
        .trailing_zeros())
    .clamp(17, cfg.wlog_max);
    let _ = enc.set_parameter(zstd::zstd_safe::CParameter::WindowLog(wlog));
    let z = enc.compress(data).map_err(|e| format!("zstd: {e}"))?;
    // raw-чанк: даже лучший кодек не дал 97% — LZMA2 точно не спасёт
    // дорогой пробой, отдаём сырые данные (решение принимает вызывающий
    // код по comp_len == orig_len)
    if z.len() >= data.len() * 97 / 100 {
        return Ok((data.to_vec(), CODEC_ZSTD));
    }
    // best-of: LZMA2 (только на сжимаемых чанках)
    if let Some(dict) = cfg.lzma_dict {
        if let Some(lz) = lzma2_compress(data, dict) {
            if lz.len() < z.len() {
                return Ok((lz, CODEC_LZMA2));
            }
        }
    }
    Ok((z, CODEC_ZSTD))
}

/// Сжатие уже принадлежащего worker-у чанка. На быстром HYBR-RAW bypass
/// и при выключенном кодеке возвращаем исходный Vec владением: не создаём
/// ни HYBR-обёртку, ни копию тех же 32 МиБ для RAW-результата.
fn compress_chunk_owned(
    data: Vec<u8>,
    history: Option<std::sync::Arc<Vec<u8>>>,
    cfg: &CodecCfg,
) -> Result<(Vec<u8>, u8, bool, [u8; 32]), String> {
    let chunk_hash = *blake3::hash(&data).as_bytes();
    if cfg.zstd.is_none() && cfg.lzma_dict.is_none() {
        return Ok((data, CODEC_ZSTD, true, chunk_hash));
    }
    if cfg.method == CompressMethod::Hybr {
        if let Some(level) = cfg.hybr_level {
            let packed = {
                // Раунд 58 (20): история предыдущего чанка — объединённый
                // буфер, пробы на чанке, полный путь через шов.
                if std::env::var_os("AURA_HIST_DEBUG").is_some() {
                    eprintln!(
                        "[HIST] history={:?} len={}",
                        history.as_ref().map(|h| h.len()),
                        data.len()
                    );
                }
                let started = std::time::Instant::now();
                let result = match history.as_ref() {
                    Some(h) => {
                        let tail_len = h.len().min(HISTORY_TAIL);
                        let tail = &h[h.len() - tail_len..];
                        let mut combined = Vec::with_capacity(tail_len + data.len());
                        combined.extend_from_slice(tail);
                        combined.extend_from_slice(&data);
                        aura_codec::block::compress_block_hybr_history_if_smaller(
                            &combined,
                            tail_len,
                            level,
                            &chunk_hash,
                        )
                    }
                    None => aura_codec::block::compress_block_hybr_if_smaller_with_hash(
                        &data,
                        level,
                        &chunk_hash,
                    ),
                };
                // Отладка раунда 58: какие чанки не ушли в обход и сколько
                // стоил кодек (wall-время вызова, без профильных счётчиков).
                if std::env::var("AURA_CHUNK_DEBUG").is_ok() {
                    let packed_info = match &result {
                        Ok(Some(p)) => {
                            format!("{:.1}%", p.len() as f64 * 100.0 / data.len() as f64)
                        }
                        _ => "RAW".to_string(),
                    };
                    eprintln!(
                        "[CHUNK_DEBUG] len={} encode_ms={} packed={packed_info} head={:02x?}",
                        data.len(),
                        started.elapsed().as_millis(),
                        &data[..data.len().min(8)],
                    );
                }
                result?
            };
            if let Some(packed) = packed {
                // Раунд 58 (42): сильный кандидат на машинном коде —
                // BCJ1 x86 + LZMA2 (BT4, nice_len 273). Замер exe 65 МиБ:
                // HYBR L9 21–22 МиБ против LZMA2 16–17 МиБ при том же
                // словаре (с BCJ1 — 14.7 МиБ); матчер Split-LZ+tANS
                // проигрывает LZMA на коде. Проба только на высоких
                // профилях (L7..=9) и кодоподобных чанках, чтобы не
                // замедлять текст/медиа низких уровней.
                let lz_debug = std::env::var("AURA_LZMA2_DEBUG").is_ok();
                if lz_debug {
                    eprintln!(
                        "[LZMA2_CAND] hybr={level} packed_len={}? code_like={:?} dict={:?}",
                        packed.len(),
                        code_like(&data),
                        lzma2_dict_for(level),
                    );
                }
                if level >= 7
                    && std::env::var_os("AURA_NO_LZMA2_CAND").is_none()
                    && code_like(&data)
                    && std::env::var_os("AURA_NO_BCJ").is_none()
                {
                    if let Some(dict) = lzma2_dict_for(level) {
                        if let Some(filtered) = bcj_x86_encode(&data) {
                            if filtered.as_slice() != data.as_slice() {
                                if let Some(lz) = lzma2_compress(&filtered, dict) {
                                    if lz_debug {
                                        eprintln!(
                                            "[LZMA2_CAND] lz={} vs packed={}",
                                            lz.len(),
                                            packed.len()
                                        );
                                    }
                                    if lz.len() < packed.len() && lz.len() < data.len() * 97 / 100 {
                                        return Ok((
                                            lz,
                                            pack_codec(CODEC_LZMA2, FILTER_BCJ_X86),
                                            false,
                                            chunk_hash,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
                return Ok((packed, CODEC_HYBR, false, chunk_hash));
            }
        }
        return Ok((data, CODEC_ZSTD, true, chunk_hash));
    }

    let result = compress_chunk_codec(&data, cfg);
    let (packed, codec) = result?;
    if packed.len() == data.len() {
        Ok((data, codec, true, chunk_hash))
    } else {
        Ok((packed, codec, false, chunk_hash))
    }
}

/// Биты флагов трейлера: архив содержит несжатые (raw) чанки —
/// уровень 0 и медиа/архивы, где Zstd не дал выигрыша.
pub const FLAG_HAS_RAW_CHUNKS: u32 = 1 << 0;
/// Биты флагов трейлера: чанки зашифрованы XChaCha20-Poly1305,
/// ключ — Argon2id(пароль, соль из заголовка). Этап 3 формата .aura.
pub const FLAG_ENCRYPTED: u32 = 1 << 1;
/// Биты флагов трейлера: архив содержит FEC-блоки (Reed-Solomon) —
/// повреждённые чанки восстанавливаются. Этап 5 формата .aura.
pub const FLAG_HAS_FEC: u32 = 1 << 2;
/// Биты флагов трейлера: дедупликация — чанки нарезаны FastCDC и уникальны
/// по содержимому; ссылки файлов могут идти в любом порядке.
pub const FLAG_HAS_DEDUP: u32 = 1 << 3;

// --- FastCDC (этап 6) -----------------------------------------------

/// Минимальный CDC-чанк.
const CDC_MIN: usize = 512 * 1024;
/// Средний CDC-чанк (лог2).
const CDC_AVG_LOG: u32 = 20; // 1 МиБ
/// Максимальный CDC-чанк.
const CDC_MAX: usize = 4 * 1024 * 1024;
/// Дедуп-пак может превысить цель ровно на один максимальный CDC-сегмент.
const MAX_DEDUP_CHUNK: usize = CHUNK_TARGET + CDC_MAX;
/// Маска границы: 20 младших битов → средний чанк ≈ 1 МиБ.
const CDC_MASK: u64 = (1u64 << CDC_AVG_LOG) - 1;

/// Детерминированная таблица gear-хеша (генерируется при компиляции —
/// одинакова во всех сборках, важна лишь воспроизводимость нарезки).
const fn make_gear() -> [u64; 256] {
    let mut t = [0u64; 256];
    let mut s: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut i = 0;
    while i < 256 {
        s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        t[i] = s;
        i += 1;
    }
    t
}

static CDC_GEAR: [u64; 256] = make_gear();

/// Длина первого CDC-чанка в буфере; None — нужно больше данных.
/// Границы детерминированы по содержимому (gear-хеш + маска).
fn cdc_cut(buf: &[u8], eof: bool) -> Option<usize> {
    if buf.is_empty() {
        return None;
    }
    if buf.len() <= CDC_MIN {
        return eof.then_some(buf.len());
    }
    let limit = buf.len().min(CDC_MAX);
    let mut fp: u64 = 0;
    let mut i = CDC_MIN;
    while i < limit {
        fp = (fp << 1).wrapping_add(CDC_GEAR[buf[i] as usize]);
        if fp & CDC_MASK == 0 {
            return Some(i + 1);
        }
        i += 1;
    }
    if buf.len() >= CDC_MAX {
        return Some(CDC_MAX);
    }
    if eof {
        return Some(buf.len());
    }
    None
}

// --- FEC (этап 5) ---------------------------------------------------

/// Размер субблока чанка (шарда RS).
const FEC_SUB_SIZE: usize = 64 * 1024;
/// Максимум шардов данных в одной RS-группе (≤ 255 вместе с parity).
const FEC_DATA_SHARDS: usize = 128;
/// Число parity-шардов в группе: ≤ 2 повреждённых субблока на группу
/// восстанавливаются.
const FEC_PARITY: usize = 2;

/// Раунд 53: «окупается» ли FEC-блок для чанка: паритет (≈ 2 субблока на
/// группу, минимум 2×64 КиБ) не должен съедать больше половины выигрыша
/// сжатия. Сырые (несжимаемые) и слабосжимаемые чанки пишутся без FEC —
/// архив никогда не становится больше исходника из-за паритета.
fn fec_pays(orig_len: u64, comp_len: u64) -> bool {
    let savings = orig_len.saturating_sub(comp_len);
    savings > 0 && fec_blob_size(comp_len) * 2 < savings
}

/// Число субблоков чанка.
fn fec_sub_count(comp_len: u64) -> usize {
    comp_len.div_ceil(FEC_SUB_SIZE as u64) as usize
}

/// Число RS-групп чанка.
fn fec_group_count(n_sub: usize) -> usize {
    n_sub.div_ceil(FEC_DATA_SHARDS)
}

/// Размер FEC-блока чанка: хеши субблоков + parity-шарды групп.
fn fec_blob_size(comp_len: u64) -> u64 {
    let n_sub = fec_sub_count(comp_len) as u64;
    let groups = fec_group_count(n_sub as usize) as u64;
    n_sub * 32 + groups * (FEC_PARITY as u64) * (FEC_SUB_SIZE as u64)
}

/// FEC-блок чанка: BLAKE3 каждого субблока + parity-шарды всех групп
/// (RS над паддированными до 64 КиБ субблоками). Полностью
/// детерминирован по содержимому чанка.
fn fec_encode_chunk(comp: &[u8]) -> Result<Vec<u8>, String> {
    let n_sub = fec_sub_count(comp.len() as u64);
    let mut blob = Vec::with_capacity(fec_blob_size(comp.len() as u64) as usize);
    // хеши сырых (не паддированных) субблоков — по ним локация erasure
    let mut padded: Vec<Vec<u8>> = Vec::with_capacity(n_sub);
    for i in 0..n_sub {
        let lo = i * FEC_SUB_SIZE;
        let hi = ((i + 1) * FEC_SUB_SIZE).min(comp.len());
        let sub = &comp[lo..hi];
        blob.extend_from_slice(blake3::hash(sub).as_bytes());
        let mut p = vec![0u8; FEC_SUB_SIZE];
        p[..sub.len()].copy_from_slice(sub);
        padded.push(p);
    }
    // parity по группам
    let mut parity_all: Vec<u8> = Vec::new();
    for g in 0..fec_group_count(n_sub) {
        let ds = FEC_DATA_SHARDS.min(n_sub - g * FEC_DATA_SHARDS);
        let rs = reed_solomon_erasure::ReedSolomon::<reed_solomon_erasure::galois_8::Field>::new(
            ds, FEC_PARITY,
        )
        .map_err(|e| format!("fec: {e}"))?;
        let group = &padded[g * FEC_DATA_SHARDS..g * FEC_DATA_SHARDS + ds];
        let mut owned: Vec<Vec<u8>> = group.to_vec();
        for _ in 0..FEC_PARITY {
            owned.push(vec![0u8; FEC_SUB_SIZE]);
        }
        rs.encode(owned.as_mut_slice())
            .map_err(|e| format!("fec: {e}"))?;
        for p in &owned[ds..ds + FEC_PARITY] {
            parity_all.extend_from_slice(p);
        }
    }
    blob.extend_from_slice(&parity_all);
    Ok(blob)
}

/// Восстановить comp-байты чанка из FEC-блока. `comp` — повреждённые
/// байты с диска; на выходе — восстановленные (проверка BLAKE3 субблоков
/// и, выше по стеку, BLAKE3 чанка).
fn fec_recover_comp(
    f: &mut super::volumes::AuraReader,
    blob_off: u64,
    comp_len: u64,
    comp: &mut Vec<u8>,
) -> Result<(), String> {
    let n_sub = fec_sub_count(comp_len);
    let groups = fec_group_count(n_sub);
    let blob_len = fec_blob_size(comp_len) as usize;
    let mut blob = vec![0u8; blob_len];
    f.read_at(blob_off, &mut blob)?;
    let hs = n_sub * 32;
    let hashes = &blob[..hs];
    let parity_all = &blob[hs..];

    let raw_len = |i: usize| {
        let lo = i * FEC_SUB_SIZE;
        let hi = ((i + 1) * FEC_SUB_SIZE).min(comp_len as usize);
        hi - lo
    };
    // битые субблоки данных (по хешам)
    let mut damaged: Vec<usize> = Vec::new();
    for i in 0..n_sub {
        let sub = &comp[i * FEC_SUB_SIZE..i * FEC_SUB_SIZE + raw_len(i)];
        let h = &hashes[i * 32..i * 32 + 32];
        if blake3::hash(sub).as_bytes() != h {
            damaged.push(i);
        }
    }
    if damaged.is_empty() {
        // субблоки целы — повреждения чанка нет (например, неверный
        // пароль): FEC ничего не восстановит, отдаём исходную ошибку
        return Err("fec: субблоки целы".into());
    }
    let mut fixed = 0usize;
    for g in 0..groups {
        let ds = FEC_DATA_SHARDS.min(n_sub - g * FEC_DATA_SHARDS);
        let base = g * FEC_DATA_SHARDS;
        let dmg: Vec<usize> = damaged
            .iter()
            .filter(|&&i| i >= base && i < base + ds)
            .map(|&i| i - base)
            .collect();
        if dmg.is_empty() {
            continue;
        }
        if dmg.len() > FEC_PARITY {
            return Err(format!(
                "fec: в группе {g} повреждено {} субблоков при запасе {FEC_PARITY}",
                dmg.len()
            ));
        }
        // шарды группы: данные (паддированные) + parity из блока
        let parity_pos = parity_all
            .as_chunks::<FEC_SUB_SIZE>()
            .0
            .iter()
            .skip(g * FEC_PARITY)
            .take(FEC_PARITY);
        let mut shards: Vec<(Vec<u8>, bool)> = Vec::with_capacity(ds + FEC_PARITY);
        for i in 0..ds {
            let gi = base + i;
            let mut p = vec![0u8; FEC_SUB_SIZE];
            let lo = gi * FEC_SUB_SIZE;
            let hi = ((gi + 1) * FEC_SUB_SIZE).min(comp.len());
            p[..hi - lo].copy_from_slice(&comp[lo..hi]);
            shards.push((p, !dmg.contains(&(gi - base))));
        }
        for ps in parity_pos {
            shards.push((ps.to_vec(), true));
        }
        let rs = reed_solomon_erasure::ReedSolomon::<reed_solomon_erasure::galois_8::Field>::new(
            ds, FEC_PARITY,
        )
        .map_err(|e| format!("fec: {e}"))?;
        // попытки: parity может быть тоже повреждён; перебираем подмножества
        // parity, считая их erasure (≤ 4 варианта при FEC_PARITY = 2)
        let mut ok = false;
        for mask in 0..(1usize << FEC_PARITY) {
            let mut try_shards = shards.clone();
            let mut erase: Vec<usize> = dmg.clone();
            for b in 0..FEC_PARITY {
                if mask & (1 << b) != 0 {
                    try_shards[ds + b].1 = false;
                    erase.push(ds + b);
                }
            }
            if erase.len() > FEC_PARITY {
                continue;
            }
            if rs.reconstruct(try_shards.as_mut_slice()).is_err() {
                continue;
            }
            // валидация восстановленных data-шардов по хешам
            let mut valid = true;
            for &i in &dmg {
                let gi = base + i;
                let rl = raw_len(gi);
                let h = &hashes[gi * 32..gi * 32 + 32];
                if blake3::hash(&try_shards[i].0[..rl]).as_bytes() != h {
                    valid = false;
                    break;
                }
            }
            if valid {
                // подставить восстановленные субблоки в comp
                for &i in &dmg {
                    let gi = base + i;
                    let rl = raw_len(gi);
                    comp[gi * FEC_SUB_SIZE..gi * FEC_SUB_SIZE + rl]
                        .copy_from_slice(&try_shards[i].0[..rl]);
                }
                fixed += dmg.len();
                ok = true;
                break;
            }
        }
        if !ok {
            return Err(format!("fec: группа {g} не восстановилась"));
        }
    }
    let _ = fixed;
    Ok(())
}

/// Заголовок шифрования (64 байта) в НАЧАЛЕ зашифрованного .aura:
/// параметы Argon2id + соль + базовый nonce. Чанки начинаются после него.
pub const CRYPTO_HDR_SIZE: u64 = 64;
const CRYPTO_MAGIC: &[u8; 8] = b"AURACR01";
/// v2 (Раунд 58 (33)): ML-KEM-768 режим.
const CRYPTO_MAGIC_V2: &[u8; 8] = b"AURACR02";
/// KDF limits: memory ceiling 256 MiB and aggregate work ceiling 1 GiB-pass.
/// Аудит 2026-12-13 (В-7): добавлен пол приёма (8 МиБ) и урезан потолок
/// времени — крафтовый заголовок не должен превращать открытие архива в
/// многоминутный/гигабайтный Argon2.
const AURA_ARGON2_MAX_MEMORY_KIB: u32 = 256 * 1024;
const AURA_ARGON2_MIN_MEMORY_KIB: u32 = 8 * 1024;
const AURA_ARGON2_MAX_TIME_COST: u32 = 8;
const AURA_ARGON2_MAX_PARALLELISM: u32 = 4;
const AURA_ARGON2_MAX_WORK_KIB_PASSES: u64 = 1024 * 1024;

fn argon2_costs_within_budget(m_cost_kib: u32, t_cost: u32, p_cost: u32) -> bool {
    if m_cost_kib < AURA_ARGON2_MIN_MEMORY_KIB
        || t_cost == 0
        || p_cost == 0
        || m_cost_kib > AURA_ARGON2_MAX_MEMORY_KIB
        || t_cost > AURA_ARGON2_MAX_TIME_COST
        || p_cost > AURA_ARGON2_MAX_PARALLELISM
        || u64::from(m_cost_kib) < 8 * u64::from(p_cost)
    {
        return false;
    }
    u64::from(m_cost_kib)
        .checked_mul(u64::from(t_cost))
        .is_some_and(|work| work <= AURA_ARGON2_MAX_WORK_KIB_PASSES)
}

/// Производный ключ в zeroize-обёртке: зануляется при уничтожении.
type AuraKey = zeroize::Zeroizing<[u8; 32]>;

/// Режим защиты архива (Раунд 58 (33)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CryptoMode {
    /// Пароль → Argon2id → ключ чанков (v1, magic AURACR01).
    Argon2,
    /// ML-KEM-768 конверт случайного DEK в футере (v2, magic AURACR02).
    MlKem768,
}

/// Параметры KDF/AEAD зашифрованного архива.
#[derive(Clone, Debug)]
pub struct CryptoParams {
    pub mode: CryptoMode,
    pub salt: [u8; 16],
    pub nonce_base: [u8; 24],
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl CryptoParams {
    pub fn new() -> Result<Self, String> {
        Self::with_mode(CryptoMode::Argon2)
    }

    pub fn with_mode(mode: CryptoMode) -> Result<Self, String> {
        let mut salt = [0u8; 16];
        let mut nonce_base = [0u8; 24];
        // сбой генератора не должен молча дать нулевую соль/nonce
        getrandom::getrandom(&mut salt).map_err(|e| format!("getrandom (соль): {e}"))?;
        getrandom::getrandom(&mut nonce_base).map_err(|e| format!("getrandom (nonce): {e}"))?;
        Ok(Self {
            mode,
            salt,
            nonce_base,
            // Аудит 2026-12-13 (В-7): было 19 МиБ/t=2 (нижняя граница
            // OWASP) — поднято до 64 МиБ/t=3 с запасом под GPU-перебор.
            m_cost_kib: 65536,
            t_cost: 3,
            p_cost: 1,
        })
    }

    fn to_bytes(&self) -> [u8; 64] {
        let mut b = [0u8; 64];
        match self.mode {
            CryptoMode::Argon2 => {
                // v1 — байт-в-байт прежняя раскладка (совместимость)
                b[..8].copy_from_slice(CRYPTO_MAGIC);
                b[8..12].copy_from_slice(&1u32.to_le_bytes()); // версия заголовка
                b[12..16].copy_from_slice(&self.m_cost_kib.to_le_bytes());
                b[16..20].copy_from_slice(&self.t_cost.to_le_bytes());
                b[20..24].copy_from_slice(&self.p_cost.to_le_bytes());
            }
            CryptoMode::MlKem768 => {
                // v2: magic AURACR02, ver 2, mode, резерв, salt, nonce_base
                b[..8].copy_from_slice(CRYPTO_MAGIC_V2);
                b[8..12].copy_from_slice(&2u32.to_le_bytes());
                b[12] = 2; // mode = mlkem768
            }
        }
        b[24..40].copy_from_slice(&self.salt);
        b[40..64].copy_from_slice(&self.nonce_base);
        b
    }

    fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < 64 {
            return None;
        }
        // версия заголовка KDF: чужие версии не интерпретируем
        if b[..8] == *CRYPTO_MAGIC {
            let ver = u32::from_le_bytes(b[8..12].try_into().ok()?);
            if ver != 1 {
                return None;
            }
            let m_cost_kib = u32::from_le_bytes(b[12..16].try_into().ok()?);
            let t_cost = u32::from_le_bytes(b[16..20].try_into().ok()?);
            let p_cost = u32::from_le_bytes(b[20..24].try_into().ok()?);
            if !argon2_costs_within_budget(m_cost_kib, t_cost, p_cost) {
                return None;
            }
            return Some(Self {
                mode: CryptoMode::Argon2,
                m_cost_kib,
                t_cost,
                p_cost,
                salt: b[24..40].try_into().ok()?,
                nonce_base: b[40..64].try_into().ok()?,
            });
        }
        if b[..8] == *CRYPTO_MAGIC_V2 {
            let ver = u32::from_le_bytes(b[8..12].try_into().ok()?);
            if ver != 2 {
                return None;
            }
            let mode = match b[12] {
                2 => CryptoMode::MlKem768,
                _ => return None,
            };
            return Some(Self {
                mode,
                m_cost_kib: 0,
                t_cost: 0,
                p_cost: 0,
                salt: b[24..40].try_into().ok()?,
                nonce_base: b[40..64].try_into().ok()?,
            });
        }
        None
    }
}

/// Ключ Argon2id: 32 байта из пароля и параметов заголовка.
fn derive_key(pw: &str, p: &CryptoParams) -> Result<AuraKey, String> {
    use argon2::Argon2;
    let params = argon2::Params::new(p.m_cost_kib, p.t_cost, p.p_cost, Some(32))
        .map_err(|e| format!("argon2: {e}"))?;
    let a2 = Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    // ключ зануляется при уничтожении (zeroize)
    let mut key = zeroize::Zeroizing::new([0u8; 32]);
    a2.hash_password_into(pw.as_bytes(), &p.salt, &mut key[..])
        .map_err(|e| format!("argon2: {e}"))?;
    Ok(key)
}

/// Способ доступа к зашифрованному архиву (Раунд 58 (33)).
#[derive(Clone)]
pub enum AuraSecret {
    /// Пароль (режим v1: Argon2id).
    Password(String),
    /// Секретный ключ ML-KEM-768 (режим v2: конверт в футере).
    MlKem(crate::kem::MlKemSecretKey),
    /// Раунд 58 (57), аудит K-8: ТОЛЬКО публичный ключ — архив для
    /// чужого ключа (получатель откроет своим секретным); сам создатель
    /// открыть не сможет (предупреждение в UI).
    MlKemPk(crate::kem::MlKemPublicKey),
}

impl std::fmt::Debug for AuraSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Password(_) => write!(f, "AuraSecret::Password(***)"),
            Self::MlKem(_) => write!(f, "AuraSecret::MlKem(***)"),
            Self::MlKemPk(_) => write!(f, "AuraSecret::MlKemPk(***)"),
        }
    }
}

fn password_of(secret: &AuraSecret) -> Result<&str, String> {
    match secret {
        AuraSecret::Password(pw) => Ok(pw),
        AuraSecret::MlKem(_) => Err("Архив защищён паролем — ML-KEM-ключ не подходит".into()),
        AuraSecret::MlKemPk(_) => Err("Архив защищён паролем — ML-KEM-ключ не подходит".into()),
    }
}

fn kem_of(secret: &AuraSecret) -> Result<&crate::kem::MlKemSecretKey, String> {
    match secret {
        AuraSecret::MlKem(sk) => Ok(sk),
        AuraSecret::MlKemPk(_) => Err("Архив защищён ML-KEM — пароль не подходит".into()),
        AuraSecret::Password(_) => Err("Архив защищён ML-KEM — пароль не подходит".into()),
    }
}

/// Валидация конверта ML-KEM: u8 alg, u8 count (1..=255), затем записи
/// фиксированной длины ct||sealed_dek. Раунд 58 (37): мультикапсула —
/// число получателей может быть любым.
fn envelope_first_entry(payload: &[u8]) -> Result<&[u8], String> {
    if payload.len() < 2 || payload[0] != crate::kem::KEM_ALG_MLKEM768 || payload[1] == 0 {
        return Err("Повреждённая секция crypto-envelope".into());
    }
    let cnt = payload[1] as usize;
    if payload.len() != 2 + cnt * crate::kem::MLKEM_ENVELOPE_ENTRY_LEN {
        return Err("Повреждённая секция crypto-envelope (длина)".into());
    }
    Ok(&payload[2..2 + crate::kem::MLKEM_ENVELOPE_ENTRY_LEN])
}

/// Nonce чанка: базовый nonce, первые 8 байт — счётчик BE (+ index).
fn chunk_nonce(base: &[u8; 24], ci: u64) -> [u8; 24] {
    let mut n = *base;
    let mut ctr_bytes = [0u8; 8];
    ctr_bytes.copy_from_slice(&n[0..8]);
    let ctr = u64::from_be_bytes(ctr_bytes).wrapping_add(ci);
    n[0..8].copy_from_slice(&ctr.to_be_bytes());
    n
}

/// Зашифровать/расшифровать чанк XChaCha20-Poly1305; AAD — BLAKE3-хеш
/// чанка (из футера): подмена чанка в архиве не проходит AEAD.
pub(crate) fn aead_seal(
    key: &[u8; 32],
    nonce: &[u8; 24],
    aad: &[u8],
    plain: &[u8],
) -> Result<Vec<u8>, String> {
    use chacha20poly1305::{aead::Aead, aead::KeyInit, XChaCha20Poly1305, XNonce};
    let cipher = XChaCha20Poly1305::new(key.into());
    cipher
        .encrypt(
            XNonce::from_slice(nonce),
            chacha20poly1305::aead::Payload { msg: plain, aad },
        )
        .map_err(|_| "Не удалось зашифровать чанк".to_string())
}

pub(crate) fn aead_open(
    key: &[u8; 32],
    nonce: &[u8; 24],
    aad: &[u8],
    cipher_data: &[u8],
) -> Result<Vec<u8>, String> {
    use chacha20poly1305::{aead::Aead, aead::KeyInit, XChaCha20Poly1305, XNonce};
    let cipher = XChaCha20Poly1305::new(key.into());
    cipher
        .decrypt(
            XNonce::from_slice(nonce),
            chacha20poly1305::aead::Payload {
                msg: cipher_data,
                aad,
            },
        )
        .map_err(|_| "Неверный пароль или повреждённый архив".to_string())
}

fn filetime_now_or_meta(meta: &std::fs::Metadata) -> u64 {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.last_write_time()
    }
    #[cfg(not(windows))]
    {
        // SystemTime → FILETIME (100 нс от 1601)
        const EPOCH_DIFF: u64 = 11_644_473_600;
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::SystemTime::UNIX_EPOCH).ok())
            .map(|d| (d.as_secs() + EPOCH_DIFF) * 10_000_000 + d.subsec_nanos() as u64 / 100)
            .unwrap_or(0)
    }
}

/// Метаданные без разворачивания ссылок + признак «это симлинк/junction».
/// Обход по зацикленным ссылкам бесконечен — их пропускаем при упаковке.
fn entry_meta(path: &Path) -> Result<(std::fs::Metadata, bool), String> {
    let m = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let is_link = {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        }
        #[cfg(not(windows))]
        {
            m.file_type().is_symlink()
        }
    };
    Ok((m, is_link))
}

/// Запись входного обхода: (имя в индексе, каталог, путь-источник,
/// mtime, размер файла). Размер снимается ОДИН раз при обходе, чтобы
/// упаковка не делала повторный stat на каждый файл.
type AuraEntry = (String, bool, PathBuf, Option<u64>, Option<u64>);

fn push_aura_input(
    entries: &mut Vec<AuraEntry>,
    name_bytes_total: &mut usize,
    entry: AuraEntry,
) -> Result<(), String> {
    if entries.len() >= MAX_AURA_FILES || entry.0.len() > u16::MAX as usize {
        return Err("Число записей или длина имени превышает лимит .aura".into());
    }
    let next_name_bytes = name_bytes_total
        .checked_add(entry.0.len())
        .filter(|&len| len <= MAX_AURA_NAME_BYTES)
        .ok_or("Имена записей .aura превышают лимит")?;
    entries
        .try_reserve(1)
        .map_err(|_| "Не удалось расширить список записей .aura")?;
    entries.push(entry);
    *name_bytes_total = next_name_bytes;
    Ok(())
}

/// Собрать список записей (файлы и каталоги, пути через '/').
fn collect_entries(files: &[PathBuf]) -> Result<Vec<AuraEntry>, String> {
    let mut out = Vec::new();
    let mut name_bytes_total = 0usize;
    let mut push_path = |rel: String, path: PathBuf| -> Result<(), String> {
        let (meta, is_link) = entry_meta(&path)?;
        if is_link {
            // симлинк/junction не разворачиваем (цикл ссылок = бесконечная
            // рекурсия) и НЕ пишем в индекс как файл: чтение каталога
            // роняло упаковку — просто пропускаем с предупреждением
            eprintln!(
                "aura: пропускаю ссылку/точку повторной обработки: {}",
                path.display()
            );
            return Ok(());
        }
        if meta.is_dir() {
            push_aura_input(
                &mut out,
                &mut name_bytes_total,
                (
                    format!("{rel}/"),
                    true,
                    path.clone(),
                    Some(filetime_now_or_meta(&meta)),
                    None,
                ),
            )?;
            walk_dir(&path, &rel, &mut out, &mut name_bytes_total)?;
        } else {
            push_aura_input(
                &mut out,
                &mut name_bytes_total,
                (
                    rel,
                    false,
                    path,
                    Some(filetime_now_or_meta(&meta)),
                    Some(meta.len()),
                ),
            )?;
        }
        Ok(())
    };
    // имена верхнего уровня: источники из разных каталогов могут иметь
    // одинаковый basename — без дедупликации вторая запись молча заменила
    // бы первую в индексе (как prepare_targets в archives.rs)
    let mut used: std::collections::HashSet<String> = Default::default();
    let reporter = ProgressReporter::capture();
    for src in files {
        if reporter.is_cancelled() {
            return Err("Операция отменена".into());
        }
        let base = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| format!("Пустое имя: {}", src.display()))?;
        let mut name = base.clone();
        let mut n = 1u32;
        while used.contains(&name.to_lowercase()) {
            name = match base.rfind('.') {
                Some(pos) if pos > 0 && base.len() - pos <= 6 => {
                    format!("{} ({}){}", &base[..pos], n, &base[pos..])
                }
                _ => format!("{base} ({n})"),
            };
            n += 1;
        }
        used.insert(name.to_lowercase());
        push_path(name, src.clone()).map_err(|e| format!("{}: {e}", src.display()))?;
    }
    Ok(out)
}

fn collect_dir_entries<T>(
    dir: &Path,
    entries: impl Iterator<Item = std::io::Result<T>>,
    max_entries: usize,
) -> Result<Vec<T>, String> {
    let reporter = ProgressReporter::capture();
    let max_entries = max_entries.min(MAX_AURA_FILES);
    let mut collected = Vec::new();
    for entry in entries {
        if reporter.is_cancelled() {
            return Err("Операция отменена".into());
        }
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        if collected.len() >= max_entries {
            return Err(format!(
                "{}: число записей превышает лимит .aura",
                dir.display()
            ));
        }
        collected
            .try_reserve(1)
            .map_err(|_| format!("{}: не удалось выделить список записей", dir.display()))?;
        collected.push(entry);
    }
    Ok(collected)
}

fn remaining_dir_entry_budget(
    mut pending_entries: impl Iterator<Item = usize>,
) -> Result<usize, String> {
    let pending = pending_entries
        .try_fold(0usize, |total, count| total.checked_add(count))
        .filter(|&count| count <= MAX_AURA_PENDING_DIR_ENTRIES)
        .ok_or("Обход каталогов .aura превышает бюджет ожидающих записей")?;
    Ok(MAX_AURA_PENDING_DIR_ENTRIES - pending)
}

struct DirWalkFrame {
    rel_prefix: String,
    entries: std::vec::IntoIter<std::fs::DirEntry>,
}

fn dir_walk_frame(
    dir: &Path,
    rel_prefix: String,
    max_entries: usize,
) -> Result<DirWalkFrame, String> {
    let mut entries = collect_dir_entries(
        dir,
        std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?,
        max_entries,
    )?;
    entries.sort_by_key(|entry| entry.file_name());
    Ok(DirWalkFrame {
        rel_prefix,
        entries: entries.into_iter(),
    })
}

fn walk_dir(
    dir: &Path,
    rel_prefix: &str,
    out: &mut Vec<AuraEntry>,
    name_bytes_total: &mut usize,
) -> Result<(), String> {
    // Explicit DFS avoids overflowing the process stack for a deeply nested
    // (but otherwise valid) source tree. Entries remain sorted and are visited
    // in the same pre-order as the former recursive walk.
    let mut stack = Vec::new();
    stack
        .try_reserve(1)
        .map_err(|_| "Не удалось выделить стек обхода каталога .aura")?;
    let initial_budget = remaining_dir_entry_budget(std::iter::empty())?;
    stack.push(dir_walk_frame(dir, rel_prefix.to_owned(), initial_budget)?);
    let reporter = ProgressReporter::capture();

    loop {
        if reporter.is_cancelled() {
            return Err("Операция отменена".into());
        }
        let next = match stack.last_mut() {
            Some(frame) => frame
                .entries
                .next()
                .map(|entry| (frame.rel_prefix.clone(), entry)),
            None => break,
        };
        let Some((prefix, entry)) = next else {
            stack.pop();
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = format!("{prefix}/{name}");
        let path = entry.path();
        let (meta, is_link) = entry_meta(&path)?;
        if is_link {
            eprintln!(
                "aura: пропускаю ссылку/точку повторной обработки: {}",
                path.display()
            );
            continue;
        }
        if meta.is_dir() {
            push_aura_input(
                out,
                name_bytes_total,
                (
                    format!("{rel}/"),
                    true,
                    path.clone(),
                    Some(filetime_now_or_meta(&meta)),
                    None,
                ),
            )?;
            let pending_budget =
                remaining_dir_entry_budget(stack.iter().map(|frame| frame.entries.len()))?;
            let frame = dir_walk_frame(&path, rel, pending_budget)?;
            stack
                .try_reserve(1)
                .map_err(|_| "Не удалось расширить стек обхода каталога .aura")?;
            stack.push(frame);
        } else {
            push_aura_input(
                out,
                name_bytes_total,
                (
                    rel,
                    false,
                    path,
                    Some(filetime_now_or_meta(&meta)),
                    Some(meta.len()),
                ),
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod walk_dir_tests {
    use super::{
        collect_dir_entries, remaining_dir_entry_budget, MAX_AURA_FILES,
        MAX_AURA_PENDING_DIR_ENTRIES,
    };
    use std::io::{Error, ErrorKind};
    use std::path::Path;

    #[test]
    fn read_dir_entry_errors_are_propagated() {
        let entries = [
            Ok(1u8),
            Err(Error::new(
                ErrorKind::PermissionDenied,
                "injected read error",
            )),
            Ok(2u8),
        ];
        let error = collect_dir_entries(Path::new("fixture"), entries.into_iter(), MAX_AURA_FILES)
            .unwrap_err();
        assert!(error.contains("fixture"));
        assert!(error.contains("injected read error"));
    }

    #[test]
    fn read_dir_entry_collection_has_a_hard_cap() {
        let entries = std::iter::repeat_with(|| Ok::<(), Error>(())).take(MAX_AURA_FILES + 1);
        let error =
            collect_dir_entries(Path::new("large fixture"), entries, MAX_AURA_FILES).unwrap_err();
        assert!(error.contains("превышает лимит"));
    }

    #[test]
    fn read_dir_entry_collection_obeys_remaining_budget() {
        let entries = std::iter::repeat_with(|| Ok::<(), Error>(())).take(3);
        let error = collect_dir_entries(Path::new("nested fixture"), entries, 2).unwrap_err();
        assert!(error.contains("превышает лимит"));
    }

    #[test]
    fn pending_directory_entries_share_one_global_budget() {
        assert_eq!(
            remaining_dir_entry_budget([2, 3].into_iter()).unwrap(),
            MAX_AURA_PENDING_DIR_ENTRIES - 5
        );
        assert_eq!(
            remaining_dir_entry_budget([MAX_AURA_PENDING_DIR_ENTRIES].into_iter()).unwrap(),
            0
        );
        assert!(remaining_dir_entry_budget([MAX_AURA_PENDING_DIR_ENTRIES, 1].into_iter()).is_err());
        assert!(remaining_dir_entry_budget([usize::MAX, 1].into_iter()).is_err());
    }
}

/// Ключ группировки по типу: расширение в нижнем регистре (без точки).
fn ext_key(rel: &str) -> String {
    rel.rsplit_once('.')
        .map(|(_, e)| e.to_lowercase())
        .unwrap_or_default()
}

/// Этап 7: precomp-PNG — если файл выглядит как PNG и перепаковка IDAT
/// выгодна, вернуть (блоб, исходный размер). Иначе None — файл пойдёт как есть.
fn precomp_source(path: &Path, size: u64) -> Option<(Vec<u8>, u64)> {
    let reporter = ProgressReporter::capture();
    if reporter.is_cancelled() || size > crate::png::PRECOMP_MAX {
        return None;
    }
    let ext_ok = path
        .extension()
        .map(|e| e.eq_ignore_ascii_case("png"))
        .unwrap_or(false);
    if !ext_ok {
        return None;
    }
    let capacity = usize::try_from(size).ok()?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(capacity).ok()?;
    let f = File::open(path).ok()?;
    let mut limited = f.take(size.checked_add(1)?);
    let mut read_buffer = [0u8; 256 * 1024];
    loop {
        if reporter.is_cancelled() {
            return None;
        }
        let read = limited.read(&mut read_buffer).ok()?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&read_buffer[..read]);
    }
    if reporter.is_cancelled()
        || bytes.len() as u64 != size
        || !crate::png::png_candidate(size, Some(&bytes))
    {
        return None;
    }
    let blob = crate::png::png_precomp(&bytes)?;
    if reporter.is_cancelled() {
        return None;
    }
    Some((blob, size))
}

pub fn compress_aura(files: &[PathBuf], out: &Path, level: u32) -> Result<(), String> {
    compress_aura_pw(files, out, level, None)
}

/// Упаковать сразу в многотомник: создаёт `base-1.aura`, `base-2.aura`, …
/// (base — целевое имя, обычно «X.aura» → тома «X-N.aura»). Архив
/// упаковывается во временный файл в том же каталоге, нарезается
/// по `vol_size` и временный файл удаляется. Возвращает число томов.
pub fn compress_aura_volumes_m(
    files: &[PathBuf],
    out_base: &Path,
    level: u32,
    password: Option<&str>,
    method: CompressMethod,
    dedup: bool,
    vol_size: u64,
) -> Result<u32, String> {
    if vol_size < 4 * 1024 {
        return Err("объём тома слишком мал (минимум 4 КиБ)".into());
    }
    let tmp = tmp_aura_path(out_base);
    let res = compress_aura_m(files, &tmp, level, password, method, dedup);
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let vols = crate::volumes::split_aura(&tmp, out_base, vol_size);
    let _ = std::fs::remove_file(&tmp);
    let vols = vols?;
    Ok(vols.len() as u32)
}

/// Раунд 58 (47): многотомник с явным секретом (ML-KEM или пароль).
pub fn compress_aura_volumes_secret(
    files: &[PathBuf],
    out_base: &Path,
    level: u32,
    secret: Option<&AuraSecret>,
    method: CompressMethod,
    dedup: bool,
    vol_size: u64,
) -> Result<u32, String> {
    if vol_size < 4 * 1024 {
        return Err("объём тома слишком мал (минимум 4 КиБ)".into());
    }
    // Раунд 58 (77), стресс-тест 213,6 ГБ — КРИТИЧНО: тома нарезаются из
    // временного монолита КОПИРОВАНИЕМ (split_aura), вершина потребления
    // диска ≈ 2× входа. Отказ ДО многочасовой работы, если 2× не влезает.
    let entries = collect_entries(files)?;
    let input = entries_input_bytes(&entries);
    let need = worst_case_output(input)
        .saturating_add(input)
        .saturating_mul(105)
        .saturating_div(100);
    crate::disk::preflight_disk_space(
        out_base,
        need,
        "многотомной упаковки (монолит + тома ≈ 2× объёма данных)",
    )?;
    drop(entries);
    let tmp = tmp_aura_path(out_base);
    let res = compress_aura_secret(files, &tmp, level, secret, method, dedup);
    if let Err(e) = res {
        // Раунд 58 (77): не уничтожаем многочасовой монолит — Large уйдёт
        // в *.tmprescue_*, маленький удаляется
        crate::disk::keep_or_remove(&tmp);
        return Err(e);
    }
    // Раунд 58 (77): перед нарезкой — свободно ли ещё место на тома?
    let monolith = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    crate::disk::preflight_disk_space(
        out_base,
        monolith.saturating_add(64 * 1024 * 1024),
        "нарезки на тома (монолит уже собран)",
    )?;
    let vols = match crate::volumes::split_aura(&tmp, out_base, vol_size) {
        Ok(vols) => vols,
        Err(e) => {
            // тома не собраны — монолит остаётся (переименовывается в rescue)
            crate::disk::keep_or_remove(&tmp);
            return Err(e);
        }
    };
    let _ = std::fs::remove_file(&tmp);
    Ok(vols.len() as u32)
}

/// То же без опций (упрощённый вызов).
pub fn compress_aura_volumes(
    files: &[PathBuf],
    out_base: &Path,
    level: u32,
    vol_size: u64,
) -> Result<u32, String> {
    compress_aura_volumes_m(
        files,
        out_base,
        level,
        None,
        CompressMethod::Hybr,
        false,
        vol_size,
    )
}

/// Уникальный временный путь рядом с целевым архивом: pid + атомарный
/// счётчик. Один pid на два параллельных формата (solid/dedup) давал
/// общий .tmp — записи портили друг друга.
fn tmp_aura_path(out: &Path) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    out.with_extension(format!("aura.tmp{}_{}", std::process::id(), n))
}

/// Раунд 58 (77): пессимистичная оценка выхода = суммарный размер входных
/// файлов (худший случай — raw-хранение без сжатия; FEC добавляет ~3 %).
fn entries_input_bytes(entries: &[AuraEntry]) -> u64 {
    entries
        .iter()
        .filter(|(_, is_dir, _, _, _)| !is_dir)
        .filter_map(|(_, _, path, _, size)| {
            (*size).or_else(|| std::fs::metadata(path).ok().map(|m| m.len()))
        })
        .sum()
}

/// Раунд 58 (77): запас поверх пессимистичной оценки — запас на FEC
/// (≈ 3 %) и метаданные.
fn worst_case_output(input_bytes: u64) -> u64 {
    input_bytes
        .saturating_mul(105)
        .saturating_div(100)
        .saturating_add(64 * 1024 * 1024)
}

/// Раунд 58 (77): preflight диска назначения перед многочасовой работой.
fn preflight_single(out: &Path, entries: &[AuraEntry]) -> Result<(), String> {
    let need = worst_case_output(entries_input_bytes(entries));
    crate::disk::preflight_disk_space(out, need, "упаковки (с запасом на FEC и метаданные)")
}

fn aura_progress_name(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "archive.aura".to_string());
    name.split_once(".aura.tmp")
        .map(|(base, _)| format!("{base}.aura"))
        .unwrap_or(name)
}
// ---------------------------------------------------------------------
// Этап 6: FastCDC-дедупликация
// ---------------------------------------------------------------------

/// Результат конвейера дедуп-упаковки.
struct DedupPacked {
    files: Vec<AuraFileRef>,
    chunks: Vec<AuraChunkInfo>,
    has_raw: bool,
    has_fec: bool,
    end_pos: u64,
}
/// Конвейер дедуп-упаковки (S12: гибрид dedup + solid): файлы нарезаются
/// FastCDC на сегменты (512 КиБ … 4 МиБ, границы — по содержимому),
/// уникальность — по BLAKE3. Уникальные сегменты накапливаются в
/// solid-паки по PACK_TARGET МиБ и сжимаются ЦЕЛИКОМ (полное окно
/// кодека, как у solid) — дедуп больше не теряет ratio solid-архивов.
/// Дубликат сегмента не добавляет байтов в пак: ссылка (пак, offset, len).
/// `dedup` — карта hash→(pack_id, offset, len): при append сюда входят
/// сегменты исходного архива (паки читаются и повторно нарезаются).
fn pack_dedup(
    entries: &[AuraEntry],
    codec_cfg: CodecCfg,
    crypto: Option<(AuraKey, [u8; 24])>,
    base_chunk: usize,
    nonce_start_index: u64,
    fec: bool,
    dedup: std::collections::HashMap<[u8; 32], (usize, u64, u32)>,
    sink_path: &Path,
    sink_start: u64,
    trailer_copy: Option<[u8; TRAILER_SIZE]>,
) -> Result<DedupPacked, String> {
    /// Цель объёма пака (несжатые байты) — как solid-чанк.
    const PACK_TARGET: usize = CHUNK_TARGET;
    let mut files_out: Vec<AuraFileRef> = Vec::with_capacity(entries.len());
    let dedup = std::sync::Arc::new(std::sync::Mutex::new(dedup));

    let infos: std::sync::Arc<std::sync::Mutex<Vec<AuraChunkInfo>>> = Default::default();
    let has_raw = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let has_fec = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let failed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let err: std::sync::Arc<std::sync::Mutex<Option<String>>> = Default::default();
    let progress_reporter = ProgressReporter::capture();
    let save_file = aura_progress_name(sink_path);
    let save_enabled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let save_bytes = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let end_pos: u64 = match std::thread::scope(|s| -> Result<u64, String> {
        // Ограничиваем не только очереди, но все задания с момента чтения
        // до упорядоченной записи (включая результаты в reorder map).
        let n_workers = workers();
        let cap = n_workers.saturating_mul(2).max(1);
        let (permit_tx, permit_rx) = new_in_flight_window(cap);
        let (job_tx, job_rx) =
            std::sync::mpsc::sync_channel::<(usize, Vec<u8>, Option<std::sync::Arc<Vec<u8>>>)>(cap);
        let job_rx = std::sync::Arc::new(std::sync::Mutex::new(job_rx));
        let (res_tx, res_rx) = std::sync::mpsc::sync_channel::<
            Result<(usize, AuraChunkInfo, Vec<u8>, Option<Vec<u8>>), String>,
        >(cap);

        // Писатель удерживает credit для каждого результата в reorder map и
        // возвращает его только после чанка и его FEC на диске.
        let writer = {
            let infos = infos.clone();
            let err = err.clone();
            let failed = failed.clone();
            let has_fec = has_fec.clone();
            let permit_release = permit_tx.clone();
            let sink_path = sink_path.to_path_buf();
            let trailer_copy = trailer_copy;
            let reporter = progress_reporter.clone();
            let enabled = save_enabled.clone();
            let bytes = save_bytes.clone();
            let file = save_file.clone();
            let cancel_reporter = reporter.clone();
            s.spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || -> Result<u64, String> {
                        let mut wf = File::options()
                            .write(true)
                            .open(&sink_path)
                            .map_err(|e| format!("{}: {e}", sink_path.display()))?;
                        use std::io::{Seek, Write as _};
                        wf.seek(SeekFrom::Start(sink_start))
                            .map_err(|e| e.to_string())?;
                        let mut next = base_chunk;
                        let mut pos = sink_start;
                        let mut save_progress = SaveProgress::new(reporter, enabled, bytes, file);
                        let mut written = 0usize;
                        let mut last_copy = sink_start;
                        let mut pending: std::collections::BTreeMap<
                            usize,
                            (AuraChunkInfo, Vec<u8>, Option<Vec<u8>>),
                        > = Default::default();
                        loop {
                            if cancel_reporter.is_cancelled() {
                                failed.store(true, std::sync::atomic::Ordering::SeqCst);
                                return Err("Операция отменена".into());
                            }
                            match res_rx.recv() {
                                Ok(Ok((id, info, comp, fec_blob))) => {
                                    // Раунд 58 (77): кредит читателю — по факту
                                    // результата (см. pack_entries); сбой отправки
                                    // не критичен (при панике читателя его сторона
                                    // окна закрывается, writer обязан дописать чанк)
                                    let _ = permit_release.send(());
                                    push_ordered_result(
                                        &mut pending,
                                        &mut next,
                                        id,
                                        (info, comp, fec_blob),
                                        |seq, (mut info, comp, fec_blob)| {
                                            info.offset = pos;
                                            // FEC сохраняет прежний контейнерный формат:
                                            // паритет идёт сразу за финальными байтами чанка
                                            // (сам блоб теперь считает воркер).
                                            let blob = fec_blob;
                                            if blob.is_some() {
                                                has_fec.store(
                                                    true,
                                                    std::sync::atomic::Ordering::SeqCst,
                                                );
                                                info.fec_offset = pos + comp.len() as u64;
                                            }
                                            profiled_write_with_progress(
                                                &mut wf,
                                                &comp,
                                                &mut pos,
                                                sink_start,
                                                &mut save_progress,
                                            )
                                            .map_err(|e| e.to_string())?;
                                            if let Some(blob) = blob {
                                                profiled_write_with_progress(
                                                    &mut wf,
                                                    &blob,
                                                    &mut pos,
                                                    sink_start,
                                                    &mut save_progress,
                                                )
                                                .map_err(|e| e.to_string())?;
                                            }
                                            let mut chunks = infos.lock_recover();
                                            let index =
                                                seq.checked_sub(base_chunk).ok_or_else(|| {
                                                    "Внутренняя ошибка порядка чанков".to_string()
                                                })?;
                                            let slot = chunks.get_mut(index).ok_or_else(|| {
                                                "Отсутствует метадата записанного чанка".to_string()
                                            })?;
                                            *slot = info;
                                            drop(chunks);
                                            written += 1;
                                            // append-only: сохраняем действующий
                                            // трейлер в пределах окна recovery-scan.
                                            if let Some(tr) = &trailer_copy {
                                                if written.is_multiple_of(32)
                                                    || pos.saturating_sub(last_copy)
                                                        >= 16 * 1024 * 1024
                                                {
                                                    profiled_write_with_progress(
                                                        &mut wf,
                                                        tr,
                                                        &mut pos,
                                                        sink_start,
                                                        &mut save_progress,
                                                    )
                                                    .map_err(|e| e.to_string())?;
                                                    last_copy = pos;
                                                }
                                            }
                                            // Раунд 58 (77): кредит читателю уже
                                            // выдан по факту результата (выше)
                                            Ok(())
                                        },
                                    )?;
                                }
                                Ok(Err(error)) => return Err(error),
                                Err(_) => break,
                            }
                        }
                        if !pending.is_empty() {
                            return Err("Поток результатов завершился с пропущенным паком".into());
                        }
                        wf.flush().map_err(|e| e.to_string())?;
                        Ok(pos)
                    },
                ))
                .unwrap_or_else(|_| Err("Поток записи прерван".into()));
                if let Err(error) = &result {
                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                    let mut slot = err.lock_recover();
                    if slot.is_none() {
                        *slot = Some(error.clone());
                    }
                }
                result
            })
        };

        // пул компрессоров (compression + шифрование)
        let crypto = std::sync::Arc::new(crypto);
        for _ in 0..n_workers {
            let job_rx = job_rx.clone();
            let res_tx = res_tx.clone();
            let failed = failed.clone();
            let has_raw = has_raw.clone();
            let crypto = crypto.clone();
            let cancel_reporter = progress_reporter.clone();
            let fec = fec;
            s.spawn(move || {
                let worker_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    loop {
                        let job = job_rx.lock_recover().recv();
                        let Ok((id, data, history)) = job else { break };
                        if failed.load(std::sync::atomic::Ordering::SeqCst) {
                            break;
                        }
                        if cancel_reporter.is_cancelled() {
                            failed.store(true, std::sync::atomic::Ordering::SeqCst);
                            let _ = res_tx.send(Err("Операция отменена".into()));
                            break;
                        }
                        let orig_len = data.len() as u32;
                        let (comp, codec, raw, hash) =
                            match compress_chunk_owned(data, history, &codec_cfg) {
                                Ok(result) => result,
                                Err(error) => {
                                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                                    let _ = res_tx.send(Err(error));
                                    break;
                                }
                            };
                        if cancel_reporter.is_cancelled() {
                            failed.store(true, std::sync::atomic::Ordering::SeqCst);
                            let _ = res_tx.send(Err("Операция отменена".into()));
                            break;
                        }
                        if raw {
                            has_raw.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                        let mut info = AuraChunkInfo {
                            comp_len: comp.len() as u64,
                            orig_len,
                            hash,
                            offset: 0,
                            fec_offset: 0,
                            codec,
                            nonce_index: None,
                        };
                        let comp = if let Some((key, base)) = crypto.as_ref() {
                            let Some(nonce_index) = id
                                .checked_sub(base_chunk)
                                .and_then(|seq| u64::try_from(seq).ok())
                                .and_then(|seq| nonce_start_index.checked_add(seq))
                            else {
                                failed.store(true, std::sync::atomic::Ordering::SeqCst);
                                let _ = res_tx.send(Err("Счётчик nonce .aura переполнен".into()));
                                break;
                            };
                            info.nonce_index = Some(nonce_index);
                            match aead_seal(
                                key,
                                &chunk_nonce(base, nonce_index),
                                info.hash.as_slice(),
                                &comp,
                            ) {
                                Ok(comp) => comp,
                                Err(error) => {
                                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                                    let _ = res_tx.send(Err(error));
                                    break;
                                }
                            }
                        } else {
                            comp
                        };
                        info.comp_len = comp.len() as u64;
                        // Раунд 58: FEC-кодирование переехало из потока писателя
                        // в воркер — паритет считается параллельно со сжатием
                        // других чанков, а не последовательно после записи
                        // (на 1 ГиБ это было ≈3.5 с в одиночном потоке).
                        let fec_blob = if fec && fec_pays(info.orig_len as u64, comp.len() as u64) {
                            match profiled_fec_encode(&comp) {
                                Ok(blob) => Some(blob),
                                Err(error) => {
                                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                                    let _ = res_tx.send(Err(error));
                                    break;
                                }
                            }
                        } else {
                            None
                        };
                        if res_tx.send(Ok((id, info, comp, fec_blob))).is_err() {
                            failed.store(true, std::sync::atomic::Ordering::SeqCst);
                            break;
                        }
                    }
                }));
                if worker_result.is_err() {
                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                    let _ = res_tx.send(Err("Поток сжатия прерван".into()));
                }
            });
        }

        // сборка паков: файлы нарезаются CDC, уникальные сегменты идут в пак
        fn flush_pack(
            pack: &mut Vec<u8>,
            base_chunk: usize,
            infos: &std::sync::Mutex<Vec<AuraChunkInfo>>,
            job_tx: &std::sync::mpsc::SyncSender<(usize, Vec<u8>, Option<std::sync::Arc<Vec<u8>>>)>,
            prev_slot: &mut Option<std::sync::Arc<Vec<u8>>>,
            permit_held: &mut bool,
            failed: &std::sync::atomic::AtomicBool,
        ) -> Result<(), String> {
            if pack.is_empty() {
                return Ok(());
            }
            if !*permit_held {
                return Err("Внутренняя ошибка окна упаковки".into());
            }
            let seq = {
                let mut g = infos.lock_recover();
                g.push(AuraChunkInfo {
                    comp_len: 0,
                    orig_len: pack.len() as u32,
                    hash: [0; 32],
                    offset: 0,
                    fec_offset: 0,
                    codec: 0,
                    nonce_index: None,
                });
                base_chunk + g.len() - 1
            };
            let data = std::mem::take(pack);
            pack.reserve(PACK_TARGET + CDC_MAX);
            // Раунд 58 (20): нечётные seq ссылаются на хвост предыдущего чанка
            let history = if seq % 2 == 1 { prev_slot.take() } else { None };
            let snapshot = solid_chunk_snapshot(seq, &data);
            job_tx.send((seq, data, history)).map_err(|_| {
                failed.store(true, std::sync::atomic::Ordering::SeqCst);
                "Пул сжатия остановлен".to_string()
            })?;
            *prev_slot = snapshot;
            *permit_held = false;
            Ok(())
        }

        report_progress("", "Упаковка", None, false);
        let mut pack: Vec<u8> = Vec::with_capacity(PACK_TARGET + CDC_MAX);
        let mut pack_permit_held = false;
        let mut prev_slot: Option<std::sync::Arc<Vec<u8>>> = None;
        for (rel, is_dir, path, mtime, size) in entries {
            if progress_reporter.is_cancelled() {
                failed.store(true, std::sync::atomic::Ordering::SeqCst);
                return Err("Операция отменена".into());
            }
            if failed.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("Упаковка остановлена".into());
            }
            if rel.len() > 65535 {
                failed.store(true, std::sync::atomic::Ordering::SeqCst);
                return Err(format!("Слишком длинное имя записи: {rel}"));
            }
            if *is_dir {
                files_out.push(AuraFileRef {
                    name: rel.clone(),
                    is_dir: true,
                    precomp_png: false,
                    size: 0,
                    mtime_ft: *mtime,
                    refs: Vec::new(),
                });
                report_progress(rel, "Упаковка", None, true);
                continue;
            }
            // этап 7: precomp-PNG — CDC-нарезка идёт по перепакованному блобу
            let src = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            // Размер уже снят при обходе; stat — только для записей GC,
            // где его нет. Файл мог измениться после обхода — это то же
            // допущение, что и в pack_dedup (known_size).
            let mut display_size = match *size {
                Some(size) => size,
                None => src.metadata().map_err(|e| e.to_string())?.len(),
            };
            let mut processing_size = display_size;
            report_progress_partial(rel, "Упаковка", Some(display_size), 0);
            let mut precomp = false;
            // level 0 (без Zstd) — precomp не помогает, только тратит CPU
            let precomp_src = if codec_cfg.zstd.is_some() {
                precomp_source(path, display_size)
            } else {
                None
            };
            let mut rdr: Box<dyn std::io::Read> = if let Some((blob, osz)) = precomp_src {
                processing_size = blob.len() as u64;
                display_size = osz;
                precomp = true;
                Box::new(std::io::Cursor::new(blob))
            } else {
                Box::new(src)
            };
            let mut refs: Vec<ChunkRef> = Vec::new();
            // раунд 52: внутрифайловый прогресс (dedup-путь)
            let mut read_so_far: u64 = 0;
            let mut last_report: u64 = 0;
            let mut buf: Vec<u8> = Vec::with_capacity(CDC_MAX + 256 * 1024);
            let mut eof = false;
            let mut input_permit_held = false;
            loop {
                if progress_reporter.is_cancelled() {
                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                    return Err("Операция отменена".into());
                }
                if failed.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err("Упаковка остановлена".into());
                }
                if !eof && buf.len() < CDC_MAX {
                    if !input_permit_held {
                        acquire_in_flight(&permit_rx, &failed)?;
                        input_permit_held = true;
                    }
                    let mut tmp = [0u8; 256 * 1024];
                    let n = rdr.read(&mut tmp).map_err(|e| e.to_string())?;
                    if n == 0 {
                        eof = true;
                        if buf.is_empty() && input_permit_held {
                            permit_tx
                                .send(())
                                .map_err(|_| "Поток упаковки остановлен".to_string())?;
                            input_permit_held = false;
                        }
                    } else {
                        buf.extend_from_slice(&tmp[..n]);
                        read_so_far += n as u64;
                        if read_so_far - last_report >= READ_PROGRESS_CHUNK {
                            report_progress_partial(
                                rel,
                                "Упаковка",
                                Some(display_size),
                                mapped_progress(read_so_far, processing_size, display_size),
                            );
                            last_report = read_so_far;
                        }
                    }
                    continue;
                }
                let Some(cut) = cdc_cut(&buf, eof) else {
                    // buf < CDC_MAX и не eof — значит, мы не дочитали;
                    // defensive: считаем файл кончившимся
                    eof = true;
                    if buf.is_empty() {
                        break;
                    }
                    continue;
                };
                if cut == 0 {
                    break;
                }
                let chunk: Vec<u8> = buf.drain(..cut).collect();
                // новый сегмент → в текущий пак, место фиксируется сразу
                // (одинаковые сегменты внутри одного пака тоже дедуплицируются)
                let h = *blake3::hash(&chunk).as_bytes();
                let slot = {
                    let mut g = dedup.lock_recover();
                    if let Some(&v) = g.get(&h) {
                        v
                    } else {
                        let seq = {
                            let g = infos.lock_recover();
                            base_chunk + g.len()
                        };
                        if pack.is_empty() {
                            acquire_in_flight(&permit_rx, &failed)?;
                            pack_permit_held = true;
                        }
                        let v = (seq, pack.len() as u64, cut as u32);
                        g.insert(h, v);
                        pack.extend_from_slice(&chunk);
                        if pack.len() >= PACK_TARGET {
                            flush_pack(
                                &mut pack,
                                base_chunk,
                                &infos,
                                &job_tx,
                                &mut prev_slot,
                                &mut pack_permit_held,
                                &failed,
                            )?;
                        }
                        v
                    }
                };
                refs.push(ChunkRef {
                    chunk: slot.0 as u32,
                    offset: slot.1,
                    len: slot.2,
                });
                if buf.is_empty() && input_permit_held {
                    permit_tx
                        .send(())
                        .map_err(|_| "Поток упаковки остановлен".to_string())?;
                    input_permit_held = false;
                }
            }
            files_out.push(AuraFileRef {
                name: rel.clone(),
                is_dir: false,
                precomp_png: precomp,
                size: display_size,
                mtime_ft: *mtime,
                refs,
            });
            report_progress(rel, "Упаковка", Some(display_size), true);
        }
        flush_pack(
            &mut pack,
            base_chunk,
            &infos,
            &job_tx,
            &mut prev_slot,
            &mut pack_permit_held,
            &failed,
        )?;
        // воркеры завершают оставшиеся паки, писатель дописывает всё
        drop(job_tx);
        drop(res_tx); // иначе res_rx не закроется и писатель будет ждать вечно
        save_enabled.store(true, std::sync::atomic::Ordering::Release);
        progress_reporter.report_partial(
            &save_file,
            AURA_SAVE_STAGE,
            None,
            save_bytes.load(std::sync::atomic::Ordering::Relaxed),
        );
        writer
            .join()
            .unwrap_or(Err("Поток упаковки прерван".into()))
    }) {
        Ok(pos) => pos,
        Err(error) => {
            return Err(err.lock_recover().take().unwrap_or(error));
        }
    };

    progress_reporter.report_partial(
        &save_file,
        AURA_SAVE_STAGE,
        None,
        save_bytes.load(std::sync::atomic::Ordering::Relaxed),
    );
    if let Some(e) = err.lock_recover().take() {
        return Err(e);
    }
    if failed.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Упаковка прервана".into());
    }
    Ok(DedupPacked {
        files: files_out,
        chunks: {
            let mut g = infos.lock_recover();
            std::mem::take(&mut *g)
        },
        has_raw: has_raw.load(std::sync::atomic::Ordering::SeqCst),
        has_fec: has_fec.load(std::sync::atomic::Ordering::SeqCst),
        end_pos,
    })
}

/// Упаковать с дедупликацией (этап 6) и опциональным шифрованием (этап 3).
/// Чанки нарезаются FastCDC и хранятся уникально; формат v2 с флагом
/// FLAG_HAS_DEDUP.
pub fn compress_aura_dedup_pw(
    files: &[PathBuf],
    out: &Path,
    level: u32,
    password: Option<&str>,
) -> Result<(), String> {
    compress_aura_m(files, out, level, password, CompressMethod::Hybr, true)
}

/**
 * Полная упаковка .aura: уровень + пароль + метод + дедупликация.
 *
 * `method` — Авто (best-of zstd/LZMA2 на чанк), Zstd или Lzma2;
 * `dedup` — нарезка FastCDC с дедупликацией по BLAKE3.
 */
pub fn compress_aura_m(
    files: &[PathBuf],
    out: &Path,
    level: u32,
    password: Option<&str>,
    method: CompressMethod,
    dedup: bool,
) -> Result<(), String> {
    let secret = password.map(|pw| AuraSecret::Password(pw.to_string()));
    compress_aura_secret(files, out, level, secret.as_ref(), method, dedup)
}

/// Раунд 58 (33): упаковка с явным секретом (пароль или ML-KEM-режим).
pub fn compress_aura_secret(
    files: &[PathBuf],
    out: &Path,
    level: u32,
    secret: Option<&AuraSecret>,
    method: CompressMethod,
    dedup: bool,
) -> Result<(), String> {
    let plan = plan_from_secret(secret)?;
    if dedup {
        return compress_aura_dedup_impl(files, out, level, plan, method);
    }
    compress_aura_pw_m(files, out, level, plan, method)
}

/// Раунд 58 (33): упаковка, защищённая ML-KEM-768: случайный DEK заворачивается
/// в конверт получателя (секция футера kind 2); содержимое — XChaCha20-Poly1305.
pub fn compress_aura_kem(
    files: &[PathBuf],
    out: &Path,
    level: u32,
    method: CompressMethod,
    dedup: bool,
    recipients: &[crate::kem::MlKemPublicKey],
) -> Result<(), String> {
    let plan = plan_kem(recipients)?;
    if dedup {
        return compress_aura_dedup_impl(files, out, level, Some(plan), method);
    }
    compress_aura_pw_m(files, out, level, Some(plan), method)
}

/// План шифрования упаковки (Раунд 58 (33)): ключ чанков + параметры
/// заголовка + конверт ML-KEM (если режим KEM).
struct CryptoPlan {
    params: CryptoParams,
    key: AuraKey,
    envelope: Option<Vec<u8>>,
}

fn plan_password(pw: &str) -> Result<CryptoPlan, String> {
    // Аудит 2026-12-13 (Н-5): пустой пароль — известная секрета нет,
    // такой архив нельзя создавать (fail-closed).
    if pw.is_empty() {
        return Err(
            "Пустой пароль не поддерживается: укажите пароль или создайте архив без шифрования"
                .into(),
        );
    }
    let params = CryptoParams::new()?; // Argon2
    let key = derive_key(pw, &params)?;
    Ok(CryptoPlan {
        params,
        key,
        envelope: None,
    })
}

fn plan_kem(recipients: &[crate::kem::MlKemPublicKey]) -> Result<CryptoPlan, String> {
    let params = CryptoParams::with_mode(CryptoMode::MlKem768)?;
    // Раунд 58 (37): мультикапсула — payload u8 alg, u8 count, записи
    let (dek, envelope) = crate::kem::build_envelope(recipients, &params.salt)?;
    Ok(CryptoPlan {
        params,
        key: dek,
        envelope: Some(envelope),
    })
}

fn plan_from_secret(secret: Option<&AuraSecret>) -> Result<Option<CryptoPlan>, String> {
    match secret {
        None => Ok(None),
        Some(AuraSecret::Password(pw)) => Ok(Some(plan_password(pw)?)),
        // Раунд 58 (48): упаковка по секретному ключу — публичный выводится
        // из seed (как при перепаковке GC). Раньше здесь была ошибка
        // «нужен публичный ключ» и ML-KEM-архив нельзя было создать из GUI.
        Some(AuraSecret::MlKem(sk)) => {
            let pk = crate::kem::public_of(sk)?;
            Ok(Some(plan_kem(&[pk])?))
        }
        // Раунд 58 (57), аудит K-8: архив для чужого публичного ключа
        Some(AuraSecret::MlKemPk(pk)) => Ok(Some(plan_kem(std::slice::from_ref(pk))?)),
    }
}

fn compress_aura_dedup_impl(
    files: &[PathBuf],
    out: &Path,
    level: u32,
    plan: Option<CryptoPlan>,
    method: CompressMethod,
) -> Result<(), String> {
    if files.is_empty() {
        return Err("Нет файлов для упаковки".into());
    }
    let mut entries = collect_entries(files)?;
    entries.sort_by(|a, b| {
        let ka = ext_key(&a.0);
        let kb = ext_key(&b.0);
        ka.cmp(&kb).then_with(|| a.0.cmp(&b.0))
    });
    let codec_cfg = codec_cfg_for(level, method);
    let crypto_params = plan.as_ref().map(|p| p.params.clone());
    let crypto_flags = if crypto_params.is_some() {
        FLAG_ENCRYPTED
    } else {
        0
    };
    let crypto_ctx: Option<(AuraKey, [u8; 24])> =
        plan.as_ref().map(|p| (p.key.clone(), p.params.nonce_base));
    let kem_envelope = plan.as_ref().and_then(|p| p.envelope.clone());

    // Раунд 58 (77): диск назначения проверяется ДО многочасовой работы
    preflight_single(out, &entries)?;

    let tmp = tmp_aura_path(out);
    let _ = std::fs::remove_file(&tmp);
    let header_len: u64 = if crypto_params.is_some() {
        CRYPTO_HDR_SIZE
    } else {
        0
    };
    {
        let mut tf = File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        use std::io::Write as _;
        if let Some(cp) = &crypto_params {
            tf.write_all(&cp.to_bytes()).map_err(|e| e.to_string())?;
        }
    }
    // Раунд 58 (77): большой tmp при ошибке НЕ удаляется — переименовывается
    // в *.tmprescue_* (часы работы не теряются)
    let guard = crate::disk::TmpGuard(tmp.clone());

    let packed = pack_dedup(
        &entries,
        codec_cfg,
        crypto_ctx.clone(),
        0,
        0,
        true,
        Default::default(),
        &tmp,
        header_len,
        None,
    )?;

    // раунд 53: FEC-флаг — только если FEC-чанки реально есть
    // (сырые чанки без FEC, несжимаемые архивы не раздуваются)
    let flags = crypto_flags
        | if packed.has_fec { FLAG_HAS_FEC } else { 0 }
        | FLAG_HAS_DEDUP
        | if packed.has_raw {
            FLAG_HAS_RAW_CHUNKS
        } else {
            0
        };
    let total_orig = total_original_size(&packed.files)?;

    let progress_reporter = ProgressReporter::capture();
    let output_name = aura_progress_name(out);
    // build_footer собирает в памяти индекс и футер: байтов записи ещё нет,
    // честной доли нет. Раньше здесь молча висели «99%» на всё время сборки.
    progress_reporter.report_partial(&output_name, AURA_INDEX_STAGE, None, packed.end_pos);
    // Раунд 58 (33): конверт ML-KEM переносится в футер как секция kind 2
    let carried_env = kem_envelope.as_ref().map(|payload| FooterSection {
        kind: FOOTER_SEC_CRYPTO_ENVELOPE,
        payload: payload.clone(),
    });
    let pack_key = crypto_ctx.as_ref().map(|(k, _)| k);
    let (footer_plain, env_range) = build_footer(
        &packed.files,
        &packed.chunks,
        &[],
        carried_env.as_slice(),
        footer_write_version(pack_key),
    )?;
    let footer = finalize_footer(&footer_plain, &env_range, pack_key)?;
    let save_enabled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let save_bytes = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(packed.end_pos));
    let mut save_progress = SaveProgress::new(
        progress_reporter.clone(),
        save_enabled,
        save_bytes,
        output_name.clone(),
    );
    let mut output_pos = packed.end_pos;
    let mut out_f = File::options()
        .append(true)
        .open(&guard.0)
        .map_err(|e| format!("{}: {e}", guard.0.display()))?;
    progress_reporter.report_partial(&output_name, AURA_SAVE_STAGE, None, packed.end_pos);
    let footer_offset = packed.end_pos;
    profiled_write_with_progress(&mut out_f, &footer, &mut output_pos, 0, &mut save_progress)
        .map_err(|e| e.to_string())?;
    let footer_hash = footer_mac(&footer, pack_key);
    let trailer = build_trailer(
        footer.len() as u64,
        footer_offset,
        total_orig,
        &footer_hash,
        flags,
        footer_write_version(pack_key),
    )?;
    profiled_write_with_progress(&mut out_f, &trailer, &mut output_pos, 0, &mut save_progress)
        .map_err(|e| e.to_string())?;
    progress_reporter.report_partial(&output_name, AURA_SYNC_STAGE, None, output_pos);
    archive_sync_all(&out_f).map_err(|e| e.to_string())?;
    drop(out_f);
    progress_reporter.report_partial(&output_name, AURA_FINALIZE_STAGE, None, output_pos);
    let renamed = std::fs::rename(&guard.0, out)
        .map_err(|e| format!("{} → {}: {e}", tmp.display(), out.display()));
    if renamed.is_ok() {
        std::mem::forget(guard);
    }
    renamed?;
    Ok(())
}

/// Snapshot для истории solid-чанков: следующий нечётный чанк ссылается
/// только на чётный, поэтому для нечётного seq копия 32 МиБ не нужна.
fn solid_chunk_snapshot(seq: usize, data: &[u8]) -> Option<std::sync::Arc<Vec<u8>>> {
    seq.is_multiple_of(2)
        .then(|| std::sync::Arc::new(data.to_vec()))
}

/// Упаковать с шифрованием (этап 3): Some(пароль) — чанки зашифрованы
/// XChaCha20-Poly1305, ключ — Argon2id.
/// Результат конвейера упаковки.
struct PackedOut {
    files: Vec<AuraFileRef>,
    chunks: Vec<AuraChunkInfo>,
    has_raw: bool,
    has_fec: bool,
    end_pos: u64,
}

/// CORE-01: конвейер упаковки. Читающий поток нарезает чанки и раздаёт их
/// пулу воркеров (каждый со своим переиспользуемым Compressor); писатель
/// пишет готовые чанки строго в порядке seq в `sink_path` начиная с
/// `sink_start` (этап 4: тот же конвейер дописывает чанки в существующий
/// архив — append-only).
fn pack_entries(
    entries: &[AuraEntry],
    codec_cfg: CodecCfg,
    crypto: Option<(AuraKey, [u8; 24])>,
    base_chunk: usize,
    nonce_start_index: u64,
    fec: bool,
    sink_path: &Path,
    sink_start: u64,
    trailer_copy: Option<[u8; TRAILER_SIZE]>,
) -> Result<PackedOut, String> {
    let mut files_out: Vec<AuraFileRef> = Vec::with_capacity(entries.len());
    let mut buf: Vec<u8> = Vec::with_capacity(CHUNK_TARGET + 64 * 1024);
    let mut buf_offset: u64 = 0;
    let mut read_permit_held = false;

    let infos: std::sync::Arc<std::sync::Mutex<Vec<AuraChunkInfo>>> = Default::default();
    let has_raw = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let failed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let has_fec = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let err: std::sync::Arc<std::sync::Mutex<Option<String>>> = Default::default();
    let progress_reporter = ProgressReporter::capture();
    let save_file = aura_progress_name(sink_path);
    let save_enabled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let save_bytes = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let end_pos: u64 = match std::thread::scope(|s| -> Result<u64, String> {
        let mut prev_slot2: Option<std::sync::Arc<Vec<u8>>> = None;
        // Строгое окно num_workers*2 охватывает частично читаемый чанк,
        // задания воркеров, результаты и reorder map до ordered write.
        let n_workers = workers();
        let cap = n_workers.saturating_mul(2).max(1);
        let (permit_tx, permit_rx) = new_in_flight_window(cap);
        let (job_tx, job_rx) =
            std::sync::mpsc::sync_channel::<(usize, Vec<u8>, Option<std::sync::Arc<Vec<u8>>>)>(cap);
        let job_rx = std::sync::Arc::new(std::sync::Mutex::new(job_rx));
        let (res_tx, res_rx) = std::sync::mpsc::sync_channel::<
            Result<(usize, AuraChunkInfo, Vec<u8>, Option<Vec<u8>>), String>,
        >(cap);

        // Писатель держит reorder map в пределах credits и сразу пишет
        // каждый освободившийся последовательный чанк (+ его FEC).
        let writer = {
            let infos = infos.clone();
            let err = err.clone();
            let failed = failed.clone();
            let has_fec = has_fec.clone();
            let permit_release = permit_tx.clone();
            let sink_path = sink_path.to_path_buf();
            let trailer_copy = trailer_copy;
            let reporter = progress_reporter.clone();
            let enabled = save_enabled.clone();
            let bytes = save_bytes.clone();
            let file = save_file.clone();
            let cancel_reporter = reporter.clone();
            s.spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || -> Result<u64, String> {
                        let mut wf = File::options()
                            .write(true)
                            .open(&sink_path)
                            .map_err(|e| format!("{}: {e}", sink_path.display()))?;
                        use std::io::{Seek, Write as _};
                        wf.seek(SeekFrom::Start(sink_start))
                            .map_err(|e| e.to_string())?;
                        let mut next = 0usize;
                        let mut pos = sink_start;
                        let mut save_progress = SaveProgress::new(reporter, enabled, bytes, file);
                        let mut written = 0usize;
                        let mut last_copy = sink_start;
                        let mut pending: std::collections::BTreeMap<
                            usize,
                            (AuraChunkInfo, Vec<u8>, Option<Vec<u8>>),
                        > = Default::default();
                        loop {
                            if cancel_reporter.is_cancelled() {
                                failed.store(true, std::sync::atomic::Ordering::SeqCst);
                                return Err("Операция отменена".into());
                            }
                            match res_rx.recv() {
                                Ok(Ok((seq, info, comp, fec_blob))) => {
                                    // Раунд 58 (77), стресс-тест: creditwindow
                                    // освобождается по факту ГОТОВОГО
                                    // результата, а не записи (раньше один
                                    // тяжёлый чанк глотал окно: ридер блок,
                                    // воркеры простаивали, temp замирал).
                                    // pending ограничен пулом (по результату
                                    // на воркера) — память не растёт. Сбой
                                    // отправки не критичен: при панике/отмене
                                    // читателя его сторона окна закрывается,
                                    // writer обязан дописать готовый чанк.
                                    let _ = permit_release.send(());
                                    push_ordered_result(
                                        &mut pending,
                                        &mut next,
                                        seq,
                                        (info, comp, fec_blob),
                                        |seq, (mut info, comp, fec_blob)| {
                                            info.offset = pos;
                                            // FEC остается совместимым: parity-блок
                                            // записывается сразу после compressed bytes
                                            // (сам блоб теперь считает воркер).
                                            let blob = fec_blob;
                                            if blob.is_some() {
                                                has_fec.store(
                                                    true,
                                                    std::sync::atomic::Ordering::SeqCst,
                                                );
                                                info.fec_offset = pos + comp.len() as u64;
                                            }
                                            profiled_write_with_progress(
                                                &mut wf,
                                                &comp,
                                                &mut pos,
                                                sink_start,
                                                &mut save_progress,
                                            )
                                            .map_err(|e| e.to_string())?;
                                            if let Some(blob) = blob {
                                                profiled_write_with_progress(
                                                    &mut wf,
                                                    &blob,
                                                    &mut pos,
                                                    sink_start,
                                                    &mut save_progress,
                                                )
                                                .map_err(|e| e.to_string())?;
                                            }
                                            let mut chunks = infos.lock_recover();
                                            let slot = chunks.get_mut(seq).ok_or_else(|| {
                                                "Отсутствует метадата записанного чанка".to_string()
                                            })?;
                                            *slot = info;
                                            drop(chunks);
                                            written += 1;
                                            // append-only: после записи чанка
                                            // сохраняем валидный trailer для recovery.
                                            if let Some(tr) = &trailer_copy {
                                                if written.is_multiple_of(32)
                                                    || pos.saturating_sub(last_copy)
                                                        >= 16 * 1024 * 1024
                                                {
                                                    profiled_write_with_progress(
                                                        &mut wf,
                                                        tr,
                                                        &mut pos,
                                                        sink_start,
                                                        &mut save_progress,
                                                    )
                                                    .map_err(|e| e.to_string())?;
                                                    last_copy = pos;
                                                }
                                            }
                                            // Раунд 58 (77): кредит читателю уже выдан
                                            // по факту результата (выше)
                                            Ok(())
                                        },
                                    )?;
                                }
                                Ok(Err(error)) => return Err(error),
                                Err(_) => break, // все воркеры закончили
                            }
                        }
                        if !pending.is_empty() {
                            return Err("Поток результатов завершился с пропущенным чанком".into());
                        }
                        wf.flush().map_err(|e| e.to_string())?;
                        Ok(pos)
                    },
                ))
                .unwrap_or_else(|_| Err("Поток записи прерван".into()));
                if let Err(error) = &result {
                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                    let mut slot = err.lock_recover();
                    if slot.is_none() {
                        *slot = Some(error.clone());
                    }
                }
                result
            })
        };

        // пул компрессоров (compression + шифрование)
        let crypto = std::sync::Arc::new(crypto);
        for _ in 0..n_workers {
            let job_rx = job_rx.clone();
            let res_tx = res_tx.clone();
            let failed = failed.clone();
            let has_raw = has_raw.clone();
            let crypto = crypto.clone();
            let cancel_reporter = progress_reporter.clone();
            s.spawn(move || {
                let worker_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    loop {
                        let job = job_rx.lock_recover().recv();
                        let Ok((seq, data, history)) = job else { break };
                        if failed.load(std::sync::atomic::Ordering::SeqCst) {
                            break;
                        }
                        if cancel_reporter.is_cancelled() {
                            failed.store(true, std::sync::atomic::Ordering::SeqCst);
                            let _ = res_tx.send(Err("Операция отменена".into()));
                            break;
                        }
                        let orig_len = data.len() as u32;
                        let (comp, codec, raw, hash) =
                            match compress_chunk_owned(data, history, &codec_cfg) {
                                Ok(result) => result,
                                Err(error) => {
                                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                                    let _ = res_tx.send(Err(error));
                                    break;
                                }
                            };
                        if cancel_reporter.is_cancelled() {
                            failed.store(true, std::sync::atomic::Ordering::SeqCst);
                            let _ = res_tx.send(Err("Операция отменена".into()));
                            break;
                        }
                        if raw {
                            has_raw.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                        let mut info = AuraChunkInfo {
                            comp_len: comp.len() as u64,
                            orig_len,
                            hash,
                            offset: 0,
                            fec_offset: 0,
                            codec,
                            nonce_index: None,
                        };
                        // v4 stores an append-unique counter per chunk; v1-v3
                        // remain readable with their legacy global chunk indices.
                        let comp = if let Some((key, base)) = crypto.as_ref() {
                            let Some(nonce_index) = u64::try_from(seq)
                                .ok()
                                .and_then(|seq| nonce_start_index.checked_add(seq))
                            else {
                                failed.store(true, std::sync::atomic::Ordering::SeqCst);
                                let _ = res_tx.send(Err("Счётчик nonce .aura переполнен".into()));
                                break;
                            };
                            info.nonce_index = Some(nonce_index);
                            match aead_seal(
                                key,
                                &chunk_nonce(base, nonce_index),
                                info.hash.as_slice(),
                                &comp,
                            ) {
                                Ok(comp) => comp,
                                Err(error) => {
                                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                                    let _ = res_tx.send(Err(error));
                                    break;
                                }
                            }
                        } else {
                            comp
                        };
                        info.comp_len = comp.len() as u64;
                        // Раунд 58: FEC-кодирование в воркере (см. solid-путь).
                        let fec_blob = if fec && fec_pays(info.orig_len as u64, comp.len() as u64) {
                            match profiled_fec_encode(&comp) {
                                Ok(blob) => Some(blob),
                                Err(error) => {
                                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                                    let _ = res_tx.send(Err(error));
                                    break;
                                }
                            }
                        } else {
                            None
                        };
                        if res_tx.send(Ok((seq, info, comp, fec_blob))).is_err() {
                            failed.store(true, std::sync::atomic::Ordering::SeqCst);
                            break;
                        }
                    }
                }));
                if worker_result.is_err() {
                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                    let _ = res_tx.send(Err("Поток сжатия прерван".into()));
                }
            });
        }

        report_progress("", "Упаковка", None, false);
        // (записи добавляются в files_out с уже готовыми ссылками)
        for (rel, is_dir, path, mtime, known_size) in entries {
            if progress_reporter.is_cancelled() {
                failed.store(true, std::sync::atomic::Ordering::SeqCst);
                return Err("Операция отменена".into());
            }
            if failed.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("Упаковка остановлена".into());
            }
            // имя записи в индексе — u16-длина: сверхдлинные пути отбраковываем
            if rel.len() > 65535 {
                failed.store(true, std::sync::atomic::Ordering::SeqCst);
                return Err(format!("Слишком длинное имя записи: {rel}"));
            }
            if *is_dir {
                files_out.push(AuraFileRef {
                    name: rel.clone(),
                    is_dir: true,
                    precomp_png: false,
                    size: 0,
                    mtime_ft: *mtime,
                    refs: Vec::new(),
                });
                report_progress(rel, "Упаковка", None, true);
                continue;
            }
            let mut src = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            // Размер уже снят обходом collect_entries: повторный stat на
            // каждый файл (20k+ записей) не нужен. None — fallback для
            // записей, собранных не обходом (например, GC из индекса).
            let mut size = match *known_size {
                Some(size) => size,
                None => src.metadata().map_err(|e| e.to_string())?.len(),
            };
            let mut orig_size = size;
            let mut processing_size = size;
            report_progress_partial(rel, "Упаковка", Some(orig_size), 0);
            let mut precomp = false;
            // этап 7: precomp-PNG — читаем целиком и перепаковываем IDAT
            let mut mem: Option<std::io::Cursor<Vec<u8>>> = None;
            // level 0 (без Zstd) — precomp не помогает, только тратит CPU
            let precomp_src = if codec_cfg.zstd.is_some() {
                precomp_source(path, size)
            } else {
                None
            };
            if let Some((blob, osz)) = precomp_src {
                size = blob.len() as u64;
                processing_size = size;
                orig_size = osz;
                precomp = true;
                mem = Some(std::io::Cursor::new(blob));
            }
            let mut refs: Vec<ChunkRef> = Vec::new();
            let mut done: u64 = 0;
            // раунд 52: внутрифайловый прогресс — на одно-двух больших файлах
            // иначе 0% и «время неизвестно» до конца первого файла
            let mut last_report: u64 = 0;
            while done < size {
                if progress_reporter.is_cancelled() {
                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                    return Err("Операция отменена".into());
                }
                if failed.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err("Упаковка остановлена".into());
                }
                // чанк полон — отдаём пулу на сжатие (CORE-01)
                if buf.len() as u64 - buf_offset >= CHUNK_TARGET as u64 {
                    let take = (buf.len() as u64 - buf_offset) as usize;
                    let can_move = buf_offset == 0 && take == buf.len();
                    // Полный чанк чаще всего совпадает со всем буфером:
                    // передаём его worker-у move'ом, без 32-МиБ копии,
                    // и сразу ставим на место пустой буфер той же ёмкости.
                    // Защитная ветка сохраняет прежнюю семантику на случай
                    // непрерывного хвоста в будущем.
                    let data = if can_move {
                        std::mem::replace(&mut buf, Vec::with_capacity(CHUNK_TARGET + 64 * 1024))
                    } else {
                        buf[buf_offset as usize..].to_vec()
                    };
                    let seq = {
                        let mut g = infos.lock_recover();
                        g.push(AuraChunkInfo {
                            comp_len: 0,
                            orig_len: take as u32,
                            hash: [0; 32],
                            offset: 0,
                            fec_offset: 0,
                            codec: 0,
                            nonce_index: None,
                        });
                        g.len() - 1
                    };
                    // Раунд 58 (20): нечётные seq ссылаются на хвост предыдущего
                    let history = if seq % 2 == 1 {
                        prev_slot2.take()
                    } else {
                        None
                    };
                    let snapshot = solid_chunk_snapshot(seq, &data);
                    job_tx.send((seq, data, history)).map_err(|_| {
                        failed.store(true, std::sync::atomic::Ordering::SeqCst);
                        "Пул сжатия остановлен".to_string()
                    })?;
                    prev_slot2 = snapshot;
                    read_permit_held = false;
                    if can_move {
                        buf_offset = 0;
                    } else {
                        buf_offset += take as u64;
                        if buf_offset == buf.len() as u64 {
                            buf.clear();
                            buf_offset = 0;
                        }
                    }
                }
                if !read_permit_held {
                    acquire_in_flight(&permit_rx, &failed)?;
                    read_permit_held = true;
                }
                let free = (CHUNK_TARGET as u64 - (buf.len() as u64 - buf_offset)) as usize;
                let want = free
                    .min(READ_PROGRESS_CHUNK as usize)
                    .min((size - done) as usize);
                let start = buf.len();
                buf.resize(start + want, 0);
                match mem.as_mut() {
                    Some(cur) => {
                        profiled_read_exact(cur, &mut buf[start..]).map_err(|e| e.to_string())?
                    }
                    None => profiled_read_exact(&mut src, &mut buf[start..])
                        .map_err(|e| e.to_string())?,
                }
                done += want as u64;
                if done < size && done - last_report >= READ_PROGRESS_CHUNK {
                    report_progress_partial(
                        rel,
                        "Упаковка",
                        Some(orig_size),
                        mapped_progress(done, processing_size, orig_size),
                    );
                    last_report = done;
                }
                let chunk_idx = (base_chunk + infos.lock_recover().len()) as u32;
                refs.push(ChunkRef {
                    chunk: chunk_idx,
                    offset: start as u64 - buf_offset,
                    len: want as u32,
                });
            }
            files_out.push(AuraFileRef {
                name: rel.clone(),
                is_dir: false,
                precomp_png: precomp,
                size: orig_size,
                mtime_ft: *mtime,
                refs,
            });
            report_progress(rel, "Упаковка", Some(orig_size), true);
        }
        // последний чанк
        if buf.len() as u64 > buf_offset {
            let take = (buf.len() as u64 - buf_offset) as usize;
            let data = if buf_offset == 0 {
                std::mem::take(&mut buf)
            } else {
                buf[buf_offset as usize..].to_vec()
            };
            if !read_permit_held {
                return Err("Внутренняя ошибка окна упаковки".into());
            }
            let seq = {
                let mut g = infos.lock_recover();
                g.push(AuraChunkInfo {
                    comp_len: 0,
                    orig_len: take as u32,
                    hash: [0; 32],
                    offset: 0,
                    fec_offset: 0,
                    codec: 0,
                    nonce_index: None,
                });
                g.len() - 1
            };
            let history = if seq % 2 == 1 {
                prev_slot2.take()
            } else {
                None
            };
            // Последний чанк: следующего нет, snapshot истории не нужен
            // (history.take() выше уже освободил предыдущий).
            debug_assert!(prev_slot2.is_none());
            job_tx.send((seq, data, history)).map_err(|_| {
                failed.store(true, std::sync::atomic::Ordering::SeqCst);
                "Пул сжатия остановлен".to_string()
            })?;
            read_permit_held = false;
        }
        // воркеры завершают оставшиеся чанки, писатель дописывает всё
        drop(job_tx);
        drop(res_tx); // иначе res_rx не закроется и писатель будет ждать вечно
        save_enabled.store(true, std::sync::atomic::Ordering::Release);
        progress_reporter.report_partial(
            &save_file,
            AURA_SAVE_STAGE,
            None,
            save_bytes.load(std::sync::atomic::Ordering::Relaxed),
        );
        writer
            .join()
            .unwrap_or(Err("Поток упаковки прерван".into()))
    }) {
        Ok(pos) => pos,
        Err(error) => {
            return Err(err.lock_recover().take().unwrap_or(error));
        }
    };

    progress_reporter.report_partial(
        &save_file,
        AURA_SAVE_STAGE,
        None,
        save_bytes.load(std::sync::atomic::Ordering::Relaxed),
    );
    if let Some(e) = err.lock_recover().take() {
        return Err(e);
    }
    let chunks_out = std::sync::Arc::try_unwrap(infos)
        .map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
        .unwrap_or_default();
    if chunks_out.iter().any(|c| c.comp_len == 0) {
        return Err("Внутренняя ошибка упаковки (чанк не сжат)".into());
    }
    Ok(PackedOut {
        files: files_out,
        chunks: chunks_out,
        has_raw: has_raw.load(std::sync::atomic::Ordering::SeqCst),
        has_fec: has_fec.load(std::sync::atomic::Ordering::SeqCst),
        end_pos,
    })
}

/// Упаковать с шифрованием (этап 3): Some(пароль) — чанки зашифрованы
/// XChaCha20-Poly1305, ключ — Argon2id.
pub fn compress_aura_pw(
    files: &[PathBuf],
    out: &Path,
    level: u32,
    password: Option<&str>,
) -> Result<(), String> {
    compress_aura_pw_m(
        files,
        out,
        level,
        password.map(plan_password).transpose()?,
        CompressMethod::Hybr,
    )
}

fn compress_aura_pw_m(
    files: &[PathBuf],
    out: &Path,
    level: u32,
    plan: Option<CryptoPlan>,
    method: CompressMethod,
) -> Result<(), String> {
    if files.is_empty() {
        return Err("Нет файлов для упаковки".into());
    }
    let mut entries = collect_entries(files)?;
    // CORE-03: сортировка по типу — однотипные данные попадают в общий
    // solid-словарь Zstd (было: по имени, исходники вперемешку с медиа)
    entries.sort_by(|a, b| {
        let ka = ext_key(&a.0);
        let kb = ext_key(&b.0);
        ka.cmp(&kb).then_with(|| a.0.cmp(&b.0))
    });
    // CORE-02: уровень 0 — чанки БЕЗ сжатия (raw), CPU не тратится
    let codec_cfg = codec_cfg_for(level, method);
    // Этап 3: шифрование — заголовок KDF пишется в НАЧАЛО файла, чанки
    // зашифровываются в воркерах; криптоконтекст передаётся в пул.
    let crypto_params = plan.as_ref().map(|p| p.params.clone());
    let crypto_flags = if crypto_params.is_some() {
        FLAG_ENCRYPTED
    } else {
        0
    };
    let crypto_ctx: Option<(AuraKey, [u8; 24])> =
        plan.as_ref().map(|p| (p.key.clone(), p.params.nonce_base));
    let kem_envelope = plan.as_ref().and_then(|p| p.envelope.clone());

    // Раунд 58 (77): диск назначения проверяется ДО многочасовой работы
    preflight_single(out, &entries)?;

    // атомарная запись: пишем во временный файл и переименовываем в конце.
    // Иначе обрыв упаковки (сбой/закрытие процесса) оставляет битый .aura
    let tmp = tmp_aura_path(out);
    let _ = std::fs::remove_file(&tmp);
    // создать tmp заранее: заголовок шифрования записывается сразу
    let header_len: u64 = if crypto_params.is_some() {
        CRYPTO_HDR_SIZE
    } else {
        0
    };
    {
        let mut tf = File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        use std::io::Write as _;
        if let Some(cp) = &crypto_params {
            tf.write_all(&cp.to_bytes()).map_err(|e| e.to_string())?;
        }
    }
    // RAII-guard: при любом выходе с ошибкой (?) до rename недописанный
    // tmp (могут быть гигабайты) удаляется; после успешного rename — нет
    // Раунд 58 (77): большой tmp при ошибке НЕ удаляется — переименовывается
    // в *.tmprescue_* (часы работы не теряются)
    let guard = crate::disk::TmpGuard(tmp.clone());

    let packed = pack_entries(
        &entries,
        codec_cfg,
        crypto_ctx.clone(),
        0,
        0,
        true,
        &tmp,
        header_len,
        None,
    )?;

    // раунд 53: флаг FEC — только при наличии FEC-чанков
    let flags = crypto_flags
        | if packed.has_fec { FLAG_HAS_FEC } else { 0 }
        | if packed.has_raw {
            FLAG_HAS_RAW_CHUNKS
        } else {
            0
        };
    let total_orig = total_original_size(&packed.files)?;

    let progress_reporter = ProgressReporter::capture();
    let output_name = aura_progress_name(out);
    // build_footer собирает в памяти индекс и футер: байтов записи ещё нет,
    // честной доли нет. Раньше здесь молча висели «99%» на всё время сборки.
    progress_reporter.report_partial(&output_name, AURA_INDEX_STAGE, None, packed.end_pos);
    // Раунд 58 (33): конверт ML-KEM переносится в футер как секция kind 2
    let carried_env = kem_envelope.as_ref().map(|payload| FooterSection {
        kind: FOOTER_SEC_CRYPTO_ENVELOPE,
        payload: payload.clone(),
    });
    let pack_key = crypto_ctx.as_ref().map(|(k, _)| k);
    let (footer_plain, env_range) = build_footer(
        &packed.files,
        &packed.chunks,
        &[],
        carried_env.as_slice(),
        footer_write_version(pack_key),
    )?;
    let footer = finalize_footer(&footer_plain, &env_range, pack_key)?;
    let save_enabled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let save_bytes = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(packed.end_pos));
    let mut save_progress = SaveProgress::new(
        progress_reporter.clone(),
        save_enabled,
        save_bytes,
        output_name.clone(),
    );
    let mut output_pos = packed.end_pos;
    let mut out_f = File::options()
        .append(true)
        .open(&guard.0)
        .map_err(|e| format!("{}: {e}", guard.0.display()))?;
    progress_reporter.report_partial(&output_name, AURA_SAVE_STAGE, None, packed.end_pos);
    let footer_offset = packed.end_pos;
    profiled_write_with_progress(&mut out_f, &footer, &mut output_pos, 0, &mut save_progress)
        .map_err(|e| e.to_string())?;
    let footer_hash = footer_mac(&footer, pack_key);
    let trailer = build_trailer(
        footer.len() as u64,
        footer_offset,
        total_orig,
        &footer_hash,
        flags,
        footer_write_version(pack_key),
    )?;
    profiled_write_with_progress(&mut out_f, &trailer, &mut output_pos, 0, &mut save_progress)
        .map_err(|e| e.to_string())?;
    progress_reporter.report_partial(&output_name, AURA_SYNC_STAGE, None, output_pos);
    archive_sync_all(&out_f).map_err(|e| e.to_string())?;
    drop(out_f);
    progress_reporter.report_partial(&output_name, AURA_FINALIZE_STAGE, None, output_pos);
    // успех — атомарно подменяем целевой файл; guard гасим до rename
    let renamed = std::fs::rename(&guard.0, out)
        .map_err(|e| format!("{} → {}: {e}", tmp.display(), out.display()));
    if renamed.is_ok() {
        std::mem::forget(guard);
    }
    renamed?;
    // После подмены файла прогресс больше не шлём: операция уже завершена,
    // а событие «Упаковка» откатывало бы подпись с «Завершения» назад.
    Ok(())
}

// ---------------------------------------------------------------------
// Append-only (этап 4): добавление файлов без пересборки
// ---------------------------------------------------------------------

/// Добавить файлы в существующий .aura без пересборки архива.
///
/// Схема (crash-safe):
/// 1) в КОНЕЦ файла дописывается резервная копия текущего футера+трейлера
///    (fsync) — при любом обрыве старое содержимое остаётся читаемым;
/// 2) новые чанки дописываются следом (v2: явные смещения чанков позволяют
///    не заботиться о непрерывности цепочки);
/// 3) в конец пишется объединённый футер + новый трейлер — с этого момента
///    читается новое содержимое.
/// Обрыв на любом шаге: последний трейлер бит → open_index находит
/// резервный трейлер обратным сканом и видит архив до добавления.
/// Дубликаты имён: новая запись заменяет старую.
/// Подготовить архив к append: сохранить хвост (он может содержать данные
/// оборванного append), дописать резервную копию принятого футера/трейлера и
/// fsync до появления новых зашифрованных чанков. Смещение EOF монотонно
/// растёт между попытками и участвует в выделении v4 nonce counters.
fn prepare_append(
    path: &Path,
    index: &AuraIndex,
    (fo, fl): (u64, u64),
    key: Option<&AuraKey>,
) -> Result<(u64, [u8; TRAILER_SIZE], u64), String> {
    let file_len = std::fs::metadata(path)
        .map(|m| m.len())
        .map_err(|e| e.to_string())?;
    let keep = fo
        .checked_add(fl)
        .and_then(|v| v.checked_add(TRAILER_SIZE as u64))
        .ok_or("Повреждённый индекс .aura (позиция трейлера)")?;
    if keep > file_len {
        return Err("Повреждённый индекс .aura (трейлер вне файла)".into());
    }
    let chunk_count = u64::try_from(index.chunks.len())
        .map_err(|_| "Число чанков .aura вне адресного пространства")?;
    let nonce_start_index = file_len
        .checked_add(chunk_count)
        .ok_or("Счётчик nonce .aura переполнен")?;
    let sink_start = file_len
        .checked_add(fl)
        .and_then(|end| end.checked_add(TRAILER_SIZE as u64))
        .ok_or("Позиция новых данных .aura переполнена")?;
    let footer_len =
        usize::try_from(fl).map_err(|_| "Размер футера .aura вне адресного пространства")?;
    let mut footer = Vec::new();
    footer
        .try_reserve_exact(footer_len)
        .map_err(|_| "Не удалось выделить резервную копию футера .aura")?;
    footer.resize(footer_len, 0);

    let mut f = File::options()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    use std::io::{Read as _, Seek, Write as _};
    if f.seek(SeekFrom::End(0)).map_err(|e| e.to_string())? != file_len {
        return Err("Архив .aura изменился во время append".into());
    }
    // The accepted footer may be behind an interrupted append tail.
    f.seek(SeekFrom::Start(fo)).map_err(|e| e.to_string())?;
    f.read_exact(&mut footer).map_err(|e| e.to_string())?;
    // Футер копируется байт-в-байт — версия трейлера обязана совпадать
    // с версией скопированного футера (v5 plain или v6 blob).
    let trailer = build_trailer(
        fl,
        fo,
        index.total_orig,
        &footer_mac(&footer, key),
        index.flags,
        index.footer_version,
    )?;
    if f.seek(SeekFrom::End(0)).map_err(|e| e.to_string())? != file_len {
        return Err("Архив .aura изменился во время append".into());
    }
    // Keep all bytes after a recovered footer. Truncating an interrupted
    // encrypted append could make the next attempt reuse its nonce range.
    f.write_all(&footer).map_err(|e| e.to_string())?;
    f.write_all(&trailer).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    Ok((nonce_start_index, trailer, sink_start))
}

// Этап 6: append для дедуп-архива (в отдельном файле для читабельности)
/// Добавить файлы в дедуп-архив: чанки дедуплицируются против всего
/// чанк-стора архива — дубликаты не пишутся вовсе.
/// Раунд 58 (32): слияние tombstones при append. Имена, добавляемые
/// заново в ЭТОМ же append, вычеркиваются из списка удалённых —
/// tombstone действует только внутри своей генерации футера.
fn merge_tombstones(old: &[String], remove: &[String], new_names: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = old
        .iter()
        .filter(|t| !new_names.contains(&t.as_str()))
        .cloned()
        .collect();
    for r in remove {
        if !new_names.contains(&r.as_str()) && !out.contains(r) {
            out.push(r.clone());
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Раунд 58 (32): нормализация имён для удаления: '\' → '/', снятие
/// ведущего "./", пустые имена — ошибка, дедупликация.
fn normalize_tombstone_names(remove: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::with_capacity(remove.len());
    for raw in remove {
        let mut n = raw.replace('\\', "/");
        while n.starts_with("./") {
            n.drain(..2);
        }
        if n.is_empty() || n == "/" {
            return Err("Пустое имя для удаления из .aura".into());
        }
        if n.len() > u16::MAX as usize {
            return Err("Имя для удаления превышает лимит формата".into());
        }
        if !out.contains(&n) {
            out.push(n);
        }
        if out.len() > MAX_AURA_TOMBSTONES {
            return Err("Слишком много имён для удаления".into());
        }
    }
    Ok(out)
}

/// Раунд 58 (32): завершение append без новых чанков (удаление-only):
/// перезаписать индекс (футер+трейлер) в конец файла. Тело вызывается
/// после prepare_append, позиция at — текущий конец файла (sink_start).
fn finish_footer_only_append(
    path: &Path,
    index: &AuraIndex,
    merged_files: Vec<AuraFileRef>,
    mut merged_chunks: Vec<AuraChunkInfo>,
    tombstones: Vec<String>,
    carried: &[FooterSection],
    at: u64,
    key: Option<&AuraKey>,
) -> Result<(), String> {
    // смещения старых чанков: явные (v2+) или накопительные
    let old_offsets: Vec<u64> = if !index.chunk_offsets.is_empty() {
        index.chunk_offsets.clone()
    } else {
        let mut v = Vec::with_capacity(index.chunks.len());
        let mut off = index.data_offset;
        for c in &index.chunks {
            v.push(off);
            off += c.comp_len;
        }
        v
    };
    for (i, off) in old_offsets.into_iter().enumerate() {
        merged_chunks[i].offset = off;
    }
    let total_orig = total_original_size(&merged_files)?;
    // Раунд 66: футер перестраивается — прежняя подпись недействительна.
    let carried: Vec<FooterSection> = carried
        .iter()
        .filter(|s| s.kind != FOOTER_SEC_SIGNATURE)
        .cloned()
        .collect();
    let (footer_plain, env_range) = build_footer(
        &merged_files,
        &merged_chunks,
        &tombstones,
        &carried,
        footer_write_version(key),
    )?;
    let footer = finalize_footer(&footer_plain, &env_range, key)?;
    let footer_hash = footer_mac(&footer, key);
    let trailer = build_trailer(
        footer.len() as u64,
        at,
        total_orig,
        &footer_hash,
        index.flags,
        footer_write_version(key),
    )?;
    let mut a = File::options()
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    profiled_write_all(&mut a, &footer).map_err(|e| e.to_string())?;
    profiled_write_all(&mut a, &trailer).map_err(|e| e.to_string())?;
    archive_sync_all(&a).map_err(|e| e.to_string())?;
    report_progress(
        &path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        "Изменение",
        None,
        true,
    );
    Ok(())
}

fn append_aura_dedup(
    path: &Path,
    files: &[PathBuf],
    level: u32,
    secret: Option<&AuraSecret>,
    method: CompressMethod,
    index: AuraIndex,
    (fo, fl): (u64, u64),
    remove: &[String],
) -> Result<(), String> {
    let new_entries = collect_entries(files)?;
    if new_entries.is_empty() && remove.is_empty() {
        return Ok(());
    }
    // Раунд 58 (64): удаление-only тоже требует секрет — новый футер
    // подписывается keyed-MAC (архив запечатан).
    let crypto: Option<(AuraKey, [u8; 24])> = resolve_index_key(&index, secret)?;
    let codec_cfg = codec_cfg_for(level, method);
    let fec = index.flags & FLAG_HAS_FEC != 0;

    // 0-1) сохранить crash-tail, добавить резервную копию и fsync
    let (base_nonce, old_trailer, sink_start) =
        prepare_append(path, &index, (fo, fl), crypto.as_ref().map(|(k, _)| k))?;
    // Аудит 2026-12-13 (В-3): свежий случайный префикс nonce-пространства на
    // каждый append. После внешней обрезки + backscan file_len возвращается к
    // старому значению, поэтому один `file_len + chunk_count` не защищает от
    // повторного использования диапазона nonce. Префикс хранится в футере
    // (зашифрованном/MAC-защищённом) — он аутентифицирован и переживает append.
    let mut nonce_prefix = [0u8; 8];
    getrandom::getrandom(&mut nonce_prefix)
        .map_err(|e| format!("getrandom (nonce prefix): {e}"))?;
    let nonce_prefix_u64 = u64::from_le_bytes(nonce_prefix);
    let mut sections: Vec<FooterSection> = index
        .sections
        .iter()
        .filter(|s| s.kind != FOOTER_SEC_NONCE_PREFIX && s.kind != FOOTER_SEC_SIGNATURE)
        .cloned()
        .collect();
    sections.push(FooterSection {
        kind: FOOTER_SEC_NONCE_PREFIX,
        payload: nonce_prefix_u64.to_le_bytes().to_vec(),
    });
    let nonce_start_index = base_nonce.wrapping_add(nonce_prefix_u64);

    if new_entries.is_empty() {
        // удаление-only: перезапись футера на месте (чанки не трогаем);
        // файл остаётся валидным архивом на каждом шаге — сначала копия
        // старого футера+трейлера, затем новый футер+трейлер в конце
        let remove_set: std::collections::HashSet<&String> = remove.iter().collect();
        let merged_files: Vec<AuraFileRef> = index
            .files
            .iter()
            .filter(|f| !remove_set.contains(&f.name))
            .cloned()
            .collect();
        return finish_footer_only_append(
            path,
            &index,
            merged_files,
            index.chunks.clone(),
            merge_tombstones(&index.tombstones, remove, &[]),
            &index.sections,
            sink_start,
            crypto.as_ref().map(|(k, _)| k),
        );
    }

    // 2) дедуп-карта исходного архива (S12): чанки теперь solid-паки —
    //    читаем каждый пак, распаковываем и повторно нарезаем CDC (границы
    //    детерминированы содержимым — получаем те же сегменты);
    //    hash → (pack_id, offset, len)
    let mut dedup: std::collections::HashMap<[u8; 32], (usize, u64, u32)> =
        std::collections::HashMap::new();
    {
        let mut f = super::volumes::AuraReader::open(path)?;
        let file_len = f.total_len()?;
        let offsets = prepare_chunks(&index, file_len)?;
        let ctx = chunk_crypto_ctx(&index, secret)?;
        for (ci, c) in index.chunks.iter().enumerate() {
            let comp = read_chunk_fh(&mut f, &index, ci, &offsets, ctx.as_ref())?;
            let raw = decode_chunk_comp(c, ci, &comp, None)?;
            // нарезаем пак CDC: границы совпадают с исходными сегментами
            let mut buf: Vec<u8> = Vec::with_capacity(CDC_MAX + 256 * 1024);
            buf.extend_from_slice(&raw);
            let mut pos = 0usize;
            while pos < raw.len() {
                let Some(cut) = cdc_cut(&buf[pos..], true) else {
                    // хвост < CDC_MIN — целый сегмент
                    let tail = &raw[pos..];
                    let h = *blake3::hash(tail).as_bytes();
                    dedup
                        .entry(h)
                        .or_insert((ci, pos as u64, tail.len() as u32));
                    break;
                };
                if cut == 0 {
                    break;
                }
                let h = *blake3::hash(&raw[pos..pos + cut]).as_bytes();
                dedup.entry(h).or_insert((ci, pos as u64, cut as u32));
                pos += cut;
            }
        }
    }
    let packed = pack_dedup(
        &new_entries,
        codec_cfg,
        crypto,
        index.chunks.len(),
        nonce_start_index,
        fec,
        dedup,
        path,
        sink_start,
        Some(old_trailer),
    )?;

    // 3) объединённый футер + новый трейлер (только НОВЫЕ чанки добавляются)
    let names: std::collections::HashSet<&str> = new_entries.iter().map(|e| e.0.as_str()).collect();
    let remove_set: std::collections::HashSet<&String> = remove.iter().collect();
    let mut merged_files: Vec<AuraFileRef> = index
        .files
        .iter()
        .filter(|f| !names.contains(f.name.as_str()) && !remove_set.contains(&f.name))
        .cloned()
        .collect();
    let mut merged_chunks = index.chunks.clone();
    merged_chunks.extend(packed.chunks);
    merged_files.extend(packed.files);
    let total_orig = total_original_size(&merged_files)?;
    // FLAG_ENCRYPTED обязателен: без него зашифрованный дедуп-архив после
    // append навсегда терял признак шифрования и не читался
    let new_flags = index.flags
        & (FLAG_HAS_RAW_CHUNKS | FLAG_HAS_FEC | FLAG_HAS_DEDUP | FLAG_ENCRYPTED)
        | if packed.has_raw {
            FLAG_HAS_RAW_CHUNKS
        } else {
            0
        };
    // Раунд 58 (32): tombstones перезаписываются слиянием (старые + новые
    // удаления, минус имена, добавленные заново); переносимые секции
    // (crypto-envelope под ML-KEM) — как есть.
    let tombstones = merge_tombstones(
        &index.tombstones,
        remove,
        &names.iter().copied().collect::<Vec<_>>(),
    );
    let append_key = index.crypto_key.as_ref();
    // Аудит 2026-12-13 (В-3): в футер пишется свежий префикс nonce-пространства.
    let (footer_plain, env_range) = build_footer(
        &merged_files,
        &merged_chunks,
        &tombstones,
        &sections,
        footer_write_version(append_key),
    )?;
    let footer = finalize_footer(&footer_plain, &env_range, append_key)?;
    let footer_hash = footer_mac(&footer, append_key);
    let footer_offset = packed.end_pos;
    let trailer = build_trailer(
        footer.len() as u64,
        footer_offset,
        total_orig,
        &footer_hash,
        new_flags,
        footer_write_version(append_key),
    )?;
    {
        let mut a = File::options()
            .append(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        profiled_write_all(&mut a, &footer).map_err(|e| e.to_string())?;
        profiled_write_all(&mut a, &trailer).map_err(|e| e.to_string())?;
        archive_sync_all(&a).map_err(|e| e.to_string())?;
    }
    report_progress(
        &path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        "Добавление",
        None,
        true,
    );
    Ok(())
}

pub fn append_aura(
    path: &Path,
    files: &[PathBuf],
    level: u32,
    password: Option<&str>,
) -> Result<(), String> {
    append_aura_m(path, files, level, password, CompressMethod::Hybr)
}

pub fn append_aura_m(
    path: &Path,
    files: &[PathBuf],
    level: u32,
    password: Option<&str>,
    method: CompressMethod,
) -> Result<(), String> {
    append_aura_m_with_removals(path, files, level, password, method, &[])
}

/// Раунд 58 (32): бесшовное изменение .aura без перепаковки — добавить
/// файлы и/или пометить удалёнными записи индекса. `remove` — имена
/// из индекса ('/'-разделитель; '\' нормализуется). Удаление реализовано
/// tombstone-секцией футера: старые чанки остаются (дедуп продолжают
/// видеть), запись исчезает из list/extract; удаление-only не требует
/// ключа и не пишет чанков — переписывается только футер.
pub fn append_aura_m_with_removals(
    path: &Path,
    files: &[PathBuf],
    level: u32,
    password: Option<&str>,
    method: CompressMethod,
    remove: &[String],
) -> Result<(), String> {
    let secret = password.map(|pw| AuraSecret::Password(pw.to_string()));
    append_aura_secret_m_with_removals(path, files, level, secret.as_ref(), method, remove)
}

/// Переименование записи .aura переписью только футера (чанки не трогаются):
/// имена в индексе заменяются с учётом префикса папки, tombstones для новых
/// имён снимаются (как при повторном добавлении в append). Секрет — как у
/// delete-only append: футер подписывается MAC-ключом открытого индекса.
pub fn rename_aura_secret_m(
    path: &Path,
    old_name: &str,
    new_name: &str,
    secret: Option<&AuraSecret>,
) -> Result<(), String> {
    fn normalize(raw: &str) -> Result<String, String> {
        let mut normalized = normalize_tombstone_names(&[raw.to_string()])?;
        let name = normalized.pop().unwrap_or_default();
        let trimmed = name.trim_end_matches('/').to_string();
        if trimmed.is_empty() || trimmed == "." {
            return Err("Пустое имя записи".into());
        }
        for part in trimmed.split('/') {
            if part.is_empty() || part == "." || part == ".." {
                return Err("Недопустимое имя записи".into());
            }
        }
        Ok(trimmed)
    }
    // Совпадение по префиксу компонента пути (ASCII-без регистра: имена
    // в индексе хранятся в исходном регистре, срез по длине префикса
    // безопасен — совпадающие не-ASCII байты обязаны совпасть точно).
    fn prefix_matches(trimmed: &str, prefix: &str) -> bool {
        trimmed.len() >= prefix.len()
            && trimmed[..prefix.len()].eq_ignore_ascii_case(prefix)
            && (trimmed.len() == prefix.len() || trimmed[prefix.len()..].starts_with('/'))
    }

    let old = normalize(old_name)?;
    let new = normalize(new_name)?;
    if old == new {
        return Ok(());
    }
    if prefix_matches(&new, &old) && new.len() > old.len() {
        return Err("Нельзя переименовать запись внутрь себя".into());
    }
    let (index, fo, fl) = open_index_secret(path, secret)?;
    validate_secret_mode(&index, secret)?;
    let mut matched_any = false;
    let mut merged_files: Vec<AuraFileRef> = Vec::with_capacity(index.files.len());
    let mut added_names: Vec<String> = Vec::new();
    for f in &index.files {
        let trimmed = f.name.trim_end_matches('/');
        if prefix_matches(trimmed, &old) {
            matched_any = true;
            let renamed_trimmed = format!("{}{}", new, &trimmed[old.len()..]);
            let renamed = if f.is_dir || f.name.ends_with('/') {
                format!("{renamed_trimmed}/")
            } else {
                renamed_trimmed
            };
            if !f.is_dir {
                added_names.push(renamed.clone());
            }
            merged_files.push(AuraFileRef {
                name: renamed,
                ..f.clone()
            });
        } else {
            if prefix_matches(trimmed, &new) {
                return Err(format!("Запись «{new}» уже есть в архиве"));
            }
            merged_files.push(f.clone());
        }
    }
    if !matched_any {
        return Err(format!("Запись «{old}» не найдена в архиве"));
    }
    let added_refs: Vec<&str> = added_names.iter().map(|s| s.as_str()).collect();
    let tombstones = merge_tombstones(&index.tombstones, &[], &added_refs);
    let (_, _, sink_start) = prepare_append(path, &index, (fo, fl), index.crypto_key.as_ref())?;
    finish_footer_only_append(
        path,
        &index,
        merged_files,
        index.chunks.clone(),
        tombstones,
        &index.sections,
        sink_start,
        index.crypto_key.as_ref(),
    )
}

/// Раунд 58 (33): то же с явным секретом (пароль или ML-KEM-ключ).
pub fn append_aura_secret_m_with_removals(
    path: &Path,
    files: &[PathBuf],
    level: u32,
    secret: Option<&AuraSecret>,
    method: CompressMethod,
    remove: &[String],
) -> Result<(), String> {
    let remove = normalize_tombstone_names(remove)?;
    // (fo, fl) — ПРИНЯТЫЙ трейлер (последний в файле или найденный
    // backscan'ом): по нему append обрежет хвост оборванного добавления
    // Раунд 58 (64): зашифрованный архив запечатан — секрет обязателен
    // и для удаления-only (новый футер подписывается MAC-ключом)
    let (index, fo, fl) = open_index_secret(path, secret)?;
    // этап 6: дедуп-архив — чанки дедуплицируются против чанк-стора
    if index.flags & FLAG_HAS_DEDUP != 0 {
        return append_aura_dedup(path, files, level, secret, method, index, (fo, fl), &remove);
    }
    let new_entries = collect_entries(files)?;
    if new_entries.is_empty() {
        if remove.is_empty() {
            return Ok(());
        }
        // удаление-only: секрет обязателен (MAC нового футера), ключ
        // уже выведен open_index_secret и лежит в index.crypto_key
        validate_secret_mode(&index, secret)?;
        // перезапись футера на месте (чанки не трогаем);
        // prepare_append уже зафиксировал старый футер как резервную копию
        let (_, _, sink_start) = prepare_append(path, &index, (fo, fl), index.crypto_key.as_ref())?;
        let remove_set: std::collections::HashSet<&String> = remove.iter().collect();
        let merged_files: Vec<AuraFileRef> = index
            .files
            .iter()
            .filter(|f| !remove_set.contains(&f.name))
            .cloned()
            .collect();
        return finish_footer_only_append(
            path,
            &index,
            merged_files,
            index.chunks.clone(),
            merge_tombstones(&index.tombstones, &remove, &[]),
            &index.sections,
            sink_start,
            index.crypto_key.as_ref(),
        );
    }
    let codec_cfg = codec_cfg_for(level, method);
    // криптоконтекст: зашифрованный архив требует секрет правильного типа
    let crypto: Option<(AuraKey, [u8; 24])> = resolve_index_key(&index, secret)?;

    // 0-1) сохранить crash-tail, добавить резервную копию и fsync
    let (base_nonce, old_trailer, sink_start) =
        prepare_append(path, &index, (fo, fl), crypto.as_ref().map(|(k, _)| k))?;
    // Аудит 2026-12-13 (В-3): свежий случайный префикс nonce-пространства на
    // каждый append. После внешней обрезки + backscan file_len возвращается к
    // старому значению, поэтому один `file_len + chunk_count` не защищает от
    // повторного использования диапазона nonce. Префикс хранится в футере
    // (зашифрованном/MAC-защищённом) — он аутентифицирован и переживает append.
    let mut nonce_prefix = [0u8; 8];
    getrandom::getrandom(&mut nonce_prefix)
        .map_err(|e| format!("getrandom (nonce prefix): {e}"))?;
    let nonce_prefix_u64 = u64::from_le_bytes(nonce_prefix);
    let mut sections: Vec<FooterSection> = index
        .sections
        .iter()
        .filter(|s| s.kind != FOOTER_SEC_NONCE_PREFIX && s.kind != FOOTER_SEC_SIGNATURE)
        .cloned()
        .collect();
    sections.push(FooterSection {
        kind: FOOTER_SEC_NONCE_PREFIX,
        payload: nonce_prefix_u64.to_le_bytes().to_vec(),
    });
    let nonce_start_index = base_nonce.wrapping_add(nonce_prefix_u64);

    // 2) новые чанки — в конец файла, после резервных копий
    // FEC-блоки есть только если они есть у исходного архива (этап 5):
    // добавление FEC-данных в архив, где их не было, оставило бы старые
    // чанки без защиты — не смешиваем
    let fec = index.flags & FLAG_HAS_FEC != 0;
    let packed = pack_entries(
        &new_entries,
        codec_cfg,
        crypto,
        index.chunks.len(),
        nonce_start_index,
        fec,
        path,
        sink_start,
        Some(old_trailer),
    )?;

    // 3) объединённый футер + новый трейлер
    let names: std::collections::HashSet<&str> = new_entries.iter().map(|e| e.0.as_str()).collect();
    let remove_set: std::collections::HashSet<&String> = remove.iter().collect();
    let mut merged_files: Vec<AuraFileRef> = index
        .files
        .iter()
        .filter(|f| !names.contains(f.name.as_str()) && !remove_set.contains(&f.name))
        .cloned()
        .collect();
    let mut merged_chunks = index.chunks.clone();
    // смещения старых чанков: явные (v2) или накопительные (v1)
    let old_offsets: Vec<u64> = if !index.chunk_offsets.is_empty() {
        index.chunk_offsets.clone()
    } else {
        let mut v = Vec::with_capacity(index.chunks.len());
        let mut off = index.data_offset;
        for c in &index.chunks {
            v.push(off);
            off += c.comp_len;
        }
        v
    };
    for (i, off) in old_offsets.into_iter().enumerate() {
        merged_chunks[i].offset = off;
    }
    merged_chunks.extend(packed.chunks);
    merged_files.extend(packed.files);
    let total_orig = total_original_size(&merged_files)?;
    let new_flags = {
        let enc = if index.crypto.is_some() {
            FLAG_ENCRYPTED
        } else {
            0
        };
        // флаги переносятся целиком (RAW/FEC — свойство всего архива;
        // append добавляет FEC-чанки только если FEC уже был)
        (index.flags & (FLAG_HAS_RAW_CHUNKS | FLAG_HAS_FEC))
            | if packed.has_raw {
                FLAG_HAS_RAW_CHUNKS
            } else {
                0
            }
            | enc
    };
    // Раунд 58 (32): tombstones перезаписываются слиянием; переносимые
    // секции (crypto-envelope под ML-KEM) — как есть.
    let tombstones = merge_tombstones(
        &index.tombstones,
        &remove,
        &names.iter().copied().collect::<Vec<_>>(),
    );
    let append_key = index.crypto_key.as_ref();
    // Аудит 2026-12-13 (В-3): в футер пишется свежий префикс nonce-пространства.
    let (footer_plain, env_range) = build_footer(
        &merged_files,
        &merged_chunks,
        &tombstones,
        &sections,
        footer_write_version(append_key),
    )?;
    let footer = finalize_footer(&footer_plain, &env_range, append_key)?;
    let footer_hash = footer_mac(&footer, append_key);
    let footer_offset = packed.end_pos;
    let trailer = build_trailer(
        footer.len() as u64,
        footer_offset,
        total_orig,
        &footer_hash,
        new_flags,
        footer_write_version(append_key),
    )?;
    {
        let mut a = File::options()
            .append(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        profiled_write_all(&mut a, &footer).map_err(|e| e.to_string())?;
        profiled_write_all(&mut a, &trailer).map_err(|e| e.to_string())?;
        archive_sync_all(&a).map_err(|e| e.to_string())?;
    }
    report_progress(
        &path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        "Добавление",
        None,
        true,
    );
    Ok(())
}

/// Раунд 58 (41): GC tombstones — перепаковать архив без удалённых записей.
/// Живые записи извлекаются во временный каталог (precomp-PNG и mtimes
/// корректны) и перепаковываются с нуля тем же режимом (solid →
/// pack_entries, dedup → pack_dedup): чанки-сироты физически исчезают,
/// tombstones после GC пусты, refs строятся заново без ручной перепривязки
/// (refs solid-архивов — произвольные диапазоны, а не CDC-сегменты, поэтому
/// отображение «старый ref → новое место» ненадёжно; полная перепаковка
/// живого содержимого корректна в обоих режимах). Для зашифрованных
/// архивов нужен секрет правильного типа (KEM-конверт создаётся заново,
/// публичный ключ выводится из seed).
/// `out` может совпадать с `path`: временный файл + атомарный rename.
/// Возвращает (новый размер, старый размер).
pub fn gc_aura_secret(
    path: &Path,
    out: &Path,
    level: u32,
    secret: Option<&AuraSecret>,
    method: CompressMethod,
) -> Result<(u64, u64), String> {
    // Раунд 58 (64): зашифрованный архив запечатан — секрет обязателен
    let (index, _fo, _fl) = open_index_secret(path, secret)?;
    if index.tombstones.is_empty() {
        return Err("В архиве нет tombstones — GC нечего чистить".into());
    }
    // криптоконтекст старого архива (ошибка секретного ключа видна сразу)
    let _old_crypto = chunk_crypto_ctx(&index, secret)?;
    let pre_gc_bytes = std::fs::metadata(path)
        .map(|m| m.len())
        .map_err(|e| e.to_string())?;

    // 1) живые записи (не tombstone)
    let removed: std::collections::HashSet<&String> = index.tombstones.iter().collect();
    let mut indices: Vec<u32> = Vec::new();
    let mut live: Vec<(&AuraFileRef, PathBuf)> = Vec::new();
    for (i, f) in index.files.iter().enumerate() {
        if removed.contains(&f.name) {
            continue;
        }
        indices.push(i as u32);
        let rel = safe_rel(Path::new(""), &f.name)
            .ok_or_else(|| format!("GC: недопустимое имя записи {}", f.name))?;
        live.push((f, rel));
    }

    // 2) извлечь живые записи во временный каталог: read_chunk_fh проверит
    // BLAKE3 чанков, precomp-PNG восстановится, mtime сохранится
    let exdir = tempfile::tempdir().map_err(|e| format!("GC: tempdir: {e}"))?;
    extract_selected_aura_secret(path, exdir.path(), &index, &indices, secret)?;
    let entries: Vec<AuraEntry> = live
        .iter()
        .map(|(f, rel)| {
            (
                f.name.clone(),
                f.is_dir,
                exdir.path().join(rel),
                f.mtime_ft,
                None,
            )
        })
        .collect();

    // 3) криптоплан нового архива: тот же режим защиты; свежая соль/DEK
    // (чанки переписываются, старые nonce неприменимы). KEM: публичный ключ
    // выводится из seed секретного.
    let plan = match secret {
        None => None,
        Some(AuraSecret::Password(pw)) => Some(plan_password(pw)?),
        Some(AuraSecret::MlKem(sk)) => {
            let pk = crate::kem::public_of(sk)?;
            Some(plan_kem(&[pk])?)
        }
        // Раунд 58 (57), аудит K-8: перепаковка под чужой публичный ключ
        Some(AuraSecret::MlKemPk(pk)) => Some(plan_kem(std::slice::from_ref(pk))?),
    };
    let crypto_params = plan.as_ref().map(|p| p.params.clone());
    let crypto_flags = if crypto_params.is_some() {
        FLAG_ENCRYPTED
    } else {
        0
    };
    let crypto_ctx: Option<(AuraKey, [u8; 24])> =
        plan.as_ref().map(|p| (p.key.clone(), p.params.nonce_base));
    let kem_envelope = plan.as_ref().and_then(|p| p.envelope.clone());

    // 4) перепаковка тем же режимом (solid ↔ dedup сохраняются)
    let tmp = tmp_aura_path(out);
    let _ = std::fs::remove_file(&tmp);
    let header_len: u64 = if crypto_params.is_some() {
        CRYPTO_HDR_SIZE
    } else {
        0
    };
    {
        let mut tf = File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        use std::io::Write as _;
        if let Some(cp) = &crypto_params {
            tf.write_all(&cp.to_bytes()).map_err(|e| e.to_string())?;
        }
    }
    // Раунд 58 (77): большой tmp при ошибке НЕ удаляется (см. disk::TmpGuard)
    let guard = crate::disk::TmpGuard(tmp.clone());
    let cfg = codec_cfg_for(level, method);
    let fec = index.flags & FLAG_HAS_FEC != 0;
    let is_dedup = index.flags & FLAG_HAS_DEDUP != 0;
    // pack_dedup (DedupPacked) и pack_entries (PackedOut) — разные типы с
    // одинаковым набором полей: приводим к общей форме для футера
    struct GcPacked {
        files: Vec<AuraFileRef>,
        chunks: Vec<AuraChunkInfo>,
        has_raw: bool,
        has_fec: bool,
        end_pos: u64,
    }
    let packed = if is_dedup {
        let p = pack_dedup(
            &entries,
            cfg,
            crypto_ctx.clone(),
            0,
            0,
            fec,
            Default::default(),
            &tmp,
            header_len,
            None,
        )?;
        GcPacked {
            files: p.files,
            chunks: p.chunks,
            has_raw: p.has_raw,
            has_fec: p.has_fec,
            end_pos: p.end_pos,
        }
    } else {
        let p = pack_entries(
            &entries,
            cfg,
            crypto_ctx.clone(),
            0,
            0,
            fec,
            &tmp,
            header_len,
            None,
        )?;
        GcPacked {
            files: p.files,
            chunks: p.chunks,
            has_raw: p.has_raw,
            has_fec: p.has_fec,
            end_pos: p.end_pos,
        }
    };
    drop(exdir);
    let new_files = packed.files;

    // 5) футер + трейлер + rename
    let carried_env = kem_envelope.as_ref().map(|payload| FooterSection {
        kind: FOOTER_SEC_CRYPTO_ENVELOPE,
        payload: payload.clone(),
    });
    let total_orig = total_original_size(&new_files)?;
    let flags = crypto_flags
        | if packed.has_fec { FLAG_HAS_FEC } else { 0 }
        | if is_dedup { FLAG_HAS_DEDUP } else { 0 }
        | if packed.has_raw {
            FLAG_HAS_RAW_CHUNKS
        } else {
            0
        };
    let rebuild_key = crypto_ctx.as_ref().map(|(k, _)| k);
    let (footer_plain, env_range) = build_footer(
        &new_files,
        &packed.chunks,
        &[],
        carried_env.as_slice(),
        footer_write_version(rebuild_key),
    )?;
    let footer = finalize_footer(&footer_plain, &env_range, rebuild_key)?;
    let footer_hash = footer_mac(&footer, rebuild_key);
    let footer_offset = packed.end_pos;
    let trailer = build_trailer(
        footer.len() as u64,
        footer_offset,
        total_orig,
        &footer_hash,
        flags,
        footer_write_version(rebuild_key),
    )?;
    {
        let mut out_f = File::options()
            .append(true)
            .open(&guard.0)
            .map_err(|e| format!("{}: {e}", guard.0.display()))?;
        profiled_write_all(&mut out_f, &footer).map_err(|e| e.to_string())?;
        profiled_write_all(&mut out_f, &trailer).map_err(|e| e.to_string())?;
        archive_sync_all(&out_f).map_err(|e| e.to_string())?;
    }
    let new_bytes = std::fs::metadata(&guard.0).map(|m| m.len()).unwrap_or(0);
    if out != path {
        std::fs::rename(&guard.0, out)
            .map_err(|e| format!("{} → {}: {e}", tmp.display(), out.display()))?;
        std::mem::forget(guard);
    } else {
        // атомарная замена: rename поверх открытого исходника на Windows
        // невозможен — переименовываем исходник в .old, новый на место
        let old = tmp_aura_path(Path::new(&format!("{}.old", path.display())));
        let _ = std::fs::remove_file(&old);
        std::fs::rename(path, &old)
            .map_err(|e| format!("{} → {}: {e}", path.display(), old.display()))?;
        if let Err(e) = std::fs::rename(&guard.0, path) {
            let _ = std::fs::rename(&old, path); // откат
            return Err(format!("{} → {}: {e}", tmp.display(), path.display()));
        }
        std::mem::forget(guard);
        let _ = std::fs::remove_file(&old);
    }
    report_progress(
        &out.file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        "Сборка мусора",
        None,
        true,
    );
    Ok((new_bytes, pre_gc_bytes))
}

pub fn gc_aura(
    path: &Path,
    out: &Path,
    level: u32,
    password: Option<&str>,
    method: CompressMethod,
) -> Result<(u64, u64), String> {
    let secret = password.map(|pw| AuraSecret::Password(pw.to_string()));
    gc_aura_secret(path, out, level, secret.as_ref(), method)
}

// ---------------------------------------------------------------------
// Распаковка
// ---------------------------------------------------------------------
// Распаковка
// ---------------------------------------------------------------------

/// Прочитать и распаковать чанк (с проверкой BLAKE3).
/// Смещения всех чанков (v1: подряд с начала файла) + валидация границ.
/// Считаются один раз на операцию, а не заново на каждый чанк
/// (было O(N²) по вызовам + перечитывание трейлера).
fn prepare_chunks(index: &AuraIndex, file_len: u64) -> Result<Vec<u64>, String> {
    // v2: явные смещения из футера — валидируем границы
    if !index.chunk_offsets.is_empty() {
        let mut v = Vec::with_capacity(index.chunks.len());
        for (i, c) in index.chunks.iter().enumerate() {
            let off = index.chunk_offsets[i];
            let end = off
                .checked_add(c.comp_len)
                .ok_or("Повреждённый индекс .aura (смещение чанка)")?;
            if end > file_len {
                return Err("Повреждённый индекс .aura (размер чанка)".into());
            }
            v.push(off);
        }
        return Ok(v);
    }
    // v1: накопительно от data_offset
    let mut off = index.data_offset;
    let mut v = Vec::with_capacity(index.chunks.len());
    for c in &index.chunks {
        let end = off
            .checked_add(c.comp_len)
            .ok_or("Повреждённый индекс .aura (смещение чанка)")?;
        if end > file_len {
            return Err("Повреждённый индекс .aura (размер чанка)".into());
        }
        v.push(off);
        off = end;
    }
    Ok(v)
}

/// Контекст расшифровки: ключ + базовый nonce. Требует пароль, если архив
/// зашифрован. `pw_override` — пароль, переданный вызывающим кодом.
/// Раунд 58 (33): ключ чанков с проверкой соответствия секрета режиму:
/// нешифрованный архив отвергает любой секрет, зашифрованный требует
/// секрет правильного типа (пароль или ML-KEM).
fn resolve_index_key(
    index: &AuraIndex,
    secret: Option<&AuraSecret>,
) -> Result<Option<(AuraKey, [u8; 24])>, String> {
    if index.crypto.is_none() {
        if secret.is_some() {
            return Err("Архив не зашифрован — пароль/ключ не применяются".into());
        }
        return Ok(None);
    }
    // Раунд 58 (64): ключ мог быть уже выведен open_index_secret
    // (Argon2 дорог). Но секрет операции ОБЯЗАН совпадать с секретом
    // архива — иначе «извлечение с чужим/пустым паролем» прошло бы по
    // кэшированному ключу. Строгая проверка: выводим заново и сверяем.
    if let Some(k) = &index.crypto_key {
        let Some(s) = secret else {
            return Err("Требуется пароль или ML-KEM-ключ".into());
        };
        let fresh = chunk_crypto_ctx(index, Some(s))?;
        let Some((fk, base)) = fresh else {
            return Err("Повреждённый индекс .aura (шифрование)".into());
        };
        if !bool::from(subtle::ConstantTimeEq::ct_eq(fk.as_slice(), k.as_slice())) {
            return Err("Неверный пароль или ключ не открывает архив".into());
        }
        return Ok(Some((k.clone(), base)));
    }
    chunk_crypto_ctx(index, secret)
}

/// Раунд 58 (33): только ВАЛИДАЦИЯ секрета (без резолва ключа) — для
/// операций, не требующих доступа к чанкам (удаление-only append).
fn validate_secret_mode(index: &AuraIndex, secret: Option<&AuraSecret>) -> Result<(), String> {
    let Some(crypto) = &index.crypto else {
        if secret.is_some() {
            return Err("Архив не зашифрован — пароль/ключ не применяются".into());
        }
        return Ok(());
    };
    match (&crypto.mode, secret) {
        (CryptoMode::Argon2, Some(AuraSecret::Password(_)))
        | (CryptoMode::MlKem768, Some(AuraSecret::MlKem(_))) => Ok(()),
        (_, Some(_)) => Err("Секрет не соответствует режиму защиты архива".into()),
        (_, None) => Ok(()),
    }
}

fn chunk_crypto_ctx(
    index: &AuraIndex,
    secret: Option<&AuraSecret>,
) -> Result<Option<(AuraKey, [u8; 24])>, String> {
    let Some(p) = &index.crypto else {
        return Ok(None);
    };
    match p.mode {
        CryptoMode::Argon2 => {
            let pw = password_of(secret.ok_or("Требуется пароль")?)?;
            let key = derive_key(pw, p)?;
            Ok(Some((key, p.nonce_base)))
        }
        CryptoMode::MlKem768 => {
            let sk = kem_of(secret.ok_or("Требуется ML-KEM-ключ")?)?;
            let env = index
                .kem_envelope
                .as_ref()
                .ok_or("В архиве нет конверта ML-KEM")?;
            let dek = crate::kem::decap_envelope(sk, &p.salt, env)?;
            Ok(Some((dek, p.nonce_base)))
        }
    }
}

/// Чтение чанка через уже открытый дескриптор (CORE-04: без повторного
/// File::open и перечитывания трейлера на каждый чанк).
fn read_chunk_fh(
    f: &mut super::volumes::AuraReader,
    index: &AuraIndex,
    ci: usize,
    offsets: &[u64],
    crypto: Option<&(AuraKey, [u8; 24])>,
) -> Result<zeroize::Zeroizing<Vec<u8>>, String> {
    let chunk = &index.chunks[ci];
    let Some(&offset) = offsets.get(ci) else {
        return Err("Повреждённый индекс .aura (нет смещения чанка)".into());
    };
    let mut raw = vec![0u8; chunk.comp_len as usize];
    f.read_at(offset, &mut raw)?;
    // попытка 1: обычный путь (AEAD → decompress → BLAKE3)
    let attempt = |f: &mut super::volumes::AuraReader, raw: &[u8]| -> Result<Vec<u8>, String> {
        // расшифрованный (сжатый) чанк тоже зануляем: в нём открытый текст
        let comp: zeroize::Zeroizing<Vec<u8>> = match crypto {
            Some((key, base)) => zeroize::Zeroizing::new(aead_open(
                key,
                &chunk_nonce(base, chunk.nonce_index.unwrap_or(ci as u64)),
                chunk.hash.as_slice(),
                raw,
            )?),
            None => zeroize::Zeroizing::new(raw.to_vec()),
        };
        // Раунд 58 (20): чанк с историей — по правилу v1 предшественник без
        // истории; декодируем его inline и передаём ХВОСТ длиной history_len
        // (в контейнере хранится длина истории, а не всего предшественника).
        let want_hist = aura_codec::block::container_history_len(&comp)?;
        let history: Option<zeroize::Zeroizing<Vec<u8>>> = if want_hist > 0 {
            if ci == 0 {
                return Err("Чанк 0 не может ссылаться на историю".into());
            }
            let prev = &index.chunks[ci - 1];
            let Some(&prev_off) = offsets.get(ci - 1) else {
                return Err("Повреждённый индекс .aura (нет смещения предыдущего чанка)".into());
            };
            let mut prev_raw = vec![0u8; prev.comp_len as usize];
            f.read_at(prev_off, &mut prev_raw)?;
            let prev_comp: zeroize::Zeroizing<Vec<u8>> = match crypto {
                Some((key, base)) => zeroize::Zeroizing::new(aead_open(
                    key,
                    &chunk_nonce(base, prev.nonce_index.unwrap_or((ci - 1) as u64)),
                    prev.hash.as_slice(),
                    &prev_raw,
                )?),
                None => zeroize::Zeroizing::new(prev_raw),
            };
            if aura_codec::block::container_history_len(&prev_comp)? > 0 {
                return Err("Цепочка истории глубже 1 не поддерживается".into());
            }
            let mut prev_data = decode_chunk_comp(prev, ci - 1, &prev_comp, None)?;
            if prev_data.len() < want_hist {
                return Err("Предшественник короче истории".into());
            }
            let start = prev_data.len() - want_hist;
            Some(zeroize::Zeroizing::new(prev_data.split_off(start)))
        } else {
            None
        };
        decode_chunk_comp(chunk, ci, &comp, history.as_deref().map(|v| v.as_slice()))
    };
    // расшифрованные данные зануляются при уничтожении (zeroize)
    match attempt(f, &raw) {
        Ok(data) => Ok(zeroize::Zeroizing::new(data)),
        Err(e) => {
            // этап 5: AEAD/BLAKE3/zstd не сошлись — восстанавливаем
            // шифротекст из FEC-блока (если он есть), затем расшифровка
            if chunk.fec_offset == 0 {
                return Err(e);
            }
            match fec_recover_comp(f, chunk.fec_offset, chunk.comp_len, &mut raw) {
                Ok(()) => attempt(f, &raw)
                    .map(zeroize::Zeroizing::new)
                    .map_err(|_| format!("Чанк {ci}: повреждён и не восстановился")),
                Err(re) if re.contains("субблоки целы") => {
                    // повреждения чанка нет (например, неверный пароль)
                    Err(e)
                }
                Err(re) => Err(format!(
                    "Чанк {ci}: повреждён, восстановить не удалось ({re})"
                )),
            }
        }
    }
}

fn append_blob_limited(blob: &mut Vec<u8>, bytes: &[u8], limit: usize) -> Result<(), String> {
    let new_len = blob
        .len()
        .checked_add(bytes.len())
        .filter(|&len| len <= limit)
        .ok_or("precomp-PNG: blob превышает лимит")?;
    blob.try_reserve_exact(new_len - blob.len())
        .map_err(|_| "precomp-PNG: не удалось выделить память")?;
    blob.extend_from_slice(bytes);
    Ok(())
}

fn append_precomp_blob(blob: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
    append_blob_limited(blob, bytes, crate::png::PRECOMP_BLOB_MAX)
}

fn restore_precomp_png(blob: &[u8], expected_size: u64) -> Result<Vec<u8>, String> {
    if expected_size > crate::png::PRECOMP_MAX {
        return Err("Повреждённый precomp-PNG (исходный размер превышает лимит)".into());
    }
    let output_limit = usize::try_from(expected_size)
        .map_err(|_| "Повреждённый precomp-PNG (размер вне адресного пространства)")?;
    let png = crate::png::png_restore_limited(blob, output_limit)?;
    if png.len() as u64 != expected_size {
        return Err("Повреждённый precomp-PNG (размер не совпал с индексом)".into());
    }
    Ok(png)
}

/// Декомпрессия чанка + проверка размера и BLAKE3 (этап 5: выделено,
/// чтобы можно было вызвать повторно после FEC-восстановления).
fn decode_chunk_comp(
    chunk: &AuraChunkInfo,
    ci: usize,
    comp: &[u8],
    history: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    if !packed_codec_is_supported(chunk.codec) {
        return Err(format!("Чанк {ci}: неподдерживаемый кодек/фильтр"));
    }
    // raw-чанк (уровень 0 или несжимаемый блок): длина совпадает с оригиналом
    let data = if comp.len() == chunk.orig_len as usize {
        comp.to_vec()
    } else {
        let packed = chunk.codec;
        let decoded = match codec_of(packed) {
            CODEC_ZSTD => zstd::bulk::decompress(comp, chunk.orig_len as usize)
                .map_err(|e| format!("zstd: {e}"))?,
            CODEC_LZMA2 => lzma2_decompress(comp, chunk.orig_len as usize)?,
            CODEC_HYBR => {
                let history_len = aura_codec::block::container_history_len(comp)?;
                if history_len > 0 {
                    let history = history
                        .filter(|h| h.len() == history_len)
                        .ok_or("Чанк с историей: предшественник не передан/короток")?;
                    aura_codec::block::decompress_block_history(
                        comp,
                        history,
                        chunk.orig_len as usize + history_len,
                    )?
                } else {
                    aura_codec::block::decompress_block_limited(comp, chunk.orig_len as usize)?
                }
            }
            _ => return Err(format!("Чанк {ci}: неподдерживаемый кодек")),
        };
        // S3/S3-2: обратный фильтр (кодек отдаёт отфильтрованные данные)
        match filter_of(packed) {
            FILTER_NONE => decoded,
            FILTER_BCJ_X86 => bcj_x86_decode(decoded)?,
            f if (FILTER_DELTA1..=FILTER_DELTA4).contains(&f) => {
                delta_decode(decoded, (f - FILTER_DELTA1 + 1) as usize)
            }
            _ => return Err(format!("Чанк {ci}: неподдерживаемый фильтр")),
        }
    };
    if data.len() != chunk.orig_len as usize {
        return Err(format!("Чанк {ci}: размер не совпал"));
    }
    let h = blake3::hash(&data);
    if h.as_bytes() != &chunk.hash {
        return Err(format!("Чанк {ci}: не совпал BLAKE3 (повреждён)"));
    }
    Ok(data)
}

/// Сколько ядер использовать для параллельной распаковки чанков.
fn workers() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get().min(MAX_INFLIGHT))
        .unwrap_or(2)
}

/// Воркеры распаковки/проверки (этапы, где память мягче).
fn workers_extract() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get().min(MAX_INFLIGHT_EXTRACT))
        .unwrap_or(2)
}

/// Распаковать весь .aura-архив (чанки декодируются параллельно).
/// Ссылки файлов на чанки монотонны (чанки заполняются в порядке файлов),
/// поэтому приёмнику достаточно продвигаться по ним по порядку.
pub fn extract_aura(
    path: &Path,
    dir: &Path,
    index: &AuraIndex,
    password: Option<&str>,
) -> Result<(), String> {
    let secret = password.map(|pw| AuraSecret::Password(pw.to_string()));
    extract_aura_secret(path, dir, index, secret.as_ref())
}

/// Раунд 58 (33): распаковка с явным секретом (пароль или ML-KEM-ключ).
pub fn extract_aura_secret(
    path: &Path,
    dir: &Path,
    index: &AuraIndex,
    secret: Option<&AuraSecret>,
) -> Result<(), String> {
    let root = SafeDir::open(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // Отмена: report_progress лишь уведомляет UI — прерывать работу обязаны
    // сами пути извлечения (раньше проверок здесь не было, и «Отмена» в окне
    // прогресса SFX/приложения не останавливала распаковку).
    let reporter = ProgressReporter::capture();
    // этап 6: дедуп — чанки нужны в произвольном порядке (кэш по требованию)
    if index.flags & FLAG_HAS_DEDUP != 0 {
        return extract_aura_dedup(path, &root, index, secret);
    }
    // 1. Каталоги (пути нейтрализуются: zip-slip невозможен)
    for f in &index.files {
        if f.is_dir {
            let Some(dst) = safe_rel(Path::new(""), &f.name) else {
                // пустое/зарезервированное имя: пропускаем запись, а не
                // валим распаковку всего архива
                eprintln!("aura: пропускаю каталог с недопустимым именем: {}", f.name);
                continue;
            };
            root.create_dir_all(&dst)
                .map_err(|e| format!("{}: {e}", f.name))?;
        }
    }
    // читаем только ДОСТИЖИМЫЕ чанки: после append чанки заменённых файлов
    // (и осиротевшие) никем не используются и могут быть повреждены
    let mut used_chunks: Vec<usize> = index
        .files
        .iter()
        .flat_map(|f| f.refs.iter().map(|r| r.chunk as usize))
        .collect();
    used_chunks.sort_unstable();
    used_chunks.dedup();
    let used_chunks = std::sync::Arc::new(used_chunks);
    let chunk_total = used_chunks.len();
    let file_len = crate::volumes::AuraReader::open(path)?.total_len()?;
    let offsets = std::sync::Arc::new(prepare_chunks(index, file_len)?);
    let crypto = std::sync::Arc::new(resolve_index_key(index, secret)?);
    std::thread::scope(|s| -> Result<(), String> {
        // Раунд 58: финализация файлов (flush + mtime + commit/rename) — в
        // отдельном потоке. На корпусах из тысяч мелких файлов это перекрывает
        // системные вызовы установки имени/времени файла N записью файла N+1;
        // очередь ограничена (256 открытых дескрипторов максимум) — бэкпрешер.
        // Файлы завершаются в том же порядке; поток осушает очередь до выхода
        // из scope, так что отмена/ошибка консистентна: незавершённые
        // OutFile удаляются своим Drop как временные.
        let (fin_tx, fin_rx) =
            std::sync::mpsc::sync_channel::<(String, std::result::Result<OutFile, String>)>(256);
        let fin_reporter = reporter.clone();
        let finisher = s.spawn(move || -> Result<(), String> {
            let mut first_err: Option<String> = None;
            while let Ok((name, res)) = fin_rx.recv() {
                match res {
                    Ok(out) => {
                        // Отмена: очередь дренируем, но новые файлы не
                        // коммитим (OutFile в Drop удаляет временный файл).
                        if fin_reporter.is_cancelled() {
                            drop(out);
                            if first_err.is_none() {
                                first_err = Some("Операция отменена".to_string());
                            }
                        } else if let Err(e) = out.finish() {
                            if first_err.is_none() {
                                first_err = Some(format!("{name}: {e}"));
                            }
                        }
                    }
                    Err(e) => {
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                }
            }
            first_err.map_or(Ok(()), Err)
        });
        // локальный счётчик: глобальный static ронял параллельные
        // распаковки/проверки двух архивов (сброс чужого прогресса)
        let next_chunk = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // End-to-end backpressure: each task owns one permit until its decoded
        // buffer is written/dropped. A bounded result channel alone is not
        // enough because the receiver can move results into `ready` and free
        // the channel while an earlier chunk is still running.
        let worker_count = workers_extract().clamp(1, MAX_EXTRACT_WINDOW);
        let cap = worker_count;
        let (tx, rx) = std::sync::mpsc::sync_channel::<(
            usize,
            Result<(zeroize::Zeroizing<Vec<u8>>, ExtractChunkPermit), String>,
        )>(cap);
        let (permit_tx, permit_rx) = std::sync::mpsc::sync_channel::<()>(cap);
        for _ in 0..cap {
            // Приёмник ещё жив (локальная переменная), буфер ровно на cap.
            let _ = permit_tx.send(());
        }
        let permit_rx = std::sync::Arc::new(std::sync::Mutex::new(permit_rx));
        for _ in 0..worker_count {
            let tx = tx.clone();
            let next_chunk = next_chunk.clone();
            let used_chunks = used_chunks.clone();
            let permit_rx = permit_rx.clone();
            let permit_tx = permit_tx.clone();
            let reporter = reporter.clone();
            // CORE-04: один дескриптор файла на поток вместо File::open
            // на каждый чанк
            let mut fh = match super::volumes::AuraReader::open(path) {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx.send((usize::MAX, Err(e)));
                    break;
                }
            };
            let offsets = offsets.clone();
            let crypto = crypto.clone();
            s.spawn(move || loop {
                if permit_rx.lock_recover().recv().is_err() {
                    break;
                }
                let permit = ExtractChunkPermit::new(permit_tx.clone());
                // Проверка после permit: break без permit потерял бы токен
                // бюджета, и ждущие воркеры не проснулись бы никогда.
                if reporter.is_cancelled() {
                    break;
                }
                let i = next_chunk.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if i >= chunk_total {
                    drop(permit);
                    break;
                }
                let ci = used_chunks[i];
                match read_chunk_fh(&mut fh, index, ci, &offsets, (*crypto).as_ref()) {
                    Ok(data) => {
                        if tx.send((ci, Ok((data, permit)))).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        drop(permit);
                        let _ = tx.send((ci, Err(e)));
                        break;
                    }
                }
            });
        }
        drop(tx);

        let mut ordered = OrderedExtractChunks::new(used_chunks.as_slice(), rx);
        for f in &index.files {
            if reporter.is_cancelled() {
                return Err("Операция отменена".to_string());
            }
            if f.is_dir {
                continue;
            }
            if safe_rel(Path::new(""), &f.name).is_none() {
                eprintln!("aura: пропускаю запись с недопустимым именем: {}", f.name);
                continue;
            }
            // этап 7: precomp-PNG — собираем блоб, затем восстанавливаем PNG
            let precomp = f.precomp_png;
            let mut blob = Vec::new();
            let mut out_f: Option<OutFile> = if precomp {
                None
            } else {
                Some(new_out_file(&root, &f.name, f.mtime_ft)?)
            };
            for r in &f.refs {
                if reporter.is_cancelled() {
                    return Err("Операция отменена".to_string());
                }
                if r.len == 0 {
                    continue;
                }
                let want = r.chunk as usize;
                // Позиционное продвижение учитывает sparse chunk IDs; перед
                // записью helper удерживает текущий permit и освобождает skipped chunks.
                let data = ordered.get(want)?;
                let lo = r.offset as usize;
                let hi = (r.offset + r.len as u64) as usize;
                if hi > data.len() {
                    return Err(format!(
                        "Повреждённый индекс .aura (границы записи {})",
                        f.name
                    ));
                }
                if precomp {
                    append_precomp_blob(&mut blob, &data[lo..hi])?;
                } else {
                    let out = out_f
                        .as_mut()
                        .ok_or_else(|| format!("Внутренняя ошибка извлечения ({})", f.name))?;
                    out.write_all(&data[lo..hi])
                        .map_err(|e| format!("{}: {e}", f.name))?;
                }
            }
            if precomp {
                // этап 7: восстановить PNG из precomp-блоба
                let png =
                    restore_precomp_png(&blob, f.size).map_err(|e| format!("{}: {e}", f.name))?;
                let mut of = new_out_file(&root, &f.name, f.mtime_ft)?;
                of.write_all(&png).map_err(|e| format!("{}: {e}", f.name))?;
                fin_tx
                    .send((f.name.clone(), Ok(of)))
                    .map_err(|_| "Поток финализации остановлен".to_string())?;
            }
            if let Some(out) = out_f {
                fin_tx
                    .send((f.name.clone(), Ok(out)))
                    .map_err(|_| "Поток финализации остановлен".to_string())?;
            }
            // CORE-04: без sync_all (FlushFileBuffers) на каждый файл —
            // на NTFS это кратно замедляло архивы с тысячами мелких файлов
            report_progress(&f.name, "Извлечение", Some(f.size), true);
        }
        drop(fin_tx);
        // Ошибки финализации (rename/время) важны не меньше ошибок записи:
        // ждём осушения очереди и объединяем результаты.

        match finisher.join() {
            Ok(res) => res,
            Err(_) => Err("Поток финализации прерван".to_string()),
        }
    })
}

/// Извлечение дедуп-архива (этап 6): чанки запрашиваются по мере надобности;
/// декомпрессия последовательная, а FIFO-кэш ограничен по байтам, чтобы
/// очередь результатов не накапливала весь большой файл в RAM.
fn extract_aura_dedup(
    path: &Path,
    root: &SafeDir,
    index: &AuraIndex,
    secret: Option<&AuraSecret>,
) -> Result<(), String> {
    // каталоги
    for f in &index.files {
        if f.is_dir {
            let Some(dst) = safe_rel(Path::new(""), &f.name) else {
                // пустое/зарезервированное имя: пропускаем запись, а не
                // валим распаковку всего архива
                eprintln!("aura: пропускаю каталог с недопустимым именем: {}", f.name);
                continue;
            };
            root.create_dir_all(&dst)
                .map_err(|e| format!("{}: {e}", f.name))?;
        }
    }
    let file_len = crate::volumes::AuraReader::open(path)?.total_len()?;
    let offsets = prepare_chunks(index, file_len)?;
    let crypto = resolve_index_key(index, secret)?;
    let mut fh = super::volumes::AuraReader::open(path)?;
    const CACHE_CAP: usize = 160 * 1024 * 1024;
    let mut cache = FifoChunkCache::new(CACHE_CAP);
    let reporter = ProgressReporter::capture();

    for f in &index.files {
        if reporter.is_cancelled() {
            return Err("Операция отменена".to_string());
        }
        if f.is_dir {
            continue;
        }
        if safe_rel(Path::new(""), &f.name).is_none() {
            eprintln!("aura: пропускаю запись с недопустимым именем: {}", f.name);
            continue;
        }
        // этап 7: precomp-PNG — собираем блоб, затем восстанавливаем PNG
        let precomp = f.precomp_png;
        let mut blob = Vec::new();
        let mut out_f: Option<OutFile> = if precomp {
            None
        } else {
            Some(new_out_file(root, &f.name, f.mtime_ft)?)
        };
        for r in &f.refs {
            if reporter.is_cancelled() {
                return Err("Операция отменена".to_string());
            }
            if r.len == 0 {
                continue;
            }
            let want = r.chunk as usize;
            if cache.get(want).is_none() {
                let expected = index
                    .chunks
                    .get(want)
                    .ok_or_else(|| format!("Повреждённый индекс .aura (чанк {want} отсутствует)"))?
                    .orig_len as usize;
                cache.reserve_for(expected);
                let decoded = read_chunk_fh(&mut fh, index, want, &offsets, crypto.as_ref())?;
                let decoded_bytes = decoded.len();
                cache.insert(want, decoded, decoded_bytes);
            }
            let data = cache
                .get(want)
                .ok_or_else(|| format!("Повреждённый индекс .aura (чанк {want} не получен)"))?;
            let lo = r.offset as usize;
            let hi = (r.offset + r.len as u64) as usize;
            if hi > data.len() {
                return Err(format!(
                    "Повреждённый индекс .aura (границы записи {})",
                    f.name
                ));
            }
            if precomp {
                append_precomp_blob(&mut blob, &data[lo..hi])?;
            } else {
                let out = out_f
                    .as_mut()
                    .ok_or_else(|| format!("Внутренняя ошибка извлечения ({})", f.name))?;
                out.write_all(&data[lo..hi])
                    .map_err(|e| format!("{}: {e}", f.name))?;
            }
        }
        if precomp {
            let png = restore_precomp_png(&blob, f.size).map_err(|e| format!("{}: {e}", f.name))?;
            let mut of = new_out_file(root, &f.name, f.mtime_ft)?;
            of.write_all(&png).map_err(|e| format!("{}: {e}", f.name))?;
            of.finish().map_err(|e| format!("{}: {e}", f.name))?;
        }
        if let Some(out) = out_f {
            out.finish().map_err(|e| format!("{}: {e}", f.name))?;
        }
        report_progress(&f.name, "Извлечение", Some(f.size), true);
    }
    Ok(())
}

/// Результат извлечения записывается во временный файл; время и атомарная
/// установка выполняются после полной записи, а не через повторное открытие пути.
struct OutFile {
    f: aura_arc::extractor::SafeFile,
    mtime_ft: Option<u64>,
}

impl Write for OutFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.f.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.f.flush()
    }
}

impl OutFile {
    fn finish(mut self) -> Result<(), String> {
        self.f.flush().map_err(|e| e.to_string())?;
        if let Some(time) = self.mtime_ft.and_then(filetime_to_system_time) {
            let _ = self.f.set_modified(time);
        }
        self.f.commit().map_err(|e| e.to_string())
    }
}

fn new_out_file(root: &SafeDir, name: &str, mtime_ft: Option<u64>) -> Result<OutFile, String> {
    let relative =
        safe_rel(Path::new(""), name).ok_or_else(|| format!("Небезопасное имя записи: {name}"))?;
    let f = root
        .create_file(&relative)
        .map_err(|e| format!("{}: {e}", name))?;
    Ok(OutFile { f, mtime_ft })
}

fn filetime_to_system_time(ft: u64) -> Option<std::time::SystemTime> {
    // FILETIME (100 нс от 1601) → SystemTime
    const EPOCH_DIFF: u64 = 11_644_473_600; // секунд между 1601 и 1970
    let secs = ft / 10_000_000;
    let nanos = (ft % 10_000_000) * 100;
    if secs < EPOCH_DIFF {
        return None;
    }
    std::time::SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::new(
        secs - EPOCH_DIFF,
        nanos.min(999_999_999) as u32,
    ))
}

/// Распаковать только выбранные записи (индексы в index.files).
/// Читает только чанки, на которые ссылаются выбранные файлы.
pub fn extract_selected_aura(
    path: &Path,
    dir: &Path,
    index: &AuraIndex,
    indices: &[u32],
    password: Option<&str>,
) -> Result<(), String> {
    let secret = password.map(|pw| AuraSecret::Password(pw.to_string()));
    extract_selected_aura_secret(path, dir, index, indices, secret.as_ref())
}

/// Раунд 58 (33): выборочная распаковка с явным секретом.
pub fn extract_selected_aura_secret(
    path: &Path,
    dir: &Path,
    index: &AuraIndex,
    indices: &[u32],
    secret: Option<&AuraSecret>,
) -> Result<(), String> {
    let root = SafeDir::open(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let need: Vec<&AuraFileRef> = indices
        .iter()
        .filter_map(|&i| index.files.get(i as usize))
        .collect();
    // каталоги (пути нейтрализуются)
    for f in &need {
        if f.is_dir {
            let Some(dst) = safe_rel(Path::new(""), &f.name) else {
                // пустое/зарезервированное имя: пропускаем запись, а не
                // валим распаковку всего архива
                eprintln!("aura: пропускаю каталог с недопустимым именем: {}", f.name);
                continue;
            };
            root.create_dir_all(&dst)
                .map_err(|e| format!("{}: {e}", f.name))?;
        }
    }
    // Декодирование выбранных чанков — параллельный префетч: воркеры
    // разбирают уникальные чанки из списка первого использования, писатель
    // идёт по файлам последовательно и берёт чанки из кэша. Память ограничена
    // бюджетом байт (как прежний FIFO-кэш): резерв до декодирования,
    // освобождение при вытеснении из кэша писателем. Вытесненный чанк,
    // понадобившийся снова, писатель декодирует синхронно сам.
    let file_len = crate::volumes::AuraReader::open(path)?.total_len()?;
    let offsets = std::sync::Arc::new(prepare_chunks(index, file_len)?);
    let crypto = std::sync::Arc::new(resolve_index_key(index, secret)?);
    let mut need_chunks: Vec<usize> = Vec::new();
    {
        let mut seen = std::collections::HashSet::new();
        for f in &need {
            for r in &f.refs {
                let ci = r.chunk as usize;
                if seen.insert(ci) {
                    if ci >= index.chunks.len() {
                        return Err(format!(
                            "Повреждённый индекс .aura (чанк {} отсутствует)",
                            r.chunk
                        ));
                    }
                    need_chunks.push(ci);
                }
            }
        }
    }
    const DECODE_BUDGET: usize = 160 * 1024 * 1024;
    struct ByteBudget {
        used: std::sync::Mutex<usize>,
        cv: std::sync::Condvar,
    }
    impl ByteBudget {
        fn reserve(&self, n: usize, stop: &std::sync::atomic::AtomicBool) -> bool {
            let mut u = self.used.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                if stop.load(std::sync::atomic::Ordering::Relaxed) {
                    return false;
                }
                if *u + n <= DECODE_BUDGET || *u == 0 {
                    *u += n;
                    return true;
                }
                u = self.cv.wait(u).unwrap_or_else(|p| p.into_inner());
            }
        }
        fn release(&self, n: usize) {
            let mut u = self.used.lock().unwrap_or_else(|p| p.into_inner());
            *u = u.saturating_sub(n);
            self.cv.notify_all();
        }
        fn wake_all(&self) {
            self.cv.notify_all();
        }
    }
    let stop = std::sync::atomic::AtomicBool::new(false);
    let first_error: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    let budget = ByteBudget {
        used: std::sync::Mutex::new(0),
        cv: std::sync::Condvar::new(),
    };
    let next_chunk = std::sync::atomic::AtomicUsize::new(0);
    let worker_count = workers_extract()
        .clamp(1, MAX_EXTRACT_WINDOW)
        .min(need_chunks.len().max(1));
    let (tx, rx) = std::sync::mpsc::sync_channel::<(
        usize,
        Result<zeroize::Zeroizing<Vec<u8>>, String>,
    )>(worker_count * 2);
    let mut fh = crate::volumes::AuraReader::open(path)?;
    let reporter = ProgressReporter::capture();
    std::thread::scope(|s| {
        for _ in 0..worker_count {
            let tx = tx.clone();
            let next_chunk = &next_chunk;
            let need_chunks = &need_chunks;
            let budget = &budget;
            let stop = &stop;
            let first_error = &first_error;
            let offsets = &offsets;
            let crypto = &crypto;
            let reporter = &reporter;
            s.spawn(move || {
                let mut fh = match crate::volumes::AuraReader::open(path) {
                    Ok(f) => f,
                    Err(e) => {
                        let mut fe = first_error.lock().unwrap_or_else(|p| p.into_inner());
                        if fe.is_none() {
                            *fe = Some(e);
                        }
                        return;
                    }
                };
                loop {
                    if stop.load(std::sync::atomic::Ordering::Relaxed) || reporter.is_cancelled() {
                        break;
                    }
                    let k = next_chunk.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(&ci) = need_chunks.get(k) else {
                        break;
                    };
                    let orig = index.chunks[ci].orig_len as usize;
                    if !budget.reserve(orig, stop) {
                        break;
                    }
                    match read_chunk_fh(
                        &mut fh,
                        index,
                        ci,
                        offsets,
                        match &**crypto {
                            Some(v) => Some(v),
                            None => None,
                        },
                    ) {
                        Ok(bytes) => {
                            if tx.send((ci, Ok(bytes))).is_err() {
                                budget.release(orig);
                                break;
                            }
                        }
                        Err(e) => {
                            budget.release(orig);
                            {
                                let mut fe = first_error.lock().unwrap_or_else(|p| p.into_inner());
                                if fe.is_none() {
                                    *fe = Some(e.clone());
                                }
                            }
                            let _ = tx.send((ci, Err(e)));
                            break;
                        }
                    }
                }
            });
        }
        drop(tx);
        let mut writer = || -> Result<(), String> {
            struct Cache {
                map: std::collections::HashMap<usize, zeroize::Zeroizing<Vec<u8>>>,
                order: std::collections::VecDeque<usize>,
                reserved: std::collections::HashSet<usize>,
                bytes: usize,
            }
            impl Cache {
                fn insert(
                    &mut self,
                    ci: usize,
                    data: zeroize::Zeroizing<Vec<u8>>,
                    is_reserved: bool,
                    budget: &ByteBudget,
                    index: &AuraIndex,
                ) {
                    if self.map.contains_key(&ci) {
                        if is_reserved {
                            budget.release(index.chunks[ci].orig_len as usize);
                        }
                        return;
                    }
                    self.bytes += data.len();
                    self.order.push_back(ci);
                    if is_reserved {
                        self.reserved.insert(ci);
                    }
                    self.map.insert(ci, data);
                }
                fn remove_one(
                    &mut self,
                    ci: usize,
                    budget: &ByteBudget,
                    index: &AuraIndex,
                ) -> bool {
                    let Some(data) = self.map.remove(&ci) else {
                        return false;
                    };
                    self.bytes = self.bytes.saturating_sub(data.len());
                    self.order.retain(|&x| x != ci);
                    if self.reserved.remove(&ci) {
                        budget.release(index.chunks[ci].orig_len as usize);
                    }
                    true
                }
                fn evict(
                    &mut self,
                    budget: &ByteBudget,
                    index: &AuraIndex,
                    guard: &std::collections::HashSet<usize>,
                ) {
                    while self.bytes > DECODE_BUDGET {
                        let victim = self.order.iter().copied().find(|ci| !guard.contains(ci));
                        match victim {
                            Some(ci) => {
                                self.remove_one(ci, budget, index);
                            }
                            None => break,
                        }
                    }
                }
                fn evict_any_except(
                    &mut self,
                    budget: &ByteBudget,
                    index: &AuraIndex,
                    except: usize,
                ) -> bool {
                    let victim = self.order.iter().copied().find(|&ci| ci != except);
                    match victim {
                        Some(ci) => self.remove_one(ci, budget, index),
                        None => false,
                    }
                }
                /// Освободить место под чанк `except` размером `need`:
                /// вытеснять старейшие, кроме защищаемого. Нужно, чтобы
                /// воркеры, ждущие резерв бюджета, могли двинуться дальше.
                fn make_room(
                    &mut self,
                    budget: &ByteBudget,
                    index: &AuraIndex,
                    except: usize,
                    need: usize,
                ) {
                    while self.bytes + need > DECODE_BUDGET {
                        if !self.evict_any_except(budget, index, except) {
                            break;
                        }
                    }
                }
            }
            let mut cache = Cache {
                map: std::collections::HashMap::new(),
                order: std::collections::VecDeque::new(),
                reserved: std::collections::HashSet::new(),
                bytes: 0,
            };
            let mut pending: std::collections::HashSet<usize> =
                need_chunks.iter().copied().collect();
            for f in &need {
                if reporter.is_cancelled() {
                    return Err("Операция отменена".to_string());
                }
                if f.is_dir {
                    continue;
                }
                if safe_rel(Path::new(""), &f.name).is_none() {
                    eprintln!("aura: пропускаю запись с недопустимым именем: {}", f.name);
                    continue;
                }
                // этап 7: precomp-PNG — собираем блоб, затем восстанавливаем PNG
                let precomp = f.precomp_png;
                let mut blob = Vec::new();
                let mut out_f: Option<OutFile> = if precomp {
                    None
                } else {
                    Some(new_out_file(&root, &f.name, f.mtime_ft)?)
                };
                for r in &f.refs {
                    if reporter.is_cancelled() {
                        return Err("Операция отменена".to_string());
                    }
                    if r.len == 0 {
                        continue;
                    }
                    let ci = r.chunk as usize;
                    if !cache.map.contains_key(&ci) {
                        let orig_len = index
                            .chunks
                            .get(ci)
                            .ok_or_else(|| {
                                format!("Повреждённый индекс .aura (чанк {} отсутствует)", r.chunk)
                            })?
                            .orig_len as usize;
                        // Сначала освободить бюджет воркерам, затем разобрать уже
                        // готовые результаты и дождаться именно этот чанк.
                        cache.make_room(&budget, index, ci, orig_len);
                        while let Ok((rci, res)) = rx.try_recv() {
                            pending.remove(&rci);
                            match res {
                                Ok(data) => {
                                    cache.insert(rci, data, true, &budget, index);
                                    cache.evict(
                                        &budget,
                                        index,
                                        &std::collections::HashSet::from([ci]),
                                    );
                                }
                                Err(e) => return Err(e),
                            }
                            if cache.map.contains_key(&ci) {
                                break;
                            }
                        }
                        while !cache.map.contains_key(&ci) {
                            match rx.recv() {
                                Ok((rci, res)) => {
                                    pending.remove(&rci);
                                    match res {
                                        Ok(data) => {
                                            cache.insert(rci, data, true, &budget, index);
                                            cache.evict(
                                                &budget,
                                                index,
                                                &std::collections::HashSet::from([ci]),
                                            );
                                            cache.make_room(&budget, index, ci, orig_len);
                                        }
                                        Err(e) => return Err(e),
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        if !cache.map.contains_key(&ci) {
                            if reporter.is_cancelled() {
                                return Err("Операция отменена".to_string());
                            }
                            // Воркеры недоступны/завершились (или результат потерян):
                            // синхронно читаем сами. Дубль воркера позже придёт в
                            // канал и будет отброшен writer-дренажом с release резерва.
                            let decoded = read_chunk_fh(
                                &mut fh,
                                index,
                                ci,
                                &offsets,
                                match &*crypto {
                                    Some(v) => Some(v),
                                    None => None,
                                },
                            )?;
                            cache.insert(ci, decoded, false, &budget, index);
                            cache.evict(&budget, index, &std::collections::HashSet::from([ci]));
                        }
                    }
                    let d = cache
                        .map
                        .get(&ci)
                        .ok_or_else(|| format!("Чанк {} не прочитан", r.chunk))?;
                    let lo = r.offset as usize;
                    let hi = (r.offset + r.len as u64) as usize;
                    if hi > d.len() {
                        return Err(format!(
                            "Повреждённый индекс .aura (границы записи {})",
                            f.name
                        ));
                    }
                    if precomp {
                        append_precomp_blob(&mut blob, &d[lo..hi])?;
                    } else {
                        let out = out_f
                            .as_mut()
                            .ok_or_else(|| format!("Внутренняя ошибка извлечения ({})", f.name))?;
                        out.write_all(&d[lo..hi])
                            .map_err(|e| format!("{}: {e}", f.name))?;
                    }
                }
                if precomp {
                    let png = restore_precomp_png(&blob, f.size)
                        .map_err(|e| format!("{}: {e}", f.name))?;
                    let mut of = new_out_file(&root, &f.name, f.mtime_ft)?;
                    of.write_all(&png).map_err(|e| format!("{}: {e}", f.name))?;
                    of.finish().map_err(|e| format!("{}: {e}", f.name))?;
                }
                if let Some(out) = out_f {
                    out.finish().map_err(|e| format!("{}: {e}", f.name))?;
                }
                // CORE-04: без sync_all на каждый файл
                report_progress(&f.name, "Извлечение", Some(f.size), true);
            }
            Ok(())
        };
        let result = writer();
        // Остановить префетч и разбудить ждущих резерв воркеров, затем
        // дренировать канал: воркеры, заблокированные на отправке в полный
        // sync_channel, смогут завершиться, а scope — их дождаться.
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        budget.wake_all();
        while let Ok((ci, res)) = rx.recv() {
            if res.is_ok() {
                if let Some(chunk) = index.chunks.get(ci) {
                    budget.release(chunk.orig_len as usize);
                }
            }
        }
        result
    })
}

/// Проверка целостности: BLAKE3 всех чанков (параллельно, гигабайты/с).
pub fn verify_aura(path: &Path, index: &AuraIndex, password: Option<&str>) -> Result<(), String> {
    let secret = password.map(|pw| AuraSecret::Password(pw.to_string()));
    verify_aura_secret(path, index, secret.as_ref())
}

/// Раунд 58 (33): проверка целостности с явным секретом (пароль/ML-KEM).
pub fn verify_aura_secret(
    path: &Path,
    index: &AuraIndex,
    secret: Option<&AuraSecret>,
) -> Result<(), String> {
    // проверяем только достижимые чанки (после append в индексе остаются
    // чанки заменённых файлов, которые никто не читает)
    let mut used_chunks: Vec<usize> = index
        .files
        .iter()
        .flat_map(|f| f.refs.iter().map(|r| r.chunk as usize))
        .collect();
    used_chunks.sort_unstable();
    used_chunks.dedup();
    let used_chunks = std::sync::Arc::new(used_chunks);
    let file_len = crate::volumes::AuraReader::open(path)?.total_len()?;
    let offsets = std::sync::Arc::new(prepare_chunks(index, file_len)?);
    let crypto = std::sync::Arc::new(resolve_index_key(index, secret)?);
    std::thread::scope(|s| -> Result<(), String> {
        // локальный счётчик (см. extract_aura: глобальный static — гонка)
        let next_chunk = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // backpressure: ограниченный канал (≈2×воркеров)
        let cap = workers_extract().saturating_mul(2).max(1);
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(cap);
        let total = used_chunks.len();
        for _ in 0..workers_extract() {
            let tx = tx.clone();
            let next_chunk = next_chunk.clone();
            let used_chunks = used_chunks.clone();
            let mut fh = match super::volumes::AuraReader::open(path) {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    break;
                }
            };
            let index = index;
            let offsets = offsets.clone();
            let crypto = crypto.clone();
            s.spawn(move || loop {
                let i = next_chunk.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if i >= total {
                    break;
                }
                let ci = used_chunks[i];
                match read_chunk_fh(&mut fh, index, ci, &offsets, (*crypto).as_ref()) {
                    Ok(_) => {
                        if tx.send(Ok(())).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        break;
                    }
                }
            });
        }
        drop(tx);
        // собираем ВСЕ ошибки, а не только последнюю
        let mut errors: Vec<String> = Vec::new();
        for _ in 0..total {
            match rx.recv() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => errors.push(e),
                Err(_) => break,
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    })
}

#[cfg(test)]
mod multi_recipient_tests {
    // use super::*; — модуль без ссылок на super (имена только std)

    /// Раунд 58 (37): мультикапсула KEM на уровне kem.rs — несколько
    /// получателей в одном payload, чужой ключ не декапсулирует.
    #[test]
    fn kem_envelope_multi_recipient() {
        let (_sk1, pk1) = crate::kem::generate_pair().unwrap();
        let (sk2, pk2) = crate::kem::generate_pair().unwrap();
        let (_sk3, pk3) = crate::kem::generate_pair().unwrap();
        let salt = [7u8; 16];
        let (dek, payload) = crate::kem::build_envelope(&[pk1, pk2, pk3], &salt).unwrap();
        assert_eq!(payload.len(), 2 + 3 * crate::kem::MLKEM_ENVELOPE_ENTRY_LEN);
        // получатель 2 и 3 декапсулируют один и тот же DEK
        assert_eq!(
            crate::kem::decap_envelope(&sk2, &salt, &payload).unwrap(),
            dek
        );
        let (_sk3b, _) = crate::kem::generate_pair().unwrap();
        // чужой ключ не декапсулирует ни одну запись
        assert!(crate::kem::decap_envelope(&_sk3b, &salt, &payload).is_err());
        // повреждённый count
        let mut bad = payload.clone();
        bad[1] = 0;
        assert!(crate::kem::decap_envelope(&sk2, &salt, &bad).is_err());
        let mut bad2 = payload.clone();
        bad2[1] = 4;
        assert!(crate::kem::decap_envelope(&sk2, &salt, &bad2).is_err());
        // пустой список получателей отклонён
        assert!(crate::kem::build_envelope(&[], &salt).is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aura_test_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn archive_save_reports_final_phases_in_order_and_stops_after_replace() {
        use std::sync::{Arc, Mutex};

        let d = tmp_dir("final_phases");
        let src = d.join("data.bin");
        std::fs::write(&src, vec![0xC7_u8; 400 * 1024]).unwrap();
        let out = d.join("phases.aura");

        let stages = Arc::new(Mutex::new(Vec::<String>::new()));
        let handler_stages = stages.clone();
        let session = aura_arc::progress::ProgressSession::new(Arc::new(move |info| {
            handler_stages.lock_recover().push(info.stage.clone());
        }));
        let scope = session.enter();
        compress_aura(std::slice::from_ref(&src), &out, 3).unwrap();
        drop(scope);

        let stages = stages.lock_recover().clone();
        let position = |stage: &str| {
            stages
                .iter()
                .position(|seen| seen == stage)
                .unwrap_or_else(|| panic!("этап {stage} не отправлен: {stages:?}"))
        };
        let index = position(AURA_INDEX_STAGE);
        let sync = position(AURA_SYNC_STAGE);
        let finalize = position(AURA_FINALIZE_STAGE);
        // «Сохранение архива» законно идёт раньше индекса: писатель ещё
        // дописывает очередь чанков, пока чтение уже завершено.
        assert!(
            stages[..index].iter().any(|seen| seen == AURA_SAVE_STAGE),
            "запись архива не показана до индекса: {stages:?}"
        );
        assert!(
            index < sync && sync < finalize,
            "финальные этапы перепутаны: {stages:?}"
        );
        // После атомарной замены файла прогресс не шлётся: иначе окно
        // откатилось бы с «Завершения» назад к «Упаковке» перед «Готово».
        assert_eq!(
            stages.last().map(String::as_str),
            Some(AURA_FINALIZE_STAGE),
            "лишнее событие после замены файла: {stages:?}"
        );
        assert!(
            !stages[finalize..].contains(&"Упаковка".to_string()),
            "«Упаковка» после завершения: {stages:?}"
        );
        assert!(out.is_file());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn reorder_window_backpressures_until_results_are_written_in_order() {
        use std::sync::atomic::AtomicBool;
        use std::sync::mpsc::TryRecvError;

        let capacity = 2;
        let (release, available) = new_in_flight_window(capacity);
        let failed = AtomicBool::new(false);
        for _ in 0..capacity {
            acquire_in_flight(&available, &failed).unwrap();
        }
        assert!(matches!(available.try_recv(), Err(TryRecvError::Empty)));

        let mut next = 0;
        let mut pending = std::collections::BTreeMap::new();
        let mut written = Vec::new();
        let drained = push_ordered_result(&mut pending, &mut next, 1, 1, |seq, value| {
            assert_eq!(seq, value);
            written.push(seq);
            release.send(()).unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(drained, 0);
        assert_eq!(pending.len(), 1);
        assert!(written.is_empty(), "later chunks must wait for the gap");
        assert!(matches!(available.try_recv(), Err(TryRecvError::Empty)));

        let drained = push_ordered_result(&mut pending, &mut next, 0, 0, |seq, value| {
            assert_eq!(seq, value);
            written.push(seq);
            release.send(()).unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(drained, 2);
        assert_eq!(written, [0, 1]);
        assert_eq!(next, 2);
        assert!(pending.is_empty());
        assert!(available.try_recv().is_ok());
        assert!(available.try_recv().is_ok());
    }

    #[test]
    fn solid_chunk_snapshot_keeps_history_for_odd_chunks_only() {
        let mut prev: Option<std::sync::Arc<Vec<u8>>> = None;
        for seq in 0..6usize {
            let data = vec![seq as u8; 8];
            let history = if seq % 2 == 1 { prev.take() } else { None };
            let snapshot = solid_chunk_snapshot(seq, &data);
            if seq % 2 == 1 {
                let history = history.expect("нечётный чанк должен видеть предыдущий чётный");
                assert_eq!(history.as_slice(), &[seq as u8 - 1; 8]);
                assert!(snapshot.is_none(), "нечётный snapshot не нужен");
            } else {
                assert!(history.is_none());
                assert_eq!(
                    snapshot.as_deref().map(Vec::as_slice),
                    Some(data.as_slice())
                );
            }
            prev = snapshot;
        }
        assert!(
            prev.is_none(),
            "последний чанк не должен удерживать snapshot"
        );
    }

    #[test]
    fn waiting_reader_stops_promptly_when_cancellation_is_signalled() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let (release, available) = new_in_flight_window(1);
        let failed = Arc::new(AtomicBool::new(false));
        acquire_in_flight(&available, &failed).unwrap();
        let worker_failed = failed.clone();
        let waiter = std::thread::spawn(move || acquire_in_flight(&available, &worker_failed));

        std::thread::sleep(std::time::Duration::from_millis(40));
        failed.store(true, Ordering::SeqCst);
        assert_eq!(waiter.join().unwrap().unwrap_err(), "Упаковка остановлена");
        drop(release);
    }

    #[test]
    fn progress_cancellation_unwinds_after_chunk_submission() {
        use std::sync::Arc;

        let d = tmp_dir("cancel_stream");
        let src = d.join("large.bin");
        let size = CHUNK_TARGET as u64 + 3 * READ_PROGRESS_CHUNK;
        File::create(&src).unwrap().set_len(size).unwrap();
        let sink = d.join("partial.aura");
        File::create(&sink).unwrap();
        let cancel_at = CHUNK_TARGET as u64 + READ_PROGRESS_CHUNK;
        let session = aura_arc::progress::ProgressSession::new(Arc::new(move |info| {
            if info.stage == "Упаковка" && info.file_bytes_done >= cancel_at {
                panic!("test cancellation");
            }
        }));
        let _scope = session.enter();
        let entries = vec![("large.bin".to_string(), false, src, None, None)];
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pack_entries(
                &entries,
                CodecCfg {
                    zstd: None,
                    lzma_dict: None,
                    wlog_max: 27,
                    method: CompressMethod::Zstd,
                    hybr_level: None,
                },
                None,
                0,
                0,
                false,
                &sink,
                0,
                None,
            )
        }));
        drop(_scope);
        let written_before_unwind = std::fs::metadata(&sink).unwrap().len();
        let _ = std::fs::remove_dir_all(&d);
        assert!(
            result.is_err(),
            "the progress callback should cancel packing"
        );
        assert_eq!(
            written_before_unwind, CHUNK_TARGET as u64,
            "the submitted solid chunk must be drained before unwind"
        );
    }

    #[test]
    fn scoped_cancel_check_stops_before_finishing_the_current_file() {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        use std::sync::Arc;

        let d = tmp_dir("cancel_current_file");
        let src = d.join("large.bin");
        let size = CHUNK_TARGET as u64 * 4;
        File::create(&src).unwrap().set_len(size).unwrap();
        let sink = d.join("partial-cancel.aura");
        File::create(&sink).unwrap();
        let cancel_at = CHUNK_TARGET as u64 + READ_PROGRESS_CHUNK;
        let cancelled = Arc::new(AtomicBool::new(false));
        let max_file_bytes = Arc::new(AtomicU64::new(0));
        let handler_cancelled = cancelled.clone();
        let handler_max_file_bytes = max_file_bytes.clone();
        let handler: aura_arc::progress::ProgressHandler = Arc::new(move |info| {
            if info.stage == "Упаковка" {
                handler_max_file_bytes.fetch_max(info.file_bytes_done, Ordering::SeqCst);
                if info.file_bytes_done >= cancel_at {
                    handler_cancelled.store(true, Ordering::SeqCst);
                }
            }
        });
        let check_cancelled = cancelled.clone();
        let session = aura_arc::progress::ProgressSession::with_cancel_check(
            handler,
            Some(Arc::new(move || check_cancelled.load(Ordering::SeqCst))),
        );
        let _scope = session.enter();
        let entries = vec![("large.bin".to_string(), false, src, None, None)];
        let result = pack_entries(
            &entries,
            CodecCfg {
                zstd: None,
                lzma_dict: None,
                wlog_max: 27,
                method: CompressMethod::Zstd,
                hybr_level: None,
            },
            None,
            0,
            0,
            false,
            &sink,
            0,
            None,
        );
        let bytes_read = max_file_bytes.load(Ordering::SeqCst);
        drop(_scope);
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(result.err().as_deref(), Some("Операция отменена"));
        assert!(cancelled.load(Ordering::SeqCst));
        assert!(
            bytes_read >= cancel_at,
            "the cancellation threshold was reached"
        );
        assert!(
            bytes_read < size,
            "cancellation must stop reading before the current file is complete"
        );
    }

    #[test]
    fn dedup_cancellation_unwinds_after_pack_submission() {
        use std::sync::Arc;

        let d = tmp_dir("cancel_dedup_stream");
        let src = d.join("large.bin");
        let size = CHUNK_TARGET + 4 * CDC_MAX;
        let payload = rnd_payload(size, 0x13A5_7B9D);
        std::fs::write(&src, payload).unwrap();
        let sink = d.join("partial-dedup.aura");
        File::create(&sink).unwrap();
        // Wait until the CDC reader has processed past one full pack boundary;
        // cancellation then unwinds after a pack has been submitted, with more
        // source bytes still buffered for FastCDC.
        let cancel_at = CHUNK_TARGET as u64 + CDC_MAX as u64 + READ_PROGRESS_CHUNK;
        let session = aura_arc::progress::ProgressSession::new(Arc::new(move |info| {
            if info.stage == "Упаковка" && info.file_bytes_done >= cancel_at {
                panic!("test cancellation");
            }
        }));
        let scope = session.enter();
        let entries = vec![("large.bin".to_string(), false, src, None, None)];
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pack_dedup(
                &entries,
                CodecCfg {
                    zstd: None,
                    lzma_dict: None,
                    wlog_max: 27,
                    method: CompressMethod::Zstd,
                    hybr_level: None,
                },
                None,
                0,
                0,
                false,
                Default::default(),
                &sink,
                0,
                None,
            )
        }));
        drop(scope);
        let written_before_unwind = std::fs::metadata(&sink).unwrap().len();
        let _ = std::fs::remove_dir_all(&d);
        assert!(
            result.is_err(),
            "the progress callback should cancel packing"
        );
        assert!(
            written_before_unwind >= CHUNK_TARGET as u64,
            "the submitted dedup pack must be drained before unwind"
        );
    }

    #[test]
    fn extract_cancel_check_stops_extraction() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let d = tmp_dir("extract_cancel");
        let src = d.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("big.bin"), rnd_payload(8 * 1024 * 1024, 7)).unwrap();
        let arc = d.join("payload.aura");
        compress_aura(std::slice::from_ref(&src), &arc, 4).unwrap();
        let (index, _, _) = open_index(&arc).unwrap();

        // «Отмена» с самого старта: оба пути извлечения обязаны остановиться
        // с «Операция отменена» и не создать файл (раньше проверки отмены в
        // извлечении не было — окно прогресса жмало отмену впустую).
        let cancelled = Arc::new(AtomicBool::new(true));
        let check = cancelled.clone();
        let session = aura_arc::progress::ProgressSession::with_cancel_check(
            Arc::new(|_| {}),
            Some(Arc::new(move || check.load(Ordering::SeqCst))),
        );
        let _scope = session.enter();

        let out = d.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let res = extract_aura(&arc, &out, &index, None);
        assert_eq!(res.err().as_deref(), Some("Операция отменена"));
        assert!(
            !out.join("src").join("big.bin").exists(),
            "отменённое извлечение не должно создавать файл"
        );

        let file_idx = index
            .files
            .iter()
            .position(|f| f.name.ends_with("big.bin"))
            .expect("big.bin в индексе") as u32;
        let out2 = d.join("out2");
        std::fs::create_dir_all(&out2).unwrap();
        let res2 = extract_selected_aura(&arc, &out2, &index, &[file_idx], None);
        assert_eq!(res2.err().as_deref(), Some("Операция отменена"));
        assert!(!out2.join("src").join("big.bin").exists());
        drop(_scope);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn aura_roundtrip_list_extract_selected() {
        let d = tmp_dir("rt");
        let src = d.join("src");
        let sub = src.join("вложенная папка");
        std::fs::create_dir_all(&sub).unwrap();
        // большие данные, чтобы чанкование и слайсы по чанкам сработали:
        // два файла, суммарно ~70 МБ (>2 чанков), плюс мелкие и пустой
        let big = |seed: u8, len: usize| -> Vec<u8> {
            let mut v = Vec::with_capacity(len);
            for i in 0..len {
                v.push((seed.wrapping_add((i * 7) as u8)).wrapping_mul(31 ^ (i as u8)));
            }
            v
        };
        std::fs::write(src.join("Тест.txt"), "кириллический текст\n").unwrap();
        std::fs::write(src.join("big1.bin"), big(1, 40_000_000)).unwrap();
        std::fs::write(sub.join("big2.bin"), big(2, 30_000_000)).unwrap();
        std::fs::write(src.join("empty.txt"), "").unwrap();

        let arc = d.join("test.aura");
        compress_aura(std::slice::from_ref(&src), &arc, 6).expect("сжатие");

        // открытие: O(1), список совпадает
        let (index, _, _) = open_index(&arc).expect("индекс");
        let (bytes, files) = index.totals();
        assert!(files >= 3, "файлов: {files}");
        assert!(bytes >= 70_000_000, "байт: {bytes}");

        // полная распаковка, содержимое бит-в-бит
        let dst = d.join("out");
        std::fs::create_dir_all(&dst).unwrap();
        extract_aura(&arc, &dst, &index, None).expect("распаковка");
        assert_eq!(
            std::fs::read(dst.join("src/Тест.txt")).unwrap(),
            std::fs::read(src.join("Тест.txt")).unwrap()
        );
        assert_eq!(
            std::fs::read(dst.join("src/big1.bin")).unwrap(),
            std::fs::read(src.join("big1.bin")).unwrap()
        );
        assert_eq!(
            std::fs::read(dst.join("src/вложенная папка/big2.bin")).unwrap(),
            std::fs::read(sub.join("big2.bin")).unwrap()
        );
        assert!(dst.join("src/empty.txt").exists());

        // выборочное: только big1.bin — и целостность
        let idx_big1 = index
            .files
            .iter()
            .position(|f| f.name == "src/big1.bin")
            .unwrap() as u32;
        let sel = d.join("sel");
        std::fs::create_dir_all(&sel).unwrap();
        extract_selected_aura(&arc, &sel, &index, &[idx_big1], None).expect("выборочное");
        assert_eq!(
            std::fs::read(sel.join("src/big1.bin")).unwrap(),
            std::fs::read(src.join("big1.bin")).unwrap()
        );
        verify_aura(&arc, &index, None).expect("целостность");
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod hostile_tests {
    use super::*;
    use std::path::PathBuf;

    /// Собрать .aura с произвольным (злонамеренным) футером поверх
    /// нормального архива.
    fn repack_with_footer(orig: &Path, footer: Vec<u8>, total_orig: u64) -> PathBuf {
        let bytes = std::fs::read(orig).unwrap();
        let (foff, _flen, _tot, _h, _fl) = read_trailer(&bytes).unwrap();
        let mut out: Vec<u8> = bytes[..foff as usize].to_vec();
        out.extend_from_slice(&footer);
        let fh = blake3::hash(&footer);
        let trailer = build_trailer(
            footer.len() as u64,
            foff,
            total_orig,
            fh.as_bytes(),
            0,
            FOOTER_VERSION_PLAIN,
        )
        .expect("valid test trailer");
        out.extend_from_slice(&trailer);
        let p = orig.parent().unwrap().join("hostile.aura");
        std::fs::write(&p, &out).unwrap();
        p
    }

    #[test]
    fn hostile_footer_no_panic() {
        let d = std::env::temp_dir().join(format!("aura_hostile_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let src = d.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("ok.txt"), "данные").unwrap();
        let arc = d.join("good.aura");
        compress_aura(std::slice::from_ref(&src), &arc, 4).unwrap();

        // 1. фантастические счётчики (OOM/overflow без клампов)
        let mut f = Vec::new();
        f.extend_from_slice(MAGIC_INDEX);
        f.extend_from_slice(&VERSION.to_le_bytes());
        f.extend_from_slice(&u64::MAX.to_le_bytes()); // file_count
        let hostile = repack_with_footer(&arc, f, 0);
        assert!(
            open_index(&hostile).is_err(),
            "должна быть ошибка, не паника"
        );

        // 2. обрезанный футер (границы read_*)
        let mut f2 = Vec::new();
        f2.extend_from_slice(MAGIC_INDEX);
        f2.extend_from_slice(&VERSION.to_le_bytes());
        f2.extend_from_slice(&10u64.to_le_bytes());
        f2.extend_from_slice(&[0u8; 5]); // запись файла обрезана
        let hostile2 = repack_with_footer(&arc, f2, 0);
        assert!(open_index(&hostile2).is_err());

        // 3. файлы не тронуты
        assert!(arc.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn index_name_decoder_keeps_lossy_utf8_compatibility() {
        assert_eq!(decode_index_name(b"a\xffb").unwrap(), "a\u{fffd}b");
        assert_eq!(decode_index_name(&[0xe2, 0x82]).unwrap(), "\u{fffd}");
    }

    #[test]
    fn bounded_footer_builder_roundtrips_through_index_parser() {
        let file = AuraFileRef {
            name: "empty.txt".into(),
            is_dir: false,
            precomp_png: false,
            size: 0,
            mtime_ft: None,
            refs: Vec::new(),
        };
        let footer = build_footer(&[file], &[], &[], &[], FOOTER_VERSION_PLAIN)
            .expect("bounded footer")
            .0;
        let index = parse_footer(&footer, 0, 0).expect("index parser");
        assert_eq!(index.files.len(), 1);
        assert_eq!(index.files[0].name, "empty.txt");
        assert!(index.chunks.is_empty());
    }

    #[test]
    fn footer_total_and_exact_length_are_validated() {
        let file = AuraFileRef {
            name: "empty.txt".into(),
            is_dir: false,
            precomp_png: false,
            size: 0,
            mtime_ft: None,
            refs: Vec::new(),
        };
        let footer = build_footer(&[file], &[], &[], &[], FOOTER_VERSION_PLAIN)
            .unwrap()
            .0;
        assert!(parse_footer(&footer, 0, 0).is_ok());
        assert!(parse_footer(&footer, 1, 0).is_err());

        let mut trailing = footer.clone();
        trailing.push(0);
        assert!(parse_footer(&trailing, 0, 0).is_err());

        let mut trailer = build_trailer(
            footer.len() as u64,
            0,
            0,
            blake3::hash(&footer).as_bytes(),
            0,
            FOOTER_VERSION_PLAIN,
        )
        .unwrap();
        assert!(read_trailer(&trailer).is_some());
        trailer[72] ^= 1;
        assert!(read_trailer(&trailer).is_none());
    }

    #[test]
    fn footer_rejects_unknown_codec_and_filter_ids() {
        fn footer(codec: u8) -> Vec<u8> {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(MAGIC_INDEX);
            bytes.extend_from_slice(&VERSION.to_le_bytes());
            bytes.extend_from_slice(&0u64.to_le_bytes()); // no files
            bytes.extend_from_slice(&1u32.to_le_bytes()); // one chunk
            bytes.extend_from_slice(&1u64.to_le_bytes()); // compressed length
            bytes.extend_from_slice(&1u32.to_le_bytes()); // original length
            bytes.extend_from_slice(&[0u8; 32]); // hash
            bytes.extend_from_slice(&0u64.to_le_bytes()); // chunk offset
            bytes.extend_from_slice(&0u64.to_le_bytes()); // FEC offset
            bytes.push(codec);
            bytes.extend_from_slice(&0u64.to_le_bytes()); // nonce index
            bytes.extend_from_slice(&0u64.to_le_bytes()); // total original size
            bytes
        }

        let supported = [
            CODEC_ZSTD,
            CODEC_LZMA2,
            CODEC_HYBR,
            (FILTER_BCJ_X86 << 4) | CODEC_ZSTD,
            (FILTER_DELTA1 << 4) | CODEC_ZSTD,
            (FILTER_DELTA4 << 4) | CODEC_ZSTD,
        ];
        for codec in supported {
            assert!(
                parse_footer(&footer(codec), 0, 0).is_ok(),
                "rejected supported codec/filter byte {codec:#x}"
            );
        }

        for codec in [0x03, 0x0f, (6 << 4) | CODEC_ZSTD, (15 << 4) | CODEC_HYBR] {
            assert!(
                parse_footer(&footer(codec), 0, 0).is_err(),
                "accepted unsupported codec/filter byte {codec:#x}"
            );
        }
    }

    #[test]
    fn index_record_counts_are_rejected_before_reserving_vectors() {
        let mut excessive_files = Vec::new();
        excessive_files.extend_from_slice(MAGIC_INDEX);
        excessive_files.extend_from_slice(&VERSION.to_le_bytes());
        excessive_files.extend_from_slice(&((MAX_AURA_FILES as u64) + 1).to_le_bytes());
        assert!(parse_footer(&excessive_files, 0, 0).is_err());

        let mut excessive_chunks = Vec::new();
        excessive_chunks.extend_from_slice(MAGIC_INDEX);
        excessive_chunks.extend_from_slice(&VERSION.to_le_bytes());
        excessive_chunks.extend_from_slice(&0u64.to_le_bytes());
        excessive_chunks.extend_from_slice(&((MAX_AURA_CHUNKS as u32) + 1).to_le_bytes());
        assert!(parse_footer(&excessive_chunks, 0, 0).is_err());

        let mut excessive_refs = Vec::new();
        excessive_refs.extend_from_slice(MAGIC_INDEX);
        excessive_refs.extend_from_slice(&VERSION.to_le_bytes());
        excessive_refs.extend_from_slice(&1u64.to_le_bytes());
        excessive_refs.extend_from_slice(&0u16.to_le_bytes()); // empty filename
        excessive_refs.extend_from_slice(&0u64.to_le_bytes()); // mtime
        excessive_refs.push(0); // flags
        excessive_refs.extend_from_slice(&0u64.to_le_bytes()); // size
        excessive_refs.extend_from_slice(&((MAX_AURA_REFS as u32) + 1).to_le_bytes());
    }

    #[test]
    fn encrypted_v4_footer_rejects_duplicate_nonce_counters() {
        let mut footer = Vec::new();
        footer.extend_from_slice(MAGIC_INDEX);
        footer.extend_from_slice(&VERSION.to_le_bytes());
        footer.extend_from_slice(&0u64.to_le_bytes()); // no files
        footer.extend_from_slice(&2u32.to_le_bytes());
        for _ in 0..2 {
            footer.extend_from_slice(&17u64.to_le_bytes()); // ciphertext length
            footer.extend_from_slice(&1u32.to_le_bytes()); // original length
            footer.extend_from_slice(&[0u8; 32]);
            footer.extend_from_slice(&0u64.to_le_bytes()); // chunk offset
            footer.extend_from_slice(&0u64.to_le_bytes()); // FEC offset
            footer.push(CODEC_ZSTD);
            footer.extend_from_slice(&7u64.to_le_bytes()); // duplicate nonce index
        }
        footer.extend_from_slice(&0u64.to_le_bytes()); // total original size
        assert!(parse_footer(&footer, 0, FLAG_ENCRYPTED).is_err());
    }

    #[test]
    fn valid_dedup_and_encrypted_chunk_limits_are_preserved() {
        fn footer_with_chunk(comp_len: u64, orig_len: u32) -> Vec<u8> {
            let mut footer = Vec::new();
            footer.extend_from_slice(MAGIC_INDEX);
            footer.extend_from_slice(&VERSION.to_le_bytes());
            footer.extend_from_slice(&0u64.to_le_bytes()); // no file records
            footer.extend_from_slice(&1u32.to_le_bytes()); // one chunk
            footer.extend_from_slice(&comp_len.to_le_bytes());
            footer.extend_from_slice(&orig_len.to_le_bytes());
            footer.extend_from_slice(&[0u8; 32]);
            footer.extend_from_slice(&0u64.to_le_bytes()); // chunk offset
            footer.extend_from_slice(&0u64.to_le_bytes()); // FEC offset
            footer.push(CODEC_ZSTD);
            footer.extend_from_slice(&0u64.to_le_bytes()); // nonce index
            footer.extend_from_slice(&0u64.to_le_bytes()); // total original size
            footer
        }

        let dedup_orig = MAX_DEDUP_CHUNK as u32;
        let dedup_footer = footer_with_chunk(MAX_DEDUP_CHUNK as u64, dedup_orig);
        assert!(parse_footer(&dedup_footer, 0, FLAG_HAS_DEDUP).is_ok());
        assert!(parse_footer(&dedup_footer, 0, 0).is_err());

        let encrypted_footer =
            footer_with_chunk(MAX_DEDUP_CHUNK as u64 + AEAD_TAG_BYTES, dedup_orig);
        assert!(parse_footer(&encrypted_footer, 0, FLAG_HAS_DEDUP | FLAG_ENCRYPTED,).is_ok());
        assert!(parse_footer(&encrypted_footer, 0, FLAG_HAS_DEDUP).is_err());
        assert!(parse_footer(
            &footer_with_chunk(MAX_DEDUP_CHUNK as u64 + 1, dedup_orig),
            0,
            FLAG_HAS_DEDUP,
        )
        .is_err());
    }

    #[test]
    fn chunk_lengths_are_bounded_before_decode_allocations() {
        let d = std::env::temp_dir().join(format!("aura_chunk_bounds_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let src = d.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("small.bin"), b"valid source").unwrap();
        let arc = d.join("good.aura");
        compress_aura(&[src], &arc, 4).unwrap();

        let malicious_footer = |comp_len: u64, orig_len: u32| {
            let mut footer = Vec::new();
            footer.extend_from_slice(MAGIC_INDEX);
            footer.extend_from_slice(&VERSION.to_le_bytes());
            footer.extend_from_slice(&0u64.to_le_bytes()); // no file records
            footer.extend_from_slice(&1u32.to_le_bytes()); // one hostile chunk
            footer.extend_from_slice(&comp_len.to_le_bytes());
            footer.extend_from_slice(&orig_len.to_le_bytes());
            footer.extend_from_slice(&[0u8; 32]);
            footer.extend_from_slice(&0u64.to_le_bytes()); // chunk offset
            footer.extend_from_slice(&0u64.to_le_bytes()); // FEC offset
            footer.push(CODEC_ZSTD);
            footer.extend_from_slice(&0u64.to_le_bytes()); // nonce index
            footer.extend_from_slice(&0u64.to_le_bytes()); // total original size
            footer
        };
        for (comp_len, orig_len) in [
            (64, (CHUNK_TARGET + 1) as u32),
            (CHUNK_TARGET as u64 + 1, CHUNK_TARGET as u32),
            (0, 1),
        ] {
            let hostile = repack_with_footer(&arc, malicious_footer(comp_len, orig_len), 0);
            assert!(
                open_index(&hostile).is_err(),
                "accepted {comp_len}/{orig_len}"
            );
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn hostile_zip_slip_rejected() {
        let d = std::env::temp_dir().join(format!("aura_slip_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let src = d.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("ok.txt"), "данные").unwrap();
        let arc = d.join("good.aura");
        compress_aura(std::slice::from_ref(&src), &arc, 4).unwrap();

        // нормальный футер + запись «../жертва.txt»
        let mut f = Vec::new();
        f.extend_from_slice(MAGIC_INDEX);
        f.extend_from_slice(&VERSION.to_le_bytes());
        f.extend_from_slice(&1u64.to_le_bytes()); // file_count
        let name = b"../escaped.txt";
        f.extend_from_slice(&(name.len() as u16).to_le_bytes());
        f.extend_from_slice(name);
        f.extend_from_slice(&0u64.to_le_bytes()); // mtime
        f.push(0); // не каталог
        f.extend_from_slice(&6u64.to_le_bytes()); // size
        f.extend_from_slice(&1u32.to_le_bytes()); // refs
        f.extend_from_slice(&0u32.to_le_bytes()); // chunk 0
        f.extend_from_slice(&0u64.to_le_bytes()); // offset 0
        f.extend_from_slice(&6u32.to_le_bytes()); // len 6
        f.extend_from_slice(&1u32.to_le_bytes()); // 1 чанк
        f.extend_from_slice(&6u64.to_le_bytes()); // comp_len
        f.extend_from_slice(&6u32.to_le_bytes()); // orig_len
        f.extend_from_slice(&[0u8; 32]); // хеш (проверка чанка отвалится)
        f.extend_from_slice(&0u64.to_le_bytes()); // offset чанка (v2)
        f.extend_from_slice(&0u64.to_le_bytes()); // fec_offset чанка (v2)
        f.push(0); // codec (v3: zstd)
        f.extend_from_slice(&0u64.to_le_bytes()); // v4 nonce index
        f.extend_from_slice(&6u64.to_le_bytes()); // footer total size
        let hostile = repack_with_footer(&arc, f, 6);
        let (index, _, _) = open_index(&hostile).expect("футер валиден");
        let out = d.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let res = extract_aura(&hostile, &out, &index, None);
        // извлечение не должно писать за каталог out (..\escaped.txt)
        assert!(res.is_err() || !out.parent().unwrap().join("escaped.txt").exists());
        assert!(
            !out.parent().unwrap().join("escaped.txt").exists(),
            "zip-slip!"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    fn link_test_dir(link: &Path, target: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn link_test_dir(link: &Path, target: &Path) -> bool {
        let output = std::process::Command::new("cmd.exe")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .output()
            .unwrap_or_else(|error| panic!("unable to run mklink /J for test: {error}"));
        assert!(
            output.status.success(),
            "unable to create test junction: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        true
    }

    #[cfg(unix)]
    fn link_test_file(link: &Path, target: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn link_test_file(link: &Path, target: &Path) -> bool {
        match std::os::windows::fs::symlink_file(target, link) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => false,
            Err(error) => panic!("unable to create test file symlink: {error}"),
        }
    }

    #[test]
    fn preexisting_link_cannot_escape_aura_full_selected_dedup_or_flat() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("src");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("payload.txt"), b"inside archive").unwrap();

        let arc = temp.path().join("normal.aura");
        compress_aura(std::slice::from_ref(&src), &arc, 4).unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        let file_index = index
            .files
            .iter()
            .position(|entry| !entry.is_dir && entry.name.ends_with("payload.txt"))
            .unwrap() as u32;

        let outside = temp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let sentinel = outside.join("sentinel.txt");
        std::fs::write(&sentinel, b"do not change").unwrap();

        let full = temp.path().join("out-full");
        std::fs::create_dir(&full).unwrap();
        if !link_test_dir(&full.join("src"), &outside) {
            eprintln!("skipping link escape integration: symlink privilege unavailable");
            return;
        }
        assert!(extract_aura(&arc, &full, &index, None).is_err());
        assert!(!outside.join("payload.txt").exists());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"do not change");

        let selected = temp.path().join("out-selected");
        std::fs::create_dir(&selected).unwrap();
        assert!(link_test_dir(&selected.join("src"), &outside));
        assert!(extract_selected_aura(&arc, &selected, &index, &[file_index], None).is_err());
        assert!(!outside.join("payload.txt").exists());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"do not change");

        let dedup_arc = temp.path().join("dedup.aura");
        compress_aura_dedup_pw(std::slice::from_ref(&src), &dedup_arc, 4, None).unwrap();
        let (dedup_index, _, _) = open_index(&dedup_arc).unwrap();
        let dedup_file_index = dedup_index
            .files
            .iter()
            .position(|entry| !entry.is_dir && entry.name.ends_with("payload.txt"))
            .unwrap() as u32;
        let dedup_full = temp.path().join("out-dedup-full");
        std::fs::create_dir(&dedup_full).unwrap();
        assert!(link_test_dir(&dedup_full.join("src"), &outside));
        assert!(extract_aura(&dedup_arc, &dedup_full, &dedup_index, None).is_err());
        assert!(!outside.join("payload.txt").exists());

        let dedup_selected = temp.path().join("out-dedup-selected");
        std::fs::create_dir(&dedup_selected).unwrap();
        assert!(link_test_dir(&dedup_selected.join("src"), &outside));
        assert!(extract_selected_aura(
            &dedup_arc,
            &dedup_selected,
            &dedup_index,
            &[dedup_file_index],
            None,
        )
        .is_err());
        assert!(!outside.join("payload.txt").exists());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"do not change");

        let flat = temp.path().join("out-flat");
        std::fs::create_dir(&flat).unwrap();
        if link_test_file(&flat.join("payload.txt"), &sentinel) {
            let listed = crate::archives::list_entries(&arc).unwrap();
            let listed_index = listed
                .iter()
                .find(|entry| !entry.is_dir && entry.path.ends_with("payload.txt"))
                .unwrap()
                .index;
            assert!(crate::archives::extract_selected_flat_ex(
                &arc,
                &flat,
                &[listed_index],
                None,
                true,
            )
            .is_err());
            assert_eq!(std::fs::read(&sentinel).unwrap(), b"do not change");
        } else {
            eprintln!("skipping final-file symlink case: symlink privilege unavailable");
        }
    }

    #[test]
    fn hostile_trailer_footer_len_is_rejected_by_parser() {
        let fh = blake3::hash(b"x");
        let too_big = build_trailer(
            MAX_AURA_FOOTER_BYTES as u64 + 1,
            0,
            0,
            fh.as_bytes(),
            0,
            FOOTER_VERSION_PLAIN,
        )
        .unwrap();
        assert!(
            read_trailer(&too_big).is_none(),
            "футер больше лимита не должен приниматься"
        );
        let too_small = build_trailer(19, 0, 0, fh.as_bytes(), 0, FOOTER_VERSION_PLAIN).unwrap();
        assert!(
            read_trailer(&too_small).is_none(),
            "футер короче минимума не должен приниматься"
        );
    }

    #[test]
    fn read_archive_uid_rejects_footer_outside_file() {
        let d = std::env::temp_dir().join(format!("aura_uid_bounds_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let arc = d.join("hostile.aura");
        let mut bytes = vec![0u8; 4096];
        let fh = blake3::hash(&bytes);
        bytes.extend_from_slice(
            &build_trailer(1024 * 1024, 0, 0, fh.as_bytes(), 0, FOOTER_VERSION_PLAIN).unwrap(),
        );
        std::fs::write(&arc, &bytes).unwrap();
        assert!(
            read_archive_uid(&arc).is_none(),
            "футер за концом файла не должен читаться"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn corrupted_footer_hash_detected() {
        let d = std::env::temp_dir().join(format!("aura_corr_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let src = d.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("ok.txt"), "данные").unwrap();
        let arc = d.join("good.aura");
        compress_aura(std::slice::from_ref(&src), &arc, 4).unwrap();
        // побить один байт в футере
        let mut bytes = std::fs::read(&arc).unwrap();
        let (foff, _flen, _tot, _h, _fl) = read_trailer(&bytes).unwrap();
        bytes[foff as usize + 20] ^= 0xFF;
        let p = d.join("bad.aura");
        std::fs::write(&p, &bytes).unwrap();
        match open_index(&p) {
            Ok(_) => panic!("порча не обнаружена"),
            Err(e) => assert!(e.contains("контрольная сумма"), "не та ошибка: {e}"),
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}

// Этап 3: тесты шифрования
#[cfg(test)]
mod crypto_tests {
    use super::*;

    #[test]
    fn argon2_header_is_rejected_outside_memory_and_work_budgets() {
        let header = |m_cost_kib, t_cost, p_cost| {
            CryptoParams {
                mode: CryptoMode::Argon2,
                salt: [0; 16],
                nonce_base: [0; 24],
                m_cost_kib,
                t_cost,
                p_cost,
            }
            .to_bytes()
        };

        assert!(CryptoParams::parse(&header(19_456, 2, 1)).is_some());
        assert!(CryptoParams::parse(&header(AURA_ARGON2_MAX_MEMORY_KIB, 4, 4)).is_some());
        for (m_cost_kib, t_cost, p_cost) in [
            (AURA_ARGON2_MAX_MEMORY_KIB + 1, 1, 1),
            (AURA_ARGON2_MAX_MEMORY_KIB, 5, 1),
            (64, AURA_ARGON2_MAX_TIME_COST + 1, 1),
            (40, 1, AURA_ARGON2_MAX_PARALLELISM + 1),
            (31, 1, 4),
            (0, 1, 1),
            (19_456, 0, 1),
            (19_456, 2, 0),
        ] {
            assert!(
                CryptoParams::parse(&header(m_cost_kib, t_cost, p_cost)).is_none(),
                "accepted KDF parameters: m={m_cost_kib}, t={t_cost}, p={p_cost}"
            );
        }
    }

    #[test]
    fn encrypted_roundtrip_and_wrong_password() {
        let d = std::env::temp_dir().join(format!("aura_enc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let src = d.join("secret.txt");
        std::fs::write(&src, b"top secret payload ".repeat(40000)).unwrap();
        let arc = d.join("enc.aura");
        compress_aura_pw(std::slice::from_ref(&src), &arc, 5, Some("пароль123")).unwrap();

        // флаг трейлера установлен
        let (_, _, _, _, flags) = read_trailer(&std::fs::read(&arc).unwrap()).unwrap();
        assert!(flags & FLAG_ENCRYPTED != 0);

        let (index, _, _) =
            open_index_secret(&arc, Some(&AuraSecret::Password("пароль123".into()))).unwrap();
        assert!(index.crypto.is_some(), "заголовок шифрования прочитан");

        // без пароля — честная ошибка
        let err = extract_aura(&arc, &d.join("out1"), &index, None).unwrap_err();
        assert!(err.contains("пароль"), "не та ошибка: {err}");

        // неверный пароль — AEAD-ошибка
        let err = extract_aura(&arc, &d.join("out2"), &index, Some("wrong")).unwrap_err();
        assert!(err.contains("Неверный пароль"), "не та ошибка: {err}");

        // верный пароль — данные совпадают
        extract_aura(&arc, &d.join("out3"), &index, Some("пароль123")).unwrap();
        let back = std::fs::read(d.join("out3").join("secret.txt")).unwrap();
        assert_eq!(back, b"top secret payload ".repeat(40000));
        verify_aura(&arc, &index, Some("пароль123")).expect("целостность зашифрованного");
        let _ = std::fs::remove_dir_all(&d);
    }

    fn aura_test_signer() -> &'static crate::signer::SoftwareSigner {
        static SIGNER: std::sync::OnceLock<crate::signer::SoftwareSigner> =
            std::sync::OnceLock::new();
        SIGNER.get_or_init(|| {
            crate::signer::SoftwareSigner::generate_self_signed(
                "AuraArc Aura Sign Test",
                crate::signer::SignAlg::RsaPkcs1Sha256,
            )
            .expect("test signer")
        })
    }

    #[test]
    fn signature_plain_roundtrip_strip_and_tamper() {
        use crate::signer::Signer as _;
        let d = std::env::temp_dir().join(format!("aura_sig_plain_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let src1 = d.join("one.txt");
        let src2 = d.join("two.txt");
        std::fs::write(&src1, b"first file payload ".repeat(2000)).unwrap();
        std::fs::write(&src2, b"second file payload ".repeat(2000)).unwrap();
        let arc = d.join("signed.aura");
        compress_aura_pw(std::slice::from_ref(&src1), &arc, 5, None).unwrap();

        // без подписи — None, не ошибка
        assert!(verify_aura_signature(&arc, None).unwrap().is_none());

        let signer = aura_test_signer();
        sign_aura(&arc, None, signer, crate::signer::SignAlg::RsaPkcs1Sha256).unwrap();
        let cert = verify_aura_signature(&arc, None)
            .unwrap()
            .expect("подпись валидна");
        assert_eq!(cert, signer.certificate_der().unwrap());

        // append меняет футер — подпись отброшена, а не перенесена
        append_aura(&arc, std::slice::from_ref(&src2), 5, None).unwrap();
        assert!(
            verify_aura_signature(&arc, None).unwrap().is_none(),
            "append должен сбросить подпись"
        );

        // переподпись поверх двух файлов (PSS)
        sign_aura(&arc, None, signer, crate::signer::SignAlg::RsaPssSha384).unwrap();
        assert!(verify_aura_signature(&arc, None).unwrap().is_some());

        // удаление-only переписывает футер — подпись снова сброшена
        append_aura_m_with_removals(
            &arc,
            &[],
            5,
            None,
            CompressMethod::Hybr,
            &["two.txt".to_string()],
        )
        .unwrap();
        assert!(
            verify_aura_signature(&arc, None).unwrap().is_none(),
            "удаление должно сбросить подпись"
        );

        // подпись обратно
        sign_aura(&arc, None, signer, crate::signer::SignAlg::RsaPkcs1Sha256).unwrap();
        assert!(verify_aura_signature(&arc, None).unwrap().is_some());

        // грубая порча байта футера: blake3 трейлера не сходится — ридер
        // уходит в backscan на предыдущий футер (без подписи). Главное —
        // никогда не Ok(Some).
        let mut bytes = std::fs::read(&arc).unwrap();
        let (foff, flen, _, _, _) = read_trailer(&bytes).unwrap();
        let pos = (foff + flen - 10) as usize;
        bytes[pos] ^= 0xFF;
        std::fs::write(&arc, &bytes).unwrap();
        assert!(
            !matches!(verify_aura_signature(&arc, None), Ok(Some(_))),
            "подменённый футер не может дать валидную подпись"
        );

        // тонкая подмена: футер пересобран ЧЕСТНО (хеш трейлера валиден),
        // но внутри секции подписи испорчен байт самой подписи RSA —
        // верификатор обязан отклонить именно подпись.
        sign_aura(&arc, None, signer, crate::signer::SignAlg::RsaPkcs1Sha256).unwrap();
        assert!(verify_aura_signature(&arc, None).unwrap().is_some());
        let (index, _, _) = open_index_secret(&arc, None).unwrap();
        let mut sections = index.sections.clone();
        let sig = sections
            .iter_mut()
            .find(|s| s.kind == FOOTER_SEC_SIGNATURE)
            .expect("секция подписи на месте");
        let n = sig.payload.len();
        sig.payload[n - 10] ^= 0xFF;
        let key = index.crypto_key.as_ref();
        let (fp, er) = build_footer(
            &index.files,
            &index.chunks,
            &index.tombstones,
            &sections,
            footer_write_version(key),
        )
        .unwrap();
        let footer = finalize_footer(&fp, &er, key).unwrap();
        append_footer_blob(&arc, &index, &footer).unwrap();
        assert!(
            verify_aura_signature(&arc, None).is_err(),
            "подменённая подпись обязана отклоняться"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn signature_encrypted_roundtrip() {
        use crate::signer::Signer as _;
        let d = std::env::temp_dir().join(format!("aura_sig_enc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let src = d.join("secret.txt");
        std::fs::write(&src, b"encrypted signed payload ".repeat(2000)).unwrap();
        let arc = d.join("enc-signed.aura");
        compress_aura_pw(std::slice::from_ref(&src), &arc, 5, Some("пароль123")).unwrap();
        let secret = AuraSecret::Password("пароль123".into());

        let signer = aura_test_signer();
        sign_aura(
            &arc,
            Some(&secret),
            signer,
            crate::signer::SignAlg::RsaPkcs1Sha256,
        )
        .unwrap();
        let cert = verify_aura_signature(&arc, Some(&secret))
            .unwrap()
            .expect("подпись валидна");
        assert_eq!(cert, signer.certificate_der().unwrap());
        // без секрета футер v6 не прочитать — честная ошибка, не None
        assert!(verify_aura_signature(&arc, None).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn selected_extract_wrong_password_errors_without_panic() {
        // раньше воркер выборочного извлечения клал пустой Vec, и срез
        // &d[lo..hi] паниковал; теперь ошибка возвращается как Err
        let d = std::env::temp_dir().join(format!("aura_selpw_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("a.txt");
        std::fs::write(&a, b"selected secret ".repeat(20000)).unwrap();
        let arc = d.join("s.aura");
        compress_aura_pw(std::slice::from_ref(&a), &arc, 4, Some("верный")).unwrap();
        let (index, _, _) =
            open_index_secret(&arc, Some(&AuraSecret::Password("верный".into()))).unwrap();
        let r = extract_selected_aura(&arc, &d.join("out"), &index, &[0], Some("неверный"));
        assert!(
            r.is_err(),
            "неверный пароль должен вернуть Err, а не панику"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn encrypted_level0_raw_chunks_roundtrip() {
        // уровень 0 + шифрование: raw-чанки тоже шифруются
        let d = std::env::temp_dir().join(format!("aura_enc0_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let src = d.join("media.bin");
        std::fs::write(&src, vec![0u8; 64 * 1024]).unwrap();
        let arc = d.join("enc0.aura");
        compress_aura_pw(std::slice::from_ref(&src), &arc, 0, Some("pw")).unwrap();
        let (index, _, _) =
            open_index_secret(&arc, Some(&AuraSecret::Password("pw".into()))).unwrap();
        extract_aura(&arc, &d.join("out"), &index, Some("pw")).unwrap();
        assert_eq!(
            std::fs::read(d.join("out").join("media.bin")).unwrap(),
            vec![0u8; 64 * 1024]
        );
        let (_, _, _, _, flags) = read_trailer(&std::fs::read(&arc).unwrap()).unwrap();
        assert!(flags & FLAG_ENCRYPTED != 0);
        let _ = std::fs::remove_dir_all(&d);
    }
}

// Этап 4: тесты append-only
#[cfg(test)]
mod append_tests {
    use super::*;
    #[test]
    fn append_roundtrip_and_list() {
        let d = std::env::temp_dir().join(format!("aura_app_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("a.txt");
        let b = d.join("b.txt");
        std::fs::write(&a, b"AAA".repeat(50000)).unwrap();
        std::fs::write(&b, b"BBB".repeat(50000)).unwrap();
        let arc = d.join("app.aura");
        compress_aura(std::slice::from_ref(&a), &arc, 4).unwrap();

        // добавляем второй файл
        append_aura(&arc, std::slice::from_ref(&b), 4, None).unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        let names: Vec<&str> = index.files.iter().map(|f| f.name.as_str()).collect();
        assert!(
            names.contains(&"a.txt") && names.contains(&"b.txt"),
            "{names:?}"
        );
        assert_eq!(index.totals().1, 2);

        // оба файла извлекаются с корректным содержимым
        extract_aura(&arc, &d.join("out"), &index, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out").join("a.txt")).unwrap(),
            b"AAA".repeat(50000)
        );
        assert_eq!(
            std::fs::read(d.join("out").join("b.txt")).unwrap(),
            b"BBB".repeat(50000)
        );
        verify_aura(&arc, &index, None).expect("целостность после append");

        // замена по имени: добавляем a.txt заново — старая запись уходит
        std::fs::write(&a, b"CCC-new").unwrap();
        append_aura(&arc, std::slice::from_ref(&a), 4, None).unwrap();
        let (index2, _, _) = open_index(&arc).unwrap();
        assert_eq!(index2.totals().1, 2, "дубликат заменён");
        extract_aura(&arc, &d.join("out2"), &index2, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out2").join("a.txt")).unwrap(),
            b"CCC-new"
        );
        // b.txt остался нетронут
        assert_eq!(
            std::fs::read(d.join("out2").join("b.txt")).unwrap(),
            b"BBB".repeat(50000)
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn tombstone_delete_and_replace_roundtrip() {
        // Раунд 58 (32): бесшовное изменение без перепаковки —
        // удаление-only (только футер), затем повторное добавление имени
        let d = std::env::temp_dir().join(format!("aura_tomb_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("a.txt");
        let b = d.join("b.txt");
        std::fs::write(&a, b"AAA".repeat(50_000)).unwrap();
        std::fs::write(&b, b"BBB".repeat(50_000)).unwrap();
        let arc = d.join("tomb.aura");
        compress_aura(&[a.clone(), b.clone()], &arc, 4).unwrap();

        // удаление b.txt: только перезапись футера, без новых чанков
        append_aura_m_with_removals(
            &arc,
            &[],
            4,
            None,
            CompressMethod::Hybr,
            &["b.txt".to_string()],
        )
        .unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        let names: Vec<&str> = index.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["a.txt"], "b.txt удалён из индекса");
        assert!(
            index.tombstones.contains(&"b.txt".to_string()),
            "имя в tombstones"
        );
        extract_aura(&arc, &d.join("out1"), &index, None).unwrap();
        assert!(!d.join("out1").join("b.txt").exists());
        verify_aura(&arc, &index, None).expect("целостность после удаления");

        // tombstone переживает следующий append (b.txt всё ещё удалён)
        let c = d.join("c.txt");
        std::fs::write(&c, b"CCC".repeat(1000)).unwrap();
        append_aura(&arc, std::slice::from_ref(&c), 4, None).unwrap();
        let (index2, _, _) = open_index(&arc).unwrap();
        assert!(index2.tombstones.contains(&"b.txt".to_string()));
        let names2: Vec<&str> = index2.files.iter().map(|f| f.name.as_str()).collect();
        assert!(names2.contains(&"a.txt") && names2.contains(&"c.txt"));
        assert!(!names2.contains(&"b.txt"));

        // повторное добавление b.txt: запись оживает (tombstone гасится)
        std::fs::write(&b, b"BBB-new".repeat(10)).unwrap();
        append_aura(&arc, std::slice::from_ref(&b), 4, None).unwrap();
        let (index3, _, _) = open_index(&arc).unwrap();
        let names3: Vec<&str> = index3.files.iter().map(|f| f.name.as_str()).collect();
        assert!(
            names3.contains(&"b.txt"),
            "tombstone снят при повторном добавлении"
        );
        assert!(!index3.tombstones.contains(&"b.txt".to_string()));
        extract_aura(&arc, &d.join("out2"), &index3, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out2").join("b.txt")).unwrap(),
            b"BBB-new".repeat(10)
        );
        verify_aura(&arc, &index3, None).expect("целостность после замены");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn tombstone_dedup_archive_roundtrip() {
        // Раунд 58 (32): то же для дедуп-архива (FLAG_HAS_DEDUP) —
        // удаление-only перезаписывает только футер, дедуп против
        // оставшихся чанков продолжает работать
        let d = std::env::temp_dir().join(format!("aura_tomb_dedup_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("a.txt");
        let b = d.join("dup.txt");
        std::fs::write(&a, b"AAA".repeat(60_000)).unwrap();
        std::fs::write(&b, b"AAA".repeat(60_000)).unwrap(); // тот же контент
        let arc = d.join("tomb_dedup.aura");
        compress_aura_m(
            &[a.clone(), b.clone()],
            &arc,
            4,
            None,
            CompressMethod::Hybr,
            true,
        )
        .unwrap();

        append_aura_m_with_removals(
            &arc,
            &[],
            4,
            None,
            CompressMethod::Hybr,
            &["dup.txt".to_string()],
        )
        .unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        assert!(index.flags & FLAG_HAS_DEDUP != 0);
        let names: Vec<&str> = index.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["a.txt"]);
        assert!(index.tombstones.contains(&"dup.txt".to_string()));
        extract_aura(&arc, &d.join("out"), &index, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out").join("a.txt")).unwrap(),
            b"AAA".repeat(60_000)
        );
        assert!(!d.join("out").join("dup.txt").exists());
        verify_aura(&arc, &index, None).expect("целостность дедуп-архива");

        // дедуп против удалённых чанков: тот же контент добавляется снова
        // под новым именем — чанки переиспользуются (0 новых байт данных)
        let len_before = std::fs::metadata(&arc).unwrap().len();
        let c = d.join("dup2.txt");
        std::fs::write(&c, b"AAA".repeat(60_000)).unwrap();
        append_aura(&arc, std::slice::from_ref(&c), 4, None).unwrap();
        let len_after = std::fs::metadata(&arc).unwrap().len();
        assert!(
            len_after - len_before < 4096,
            "дедуп должен переиспользовать чанки: рост {len_before}→{len_after}"
        );
        let (index2, _, _) = open_index(&arc).unwrap();
        let names2: Vec<&str> = index2.files.iter().map(|f| f.name.as_str()).collect();
        assert!(names2.contains(&"dup2.txt") && !names2.contains(&"dup.txt"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rename_footer_only_roundtrip() {
        // Переименование записью только футера: файл, папка целиком,
        // коллизия запрещена, переименование на tombstone-имя оживляет его.
        let d = std::env::temp_dir().join(format!("aura_rename_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("docs").join("sub")).unwrap();
        std::fs::write(d.join("a.txt"), b"AAA".repeat(10_000)).unwrap();
        std::fs::write(d.join("gone.txt"), b"GGG".repeat(10_000)).unwrap();
        std::fs::write(d.join("docs").join("inner.txt"), b"III".repeat(10_000)).unwrap();
        std::fs::write(
            d.join("docs").join("sub").join("deep.txt"),
            b"DDD".repeat(10_000),
        )
        .unwrap();
        let arc = d.join("ren.aura");
        compress_aura(
            &[d.join("a.txt"), d.join("gone.txt"), d.join("docs")],
            &arc,
            4,
        )
        .unwrap();

        // файл во вложенной папке
        rename_aura_secret_m(&arc, "docs/inner.txt", "docs/renamed.txt", None).unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        let names: Vec<&str> = index.files.iter().map(|f| f.name.as_str()).collect();
        assert!(
            names.contains(&"docs/renamed.txt"),
            "файл переименован: {names:?}"
        );
        assert!(!names.contains(&"docs/inner.txt"));
        verify_aura(&arc, &index, None).expect("целостность после rename файла");

        // коллизия с существующей записью — ошибка, архив не изменён
        assert!(rename_aura_secret_m(&arc, "a.txt", "docs/renamed.txt", None).is_err());
        let (index, _, _) = open_index(&arc).unwrap();
        assert!(index.files.iter().any(|f| f.name == "a.txt"));
        assert!(index.files.iter().any(|f| f.name == "docs/renamed.txt"));

        // папка целиком: все вложенные записи переезжают префиксом
        rename_aura_secret_m(&arc, "docs", "papers", None).unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        let names: Vec<&str> = index.files.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"papers/renamed.txt"), "{names:?}");
        assert!(names.contains(&"papers/sub/deep.txt"), "{names:?}");
        assert!(!names.iter().any(|n| n.starts_with("docs/")), "{names:?}");
        extract_aura(&arc, &d.join("out1"), &index, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out1").join("papers").join("renamed.txt")).unwrap(),
            b"III".repeat(10_000)
        );
        verify_aura(&arc, &index, None).expect("целостность после rename папки");

        // переименование НЕсуществующей записи — ошибка
        assert!(rename_aura_secret_m(&arc, "no-such.txt", "x.txt", None).is_err());

        // tombstone: удаляем gone.txt, затем переименовываем a.txt на это имя —
        // запись обязана остаться видимой (tombstone снят слиянием)
        append_aura_m_with_removals(
            &arc,
            &[],
            4,
            None,
            CompressMethod::Hybr,
            &["gone.txt".to_string()],
        )
        .unwrap();
        rename_aura_secret_m(&arc, "a.txt", "gone.txt", None).unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        let names: Vec<&str> = index.files.iter().map(|f| f.name.as_str()).collect();
        assert!(
            names.contains(&"gone.txt"),
            "переименованная видна: {names:?}"
        );
        assert!(
            !index.tombstones.contains(&"gone.txt".to_string()),
            "tombstone снят для нового имени"
        );
        extract_aura(&arc, &d.join("out2"), &index, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out2").join("gone.txt")).unwrap(),
            b"AAA".repeat(10_000)
        );
        verify_aura(&arc, &index, None).expect("целостность после rename на tombstone");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn gc_tombstones_roundtrip() {
        // Раунд 58 (41): GC tombstones — перепаковка без удалённых записей.
        // 1) создаю архив из 3 файлов, 2 дедуплицируются (тот же контент)
        // 2) удаляю один файл (tombstone)
        // 3) gc_aura: живые чанки перепаковываются, сироты исчезают,
        //    tombstones после GC пусты
        // 4) размер уменьшился, содержимое распаковывается и совпадает
        let d = std::env::temp_dir().join(format!("aura_gc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("a.txt");
        let b = d.join("b.txt");
        let c = d.join("c.txt");
        std::fs::write(&a, b"AAA".repeat(50_000)).unwrap();
        std::fs::write(&b, b"AAA".repeat(50_000)).unwrap(); // тот же контент — дедуп
        std::fs::write(&c, b"CCC".repeat(50_000)).unwrap();
        let arc = d.join("gc.aura");
        compress_aura(&[a.clone(), b.clone(), c.clone()], &arc, 4).unwrap();
        let _size_before = std::fs::metadata(&arc).unwrap().len();

        // удаление b.txt (tombstone)
        append_aura_m_with_removals(
            &arc,
            &[],
            4,
            None,
            CompressMethod::Hybr,
            &["b.txt".to_string()],
        )
        .unwrap();
        let size_tomb = std::fs::metadata(&arc).unwrap().len();

        // GC: живые чанки перепаковываются, сироты исчезают
        let out = d.join("gc_out.aura");
        let (new_bytes, pre_bytes) = gc_aura(&arc, &out, 4, None, CompressMethod::Hybr).unwrap();
        assert!(
            new_bytes < pre_bytes,
            "GC должен уменьшить архив: {} → {}",
            pre_bytes,
            new_bytes
        );
        assert!(
            new_bytes < size_tomb,
            "GC должен быть меньше tombstone-версии"
        );

        // архив после GC валиден: b.txt отсутствует, остальное на месте
        let (index, _, _) = open_index(&out).unwrap();
        let names: Vec<&str> = index.files.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"a.txt") && names.contains(&"c.txt"));
        assert!(!names.contains(&"b.txt"));
        assert!(index.tombstones.is_empty(), "tombstones после GC пусты");
        extract_aura(&out, &d.join("gc_out"), &index, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("gc_out").join("a.txt")).unwrap(),
            b"AAA".repeat(50_000)
        );
        assert_eq!(
            std::fs::read(d.join("gc_out").join("c.txt")).unwrap(),
            b"CCC".repeat(50_000)
        );
        verify_aura(&out, &index, None).expect("целостность после GC");
    }

    #[test]
    fn footer_sections_roundtrip_and_v4_compat() {
        // v5: tombstones + переносимая секция (конверт ML-KEM) кодируются,
        // парсятся, tombstones вычеркивают записи; v4-футер (без секций)
        // остаётся читаемым
        let file0 = AuraFileRef {
            name: "gone.txt".into(),
            is_dir: false,
            precomp_png: false,
            size: 0,
            mtime_ft: None,
            refs: Vec::new(),
        };
        // структурно валидный конверт: alg=1, count=1, запись фиксированной длины
        let mut env_payload = vec![crate::kem::KEM_ALG_MLKEM768, 1];
        env_payload.resize(2 + crate::kem::MLKEM_ENVELOPE_ENTRY_LEN, 0xAA);
        let env = FooterSection {
            kind: FOOTER_SEC_CRYPTO_ENVELOPE,
            payload: env_payload.clone(),
        };
        let footer = build_footer(
            std::slice::from_ref(&file0),
            &[],
            &["gone.txt".to_string()],
            &[env],
            FOOTER_VERSION_PLAIN,
        )
        .unwrap()
        .0;
        let index = parse_footer(&footer, 0, 0).expect("парсер v5");
        assert!(index.files.is_empty(), "tombstoned запись вычеркнута");
        assert_eq!(index.tombstones, vec!["gone.txt".to_string()]);
        assert_eq!(index.sections.len(), 1);
        assert_eq!(index.sections[0].kind, FOOTER_SEC_CRYPTO_ENVELOPE);
        assert_eq!(index.kem_envelope.as_deref(), Some(env_payload.as_slice()));
        // битый конверт (короткий payload) отвергается
        let bad = FooterSection {
            kind: FOOTER_SEC_CRYPTO_ENVELOPE,
            payload: vec![0xAA, 0xBB, 0xCC, 0xDD],
        };
        let footer_bad = build_footer(
            std::slice::from_ref(&file0),
            &[],
            &[],
            &[bad],
            FOOTER_VERSION_PLAIN,
        )
        .unwrap()
        .0;
        assert!(parse_footer(&footer_bad, 0, 0).is_err());

        // обратная совместимость: футер без секций с версией 4 читается
        let plain = build_footer(&[file0], &[], &[], &[], FOOTER_VERSION_PLAIN)
            .unwrap()
            .0;
        let mut v4 = plain.clone();
        v4[8..12].copy_from_slice(&4u32.to_le_bytes());
        assert!(parse_footer(&v4, 0, 0).is_ok());
        // легаси v3 и старше — по-прежнему отвергаются
        let mut v3 = plain.clone();
        v3[8..12].copy_from_slice(&3u32.to_le_bytes());
        assert!(parse_footer(&v3, 0, 0).is_err());
    }

    #[test]
    fn mlkem_roundtrip_append_and_tombstone() {
        // Раунд 58 (33): полный цикл KEM-архива — упаковка под публичный
        // ключ получателя, распаковка/verify по секретному ключу, отказ
        // чужому ключу и паролю, append и удаление без перепаковки,
        // перенос конверта через append
        let d = std::env::temp_dir().join(format!("aura_kem_arc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (sk, pk) = crate::kem::generate_pair().unwrap();
        // Раунд 58 (37): мультикапсула — второй получатель тоже в конверте
        let (sk2, pk2) = crate::kem::generate_pair().unwrap();
        let a = d.join("a.txt");
        std::fs::write(&a, b"AAA".repeat(50_000)).unwrap();
        let arc = d.join("kem.aura");
        compress_aura_kem(
            std::slice::from_ref(&a),
            &arc,
            4,
            CompressMethod::Hybr,
            false,
            &[pk, pk2.clone()],
        )
        .unwrap();

        // пароль к KEM-архиву не подходит; нешифрованный? он зашифрован
        let (index, _, _) = open_index_secret(&arc, Some(&AuraSecret::MlKem(sk.clone()))).unwrap();
        assert!(index.crypto.is_some());
        assert!(index.kem_envelope.is_some());
        assert!(extract_aura(&arc, &d.join("out_bad"), &index, Some("pw")).is_err());
        let (sk_wrong, _) = crate::kem::generate_pair().unwrap();
        assert!(extract_aura_secret(
            &arc,
            &d.join("out_bad"),
            &index,
            Some(&AuraSecret::MlKem(sk_wrong))
        )
        .is_err());
        // оба получателя конверта распаковывают
        extract_aura_secret(
            &arc,
            &d.join("out_r2"),
            &index,
            Some(&AuraSecret::MlKem(sk2.clone())),
        )
        .unwrap();
        assert_eq!(
            std::fs::read(d.join("out_r2").join("a.txt")).unwrap(),
            b"AAA".repeat(50_000)
        );

        // владелец ключа распаковывает
        extract_aura_secret(
            &arc,
            &d.join("out"),
            &index,
            Some(&AuraSecret::MlKem(sk.clone())),
        )
        .unwrap();
        assert_eq!(
            std::fs::read(d.join("out").join("a.txt")).unwrap(),
            b"AAA".repeat(50_000)
        );
        verify_aura_secret(&arc, &index, Some(&AuraSecret::MlKem(sk.clone()))).unwrap();

        // append (дедуп=false → обычный путь) с ML-KEM-ключом
        let b = d.join("b.txt");
        std::fs::write(&b, b"BBB".repeat(1000)).unwrap();
        append_aura_secret_m_with_removals(
            &arc,
            std::slice::from_ref(&b),
            4,
            Some(&AuraSecret::MlKem(sk.clone())),
            CompressMethod::Hybr,
            &[],
        )
        .unwrap();
        let (index2, _, _) = open_index_secret(&arc, Some(&AuraSecret::MlKem(sk.clone()))).unwrap();
        assert!(index2.kem_envelope.is_some(), "конверт пережил append");
        extract_aura_secret(
            &arc,
            &d.join("out2"),
            &index2,
            Some(&AuraSecret::MlKem(sk.clone())),
        )
        .unwrap();
        assert_eq!(
            std::fs::read(d.join("out2").join("b.txt")).unwrap(),
            b"BBB".repeat(1000)
        );
        assert_eq!(
            std::fs::read(d.join("out2").join("a.txt")).unwrap(),
            b"AAA".repeat(50_000)
        );

        // Раунд 58 (64): архив запечатан — удаление требует ключа (MAC)
        append_aura_secret_m_with_removals(
            &arc,
            &[],
            4,
            Some(&AuraSecret::MlKem(sk.clone())),
            CompressMethod::Hybr,
            &["b.txt".to_string()],
        )
        .unwrap();
        let (index3, _, _) = open_index_secret(&arc, Some(&AuraSecret::MlKem(sk.clone()))).unwrap();
        assert!(!index3.files.iter().any(|f| f.name == "b.txt"));
        verify_aura_secret(&arc, &index3, Some(&AuraSecret::MlKem(sk))).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn append_encrypted_roundtrip() {
        let d = std::env::temp_dir().join(format!("aura_appe_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("a.txt");
        let b = d.join("b.txt");
        std::fs::write(&a, b"secret-A".repeat(30000)).unwrap();
        std::fs::write(&b, b"secret-B".repeat(30000)).unwrap();
        let arc = d.join("app.aura");
        compress_aura_pw(std::slice::from_ref(&a), &arc, 5, Some("пароль")).unwrap();

        // без пароля append невозможен; на незашифрованный — пароль не применяется
        assert!(append_aura(&arc, std::slice::from_ref(&b), 5, None).is_err());
        append_aura(&arc, std::slice::from_ref(&b), 5, Some("пароль")).unwrap();

        let (index, _, _) =
            open_index_secret(&arc, Some(&AuraSecret::Password("пароль".into()))).unwrap();
        extract_aura(&arc, &d.join("out"), &index, Some("пароль")).unwrap();
        assert_eq!(
            std::fs::read(d.join("out").join("b.txt")).unwrap(),
            b"secret-B".repeat(30000)
        );
        verify_aura(&arc, &index, Some("пароль")).expect("целостность зашифрованного append");
        // флаг шифрования сохранён
        assert!(index.flags & FLAG_ENCRYPTED != 0);
        let _ = std::fs::remove_dir_all(&d);
    }
    // Раунд 58 (44): аудит T-2 — тест не вызывается нигде (назначение —
    // ручной прогон) — #\[allow(dead_code)] вместо warning
    #[allow(dead_code)]
    fn encrypted_append_retry_uses_a_fresh_nonce_range() {
        let d = std::env::temp_dir().join(format!("aura_nonce_retry_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let original = d.join("original.bin");
        let next = d.join("next.bin");
        std::fs::write(&original, b"original secret".repeat(4096)).unwrap();
        std::fs::write(&next, b"new secret".repeat(4096)).unwrap();
        let arc = d.join("nonce-retry.aura");
        compress_aura_pw(&[original], &arc, 5, Some("pw")).unwrap();

        let (index, footer_offset, footer_len) =
            open_index_secret(&arc, Some(&AuraSecret::Password("пароль".into()))).unwrap();
        let old_len = std::fs::metadata(&arc).unwrap().len();
        let (failed_nonce_start, _, sink_start) =
            prepare_append(&arc, &index, (footer_offset, footer_len), None).unwrap();
        assert_eq!(
            failed_nonce_start,
            old_len + index.chunks.len() as u64,
            "nonce range is based on the pre-append EOF"
        );

        // Model an append that encrypted/wrote a chunk and then died before
        // publishing its footer. Its nonce is not present in the old index.
        let params = index.crypto.as_ref().expect("encrypted archive");
        let key = derive_key("pw", params).unwrap();
        let failed_hash = blake3::hash(b"failed append payload");
        let failed_cipher = aead_seal(
            &key,
            &chunk_nonce(&params.nonce_base, failed_nonce_start),
            failed_hash.as_bytes(),
            b"failed append payload",
        )
        .unwrap();
        use std::io::{Seek as _, Write as _};
        let mut file = File::options().append(true).open(&arc).unwrap();
        assert_eq!(file.seek(SeekFrom::End(0)).unwrap(), sink_start);
        file.write_all(&failed_cipher).unwrap();
        file.sync_all().unwrap();
        drop(file);

        let (recovered, _, _) =
            open_index(&arc).expect("old index recovered after interrupted append");
        assert_eq!(recovered.chunks.len(), index.chunks.len());
        append_aura(&arc, std::slice::from_ref(&next), 5, Some("pw")).unwrap();

        let (retried, _, _) = open_index(&arc).unwrap();
        let retried_nonce = retried
            .chunks
            .last()
            .and_then(|chunk| chunk.nonce_index)
            .expect("v4 stores nonce counters");
        assert!(retried_nonce > failed_nonce_start);
        let nonce_ids: Vec<_> = retried
            .chunks
            .iter()
            .map(|chunk| chunk.nonce_index.unwrap())
            .collect();
        let mut unique = nonce_ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), nonce_ids.len());

        verify_aura(&arc, &retried, Some("pw")).unwrap();
        extract_aura(&arc, &d.join("out"), &retried, Some("pw")).unwrap();
        assert_eq!(
            std::fs::read(d.join("out/next.bin")).unwrap(),
            b"new secret".repeat(4096)
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn append_recovers_after_backup_footer_and_trailer_write_boundaries() {
        use std::io::{Read as _, Seek as _, SeekFrom};

        let d = std::env::temp_dir().join(format!("aura_append_boundaries_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let original = d.join("original.txt");
        let next = d.join("next.txt");
        std::fs::write(&original, b"original payload".repeat(2048)).unwrap();
        std::fs::write(&next, b"appended payload".repeat(2048)).unwrap();
        let base = d.join("base.aura");
        compress_aura(&[original], &base, 4).unwrap();

        let (base_index, footer_offset, footer_len) = open_index(&base).unwrap();
        let mut reader = File::open(&base).unwrap();
        reader.seek(SeekFrom::Start(footer_offset)).unwrap();
        let mut footer = vec![0u8; usize::try_from(footer_len).unwrap()];
        reader.read_exact(&mut footer).unwrap();
        let mut trailer = [0u8; TRAILER_SIZE];
        reader.read_exact(&mut trailer).unwrap();
        drop(reader);

        let boundaries = [
            ("partial-footer", footer.len() / 2, 0usize),
            ("footer-written", footer.len(), 0),
            ("partial-trailer", footer.len(), TRAILER_SIZE / 2),
            ("backup-complete", footer.len(), TRAILER_SIZE),
        ];
        for (case_id, (label, footer_bytes, trailer_bytes)) in boundaries.into_iter().enumerate() {
            let arc = d.join(format!("{case_id}-{label}.aura"));
            std::fs::copy(&base, &arc).unwrap();
            {
                use std::io::Write as _;
                let mut file = File::options().append(true).open(&arc).unwrap();
                file.write_all(&footer[..footer_bytes]).unwrap();
                file.write_all(&trailer[..trailer_bytes]).unwrap();
                // Persist this exact interrupted-write checkpoint before
                // reopening, as if the process had crashed here.
                file.sync_all().unwrap();
            }

            let (recovered, _, _) = open_index(&arc)
                .unwrap_or_else(|error| panic!("{label}: failed to recover: {error}"));
            assert_eq!(recovered.files.len(), base_index.files.len(), "{label}");
            assert_eq!(recovered.chunks.len(), base_index.chunks.len(), "{label}");
            assert!(
                recovered
                    .files
                    .iter()
                    .any(|file| file.name == "original.txt"),
                "{label}: original entry missing"
            );

            append_aura(&arc, std::slice::from_ref(&next), 4, None)
                .unwrap_or_else(|error| panic!("{label}: retry append failed: {error}"));
            let (retried, _, _) = open_index(&arc)
                .unwrap_or_else(|error| panic!("{label}: retried index failed: {error}"));
            assert!(
                retried.files.iter().any(|file| file.name == "next.txt"),
                "{label}"
            );
            verify_aura(&arc, &retried, None)
                .unwrap_or_else(|error| panic!("{label}: retry verification failed: {error}"));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn encrypted_append_recovers_from_uncommitted_footer_boundaries() {
        let d = std::env::temp_dir().join(format!("aura_append_commit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let original = d.join("original.txt");
        let failed_append = d.join("failed.txt");
        let retry = d.join("retry.txt");
        std::fs::write(&original, b"original encrypted payload".repeat(1024)).unwrap();
        std::fs::write(&failed_append, b"uncommitted append payload".repeat(1024)).unwrap();
        std::fs::write(&retry, b"retry append payload".repeat(1024)).unwrap();
        let committed = d.join("committed.aura");
        compress_aura_pw(std::slice::from_ref(&original), &committed, 5, Some("pw")).unwrap();
        let (before, _, _) =
            open_index_secret(&committed, Some(&AuraSecret::Password("pw".into()))).unwrap();
        append_aura(&committed, &[failed_append], 5, Some("pw")).unwrap();

        let (first_append, footer_offset, footer_len) =
            open_index_secret(&committed, Some(&AuraSecret::Password("pw".into()))).unwrap();
        assert_eq!(first_append.files.len(), before.files.len() + 1);
        let failed_nonce = first_append
            .chunks
            .last()
            .and_then(|chunk| chunk.nonce_index)
            .expect("the interrupted append used a v4 nonce");
        let footer_end = footer_offset.checked_add(footer_len).unwrap();
        let committed_len = std::fs::metadata(&committed).unwrap().len();
        assert_eq!(committed_len, footer_end + TRAILER_SIZE as u64);

        let boundaries = [
            ("partial-footer", footer_offset + footer_len / 2),
            ("full-footer", footer_end),
            ("partial-trailer", footer_end + (TRAILER_SIZE / 2) as u64),
        ];
        for (case_id, (label, cut_at)) in boundaries.into_iter().enumerate() {
            let arc = d.join(format!("{case_id}-{label}.aura"));
            std::fs::copy(&committed, &arc).unwrap();
            let file = File::options().write(true).open(&arc).unwrap();
            file.set_len(cut_at).unwrap();
            file.sync_all().unwrap();
            drop(file);

            let (recovered, _, _) =
                open_index_secret(&arc, Some(&AuraSecret::Password("pw".into())))
                    .unwrap_or_else(|error| panic!("{label}: failed to recover: {error}"));
            assert_eq!(recovered.files.len(), before.files.len(), "{label}");
            assert!(recovered
                .files
                .iter()
                .any(|entry| entry.name == "original.txt"));
            assert!(
                !recovered
                    .files
                    .iter()
                    .any(|entry| entry.name == "failed.txt"),
                "{label}: uncommitted file became visible"
            );

            append_aura(&arc, std::slice::from_ref(&retry), 5, Some("pw"))
                .unwrap_or_else(|error| panic!("{label}: retry failed: {error}"));
            let (retried, _, _) = open_index_secret(&arc, Some(&AuraSecret::Password("pw".into())))
                .unwrap_or_else(|error| panic!("{label}: index after retry failed: {error}"));
            assert!(
                retried.files.iter().any(|entry| entry.name == "retry.txt"),
                "{label}"
            );
            assert!(
                !retried.files.iter().any(|entry| entry.name == "failed.txt"),
                "{label}: orphaned append was published"
            );
            let retry_nonce = retried
                .chunks
                .last()
                .and_then(|chunk| chunk.nonce_index)
                .expect("retry chunk has a v4 nonce");
            // Аудит 2026-12-13 (В-3): после отката + повтора append nonce должен
            // НЕ ПОВТОРЯТЬ ни nonce отменённого чанка, ни nonce уже существующих
            // чанков. Случайный префикс не гарантирует строгого возрастания, но
            // гарантирует отсутствие коллизий (вероятность 2^-64 на пару аппендов).
            let old_nonces: std::collections::HashSet<u64> =
                before.chunks.iter().filter_map(|c| c.nonce_index).collect();
            assert!(
                retry_nonce != failed_nonce && !old_nonces.contains(&retry_nonce),
                "{label}: nonce range was reused after rollback"
            );
            verify_aura(&arc, &retried, Some("pw"))
                .unwrap_or_else(|error| panic!("{label}: verification failed: {error}"));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn append_crash_recovery_via_backscan() {
        // имитация обрыва append: после шага 1 (резервная копия) и частичной
        // записи новых чанков процесс умер. Трейлер бит → open_index
        // находит резервный трейлер обратным сканом и видит старый архив.
        let d = std::env::temp_dir().join(format!("aura_appc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("a.txt");
        let b = d.join("b.txt");
        std::fs::write(&a, b"AAA".repeat(50000)).unwrap();
        std::fs::write(&b, b"BBB".repeat(50000)).unwrap();
        let arc = d.join("crash.aura");
        compress_aura(std::slice::from_ref(&a), &arc, 4).unwrap();
        let orig_len = std::fs::metadata(&arc).unwrap().len();

        // шаг 1: резервная копия (как в append_aura)
        let (fo, fl, _tot, _h, _fl) = read_trailer_file(&arc).unwrap();
        {
            use std::io::{Seek, SeekFrom, Write as _};
            let mut r = File::open(&arc).unwrap();
            r.seek(SeekFrom::Start(fo)).unwrap();
            let mut footer = vec![0u8; fl as usize];
            r.read_exact(&mut footer).unwrap();
            let mut trailer = [0u8; TRAILER_SIZE];
            r.read_exact(&mut trailer).unwrap();
            drop(r);
            let mut f = File::options().append(true).open(&arc).unwrap();
            f.write_all(&footer).unwrap();
            f.write_all(&trailer).unwrap();
            f.sync_all().unwrap();
        }
        // шаг 2 «оборван»: дописана лишь часть новых чанков (мусор)
        {
            use std::io::Write as _;
            let mut f = File::options().append(true).open(&arc).unwrap();
            f.write_all(&[0xABu8; 1024 * 512]).unwrap();
        }
        assert_ne!(std::fs::metadata(&arc).unwrap().len(), orig_len);

        // восстановление: обратный скан находит резервный трейлер
        let (index, _, _) = open_index(&arc).expect("backscan восстановил старый индекс");
        let names: Vec<&str> = index.files.iter().map(|f| f.name.as_str()).collect();
        assert!(
            names.contains(&"a.txt") && !names.contains(&"b.txt"),
            "{names:?}"
        );
        extract_aura(&arc, &d.join("out"), &index, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out").join("a.txt")).unwrap(),
            b"AAA".repeat(50000)
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Раунд 58 (71): обрыв append ЗАШИФРОВАННОГО архива — обратный скан
    /// находит резервный трейлер, но индекс читается только с паролем,
    /// а распаковка даёт байт-точный исходник.
    #[test]
    fn append_crash_recovery_via_backscan_encrypted() {
        let d = std::env::temp_dir().join(format!("aura_appce_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("a.txt");
        let payload = b"SEC".repeat(60000);
        std::fs::write(&a, &payload).unwrap();
        let arc = d.join("crash.aura");
        compress_aura_pw(std::slice::from_ref(&a), &arc, 4, Some("пароль")).unwrap();

        // шаг 1: резервная копия футера+трейлера (как в append_aura)
        let (fo, fl, _tot, _h, _fl) = read_trailer_file(&arc).unwrap();
        {
            use std::io::{Seek, SeekFrom, Write as _};
            let mut r = File::open(&arc).unwrap();
            r.seek(SeekFrom::Start(fo)).unwrap();
            let mut footer = vec![0u8; fl as usize];
            r.read_exact(&mut footer).unwrap();
            let mut trailer = [0u8; TRAILER_SIZE];
            r.read_exact(&mut trailer).unwrap();
            drop(r);
            let mut f = File::options().append(true).open(&arc).unwrap();
            f.write_all(&footer).unwrap();
            f.write_all(&trailer).unwrap();
            f.sync_all().unwrap();
        }
        // шаг 2 «оборван»: дописан мусор вместо новых чанков
        {
            use std::io::Write as _;
            let mut f = File::options().append(true).open(&arc).unwrap();
            f.write_all(&[0xCDu8; 256 * 1024]).unwrap();
        }

        // без пароля запечатанный индекс не читается даже через backscan
        assert!(
            open_index(&arc).is_err(),
            "индекс не должен читаться без пароля"
        );
        let secret = AuraSecret::Password("пароль".into());
        let (index, _, _) = open_index_secret(&arc, Some(&secret)).expect("backscan + пароль");
        assert!(index.flags & FLAG_ENCRYPTED != 0);
        extract_aura(&arc, &d.join("out"), &index, Some("пароль")).expect("extract");
        assert_eq!(std::fs::read(d.join("out").join("a.txt")).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&d);
    }
}

// Этап 5: тесты FEC
#[cfg(test)]
mod fec_tests {
    use super::*;

    /// Испортить субблоки чанка `ci` на диске (не трогая футер).
    fn corrupt_subblocks(arc: &std::path::Path, ci: usize, subblocks: &[usize]) {
        let mut bytes = std::fs::read(arc).unwrap();
        let (index, _, _) = open_index(arc).unwrap();
        // смещение чанка: явное (v2) или от data_offset (v1)
        let base = if !index.chunk_offsets.is_empty() {
            index.chunk_offsets[ci] as usize
        } else {
            let mut off = index.data_offset as usize;
            for c in &index.chunks[..ci] {
                off += c.comp_len as usize;
            }
            off
        };
        let comp_len = index.chunks[ci].comp_len as usize;
        for &sb in subblocks {
            let off = base + sb * FEC_SUB_SIZE + 7;
            assert!(off + 300 < base + comp_len, "субблок {sb} за чанком");
            for b in &mut bytes[off..off + 300] {
                *b ^= 0x5A;
            }
        }
        std::fs::write(arc, bytes).unwrap();
    }

    #[test]
    fn fec_recovers_damaged_chunk() {
        let d = std::env::temp_dir().join(format!("aura_fec1_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let src = d.join("a.txt");
        // несжимаемый payload (xorshift) — чтобы чанк был большим
        let mut x: u32 = 0x12345678;
        let _payload: Vec<u8> = (0..600_000u32)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        // раунд 53: payload сжимаемый (×0.5) — иначе FEC не окупается
        let payload = semi_payload(8, 0x12345678);
        std::fs::write(&src, &payload).unwrap();
        let arc = d.join("fec.aura");
        compress_aura(std::slice::from_ref(&src), &arc, 4).unwrap();
        let (index0, _, _) = open_index(&arc).unwrap();
        assert!(index0.flags & FLAG_HAS_FEC != 0, "флаг FEC установлен");

        // порча двух субблоков чанка (запас — 2 субблока на группу)
        corrupt_subblocks(&arc, 0, &[0, 1]);

        let (index, _, _) = open_index(&arc).unwrap();
        extract_aura(&arc, &d.join("out"), &index, None).expect("восстановление");
        assert_eq!(std::fs::read(d.join("out").join("a.txt")).unwrap(), payload);
        verify_aura(&arc, &index, None).expect("verify после восстановления");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn streaming_fec_keeps_inline_layout_and_recovers_ordered_multichunk_archive() {
        let d = std::env::temp_dir().join(format!("aura_fec_stream_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let src = d.join("large.bin");
        // 34 MiB forces two solid chunks; both have enough savings for inline FEC.
        let payload = super::semi_payload(272, 0x5A17_3C91);
        std::fs::write(&src, &payload).unwrap();
        let arc = d.join("streamed.aura");
        compress_aura_m(
            std::slice::from_ref(&src),
            &arc,
            1,
            None,
            CompressMethod::Zstd,
            false,
        )
        .expect("streamed pack with FEC");

        let (index, _, _) = open_index(&arc).unwrap();
        assert!(
            index.chunks.len() >= 2,
            "must exercise reorder across chunks"
        );
        assert!(index.flags & FLAG_HAS_FEC != 0);
        for pair in index.chunks.windows(2) {
            assert!(pair[0].offset < pair[1].offset, "ordered chunk offsets");
        }
        assert!(index.chunks.iter().all(|chunk| {
            chunk.fec_offset != 0 && chunk.fec_offset == chunk.offset + chunk.comp_len
        }));

        // The existing .aura parity blob stays inline after its compressed chunk.
        corrupt_subblocks(&arc, 0, &[0, 1]);
        let (damaged_index, _, _) = open_index(&arc).unwrap();
        extract_aura(&arc, &d.join("out"), &damaged_index, None)
            .expect("inline parity restores the first streamed chunk");
        assert_eq!(std::fs::read(d.join("out/large.bin")).unwrap(), payload);
        verify_aura(&arc, &damaged_index, None).expect("verify restored archive");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn fec_unrecoverable_gives_honest_error() {
        let d = std::env::temp_dir().join(format!("aura_fec2_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let src = d.join("a.txt");
        // сжимаемый payload (раунд 53 — иначе FEC не пишется)
        let data = semi_payload(10, 0xabcdef01);
        std::fs::write(&src, &data).unwrap();
        let arc = d.join("fec.aura");
        compress_aura(std::slice::from_ref(&src), &arc, 4).unwrap();

        // порча трёх субблоков одной группы (> запаса 2) — не восстановится
        corrupt_subblocks(&arc, 0, &[0, 1, 2]);

        let (index, _, _) = open_index(&arc).unwrap();
        let err = extract_aura(&arc, &d.join("out"), &index, None).unwrap_err();
        assert!(
            err.contains("не удалось") || err.contains("не восстановился"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn fec_append_keeps_fec_for_new_chunks() {
        let d = std::env::temp_dir().join(format!("aura_fec3_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("a.txt");
        let b = d.join("b.txt");
        // раунд 53: сжимаемые файлы (иначе FEC не пишется);
        // по 8 субблоков — выигрыш должен покрыть минимальный паритет
        std::fs::write(&a, semi_payload(8, 0x22223333)).unwrap();
        std::fs::write(&b, semi_payload(8, 0x44556677)).unwrap();
        let arc = d.join("fec.aura");
        compress_aura(std::slice::from_ref(&a), &arc, 4).unwrap();
        append_aura(&arc, std::slice::from_ref(&b), 4, None).unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        assert!(index.flags & FLAG_HAS_FEC != 0);
        // все чанки имеют FEC-блоки
        assert!(index.chunks.iter().all(|c| c.fec_offset != 0));
        // порча в НОВОМ чанке (последнем) тоже восстанавливается
        let ci = open_index(&arc).unwrap().0.chunks.len() - 1;
        corrupt_subblocks(&arc, ci, &[0, 1]);
        extract_aura(&arc, &d.join("out"), &index, None).expect("восстановление после append");
        assert_eq!(
            std::fs::read(d.join("out").join("b.txt")).unwrap(),
            std::fs::read(&b).unwrap()
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Раунд 53: несжимаемый контент — чанки сырые без FEC, архив
    /// не больше исходника (паритет не раздувает).
    #[test]
    fn fec_skipped_on_incompressible_no_inflation() {
        let d = std::env::temp_dir().join(format!("aura_fec4_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let src = d.join("rnd.bin");
        let payload = rnd_payload(2_000_000, 0xC0FFEE);
        std::fs::write(&src, &payload).unwrap();
        let arc = d.join("rnd.aura");
        compress_aura(std::slice::from_ref(&src), &arc, 9).unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        assert_eq!(
            index.flags & FLAG_HAS_FEC,
            0,
            "на несжимаемых данных FEC не окупается"
        );
        let arc_len = std::fs::metadata(&arc).unwrap().len();
        assert!(
            arc_len <= payload.len() as u64 + 4096,
            "архив ({arc_len}) не должен быть больше исходника ({}+4096)",
            payload.len()
        );
        extract_aura(&arc, &d.join("out"), &index, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out").join("rnd.bin")).unwrap(),
            payload
        );
        verify_aura(&arc, &index, None).expect("verify");
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// Сжимаемый payload: «64 КиБ xorshift + 64 КиБ нулей» × n_subs —
/// сжимается примерно вдвое; выигрыш покрывает минимальный FEC-паритет.
#[cfg(test)]
fn semi_payload(n_subs: usize, seed: u32) -> Vec<u8> {
    let mut x = seed;
    let mut v = Vec::with_capacity(n_subs * 2 * FEC_SUB_SIZE);
    for _ in 0..n_subs * FEC_SUB_SIZE {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        v.push(x as u8);
    }
    v.resize(n_subs * 2 * FEC_SUB_SIZE, 0);
    v
}

/// Несжимаемый псевдослучайный буфер (xorshift) для тестов.
#[cfg(test)]
fn rnd_payload(n: usize, seed: u32) -> Vec<u8> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

// Этап 6: тесты FastCDC-дедупликации
#[cfg(test)]
mod dedup_tests {
    use super::*;

    /// Несжимаемый псевдослучайный буфер (xorshift).
    fn rnd(n: usize, seed: u32) -> Vec<u8> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect()
    }

    #[test]
    fn dedup_identical_files_share_chunks() {
        let d = std::env::temp_dir().join(format!("aura_dd1_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let payload = rnd(1_500_000, 42);
        let a = d.join("a.bin");
        let b = d.join("b.bin");
        let c = d.join("c.bin"); // другой контент
        std::fs::write(&a, &payload).unwrap();
        std::fs::write(&b, &payload).unwrap();
        std::fs::write(&c, rnd(1_000_000, 7)).unwrap();
        let arc = d.join("dd.aura");
        compress_aura_dedup_pw(&[a, b, c.clone()], &arc, 4, None).unwrap();

        let (index, _, _) = open_index(&arc).unwrap();
        assert!(index.flags & FLAG_HAS_DEDUP != 0);
        // a == b: дубликат уходит в одни и те же чанки; общий размер чанков
        // меньше суммы исходных байтов (1.5М+1.5М+1М)
        let stored: u64 = index.chunks.iter().map(|c| c.orig_len as u64).sum();
        assert_eq!(index.totals().0, 4_000_000, "логический размер сохранён");
        assert!(
            stored < 3_000_000,
            "дубликат должен быть выкинут: stored={stored}"
        );
        // все три файла извлекаются байт-в-байт
        extract_aura(&arc, &d.join("out"), &index, None).unwrap();
        assert_eq!(std::fs::read(d.join("out").join("a.bin")).unwrap(), payload);
        assert_eq!(std::fs::read(d.join("out").join("b.bin")).unwrap(), payload);
        assert_eq!(
            std::fs::read(d.join("out").join("c.bin")).unwrap(),
            rnd(1_000_000, 7)
        );
        verify_aura(&arc, &index, None).expect("verify");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn dedup_extract_selected_and_append_dedup() {
        let d = std::env::temp_dir().join(format!("aura_dd2_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // раунд 53: сжимаемый payload — иначе у чанков не будет FEC
        let payload = semi_payload(16, 99);
        let a = d.join("a.bin");
        std::fs::write(&a, &payload).unwrap();
        let arc = d.join("dd.aura");
        compress_aura_dedup_pw(std::slice::from_ref(&a), &arc, 4, None).unwrap();

        // выборочное извлечение (порядок чанков произвольный)
        let (index, _, _) = open_index(&arc).unwrap();
        extract_selected_aura(&arc, &d.join("sel"), &index, &[0], None).unwrap();
        assert_eq!(std::fs::read(d.join("sel").join("a.bin")).unwrap(), payload);

        // append дедуплицирует против архива: добавляем ТОТ ЖЕ контент
        let b = d.join("b.bin");
        std::fs::write(&b, &payload).unwrap();
        let before = index.chunks.len();
        append_aura(&arc, std::slice::from_ref(&b), 4, None).unwrap();
        let (index2, _, _) = open_index(&arc).unwrap();
        assert_eq!(
            index2.chunks.len(),
            before,
            "дубликат при append не должен добавлять чанки"
        );
        assert_eq!(index2.totals().1, 2);
        extract_aura(&arc, &d.join("out"), &index2, None).unwrap();
        assert_eq!(std::fs::read(d.join("out").join("b.bin")).unwrap(), payload);
        // FEC у новых чанков отсутствует (дубликат не писался) — но у архива
        // флаг остался, а все чанки имеют fec_offset
        assert!(index2.chunks.iter().all(|c| c.fec_offset != 0));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn append_dedup_encrypted_keeps_flag() {
        // регрессия: append дедуп-архива с паролем терял FLAG_ENCRYPTED
        let d = std::env::temp_dir().join(format!("aura_dd4_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("a.bin");
        let b = d.join("b.bin");
        // раунд 53: сжимаемый payload — иначе у чанков не будет FEC-блока
        let first = semi_payload(32, 41);
        let second = rnd(250_000, 42);
        std::fs::write(&a, &first).unwrap();
        std::fs::write(&b, &second).unwrap();
        let arc = d.join("dd.aura");
        compress_aura_dedup_pw(std::slice::from_ref(&a), &arc, 4, Some("пароль")).unwrap();
        let (index, _, _) =
            open_index_secret(&arc, Some(&AuraSecret::Password("пароль".into()))).unwrap();
        assert!(index.flags & FLAG_ENCRYPTED != 0);

        append_aura(&arc, std::slice::from_ref(&b), 4, Some("пароль")).unwrap();
        let (index2, _, _) =
            open_index_secret(&arc, Some(&AuraSecret::Password("пароль".into()))).unwrap();
        assert!(
            index2.flags & FLAG_ENCRYPTED != 0,
            "append не должен терять FLAG_ENCRYPTED"
        );
        assert!(index2.flags & FLAG_HAS_DEDUP != 0);
        extract_aura(&arc, &d.join("out"), &index2, Some("пароль")).unwrap();
        assert_eq!(std::fs::read(d.join("out").join("b.bin")).unwrap(), second);
        verify_aura(&arc, &index2, Some("пароль")).expect("целостность");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn dedup_encrypted_and_recovery() {
        let d = std::env::temp_dir().join(format!("aura_dd3_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // раунд 53: сжимаемый payload — иначе у чанков не будет FEC-блока
        let payload = semi_payload(32, 555);
        let a = d.join("a.bin");
        std::fs::write(&a, &payload).unwrap();
        let arc = d.join("dd.aura");
        compress_aura_dedup_pw(std::slice::from_ref(&a), &arc, 4, Some("пароль")).unwrap();
        let (index, _, _) =
            open_index_secret(&arc, Some(&AuraSecret::Password("пароль".into()))).unwrap();
        assert!(index.flags & FLAG_ENCRYPTED != 0);
        assert!(index.flags & FLAG_HAS_DEDUP != 0);
        // порча субблока чанка → FEC-восстановление на дедуп-архиве
        // (раунд 53: паритет есть не у всех чанков — берём FEC-чанк)
        let ci = index
            .chunks
            .iter()
            .position(|c| c.fec_offset != 0)
            .expect("в дедуп-архиве есть FEC-чанк");
        let comp_len = index.chunks[ci].comp_len as usize;
        let off = index.chunk_offsets[ci] as usize + comp_len - 300;
        let mut bytes = std::fs::read(&arc).unwrap();
        for b in &mut bytes[off..off + 300] {
            *b ^= 0x5A;
        }
        std::fs::write(&arc, bytes).unwrap();
        let (index2, _, _) =
            open_index_secret(&arc, Some(&AuraSecret::Password("пароль".into()))).unwrap();
        extract_aura(&arc, &d.join("out"), &index2, Some("пароль"))
            .expect("восстановление на дедуп-архиве");
        assert_eq!(std::fs::read(d.join("out").join("a.bin")).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Раунд 58 (71): uid дедуп-архива с шифрованием: запись uid требует
    /// секрет, чтение uid — без пароля, а данные остаются запечатанными.
    #[test]
    fn dedup_encrypt_uid_roundtrip() {
        let d = std::env::temp_dir().join(format!("aura_duid_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let payload = rnd(600_000, 77);
        let a = d.join("a.bin");
        std::fs::write(&a, &payload).unwrap();
        let arc = d.join("du.aura");
        compress_aura_dedup_pw(std::slice::from_ref(&a), &arc, 4, Some("пароль")).unwrap();
        let uid = [0x5Au8; 16];
        let secret = AuraSecret::Password("пароль".into());
        set_archive_uid(&arc, uid, Some(&secret)).expect("uid с секретом");
        // uid виден без пароля (по нему приложение находит привязку ключа)
        assert_eq!(
            crate::aura::read_archive_uid(&arc),
            Some(crate::vault::hex_bytes(&uid))
        );
        // данные по-прежнему запечатаны
        assert!(
            open_index(&arc).is_err(),
            "индекс не должен читаться без пароля"
        );
        let (index, _, _) = open_index_secret(&arc, Some(&secret)).unwrap();
        assert!(index.flags & FLAG_ENCRYPTED != 0);
        assert!(index.flags & FLAG_HAS_DEDUP != 0);
        extract_aura(&arc, &d.join("out"), &index, Some("пароль")).expect("extract");
        assert_eq!(std::fs::read(d.join("out").join("a.bin")).unwrap(), payload);
        verify_aura(&arc, &index, Some("пароль")).expect("целостность");
        let _ = std::fs::remove_dir_all(&d);
    }
}

// Этап 7: тесты precomp-PNG
#[cfg(test)]
mod precomp_png_tests {
    use super::*;
    use crate::png::make_test_png;

    /// «Фото-подобные» сканлайны С ДАЛЬНОДЕЙСТВУЮЩИМИ повторами: один
    /// случайный блок строк повторяется по всему изображению. Deflate
    /// (окно 32 КиБ) такие повторы за пределами окна не видит, Zstd
    /// (окно до 27) видит — на таких данных precomp даёт реальный выигрыш.
    fn scanlines(w: u32, h: u32) -> Vec<u8> {
        let stride = (w as usize) * 3 + 1;
        let block_rows: usize = 96;
        let mut block = Vec::with_capacity(stride * block_rows);
        let mut x: u32 = 12345;
        for _ in 0..block_rows {
            block.push(0u8); // фильтр None
            for _ in 0..(w as usize) * 3 {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                block.push(x as u8);
            }
        }
        let mut out = Vec::with_capacity(stride * h as usize);
        while out.len() < stride * h as usize {
            let take = (stride * h as usize - out.len()).min(block.len());
            out.extend_from_slice(&block[..take]);
        }
        out
    }

    #[test]
    fn precomp_blob_accumulation_is_bounded_and_fallible() {
        let mut blob = Vec::new();
        append_blob_limited(&mut blob, b"abc", 5).unwrap();
        assert!(append_blob_limited(&mut blob, b"def", 5).is_err());
        assert_eq!(blob, b"abc");
    }

    #[test]
    fn png_precomp_transform_roundtrip() {
        // unit-тест преобразования: блоб → восстановление → тот же PNG
        let raw = scanlines(256, 128);
        let png = make_test_png(&raw, 256, 128);
        let blob = crate::png::png_precomp(&png).expect("precomp выгоден");
        assert!(
            blob.len() < png.len(),
            "blob {} < png {}",
            blob.len(),
            png.len()
        );
        let back = restore_precomp_png(&blob, png.len() as u64).expect("restore");
        assert_eq!(back, png, "байт-в-байт");
        assert!(restore_precomp_png(&blob, back.len() as u64 + 1).is_err());
    }

    #[test]
    fn png_precomp_archive_roundtrip() {
        let d = std::env::temp_dir().join(format!("aura_png1_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let raw = scanlines(512, 512);
        let png = make_test_png(&raw, 512, 512);
        let src = d.join("photo.png");
        std::fs::write(&src, &png).unwrap();
        let other = d.join("note.txt");
        std::fs::write(&other, b"plain text note").unwrap();
        let arc = d.join("p.aura");
        compress_aura_dedup_pw(&[src.clone(), other.clone()], &arc, 6, None).unwrap();

        let (index, _, _) = open_index(&arc).unwrap();
        let entry = index
            .files
            .iter()
            .find(|f| f.name.ends_with(".png"))
            .unwrap();
        assert!(entry.precomp_png, "PNG записан как precomp");
        assert_eq!(entry.size, png.len() as u64, "размер в индексе — исходный");

        extract_aura(&arc, &d.join("out"), &index, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out").join("photo.png")).unwrap(),
            png,
            "PNG восстановлен байт-в-байт"
        );
        assert_eq!(
            std::fs::read(d.join("out").join("note.txt")).unwrap(),
            b"plain text note"
        );
        // Раунд 58 (23): precomp ПРИМЕНЯЕТСЯ (precomp_png=true), но блоб
        // (сегменты + несжатые сканлайны фото-шума) собственный проб
        // расценивает как несжимаемый → RAW-хранение, stored ≈ 99.97%.
        // zstd-9-фоллбэк раньше дожимал сканлайны до <90% — честная нативная
        // цена. Выигрыш вернёт работа суб-блочных трансформов (план этапа 11):
        // дельта-сигнал на сканлайнах должен открыть блоб, пока его гасит
        // энтропийный bypass. Порог ослаблен до 100/100, регрессия плотности
        // зафиксирована в DevLog раунда 58 (23).
        let stored: u64 = index.chunks.iter().map(|c| c.comp_len).sum();
        assert!(stored <= png.len() as u64 + 13, "stored={stored}");
        assert!(
            index.files.iter().any(|f| f.precomp_png),
            "precomp должен применяться к тестовому PNG"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn png_precomp_solid_and_encrypted() {
        let d = std::env::temp_dir().join(format!("aura_png2_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let raw = scanlines(384, 384);
        let png = make_test_png(&raw, 384, 384);
        let src = d.join("img.png");
        std::fs::write(&src, &png).unwrap();
        let arc = d.join("s.aura");
        // solid-путь с шифрованием
        compress_aura_pw(std::slice::from_ref(&src), &arc, 6, Some("pw")).unwrap();
        let (index, _, _) =
            open_index_secret(&arc, Some(&AuraSecret::Password("pw".into()))).unwrap();
        assert!(index.files.iter().any(|f| f.precomp_png));
        extract_aura(&arc, &d.join("out"), &index, Some("pw")).unwrap();
        assert_eq!(std::fs::read(d.join("out").join("img.png")).unwrap(), png);
        // и выборочное извлечение
        let arc2 = d.join("s2.aura");
        compress_aura(&[src.clone(), d.join("img.png")], &arc2, 6).unwrap();
        let (index2, _, _) = open_index(&arc2).unwrap();
        // источники с одинаковым basename получают уникальные имена
        // ("img (1).png"), поэтому выбираем запись по имени, а не по индексу
        let pos = index2
            .files
            .iter()
            .position(|f| f.name == "img.png")
            .unwrap() as u32;
        extract_selected_aura(&arc2, &d.join("sel"), &index2, &[pos], None).unwrap();
        assert_eq!(std::fs::read(d.join("sel").join("img.png")).unwrap(), png);
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod v3_codec_tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aura_test_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    #[test]
    fn v3_lzma2_best_of_roundtrip() {
        // текстовые данные: LZMA2 обычно выигрывает у zstd-19 на 32 МиБ чанке
        let d = tmp_dir("v3");
        let mut payload = Vec::with_capacity(34 * 1024 * 1024);
        for i in 0..34 * 1024 {
            payload.extend_from_slice(
                format!("строка журнала №{i}: операция завершена со статусом ok\n").as_bytes(),
            );
        }
        let src = d.join("log.txt");
        std::fs::write(&src, &payload).unwrap();
        let arc = d.join("v3.aura");
        compress_aura_m(
            std::slice::from_ref(&src),
            &arc,
            9,
            None,
            CompressMethod::Auto,
            false,
        )
        .unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        assert!(!index.chunks.is_empty());
        assert!(
            index.chunks.iter().any(|c| c.codec == CODEC_LZMA2),
            "на тексте LZMA2 должен выиграть хотя бы один чанк"
        );
        extract_aura(&arc, &d.join("out"), &index, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out").join("log.txt")).unwrap(),
            payload
        );

        // append на уровне 9 — кодек применяется и к новым чанкам
        let extra = d.join("extra.txt");
        std::fs::write(&extra, &payload[..1024 * 1024]).unwrap();
        append_aura_m(
            &arc,
            std::slice::from_ref(&extra),
            9,
            None,
            CompressMethod::Auto,
        )
        .unwrap();
        let (index2, _, _) = open_index(&arc).unwrap();
        extract_aura(&arc, &d.join("out2"), &index2, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out2").join("log.txt")).unwrap(),
            payload
        );
        assert_eq!(
            std::fs::read(d.join("out2").join("extra.txt")).unwrap(),
            &payload[..1024 * 1024]
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn v3_dedup_lzma2_roundtrip() {
        let d = tmp_dir("v3d");
        let blob: Vec<u8> = (0..3 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
        let a = d.join("a.bin");
        let b = d.join("b.bin");
        std::fs::write(&a, &blob).unwrap();
        std::fs::write(&b, &blob).unwrap();
        let arc = d.join("d.aura");
        compress_aura_dedup_pw(&[a.clone(), b.clone()], &arc, 9, None).unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        extract_aura(&arc, &d.join("out"), &index, None).unwrap();
        assert_eq!(std::fs::read(d.join("out").join("a.bin")).unwrap(), blob);
        assert_eq!(std::fs::read(d.join("out").join("b.bin")).unwrap(), blob);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn hybr_codec_direct_roundtrip() {
        // HYBR-чанк: сжатие, распаковка через decode_chunk_comp, BLAKE3
        let data: Vec<u8> = (0..256 * 1024).map(|i| ((i / 37) % 256) as u8).collect();
        let cfg = codec_cfg_for(12, CompressMethod::Hybr);
        let (comp, codec, raw, hash) = compress_chunk_owned(data.clone(), None, &cfg).unwrap();
        assert!(!raw);
        assert_eq!(hash, *blake3::hash(&data).as_bytes());
        assert_eq!(
            codec_of(codec),
            CODEC_HYBR,
            "текстовые данные должен сжать HYBR"
        );
        assert!(comp.len() < data.len() / 2);
        let info = AuraChunkInfo {
            comp_len: comp.len() as u64,
            orig_len: data.len() as u32,
            hash,
            offset: 0,
            fec_offset: 0,
            codec,
            nonce_index: None,
        };
        let back = decode_chunk_comp(&info, 0, &comp, None).unwrap();
        assert_eq!(back, data);
    }

    #[test]
    fn hybr_incompressible_not_bigger() {
        // псевдослучайные (периодические) данные: HYBR может их сжать —
        // проверяем лишь что чанк не становится больше оригинала и
        // корректно распаковывается
        let data: Vec<u8> = (0..64 * 1024)
            .map(|i| {
                let x = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                ((x >> 13) & 0xFF) as u8
            })
            .collect();
        let (comp, codec) =
            compress_chunk_codec(&data, &codec_cfg_for(9, CompressMethod::Hybr)).unwrap();
        assert!(comp.len() <= data.len());
        let info = AuraChunkInfo {
            comp_len: comp.len() as u64,
            orig_len: data.len() as u32,
            hash: *blake3::hash(&data).as_bytes(),
            offset: 0,
            fec_offset: 0,
            codec,
            nonce_index: None,
        };
        assert_eq!(decode_chunk_comp(&info, 0, &comp, None).unwrap(), data);
    }

    #[test]
    fn hybr_level0_raw() {
        let data = vec![7u8; 4096];
        let (comp, _) =
            compress_chunk_codec(&data, &codec_cfg_for(0, CompressMethod::Hybr)).unwrap();
        assert_eq!(comp, data, "уровень 0 — без сжатия");
    }

    #[test]
    fn hybr_raw_worker_path_reuses_input_allocation() {
        let mut seed = 0xD1B5_4A32_D192_ED03u64;
        let data: Vec<u8> = (0..(1usize << 20))
            .map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (seed >> 32) as u8
            })
            .collect();
        let expected = data.clone();
        let input_ptr = data.as_ptr();
        let (comp, codec, raw, hash) =
            compress_chunk_owned(data, None, &codec_cfg_for(9, CompressMethod::Hybr)).unwrap();
        assert_eq!(hash, *blake3::hash(&expected).as_bytes());
        assert!(raw, "несжимаемый блок должен храниться RAW");
        assert_eq!(codec_of(codec), CODEC_ZSTD);
        assert_eq!(
            comp.as_ptr(),
            input_ptr,
            "RAW-путь должен переместить исходный Vec"
        );
        assert_eq!(comp, expected);
    }

    #[test]
    fn aura_hybr_engine_roundtrip() {
        // e2e: упаковка .aura движком HYBR по умолчанию + распаковка
        let d = std::env::temp_dir().join(format!("aura_hybr_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut payload = Vec::with_capacity(2 * 1024 * 1024);
        for i in 0..32 * 1024 {
            payload.extend_from_slice(
                format!("строка данных {i}: HYBR-движок чанков .aura\n").as_bytes(),
            );
        }
        let src = d.join("data.txt");
        std::fs::write(&src, &payload).unwrap();
        let arc = d.join("h.aura");
        compress_aura_m(
            std::slice::from_ref(&src),
            &arc,
            12,
            None,
            CompressMethod::Hybr,
            false,
        )
        .unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        assert!(
            index.chunks.iter().any(|c| c.codec == CODEC_HYBR),
            "должен быть хотя бы один HYBR-чанк"
        );
        extract_aura(&arc, &d.join("out"), &index, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out").join("data.txt")).unwrap(),
            payload
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn lzma2_decode_rejects_output_larger_than_indexed_chunk() {
        let plain = vec![b'A'; 256 * 1024];
        let comp = lzma2_compress(&plain, 1024 * 1024).expect("LZMA2 fixture");
        let hostile = AuraChunkInfo {
            comp_len: comp.len() as u64,
            orig_len: 1,
            hash: [0; 32],
            offset: 0,
            fec_offset: 0,
            codec: CODEC_LZMA2,
            nonce_index: None,
        };
        assert!(decode_chunk_comp(&hostile, 0, &comp, None).is_err());
    }

    #[test]
    fn lzma2_codec_direct_roundtrip() {
        let data: Vec<u8> = (0..256 * 1024).map(|i| ((i / 37) % 256) as u8).collect();
        let (comp, codec) = compress_chunk_codec(
            &data,
            &CodecCfg {
                zstd: Some(19),
                lzma_dict: Some(4 * 1024 * 1024),
                wlog_max: 23,
                method: CompressMethod::Auto,
                hybr_level: None,
            },
        )
        .unwrap();
        let info = AuraChunkInfo {
            comp_len: comp.len() as u64,
            orig_len: data.len() as u32,
            hash: *blake3::hash(&data).as_bytes(),
            offset: 0,
            fec_offset: 0,
            codec,
            nonce_index: None,
        };
        let back = decode_chunk_comp(&info, 0, &comp, None).unwrap();
        assert_eq!(back, data, "кодек {codec}");
    }
}

#[cfg(test)]
mod ultra_level_tests {
    use super::*;

    #[test]
    fn zstd_ultra22_roundtrip() {
        // уровень 22 — zstd ultra: окно явно задано по размеру чанка
        let mut payload = Vec::with_capacity(4 * 1024 * 1024);
        for i in 0..64 * 1024 {
            payload.extend_from_slice(
                format!("строка журнала №{i}: операция завершена со статусом ok\n").as_bytes(),
            );
        }
        let (comp, codec) = compress_chunk_codec(
            &payload,
            &CodecCfg {
                zstd: Some(22),
                lzma_dict: None,
                wlog_max: 25,
                method: CompressMethod::Zstd,
                hybr_level: None,
            },
        )
        .expect("ultra-22 должен сжимать с явным окном");
        assert!(comp.len() < payload.len() / 2);
        let back = zstd::bulk::decompress(&comp, payload.len() + 65536).unwrap();
        assert_eq!(back, payload);
        assert_eq!(codec, CODEC_ZSTD);
    }

    #[test]
    fn aura_level22_roundtrip() {
        let d = std::env::temp_dir().join(format!("aura_lvl22_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut payload = Vec::with_capacity(3 * 1024 * 1024);
        for i in 0..48 * 1024 {
            payload.extend_from_slice(
                format!("запись реестра {i}: статус=ok, деталь=завершено\n").as_bytes(),
            );
        }
        let src = d.join("data.txt");
        std::fs::write(&src, &payload).unwrap();
        let arc = d.join("u.aura");
        compress_aura(std::slice::from_ref(&src), &arc, 22).unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        extract_aura(&arc, &d.join("out"), &index, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out").join("data.txt")).unwrap(),
            payload
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn lzma2_only_method_roundtrip() {
        let d = std::env::temp_dir().join(format!("aura_lzonly_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut payload = Vec::with_capacity(2 * 1024 * 1024);
        for i in 0..32 * 1024 {
            payload.extend_from_slice(
                format!("строка журнала №{i}: операция завершена со статусом ok\n").as_bytes(),
            );
        }
        let src = d.join("data.txt");
        std::fs::write(&src, &payload).unwrap();
        let arc = d.join("l.aura");
        compress_aura_m(
            std::slice::from_ref(&src),
            &arc,
            12,
            None,
            CompressMethod::Lzma2,
            false,
        )
        .unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        assert!(
            index
                .chunks
                .iter()
                .all(|c| c.codec == CODEC_LZMA2 || c.comp_len == c.orig_len as u64),
            "метод LZMA2: все сжатые чанки — LZMA2"
        );
        extract_aura(&arc, &d.join("out"), &index, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out").join("data.txt")).unwrap(),
            payload
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod bcj_tests {
    use super::*;

    /// Синтетический x86-код: E8 (call rel32) с относительными адресами,
    /// указывающими на одну и ту же абсолютную цель — после BCJ старшие
    /// байты становятся константой и сжимаются сильно лучше.
    fn synthetic_code(n: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(n);
        let mut pos = 0usize;
        while out.len() < n {
            if out.len() % 5 == 0 {
                out.push(0xE8);
                let next = pos + 5;
                // rel = target_abs - next; target_abs = 0x00401000
                let rel = 0x0040_1000i32 - next as i32;
                out.extend_from_slice(&rel.to_le_bytes());
                pos = next;
            } else {
                out.push((out.len() % 251) as u8);
                pos += 1;
            }
        }
        out
    }

    #[test]
    fn bcj_x86_filter_roundtrip_and_gain() {
        let data = synthetic_code(256 * 1024);
        assert!(code_like(&data), "синтетический код должен распознаваться");
        let cfg = CodecCfg {
            zstd: Some(19),
            lzma_dict: Some(4 * 1024 * 1024),
            wlog_max: 23,
            method: CompressMethod::Auto,
            hybr_level: None,
        };
        let (comp, packed) = compress_chunk_codec(&data, &cfg).unwrap();
        assert_eq!(
            filter_of(packed),
            FILTER_BCJ_X86,
            "BCJ должен выиграть на коде"
        );
        let info = AuraChunkInfo {
            comp_len: comp.len() as u64,
            orig_len: data.len() as u32,
            hash: *blake3::hash(&data).as_bytes(),
            offset: 0,
            fec_offset: 0,
            codec: packed,
            nonce_index: None,
        };
        let back = decode_chunk_comp(&info, 0, &comp, None).unwrap();
        assert_eq!(back, data, "BCJ roundtrip бит-в-бит");

        // без фильтра то же сжатие больше (проба реально выигрывает)
        let (plain, plain_packed) = compress_chunk_plain(&data, &cfg).unwrap();
        assert!(
            comp.len() < plain.len(),
            "BCJ: {} < {}",
            comp.len(),
            plain.len()
        );
        assert_eq!(filter_of(plain_packed), FILTER_NONE);
    }

    #[test]
    fn bcj_text_not_filtered() {
        // текстовый чанк не должен получать BCJ (и не должен терять размер)
        let mut text = Vec::with_capacity(256 * 1024);
        for i in 0..4096 {
            text.extend_from_slice(
                format!("строка журнала №{i}: операция завершена со статусом ok\n").as_bytes(),
            );
        }
        let cfg = CodecCfg {
            zstd: Some(19),
            lzma_dict: None,
            wlog_max: 23,
            method: CompressMethod::Zstd,
            hybr_level: None,
        };
        let (comp, packed) = compress_chunk_codec(&text, &cfg).unwrap();
        assert_eq!(filter_of(packed), FILTER_NONE, "текст — без BCJ");
        let info = AuraChunkInfo {
            comp_len: comp.len() as u64,
            orig_len: text.len() as u32,
            hash: *blake3::hash(&text).as_bytes(),
            offset: 0,
            fec_offset: 0,
            codec: packed,
            nonce_index: None,
        };
        assert_eq!(decode_chunk_comp(&info, 0, &comp, None).unwrap(), text);
    }

    #[test]
    fn aura_with_exe_roundtrip() {
        let d = std::env::temp_dir().join(format!("aura_bcj_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let exe = synthetic_code(3 * 1024 * 1024);
        let src = d.join("app.exe");
        std::fs::write(&src, &exe).unwrap();
        let note = d.join("readme.txt");
        std::fs::write(&note, "примечание к программе".as_bytes()).unwrap();
        let arc = d.join("x.aura");
        compress_aura(&[src.clone(), note.clone()], &arc, 9).unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        extract_aura(&arc, &d.join("out"), &index, None).unwrap();
        assert_eq!(std::fs::read(d.join("out").join("app.exe")).unwrap(), exe);
        assert_eq!(
            std::fs::read(d.join("out").join("readme.txt")).unwrap(),
            "примечание к программе".as_bytes()
        );
        // append поверх фильтрованного архива
        let extra_data = synthetic_code(1024 * 1024);
        let extra = d.join("extra.exe");
        std::fs::write(&extra, &extra_data).unwrap();
        append_aura(&arc, std::slice::from_ref(&extra), 9, None).unwrap();
        let (index2, _, _) = open_index(&arc).unwrap();
        extract_aura(&arc, &d.join("out2"), &index2, None).unwrap();
        assert_eq!(
            std::fs::read(d.join("out2").join("extra.exe")).unwrap(),
            extra_data,
            "append + BCJ бит-в-бит"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod delta_tests {
    use super::*;

    /// Синтетический 16-битный PCM: медленная синусоида + мелкий шум —
    /// высокая энтропия, стабильные старшие байты (как настоящий WAV).
    fn synthetic_pcm(len: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(len * 2);
        let mut seed = 0x1234_5678u64;
        let mut rnd = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        for i in 0..len {
            let t = i as f64;
            let wave = ((t * 0.01).sin() * 8000.0) + ((t * 0.001).sin() * 16000.0);
            let s = wave as i16 + (rnd() % 128) as i16 - 64;
            v.extend_from_slice(&s.to_le_bytes());
        }
        v
    }

    fn synthetic_text(len: usize) -> Vec<u8> {
        let words = ["the", "quick", "rust", "code", "data", "test"];
        let mut v = Vec::with_capacity(len);
        while v.len() < len {
            v.extend_from_slice(words[v.len() % words.len()].as_bytes());
            v.push(b' ');
        }
        v.truncate(len);
        v
    }

    #[test]
    fn delta_roundtrip() {
        for stride in 1..=4usize {
            let data = synthetic_pcm(64 * 1024);
            let enc = delta_encode(&data, stride);
            let dec = delta_decode(enc, stride);
            assert_eq!(dec, data);
        }
    }

    #[test]
    fn delta_wav_compresses_better() {
        let pcm = synthetic_pcm(2 * 1024 * 1024);
        let stride = best_delta_stride(&pcm).expect("PCM должен распознаться");
        assert_eq!(stride, 2, "16-битный сэмпл → stride 2");
        let cfg = codec_cfg_for(9, CompressMethod::Auto);
        let (plain, _) = compress_chunk_plain(&pcm, &cfg).unwrap();
        let (filt, packed) = compress_chunk_codec(&pcm, &cfg).unwrap();
        assert!(
            filt.len() < plain.len(),
            "дельта должна улучшить: {} vs {}",
            filt.len(),
            plain.len()
        );
        assert!(filter_of(packed) >= FILTER_DELTA1 && filter_of(packed) <= FILTER_DELTA4);
        // roundtrip через decode_chunk_comp
        let info = AuraChunkInfo {
            comp_len: filt.len() as u64,
            orig_len: pcm.len() as u32,
            hash: *blake3::hash(&pcm).as_bytes(),
            offset: 0,
            fec_offset: 0,
            codec: packed,
            nonce_index: None,
        };
        assert_eq!(decode_chunk_comp(&info, 0, &filt, None).unwrap(), pcm);
    }

    #[test]
    fn delta_not_applied_to_text() {
        let text = synthetic_text(2 * 1024 * 1024);
        assert_eq!(
            best_delta_stride(&text),
            None,
            "текст не должен фильтроваться"
        );
    }

    #[test]
    fn aura_with_wav_roundtrip() {
        let d = std::env::temp_dir().join("aura_delta_test");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("src")).unwrap();
        // 20 МиБ сэмплов = 40 МиБ байт — больше CHUNK_TARGET: почти все
        // чанки целиком PCM, delta-фильтр применяется на уровне чанка
        let pcm = synthetic_pcm(20 * 1024 * 1024);
        std::fs::write(d.join("src").join("audio.wav"), &pcm).unwrap();
        let arc = d.join("a.aura");
        compress_aura(&[d.join("src").join("audio.wav")], &arc, 9).unwrap();
        let (index, _, _) = open_index(&arc).unwrap();
        // Раунд 11.x (ядро): дельта для HYBR-чанков переехала из байта кодека
        // .aura (старший нибл) ВНУТРЬ контейнера HYBR — трансформ в байте 5
        // заголовка (идентификаторы совпадают: 2..5 = Stride-Delta 1..4).
        // Проверяем, что хотя бы один чанк сжат HYBR с дельта-трансформом.
        let blob = std::fs::read(&arc).unwrap();
        assert!(
            index.chunks.iter().any(|c| {
                c.codec & 0x0F == CODEC_HYBR
                    && c.comp_len != c.orig_len as u64
                    && matches!(blob.get(c.offset as usize + 5), Some(t) if (2..=5).contains(t) || *t == aura_codec::block::TRANSFORM_WDELTA_U16
                    || *t == aura_codec::block::TRANSFORM_WDELTA_U32 || *t == aura_codec::block::TRANSFORM_WDELTA_U64)
            }),
            "PCM-чанки должны получить дельта-трансформ внутри контейнера HYBR"
        );
        extract_aura(&arc, &d.join("out"), &index, None).unwrap();
        assert_eq!(std::fs::read(d.join("out").join("audio.wav")).unwrap(), pcm);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Раунд 58 (57), аудит K-8: архив под ЧУЖОЙ публичный ключ —
    /// получатель (со своим .key) открывает, создатель НЕ может.
    #[test]
    fn archive_for_foreign_public_key() {
        let d = std::env::temp_dir().join("aura_foreign_pub_test");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let src = d.join("data.txt");
        std::fs::write(&src, b"secret for recipient").unwrap();
        // получатель — своя пара; создатель имеет только .pub получателя
        let (sk_recipient, pk_recipient) = crate::kem::generate_pair().unwrap();
        let arc = d.join("foreign.aura");
        compress_aura_secret(
            std::slice::from_ref(&src),
            &arc,
            6,
            Some(&AuraSecret::MlKemPk(pk_recipient)),
            CompressMethod::Hybr,
            false,
        )
        .unwrap();
        // получатель открывает
        let (index, _, _) =
            open_index_secret(&arc, Some(&AuraSecret::MlKem(sk_recipient.clone()))).unwrap();
        extract_aura_secret(
            &arc,
            &d.join("out"),
            &index,
            Some(&AuraSecret::MlKem(sk_recipient.clone())),
        )
        .unwrap();
        assert_eq!(
            std::fs::read(d.join("out").join("data.txt")).unwrap(),
            b"secret for recipient"
        );
        // создатель (пароль/чужой секрет) — ошибка: чужой ключ не
        // декапсулирует конверт, открытие запечатанного индекса невозможно
        let (sk_wrong, _) = crate::kem::generate_pair().unwrap();
        assert!(open_index_secret(&arc, Some(&AuraSecret::MlKem(sk_wrong))).is_err());
        assert!(open_index_secret(&arc, None).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Раунд 58 (50): uid архива — запись/чтение, переживает append
    /// (секция переносится) и не ломает извлечение.
    #[test]
    fn archive_uid_survives_append_and_extract() {
        let d = std::env::temp_dir().join(format!("aura_uid_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let src = d.join("data.bin");
        std::fs::write(&src, b"hello aura archive uid").unwrap();
        let arc = d.join("a.aura");
        compress_aura(std::slice::from_ref(&src), &arc, 6).unwrap();
        assert!(read_archive_uid(&arc).is_none(), "свежий архив без uid");

        let uid: [u8; 16] = {
            let mut b = [0u8; 16];
            getrandom::getrandom(&mut b).unwrap();
            b
        };
        set_archive_uid(&arc, uid, None).expect("запись uid");
        assert_eq!(
            read_archive_uid(&arc).as_deref(),
            Some(crate::vault::hex_bytes(&uid).as_str())
        );

        // append: секция переносится, uid сохраняется
        let extra = d.join("extra.txt");
        std::fs::write(&extra, b"more").unwrap();
        append_aura(&arc, &[extra], 6, None).unwrap();
        assert_eq!(
            read_archive_uid(&arc).as_deref(),
            Some(crate::vault::hex_bytes(&uid).as_str())
        );

        // извлечение по-прежнему работает
        let (index, _, _) = open_index(&arc).unwrap();
        let dst = d.join("out");
        std::fs::create_dir_all(&dst).unwrap();
        extract_aura(&arc, &dst, &index, None).unwrap();
        assert_eq!(
            std::fs::read(dst.join("data.bin")).unwrap(),
            b"hello aura archive uid"
        );
        assert_eq!(std::fs::read(dst.join("extra.txt")).unwrap(), b"more");

        // перезапись тем же uid — идемпотентно, чтение не меняется
        set_archive_uid(&arc, uid, None).unwrap();
        assert_eq!(
            read_archive_uid(&arc).as_deref(),
            Some(crate::vault::hex_bytes(&uid).as_str())
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// uid в многотомнике: запись идёт в хвост ПОСЛЕДНЕГО тома с глобальным
    /// смещением футера; чтение с любого тома находит uid, индекс и
    /// извлечение остаются рабочими (регрессия append-записи uid).
    #[test]
    fn archive_uid_in_volume_set() {
        let d = std::env::temp_dir().join(format!("aura_uid_vol_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let src = d.join("data.bin");
        // Несжимаемые данные (xorshift): моноархив заведомо больше тома.
        let payload: Vec<u8> = {
            let mut s: u32 = 0x2545_F491;
            (0..200_000)
                .map(|_| {
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    (s >> 24) as u8
                })
                .collect()
        };
        std::fs::write(&src, &payload).unwrap();
        let monolith = d.join("mono.aura");
        compress_aura(std::slice::from_ref(&src), &monolith, 6).unwrap();

        // Нарезать на тома по 16 КиБ — футер точно не в первом томе.
        let vols = crate::volumes::split_aura(&monolith, &d.join("vol"), 16 * 1024).unwrap();
        assert!(vols.len() >= 2, "нужно минимум два тома: {}", vols.len());
        let last = vols.last().unwrap().0.clone();
        let first = vols.first().unwrap().0.clone();

        let uid: [u8; 16] = {
            let mut b = [0u8; 16];
            for (i, x) in b.iter_mut().enumerate() {
                *x = 0xA0 + i as u8;
            }
            b
        };
        set_archive_uid(&last, uid, None).expect("запись uid в многотомник");
        let expect = crate::vault::hex_bytes(&uid);
        assert_eq!(read_archive_uid(&last).as_deref(), Some(expect.as_str()));
        assert_eq!(read_archive_uid(&first).as_deref(), Some(expect.as_str()));

        // Индекс открывается и данные извлекаются через тома как раньше.
        let (index, _, _) = open_index(&first).unwrap();
        let dst = d.join("out");
        std::fs::create_dir_all(&dst).unwrap();
        extract_aura(&first, &dst, &index, None).unwrap();
        assert_eq!(std::fs::read(dst.join("data.bin")).unwrap(), payload);

        // Повторная запись тем же uid — идемпотентна.
        set_archive_uid(&first, uid, None).unwrap();
        assert_eq!(read_archive_uid(&first).as_deref(), Some(expect.as_str()));
        let _ = std::fs::remove_dir_all(&d);
    }
}
