use super::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus;

const DIALOG: &str = "CDX.Native.CardDialog";
const BROWSER: i32 = 201;
const IMPORT_NOW: i32 = 202;
const PROCEED: i32 = 203;
const BACK: i32 = 204;
const DISMISS: i32 = 205;
const ALERT_TOGGLE: i32 = 206;
const STARTUP_TOGGLE: i32 = 207;
const CONFIRM_TOGGLE: i32 = 208;
const LEVEL: i32 = 209;
const SAVE: i32 = 212;
const ACCOUNTS: i32 = 213;
const EDIT_ACCOUNT: i32 = 214;
const RENEW_ACCOUNT: i32 = 215;
const REMOVE_ACCOUNT: i32 = 216;
const DEMO_NOTICE: i32 = 217;
const SHOW_PROFILES: i32 = 218;

pub(super) enum CardKind<'a> {
    Connect {
        can_import: bool,
        prefer_import: bool,
    },
    Switch {
        current: Option<&'a Profile>,
        target: &'a Profile,
        quick: bool,
    },
    Settings {
        startup: bool,
    },
}

impl CardKind<'_> {
    fn title(&self) -> &str {
        match self {
            Self::Connect { .. } => "Подключение аккаунта",
            Self::Switch { .. } => "Подтверждение смены профиля",
            Self::Settings { .. } => "Настройки CDX",
        }
    }
    fn height(&self) -> i32 {
        match self {
            Self::Connect { .. } => 394,
            Self::Switch { .. } => 340,
            Self::Settings { .. } => 590,
        }
    }
    fn width(&self) -> i32 {
        if matches!(self, Self::Settings { .. }) {
            472
        } else {
            440
        }
    }
    fn preferred(&self) -> i32 {
        match self {
            Self::Connect {
                can_import: true,
                prefer_import: true,
            } => IMPORT_NOW,
            Self::Connect { .. } => BROWSER,
            Self::Switch { .. } => BACK,
            Self::Settings { .. } => SAVE,
        }
    }
}

pub(super) enum Choice {
    Cancel,
    Browser,
    Import,
    Switch,
    SaveSettings {
        notify: bool,
        confirm: bool,
        threshold: u8,
        startup: bool,
    },
    AccountAction {
        index: usize,
        command: i32,
    },
    Notice,
}

struct Card<'a> {
    app: &'a App,
    kind: CardKind<'a>,
    result: Cell<Choice>,
    notify: Cell<bool>,
    auto_start: Cell<bool>,
    confirm: Cell<bool>,
    threshold: Cell<u8>,
}

