//! Logical coordinates match the 3072 × 1920 wallpaper. GTK widgets remain native.
use super::*;

struct Layout {
    root: gtk::Fixed,
    scale: f64,
    left: f64,
    top: f64,
}
impl Layout {
    fn new(width: i32, height: i32) -> Self {
        let scale = (width as f64 / 3072.).min(height as f64 / 1920.);
        Self {
            root: gtk::Fixed::new(),
            scale,
            left: (width as f64 - 3072. * scale) / 2.,
            top: (height as f64 - 1920. * scale) / 2.,
        }
    }
    fn put(&self, w: &impl IsA<gtk::Widget>, x: i32, y: i32, width: i32, height: i32) {
        let round = |n: i32| (n as f64 * self.scale).round();
        w.set_size_request(
            (round(x + width) - round(x)) as i32,
            (round(y + height) - round(y)) as i32,
        );
        self.root.put(
            w,
            (self.left + round(x)).round(),
            (self.top + round(y)).round(),
        );
    }
    fn block(&self, x: i32, y: i32, w: i32, h: i32, class: &str) {
        let shape = gtk::DrawingArea::new();
        shape.add_css_class(class);
        shape.set_can_target(false);
        self.put(&shape, x, y, w, h);
    }
    fn text(&self, x: i32, y: i32, w: i32, text: &str, size: i32, class: &str) {
        let l = gtk::Label::new(Some(if text.is_empty() { "—" } else { text }));
        l.set_xalign(0.);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        l.set_single_line_mode(true);
        l.set_max_width_chars(1);
        l.add_css_class(&format!("s{size}"));
        for name in class.split_whitespace() {
            l.add_css_class(name)
        }
        let half = size * 2 / 3;
        self.put(&l, x, y - half, w, half * 2);
        l.set_tooltip_text(Some(text));
    }
    fn section(&self, x: i32, y: i32, w: i32, title: &str, items: &[(&str, &str)]) {
        self.text(x, y, w, title, 29, "mint bold");
        self.block(x, y + 40, w, 3, "line");
        for (i, (k, v)) in items.iter().enumerate() {
            let y = y + 98 + i as i32 * 65;
            self.text(x, y, 236, k, 28, "grey");
            self.text(x + 246, y, w - 246, v, 29, "body");
        }
    }
}
fn ping(d: &Device) -> &'static str {
    match d.ping {
        Some(true) => "Ping reply",
        Some(false) => "No ping reply",
        None => "Unknown",
    }
}
fn service(d: &Device) -> &'static str {
    if d.ssh {
        "SSH verified"
    } else if d.amt {
        "AMT reachable · SSH unconfirmed"
    } else {
        "—"
    }
}

