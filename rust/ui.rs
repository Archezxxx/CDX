use crate::{
    profiles::{best_other, Limit, Preferences, Profile, Result, Store},
    telemetry::{Monitor, Snapshot},
    unix_now, wide,
};
use std::{
    cell::{Cell, RefCell},
    mem,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*},
    System::{LibraryLoader::GetModuleHandleW, Registry::*, Threading::CreateMutexW},
    UI::{
        Controls::*,
        Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, SetFocus},
        Shell::*,
        WindowsAndMessaging::*,
    },
};

mod dialog;
mod paint;
mod widget;

const CLASS: &str = "CDX.Native.Window";
const WORK_DONE: u32 = WM_APP + 1;
const TRAY_EVENT: u32 = WM_APP + 2;
const LAYOUT: u32 = WM_APP + 3;
const REOPEN: u32 = WM_APP + 4;
const TRAY_ID: u32 = 1;
const MAIN_LIST: i32 = 101;
const WIDGET_LIST: i32 = 102;
const REFRESH: i32 = 103;
const CONNECT: i32 = 104;
const IMPORT: i32 = 105;
const SWITCH: i32 = 106;
const QUICK: i32 = 107;
const TOGGLE_WIDGET: i32 = 108;
const SETTINGS: i32 = 109;
const OPEN: i32 = 110;
const QUIT: i32 = 111;
const MIN: i32 = 112;
const MAX: i32 = 113;
const CLOSE: i32 = 114;
const WIDGET_CLOSE: i32 = 115;
const RENAME: i32 = 122;
const REMOVE: i32 = 123;
const REAUTH: i32 = 124;
const APPLY_NAME: i32 = 125;
const CANCEL: i32 = 126;
const LOGO: i32 = 128;
const WIDGET_EDIT: i32 = 132;
const WIDGET_THEME: i32 = 133;
const WIDGET_LESS: i32 = 134;
const WIDGET_MORE: i32 = 135;
const WIDGET_SYSTEM: i32 = 136;
const WIDGET_ACTIVE: i32 = 137;
const WIDGET_DONE: i32 = 138;
const PROFILE_CHIP: i32 = 131;
const MAIN_ROW_HEIGHT: i32 = 54;
const WIDGET_ROW_HEIGHT: i32 = 64;
const BG: COLORREF = rgb(253, 248, 248);
const INK: COLORREF = rgb(28, 27, 28);
const MUTED: COLORREF = rgb(95, 94, 95);
const LINE: COLORREF = rgb(231, 226, 228);
const WHITE: COLORREF = rgb(255, 255, 255);
const SELECTED: COLORREF = rgb(247, 243, 242);
const AMBER: COLORREF = rgb(120, 53, 15);
const AMBER_BG: COLORREF = rgb(254, 243, 199);
const GREEN: COLORREF = rgb(20, 83, 45);
const GREEN_BG: COLORREF = rgb(220, 252, 231);
const NEUTRAL: COLORREF = rgb(241, 237, 237);
const ICON: &[u8] = include_bytes!("../assets/cdx.ico");

thread_local! { static STATE: RefCell<Option<App>> = const { RefCell::new(None) }; }

enum Next {
    Refreshed { previous_status: Option<String> },
    Rank,
    Connected,
    Switched,
}

#[derive(Clone, Copy)]
enum Refresh {
    Manual,
    Automatic,
    Rank,
}

struct Outcome {
    store: Store,
    result: Result<Next>,
}

struct FontSet {
    small: HFONT,
    body: HFONT,
    title: HFONT,
    heading: HFONT,
    mono: HFONT,
    symbols: HFONT,
    small_symbols: HFONT,
}

impl FontSet {
    unsafe fn new() -> Self {
        unsafe fn font(family: &str, size: i32, weight: i32) -> HFONT {
            CreateFontW(
                -size,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                wide(family).as_ptr(),
            )
        }
        Self {
            small: font("Segoe UI", 12, 400),
            body: font("Segoe UI", 14, 400),
            title: font("Segoe UI", 14, 600),
            heading: font("Segoe UI", 16, 600),
            mono: font("Consolas", 13, 400),
            symbols: font("Segoe MDL2 Assets", 16, 400),
            small_symbols: font("Segoe MDL2 Assets", 11, 400),
        }
    }
}

impl Drop for FontSet {
    fn drop(&mut self) {
        unsafe {
            for f in [
                self.small,
                self.body,
                self.title,
                self.heading,
                self.mono,
                self.symbols,
                self.small_symbols,
            ] {
                DeleteObject(f);
            }
        }
    }
}

struct View {
    wnd: HWND,
    list: HWND,
    buttons: Vec<(i32, HWND)>,
    edit: HWND,
    region: Cell<Option<(i32, i32, bool)>>,
}

#[derive(Clone, Copy)]
struct MainLayout {
    left: i32,
    width: i32,
    list_top: i32,
    list_height: i32,
    action: i32,
    card_bottom: i32,
    compact: bool,
    has_profiles: bool,
}

impl MainLayout {
    fn new(w: i32, h: i32, warning: bool, count: usize) -> Self {
        let width = (w - 34).min(746);
        let list_top = if warning { 203 } else { 161 };
        let compact = h < list_top + 254 + MAIN_ROW_HEIGHT * count.clamp(1, 2) as i32;
        let footer = if compact { 205 } else { 232 };
        let available = (h - list_top - footer - 22).max(MAIN_ROW_HEIGHT);
        let list_height = if count == 0 {
            38
        } else {
            let rows = (available / MAIN_ROW_HEIGHT) as usize;
            count.min(rows) as i32 * MAIN_ROW_HEIGHT
        };
        let action = list_top + list_height + 7;
        Self {
            left: (w - width) / 2,
            width,
            list_top,
            list_height,
            action,
            card_bottom: action + footer,
            compact,
            has_profiles: count > 0,
        }
    }

    fn tools(self) -> (i32, i32) {
        if self.compact {
            (40, 29)
        } else {
            (43, 31)
        }
    }

    fn menu(self) -> (i32, i32) {
        if self.compact {
            (77, 26)
        } else {
            (84, 31)
        }
    }

    fn exit(self) -> (i32, i32) {
        if self.compact {
            (160, 21)
        } else {
            (182, 25)
        }
    }

    fn profile_chip(w: i32) -> (i32, i32) {
        let (left, right) = (63, w - 134);
        let width = (right - left).clamp(1, 248);
        (
            ((w - width) / 2).clamp(left, (right - width).max(left)),
            width,
        )
    }
}

impl View {
    unsafe fn create(widget: bool, icon: HICON, font: HFONT, demo: bool) -> Result<Self> {
        let mut area = RECT::default();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0);
        let side = 620
            .min(area.right - area.left - 24)
            .min(area.bottom - area.top - 24);
        let (w, h) = if widget { (356, 334) } else { (side, side) };
        let (x, y) = (
            area.right - w - 13,
            if widget {
                area.top + 16
            } else {
                area.bottom - h - 13
            },
        );
        let title = if widget {
            "CDX — Виджет"
        } else {
            window_title(demo)
        };
        let ex = if widget {
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED
        } else {
            WS_EX_APPWINDOW
        };
        let style = WS_POPUP
            | WS_CLIPCHILDREN
            | WS_SYSMENU
            | if widget {
                0
            } else {
                WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX
            };
        let window = CreateWindowExW(
            ex,
            wide(CLASS).as_ptr(),
            wide(title).as_ptr(),
            style,
            x,
            y,
            w,
            h,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if window.is_null() {
            return Err("Не удалось создать окно CDX.".into());
        }
        let policy = 1u32;
        let none = 0xfffffffeu32;
        DwmSetWindowAttribute(window, 2, (&policy as *const u32).cast(), 4);
        DwmSetWindowAttribute(window, 34, (&none as *const u32).cast(), 4);
        SendMessageW(window, WM_SETICON, ICON_BIG as usize, icon as isize);
        SendMessageW(window, WM_SETICON, ICON_SMALL as usize, icon as isize);
        SetWindowPos(
            window,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );

        let list = child(
            window,
            "LISTBOX",
            "",
            if widget { WIDGET_LIST } else { MAIN_LIST },
            (if widget {
                LBS_NOSEL as u32
            } else {
                LBS_NOTIFY as u32 | WS_TABSTOP
            }) | LBS_OWNERDRAWFIXED as u32
                | LBS_HASSTRINGS as u32
                | WS_VSCROLL,
        );
        SendMessageW(list, WM_SETFONT, font as usize, 0);
        SendMessageW(
            list,
            LB_SETITEMHEIGHT,
            0,
            if widget {
                WIDGET_ROW_HEIGHT
            } else {
                MAIN_ROW_HEIGHT
            } as isize,
        );
        let buttons: &[(i32, &str)] = if widget {
            &[
                (WIDGET_CLOSE, "Скрыть виджет"),
                (WIDGET_EDIT, "Настроить виджет"),
                (WIDGET_THEME, "Тема"),
                (WIDGET_LESS, "Уменьшить прозрачность"),
                (WIDGET_MORE, "Увеличить прозрачность"),
                (WIDGET_SYSTEM, "Показатели компьютера"),
                (WIDGET_ACTIVE, "Только активный профиль"),
                (WIDGET_DONE, "Готово"),
                (OPEN, "Открыть CDX"),
                (QUICK, "Быстро переключить"),
            ]
        } else {
            &[
                (MIN, "Свернуть"),
                (MAX, "Развернуть"),
                (CLOSE, "Закрыть окно"),
                (PROFILE_CHIP, "Свернуть в трей"),
                (REFRESH, "Обновить лимиты"),
                (SWITCH, "Войти в Codex"),
                (QUICK, "Быстро переключить"),
                (TOGGLE_WIDGET, "Добавить виджет"),
                (CONNECT, "Подключить через браузер"),
                (IMPORT, "Добавить текущий из Codex"),
                (SETTINGS, "Настройки и уведомления"),
                (QUIT, "Выйти из CDX"),
                (APPLY_NAME, "Сохранить имя"),
                (CANCEL, "Отмена"),
            ]
        };
        let buttons: Vec<_> = buttons
            .iter()
            .map(|&(id, caption)| {
                let button = child(
                    window,
                    "BUTTON",
                    caption,
                    id,
                    BS_OWNERDRAW as u32 | WS_TABSTOP,
                );
                SendMessageW(button, WM_SETFONT, font as usize, 0);
                (id, button)
            })
            .collect();
        let edit = if widget {
            null_mut()
        } else {
            let edit = child(
                window,
                "EDIT",
                "",
                LOGO,
                WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            );
            SendMessageW(edit, WM_SETFONT, font as usize, 0);
            SendMessageW(edit, EM_SETLIMITTEXT, 60, 0);
            edit
        };
        Ok(Self {
            wnd: window,
            list,
            buttons,
            edit,
            region: Cell::new(None),
        })
    }