pub(super) unsafe fn show(app: &App, owner: HWND, kind: CardKind<'_>) -> Choice {
    let name = wide(DIALOG);
    let class = WNDCLASSW {
        lpfnWndProc: Some(dialog_proc),
        hInstance: GetModuleHandleW(null()),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: name.as_ptr(),
        ..Default::default()
    };
    RegisterClassW(&class);
    let auto_start = matches!(kind, CardKind::Settings { startup: true });
    let card = Card {
        app,
        kind,
        result: Cell::new(Choice::Cancel),
        notify: Cell::new(app.prefs.notify),
        auto_start: Cell::new(auto_start),
        confirm: Cell::new(app.prefs.confirm),
        threshold: Cell::new(app.prefs.threshold),
    };
    let work = monitor_rect(owner).rcWork;
    let anchor = if owner.is_null() {
        work
    } else {
        window_rect(owner)
    };
    let height = card.kind.height();
    let width = card.kind.width();
    let x = ((anchor.left + anchor.right - width) / 2)
        .clamp(work.left, (work.right - width).max(work.left));
    let y = ((anchor.top + anchor.bottom - height) / 2)
        .clamp(work.top, (work.bottom - height).max(work.top));
    let window = CreateWindowExW(
        WS_EX_DLGMODALFRAME,
        name.as_ptr(),
        wide(card.kind.title()).as_ptr(),
        WS_POPUP | WS_CLIPCHILDREN,
        x,
        y,
        width,
        height,
        owner,
        null_mut(),
        class.hInstance,
        (&card as *const Card<'_>).cast(),
    );
    if window.is_null() {
        return Choice::Cancel;
    }
    set_text(window, card.kind.title());
    let rgn = CreateRoundRectRgn(0, 0, width + 1, height + 1, 30, 30);
    if SetWindowRgn(window, rgn, 1) == 0 {
        DeleteObject(rgn);
    }
    add_button(window, DISMISS, "Закрыть", width - 48, 10, 31, 31);
    match card.kind {
        CardKind::Connect { can_import, .. } => {
            add_button(window, BROWSER, "Открыть вход в браузере", 29, 164, 382, 32);
            let import = add_button(
                window,
                IMPORT_NOW,
                "Импортировать из Codex",
                29,
                283,
                382,
                32,
            );
            EnableWindow(import, can_import as i32);
            add_button(window, BACK, "Назад", 357, 354, 67, 32);
        }
        CardKind::Switch { .. } => {
            add_button(window, BACK, "Отмена", 113, 294, 77, 34);
            add_button(
                window,
                PROCEED,
                "Закрыть и войти в Codex",
                200,
                294,
                224,
                34,
            );
        }
        CardKind::Settings { .. } => card.make_settings_controls(window),
    }

    if !owner.is_null() {
        EnableWindow(owner, 0);
    }
    ShowWindow(window, SW_SHOW);
    SetForegroundWindow(window);
    SetFocus(GetDlgItem(window, card.kind.preferred()));
    let mut event = MSG::default();
    while IsWindow(window) != 0 {
        let result = GetMessageW(&mut event, null_mut(), 0, 0);
        if result <= 0 {
            if result == 0 {
                PostQuitMessage(event.wParam as i32);
            }
            break;
        }
        if event.message == WM_KEYDOWN && GetAncestor(event.hwnd, GA_ROOT) == window {
            if event.wParam == 27 {
                DestroyWindow(window);
                break;
            }
            if event.wParam == 13 {
                let selected = GetFocus();
                if !selected.is_null() && GetParent(selected) == window {
                    SendMessageW(selected, BM_CLICK, 0, 0);
                    continue;
                }
            }
        }
        if IsDialogMessageW(window, &event) == 0 {
            TranslateMessage(&event);
            DispatchMessageW(&event);
        }
    }
    if IsWindow(window) != 0 {
        DestroyWindow(window);
    }
    if !owner.is_null() {
        EnableWindow(owner, 1);
        SetForegroundWindow(owner);
    }
    card.result.into_inner()
}

unsafe fn add_button(window: HWND, id: i32, text: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
    let button = child(window, "BUTTON", text, id, BS_OWNERDRAW as u32 | WS_TABSTOP);
    MoveWindow(button, x, y, w, h, 0);
    button
}

unsafe extern "system" fn dialog_proc(wnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let create = &*(lp as *const CREATESTRUCTW);
            SetWindowLongPtrW(wnd, GWLP_USERDATA, create.lpCreateParams as isize);
            return 1;
        }
        WM_NCCALCSIZE | WM_NCPAINT => return 0,
        WM_NCACTIVATE => return DefWindowProcW(wnd, msg, wp, -1),
        WM_ERASEBKGND => return 1,
        _ => {}
    }
    if let Some(card) = (GetWindowLongPtrW(wnd, GWLP_USERDATA) as *const Card<'_>).as_ref() {
        match msg {
            WM_PAINT => {
                card.paint(wnd);
                return 0;
            }
            WM_DRAWITEM if lp != 0 => {
                let item = &*(lp as *const DRAWITEMSTRUCT);
                if item.CtlID as i32 == ACCOUNTS {
                    card.draw_account(item);
                } else {
                    card.button(item);
                }
                return 1;
            }
            WM_MEASUREITEM if lp != 0 => {
                (*(lp as *mut MEASUREITEMSTRUCT)).itemHeight = 43;
                return 1;
            }
            WM_CTLCOLORLISTBOX => return GetStockObject(WHITE_BRUSH) as LRESULT,
            WM_COMMAND => {
                let action = (wp & 0xffff) as i32;
                let choice = match action {
                    BROWSER => Choice::Browser,
                    IMPORT_NOW => Choice::Import,
                    PROCEED => Choice::Switch,
                    BACK | DISMISS => Choice::Cancel,
                    ALERT_TOGGLE | STARTUP_TOGGLE | CONFIRM_TOGGLE => {
                        let state = match action {
                            ALERT_TOGGLE => &card.notify,
                            STARTUP_TOGGLE => &card.auto_start,
                            _ => &card.confirm,
                        };
                        state.set(!state.get());
                        card.sync_toggle(wnd, action);
                        return 0;
                    }
                    LEVEL..=211 => {
                        card.threshold.set([5, 10, 20][(action - LEVEL) as usize]);
                        for id in LEVEL..=211 {
                            InvalidateRect(GetDlgItem(wnd, id), null(), 0);
                        }
                        return 0;
                    }
                    SAVE => Choice::SaveSettings {
                        notify: card.notify.get(),
                        confirm: card.confirm.get(),
                        threshold: card.threshold.get(),
                        startup: card.auto_start.get(),
                    },
                    EDIT_ACCOUNT | RENEW_ACCOUNT | REMOVE_ACCOUNT => {
                        let index = SendMessageW(GetDlgItem(wnd, ACCOUNTS), LB_GETCURSEL, 0, 0);
                        if index < 0 {
                            return 0;
                        }
                        let command = match action {
                            EDIT_ACCOUNT => RENAME,
                            RENEW_ACCOUNT => REAUTH,
                            _ => REMOVE,
                        };
                        Choice::AccountAction {
                            index: index as usize,
                            command,
                        }
                    }
                    DEMO_NOTICE => Choice::Notice,
                    _ => return 0,
                };
                card.result.set(choice);
                DestroyWindow(wnd);
                return 0;
            }
            WM_CLOSE => {
                DestroyWindow(wnd);
                return 0;
            }
            _ => {}
        }
    }
    DefWindowProcW(wnd, msg, wp, lp)
}

