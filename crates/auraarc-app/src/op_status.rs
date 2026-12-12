//! Честный статус операции для всех представлений прогресса.
//!
//! Отдельное окно, оверлей главного окна, строка состояния и Win32-окно
//! раньше каждый считали состояние сам из этапа ядра и «сырых» байтов: это
//! давало ложные проценты (100% ещё во время записи контейнера) и не давало
//! понять, что операция вообще жива. Здесь — один чистый расчёт:
//!
//! * [`OperationStatus::evaluate`] превращает снимок прогресса и время
//!   последнего события в фазу ([`OpPhase`]), подпись, режим шкал
//!   ([`BarMode`]) и текст активности («Прошло 0:12» / «Работает… · 0:12»);
//! * [`pulse_span`] двигает «скачок»-полосу, пока операция активна, и
//!   замирает после завершения;
//! * подписи и байты строятся только из того, что сообщило ядро —
//!   неизвестные байты не превращаются в выдуманные проценты.

use auraarc_ui::fmt_size;
use std::time::Duration;

// Этапы, которые присылает ядро (aura.rs, volumes.rs, ops.rs).
pub(crate) const STAGE_PACKING: &str = "Упаковка";
pub(crate) const STAGE_AURA_INDEX: &str = "Сборка индекса";
pub(crate) const STAGE_AURA_SAVE: &str = "Сохранение архива";
pub(crate) const STAGE_AURA_SYNC: &str = "Синхронизация с диском";
pub(crate) const STAGE_AURA_FINALIZE: &str = "Завершение";
pub(crate) const STAGE_AURA_LINK: &str = "Привязка архива";
pub(crate) const STAGE_VOLUMES: &str = "Сохранение томов";
pub(crate) const STAGE_VOLUME_COMMIT: &str = "Замена томов";

/// Время без событий, после которого операция показывается как «Работает…»
/// с пульсом: ядро молчит в долгих фазах (сжатие чанков, сброс на диск), и
/// замерший экран иначе выглядит как зависание.
pub(crate) const QUIET_AFTER: Duration = Duration::from_millis(700);

/// Период перерисовки живого статуса — 5 Гц: достаточно для «Прошло» и
/// пульса, но без перерисовки в 60 Гц.
pub(crate) const TICK_PERIOD: Duration = Duration::from_millis(200);

/// Честная фаза операции.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpPhase {
    /// Событий ещё не было — операция стартует.
    Starting,
    /// Обход источников, проверки, иной этап ядра.
    Preparing,
    /// Чтение и сжатие записей.
    Packing,
    /// Запись уже прочитанного в контейнер (индекс, футер, трейлер).
    Writing,
    /// Сброс буферов на диск (FlushFileBuffers) — может быть долго.
    Syncing,
    /// Нарезка многотомного архива.
    Splitting,
    /// Атомарная замена готового файла/набора томов.
    Committing,
    /// Запись привязки uid в футер архива.
    Linking,
    /// Отмена запрошена, ждём остановки ядра.
    Cancelling,
    /// Операция завершена (успех ли ошибка — подпись даёт вызывающий).
    Done,
}

/// Совет пользователю для текущей фазы.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpHint {
    None,
    /// Лучше не закрывать окно приложения: файл заменяется.
    KeepAppOpen,
}

/// Режим шкалы прогресса.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum BarMode {
    /// «Скачок»-полоса: точной доли нет — показываем только активность.
    Indeterminate,
    /// Точная доля 0..=100.
    Fill(f32),
}