    fn button(&self, id: i32) -> HWND {
        self.buttons
            .iter()
            .find(|(key, _)| *key == id)
            .map_or(null_mut(), |pair| pair.1)
    }

    unsafe fn place(&self, id: i32, x: i32, y: i32, w: i32, h: i32) {
        MoveWindow(self.button(id), x, y, w, h, 1);
    }

    unsafe fn layout(
        &self,
        widget: bool,
        renaming: bool,
        fullscreen: bool,
        main_layout: Option<MainLayout>,
    ) {
        if IsIconic(self.wnd) != 0 {
            return;
        }
        let area = client(self.wnd);
        let (w, h) = (area.right, area.bottom);
        if w < 40 || h < 40 {
            return;
        }
        let rounded = !fullscreen && IsZoomed(self.wnd) == 0;
        if self.region.replace(Some((w, h, rounded))) != Some((w, h, rounded)) {
            let radius = if widget { 34 } else { 30 };
            let rgn = if rounded {
                CreateRoundRectRgn(0, 0, w + 1, h + 1, radius, radius)
            } else {
                null_mut()
            };
            if SetWindowRgn(self.wnd, rgn, 1) == 0 && !rgn.is_null() {
                DeleteObject(rgn);
            }
        }
        if widget {
            return;
        }
        let Some(layout) = main_layout else {
            return;
        };
        let (l, width) = (layout.left, layout.width);
        let right = l + width;
        self.place(MIN, w - 125, 9, 32, 32);
        self.place(MAX, w - 88, 9, 32, 32);
        self.place(CLOSE, w - 51, 9, 32, 32);
        let (chip_left, chip_width) = MainLayout::profile_chip(w);
        self.place(PROFILE_CHIP, chip_left, 9, chip_width, 33);
        self.place(REFRESH, right - 49, 76, 32, 32);
        let y = layout.action;
        let old_height = client(self.list).bottom;
        MoveWindow(
            self.list,
            l + 8,
            layout.list_top,
            width - 16,
            layout.list_height,
            1,
        );
        if layout.has_profiles && old_height != layout.list_height {
            let selected = SendMessageW(self.list, LB_GETCURSEL, 0, 0);
            let top = SendMessageW(self.list, LB_GETTOPINDEX, 0, 0);
            let row_height = SendMessageW(self.list, LB_GETITEMHEIGHT, 0, 0).max(1);
            let visible = (layout.list_height as isize / row_height).max(1);
            if selected >= 0 && (selected < top || selected >= top + visible) {
                SendMessageW(self.list, LB_SETTOPINDEX, selected as usize, 0);
            }
        }
        ShowWindow(
            self.list,
            if layout.has_profiles {
                SW_SHOWNA
            } else {
                SW_HIDE
            },
        );
        let half = (width - 32) / 2;
        self.place(
            SWITCH,
            l + 12,
            y,
            width - 24,
            if layout.compact { 34 } else { 36 },
        );
        let (tools_y, tools_height) = layout.tools();
        self.place(QUICK, l + 12, y + tools_y, half, tools_height);
        self.place(
            TOGGLE_WIDGET,
            l + 20 + half,
            y + tools_y,
            width - half - 32,
            tools_height,
        );
        let (menu_y, step) = layout.menu();
        for (i, id) in [CONNECT, IMPORT, SETTINGS].into_iter().enumerate() {
            self.place(
                id,
                l + 8,
                y + menu_y + step * i as i32,
                width - 16,
                step - 1,
            );
        }
        let (exit_y, exit_height) = layout.exit();
        self.place(QUIT, l + 8, y + exit_y, width - 16, exit_height);
        for id in [CONNECT, IMPORT, QUIT] {
            ShowWindow(self.button(id), if renaming { SW_HIDE } else { SW_SHOWNA });
        }
        for id in [APPLY_NAME, CANCEL] {
            ShowWindow(self.button(id), if renaming { SW_SHOWNA } else { SW_HIDE });
        }
        ShowWindow(self.edit, if renaming { SW_SHOWNA } else { SW_HIDE });
        if renaming {
            MoveWindow(self.edit, l + 12, y + menu_y + 5, width - 24, 28, 1);
            self.place(APPLY_NAME, l + 12, y + menu_y + 43, 145, 31);
            self.place(CANCEL, l + 164, y + menu_y + 43, 96, 31);
        }
    }
}

struct App {
    main: View,
    widget: Option<View>,
    widget_editing: bool,
    main_rows: Vec<usize>,
    widget_rows: Vec<(usize, Option<String>)>,
    store: Store,
    prefs: Preferences,
    selected: Option<String>,
    fonts: FontSet,
    icon: HICON,
    status: String,
    busy: Option<(Arc<AtomicBool>, mpsc::Receiver<Outcome>)>,
    can_cancel: bool,
    next_poll: Instant,
    next_sensor: Instant,
    snapshot: Snapshot,
    sensor: Option<mpsc::Receiver<Snapshot>>,
    stop_sensor: Option<Arc<AtomicBool>>,
    last_notice: Option<(String, u64, u64, u8)>,
    notice: Option<dialog::Notice>,
    renaming: Option<String>,
    fullscreen: Option<(RECT, bool)>,
    restore_bounds: Option<RECT>,
    taskbar_created: u32,
}

impl App {
    fn profile(&self) -> Option<&Profile> {
        self.store
            .profiles
            .iter()
            .find(|p| p.id == self.store.active)
    }