impl Card<'_> {
    unsafe fn paint(&self, window: HWND) {
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(window, &mut paint);
        let frame = client(window);
        fill(dc, frame, BG);
        rounded(dc, frame, WHITE, LINE, 30);
        let f = &self.app.fonts;
        match self.kind {
            CardKind::Connect { can_import, .. } => {
                DrawIconEx(dc, 16, 12, self.app.icon, 29, 29, 0, null_mut(), DI_NORMAL);
                draw_text(
                    dc,
                    f.heading,
                    self.kind.title(),
                    rect(59, 11, 387, 42),
                    INK,
                    0,
                );
                fill(dc, rect(1, 52, 439, 53), LINE);
                draw_text(
                    dc,
                    f.body,
                    "Выберите, как добавить аккаунт в CDX.",
                    rect(17, 62, 422, 93),
                    MUTED,
                    0,
                );
                rounded(dc, rect(16, 103, 424, 209), WHITE, LINE, 20);
                draw_text(
                    dc,
                    f.heading,
                    "Подключить через браузер",
                    rect(29, 111, 411, 135),
                    INK,
                    0,
                );
                draw_text(
                    dc,
                    f.small,
                    "Войдите в нужный аккаунт ChatGPT.",
                    rect(29, 135, 411, 154),
                    MUTED,
                    0,
                );
                rounded(dc, rect(16, 219, 424, 329), WHITE, LINE, 20);
                draw_text(
                    dc,
                    f.heading,
                    "Добавить текущий из Codex",
                    rect(29, 228, 287, 250),
                    INK,
                    0,
                );
                let (label, ink, background) = if can_import {
                    ("Сессия найдена", GREEN, GREEN_BG)
                } else {
                    ("Сессии нет", MUTED, NEUTRAL)
                };
                pill(
                    dc,
                    f.small,
                    label,
                    rect(294, 228, 409, 250),
                    ink,
                    background,
                );
                draw_text(
                    dc,
                    f.small,
                    "Используйте аккаунт, уже открытый в Codex.",
                    rect(29, 252, 411, 273),
                    MUTED,
                    0,
                );
                fill(dc, rect(1, 346, 439, 347), LINE);
                draw_text(
                    dc,
                    f.small,
                    "Учётные данные защищены средствами Windows",
                    rect(16, 353, 348, 386),
                    MUTED,
                    0,
                );
            }
            CardKind::Switch {
                current,
                target,
                quick,
            } => {
                draw_text(
                    dc,
                    f.heading,
                    "Войти в Codex под другим профилем?",
                    rect(17, 15, 385, 43),
                    INK,
                    0,
                );
                let caption = if quick {
                    "Выбран профиль с наибольшим доступным остатком"
                } else {
                    "Требуется перезапуск приложения Codex"
                };
                draw_text(dc, f.body, caption, rect(17, 45, 418, 70), MUTED, 0);
                rounded(dc, rect(16, 82, 424, 217), SELECTED, LINE, 20);
                self.route(dc, current, 91, "Сейчас открыт", false);
                fill(dc, rect(17, 147, 423, 148), LINE);
                self.route(dc, Some(target), 153, "Откроется в Codex", true);
                draw_text(
                    dc,
                    f.small,
                    "Завершите запущенные задачи перед переключением.",
                    rect(17, 224, 423, 247),
                    MUTED,
                    0,
                );
                draw_text(
                    dc,
                    f.small,
                    "Учётные данные защищены средствами Windows.",
                    rect(17, 249, 423, 272),
                    MUTED,
                    0,
                );
                fill(dc, rect(1, 284, 439, 285), LINE);
            }
            CardKind::Settings { .. } => self.paint_settings(dc),
        }
        EndPaint(window, &paint);
    }

    unsafe fn route(
        &self,
        dc: HDC,
        profile: Option<&Profile>,
        y: i32,
        caption: &str,
        target: bool,
    ) {
        let f = &self.app.fonts;
        avatar(dc, f, profile, rect(33, y + 9, 68, y + 44), target);
        draw_text(dc, f.small, caption, rect(81, y + 4, 361, y + 24), MUTED, 0);
        draw_text(
            dc,
            f.title,
            profile.map_or("Нет сохранённого профиля", Profile::title),
            rect(81, y + 23, 358, y + 46),
            INK,
            0,
        );
        if let Some(profile) = profile {
            if let Some(limit) = self.app.visible_limit(profile, None) {
                self.app
                    .quota_badge(dc, profile, limit, rect(365, y + 15, 408, y + 38));
            }
        }
    }

    unsafe fn button(&self, item: &DRAWITEMSTRUCT) {
        let dc = item.hDC;
        let r = item.rcItem;
        let id = item.CtlID as i32;
        if matches!(id, ALERT_TOGGLE | STARTUP_TOGGLE | CONFIRM_TOGGLE) {
            let state = match id {
                ALERT_TOGGLE => self.notify.get(),
                STARTUP_TOGGLE => self.auto_start.get(),
                _ => self.confirm.get(),
            };
            fill(dc, r, WHITE);
            let color = if state { INK } else { LINE };
            rounded(
                dc,
                rect(r.left + 2, r.top + 1, r.right - 2, r.bottom - 1),
                color,
                color,
                22,
            );
            let x = if state { r.right - 22 } else { r.left + 6 };
            rounded(dc, rect(x, r.top + 4, x + 16, r.top + 20), WHITE, WHITE, 16);
            if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
                focus_ring(dc, r);
            }
            return;
        }
        let primary = matches!(id, BROWSER | PROCEED | SAVE)
            || (LEVEL..=211).contains(&id)
                && [5, 10, 20][(id - LEVEL) as usize] == self.threshold.get();
        let disabled = item.itemState & ODS_DISABLED != 0;
        let pressed = item.itemState & ODS_SELECTED != 0;
        let color = if disabled {
            NEUTRAL
        } else if primary {
            if pressed {
                rgb(44, 44, 44)
            } else {
                rgb(0, 0, 0)
            }
        } else if pressed {
            SELECTED
        } else {
            WHITE
        };
        fill(dc, r, WHITE);
        rounded(
            dc,
            rect(r.left + 1, r.top + 1, r.right - 1, r.bottom - 1),
            color,
            if primary || id == DISMISS {
                color
            } else {
                LINE
            },
            15,
        );
        let (font, caption) = if id == DISMISS {
            (self.app.fonts.small_symbols, "\u{e8bb}".into())
        } else {
            (self.app.fonts.title, control_text(item.hwndItem))
        };
        draw_text(
            dc,
            font,
            &caption,
            rect(r.left + 5, r.top, r.right - 5, r.bottom),
            if disabled {
                MUTED
            } else if primary {
                WHITE
            } else {
                INK
            },
            DT_CENTER,
        );
        if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
            focus_ring(dc, rect(r.left + 4, r.top + 3, r.right - 4, r.bottom - 3));
        }
    }

    unsafe fn make_settings_controls(&self, window: HWND) {
        for (id, y) in [
            (ALERT_TOGGLE, 75),
            (STARTUP_TOGGLE, 209),
            (CONFIRM_TOGGLE, 259),
        ] {
            add_button(window, id, "", 412, y, 42, 24);
            self.sync_toggle(window, id);
        }
        EnableWindow(
            GetDlgItem(window, STARTUP_TOGGLE),
            (!self.app.store.demo) as i32,
        );
        for (i, level) in [5, 10, 20].iter().enumerate() {
            add_button(
                window,
                LEVEL + i as i32,
                &format!("{level}%"),
                280 + 58 * i as i32,
                116,
                53,
                30,
            );
        }
        let list = child(
            window,
            "LISTBOX",
            "",
            ACCOUNTS,
            LBS_OWNERDRAWFIXED as u32 | LBS_HASSTRINGS as u32 | WS_VSCROLL | WS_TABSTOP,
        );
        MoveWindow(list, 18, 353, 435, 135, 0);
        SendMessageW(list, LB_SETITEMHEIGHT, 0, 43);
        for profile in &self.app.store.profiles {
            SendMessageW(
                list,
                LB_ADDSTRING,
                0,
                wide(profile.title()).as_ptr() as isize,
            );
        }
        let current = self
            .app
            .store
            .profiles
            .iter()
            .position(|p| Some(&p.id) == self.app.selected.as_ref())
            .unwrap_or(0);
        SendMessageW(list, LB_SETCURSEL, current, 0);
        for (id, caption, x, width) in [
            (EDIT_ACCOUNT, "Переименовать", 16, 138),
            (RENEW_ACCOUNT, "Подключить повторно", 162, 176),
            (REMOVE_ACCOUNT, "Удалить", 346, 108),
        ] {
            let button = add_button(window, id, caption, x, 497, width, 30);
            EnableWindow(button, (!self.app.store.profiles.is_empty()) as i32);
        }
        if self.app.store.demo {
            add_button(window, DEMO_NOTICE, "Уведомление", 220, 545, 130, 32);
        }
        add_button(window, SAVE, "Готово", 358, 544, 96, 34);
    }

    unsafe fn sync_toggle(&self, window: HWND, id: i32) {
        let (name, state) = match id {
            ALERT_TOGGLE => ("Уведомления о лимите", self.notify.get()),
            STARTUP_TOGGLE => ("Запускать вместе с Windows", self.auto_start.get()),
            _ => ("Подтверждать перезапуск Codex", self.confirm.get()),
        };
        let button = GetDlgItem(window, id);
        set_text(
            button,
            &format!(
                "{name}, {}",
                if state {
                    "включено"
                } else {
                    "выключено"
                }
            ),
        );
        InvalidateRect(button, null(), 0);
    }

    unsafe fn paint_settings(&self, dc: HDC) {
        let f = &self.app.fonts;
        DrawIconEx(dc, 16, 12, self.app.icon, 29, 29, 0, null_mut(), DI_NORMAL);
        draw_text(
            dc,
            f.heading,
            self.kind.title(),
            rect(59, 11, 412, 42),
            INK,
            0,
        );
        for y in [52, 160, 306, 535] {
            fill(dc, rect(1, y, 471, y + 1), LINE);
        }
        for (text, y) in [
            ("Уведомления о лимите", 61),
            ("Система и переключение", 169),
            ("Сохранённые аккаунты", 317),
        ] {
            draw_text(dc, f.heading, text, rect(16, y, 276, y + 24), INK, 0);
        }
        for (text, y) in [
            ("Предупреждать, когда у активного аккаунта мало лимита.", 86),
            ("Открывать CDX в системном трее", 222),
            ("Показывать подтверждение перед сменой аккаунта", 274),
        ] {
            draw_text(dc, f.small, text, rect(16, y, 400, y + 19), MUTED, 0);
        }
        for (text, y) in [
            ("Порог предупреждения", 120),
            ("Запускать вместе с Windows", 202),
            ("Подтверждать перезапуск Codex", 254),
        ] {
            draw_text(dc, f.title, text, rect(16, y, 398, y + 20), INK, 0);
        }
        pill(
            dc,
            f.small,
            "Защищено Windows DPAPI",
            rect(284, 318, 454, 340),
            MUTED,
            NEUTRAL,
        );
        rounded(dc, rect(16, 350, 455, 490), WHITE, LINE, 15);
        draw_text(
            dc,
            f.mono,
            "CDX · Open Source",
            rect(16, 547, 207, 578),
            MUTED,
            0,
        );
    }

    unsafe fn draw_account(&self, item: &DRAWITEMSTRUCT) {
        let dc = item.hDC;
        let r = item.rcItem;
        fill(dc, r, WHITE);
        let Some(p) = self.app.store.profiles.get(item.itemID as usize) else {
            return;
        };
        if item.itemState & ODS_SELECTED != 0 {
            rounded(
                dc,
                rect(r.left + 1, r.top + 1, r.right - 1, r.bottom - 1),
                SELECTED,
                SELECTED,
                12,
            );
        }
        draw_text(
            dc,
            self.app.fonts.title,
            p.title(),
            rect(r.left + 11, r.top + 3, r.right - 10, r.top + 23),
            INK,
            0,
        );
        draw_text(
            dc,
            self.app.fonts.small,
            p.email.as_deref().unwrap_or(""),
            rect(r.left + 11, r.top + 23, r.right - 10, r.bottom - 3),
            MUTED,
            0,
        );
        if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
            focus_ring(dc, r);
        }
    }
}

