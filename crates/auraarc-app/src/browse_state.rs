//! Логика и состояние вида «Обзора» архива: фильтр/сортировка/поиск
//! записей, история навигации и кэш видимого списка. Без GPUI —
//! покрывается юнит-тестами в `state.rs` (модуль browse_tests).
//! `AuraApp` держит единственный экземпляр `BrowseState` и обращается
//! к нему как `self.browse.*`.

use auraarc_core::archives::ArchiveEntry;
use gpui::UniformListScrollHandle;
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Filter {
    #[default]
    All,
    Dirs,
    Docs,
    Media,
    Archives,
}

/// Колонка сортировки списка записей.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SortKey {
    #[default]
    Name,
    Size,
    Packed,
    Date,
}

/// История навигации «Обзора»: `stack[pos]` — всегда текущая папка
/// (стандартная модель back/forward; прежняя хранила только «стопку
/// назад» без forward и с дублями после «назад → новый переход»).
#[derive(Debug, Default)]
pub struct NavHistory {
    stack: Vec<String>,
    pos: usize,
}

impl NavHistory {
    pub fn reset(&mut self, root: String) {
        self.stack.clear();
        self.stack.push(root);
        self.pos = 0;
    }

    pub fn current(&self) -> &str {
        self.stack.get(self.pos).map(|s| s.as_str()).unwrap_or("")
    }

    pub fn can_back(&self) -> bool {
        self.pos > 0
    }

    pub fn can_forward(&self) -> bool {
        self.pos + 1 < self.stack.len()
    }

    /// Перейти в новую папку (обрезает «будущее» истории).
    pub fn navigate(&mut self, folder: String) {
        if folder == self.current() {
            return;
        }
        self.stack.truncate(self.pos + 1);
        self.stack.push(folder);
        self.pos += 1;
    }

    pub fn back(&mut self) -> Option<String> {
        if !self.can_back() {
            return None;
        }
        self.pos -= 1;
        Some(self.stack.get(self.pos).cloned().unwrap_or_default())
    }

    pub fn forward(&mut self) -> Option<String> {
        if !self.can_forward() {
            return None;
        }
        self.pos += 1;
        Some(self.stack.get(self.pos).cloned().unwrap_or_default())
    }
}

/// Чистый расчёт видимого списка «Обзора» и счётчиков категорий одним
/// проходом. Вызывается только при смене входных данных (результат
/// кэшируется в `AuraApp::recompute_browse_view`), а не на каждый рендер.
/// Порядок счётчиков: [Все, Папки, Документы, Медиа, Архивы].
pub fn compute_browse_view(
    entries: &[ArchiveEntry],
    cur_folder: &str,
    filter: Filter,
    search: &str,
    global_search: bool,
    sort_key: SortKey,
    sort_asc: bool,
) -> (Vec<u32>, [usize; 5]) {
    let mut counts = [0usize; 5];
    for e in entries {
        counts[0] += 1;
        if e.is_dir {
            counts[1] += 1;
        } else if auraarc_ui::fmt::is_doc(&e.path) {
            counts[2] += 1;
        } else if auraarc_ui::fmt::is_media(&e.path) {
            counts[3] += 1;
        } else if auraarc_ui::fmt::is_archive(&e.path) {
            counts[4] += 1;
        }
    }
    let search_lc = search.to_lowercase();
    let search_active = !search_lc.is_empty();
    // Область просмотра: фильтр категории — ВСЕГДА по всему архиву
    // (счётчики сайдбара глобальны, и список обязан им соответствовать);
    // поиск — по всему архиву в глобальном режиме, иначе только прямые
    // дети текущей папки; без фильтра и поиска — обычная текущая папка.
    let global_scope = filter != Filter::All || (global_search && search_active);
    let folder_filter = !global_scope;
    let need_lower = search_active || sort_key == SortKey::Name;
    let mut items: Vec<(&ArchiveEntry, String)> = Vec::new();
    for e in entries {
        if folder_filter && !auraarc_core::archives::entry_in_folder(&e.path, cur_folder) {
            continue;
        }
        let category_ok = match filter {
            Filter::All => true,
            Filter::Dirs => e.is_dir,
            Filter::Docs => !e.is_dir && auraarc_ui::fmt::is_doc(&e.path),
            Filter::Media => !e.is_dir && auraarc_ui::fmt::is_media(&e.path),
            Filter::Archives => !e.is_dir && auraarc_ui::fmt::is_archive(&e.path),
        };
        if !category_ok {
            continue;
        }
        let lowered = if need_lower {
            e.path.to_lowercase()
        } else {
            String::new()
        };
        if search_active && !lowered.contains(&search_lc) {
            continue;
        }
        items.push((e, lowered));
    }
    items.sort_by(|(a, a_low), (b, b_low)| {
        match (a.is_dir, b.is_dir) {
            (true, false) => return std::cmp::Ordering::Less,
            (false, true) => return std::cmp::Ordering::Greater,
            _ => {}
        }
        let ord = match sort_key {
            SortKey::Name => a_low.cmp(b_low),
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Packed => a.packed.cmp(&b.packed),
            SortKey::Date => a.mtime_ft.cmp(&b.mtime_ft),
        };
        if sort_asc {
            ord
        } else {
            ord.reverse()
        }
    });
    (items.into_iter().map(|(e, _)| e.index).collect(), counts)
}

/// Состояние вида и навигации «Обзора»: текущая папка и история, фильтр,
/// сортировка, поиск, выделение/курсор/якорь, кэш видимого списка и
/// счётчиков, поколение и флаг фонового чтения списка. Записи архива
/// (`entries`), путь архива и виджеты ввода остаются на `AuraApp` —
/// они нужны не только «Обзору» (извлечение, drag-out, превью).
/// Инвариант: `nav.current() == cur_folder`.
#[derive(Debug, Default)]
pub struct BrowseState {
    pub cur_folder: String,
    pub nav: NavHistory,
    pub filter: Filter,
    pub sort_key: SortKey,
    /// true — по возрастанию (папки всегда первыми).
    pub sort_asc: bool,
    pub search_text: String,
    /// Поиск по всему архиву (иначе — только текущая папка).
    pub search_global: bool,
    pub selected: HashSet<u32>,
    /// Курсор клавиатурной навигации (позиция в видимом списке).
    pub cursor: Option<usize>,
    /// Якорь Shift-выделения (позиция в видимом списке).
    pub anchor: Option<usize>,
    /// Кэш видимого списка (индексы): пересчёт только в
    /// `AuraApp::recompute_browse_view` при смене входных данных.
    pub cached_visible: Vec<u32>,
    /// Счётчики [Все, Папки, Документы, Медиа, Архивы] по всему архиву.
    pub cached_counts: [usize; 5],
    /// Поколение листинга: устаревшие фоновые чтения не применяются.
    pub gen: u64,
    /// Идёт фоновое чтение списка открытого архива.
    pub loading: bool,
    /// Ручка скролла uniform_list: клавиатурный курсор дотягивает
    /// видимую область до своей строки (scroll_to_item).
    pub rows_scroll: UniformListScrollHandle,
}