/// Данные для оценки статуса: снимок прогресса и время.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StatusInput<'a> {
    /// Этап, который отдал ядро («Упаковка», «Сохранение архива»…).
    pub stage: &'a str,
    /// Имя текущей записи (для подписей).
    pub file: &'a str,
    /// Байты, обработанные внутри текущей записи (если ядро сообщает).
    pub file_bytes_done: u64,
    /// Полный размер текущей записи, если известен.
    pub file_size: Option<u64>,
    /// Текущая запись завершена (её размер уже входит в bytes_done).
    pub file_done: bool,
    /// Завершённых записей.
    pub entries_done: u64,
    /// Всего записей, если известно.
    pub entries_total: u64,
    /// Суммарный объём завершённых записей.
    pub bytes_done: u64,
    /// Общий вход, если известен заранее.
    pub bytes_total: u64,
    /// Вся операция завершена.
    pub done: bool,
    /// Отмена запрошена.
    pub cancelling: bool,
    /// Операция на паузе.
    pub paused: bool,
    /// Время с последнего события прогресса.
    pub quiet: Duration,
}

/// Вычисленный статус: готовые подписи и режимы шкал для любого UI.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OperationStatus {
    pub phase: OpPhase,
    /// Что именно происходит: «Упаковка», «Запись архива», «Сброс на диск»…
    pub headline: String,
    pub overall: BarMode,
    /// Подробная шкала текущей записи, если она честно измерима.
    pub detail: Option<BarMode>,
    /// Подпись подробной шкалы: «Текущий файл», «Запись архива»…
    pub detail_caption: String,
    /// Уже известные байты/проценты для общей шкалы.
    pub overall_label: String,
    /// Уже известные байты/проценты для подробной шкалы.
    pub detail_label: String,
    /// Ядро давно молчит при активной операции — нужен пульс, а не проценты.
    pub quiet: bool,
    /// Операция на паузе: часы и пульс стоят.
    pub paused: bool,
    /// Совет по закрытию приложения.
    pub hint: OpHint,
}

impl OperationStatus {
    /// Определить статус из этапа ядра и известного прогресса.
    pub(crate) fn evaluate(input: &StatusInput<'_>) -> Self {
        let phase = classify(input);
        // На паузе часы не идут — пульс и «Работает…» тоже замирают.
        let quiet = phase.is_active() && !input.paused && input.quiet >= QUIET_AFTER;
        let overall = overall_bar(input, phase);
        let (detail, detail_caption) = detail_bar(input, phase);
        Self {
            phase,
            headline: headline(input, phase),
            overall,
            detail,
            detail_caption: detail_caption.to_string(),
            overall_label: overall_label(input, phase, &overall),
            detail_label: detail_label(input, phase, detail, quiet),
            quiet,
            paused: input.paused && phase.is_active(),
            hint: hint(phase),
        }
    }

    /// Текст активности: «Прошло 0:12», «Работает… · 0:12», «За 0:12».
    pub(crate) fn activity_text(&self, elapsed: Duration) -> String {
        let secs = elapsed.as_secs();
        if self.phase == OpPhase::Done {
            return format!("За {}", fmt_clock(secs));
        }
        if self.paused {
            return format!("Пауза · {}", fmt_clock(secs));
        }
        if self.quiet {
            return format!("Работает… · {}", fmt_clock(secs));
        }
        format!("Прошло {}", fmt_clock(secs))
    }
}

impl OpPhase {
    /// Операция ещё идёт и ждёт событий — на этом держится пульс.
    pub(crate) fn is_active(self) -> bool {
        !matches!(self, OpPhase::Done | OpPhase::Cancelling)
    }
}

/// Классификация: этап ядра важнее отметки о записи — байты записи
/// растут и в «Запись архива», хотя запись уже не сжимается.
pub(crate) fn classify(input: &StatusInput<'_>) -> OpPhase {
    if input.done {
        return OpPhase::Done;
    }
    if input.cancelling {
        return OpPhase::Cancelling;
    }
    match input.stage {
        STAGE_AURA_INDEX => OpPhase::Preparing,
        STAGE_AURA_SAVE => OpPhase::Writing,
        STAGE_AURA_SYNC => OpPhase::Syncing,
        STAGE_AURA_FINALIZE | STAGE_VOLUME_COMMIT => OpPhase::Committing,
        STAGE_AURA_LINK => OpPhase::Linking,
        STAGE_VOLUMES => OpPhase::Splitting,
        STAGE_PACKING => OpPhase::Packing,
        "" => OpPhase::Starting,
        _ => OpPhase::Preparing,
    }
}