pub(super) struct Notice {
    window: HWND,
    _data: Box<NoticeData>,
}

struct NoticeData {
    main: HWND,
    title: String,
    profile: String,
    reset: String,
    font: HFONT,
    small: HFONT,
    title_font: HFONT,
    symbols: HFONT,
    icon: HICON,
}

impl Notice {
    pub(super) unsafe fn show(
        app: &App,
        profile: &Profile,
        limit: &Limit,
        now: u64,
    ) -> Option<Self> {
        let class_name = wide("CDX.Native.LimitNotice");
        let class = WNDCLASSW {
            lpfnWndProc: Some(notice_proc),
            hInstance: GetModuleHandleW(null()),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class_name.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&class);
        let data = Box::new(NoticeData {
            main: app.main.wnd,
            title: format!("Осталось меньше {}% лимита", app.prefs.threshold),
            profile: format!("{} · осталось {}", profile.title(), limit.percent()),
            reset: limit.reset.map_or_else(
                || "Время сброса неизвестно".into(),
                |_| format!("Сброс через {}", compact_reset(limit, now)),
            ),
            font: app.fonts.body,
            small: app.fonts.small,
            title_font: app.fonts.heading,
            symbols: app.fonts.symbols,
            icon: app.icon,
        });
        let work = monitor_rect(null_mut()).rcWork;
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            wide("CDX — Уведомление").as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            work.right - 386,
            work.bottom - 192,
            368,
            176,
            null_mut(),
            null_mut(),
            class.hInstance,
            (&*data as *const NoticeData).cast(),
        );
        if window.is_null() {
            return None;
        }
        set_text(window, "CDX — Уведомление");
        let rgn = CreateRoundRectRgn(0, 0, 369, 177, 30, 30);
        if SetWindowRgn(window, rgn, 1) == 0 {
            DeleteObject(rgn);
        }
        add_button(window, DISMISS, "Скрыть уведомление", 325, 10, 30, 30);
        add_button(
            window,
            SHOW_PROFILES,
            "Открыть список профилей",
            16,
            126,
            336,
            35,
        );
        ShowWindow(window, SW_SHOWNOACTIVATE);
        SetTimer(window, 1, 16000, None);
        Some(Self {
            window,
            _data: data,
        })
    }
}

