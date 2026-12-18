#![windows_subsystem = "windows"]
mod elevation;
mod happ;
mod instance;
mod startup;
mod tg;
mod updates;
include!("backend.rs");
use eframe::egui::{self, *};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem, Submenu},
    TrayIcon, TrayIconBuilder, TrayIconEvent,
};
type Event = (String, serde_json::Value);
#[derive(Clone)]
struct AppHandle(PathBuf, Sender<Event>);
impl AppHandle {
    fn path(&self) -> &Self {
        self
    }
    fn app_local_data_dir(&self) -> std::io::Result<PathBuf> {
        Ok(self.0.clone())
    }
    fn emit(&self, k: &str, v: impl Serialize) -> Result<(), ()> {
        self.1
            .send((k.into(), serde_json::to_value(v).unwrap_or_default()))
            .map_err(|_| ())
    }
}
const GREEN: Color32 = Color32::from_rgb(34, 211, 146);
const MUTED: Color32 = Color32::from_rgb(158, 172, 194);
const PANEL: Color32 = Color32::from_rgb(22, 30, 44);
const BG: Color32 = Color32::from_rgb(11, 14, 20);
fn icon() -> IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../icons/128x128.png")).unwrap()
}
fn tray(items: &[StrategyItem]) -> Option<TrayIcon> {
    let m = Menu::new();
    for (id, title) in [
        ("show", "Открыть Zapret Personal"),
        ("toggle", "Включить / выключить Zapret"),
        ("tg", "TgWsProxy — включить / выключить"),
    ] {
        m.append(&MenuItem::with_id(id, title, true, None)).ok()?;
    }
    let sub = Submenu::new("Стратегия", true);
    for i in items {
        sub.append(&MenuItem::with_id(
            i.file_name.clone(),
            &i.display_name,
            true,
            None,
        ))
        .ok()?;
    }
    m.append(&sub).ok()?;
    m.append(&MenuItem::with_id("quit", "Выйти", true, None))
        .ok()?;
    let i = icon();
    TrayIconBuilder::new()
        .with_tooltip("Zapret Personal")
        .with_menu_on_left_click(false)
        .with_menu(Box::new(m))
        .with_icon(tray_icon::Icon::from_rgba(i.rgba, i.width, i.height).ok()?)
        .build()
        .ok()
}
struct Personal {
    app: AppHandle,
    s: Arc<AppState>,
    info: InitialState,
    rx: Receiver<Event>,
    tray: Option<TrayIcon>,
    page: usize,
    msg: String,
    report: String,
    busy: bool,
    services: [String; 2],
    filters: Option<FiltersState>,
    list: usize,
    content: String,
    entry: String,
    confirm: String,
    quit: bool,
    smoke: bool,
    frame: usize,
    startup: Option<bool>,
    offers: std::collections::VecDeque<updates::Offer>,
    checking: bool,