/// Текущая запись прочитана до конца, но ещё не завершена (ядро сжимает
/// накопленные чанки в пуле): показывать 99–100% здесь было бы ложью.
pub(crate) fn read_to_end(input: &StatusInput<'_>) -> bool {
    if input.done || input.file_done {
        return false;
    }
    match input.file_size {
        Some(size) if size > 0 => input.file_bytes_done >= size,
        _ => false,
    }
}

fn overall_bar(input: &StatusInput<'_>, phase: OpPhase) -> BarMode {
    // Индекс и футер собираются после чтения входа: байтовый процент дошёл
    // бы до 99 и застыл. Честной доли записи здесь нет — только пульс.
    if phase == OpPhase::Preparing && input.stage == STAGE_AURA_INDEX {
        return BarMode::Indeterminate;
    }
    match phase {
        // Ошибка/отмена — это не успешные 100%. Итоговую подпись уже
        // положил вызывающий в `stage` ("Ошибка: …", "Отменено").
        OpPhase::Done if final_failure(input.stage) => BarMode::Indeterminate,
        OpPhase::Done => BarMode::Fill(100.0),
        OpPhase::Cancelling | OpPhase::Starting => BarMode::Indeterminate,
        // Финальные фазы и нарезка не имеют честной доли от входа.
        OpPhase::Writing | OpPhase::Syncing | OpPhase::Splitting | OpPhase::Committing => {
            BarMode::Indeterminate
        }
        // Привязка uid — последняя запись в уже готовый архив; держать
        // застывшие 100% здесь нельзя.
        OpPhase::Linking => BarMode::Indeterminate,
        OpPhase::Preparing | OpPhase::Packing => {
            if let Some(percent) = bytes_percent(input) {
                // 100% зарезервировано до завершения операции: контейнер,
                // футер и сброс на диск ещё впереди.
                BarMode::Fill(percent.min(99.0))
            } else if let Some(percent) = entries_percent(input) {
                BarMode::Fill(percent.min(99.0))
            } else {
                BarMode::Indeterminate
            }
        }
    }
}

fn detail_bar(input: &StatusInput<'_>, phase: OpPhase) -> (Option<BarMode>, &'static str) {
    match phase {
        // Финальные фазы описывает общая шкала: вторая полоса дублировала бы
        // заголовок, а честной доли у них всё равно нет.
        OpPhase::Writing | OpPhase::Syncing | OpPhase::Splitting => (None, ""),
        OpPhase::Committing | OpPhase::Linking => (None, ""),
        OpPhase::Done | OpPhase::Cancelling | OpPhase::Starting => (None, ""),
        OpPhase::Preparing => {
            // Распаковка и прочие этапы с известным размером записи.
            if input.file_done || input.file.is_empty() {
                (None, "")
            } else if let Some(percent) = file_percent(input) {
                (Some(BarMode::Fill(percent)), "Текущий файл")
            } else {
                (None, "")
            }
        }
        OpPhase::Packing => {
            if input.file_done || input.file.is_empty() {
                (None, "")
            } else if read_to_end(input) {
                // Прочитано всё: шкала записи заполнена, но работа идёт —
                // «Сжатие…» с пульсом вместо замерших 100%.
                (Some(BarMode::Indeterminate), "Текущий файл")
            } else if let Some(percent) = file_percent(input) {
                (Some(BarMode::Fill(percent)), "Текущий файл")
            } else {
                (None, "")
            }
        }
    }
}