    fn low_limit<'a>(&self, profile: &'a Profile) -> Option<&'a Limit> {
        if profile.problem.is_some() {
            return None;
        }
        let now = unix_now();
        profile
            .base_limits()
            .filter(|l| {
                l.remaining < f64::from(self.prefs.threshold) && l.reset.is_none_or(|t| t > now)
            })
            .min_by(|a, b| a.remaining.total_cmp(&b.remaining))
    }

    fn visible_limit<'a>(&self, profile: &'a Profile, bucket: Option<&str>) -> Option<&'a Limit> {
        if bucket.is_none() {
            if let Some(low) = self.low_limit(profile) {
                return Some(low);
            }
        }
        profile
            .limits
            .iter()
            .find(|l| l.bucket.as_deref() == bucket)
    }

    fn target(&self) -> Option<&Profile> {
        let id = self.selected.as_deref()?;
        self.store.profiles.iter().find(|p| p.id == id)
    }

    fn kickoff(
        &mut self,
        status: &str,
        cancel: bool,
        task: impl FnOnce(&mut Store, &AtomicBool) -> Result<Next> + Send + 'static,
    ) {
        if self.busy.is_some() || self.renaming.is_some() {
            return;
        }
        let mut store = self.store.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let window = self.main.wnd as isize;
        self.busy = Some((stop, rx));
        self.can_cancel = cancel;
        self.status = status.into();
        let started = thread::Builder::new()
            .name("cdx-account".into())
            .spawn(move || {
                let result = task(&mut store, &worker_stop);
                if tx.send(Outcome { store, result }).is_ok() {
                    unsafe {
                        PostMessageW(window as HWND, WORK_DONE, 0, 0);
                    }
                }
            });
        if started.is_err() {
            self.busy = None;
            self.can_cancel = false;
            self.status = "Не удалось запустить операцию CDX.".into();
        }
        unsafe {
            self.update_controls();
        }
    }

    fn refresh(&mut self, reason: Refresh) {
        if self.busy.is_some() || self.renaming.is_some() {
            return;
        }
        let was_empty = self.store.profiles.is_empty();
        if was_empty {
            if let Err(error) = self.store.reload_if_empty() {
                self.status = error;
                unsafe { self.redraw() };
                return;
            }
            if self.store.profiles.is_empty() {
                if matches!(reason, Refresh::Manual) {
                    self.status = "Сохранённых профилей пока нет.".into();
                    unsafe { self.redraw() };
                }
                return;
            }
            self.store.detect_active();
            unsafe { self.relist() };
        }
        let previous_status =
            (!was_empty && matches!(reason, Refresh::Automatic)).then(|| self.status.clone());
        self.kickoff(
            "Обновляем лимиты Codex…",
            false,
            move |store, cancel| {
                store.refresh(cancel);
                Ok(match reason {
                    Refresh::Rank => Next::Rank,
                    _ => Next::Refreshed { previous_status },
                })
            },
        );
    }

    unsafe fn finish(&mut self) {
        let Some((_, receiver)) = &self.busy else {
            return;
        };
        let outcome = match receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.busy = None;
                self.can_cancel = false;
                self.next_poll = Instant::now() + Duration::from_secs(120);
                self.status = "Операция CDX прервалась.".into();
                self.update_controls();
                return;
            }
        };
        self.busy = None;
        self.can_cancel = false;
        self.store = outcome.store;
        self.next_poll = Instant::now() + Duration::from_secs(120);
        self.status = match &outcome.result {
            Ok(Next::Connected) => "Аккаунт подключён.",
            Ok(Next::Switched) => {
                if self.store.demo {
                    "Демо-профиль переключён."
                } else {
                    "Codex открыт с выбранным профилем."
                }
            }
            Ok(Next::Refreshed {
                previous_status: Some(previous),
            }) => previous,
            Ok(_) if self.store.profiles.iter().any(|p| p.problem.is_some()) => {
                "Некоторые лимиты недоступны. Подробности в профилях."
            }
            Ok(_) => "Лимиты обновлены.",
            Err(reason) => reason,
        }
        .into();
        self.relist();
        self.check_limit(false);
        if matches!(outcome.result, Ok(Next::Rank)) {
            self.use_best(false);
        }
    }

    unsafe fn begin_switch(&mut self, id: String, fast: bool) {
        if self.busy.is_some() || self.renaming.is_some() || id == self.store.active {
            return;
        }
        let Some(target) = self.store.profiles.iter().find(|p| p.id == id) else {
            return;
        };
        if self.prefs.confirm {
            let parent = if IsWindowVisible(self.main.wnd) != 0 && IsIconic(self.main.wnd) == 0 {
                self.main.wnd
            } else {
                self.widget.as_ref().map_or(null_mut(), |w| w.wnd)
            };
            let kind = dialog::CardKind::Switch {
                current: self.profile(),
                target,
                quick: fast,
            };
            if !matches!(dialog::show(self, parent, kind), dialog::Choice::Switch) {
                return;
            }
        }
        self.kickoff(
            "Проверяем профиль и перезапускаем Codex…",
            false,
            move |store, stop| {
                store.switch(&id, fast, stop)?;
                Ok(Next::Switched)
            },
        );
    }

    unsafe fn use_best(&mut self, allow_refresh: bool) {
        if self.busy.is_some() || self.renaming.is_some() {
            return;
        }
        let now = unix_now();
        let needs_check = self.store.profiles.iter().any(|p| {
            p.id != self.store.active
                && (p.checked == 0
                    || now.saturating_sub(p.checked) > 180
                    || p.base_limits()
                        .any(|l| l.reset.is_some_and(|reset| reset <= now)))
        });
        if allow_refresh && needs_check {
            self.refresh(Refresh::Rank);
        } else if let Some(id) =
            best_other(&self.store.profiles, &self.store.active, now).map(|p| p.id.clone())
        {
            self.begin_switch(id, true);
        } else if allow_refresh
            && self
                .store
                .profiles
                .iter()
                .any(|p| p.id != self.store.active)
        {
            self.refresh(Refresh::Rank);
        } else {
            self.status = "Нет другого профиля с подтверждённым остатком.".into();
            self.redraw();
        }
    }

    unsafe fn toggle_widget(&mut self, open: bool) {
        if open {
            if self.widget.is_none() {
                match View::create(true, self.icon, self.fonts.body, self.store.demo) {
                    Ok(widget) => self.widget = Some(widget),
                    Err(error) => {
                        self.status = error;
                        self.redraw();
                        return;
                    }
                }
            }
        } else {
            self.widget_editing = false;
            if let Some(view) = &self.widget {
                ShowWindow(view.wnd, SW_HIDE);
            }
        }
        self.prefs.widget = open;
        self.save_settings();
        self.relist();
        if let Some(view) = &self.widget {
            if open {
                ShowWindow(view.wnd, SW_SHOWNOACTIVATE);
            }
        }
        self.update_monitor();
    }

    fn update_monitor(&mut self) {
        if self.prefs.widget && self.prefs.widget_system {
            if self.stop_sensor.is_none() {
                let stop = Arc::new(AtomicBool::new(false));
                let is_closed = stop.clone();
                let (tx, rx) = mpsc::sync_channel(1);
                self.stop_sensor = Some(stop);
                self.sensor = Some(rx);
                thread::spawn(move || {
                    let mut monitor = Monitor::new();
                    while !is_closed.load(Ordering::Relaxed) {
                        if let Err(mpsc::TrySendError::Disconnected(_)) =
                            tx.try_send(monitor.read())
                        {
                            break;
                        }
                        for _ in 0..10 {
                            if is_closed.load(Ordering::Relaxed) {
                                return;
                            }
                            thread::sleep(Duration::from_millis(200));
                        }
                    }
                });
            }
        } else {
            if let Some(stop) = self.stop_sensor.take() {
                stop.store(true, Ordering::Relaxed);
            }
            self.sensor = None;
        }
    }

    unsafe fn reveal(&mut self) {
        ShowWindow(
            self.main.wnd,
            if IsIconic(self.main.wnd) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        SetForegroundWindow(self.main.wnd);
        self.layout();
    }

    unsafe fn layout(&self) {
        let r = client(self.main.wnd);
        let metrics = MainLayout::new(
            r.right,
            r.bottom,
            self.profile().and_then(|p| self.low_limit(p)).is_some(),
            self.store.profiles.len(),
        );
        self.main.layout(
            false,
            self.renaming.is_some(),
            self.fullscreen.is_some(),
            Some(metrics),
        );
        let maximize = self.main.button(MAX);
        let caption = if self.fullscreen.is_some() || IsZoomed(self.main.wnd) != 0 {
            "Восстановить"
        } else {
            "Развернуть"
        };
        if control_text(maximize) != caption {
            set_text(maximize, caption);
        }
        let chip = self.main.button(PROFILE_CHIP);
        ShowWindow(
            chip,
            if self.profile().is_some() {
                SW_SHOWNA
            } else {
                SW_HIDE
            },
        );
    }

    unsafe fn relist(&mut self) {
        let list = &self.store.profiles;
        self.main_rows = (0..list.len()).collect();
        self.main_rows
            .sort_by_key(|&index| list[index].id != self.store.active);
        self.widget_rows.clear();
        if self.widget.is_some() {
            for &index in &self.main_rows {
                let profile = &list[index];
                if self.prefs.widget_active_only && profile.id != self.store.active {
                    continue;
                }
                self.widget_rows.push((index, None));
                let mut prior = None;
                for bucket in profile.limits.iter().filter_map(|l| l.bucket.as_ref()) {
                    if prior != Some(bucket) {
                        self.widget_rows.push((index, Some(bucket.clone())));
                        prior = Some(bucket);
                    }
                }
            }
        }
        if !list.iter().any(|p| Some(&p.id) == self.selected.as_ref()) {
            self.selected = best_other(list, &self.store.active, unix_now())
                .or_else(|| self.profile())
                .or_else(|| list.first())
                .map(|p| p.id.clone());
        }
        for (widget, view) in
            std::iter::once((false, &self.main)).chain(self.widget.iter().map(|v| (true, v)))
        {
            let top = SendMessageW(view.list, LB_GETTOPINDEX, 0, 0);
            SendMessageW(view.list, WM_SETREDRAW, 0, 0);
            SendMessageW(view.list, LB_RESETCONTENT, 0, 0);
            if widget {
                for (index, bucket) in &self.widget_rows {
                    let profile = &list[*index];
                    let title = bucket.as_ref().map_or_else(
                        || profile_title(profile, &self.store.active),
                        |name| format!("{} · {name}", profile.title()),
                    );
                    let label = format!(
                        "{title} — {}",
                        describe(profile, bucket.as_deref(), unix_now())
                    );
                    SendMessageW(view.list, LB_ADDSTRING, 0, wide(label).as_ptr() as isize);
                }
            } else {
                for &index in &self.main_rows {
                    let profile = &list[index];
                    let label = format!(
                        "{} — {}",
                        profile_title(profile, &self.store.active),
                        describe(profile, None, unix_now())
                    );
                    SendMessageW(view.list, LB_ADDSTRING, 0, wide(label).as_ptr() as isize);
                }
            }
            if !widget {
                if let Some(index) = self
                    .main_rows
                    .iter()
                    .position(|&i| self.selected.as_ref() == Some(&list[i].id))
                {
                    SendMessageW(view.list, LB_SETCURSEL, index, 0);
                }
            }
            if top >= 0 {
                SendMessageW(view.list, LB_SETTOPINDEX, top as usize, 0);
            }
            SendMessageW(view.list, WM_SETREDRAW, 1, 0);
            InvalidateRect(view.list, null(), 1);
        }
        self.layout();
        self.layout_widget();
        self.update_controls();
    }

    unsafe fn update_controls(&self) {
        let idle = self.busy.is_none() && self.renaming.is_none();
        EnableWindow(self.main.list, idle as i32);
        EnableWindow(self.main.button(REFRESH), idle as i32);
        for id in [IMPORT, SETTINGS] {
            EnableWindow(self.main.button(id), idle as i32);
        }
        EnableWindow(self.main.button(CONNECT), (idle || self.can_cancel) as i32);
        EnableWindow(
            self.main.button(SWITCH),
            (idle && self.target().is_some_and(|p| p.id != self.store.active)) as i32,
        );
        EnableWindow(
            self.main.button(QUICK),
            (idle
                && self
                    .store
                    .profiles
                    .iter()
                    .any(|p| p.id != self.store.active)) as i32,
        );
        set_text(
            self.main.button(CONNECT),
            if self.can_cancel {
                "Отменить вход"
            } else {
                "Подключить через браузер"
            },
        );
        set_text(
            self.main.button(TOGGLE_WIDGET),
            if self.prefs.widget {
                "Скрыть виджет"
            } else {
                "Добавить виджет"
            },
        );
        if let Some(view) = &self.widget {
            EnableWindow(
                view.button(QUICK),
                (idle
                    && self
                        .store
                        .profiles
                        .iter()
                        .any(|p| p.id != self.store.active)) as i32,
            );
        }
        self.redraw();
    }

    unsafe fn redraw(&self) {
        InvalidateRect(self.main.wnd, null(), 0);
        InvalidateRect(self.main.button(PROFILE_CHIP), null(), 0);
        if let Some(view) = &self.widget {
            if IsWindowVisible(view.wnd) != 0 {
                InvalidateRect(view.wnd, null(), 0);
            }
        }
    }

    unsafe fn save_settings(&mut self) {
        if let Err(error) = self.store.save_preferences(&self.prefs) {
            self.status = error;
        }
    }

    unsafe fn settings(&mut self) {
        if self.busy.is_some() {
            return;
        }
        let current_startup = !self.store.demo && startup_enabled();
        match dialog::show(
            self,
            self.main.wnd,
            dialog::CardKind::Settings {
                startup: current_startup,
            },
        ) {
            dialog::Choice::SaveSettings {
                notify,
                confirm,
                threshold,
                startup,
            } => {
                if current_startup != startup && !self.store.demo {
                    if let Err(error) = set_startup(startup) {
                        self.status = error;
                        self.redraw();
                        return;
                    }
                }
                let mut next = self.prefs.clone();
                next.notify = notify;
                next.threshold = threshold;
                next.confirm = confirm;
                match self.store.save_preferences(&next) {
                    Ok(()) => {
                        self.prefs = next;
                        self.status = "Настройки сохранены.".into();
                        self.check_limit(false);
                    }
                    Err(error) => {
                        if current_startup != startup && !self.store.demo {
                            let _ = set_startup(current_startup);
                        }
                        self.status = error;
                    }
                }
                self.relist();
            }
            dialog::Choice::AccountAction { index, command } => {
                if let Some(profile) = self.store.profiles.get(index) {
                    self.selected = Some(profile.id.clone());
                    self.relist();
                    self.command(command, 0);
                }
            }
            dialog::Choice::Notice => self.check_limit(true),
            _ => {}
        }
    }

    unsafe fn tray_menu(&mut self) {
        let menu = CreatePopupMenu();
        add_menu(menu, OPEN, "Открыть CDX", false, true);
        add_menu(menu, TOGGLE_WIDGET, "Виджет", self.prefs.widget, true);
        add_menu(
            menu,
            QUICK,
            "Быстро переключить",
            false,
            self.busy.is_none() && self.store.profiles.len() > 1,
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        add_menu(menu, QUIT, "Выйти из CDX", false, true);
        self.menu(menu);
    }

    unsafe fn menu(&mut self, menu: HMENU) {
        let mut cursor = POINT::default();
        GetCursorPos(&mut cursor);
        SetForegroundWindow(self.main.wnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
            cursor.x,
            cursor.y,
            0,
            self.main.wnd,
            null(),
        );
        DestroyMenu(menu);
        PostMessageW(self.main.wnd, WM_NULL, 0, 0);
        if command != 0 {
            self.command(command, 0);
        }
    }

    unsafe fn command(&mut self, id: i32, notification: u16) {
        match id {
            MAIN_LIST if notification == LBN_SELCHANGE as u16 => {
                let index = SendMessageW(self.main.list, LB_GETCURSEL, 0, 0);
                self.selected = self
                    .main_rows
                    .get(index as usize)
                    .and_then(|&i| self.store.profiles.get(i))
                    .map(|p| p.id.clone());
                self.update_controls();
            }
            MAIN_LIST if notification == LBN_DBLCLK as u16 => {
                if let Some(id) = self.selected.clone() {
                    self.begin_switch(id, false);
                }
            }
            REFRESH => self.refresh(Refresh::Manual),
            QUICK => self.use_best(true),
            SWITCH => {
                if let Some(id) = self.selected.clone() {
                    self.begin_switch(id, false);
                }
            }
            CONNECT if self.can_cancel => {
                if let Some((stop, _)) = &self.busy {
                    stop.store(true, Ordering::Relaxed);
                }
            }
            CONNECT | IMPORT if self.busy.is_none() => {
                self.store.detect_active();
                let kind = dialog::CardKind::Connect {
                    can_import: self.store.demo || !self.store.active.is_empty(),
                    prefer_import: id == IMPORT,
                };
                match dialog::show(self, self.main.wnd, kind) {
                    dialog::Choice::Browser => self.connect(None),
                    dialog::Choice::Import => self.kickoff(
                        "Читаем текущий вход Codex…",
                        false,
                        |store, stop| {
                            store.import(stop)?;
                            store.refresh(stop);
                            Ok(Next::Connected)
                        },
                    ),
                    _ => {}
                }
            }
            REAUTH => self.connect(self.selected.clone()),
            TOGGLE_WIDGET => self.toggle_widget(!self.prefs.widget),
            WIDGET_CLOSE => self.toggle_widget(false),
            WIDGET_EDIT..=WIDGET_DONE => self.edit_widget(id),
            SETTINGS => self.settings(),
            OPEN => self.reveal(),
            CLOSE | PROFILE_CHIP => {
                ShowWindow(self.main.wnd, SW_HIDE);
            }
            MIN => {
                ShowWindow(self.main.wnd, SW_MINIMIZE);
            }
            MAX => self.maximize(),
            QUIT => {
                if self.busy.is_some() {
                    self.status = "Дождитесь завершения операции или отмените вход.".into();
                    self.redraw();
                } else {
                    PostQuitMessage(0);
                }
            }
            RENAME => {
                if let Some(target) = self.target() {
                    set_text(self.main.edit, target.title());
                    self.renaming = Some(target.id.clone());
                    self.layout();
                    self.update_controls();
                    SetFocus(self.main.edit);
                }
            }
            APPLY_NAME => {
                if let Some(profile) = self.renaming.take() {
                    let renamed = self.store.rename(&profile, control_text(self.main.edit));
                    self.status = renamed
                        .err()
                        .unwrap_or_else(|| "Имя профиля сохранено.".into());
                    self.layout();
                    self.relist();
                }
            }
            CANCEL => {
                self.renaming = None;
                self.layout();
                self.update_controls();
            }
            REMOVE => {
                if let Some(target) = self.target() {
                    let prompt =
                        format!("Удалить сохранённый профиль «{}» из CDX?", target.title());
                    let id = target.id.clone();
                    if message(
                        self.main.wnd,
                        &prompt,
                        MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2,
                    ) == IDOK
                    {
                        self.status = self
                            .store
                            .remove(&id)
                            .err()
                            .unwrap_or_else(|| "Профиль удалён из CDX.".into());
                        self.relist();
                    }
                }
            }
            _ => {}
        }
    }

    fn connect(&mut self, target: Option<String>) {
        self.kickoff(
            "Завершите вход в браузере…",
            true,
            move |store, stop| {
                store.signin(target.as_deref(), stop)?;
                store.refresh(stop);
                Ok(Next::Connected)
            },
        );
    }

    unsafe fn check_limit(&mut self, preview: bool) {
        if !self.prefs.notify && !preview {
            return;
        }
        let Some(p) = self.profile() else {
            return;
        };
        if p.problem.is_some() || p.checked == 0 {
            return;
        }
        let now = unix_now();
        let Some(low) = p
            .base_limits()
            .filter(|l| {
                l.remaining < self.prefs.threshold as f64 && l.reset.is_none_or(|reset| reset > now)
            })
            .min_by(|a, b| a.remaining.total_cmp(&b.remaining))
        else {
            return;
        };
        let key = (
            p.id.clone(),
            low.minutes,
            low.reset.unwrap_or_default(),
            self.prefs.threshold,
        );
        if !preview && self.last_notice.as_ref() == Some(&key) {
            return;
        }
        let notice = dialog::Notice::show(self, p, low, now);
        if notice.is_some() {
            self.notice = notice;
            self.last_notice = Some(key);
            return;
        }
        let mut data = self.tray_data();
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_WARNING;
        copy_wide(&mut data.szInfoTitle, "CDX · остался небольшой лимит");
        copy_wide(
            &mut data.szInfo,
            &format!(
                "{}: {} · сброс {}. Нажмите, чтобы открыть CDX.",
                p.title(),
                low.percent(),
                low.countdown(now)
            ),
        );
        Shell_NotifyIconW(NIM_MODIFY, &data);
        self.last_notice = Some(key);
    }

    fn tray_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.main.wnd,
            uID: TRAY_ID,
            ..Default::default()
        }
    }

    unsafe fn tray(&self) {
        let mut data = self.tray_data();
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = TRAY_EVENT;
        data.hIcon = self.icon;
        copy_wide(&mut data.szTip, "CDX");
        Shell_NotifyIconW(NIM_ADD, &data);
    }

    unsafe fn maximize(&mut self) {
        if self.fullscreen.is_some() {
            self.fullscreen();
            return;
        }
        if IsZoomed(self.main.wnd) != 0 {
            ShowWindow(self.main.wnd, SW_RESTORE);
            if let Some(bounds) = self.restore_bounds {
                set_bounds(self.main.wnd, bounds);
            }
        } else {
            self.restore_bounds = Some(window_rect(self.main.wnd));
            ShowWindow(self.main.wnd, SW_MAXIMIZE);
        }
        self.layout();
    }

    unsafe fn fullscreen(&mut self) {
        let wnd = self.main.wnd;
        if let Some((bounds, maximized)) = self.fullscreen.take() {
            set_bounds(wnd, bounds);
            if maximized {
                ShowWindow(wnd, SW_MAXIMIZE);
            }
        } else {
            let zoomed = IsZoomed(wnd) != 0;
            let bounds = if zoomed {
                self.restore_bounds.unwrap_or_else(|| window_rect(wnd))
            } else {
                window_rect(wnd)
            };
            self.fullscreen = Some((bounds, zoomed));
            if zoomed {
                ShowWindow(wnd, SW_RESTORE);
            }
            let monitor = monitor_rect(wnd);
            set_bounds(wnd, monitor.rcMonitor);
        }
        self.layout();
    }

    unsafe fn on_timer(&mut self) {
        self.finish();
        let now = Instant::now();
        if now >= self.next_poll && self.busy.is_none() && self.renaming.is_none() {
            self.next_poll = now + Duration::from_secs(120);
            self.refresh(Refresh::Automatic);
        }
        if let Some(sensor) = &self.sensor {
            if let Ok(snapshot) = sensor.try_recv() {
                self.snapshot = snapshot;
                if let Some(view) = &self.widget {
                    InvalidateRect(view.wnd, null(), 0);
                }
            }
        }
        if now >= self.next_sensor {
            self.next_sensor = now + Duration::from_secs(30);
            InvalidateRect(self.main.list, null(), 0);
            if let Some(view) = &self.widget {
                InvalidateRect(view.list, null(), 0);
            }
        }
    }
}