impl Ui {
    pub(super) fn show(&self) {
        for t in self.sessions.values() {
            if let Some(parent) = t.parent().and_then(|p| p.downcast::<gtk::Fixed>().ok()) {
                parent.remove(t)
            }
        }
        let l = Layout::new(self.size.0, self.size.1);
        let mut css = include_str!("../app.css").to_owned();
        for size in [26, 28, 29, 30, 31, 32, 34, 36, 54, 68, 76] {
            css += &format!(".s{size} {{font-size: {:.2}px;}}\n", size as f64 * l.scale);
        }
        css += &format!(
            "window, button, passwordentry {{font-size: {:.2}px;}}",
            31. * l.scale
        );
        self.css.load_from_data(&css);
        let tx = &self.tx;
        let detail = self.device();
        if let Some(d) = detail {
            self.sidebar(&l, d);
            l.text(
                650,
                94,
                1200,
                if self.terminal {
                    "LABENCIO   /   SSH"
                } else {
                    "LABENCIO   /   DEVICE"
                },
                30,
                "mint bold",
            );
            l.text(650, 210, 1240, &d.name, 76, "bold");
            let mut status = if d.kind == Kind::Local {
                format!(
                    "Local machine   ·   {}",
                    d.reading["interface"].as_str().unwrap_or("—")
                )
            } else {
                format!("{}    ·    {}", draw::ip(d), ping(d))
            };
            if d.ssh || d.amt {
                status += &format!("   /   {}", service(d))
            }
            if d.runner {
                status += &format!(
                    "   /   Runner {}",
                    d.reading["runner"].as_str().unwrap_or("UNKNOWN")
                )
            }
            l.text(650, 316, 2250, &status, 36, "blue");
            l.block(650, 390, 2300, 3, "line");
            let updated = glib::DateTime::from_unix_local(self.data.at as i64)
                .and_then(|dt| dt.format("Updated %H:%M:%S"))
                .map(|s| s.to_string())
                .unwrap_or_default();
            l.text(
                1930,
                213,
                1000,
                if self.stale {
                    "Stale readings"
                } else {
                    &updated
                },
                30,
                if self.stale { "warning" } else { "grey" },
            );
            if let Some(t) = self.sessions.get(&d.name).filter(|_| self.terminal) {
                l.block(632, 410, 2333, 1425, "terminal");
                l.put(t, 654, 432, 2288, 1380);
            } else {
                self.detail(&l, d);
                self.controls(&l, d);
            }
        } else {
            let pic = gtk::Picture::for_filename(self.folder.join("high.png"));
            pic.set_can_shrink(true);
            let frame = gtk::Overlay::new();
            frame.set_child(Some(&gtk::DrawingArea::new()));
            frame.add_overlay(&pic);
            l.put(&frame, 77, 62, 2918, 1824);
            for d in &self.data.devices {
                let Some([a, b, c, e]) = d.rect else { continue };
                let name = d.name.clone();
                let hit = button("", tx, move || Event::Select(name.clone()));
                hit.add_css_class("hit");
                hit.update_property(&[gtk::accessible::Property::Label(&d.name)]);
                let scaled = |n: i32| (n as f64 * 0.95).round() as i32;
                l.put(
                    &hit,
                    77 + scaled(a),
                    62 + scaled(b),
                    scaled(c - a),
                    scaled(e - b),
                );
            }
            if self.stale {
                if matches!(self.update, UpdateState::Idle) {
                    l.text(1490, 74, 410, "Stale readings", 30, "warning")
                }
            }
        }
        let y = if detail.is_some() { 64 } else { 34 };
        if self.quitting {
            l.block(1230, y - 8, 1740, 102, "blank");
            l.text(1270, y + 43, 755, "Disconnect SSH sessions?", 30, "warning");
            l.put(
                &button("Disconnect and quit", tx, || Event::Exit),
                2050,
                y,
                515,
                86,
            );
            l.put(&button("Cancel", tx, || Event::Cancel), 2610, y, 300, 86);
        } else {
            let quit = button("Quit app", tx, || Event::Quit);
            quit.set_sensitive(
                self.busy.is_empty() && !matches!(self.update, UpdateState::Working(_)),
            );
            if let Some(d) = detail {
                l.put(&button("Refresh", tx, || Event::Refresh), 1930, 64, 222, 86);
                if d.kind != Kind::Local && d.ip.is_some() {
                    let b = gtk::Button::with_label("Copy IP");
                    let ip = draw::ip(d);
                    b.connect_clicked(move |b| b.clipboard().set_text(&ip));
                    l.put(&b, 2172, 64, 222, 86);
                }
                if self.terminal {
                    l.put(&button("Lab map", tx, || Event::Map), 2414, 64, 252, 86)
                } else if matches!(d.kind, Kind::Host | Kind::Router) {
                    let resume = self.sessions.contains_key(&d.name);
                    let b = button(if resume { "Terminal" } else { "Open SSH" }, tx, || {
                        Event::Open
                    });
                    b.set_sensitive(resume || self.fresh(d) && d.ssh);
                    l.put(&b, 2414, 64, 252, 86);
                }
                l.put(&quit, 2686, 64, 248, 86);
            } else {
                match &self.update {
                    UpdateState::Idle => {
                        let check = button("Update Labencio", tx, || Event::CheckUpdate);
                        check.set_sensitive(self.busy.is_empty());
                        l.put(&check, 1930, 34, 385, 80);
                    }
                    UpdateState::Working(msg) => l.text(1550, 74, 740, msg, 30, "mint"),
                    UpdateState::Available(plan) => {
                        l.text(
                            850,
                            74,
                            760,
                            &format!("Labencio {} → {}", env!("CARGO_PKG_VERSION"), plan.version),
                            30,
                            "mint",
                        );
                        let install = button("Install", tx, || Event::InstallUpdate);
                        install.set_sensitive(self.busy.is_empty());
                        l.put(&install, 1650, 34, 300, 80);
                        l.put(
                            &button("Cancel", tx, || Event::DismissUpdate),
                            1980,
                            34,
                            335,
                            80,
                        );
                    }
                    UpdateState::Notice(msg) => {
                        l.text(244, 74, 1710, msg, 30, "grey");
                        l.put(
                            &button("Dismiss", tx, || Event::DismissUpdate),
                            1980,
                            34,
                            335,
                            80,
                        );
                    }
                }
                l.put(&button("Refresh", tx, || Event::Refresh), 2350, 34, 255, 80);
                l.put(&quit, 2640, 34, 260, 80);
            }
        }
        let root = gtk::Overlay::new();
        root.set_child(Some(&gtk::DrawingArea::new()));
        root.add_overlay(&l.root);
        self.window.set_child(Some(&root));
        if let Some(t) = self.sessions.get(&self.selected).filter(|_| self.terminal) {
            t.grab_focus();
        }
    }
    fn sidebar(&self, l: &Layout, d: &Device) {
        l.block(0, 0, 552, 1920, "side");
        let b = if self.terminal {
            button("←  Machine details", &self.tx, || Event::Back)
        } else {
            button("←  Lab map", &self.tx, || Event::Map)
        };
        l.put(&b, 54, 64, 440, 86);
        let rows = gtk::Fixed::new();
        let mut y = 0;
        let mut network = false;
        let mut active = 0;
        for device in &self.data.devices {
            let first_network = !network && !matches!(device.kind, Kind::Local | Kind::Host);
            if first_network {
                network = true;
                y += 88;
            }
            let name = device.name.clone();
            let b = button(&device.name, &self.tx, move || Event::Select(name.clone()));
            b.add_css_class("host");
            if d.name == device.name {
                b.add_css_class("selected");
                active = y;
            }
            let px = |n: i32| (l.scale * n as f64).round();
            b.set_size_request(px(480) as i32, px(78) as i32);
            rows.put(&b, 0., px(y));
            if first_network {
                let title = gtk::Label::new(Some("NETWORK"));
                title.add_css_class("muted");
                title.add_css_class("s26");
                title.add_css_class("bold");
                rows.put(&title, px(36), px(y - 55));
            }
            let dot = gtk::Label::new(Some("●"));
            dot.set_can_target(false);
            dot.add_css_class(if device.kind == Kind::Local || device.ping == Some(true) {
                "mint"
            } else if device.ping == Some(false) {
                "warning"
            } else {
                "muted"
            });
            dot.set_size_request(px(40) as i32, px(78) as i32);
            rows.put(&dot, px(19), px(y));
            if self.busy.contains(&device.name) || self.sessions.contains_key(&device.name) {
                let flag = gtk::Label::new(Some(if self.busy.contains(&device.name) {
                    "…"
                } else {
                    ">_"
                }));
                flag.set_can_target(false);
                flag.add_css_class("blue");
                flag.set_size_request(px(55) as i32, px(78) as i32);
                rows.put(&flag, px(396), px(y));
            }
            y += 84;
        }
        let pane = scroll(&rows);
        l.put(&pane, 36, 188, 480, 1710);
        if active > 1620 {
            let a = pane.vadjustment();
            let pos = (active - 1500) as f64 * l.scale;
            glib::idle_add_local_once(move || a.set_value(pos));
        }
    }

