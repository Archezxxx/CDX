use super::*;

struct Colors {
    base: COLORREF,
    panel: COLORREF,
    track: COLORREF,
    text: COLORREF,
    muted: COLORREF,
    accent: COLORREF,
    warning: COLORREF,
    on_accent: COLORREF,
}

impl Preferences {
    fn widget_colors(&self) -> Colors {
        if self.widget_dark {
            Colors {
                base: rgb(22, 26, 31),
                panel: rgb(36, 42, 49),
                track: rgb(59, 68, 77),
                text: rgb(244, 247, 249),
                muted: rgb(174, 187, 198),
                accent: rgb(117, 228, 195),
                warning: rgb(255, 190, 107),
                on_accent: rgb(9, 46, 39),
            }
        } else {
            Colors {
                base: rgb(251, 252, 253),
                panel: rgb(234, 240, 242),
                track: rgb(204, 215, 220),
                text: rgb(21, 33, 40),
                muted: rgb(74, 92, 102),
                accent: rgb(7, 116, 96),
                warning: rgb(174, 82, 6),
                on_accent: WHITE,
            }
        }
    }

    fn widget_alpha(&self) -> u8 {
        ((100 - self.widget_transparency.min(70) as u16) * 255 / 100) as u8
    }
}

unsafe fn meter(
    dc: HDC,
    x: i32,
    y: i32,
    width: i32,
    percent: f64,
    color: COLORREF,
    track: COLORREF,
) {
    let bar = |length| rect(x, y, x + length, y + 5);
    rounded(dc, bar(width), track, track, 5);
    if percent > 0.0 {
        let length = (percent.min(100.0) * width as f64 / 100.0).round() as i32;
        rounded(dc, bar(length.max(4)), color, color, 5);
    }
}

impl App {
    pub(super) unsafe fn edit_widget(&mut self, id: i32) {
        let prefs = &mut self.prefs;
        match id {
            WIDGET_EDIT => self.widget_editing = !self.widget_editing,
            WIDGET_DONE => self.widget_editing = false,
            WIDGET_THEME => prefs.widget_dark = !prefs.widget_dark,
            WIDGET_SYSTEM => prefs.widget_system = !prefs.widget_system,
            WIDGET_ACTIVE => prefs.widget_active_only = !prefs.widget_active_only,
            WIDGET_LESS => prefs.widget_transparency = prefs.widget_transparency.saturating_sub(5),
            WIDGET_MORE => {
                prefs.widget_transparency = prefs.widget_transparency.saturating_add(5).min(70)
            }
            _ => return,
        }
        if id != WIDGET_EDIT && id != WIDGET_DONE {
            self.save_settings();
        }
        if id == WIDGET_SYSTEM {
            self.update_monitor();
        }
        if id == WIDGET_ACTIVE {
            self.relist();
        } else {
            self.layout_widget();
        }
    }

    pub(super) unsafe fn layout_widget(&self) {
        let Some(view) = &self.widget else { return };
        let prefs = &self.prefs;
        let editing = self.widget_editing;
        let rows = self.widget_rows.len().clamp(1, 3) as i32;
        let top = if prefs.widget_system { 126 } else { 48 };
        let width = 356;
        let height = if editing {
            278
        } else {
            top + rows * WIDGET_ROW_HEIGHT + 76
        };
        let (x, y) = prefs.widget_position.unwrap_or_else(|| {
            let area = monitor_rect(view.wnd).rcWork;
            (area.right - width - 14, area.top + 16)
        });
        let mut info = MONITORINFO {
            cbSize: mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let point = POINT {
            x: x.saturating_add(width / 2),
            y: y.saturating_add(20),
        };
        GetMonitorInfoW(MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST), &mut info);
        let work = info.rcWork;
        let left = x.min(work.right - width).max(work.left);
        let upper = y.min(work.bottom - height).max(work.top);
        set_bounds(view.wnd, rect(left, upper, left + width, upper + height));
        SetLayeredWindowAttributes(view.wnd, 0, prefs.widget_alpha(), LWA_ALPHA);
        view.layout(true, false, false, None);
        view.place(WIDGET_CLOSE, width - 43, 10, 30, 30);
        view.place(WIDGET_EDIT, width - 79, 10, 30, 30);
        let show = |control, visible| {
            ShowWindow(control, if visible { SW_SHOWNA } else { SW_HIDE });
        };
        show(view.list, !editing && !self.widget_rows.is_empty());
        for &(id, control) in &view.buttons {
            match id {
                WIDGET_THEME..=WIDGET_DONE => show(control, editing),
                OPEN | QUICK => show(control, !editing),
                _ => {}
            }
        }
        if editing {
            view.place(WIDGET_THEME, 15, 52, width - 30, 38);
            view.place(WIDGET_LESS, 211, 96, 33, 32);
            view.place(WIDGET_MORE, 308, 96, 33, 32);
            view.place(WIDGET_SYSTEM, 15, 134, width - 30, 38);
            view.place(WIDGET_ACTIVE, 15, 177, width - 30, 38);
            view.place(WIDGET_DONE, 15, 227, width - 30, 36);
            EnableWindow(
                view.button(WIDGET_LESS),
                (prefs.widget_transparency > 0) as i32,
            );
            EnableWindow(
                view.button(WIDGET_MORE),
                (prefs.widget_transparency < 70) as i32,
            );
        } else {
            MoveWindow(view.list, 13, top, width - 26, rows * WIDGET_ROW_HEIGHT, 0);
            view.place(OPEN, 15, height - 50, 105, 36);
            view.place(QUICK, 128, height - 50, width - 143, 36);
        }
        RedrawWindow(
            view.wnd,
            null(),
            null_mut(),
            RDW_INVALIDATE | RDW_ALLCHILDREN,
        );
    }