unsafe fn add_menu(menu: HMENU, id: i32, text: &str, check: bool, enabled: bool) {
    let flags =
        MF_STRING | if check { MF_CHECKED } else { 0 } | if enabled { 0 } else { MF_GRAYED };
    AppendMenuW(menu, flags, id as usize, wide(text).as_ptr());
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

unsafe fn startup_enabled() -> bool {
    let mut key = null_mut();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        wide(RUN_KEY).as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut key,
    ) != ERROR_SUCCESS
    {
        return false;
    }
    let found = RegQueryValueExW(
        key,
        wide("CDX").as_ptr(),
        null(),
        null_mut(),
        null_mut(),
        null_mut(),
    ) == ERROR_SUCCESS;
    RegCloseKey(key);
    found
}

unsafe fn set_startup(enable: bool) -> Result<()> {
    let mut key = null_mut();
    if RegCreateKeyExW(
        HKEY_CURRENT_USER,
        wide(RUN_KEY).as_ptr(),
        0,
        null(),
        0,
        KEY_SET_VALUE,
        null(),
        &mut key,
        null_mut(),
    ) != ERROR_SUCCESS
    {
        return Err("Не удалось изменить автозапуск.".into());
    }
    let name = wide("CDX");
    let result = if enable {
        match std::env::current_exe() {
            Ok(exe) => {
                let command = wide(format!("\"{}\" --tray", exe.display()));
                RegSetValueExW(
                    key,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    command.as_ptr().cast(),
                    (command.len() * 2) as u32,
                )
            }
            Err(_) => ERROR_FILE_NOT_FOUND,
        }
    } else {
        RegDeleteValueW(key, name.as_ptr())
    };
    RegCloseKey(key);
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err("Не удалось изменить автозапуск.".into())
    }
}