    update_note: String,
    installed_shell: bool,
    happ_mode: bool,
    hide_at_login: bool,
}
fn status(p: ProcessStatus) -> Result<String, String> {
    if let Some(e) = p.error {
        Err(e)
    } else {
        Ok(String::new())
    }
}
async fn command(
    cmd: &str,
    v: String,
    extra: String,
    a: AppHandle,
    s: Arc<AppState>,
) -> Result<String, String> {
    match cmd {
        "on" | "off" => {
            let enable = cmd == "on";
            tokio::task::spawn_blocking(move || startup::task(if enable { "on" } else { "off" }))
                .await
                .map_err(|e| e.to_string())??;
            let _ = a.emit("startup", enable);
            Ok(if enable {
                "Автозапуск включён. Не перемещайте этот EXE."
            } else {
                "Автозапуск выключен."
            }
            .into())
        }
        "happ" => {
            let (_, restarted) = restart_if_running(&a, &s).await;
            Ok(if restarted {
                "Стратегия перезапущена"
            } else {
                "Настройки сохранены"
            }
            .into())
        }
        "toggle" => {
            let enable = s.process.lock().unwrap().status().state != "running";
            status(toggle_zapret(enable, a, s).await?)
        }
        "strategy" => status(set_selected_strategy(v, a, s).await?),
        "auto" => start_autotest(a, s).map(|n| format!("Автоподбор · {} стратегий", n)),
        "probe" => {
            let r = check_services().await;
            let fmt = |p: probe::ServiceCheck| {
                if p.status == "online" {
                    format!("{} мс", p.latency_ms.unwrap_or_default())
                } else {
                    "Нет связи".into()
                }
            };
            let _ = a.emit("probe", [fmt(r.discord), fmt(r.youtube)]);
            Ok(String::new())
        }
        "game" => status(set_game_filter(v, a, s).await?.process),
        "ip" => status(set_ipset_filter(v, a, s).await?.process),
        "yt" => status(set_youtube_ws(v, a, s).await?.process),
        "discord" | "games" => status(
            set_active_fake(
                if cmd == "games" { "game" } else { "discord" }.into(),
                v,
                a,
                s,
            )
            .await?
            .process,
        ),
        "save" => {
            save_user_list_cmd(v, extra, a, s).await?;
            Ok("Список сохранён".into())
        }
        "add" => {
            let r = add_user_list_entry_cmd(v, extra, a.clone(), s).await?;
            let _ = a.emit("list", r.content);
            Ok("Список обновлён".into())
        }
        "diag" => {
            let _ = a.emit("report", run_diagnostics_cmd(s).await?.text_report);
            Ok("Диагностика завершена".into())
        }
        "cache" => Ok(clear_discord_cache_cmd().await?.message),
        "refresh" => Ok(update_ipset_cmd(a, s).await?.message),
        "folder" => {
            set_zapret_dir(v, a, s)?;
            Ok("Папка выбрана".into())
        }
        "bundle" => {
            use_bundled_zapret(a, s)?;
            Ok("Выбран встроенный пакет".into())
        }
        _ => Err("Неизвестное действие".into()),
    }
}
const KINDS: [&str; 3] = ["general", "exclude", "ipset_exclude"];
impl Personal {
    fn new(cc: &eframe::CreationContext, smoke: bool, signal: Option<instance::Signal>) -> Self {
        let ctx = &cc.egui_ctx;
        let mut style = (*ctx.style()).clone();
        style.visuals = Visuals::dark();
        style.visuals.panel_fill = BG;
        style.visuals.window_fill = PANEL;
        style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(35, 46, 64);
        style.visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(35, 46, 64);
        style.visuals.selection.bg_fill = Color32::from_rgb(17, 96, 77);
        style.visuals.override_text_color = Some(Color32::from_rgb(237, 243, 251));
        style.spacing.item_spacing = vec2(8., 9.);
        style.spacing.button_padding = vec2(10., 7.);
        style.spacing.interact_size.y = 30.;
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(15.));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(14.));
        ctx.set_style(style);
        let (tx, rx) = mpsc::channel();
        let base = if smoke || std::env::args().any(|a| a == "--tray-test") {
            std::env::temp_dir().join(format!("ZapretPersonalTest-{}", std::process::id()))
        } else {
            PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("ZapretPersonal")
        };
        let app = AppHandle(base.clone(), tx);
        let config_path = base.join("config.json");
        let bundled = ensure_bundled_ready(&app);
        let msg = bundled.as_ref().err().cloned().unwrap_or_default();
        let s = Arc::new(AppState {
            config: Arc::new(Mutex::new(load_config(&config_path))),
            config_path,
            bundled_dir: bundled.ok(),
            process: Default::default(),
            autotest: AutotestController::default(),
            is_admin: admin::is_elevated(),
        });
        let initial_strategy = s.config.lock().unwrap().last_strategy.clone();
        let info = get_initial_state(app.clone(), s.clone());
        let filters = get_filters_state(s.clone()).ok();
        if smoke {
            assert_eq!(info.strategies.len(), 24);
            assert!(filters.is_some());
            verify_launch_integrity(&app, &s, s.bundled_dir.as_deref().unwrap()).unwrap();
        }
        if !smoke {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(handle) = cc.window_handle() {
                if let RawWindowHandle::Win32(h) = handle.as_raw() {
                    let hwnd = h.hwnd.get();
                    if std::env::args().any(|a| a == "--tray-test") {
                        let tx = app.clone();
                        std::thread::spawn(move || {
                            use windows_sys::Win32::UI::WindowsAndMessaging::*;
                            let wait = |visible: bool| {
                                for _ in 0..80 {
                                    if (unsafe { IsWindowVisible(hwnd as _) != 0 }) == visible {
                                        return;
                                    }
                                    std::thread::sleep(Duration::from_millis(80));
                                }
                                std::process::exit(10 + visible as i32);
                            };
                            let login = std::env::args().any(|a| a == "--login-test");
                            if login {
                                std::thread::sleep(Duration::from_millis(1200));
                            } else {
                                wait(true);
                            }
                            if unsafe { GetWindowLongW(hwnd as _, GWL_STYLE) } as u32
                                & (WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX)
                                != 0
                            {
                                std::process::exit(12);
                            }
                            if !login {
                                unsafe {
                                    PostMessageW(hwnd as _, WM_CLOSE, 0, 0);
                                }
                            }
                            wait(false);
                            let child =
                                std::process::Command::new(std::env::current_exe().unwrap())
                                    .arg("--tray-test")
                                    .status()
                                    .unwrap();
                            if !child.success() {
                                std::process::exit(13);
                            }
                            wait(true);
                            std::thread::sleep(Duration::from_millis(500));
                            let _ = tx.emit("tray", "quit");
                        });
                    }
                    let wake = move || {
                        #[link(name = "user32")]
                        extern "system" {
                            fn ShowWindowAsync(hwnd: isize, cmd: i32) -> i32;
                        }
                        // Wake the native window even when egui has stopped painting.
                        unsafe {
                            ShowWindowAsync(hwnd, 9);
                        }
                    };
                    let tx = app.clone();
                    if !std::env::args().any(|v| v == "--tray-test") {
                        let notify = app.clone();
                        let state = s.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_secs(8)).await;
                            loop {
                                updates::check(notify.clone(), state.clone(), false, false, wake);
                                tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
                            }
                        });
                    }
                    if let Some(signal) = signal {
                        let tx = app.clone();
                        signal.listen(move || {
                            wake();
                            let _ = tx.emit("tray", "show");
                        });
                    }
                    MenuEvent::set_event_handler(Some(move |ev: MenuEvent| {
                        wake();
                        let _ = tx.emit("tray", ev.id.0);
                    }));
                    let tx = app.clone();
                    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| {
                        if matches!(
                            ev,
                            TrayIconEvent::Click {
                                button: tray_icon::MouseButton::Left,
                                button_state: tray_icon::MouseButtonState::Up,
                                ..
                            }
                        ) {
                            wake();
                            let _ = tx.emit("tray", "show");
                        }
                    }));
                }
            }
        }
        let tray = if smoke { None } else { tray(&info.strategies) };
        let happ_mode = s.config.lock().unwrap().happ;
        let mut w = Self {
            offers: Default::default(),
            checking: false,

            update_note: String::new(),
            installed_shell: false,
            happ_mode,
            startup: None,
            hide_at_login: false,
            app,
            s,
            rx,
            info,
            tray,
            page: 0,
            msg,
            report: String::new(),
            busy: false,
            services: ["—".into(), "—".into()],
            filters,
            list: 0,
            content: String::new(),
            entry: String::new(),
            confirm: String::new(),
            quit: false,
            smoke,
            frame: 0,
        };
        w.load_list();
        if std::env::args().any(|a| a == "--tray-test") {
            w.hide_at_login = std::env::args().any(|a| a == "--login-test") && w.tray.is_some();
            return w;
        }
        if !smoke {
            if w.s.config.lock().unwrap().tg {
                if let Err(e) = tg::set(true) {
                    w.msg = format!("TgWsProxy: {e}");
                    let _ = std::fs::write(w.s.config_path.with_file_name("tg-error.txt"), &w.msg);
                }
            }
            let arg = std::env::args_os().nth(1).unwrap_or_default();
            let a = w.app.clone();
            let state = w.s.clone();
            let mut prev = happ::adapters().unwrap_or_default();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(4)).await;
                    if let Ok(next) = happ::adapters() {
                        if next != prev && !state.autotest.running.load(Ordering::SeqCst) {
                            prev = next;
                            let active = state.config.lock().unwrap().happ;
                            if active && state.process.lock().unwrap().status().state == "running" {
                                let _ = restart_if_running(&a, &state).await;
                            }
                        }
                    }
                }
            });
            if arg != "--uac-enable" && arg != "--uac-disable" {
                let tx = w.app.clone();
                tokio::task::spawn_blocking(move || {
                    let _ = tx.emit("startup", startup::task("query").unwrap_or(false));
                });
            }
            if arg == "--startup" {
                if w.info.is_admin
                    && w.info.selected_strategy.is_some()
                    && initial_strategy == w.info.selected_strategy
                    && w.info.dir_error.is_none()
                {
                    w.hide_at_login = w.tray.is_some();
                    w.run("toggle", "");
                } else {
                    w.msg = "Не удалось восстановить стратегию. Проверьте права и папку.".into();
                }
            } else if let Some(action) = elevation::resume(&arg.to_string_lossy(), w.info.is_admin)
            {
                if action == "on" || action == "off" {
                    w.page = 3;
                }
                w.run(action, "");
            } else {
                w.probe();
            }
        }
        w
    }
    fn probe(&mut self) {
        if self.smoke {
            return;
        }
        self.services = ["…".into(), "…".into()];
        let a = self.app.clone();
        let s = self.s.clone();
        tokio::spawn(async move {
            let _ = command("probe", String::new(), String::new(), a, s).await;
        });
    }
    fn load_list(&mut self) {
        self.content = match get_user_list(KINDS[self.list].into(), self.s.clone()) {
            Ok(r) => r.content,
            Err(e) => {
                self.msg = e;
                String::new()
            }
        };
    }
    fn testing(&self) -> bool {
        self.s.autotest.running.load(Ordering::SeqCst)
    }
    fn run(&mut self, c: &'static str, v: &str) {
        if self.busy || self.testing() {
            return;
        }
        let s = self.s.clone();
        let a = self.app.clone();
        if !self.info.is_admin && !self.smoke {
            if let Some(flag) = elevation::flag(c) {
                self.busy = true;
                self.msg = "Ожидание подтверждения Windows…".into();
                tokio::task::spawn_blocking(move || match elevation::request(flag) {
                    Ok(()) => {
                        let _ = a.emit("elevated", true);
                    }
                    Err(e) => {
                        let _ = a.emit("uac-error", e);
                    }
                });
                return;
            }
        }
        let v = v.to_owned();
        let extra = if c == "save" {
            self.content.clone()
        } else {
            self.entry.clone()
        };
        self.busy = true;
        self.msg = "Выполняется…".into();
        tokio::spawn(async move {
            let r = command(c, v, extra, a.clone(), s).await;
            let _ = a.emit("done", (c, r.unwrap_or_else(|e| e)));
        });
    }
    fn receive(&mut self, ctx: &Context) {
        while let Ok((k, v)) = self.rx.try_recv() {
            match k.as_str() {
                "offers" => {
                    if let Ok((mut offers, errors, manual)) =
                        serde_json::from_value::<(Vec<updates::Offer>, String, bool)>(v)
                    {
                        if manual {
                            self.checking = false;
                        }
                        offers.retain(|o| {
                            !(self.installed_shell && o.part == updates::Part::Shell)
                                && !self.offers.contains(o)
                        });
                        self.update_note = if errors.is_empty() {
                            if offers.is_empty() {
                                "Обновлений нет".into()
                            } else {
                                format!("Доступно обновлений: {}", offers.len())
                            }
                        } else {
                            errors
                        };
                        if manual {
                            self.msg = self.update_note.clone();
                        }
                        if !offers.is_empty() {
                            self.offers.extend(offers);
                            self.hide_at_login = false;
                            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                        }
                    }
                }
                "shell-ready" => self.installed_shell = true,
                "startup" => self.startup = v.as_bool(),
                "elevated" => {
                    self.quit = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                    return;
                }
                "uac-error" => {
                    self.busy = false;
                    self.msg = v.as_str().unwrap_or_default().to_owned();
                }
                "tray" => {
                    if self.busy || !self.offers.is_empty() {
                        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                        continue;
                    }
                    if v == "tg" {
                        self.set_tg(!tg::running());
                        if !self.msg.starts_with("TgWsProxy:") {
                            continue;
                        }
                    }
                    self.hide_at_login = false;
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                    match v.as_str().unwrap_or("show") {
                        "show" => {}
                        "quit" => {
                            self.quit = true;
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                        "toggle" => self.run("toggle", ""),
                        id => self.run("strategy", id),
                    }
                }
                "done" => {
                    if matches!(v[0].as_str(), Some("toggle" | "strategy")) {
                        self.probe();
                    }
                    self.busy = false;
                    self.msg = v[1].as_str().unwrap_or_default().into();
                    self.info = get_initial_state(self.app.clone(), self.s.clone());
                    if self.hide_at_login && self.info.process.state != "running" {
                        self.hide_at_login = false;
                        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    }
                    if self.startup.is_none() && matches!(v[0].as_str(), Some("on" | "off")) {
                        self.startup = Some(v[0] == "off");
                    }
                    self.filters = get_filters_state(self.s.clone()).ok();
                    if matches!(v[0].as_str(), Some("bundle" | "folder" | "update")) {
                        self.load_list();
                        self.tray = tray(&self.info.strategies);
                    }
                }
                "list" => {
                    self.content = v.as_str().unwrap_or_default().into();
                    self.entry.clear();
                }
                "report" => self.report = v.as_str().unwrap_or_default().into(),
                "probe" => self.services = serde_json::from_value(v).unwrap_or_default(),
                "autotest-progress" => {
                    self.msg = format!(
                        "{} / {}   ·   {}   ·   Успешно {}",
                        v["current_index"],
                        v["total"],
                        v["current_name"].as_str().unwrap_or(""),
                        v["passed_count"]
                    )
                }
                "autotest-finished" => {
                    self.probe();
                    self.msg = v["message"].as_str().unwrap_or_default().into();
                    self.info = get_initial_state(self.app.clone(), self.s.clone());
                    if self.hide_at_login && self.info.process.state != "running" {
                        self.hide_at_login = false;
                        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    }
                    if self.startup.is_none() && matches!(v[0].as_str(), Some("on" | "off")) {
                        self.startup = Some(v[0] == "off");
                    }
                }
                _ => {}
            }
        }
    }
    fn home(&mut self, ui: &mut Ui) {
        let p = self.s.process.lock().unwrap().status();
        let on = p.state == "running";
        let color = if on {
            GREEN
        } else {
            Color32::from_rgb(139, 158, 187)
        };
        ui.vertical_centered(|ui| {
            ui.add_space(9.);
            let (r, res) = ui.allocate_exact_size(vec2(152., 152.), Sense::click());
            let c = r.center();
            let pen = ui.painter();
            for i in 0..10 {
                pen.circle_filled(c, 75. - i as f32 * 2., color.gamma_multiply(0.025));
            }
            pen.circle_filled(c, 59., PANEL);
            pen.circle_stroke(
                c,
                59.,
                Stroke::new(2_f32, if res.hovered() { Color32::WHITE } else { color }),
            );
            let stroke = Stroke::new(5_f32, color);
            pen.line_segment([c - vec2(0., 30.), c - vec2(0., 2.)], stroke);
            pen.add(Shape::line(
                (0..=60)
                    .map(|i| c + Vec2::angled(-1.01 + 5.16 * i as f32 / 60.) * 26.)
                    .collect(),
                stroke,
            ));
            if res.clicked() {
                self.run("toggle", "");
            }
            ui.label(
                RichText::new(if on {
                    "Подключено"
                } else {
                    "Отключено"
                })
                .size(26.)
                .strong(),
            );
            if !self.info.is_admin {
                ui.colored_label(
                    Color32::GOLD,
                    "При запуске Windows запросит права администратора",
                );
            } else {
                ui.colored_label(
                    MUTED,
                    if on {
                        format!(
                            "{}   ·   PID {}",
                            p.engine.unwrap_or_default(),
                            p.pid.unwrap_or_default()
                        )
                    } else {
                        "Нажмите на кнопку для запуска обхода".into()
                    },
                );
            }
        });
        if let Some(err) = p.error {
            ui.colored_label(Color32::LIGHT_RED, err);
        }
        ui.add_space(9.);
        card(ui, |ui| {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 4.;
                ui.horizontal(|ui| {
                    ui.strong("Проверка HTTPS")
                        .on_hover_text("Время HTTP-запроса, не пинг голосового канала");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Обновить").clicked() {
                            self.probe();
                        }
                    });
                });
                ui.columns(2, |cols| {
                    for (i, u) in cols.iter_mut().enumerate() {
                        u.horizontal(|u| {
                            u.colored_label(
                                [Color32::from_rgb(147, 152, 255), Color32::LIGHT_RED][i],
                                ["Discord", "YouTube"][i],
                            );
                            u.label(&self.services[i]);
                        });
                    }
                });
                let active = tg::running();
                let accent = if active { GREEN } else { MUTED };
                let action = if active {
                    "Выключить TgWsProxy"
                } else {
                    "Включить TgWsProxy"
                };
                ui.horizontal(|ui| {
                    ui.strong("TgWsProxy");
                    let (dot, _) = ui.allocate_exact_size(vec2(8., 8.), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 3.5, accent);
                    ui.colored_label(
                        accent,
                        if active {
                            "Работает"
                        } else {
                            "Выключен"
                        },
                    )
                    .on_hover_text("Состояние процесса TgWsProxy");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (r, res) = ui.allocate_exact_size(vec2(32., 32.), Sense::click());
                        res.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, action));
                        let res = res
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(action);
                        let c = r.center();
                        let pen = ui.painter();
                        let high = res.hovered() || res.has_focus();
                        pen.circle_filled(
                            c,
                            14.,
                            accent.gamma_multiply(if high { 0.23 } else { 0.08 }),
                        );
                        pen.circle_stroke(
                            c,
                            14.,
                            Stroke::new(1.4, if high { Color32::WHITE } else { accent }),
                        );
                        let stroke = Stroke::new(1.9, accent);
                        pen.line_segment([c - vec2(0., 7.8), c - vec2(0., 0.6)], stroke);
                        pen.add(Shape::line(
                            (0..=32)
                                .map(|i| c + Vec2::angled(-1.01 + 5.16 * i as f32 / 32.) * 6.6)
                                .collect(),
                            stroke,
                        ));
                        if res.clicked() {
                            self.set_tg(!active);
                        }
                    });
                });
            });
        });
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Стратегия обхода");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Автоподбор").clicked() {
                        self.run("auto", "");
                    }
                });
            });
            let mut selected = self.info.selected_strategy.clone().unwrap_or_default();
            let label = self
                .info
                .strategies
                .iter()
                .find(|x| x.file_name == selected)
                .map(|x| x.display_name.as_str())
                .unwrap_or("Не выбрана");
            ComboBox::from_id_salt("strategy")
                .selected_text(label)
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for st in &self.info.strategies {
                        ui.selectable_value(&mut selected, st.file_name.clone(), &st.display_name);
                    }
                });
            if !selected.is_empty() && Some(&selected) != self.info.selected_strategy.as_ref() {
                self.run("strategy", &selected);
            }
            ui.horizontal(|ui| {
                ui.colored_label(
                    MUTED,
                    format!(
                        "{}  ·  {}",
                        if self.info.using_bundled {
                            "Встроенный"
                        } else {
                            "Внешний"
                        },
                        self.info.local_version
                    ),
                )
                .on_hover_text(self.info.zapret_dir.as_deref().unwrap_or(""));
                if ui.small_button("Папка…").clicked() {
                    if let Some(d) = rfd::FileDialog::new().pick_folder() {
                        self.run("folder", &d.to_string_lossy());
                    }
                }
                if !self.info.using_bundled && ui.small_button("Вернуть").clicked() {
                    self.run("bundle", "");
                }
            });
        });
    }
    fn filters(&mut self, ui: &mut Ui) {
        if let Some(f) = self.filters.clone() {
            for (key, title, current, opts) in [
                (
                    "game",
                    "Игровой фильтр",
                    f.game_filter,
                    vec!["disabled", "tcp", "udp", "all"],
                ),
                ("ip", "IPSet", f.ipset_filter, vec!["none", "loaded", "any"]),
                (
                    "yt",
                    "YouTube WS",
                    f.youtube_ws,
                    vec!["disabled", "ws-disorder", "ws-disorder2", "ws-fake"],
                ),
                (
                    "discord",
                    "Discord UDP",
                    f.discord_fake.unwrap_or_default(),
                    f.available_fakes.iter().map(String::as_str).collect(),
                ),
                (
                    "games",
                    "Игры UDP",
                    f.game_fake.unwrap_or_default(),
                    f.available_fakes.iter().map(String::as_str).collect(),
                ),
            ] {
                card(ui, |ui| {
                    ui.strong(title);
                    let mut next = current.clone();
                    ComboBox::from_id_salt(key)
                        .selected_text(&current)
                        .width(ui.available_width())
                        .show_ui(ui, |ui| {
                            for x in opts {
                                ui.selectable_value(&mut next, x.to_string(), x);
                            }
                        });
                    if next != current {
                        self.run(key, &next);
                    }
                });
            }
            ui.colored_label(
                MUTED,
                "При изменении фильтра активная стратегия перезапустится.",
            );
        } else {
            ui.label("Сначала выберите папку zapret.");
        }
    }
    fn lists(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for (i, t) in ["Домены", "Исключения", "Исключения IP"].iter().enumerate()
            {
                if ui.selectable_label(i == self.list, *t).clicked() && self.list != i {
                    self.list = i;
                    self.load_list();
                    self.entry.clear();
                }
            }
        });
        card(ui, |ui| {
            ui.label("Одна запись на строку");
            ScrollArea::vertical()
                .max_height(290.)
                .id_salt("editor")
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut self.content)
                            .desired_rows(14)
                            .desired_width(f32::INFINITY)
                            .font(TextStyle::Monospace),
                    );
                });
            if ui.button("Сохранить список").clicked() {
                self.run("save", KINDS[self.list]);
            }
            ui.separator();
            ui.label("Быстрое добавление в сохранённый список");
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.entry)
                        .hint_text(if self.list == 2 {
                            "IP или подсеть"
                        } else {
                            "Домен или URL"
                        })
                        .desired_width(226.),
                );
                if ui.button("Добавить").clicked() {
                    self.run("add", KINDS[self.list]);
                }
            });
        });
    }
    fn check_releases(&mut self, proxy: bool, manual: bool) {
        if self.checking || self.smoke {
            return;
        }
        self.checking = true;

        self.update_note = "Проверка GitHub…".into();
        updates::check(self.app.clone(), self.s.clone(), proxy, manual, || {});
    }
    fn set_tg(&mut self, on: bool) {
        if on && (!tg::path().is_file() || !tg::intact()) {
            self.msg = "Проверяю выпуск TgWsProxy…".into();
            self.check_releases(true, true);
            return;
        }
        if let Err(e) = tg::set(on) {
            self.msg = format!("TgWsProxy: {e}");
            return;
        }
        let mut c = self.s.config.lock().unwrap();
        c.tg = on;
        self.msg = match save_config(&self.s.config_path, &c) {
            Ok(()) => if on {
                "TgWsProxy включён"
            } else {
                "TgWsProxy выключен"
            }
            .into(),
            Err(e) => e,
        };
    }
    fn tools(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            let active = tg::running();
            ui.horizontal(|ui| {
                ui.strong("TgWsProxy");
                ui.label(if active {
                    "Работает"
                } else {
                    "Остановлен"
                });
                if ui
                    .button(if active {
                        "Выключить"
                    } else {
                        "Включить"
                    })
                    .clicked()
                {
                    self.set_tg(!active);
                }
            });
            if let Some((v, _)) = tg::installed() {
                ui.small(format!("Версия {v}"));
            } else {
                ui.small("Нажмите «Включить», чтобы установить с GitHub Flowseal.");
            }
            let mut enabled = self.s.config.lock().unwrap().tg;
            if ui
                .checkbox(&mut enabled, "Запускать вместе с Zapret Personal")
                .changed()
            {
                self.set_tg(enabled);
            }
        });
        card(ui, |ui| {
            ui.strong("Запуск Windows");
            let mut checked = self.startup.unwrap_or(false);
            if ui
                .add_enabled(
                    self.startup.is_some() && self.tray.is_some(),
                    Checkbox::new(&mut checked, "Запускать при входе в Windows"),
                )
                .changed()
            {
                self.run(if checked { "on" } else { "off" }, "");
            }
            ui.label("В трее, с последней стратегией. Для настройки нужны права администратора.");
        });
        card(ui, |ui| {
            ui.strong("Happ  /  Xray TUN");
            if ui
                .checkbox(&mut self.happ_mode, "Только Discord и YouTube через Zapret")
                .changed()
            {
                let result = {
                    let mut c = self.s.config.lock().unwrap();
                    c.happ = self.happ_mode;
                    let r = save_config(&self.s.config_path, &c);
                    if r.is_err() {
                        c.happ = !self.happ_mode;
                    }
                    r
                };
                if let Err(e) = result {
                    self.happ_mode = !self.happ_mode;
                    self.msg = e;
                } else {
                    self.run("happ", "");
                }
            }
            if self.happ_mode {
                ui.label("Общие списки и игровые фильтры отключены. Для голоса добавьте Discord.exe в прямые подключения Happ.");
                if ui.button("Скопировать профиль для Happ").clicked() {
                    ui.ctx().copy_text(happ::url());
                    self.msg =
                        "В Happ откройте правила маршрутизации и импортируйте профиль из буфера."
                            .into();
                }
            }
        });
        card(ui, |ui| {
            ui.strong("Настройки");
            ui.label(if self.tray.is_some() {
                "Крестик скрывает окно в трей. Нажмите на значок, чтобы вернуться."
            } else {
                "Значок трея недоступен."
            });
            ui.small(self.app.0.display().to_string());
            if ui.button("Завершить работу").clicked() {
                self.quit = true;
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
        });
        card(ui, |ui| {
            ui.strong("Обслуживание");
            ui.horizontal_wrapped(|ui| {
                if ui.button("Диагностика").clicked() {
                    self.run("diag", "");
                }
                if ui.button("Очистить кэш Discord").clicked() {
                    self.confirm = "cache".into();
                }
            });
            if !self.report.is_empty() {
                if ui.button("Скопировать отчёт").clicked() {
                    ui.ctx().copy_text(self.report.clone());
                }
                ui.label(&self.report);
            }
        });
        card(ui, |ui| {
            ui.strong(format!(
                "Zapret Personal {} · Flowseal {}",
                updates::VERSION,
                self.info.local_version
            ));
            ui.label("Проверка при запуске и каждые 6 часов. Загрузка только с вашего согласия.");
            if ui
                .add_enabled(!self.checking, Button::new("Проверить обновления"))
                .clicked()
            {
                self.check_releases(false, true);
            }
            ui.small(&self.update_note);
            if ui.button("Обновить IPSet").clicked() {
                self.confirm = "refresh".into();
            }
        });
        ui.colored_label(MUTED, "На основе Zapret UI 0.4.0 от cani2223322-ux");
        ui.collapsing("Лицензии компонентов", |ui| {
            ui.label(include_str!("../Flowseal-LICENSE.txt"));
        });
    }
}
fn card(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(PANEL)
        .inner_margin(14)
        .corner_radius(15)
        .stroke(Stroke::new(1_f32, Color32::from_rgb(37, 47, 65)))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            body(ui);
        });
}