fn bytes_percent(input: &StatusInput<'_>) -> Option<f32> {
    if input.bytes_total == 0 {
        return None;
    }
    let partial = if input.file_done {
        0
    } else {
        input.file_bytes_done
    };
    let done = input
        .bytes_done
        .saturating_add(partial)
        .min(input.bytes_total);
    Some((done as f64 * 100.0 / input.bytes_total as f64) as f32)
}

fn entries_percent(input: &StatusInput<'_>) -> Option<f32> {
    if input.entries_total == 0 {
        return None;
    }
    let done = input.entries_done.min(input.entries_total);
    Some((done as f64 * 100.0 / input.entries_total as f64) as f32)
}

fn file_percent(input: &StatusInput<'_>) -> Option<f32> {
    let size = input.file_size.filter(|size| *size > 0)?;
    Some((input.file_bytes_done.min(size) as f64 * 100.0 / size as f64) as f32)
}

fn headline(input: &StatusInput<'_>, phase: OpPhase) -> String {
    if input.paused && phase.is_active() {
        return "Пауза".to_string();
    }
    match phase {
        OpPhase::Starting => "Подготовка…".to_string(),
        OpPhase::Preparing => input.stage.to_string(),
        OpPhase::Packing => {
            if read_to_end(input) {
                "Сжатие…".to_string()
            } else {
                "Упаковка".to_string()
            }
        }
        OpPhase::Writing => "Запись архива".to_string(),
        OpPhase::Syncing => "Сброс на диск".to_string(),
        OpPhase::Splitting => "Сохранение томов".to_string(),
        OpPhase::Committing => "Завершение".to_string(),
        OpPhase::Linking => "Привязка архива".to_string(),
        OpPhase::Cancelling => "Отмена…".to_string(),
        OpPhase::Done if final_failure(input.stage) => input.stage.to_string(),
        OpPhase::Done => "Готово".to_string(),
    }
}

/// Итог операции, который нельзя рисовать как успешные 100%.
fn final_failure(stage: &str) -> bool {
    stage.starts_with("Ошибка") || stage.starts_with("Отмен")
}

fn overall_label(input: &StatusInput<'_>, phase: OpPhase, overall: &BarMode) -> String {
    match (phase, overall) {
        (OpPhase::Writing, _) => format!("Записано {}", fmt_size(input.file_bytes_done)),
        (OpPhase::Syncing, _) => "Сброс буферов на диск".to_string(),
        (OpPhase::Splitting, _) => format!("Нарезка {}", fmt_size(input.file_bytes_done)),
        (OpPhase::Committing, _) if input.stage == STAGE_VOLUME_COMMIT => {
            "Замена томов".to_string()
        }
        (OpPhase::Committing, _) => "Замена файла".to_string(),
        (OpPhase::Linking, _) => "Привязка uid".to_string(),
        (OpPhase::Preparing, _) if input.stage == STAGE_AURA_INDEX => "Футер и индекс".to_string(),
        (OpPhase::Done, BarMode::Fill(_)) => "100%".to_string(),
        (OpPhase::Done, BarMode::Indeterminate) => String::new(),
        (_, BarMode::Fill(percent)) => format!("{}%", percent.round() as u32),
        _ => String::new(),
    }
}

fn detail_label(
    input: &StatusInput<'_>,
    phase: OpPhase,
    detail: Option<BarMode>,
    quiet: bool,
) -> String {
    let Some(detail) = detail else {
        return String::new();
    };
    if quiet {
        return String::new();
    }
    match (phase, detail) {
        (OpPhase::Packing, BarMode::Fill(_)) => match input.file_size {
            Some(size) => format!(
                "{} / {}",
                fmt_size(input.file_bytes_done.min(size)),
                fmt_size(size)
            ),
            None => String::new(),
        },
        (OpPhase::Packing, BarMode::Indeterminate) => "Сжатие…".to_string(),
        (_, BarMode::Fill(percent)) => format!("{}%", percent.round() as u32),
        _ => String::new(),
    }
}