fn copy_wide(target: &mut [u16], text: &str) {
    let count = target.len().saturating_sub(1);
    for (place, unit) in target.iter_mut().take(count).zip(text.encode_utf16()) {
        *place = unit;
    }
}

unsafe fn child(parent: HWND, class: &str, text: &str, id: i32, style: u32) -> HWND {
    CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(text).as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        0,
        0,
        1,
        1,
        parent,
        id as isize as HMENU,
        GetModuleHandleW(null()),
        null(),
    )
}

unsafe fn control_text(control: HWND) -> String {
    let size = GetWindowTextLengthW(control);
    let mut text = vec![0; size.max(0) as usize + 1];
    let read = GetWindowTextW(control, text.as_mut_ptr(), text.len() as i32);
    String::from_utf16_lossy(&text[..read.max(0) as usize])
}

unsafe fn set_text(control: HWND, text: &str) {
    SetWindowTextW(control, wide(text).as_ptr());
}
unsafe fn message(parent: HWND, text: &str, flags: u32) -> i32 {
    MessageBoxW(parent, wide(text).as_ptr(), wide("CDX").as_ptr(), flags)
}

fn describe(profile: &Profile, bucket: Option<&str>, now: u64) -> String {
    if profile.limits.is_empty() {
        return profile
            .problem
            .clone()
            .unwrap_or_else(|| "Лимиты загружаются…".into());
    }
    let lines: Vec<_> = profile
        .limits
        .iter()
        .filter(|l| l.bucket.as_deref() == bucket)
        .map(|l| format!("{} {} · {}", l.period(), l.percent(), l.countdown(now)))
        .collect();
    if lines.is_empty() {
        return "Общий лимит не предоставлен".into();
    }
    format!(
        "{}{}",
        lines.join("   /   "),
        if profile.problem.is_some() {
            " · устарели"
        } else {
            ""
        }
    )
}

fn profile_title(profile: &Profile, active: &str) -> String {
    if profile.id == active {
        format!("{} · Активен", profile.title())
    } else {
        profile.title().to_owned()
    }
}

const fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    red as u32 | ((green as u32) << 8) | ((blue as u32) << 16)
}

unsafe fn window_rect(wnd: HWND) -> RECT {
    let mut r = RECT::default();
    GetWindowRect(wnd, &mut r);
    r
}

unsafe fn client(wnd: HWND) -> RECT {
    let mut r = RECT::default();
    GetClientRect(wnd, &mut r);
    r
}