    pub(super) unsafe fn paint_widget(&self, dc: HDC, r: RECT) {
        let c = self.prefs.widget_colors();
        let f = &self.fonts;
        fill(dc, r, c.base);
        paint::shape(dc, r, 34, None, Some(c.track));
        DrawIconEx(dc, 16, 12, self.icon, 26, 26, 0, null_mut(), DI_NORMAL);
        let title = if self.widget_editing {
            "Настройка виджета"
        } else {
            "Лимиты Codex"
        };
        draw_text(dc, f.heading, title, rect(52, 8, 272, 41), c.text, 0);
        if self.widget_editing {
            draw_text(
                dc,
                f.body,
                "Прозрачность",
                rect(27, 96, 200, 128),
                c.text,
                0,
            );
            draw_text(
                dc,
                f.title,
                &format!("{}%", self.prefs.widget_transparency),
                rect(245, 96, 307, 128),
                c.text,
                DT_CENTER,
            );
            return;
        }
        if self.prefs.widget_system {
            rounded(dc, rect(15, 50, 341, 121), c.panel, c.panel, 22);
            let snapshot = &self.snapshot;
            for (i, (label, value)) in [
                ("ЦП", snapshot.cpu),
                ("ОЗУ", snapshot.memory),
                ("GPU", snapshot.gpu),
            ]
            .into_iter()
            .enumerate()
            {
                let x = 27 + i as i32 * 105;
                let percent = value.map_or_else(|| "—".into(), |v| format!("{v}%"));
                draw_text(dc, f.small, label, rect(x, 56, x + 38, 78), c.muted, 0);
                draw_text(
                    dc,
                    f.title,
                    &percent,
                    rect(x + 38, 56, x + 91, 78),
                    c.text,
                    DT_RIGHT,
                );
                meter(dc, x, 80, 91, value.unwrap_or(0) as f64, c.accent, c.track);
            }
            let temp = |n: Option<i32>| n.map_or_else(|| "н/д".into(), |t| format!("{t} °C"));
            let pc = format!("Термозона ПК  {}", temp(snapshot.zone_celsius));
            let gpu = format!("GPU  {}", temp(snapshot.gpu_celsius.map(|t| t as i32)));
            draw_text(dc, f.small, &pc, rect(27, 90, 226, 113), c.muted, 0);
            draw_text(
                dc,
                f.small,
                &gpu,
                rect(226, 90, 328, 113),
                c.muted,
                DT_RIGHT,
            );
        }
        if self.widget_rows.is_empty() {
            let message = if self.store.profiles.is_empty() {
                "Подключите аккаунт в CDX"
            } else {
                "Выберите активный профиль в CDX"
            };
            draw_text(
                dc,
                f.body,
                message,
                rect(16, r.bottom - 140, 340, r.bottom - 76),
                c.muted,
                DT_CENTER,
            );
        }
        draw_text(
            dc,
            f.small,
            &self.status,
            rect(18, r.bottom - 74, 338, r.bottom - 54),
            c.muted,
            0,
        );
    }