impl Drop for Notice {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.window) != 0
                && GetWindowLongPtrW(self.window, GWLP_USERDATA)
                    == (&*self._data as *const NoticeData) as isize
            {
                DestroyWindow(self.window);
            }
        }
    }
}

unsafe extern "system" fn notice_proc(wnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let create = &*(lp as *const CREATESTRUCTW);
            SetWindowLongPtrW(wnd, GWLP_USERDATA, create.lpCreateParams as isize);
            return 1;
        }
        WM_NCCALCSIZE | WM_NCPAINT => return 0,
        WM_NCACTIVATE => return DefWindowProcW(wnd, msg, wp, -1),
        WM_ERASEBKGND => return 1,
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        _ => {}
    }
    if let Some(data) = (GetWindowLongPtrW(wnd, GWLP_USERDATA) as *const NoticeData).as_ref() {
        match msg {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(wnd, &mut paint);
                let bounds = client(wnd);
                fill(dc, bounds, BG);
                rounded(dc, bounds, WHITE, LINE, 30);
                DrawIconEx(dc, 16, 13, data.icon, 23, 23, 0, null_mut(), DI_NORMAL);
                draw_text(
                    dc,
                    data.small,
                    "CDX · Сейчас",
                    rect(45, 10, 316, 39),
                    MUTED,
                    0,
                );
                pill(
                    dc,
                    data.symbols,
                    "\u{e7ba}",
                    rect(16, 53, 51, 88),
                    AMBER,
                    AMBER_BG,
                );
                draw_text(
                    dc,
                    data.title_font,
                    &data.title,
                    rect(62, 44, 350, 71),
                    INK,
                    0,
                );
                draw_text(
                    dc,
                    data.font,
                    &data.profile,
                    rect(62, 71, 351, 95),
                    MUTED,
                    0,
                );
                draw_text(
                    dc,
                    data.small,
                    &data.reset,
                    rect(62, 94, 351, 113),
                    MUTED,
                    0,
                );
                EndPaint(wnd, &paint);
                return 0;
            }
            WM_DRAWITEM if lp != 0 => {
                let item = &*(lp as *const DRAWITEMSTRUCT);
                let r = item.rcItem;
                let dc = item.hDC;
                fill(dc, r, WHITE);
                if item.CtlID as i32 == SHOW_PROFILES {
                    let color = if item.itemState & ODS_SELECTED != 0 {
                        rgb(47, 45, 47)
                    } else {
                        rgb(0, 0, 0)
                    };
                    rounded(dc, r, color, color, 16);
                    draw_text(
                        dc,
                        data.font,
                        "Открыть список профилей",
                        r,
                        WHITE,
                        DT_CENTER,
                    );
                } else {
                    draw_text(dc, data.symbols, "\u{e8bb}", r, MUTED, DT_CENTER);
                }
                return 1;
            }
            WM_COMMAND => {
                if (wp & 0xffff) as i32 == SHOW_PROFILES {
                    PostMessageW(data.main, WM_COMMAND, OPEN as usize, 0);
                }
                DestroyWindow(wnd);
                return 0;
            }
            WM_TIMER => {
                let mut point = POINT::default();
                GetCursorPos(&mut point);
                let area = window_rect(wnd);
                if point.x < area.left
                    || point.x >= area.right
                    || point.y < area.top
                    || point.y >= area.bottom
                {
                    DestroyWindow(wnd);
                }
                return 0;
            }
            WM_CLOSE => {
                DestroyWindow(wnd);
                return 0;
            }
            _ => {}
        }
    }
    DefWindowProcW(wnd, msg, wp, lp)
}