unsafe fn monitor_rect(wnd: HWND) -> MONITORINFO {
    let mut info = MONITORINFO {
        cbSize: mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    GetMonitorInfoW(MonitorFromWindow(wnd, MONITOR_DEFAULTTONEAREST), &mut info);
    info
}

unsafe fn set_bounds(wnd: HWND, r: RECT) {
    SetWindowPos(
        wnd,
        null_mut(),
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
}

const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

fn account_count(count: usize) -> String {
    let noun = match (count % 100, count % 10) {
        (11..=14, _) => "аккаунтов",
        (_, 1) => "аккаунт",
        (_, 2..=4) => "аккаунта",
        _ => "аккаунтов",
    };
    format!("{count} {noun}")
}

fn compact_reset(limit: &Limit, now: u64) -> String {
    limit
        .countdown(now)
        .trim_start_matches("через ")
        .replace(" мин", "м")
        .replace(" ч", "ч")
        .replace(" д", "д")
}

unsafe fn fill(dc: HDC, r: RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    FillRect(dc, &r, brush);
    DeleteObject(brush);
}

unsafe fn rounded(dc: HDC, r: RECT, color: COLORREF, edge: COLORREF, radius: i32) {
    let outline = (edge != color).then_some(edge);
    if paint::shape(dc, r, radius, Some((color, None)), outline) {
        return;
    }
    let brush = CreateSolidBrush(color);
    let pen = CreatePen(PS_SOLID, 1, edge);
    let old_pen = SelectObject(dc, pen);
    let old_brush = SelectObject(dc, brush);
    RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
    SelectObject(dc, old_pen);
    SelectObject(dc, old_brush);
    DeleteObject(pen);
    DeleteObject(brush);
}

unsafe fn focus_ring(dc: HDC, area: RECT) {
    if !paint::shape(dc, area, 11, None, Some(rgb(85, 108, 136))) {
        DrawFocusRect(dc, &area);
    }
}

unsafe fn draw_text(
    dc: HDC,
    font: HFONT,
    label: &str,
    mut area: RECT,
    color: COLORREF,
    flags: u32,
) {
    let text = wide(label);
    let old = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, color);
    DrawTextW(
        dc,
        text.as_ptr(),
        text.len() as i32 - 1,
        &mut area,
        flags | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    SelectObject(dc, old);
}

unsafe fn pill(dc: HDC, font: HFONT, label: &str, bounds: RECT, text: COLORREF, color: COLORREF) {
    rounded(dc, bounds, color, color, bounds.bottom - bounds.top);
    draw_text(dc, font, label, bounds, text, DT_CENTER);
}

unsafe fn avatar(
    dc: HDC,
    fonts: &FontSet,
    profile: Option<&Profile>,
    bounds: RECT,
    selected: bool,
) {
    let initials: String = profile.map_or_else(
        || "C".into(),
        |p| {
            p.title()
                .split(|c: char| !c.is_alphanumeric())
                .filter_map(|part| part.chars().next())
                .take(2)
                .flat_map(char::to_uppercase)
                .collect()
        },
    );
    let (ink, bg) = if selected {
        (WHITE, INK)
    } else {
        (INK, NEUTRAL)
    };
    pill(
        dc,
        if bounds.right - bounds.left > 34 {
            fonts.heading
        } else {
            fonts.small
        },
        &initials,
        bounds,
        ink,
        bg,
    );
}

unsafe fn glass(dc: HDC, bounds: RECT, pressed: bool) {
    let r = rect(
        bounds.left + 2,
        bounds.top + 1,
        bounds.right - 2,
        bounds.bottom - 3,
    );
    let shadow = rgb(224, 224, 228);
    rounded(
        dc,
        rect(r.left, r.top + 2, r.right, r.bottom + 2),
        shadow,
        shadow,
        30,
    );
    let top = rgb(252, 254, 255);
    let bottom = if pressed {
        rgb(177, 196, 218)
    } else {
        rgb(206, 219, 233)
    };
    let edge = rgb(154, 172, 194);
    if !paint::shape(dc, r, 30, Some((top, Some(bottom))), Some(edge)) {
        rounded(dc, r, bottom, edge, 30);
    }
}

impl App {
    unsafe fn paint(&self, wnd: HWND, widget: bool) {
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(wnd, &mut paint);
        let r = client(wnd);
        if widget {
            self.paint_widget(dc, r);
        } else {
            fill(dc, r, BG);
            self.paint_main(dc, r);
            if self.fullscreen.is_none() && IsZoomed(wnd) == 0 {
                paint::shape(dc, r, 30, None, Some(LINE));
            }
        }
        EndPaint(wnd, &paint);
    }

    unsafe fn paint_main(&self, dc: HDC, r: RECT) {
        DrawIconEx(dc, 16, 9, self.icon, 32, 32, 0, null_mut(), DI_NORMAL);
        fill(dc, rect(0, 49, r.right, 50), LINE);
        let now = unix_now();
        let current = self.profile();
        let warning = current.and_then(|p| self.low_limit(p));
        let layout = MainLayout::new(
            r.right,
            r.bottom,
            warning.is_some(),
            self.store.profiles.len(),
        );
        let (x, end) = (layout.left, layout.left + layout.width);
        rounded(dc, rect(x, 57, end, layout.card_bottom), WHITE, LINE, 30);
        avatar(
            dc,
            &self.fonts,
            current,
            rect(x + 16, 75, x + 57, 116),
            false,
        );
        if current.is_some() {
            let dot = if warning.is_some() { AMBER } else { GREEN };
            rounded(dc, rect(x + 47, 106, x + 60, 119), WHITE, WHITE, 13);
            rounded(dc, rect(x + 49, 108, x + 58, 117), dot, dot, 9);
        }
        draw_text(
            dc,
            self.fonts.heading,
            current.map_or("Аккаунты Codex", Profile::title),
            rect(x + 70, 73, end - 58, 96),
            INK,
            0,
        );
        let summary = current.map_or("Подключите первый аккаунт", |p| {
            p.email
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or(p.plan.as_deref())
                .unwrap_or("ChatGPT")
        });
        draw_text(
            dc,
            self.fonts.small,
            summary,
            rect(x + 70, 97, end - 58, 116),
            MUTED,
            0,
        );

        if let Some(low) = warning {
            rounded(dc, rect(x + 16, 127, end - 16, 161), AMBER_BG, AMBER_BG, 17);
            draw_text(
                dc,
                self.fonts.symbols,
                "\u{e7ba}",
                rect(x + 23, 127, x + 45, 161),
                AMBER,
                DT_CENTER,
            );
            draw_text(
                dc,
                self.fonts.title,
                &format!("Меньше {}% лимита в Codex", self.prefs.threshold),
                rect(x + 49, 127, end - 108, 161),
                AMBER,
                0,
            );
            draw_text(
                dc,
                self.fonts.mono,
                &compact_reset(low, now),
                rect(end - 103, 127, end - 27, 161),
                AMBER,
                DT_RIGHT,
            );
        }

        let heading = layout.list_top - 25;
        fill(dc, rect(x + 1, heading - 2, end - 1, heading - 1), LINE);
        draw_text(
            dc,
            self.fonts.small,
            "Профили Codex",
            rect(x + 17, heading, end - 114, heading + 24),
            MUTED,
            0,
        );
        draw_text(
            dc,
            self.fonts.small,
            &account_count(self.store.profiles.len()),
            rect(end - 112, heading, end - 17, heading + 24),
            MUTED,
            DT_RIGHT,
        );
        if self.store.profiles.is_empty() {
            draw_text(
                dc,
                self.fonts.body,
                "Здесь появятся сохранённые профили.",
                rect(
                    x + 17,
                    layout.list_top,
                    end - 17,
                    layout.list_top + layout.list_height,
                ),
                MUTED,
                0,
            );
        }
        for y in [
            layout.action + layout.menu().0 - 6,
            layout.action + layout.exit().0 - 5,
        ] {
            fill(dc, rect(x + 1, y, end - 1, y + 1), LINE);
        }
        draw_text(
            dc,
            self.fonts.small,
            &self.status,
            rect(
                x + 15,
                layout.card_bottom - 23,
                end - 15,
                layout.card_bottom - 6,
            ),
            MUTED,
            0,
        );
    }

    unsafe fn quota_badge(&self, dc: HDC, profile: &Profile, limit: &Limit, bounds: RECT) {
        let (text, background) = if profile.problem.is_some() {
            (MUTED, NEUTRAL)
        } else if limit.remaining < f64::from(self.prefs.threshold) {
            (AMBER, AMBER_BG)
        } else {
            (GREEN, GREEN_BG)
        };
        pill(
            dc,
            self.fonts.mono,
            &limit.percent(),
            bounds,
            text,
            background,
        );
    }

    unsafe fn draw_item(&self, item: &DRAWITEMSTRUCT) {
        let dc = item.hDC;
        let r = item.rcItem;
        let id = item.CtlID as i32;
        let pressed = item.itemState & ODS_SELECTED != 0;
        let focused = item.itemState & ODS_FOCUS != 0;
        if self
            .widget
            .as_ref()
            .is_some_and(|view| GetParent(item.hwndItem) == view.wnd)
        {
            if id == WIDGET_LIST {
                self.draw_widget_row(item);
            } else {
                self.draw_widget_button(item);
            }
            return;
        }
        if id == MAIN_LIST {
            self.draw_profile(item);
            return;
        }
        let caption = control_text(item.hwndItem);
        if id == PROFILE_CHIP {
            fill(dc, r, BG);
            if let Some(p) = self.profile() {
                rounded(
                    dc,
                    rect(r.left, r.top, r.right - 1, r.bottom - 1),
                    if pressed { SELECTED } else { WHITE },
                    LINE,
                    14,
                );
                avatar(
                    dc,
                    &self.fonts,
                    Some(p),
                    rect(r.left + 8, r.top + 5, r.left + 30, r.top + 27),
                    true,
                );
                let limit = self.visible_limit(p, None);
                let name_end = r.right - if limit.is_some() { 73 } else { 26 };
                draw_text(
                    dc,
                    self.fonts.title,
                    p.title(),
                    rect(r.left + 39, r.top, name_end, r.bottom),
                    INK,
                    0,
                );
                if let Some(limit) = limit {
                    self.quota_badge(
                        dc,
                        p,
                        limit,
                        rect(r.right - 69, r.top + 6, r.right - 26, r.top + 26),
                    );
                }
                draw_text(
                    dc,
                    self.fonts.symbols,
                    "\u{e70d}",
                    rect(r.right - 23, r.top, r.right - 5, r.bottom),
                    MUTED,
                    DT_CENTER,
                );
            }
        } else if matches!(id, MIN | MAX | CLOSE) {
            fill(dc, r, BG);
            glass(dc, r, pressed);
            let glyph = match id {
                MIN => "\u{e921}",
                MAX if self.fullscreen.is_some() || IsZoomed(self.main.wnd) != 0 => "\u{e923}",
                MAX => "\u{e922}",
                _ => "\u{e8bb}",
            };
            draw_text(
                dc,
                self.fonts.small_symbols,
                glyph,
                r,
                rgb(49, 70, 95),
                DT_CENTER,
            );
        } else {
            let (glyph, menu) = match id {
                REFRESH => ("\u{e72c}", true),
                SWITCH => ("\u{e8ab}", false),
                QUICK => ("\u{e945}", false),
                TOGGLE_WIDGET => ("\u{e710}", false),
                CONNECT => ("\u{e774}", true),
                IMPORT => ("\u{e8fa}", true),
                SETTINGS => ("\u{e713}", true),
                QUIT => ("\u{e8ac}", true),
                _ => ("", false),
            };
            let primary = id == SWITCH || id == APPLY_NAME;
            let disabled = item.itemState & ODS_DISABLED != 0;
            let background = WHITE;
            fill(dc, r, background);
            let color = if primary && !disabled {
                if pressed {
                    rgb(47, 45, 47)
                } else {
                    rgb(0, 0, 0)
                }
            } else if pressed || primary && disabled {
                SELECTED
            } else {
                WHITE
            };
            let edge = if menu || primary && !disabled {
                color
            } else {
                LINE
            };
            rounded(
                dc,
                rect(r.left + 1, r.top + 1, r.right - 1, r.bottom - 1),
                color,
                edge,
                17,
            );
            let ink = if disabled {
                MUTED
            } else if primary {
                WHITE
            } else if id == QUIT {
                rgb(186, 26, 26)
            } else {
                INK
            };
            if id == REFRESH {
                draw_text(dc, self.fonts.symbols, glyph, r, rgb(75, 74, 78), DT_CENTER);
            } else if glyph.is_empty() {
                draw_text(
                    dc,
                    self.fonts.title,
                    &caption,
                    rect(r.left + 6, r.top, r.right - 6, r.bottom),
                    ink,
                    DT_CENTER,
                );
            } else {
                let font = if menu {
                    self.fonts.body
                } else {
                    self.fonts.title
                };
                let start = if menu {
                    r.left + 13
                } else {
                    let old = SelectObject(dc, font);
                    let mut width = SIZE::default();
                    let label = wide(&caption);
                    GetTextExtentPoint32W(dc, label.as_ptr(), label.len() as i32 - 1, &mut width);
                    SelectObject(dc, old);
                    (r.left + 7).max((r.left + r.right - width.cx - 25) / 2)
                };
                draw_text(
                    dc,
                    self.fonts.symbols,
                    glyph,
                    rect(start, r.top, start + 18, r.bottom),
                    ink,
                    DT_CENTER,
                );
                draw_text(
                    dc,
                    font,
                    &caption,
                    rect(start + 26, r.top, r.right - 8, r.bottom),
                    ink,
                    0,
                );
            }
        }
        if focused && item.itemState & ODS_NOFOCUSRECT == 0 {
            focus_ring(dc, rect(r.left + 4, r.top + 4, r.right - 4, r.bottom - 4));
        }
    }

    unsafe fn draw_profile(&self, item: &DRAWITEMSTRUCT) {
        let dc = item.hDC;
        let r = item.rcItem;
        fill(dc, r, WHITE);
        let Some(&index) = self.main_rows.get(item.itemID as usize) else {
            return;
        };
        let Some(profile) = self.store.profiles.get(index) else {
            return;
        };
        let chosen = item.itemState & ODS_SELECTED != 0;
        let active = profile.id == self.store.active;
        if chosen {
            rounded(
                dc,
                rect(r.left + 2, r.top + 2, r.right - 2, r.bottom - 2),
                SELECTED,
                SELECTED,
                18,
            );
        }
        let avatar_size = 28;
        let avatar_y = r.top + (r.bottom - r.top - avatar_size) / 2;
        avatar(
            dc,
            &self.fonts,
            Some(profile),
            rect(
                r.left + 10,
                avatar_y,
                r.left + 10 + avatar_size,
                avatar_y + avatar_size,
            ),
            chosen,
        );
        let label = profile.title();
        let limit = self.visible_limit(profile, None);
        let mut name_right = r.right - 10;
        if let Some(limit) = limit {
            name_right -= 50;
            self.quota_badge(
                dc,
                profile,
                limit,
                rect(name_right + 3, r.top + 6, r.right - 9, r.top + 29),
            );
        }
        if active {
            let chip = rect(name_right - 62, r.top + 9, name_right - 3, r.top + 26);
            pill(dc, self.fonts.small, "Активен", chip, MUTED, NEUTRAL);
            name_right -= 68;
        }
        let left = r.left + 10 + avatar_size + 10;
        draw_text(
            dc,
            self.fonts.title,
            label,
            rect(left, r.top + 6, name_right, r.top + 28),
            INK,
            0,
        );
        let now = unix_now();
        let limits: Vec<_> = profile.base_limits().collect();
        let detail = if profile.problem.is_some() || limits.is_empty() {
            describe(profile, None, now)
        } else {
            limits
                .iter()
                .map(|l| format!("{} {} / {}", l.period(), l.percent(), compact_reset(l, now)))
                .collect::<Vec<_>>()
                .join("  ·  ")
        };
        draw_text(
            dc,
            self.fonts.small,
            &detail,
            rect(left, r.top + 27, r.right - 9, r.bottom - 4),
            MUTED,
            0,
        );
        if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
            focus_ring(dc, rect(r.left + 3, r.top + 2, r.right - 3, r.bottom - 2));
        }
    }
}

unsafe fn app_icon(size: i32) -> HICON {
    let entries = ICON
        .get(4..6)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .unwrap_or_default() as usize;
    let offset = (0..entries).find(|n| ICON.get(6 + 16 * n).copied() == Some(size as u8));
    if let Some(index) = offset {
        let entry = &ICON[6 + 16 * index..22 + 16 * index];
        let bytes = |at: usize| {
            u32::from_le_bytes([entry[at], entry[at + 1], entry[at + 2], entry[at + 3]]) as usize
        };
        let start = bytes(12);
        if let Some(data) = ICON.get(start..start + bytes(8)) {
            return CreateIconFromResourceEx(
                data.as_ptr(),
                data.len() as u32,
                1,
                0x30000,
                size,
                size,
                LR_DEFAULTCOLOR,
            );
        }
    }
    LoadIconW(null_mut(), IDI_APPLICATION)
}

unsafe fn hit_test(wnd: HWND, coords: LPARAM, main: bool, fullscreen: bool) -> LRESULT {
    let mut pt = POINT {
        x: (coords as u16) as i16 as i32,
        y: ((coords >> 16) as u16) as i16 as i32,
    };
    ScreenToClient(wnd, &mut pt);
    let bounds = client(wnd);
    if main && !fullscreen && IsZoomed(wnd) == 0 {
        let vertical = if pt.y < 7 {
            -1
        } else if pt.y >= bounds.bottom - 7 {
            1
        } else {
            0
        };
        let horizontal = if pt.x < 7 {
            -1
        } else if pt.x >= bounds.right - 7 {
            1
        } else {
            0
        };
        let hit = match (horizontal, vertical) {
            (-1, -1) => HTTOPLEFT,
            (1, -1) => HTTOPRIGHT,
            (-1, 1) => HTBOTTOMLEFT,
            (1, 1) => HTBOTTOMRIGHT,
            (_, -1) => HTTOP,
            (_, 1) => HTBOTTOM,
            (-1, _) => HTLEFT,
            (1, _) => HTRIGHT,
            _ => HTCLIENT,
        };
        if hit != HTCLIENT {
            return hit as LRESULT;
        }
    }
    if pt.y < 46 && pt.y >= 0 && pt.x < bounds.right - if main { 132 } else { 85 } && !fullscreen {
        HTCAPTION as LRESULT
    } else {
        HTCLIENT as LRESULT
    }
}

unsafe extern "system" fn procedure(wnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCALCSIZE | WM_NCPAINT => return 0,
        WM_NCACTIVATE => return DefWindowProcW(wnd, msg, wp, -1),
        WM_ERASEBKGND => return 1,
        WM_SIZE => {
            PostMessageW(wnd, LAYOUT, 0, 0);
        }
        WM_GETMINMAXINFO if lp != 0 => {
            let m = &mut *(lp as *mut MINMAXINFO);
            let area = monitor_rect(wnd);
            m.ptMinTrackSize = POINT { x: 460, y: 490 };
            m.ptMaxPosition = POINT {
                x: area.rcWork.left - area.rcMonitor.left,
                y: area.rcWork.top - area.rcMonitor.top,
            };
            m.ptMaxSize = POINT {
                x: area.rcWork.right - area.rcWork.left,
                y: area.rcWork.bottom - area.rcWork.top,
            };
            return 0;
        }
        WM_MEASUREITEM if lp != 0 => {
            let item = &mut *(lp as *mut MEASUREITEMSTRUCT);
            item.itemHeight = if item.CtlID == WIDGET_LIST as u32 {
                WIDGET_ROW_HEIGHT
            } else {
                MAIN_ROW_HEIGHT
            } as u32;
            return 1;
        }
        WM_CTLCOLORLISTBOX | WM_CTLCOLORSTATIC => return GetStockObject(WHITE_BRUSH) as LRESULT,
        _ => {}
    }
    let observed = STATE.with(|state| {
        if matches!(msg, WM_PAINT | WM_DRAWITEM | WM_NCHITTEST) {
            let guard = state.try_borrow().ok()?;
            let app = guard.as_ref()?;
            let main = wnd == app.main.wnd;
            return Some(match msg {
                WM_PAINT => {
                    app.paint(wnd, !main);
                    0
                }
                WM_DRAWITEM if lp != 0 => {
                    app.draw_item(&*(lp as *const DRAWITEMSTRUCT));
                    1
                }
                WM_NCHITTEST => hit_test(wnd, lp, main, main && app.fullscreen.is_some()),
                _ => 0,
            });
        }
        let mut guard = state.try_borrow_mut().ok()?;
        let app = guard.as_mut()?;
        let main = wnd == app.main.wnd;
        match msg {
            WM_CLOSE => {
                app.command(if main { CLOSE } else { WIDGET_CLOSE }, 0);
            }
            WM_COMMAND => app.command((wp & 0xffff) as i32, (wp >> 16) as u16),
            WM_EXITSIZEMOVE if !main => {
                let r = window_rect(wnd);
                app.prefs.widget_position = Some((r.left, r.top));
                app.save_settings();
            }
            WM_DISPLAYCHANGE if main => app.layout_widget(),
            WM_TIMER => app.on_timer(),
            WORK_DONE => app.finish(),
            REOPEN if main => {
                app.reveal();
                if wp != 0 && !app.prefs.widget {
                    app.toggle_widget(true);
                }
            }
            TRAY_EVENT => match lp as u32 {
                WM_LBUTTONUP | NIN_BALLOONUSERCLICK => app.reveal(),
                WM_RBUTTONUP => app.tray_menu(),
                _ => {}
            },
            LAYOUT => {
                if main {
                    app.layout();
                } else if let Some(view) = &app.widget {
                    view.layout(true, false, false, None);
                }
            }
            WM_SYSCOMMAND
                if main
                    && (wp & 0xfff0 == SC_MAXIMIZE as usize
                        || wp & 0xfff0 == SC_RESTORE as usize && IsZoomed(wnd) != 0) =>
            {
                app.maximize()
            }
            WM_KEYDOWN if wp == 122 && main => app.fullscreen(),
            WM_KEYDOWN if wp == 27 && main => {
                if app.renaming.is_some() {
                    app.command(CANCEL, 0);
                } else if app.fullscreen.is_some() {
                    app.fullscreen();
                } else {
                    app.command(CLOSE, 0);
                }
            }
            WM_KEYDOWN
                if wp == 13 && main && app.renaming.is_some() && GetFocus() == app.main.edit =>
            {
                app.command(APPLY_NAME, 0)
            }
            WM_KEYDOWN if wp == 116 && main => app.refresh(Refresh::Manual),
            value if value == app.taskbar_created => app.tray(),
            _ => return None,
        }
        Some(0)
    });
    observed.unwrap_or_else(|| DefWindowProcW(wnd, msg, wp, lp))
}