    fn detail(&self, l: &Layout, d: &Device) {
        let r = &d.reading;
        let port = if let Some(p) = d.port {
            format!("{} / {p:02}", d.switch)
        } else {
            d.switch.clone()
        };
        if !r.is_object() {
            l.text(
                650,
                525,
                2280,
                if d.model.is_empty() {
                    &d.name
                } else {
                    &d.model
                },
                54,
                "bold",
            );
            l.text(650,645,2270,if d.amt{"OS readings unavailable. Management access alone cannot confirm the power state."}else if d.kind==Kind::Host{"No current OS readings. Check SSH connectivity and refresh."}else{"Network device   /   Reachability and configured hardware"},34,"grey");
            let facts = [
                ("Hardware", d.model.as_str()),
                ("Memory", &d.ram),
                ("Drives", &d.drives),
                ("Connection", &port),
                ("Network", &d.role),
                ("MAC", &d.mac),
            ];
            l.section(
                650,
                820,
                1110,
                "INVENTORY",
                &facts
                    .into_iter()
                    .filter(|(_, v)| !v.is_empty())
                    .collect::<Vec<_>>(),
            );
            l.section(
                1860,
                820,
                1000,
                "CONNECTIVITY",
                &[
                    ("IPv4", &draw::ip(d)),
                    ("Ping", ping(d)),
                    ("Service", service(d)),
                    (
                        "Lab route",
                        if self.data.online {
                            "Available"
                        } else {
                            "Unavailable"
                        },
                    ),
                ],
            );
            return;
        }
        let temp = format!("{} TEMP", r["temperature_source"].as_str().unwrap_or("CPU"));
        for (i, (key, title)) in [
            ("cpu_percent", "CPU"),
            ("memory_percent", "MEMORY"),
            ("disk_percent", "DISK"),
            ("temperature_c", &temp),
        ]
        .iter()
        .enumerate()
        {
            let x = 650 + i as i32 * 582;
            l.text(x, 485, 560, title, 30, "grey bold");
            l.text(x, 590, 560, &draw::metric(r, key), 68, "bold");
            if i < 3 {
                l.block(x, 671, 495, 12, "line");
                let n = r[*key].as_f64().unwrap_or(0.).clamp(0., 100.);
                if n > 0. {
                    l.block(
                        x,
                        671,
                        (n * 4.95).round().max(1.) as i32,
                        12,
                        if n >= 90. { "hot" } else { "usage" },
                    )
                }
            } else {
                l.text(
                    x,
                    672,
                    560,
                    &format!("Up {}", draw::metric(r, "uptime_seconds")),
                    30,
                    "blue",
                )
            }
        }
        let get = |key: &str| self.details[key].as_str().unwrap_or("—");
        l.section(
            650,
            792,
            720,
            "SYSTEM",
            &[
                ("OS", get("os")),
                ("Kernel", get("kernel")),
                ("Arch", get("arch")),
                ("Logical CPUs", get("cores")),
                ("Load 1/5/15", get("load")),
                ("Tasks", get("tasks")),
            ],
        );
        l.section(
            1430,
            792,
            720,
            "MEMORY",
            &[
                ("Installed", &d.ram),
                ("Usable", get("MemTotal")),
                ("Available", get("MemAvailable")),
                ("Cached", get("Cached")),
                ("Swap total", get("SwapTotal")),
                ("Swap free", get("SwapFree")),
            ],
        );
        let totals = format!(
            "{} / {}",
            get("rxsum").trim_end_matches(" GiB"),
            get("txsum").trim_end_matches(" GiB")
        );
        let link = format!("{} / {}", get("operstate"), get("mtu"));
        let speed = get("speed")
            .parse::<u32>()
            .map(|n| format!("{n} Mb/s"))
            .unwrap_or_default();
        l.section(
            2210,
            792,
            720,
            "NETWORK",
            &[
                ("Interface", r["interface"].as_str().unwrap_or("—")),
                ("MAC", get("address")),
                ("Receive", &draw::metric(r, "rx_bytes_per_sec")),
                ("Transmit", &draw::metric(r, "tx_bytes_per_sec")),
                ("RX / TX GiB", &totals),
                ("Link / MTU", &link),
                ("Speed", &speed),
            ],
        );
        l.section(
            650,
            1370,
            850,
            "HARDWARE",
            &[
                ("Model", &d.model),
                ("Processor", get("chip")),
                ("Port", &port),
                ("Network", &d.role),
                ("Drives", &d.drives),
            ],
        );
        l.section(1550, 1370, 740, "FILESYSTEMS   /   USED", &[]);
        let disks = self.details["disk"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let pages = disks.len().div_ceil(6).max(1);
        let page = self.page % pages;
        for (i, disk) in disks.iter().skip(page * 6).take(6).enumerate() {
            l.text(
                1550,
                1468 + i as i32 * 65,
                740,
                disk.as_str().unwrap_or("—"),
                29,
                "body",
            )
        }
        if disks.is_empty() {
            l.text(1550, 1468, 740, "—", 29, "body")
        }
        if pages > 1 {
            l.put(
                &button(&format!("More  {}/{pages} →", page + 1), &self.tx, || {
                    Event::More
                }),
                1820,
                1802,
                340,
                86,
            )
        }
    }
    fn controls(&self, l: &Layout, d: &Device) {
        let ops = power::options(d, &self.cfg);
        let tx = &self.tx;
        if ops.is_empty() && !self.messages.contains_key(&d.name) {
            return;
        }
        l.section(2340, 1370, 610, "POWER", &[]);
        if self.busy.contains(&d.name) {
            l.text(2340, 1460, 610, "Working…", 30, "mint");
            return;
        }
        if let Some(op) = self.pending {
            l.text(
                2340,
                1460,
                610,
                &format!("{} · {}?", op.title(), d.name),
                31,
                "bold",
            );
            let entry = gtk::PasswordEntry::new();
            entry.add_css_class("credential");
            let input = power::needs_input(d, &self.cfg, op);
            let warning = if d.reading["runner"] == "BUSY" {
                "CI job running."
            } else if op.hardware() && op != Op::On {
                "Unsaved work may be lost."
            } else if op == Op::On {
                "Power on this machine?"
            } else {
                "Save your work first."
            };
            l.text(2340, 1518, 610, warning, 26, "warning");
            if input {
                l.text(
                    2340 + (11. / l.scale).round() as i32,
                    1570,
                    550,
                    if op.hardware() {
                        "AMT password"
                    } else {
                        "sudo password"
                    },
                    31,
                    "bold",
                );
                l.put(&entry, 2340, 1600, 605, 86);
                let e = entry.clone();
                glib::idle_add_local_once(move || {
                    e.grab_focus();
                });
            }
            let target = d.name.clone();
            let e = entry.clone();
            let confirm = button("Confirm", tx, move || {
                let secret = Zeroizing::new(e.text().to_string());
                e.set_text("");
                Event::Run(target.clone(), op, secret)
            });
            let b = confirm.downgrade();
            entry.connect_activate(move |_| {
                if let Some(b) = b.upgrade() {
                    b.emit_clicked()
                }
            });
            confirm.add_css_class("danger");
            l.put(&button("Cancel", tx, || Event::Cancel), 2340, 1720, 283, 86);
            l.put(&confirm, 2650, 1720, 295, 86);
            return;
        }
        for (i, op) in ops.iter().copied().enumerate() {
            let name = d.name.clone();
            let b = button(op.title(), tx, move || {
                if op == Op::Wake {
                    Event::Run(name.clone(), op, Zeroizing::new(String::new()))
                } else {
                    Event::Ask(op)
                }
            });
            b.set_sensitive(
                !matches!(self.update, UpdateState::Working(_))
                    && self.fresh(d)
                    && !(op == Op::Wake && d.ssh),
            );
            if op.hardware() {
                b.add_css_class("danger")
            }
            l.put(
                &b,
                2340 + 306 * (i % 2) as i32,
                1440 + 106 * (i / 2) as i32,
                292,
                86,
            );
        }
        if let Some(msg) = self.messages.get(&d.name) {
            let text = gtk::Label::new(Some(msg));
            text.set_wrap(true);
            text.set_xalign(0.);
            text.add_css_class("warning");
            text.add_css_class("s28");
            text.set_max_width_chars(34);
            l.put(
                &text,
                2340,
                1440 + 106 * ops.len().div_ceil(2) as i32,
                610,
                104,
            )
        }
    }
}