fn hint(phase: OpPhase) -> OpHint {
    match phase {
        OpPhase::Syncing | OpPhase::Committing | OpPhase::Linking => OpHint::KeepAppOpen,
        _ => OpHint::None,
    }
}

/// Часы мм:сс (или ч:мм:сс) без пауз.
pub(crate) fn fmt_clock(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

/// Начало и конец «скачка» indeterminate-полосы в процентах 0..=100.
/// Ход пинг-понгом: полоса всегда видна на дорожке и не «мигает» пустотой
/// на краях, а плавно возвращается назад.
pub(crate) fn pulse_span(phase: f32, period: f32) -> (f32, f32) {
    const SPAN: f32 = 40.0;
    let period = period.max(0.001);
    let local = (phase.rem_euclid(period) / period).clamp(0.0, 1.0);
    let travel = if local < 0.5 {
        local * 2.0
    } else {
        (1.0 - local) * 2.0
    };
    let start = travel * (100.0 - SPAN);
    (start, start + SPAN)
}

/// Позиция бегущего курсора (0..=100) для «пульса активности».
pub(crate) fn progress_emblem_offset(phase: f32, period: f32) -> f32 {
    let period = period.max(0.001);
    (phase.rem_euclid(period) / period) * 100.0
}

/// Что делает периодический тик UI (100–200 мс, один на приложение).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TickAction {
    /// Операция завершена/отменяется — лишних перерисовок нет.
    Idle,
    /// Живой статус: пульс и «Прошло» должны двигаться.
    Repaint,
}