    pub(super) unsafe fn draw_widget_row(&self, item: &DRAWITEMSTRUCT) {
        let c = self.prefs.widget_colors();
        let dc = item.hDC;
        let r = item.rcItem;
        fill(dc, r, c.base);
        let Some((index, bucket)) = self.widget_rows.get(item.itemID as usize) else {
            return;
        };
        let profile = &self.store.profiles[*index];
        let active = profile.id == self.store.active && bucket.is_none();
        let y = r.top;
        let right = r.right - 6;
        let title = match bucket {
            Some(name) => format!("{} · {name}", profile.title()),
            None => profile.title().to_owned(),
        };
        let mut end = right;
        if active {
            end -= 65;
            draw_text(
                dc,
                self.fonts.small,
                "Активен",
                rect(end, y + 3, right, y + 25),
                c.accent,
                DT_RIGHT,
            );
        }
        draw_text(
            dc,
            self.fonts.title,
            &title,
            rect(6, y + 3, end, y + 25),
            c.text,
            0,
        );
        let now = unix_now();
        let limits: Vec<_> = profile
            .limits
            .iter()
            .filter(|l| l.bucket == *bucket)
            .collect();
        if limits.is_empty() || profile.problem.is_some() {
            draw_text(
                dc,
                self.fonts.small,
                &describe(profile, bucket.as_deref(), now),
                rect(6, y + 26, right, y + 51),
                c.muted,
                0,
            );
            return;
        }
        let width = (right + 8) / limits.len() as i32 - 14;
        for (i, l) in limits.iter().enumerate() {
            let x = 6 + (width + 14) * i as i32;
            let color = if l.remaining < f64::from(self.prefs.threshold) {
                c.warning
            } else {
                c.accent
            };
            let label = format!("{}  {}", l.period(), l.percent());
            let reset = match l.reset {
                None => "—".to_owned(),
                Some(t) if t <= now => "обновление".to_owned(),
                _ => compact_reset(l, now),
            };
            draw_text(
                dc,
                self.fonts.small,
                &label,
                rect(x, y + 24, x + width / 2, y + 45),
                c.text,
                0,
            );
            draw_text(
                dc,
                self.fonts.small,
                &reset,
                rect(x + width / 2, y + 24, x + width, y + 45),
                c.muted,
                DT_RIGHT,
            );
            meter(dc, x, y + 48, width, l.remaining, color, c.track);
        }
    }

    pub(super) unsafe fn draw_widget_button(&self, item: &DRAWITEMSTRUCT) {
        let c = self.prefs.widget_colors();
        let dc = item.hDC;
        let r = item.rcItem;
        let id = item.CtlID as i32;
        let pressed = item.itemState & ODS_SELECTED != 0;
        let disabled = item.itemState & ODS_DISABLED != 0;
        let primary = matches!(id, QUICK | WIDGET_DONE) && !disabled;
        let color = if primary {
            c.on_accent
        } else if disabled {
            c.muted
        } else {
            c.text
        };
        let bg = if pressed {
            c.track
        } else if primary {
            c.accent
        } else {
            c.panel
        };
        fill(dc, r, c.base);
        rounded(
            dc,
            r,
            bg,
            bg,
            if matches!(id, WIDGET_CLOSE | WIDGET_EDIT) {
                30
            } else {
                18
            },
        );
        let f = &self.fonts;
        let caption = control_text(item.hwndItem);
        match id {
            WIDGET_CLOSE | WIDGET_EDIT | WIDGET_LESS | WIDGET_MORE => {
                let icon = match id {
                    WIDGET_CLOSE => "\u{e8bb}",
                    WIDGET_EDIT => "\u{e713}",
                    WIDGET_LESS => "\u{e738}",
                    _ => "\u{e710}",
                };
                draw_text(
                    dc,
                    if id == WIDGET_EDIT {
                        f.symbols
                    } else {
                        f.small_symbols
                    },
                    icon,
                    r,
                    color,
                    DT_CENTER,
                );
            }
            WIDGET_THEME | WIDGET_SYSTEM | WIDGET_ACTIVE => {
                draw_text(
                    dc,
                    f.body,
                    &caption,
                    rect(12, 0, r.right - 82, r.bottom),
                    c.text,
                    0,
                );
                if id == WIDGET_THEME {
                    let name = if self.prefs.widget_dark {
                        "Тёмная"
                    } else {
                        "Светлая"
                    };
                    draw_text(
                        dc,
                        f.title,
                        name,
                        rect(r.right - 82, 0, r.right - 13, r.bottom),
                        c.accent,
                        DT_RIGHT,
                    );
                } else {
                    let on = if id == WIDGET_SYSTEM {
                        self.prefs.widget_system
                    } else {
                        self.prefs.widget_active_only
                    };
                    let track = if on { c.accent } else { c.track };
                    let x = r.right - 50;
                    rounded(dc, rect(x, 9, x + 37, 29), track, track, 20);
                    let dot = if on { x + 19 } else { x + 3 };
                    let knob = if on { c.on_accent } else { c.base };
                    rounded(dc, rect(dot, 12, dot + 15, 27), knob, knob, 15);
                }
            }
            _ => draw_text(
                dc,
                f.title,
                &caption,
                r,
                if pressed { c.text } else { color },
                DT_CENTER,
            ),
        }
    }
}