fn window_title(demo: bool) -> &'static str {
    if demo {
        "CDX • Демо"
    } else {
        "CDX"
    }
}

#[cfg(test)]
mod layout_tests {
    use super::{MainLayout, MAIN_ROW_HEIGHT};

    #[test]
    fn compact_window_keeps_one_full_profile_and_clear_title_controls() {
        let layout = MainLayout::new(460, 490, true, 3);
        assert_eq!(layout.list_height, MAIN_ROW_HEIGHT);
        assert!(layout.action >= layout.list_top + layout.list_height);
        assert!(layout.card_bottom <= 490 - 15);
        let (chip_left, chip_width) = MainLayout::profile_chip(460);
        assert!(chip_left + chip_width <= 460 - 134);
    }

    #[test]
    fn layout_uses_available_rows_and_keeps_short_lists_compact() {
        let standard = MainLayout::new(620, 620, true, 3);
        let wide = MainLayout::new(1150, 800, true, 3);
        let scrollable = MainLayout::new(1150, 800, true, 8);
        assert_eq!(standard.card_bottom, wide.card_bottom);
        assert_eq!(standard.list_height, MAIN_ROW_HEIGHT * 3);
        assert_eq!(scrollable.list_height % MAIN_ROW_HEIGHT, 0);
        assert!(scrollable.list_height > wide.list_height);
        assert!(scrollable.card_bottom <= 800 - 15);
    }
}