/// Пока операция активна, тик обязан перерисовывать её представление даже без
/// событий ядра; после завершения — нет (иначе окно «дёргается» и тратит CPU).
pub(crate) fn tick_action(status: &OperationStatus) -> TickAction {
    if status.phase.is_active() && !status.paused {
        TickAction::Repaint
    } else {
        TickAction::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(stage: &'static str) -> StatusInput<'static> {
        StatusInput {
            stage,
            file: "src.bin",
            file_bytes_done: 0,
            file_size: None,
            file_done: false,
            entries_done: 0,
            entries_total: 0,
            bytes_done: 0,
            bytes_total: 0,
            done: false,
            cancelling: false,
            paused: false,
            quiet: Duration::from_millis(50),
        }
    }

    #[test]
    fn index_build_is_named_without_a_fake_percent() {
        let mut state = input(STAGE_AURA_INDEX);
        state.file = "archive.aura";
        state.bytes_done = 900;
        state.bytes_total = 1000;
        state.entries_done = 3;
        state.entries_total = 3;
        let status = OperationStatus::evaluate(&state);
        assert_eq!(status.phase, OpPhase::Preparing);
        assert_eq!(status.headline, "Сборка индекса");
        // Вход прочитан на 100%, но запись индекса ещё идёт — не 99%.
        assert_eq!(status.overall, BarMode::Indeterminate);
        assert_eq!(status.overall_label, "Футер и индекс");
        assert_eq!(status.detail, None);
    }

    #[test]
    fn archive_writing_is_indeterminate_not_hundred_percent() {
        let mut state = input(STAGE_AURA_SAVE);
        state.file_bytes_done = 512 * 1024 * 1024;
        state.bytes_total = 1024 * 1024 * 1024;
        state.bytes_done = state.bytes_total;
        let status = OperationStatus::evaluate(&state);
        assert_eq!(status.phase, OpPhase::Writing);
        assert_eq!(status.overall, BarMode::Indeterminate);
        assert_eq!(status.headline, "Запись архива");
        assert!(status.overall_label.starts_with("Записано"));
        assert!(!status.overall_label.contains('%'));
    }

    #[test]
    fn sync_is_explained_as_disk_flush() {
        let status = OperationStatus::evaluate(&input(STAGE_AURA_SYNC));
        assert_eq!(status.phase, OpPhase::Syncing);
        assert_eq!(status.headline, "Сброс на диск");
        // Подпись живёт на общей шкале: «Сброс буферов на диск».
        assert_eq!(status.detail, None);
        assert_eq!(status.hint, OpHint::KeepAppOpen);
    }

    #[test]
    fn extraction_keeps_a_per_file_bar() {
        let mut state = input("Извлечение");
        state.file = "Game.ucas";
        state.file_bytes_done = 25;
        state.file_size = Some(100);
        let status = OperationStatus::evaluate(&state);
        assert_eq!(status.phase, OpPhase::Preparing);
        assert_eq!(status.headline, "Извлечение");
        assert_eq!(status.detail, Some(BarMode::Fill(25.0)));
        assert_eq!(status.detail_caption, "Текущий файл");
    }

    #[test]
    fn read_to_end_before_done_is_compressing() {
        let mut state = input(STAGE_PACKING);
        state.file_bytes_done = 100 * 1024 * 1024;
        state.file_size = Some(100 * 1024 * 1024);
        state.quiet = Duration::from_millis(300);
        let status = OperationStatus::evaluate(&state);
        assert_eq!(status.phase, OpPhase::Packing);
        assert_eq!(status.headline, "Сжатие…");
        assert_eq!(status.detail, Some(BarMode::Indeterminate));
        assert_eq!(status.detail_label, "Сжатие…");
    }

    #[test]
    fn hot_packing_keeps_bytes_percent_and_caps_below_hundred() {
        let mut state = input(STAGE_PACKING);
        state.file_bytes_done = 50;
        state.file_size = Some(100);
        state.bytes_total = 10_000;
        state.bytes_done = 10_000;
        state.quiet = Duration::from_millis(100);
        let status = OperationStatus::evaluate(&state);
        assert_eq!(status.phase, OpPhase::Packing);
        assert_eq!(status.headline, "Упаковка");
        assert_eq!(status.detail, Some(BarMode::Fill(50.0)));
        assert_eq!(status.detail_caption, "Текущий файл");
        assert_eq!(status.overall, BarMode::Fill(99.0));
    }

    #[test]
    fn silently_working_core_is_marked_quiet_without_percents() {
        let mut state = input(STAGE_AURA_SYNC);
        state.quiet = QUIET_AFTER;
        let status = OperationStatus::evaluate(&state);
        assert!(status.quiet);
        assert!(status
            .activity_text(Duration::from_secs(12))
            .starts_with("Работает…"));
        assert!(status.overall_label.contains("диск"));
        assert!(status.detail_label.is_empty());
    }

    #[test]
    fn done_is_complete_and_no_longer_active() {
        let mut state = input(STAGE_PACKING);
        state.done = true;
        state.quiet = Duration::from_secs(60);
        let status = OperationStatus::evaluate(&state);
        assert_eq!(status.phase, OpPhase::Done);
        assert!(!status.quiet);
        assert_eq!(status.overall, BarMode::Fill(100.0));
        assert_eq!(status.overall_label, "100%");
        assert_eq!(status.activity_text(Duration::from_secs(5)), "За 0:05");
        assert!(!status.phase.is_active());
    }

    #[test]
    fn failed_or_cancelled_final_state_is_not_a_hundred_percent() {
        let mut failed = input(STAGE_AURA_SAVE);
        failed.done = true;
        failed.stage = "Ошибка: нет места на диске";
        let status = OperationStatus::evaluate(&failed);
        assert_eq!(status.phase, OpPhase::Done);
        assert_eq!(status.headline, "Ошибка: нет места на диске");
        assert_eq!(status.overall, BarMode::Indeterminate);
        assert_eq!(status.overall_label, "");

        let mut cancelled = input(STAGE_PACKING);
        cancelled.done = true;
        cancelled.stage = "Отменено";
        let status = OperationStatus::evaluate(&cancelled);
        assert_eq!(status.headline, "Отменено");
        assert_eq!(status.overall, BarMode::Indeterminate);
        assert_eq!(status.overall_label, "");
    }

    #[test]
    fn cancelling_overrides_phase_and_stops_the_pulse() {
        let mut state = input(STAGE_AURA_SAVE);
        state.cancelling = true;
        state.quiet = Duration::from_secs(30);
        let status = OperationStatus::evaluate(&state);
        assert_eq!(status.phase, OpPhase::Cancelling);
        assert_eq!(status.overall, BarMode::Indeterminate);
        assert!(!status.quiet);
    }

    #[test]
    fn final_stages_are_named() {
        let commit = OperationStatus::evaluate(&input(STAGE_AURA_FINALIZE));
        assert_eq!(commit.phase, OpPhase::Committing);
        assert_eq!(commit.headline, "Завершение");
        assert_eq!(
            OperationStatus::evaluate(&input(STAGE_AURA_LINK)).phase,
            OpPhase::Linking
        );
        assert_eq!(
            OperationStatus::evaluate(&input(STAGE_VOLUMES)).phase,
            OpPhase::Splitting
        );
        assert_eq!(
            OperationStatus::evaluate(&input(STAGE_VOLUME_COMMIT)).phase,
            OpPhase::Committing
        );
        assert_eq!(
            OperationStatus::evaluate(&input("Извлечение")).phase,
            OpPhase::Preparing
        );
        assert_eq!(
            OperationStatus::evaluate(&input("")).phase,
            OpPhase::Starting
        );
    }

    #[test]
    fn volume_split_uses_known_bytes_only() {
        let mut state = input(STAGE_VOLUMES);
        state.file_bytes_done = 3 * 1024 * 1024 * 1024;
        state.file_size = Some(8 * 1024 * 1024 * 1024);
        let status = OperationStatus::evaluate(&state);
        assert_eq!(status.overall, BarMode::Indeterminate);
        assert!(
            status.overall_label.starts_with("Нарезка"),
            "{}",
            status.overall_label
        );
    }

    #[test]
    fn pulse_span_stays_inside_track_and_cycles() {
        let mut seen_early = false;
        let mut seen_late = false;
        for step in 0..200 {
            let phase = step as f32 * 0.037;
            let (start, end) = pulse_span(phase, 1.4);
            assert!((0.0..100.0).contains(&start), "{start}");
            assert!((end - start - 40.0).abs() < 0.01, "{start}..{end}");
            assert!(end <= 100.0, "{end}");
            seen_early |= start < 30.0;
            seen_late |= start > 50.0;
        }
        assert!(seen_early && seen_late);
    }

    #[test]
    fn paused_operation_freezes_the_pulse_and_clock_label() {
        let mut state = input(STAGE_AURA_SAVE);
        state.paused = true;
        state.quiet = Duration::from_secs(30);
        let status = OperationStatus::evaluate(&state);
        assert!(status.paused);
        assert!(!status.quiet);
        assert_eq!(status.headline, "Пауза");
        assert!(status
            .activity_text(Duration::from_secs(9))
            .starts_with("Пауза"));
        assert_eq!(tick_action(&status), TickAction::Idle);
    }

    #[test]
    fn ticks_repaint_only_while_the_operation_is_active() {
        let active = OperationStatus::evaluate(&input(STAGE_AURA_SYNC));
        assert_eq!(tick_action(&active), TickAction::Repaint);

        let mut finished = input(STAGE_PACKING);
        finished.done = true;
        assert_eq!(
            tick_action(&OperationStatus::evaluate(&finished)),
            TickAction::Idle
        );

        let mut cancelling = input(STAGE_AURA_SAVE);
        cancelling.cancelling = true;
        assert_eq!(
            tick_action(&OperationStatus::evaluate(&cancelling)),
            TickAction::Idle
        );
    }

    #[test]
    fn clock_formatting_is_stable() {
        assert_eq!(fmt_clock(5), "0:05");
        assert_eq!(fmt_clock(75), "1:15");
        assert_eq!(fmt_clock(3725), "1:02:05");
    }
}