impl eframe::App for Personal {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(180));
        self.receive(ctx);
        if self.hide_at_login && self.frame < 1 {
            self.frame += 1;
            if self.frame == 1 {
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            } else {
                ctx.request_repaint();
            }
        }
        if self.smoke {
            self.page = (self.frame / 4) % 4;
            #[cfg(debug_assertions)]
            {
                use eframe::icon_data::IconDataExt;
                if self.frame % 4 == 2 {
                    ctx.send_viewport_cmd(ViewportCommand::Screenshot(Default::default()));
                }
                ctx.input(|i| {
                    for e in &i.events {
                        if let egui::Event::Screenshot { image, .. } = e {
                            let data = IconData {
                                width: image.width() as u32,
                                height: image.height() as u32,
                                rgba: image.pixels.iter().flat_map(|p| p.to_array()).collect(),
                            };
                            std::fs::write(
                                self.app.0.join(format!("screen{}.png", self.page)),
                                data.to_png_bytes().unwrap(),
                            )
                            .unwrap();
                        }
                    }
                });
            }
            self.frame += 1;
            if self.frame > 16 {
                self.quit = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.quit && self.tray.is_some() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        CentralPanel::default()
            .frame(Frame::new().inner_margin(18).fill(BG))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Zapret").strong().size(21.));
                    ui.label(RichText::new("PERSONAL").color(GREEN).size(12.));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.small("winws2");
                    });
                });
                ui.columns(4, |cols| {
                    for (i, title) in ["Главная", "Фильтры", "Списки", "Сервис"]
                        .iter()
                        .enumerate()
                    {
                        let u = &mut cols[i];
                        if u.add_sized(
                            [u.available_width(), 34.],
                            Button::new(*title)
                                .fill(if self.page == i {
                                    Color32::from_rgb(18, 105, 82)
                                } else {
                                    PANEL
                                })
                                .corner_radius(9),
                        )
                        .clicked()
                        {
                            self.page = i;
                        }
                    }
                });
                if self.testing() {
                    if ui.button("Остановить автоподбор").clicked() {
                        cancel_autotest(self.s.clone());
                    }
                }
                if !self.msg.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("×").clicked() {
                            self.msg.clear();
                        }
                        ui.label(&self.msg);
                    });
                }
                let blocked = !self.offers.is_empty()
                    || self.testing()
                    || self.busy
                    || !self.confirm.is_empty();
                ui.add_enabled_ui(!blocked, |ui| {
                    ScrollArea::vertical()
                        .id_salt(self.page)
                        .auto_shrink([false, false])
                        .show(ui, |ui| match self.page {
                            0 => self.home(ui),
                            1 => self.filters(ui),
                            2 => self.lists(ui),
                            _ => self.tools(ui),
                        });
                });
            });
        if !self.busy && !self.testing() && self.confirm.is_empty() {
            if let Some(o) = self.offers.front().cloned() {
                Window::new("Доступен выпуск").anchor(Align2::CENTER_CENTER,Vec2::ZERO).collapsible(false).resizable(false).show(ctx,|ui|{
                    ui.set_width(325.);
                    ui.heading(o.part.name());
                    ui.colored_label(GREEN,format!("{}  →  {}{}",if o.current=="0.0.0"{"Установка"}else{&o.current},o.version,if o.size==0{String::new()}else{format!("   ·   {:.1} МБ",o.size as f64/1048576.)}));
                    ui.small(format!("GitHub · {}",o.part.repo()));
                    ui.label(match o.part{updates::Part::Shell=>"Проверим SHA-256 и подпись Ed25519. Новая версия вступит в силу после перезапуска.",updates::Part::Engine=>"Проверим SHA-256 и подпись драйвера. Работающий движок перезапустится.",updates::Part::Proxy=>"Проверим SHA-256. При первой установке прокси запустится вместе с приложением."});
                    ui.collapsing("SHA-256",|ui|{ui.label(&o.digest);});
                    ui.horizontal(|ui|{
                        if ui.button("Не сейчас").clicked(){self.offers.pop_front();self.msg="Загрузка отменена".into();self.update_note.clear();}
                        if ui.add(Button::new("Скачать и установить").fill(Color32::from_rgb(18,105,82))).clicked(){
                            self.offers.pop_front();self.busy=true;self.update_note.clear();self.msg="Загрузка и проверка…".into();
                            let a=self.app.clone();let s=self.s.clone();
                            tokio::spawn(async move{
                                let shell=o.part==updates::Part::Shell;
                                let r=updates::install(o,a.clone(),s).await;
                                if shell&&r.is_ok(){let _=a.emit("shell-ready",true);}
                                let _=a.emit("done",("update",r.unwrap_or_else(|e|e)));
                            });
                        }
                    });
                });
            }
        }
        if !self.confirm.is_empty() {
            Window::new("Подтверждение")
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .collapsible(false)
                .resizable(false)
                .default_width(310.)
                .show(ctx, |ui| {
                    ui.set_max_width(310.);
                    ui.label(match self.confirm.as_str() {
                        "cache" => "Закрыть Discord и удалить файлы его кэша?",
                        _ => "Заменить текущий IPSet списком с GitHub Flowseal?",
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Отмена").clicked() {
                            self.confirm.clear();
                        }
                        if ui.button("Продолжить").clicked() {
                            let c = std::mem::take(&mut self.confirm);
                            self.run(
                                match c.as_str() {
                                    "cache" => "cache",
                                    _ => "refresh",
                                },
                                "",
                            );
                        }
                    });
                });
        }
    }
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        cancel_autotest(self.s.clone());
        self.s.process.lock().unwrap().stop();
        if self.smoke {
            assert!(self.frame >= 16);
        }
    }
}
fn main() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let smoke = std::env::args().any(|a| a == "--self-test");
    let signal = if smoke {
        None
    } else {
        let handoff = elevation::resume(
            &std::env::args().nth(1).unwrap_or_default(),
            admin::is_elevated(),
        )
        .is_some();
        match instance::Signal::acquire(
            if std::env::args().any(|a| a == "--tray-test") {
                "Local\\ZapretPersonal.TrayTest"
            } else {
                "Local\\ZapretPersonal.Show.v1"
            },
            handoff,
        ) {
            Ok(Some(signal)) => Some(signal),
            Ok(None) => return,
            Err(e) => {
                rfd::MessageDialog::new()
                    .set_title("Zapret Personal")
                    .set_description(e.to_string())
                    .show();
                return;
            }
        }
    };
    let opts = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([460., 680.])
            .with_resizable(false)
            .with_maximize_button(false)
            .with_minimize_button(false)
            .with_icon(icon()),
        ..Default::default()
    };
    let r = eframe::run_native(
        "Zapret Personal",
        opts,
        Box::new(move |cc| Ok(Box::new(Personal::new(cc, smoke, signal)))),
    );
    if let Err(e) = r {
        if !smoke {
            rfd::MessageDialog::new()
                .set_title("Zapret Personal")
                .set_description(e.to_string())
                .show();
        }
        std::process::exit(1);
    }
}