unsafe fn reopen_existing(demo: bool, widget: bool) -> bool {
    let class = wide(CLASS);
    let title = wide(window_title(demo));
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let window = FindWindowW(class.as_ptr(), title.as_ptr());
        if !window.is_null() {
            let mut pid = 0;
            GetWindowThreadProcessId(window, &mut pid);
            if pid != 0 {
                AllowSetForegroundWindow(pid);
            }
            // A modal dialog already owns the foreground for this instance.
            if IsWindowEnabled(window) == 0 {
                let popup = GetLastActivePopup(window);
                if popup != window && !popup.is_null() && IsWindowVisible(popup) != 0 {
                    SetForegroundWindow(popup);
                    return true;
                }
            }
            if PostMessageW(window, REOPEN, widget as usize, 0) != 0 {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(60));
    }
}

pub fn run() {
    unsafe {
        let demo = std::env::args().any(|a| a == "--demo");
        let start_hidden = !demo && std::env::args().any(|a| a == "--tray");
        let start_widget = std::env::args().any(|a| a == "--widget");
        let mutex = CreateMutexW(
            null(),
            0,
            wide(if demo {
                "Local\\CDX.Windows.Demo"
            } else {
                "Local\\CDX.Windows"
            })
            .as_ptr(),
        );
        if mutex.is_null() {
            message(null_mut(), "Не удалось запустить CDX.", MB_ICONERROR);
            return;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if !start_hidden && !reopen_existing(demo, start_widget) {
                message(
                    null_mut(),
                    "CDX уже запущен, но его окно пока недоступно.",
                    MB_ICONINFORMATION,
                );
            }
            CloseHandle(mutex);
            return;
        }
        let store = match Store::open(demo) {
            Ok(store) => store,
            Err(error) => {
                message(null_mut(), &error, MB_ICONERROR);
                CloseHandle(mutex);
                return;
            }
        };
        let prefs = store.preferences();
        let instance = GetModuleHandleW(null());
        let icon = app_icon(32);
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..Default::default()
        };
        let class_name = wide(CLASS);
        let class = WNDCLASSW {
            lpszClassName: class_name.as_ptr(),
            ..class
        };
        if RegisterClassW(&class) == 0 {
            message(
                null_mut(),
                "Не удалось зарегистрировать окно CDX.",
                MB_ICONERROR,
            );
            CloseHandle(mutex);
            return;
        }
        let _smoothing = paint::Smoothing::start();
        let fonts = FontSet::new();
        let main = match View::create(false, icon, fonts.body, demo) {
            Ok(view) => view,
            Err(error) => {
                message(null_mut(), &error, MB_ICONERROR);
                CloseHandle(mutex);
                return;
            }
        };
        let main_window = main.wnd;
        let auto_widget = prefs.widget || start_widget;
        let tick = Instant::now();
        let app = App {
            main,
            widget: None,
            widget_editing: false,
            main_rows: Vec::new(),
            widget_rows: Vec::new(),
            store,
            prefs,
            fonts,
            icon,
            selected: None,
            busy: None,
            can_cancel: false,
            next_poll: tick + Duration::from_secs(120),
            next_sensor: tick,
            snapshot: Snapshot::default(),
            sensor: None,
            stop_sensor: None,
            last_notice: None,
            notice: None,
            renaming: None,
            fullscreen: None,
            restore_bounds: None,
            taskbar_created: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            status: if demo {
                "Демонстрационные аккаунты".into()
            } else {
                "CDX работает в трее".into()
            },
        };
        STATE.with(|slot| *slot.borrow_mut() = Some(app));
        STATE.with(|slot| {
            if let Some(app) = slot.borrow_mut().as_mut() {
                app.tray();
                if !start_hidden {
                    ShowWindow(main_window, SW_SHOW);
                }
                app.layout();
                app.relist();
                if auto_widget {
                    app.toggle_widget(true);
                }
                if !demo && !app.store.profiles.is_empty() {
                    app.refresh(Refresh::Automatic);
                }
            }
        });
        SetTimer(main_window, 1, 1500, None);
        let mut event = MSG::default();
        while GetMessageW(&mut event, null_mut(), 0, 0) > 0 {
            let window = GetAncestor(event.hwnd, GA_ROOT);
            let is_keyboard = matches!(event.message, WM_KEYDOWN | WM_SYSKEYDOWN);
            let enter_rename = event.wParam == 13
                && STATE.with(|slot| {
                    slot.borrow()
                        .as_ref()
                        .is_some_and(|app| app.renaming.is_some() && event.hwnd == app.main.edit)
                });
            if is_keyboard
                && window == main_window
                && (matches!(event.wParam, 27 | 116 | 122) || enter_rename)
            {
                SendMessageW(main_window, WM_KEYDOWN, event.wParam, event.lParam);
            } else if window != main_window || IsDialogMessageW(main_window, &event) == 0 {
                TranslateMessage(&event);
                DispatchMessageW(&event);
            }
        }
        if let Some(mut app) = STATE.with(|slot| slot.borrow_mut().take()) {
            drop(app.notice.take());
            if let Some(stop) = &app.stop_sensor {
                stop.store(true, Ordering::Relaxed);
            }
            Shell_NotifyIconW(NIM_DELETE, &app.tray_data());
            if let Some(widget) = &app.widget {
                DestroyWindow(widget.wnd);
            }
            KillTimer(main_window, 1);
            DestroyWindow(main_window);
            DestroyIcon(icon);
        }
        CloseHandle(mutex);
    }
}
